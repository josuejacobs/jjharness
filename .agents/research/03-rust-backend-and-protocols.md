# 03: Rust Backend, Protocols & Ecosystem

This document covers the core architectural patterns for the Rust backend, the emerging protocol standards (**ACP** and **MCP**), essential harness subsystems, and recommended crates.

---

## 1. The Central Architectural Fork: What Does the Backend "Call"?

A Rust agent harness backend can operate in three distinct modes depending on whether it calls **LLM APIs directly**, **external CLI agents**, or **both**:

### Paradigm A: Native LLM Agent Engine (Codex / OpenRouter / Pi style)
The Rust backend owns the entire ReAct loop: prompt construction, streaming LLM API calls (OpenAI, Anthropic, Gemini, OpenRouter, Ollama), tool execution, compaction, and permissions.
- **Pros:** Total control over system prompts, context window, tool definitions, token costs, latency, and custom workflows.
- **Cons:** You must build and maintain provider adapters, streaming tool-call parsers, prompt caching, and core tools yourself.

### Paradigm B: Multi-Agent Orchestrator / Meta-Harness (Zed / ACP Host style)
The Rust backend spawns and supervises *existing* coding agents, such as **Gemini CLI (`--acp`)**, **Codex (`app-server` or ACP adapter)**, **Claude Code (ACP adapter)**, and **OpenCode**, over **ACP (Agent Client Protocol)** or JSON-RPC.
- **Pros:** Instant access to battle-tested, vendor-tuned agent loops and existing subscriptions/auth. Your harness focuses on superior TUI UX, multi-agent orchestration, workspace/VCS isolation, unified permissions, and diff review.
- **Cons:** Less control over each underlying agent's internal prompt/compaction behavior, and depends on adapter stability.

### Paradigm C: Hybrid Architecture (Recommended to Design For)
Model the backend around a unified **`AgentBackend` trait** that speaks a single internal protocol (heavily inspired by **ACP**):
```text
                 ┌───────────────────────────────────────────┐
                 │             harness-tui / CLI             │
                 └─────────────────────┬─────────────────────┘
                                       │ (Internal Protocol / ACP-aligned)
                 ┌─────────────────────▼─────────────────────┐
                 │           harness-core (Daemon)           │
                 │  Session Store │ Policy Engine │ Hooks    │
                 │  Checkpointing │ Workspace/VCS │ MCP Host │
                 └───────────┬───────────────────┬───────────┘
                             │                   │
            ┌────────────────▼───────┐   ┌───────▼────────────────┐
            │  Native Rust Agent     │   │  External ACP Agents   │
            │  (OpenRouter / Claude  │   │  (gemini --acp,        │
            │   / OpenAI / Ollama)   │   │   codex, claude-code)  │
            └────────────────────────┘   └────────────────────────┘
```
Designing the session/event layer around ACP semantics lets you start with *either* Paradigm A or Paradigm B and plug in the other later without rewriting the TUI, session store, or permission system.

---

## 2. Protocol Standards

### A. Agent Client Protocol (ACP): Client/TUI <-> Agent
Originated by Zed and co-developed with JetBrains, ACP is effectively **LSP for AI coding agents**:
- **Transport:** Newline-delimited **JSON-RPC 2.0** over `stdio` (local subprocess) or HTTP/WebSocket (remote).
- **Bidirectional Capability Model:**
  - Client -> Agent: `initialize`, `session/new` (passes `cwd` and MCP servers), `session/prompt`, `session/cancel`.
  - Agent -> Client (Notifications): `session/update` (streaming text chunks, reasoning/thought chunks, tool call start/progress/result, execution plans).
  - Agent -> Client (Requests): Permission approvals, filesystem read/write, and terminal execution, keeping side-effect safety in the host harness.
- **Rust Crates:** `agent-client-protocol`, `agent-client-protocol-schema`.

### B. Model Context Protocol (MCP): Agent <-> Tools & Resources
The universal standard for connecting agents to external tools, databases, and context providers:
- **Transport:** JSON-RPC 2.0 over `stdio` (local tool servers) and **Streamable HTTP / SSE** (remote servers).
- **Capabilities:** Tools (`tools/list`, `tools/call`), Resources (`resources/read`), and Prompts.
- **Rust Crate:** **`rmcp`** (official Rust MCP SDK), which supports both MCP client (calling external servers) and MCP server (exposing your harness's tools).

### C. TUI <-> Rust Backend IPC Transport Options
If running the backend as a separate daemon (or pairing a TypeScript TUI with a Rust backend):

| Transport | Best For | Pros | Cons |
| :--- | :--- | :--- | :--- |
| **In-Process `tokio::mpsc` / `broadcast`** | Single-binary Rust TUI | Zero serialization overhead, simplest debugging | No detach/reattach across restarts |
| **Newline-Delimited JSON-RPC 2.0 over `stdio`** | Subprocess model (ACP / Codex `app-server`) | Standard, trivial for any language (TS, Rust, Python, editors) | 1:1 client-server lifetime (no detach/reattach) |
| **Unix Domain Sockets (UDS) + JSON-RPC 2.0** | Local daemon (detach/reattach TUI, multiple clients) | Fast, OS file-permission security, detach/reattach, scriptable CLI attaches to live session | Slightly more lifecycle management (socket path, PID/lockfile, Windows named pipes) |
| **Local HTTP REST + SSE (`axum`)** | Multi-client (TUI + Web UI + IDE + scripts, OpenCode style) | Universal tooling (`curl`, browsers, OpenAPI codegen), easy remote hosting | Needs auth token even on `127.0.0.1` to prevent browser CSRF/DNS rebinding |

**Best Pattern:** Define a transport-agnostic `ProtocolTransport` trait so `harness-core` works identically over in-process channels (fast default), `stdio` (ACP/headless mode), and UDS or HTTP+SSE (daemon mode).

---

## 3. Core Harness Subsystems

### 1. The Agent Execution Loop (if building Native LLM Agent)
A clean, debuggable loop follows a deterministic state machine:
1. Assemble context: system prompt + workspace instructions (`AGENTS.md`) + compacted history + active turn + tool schemas.
2. Stream LLM response and emit `TextDelta`, `ReasoningDelta`, `ToolCallStart/Delta/Ready` events in real time.
3. If tool calls exist:
   - Run `BeforeTool` hooks & evaluate **Policy Engine** (`Allow`, `AskUser`, `Deny`).
   - If `AskUser`, pause turn, emit `ApprovalRequest` event, await `ApprovalResponse` (with support for "Approve once", "Approve for session", "Reject with feedback").
   - Create **Checkpoint** before mutating tools.
   - Execute tools (supporting parallel execution for read-only tools like `read`/`grep`/`glob`, sequential for mutating/shell tools, with per-tool timeouts and output truncation).
   - Run `AfterTool` hooks, append tool results to history, and repeat the loop until a stop condition (`end_turn`, max steps, user interrupt/cancel, or budget limit).
4. Support **Cancellation (`CancellationToken`)** at every await point (abort HTTP stream, kill running child process group, cleanly commit partial state).

### 2. Provider Layer: Thin Custom Client vs. Framework Crate
- **Option A: Thin Custom Client (`reqwest` + `eventsource-stream` + `serde_json`):**  
  Most serious coding harnesses (like Codex and Pi) prefer a thin, directly-owned provider layer supporting OpenAI Responses/Chat Completions (which also covers **OpenRouter**, local vLLM/Ollama), Anthropic Messages API, and Gemini API.
  - *Why:* Prompt caching headers (`cache_control`), extended thinking/reasoning blocks, strict tool-call JSON streaming, exact token usage accounting, and provider-specific quirks change fast and are painful to fight through heavy framework abstractions.
- **Option B: Multi-Provider Crates (`genai` or `rig-core`):**  
  Great for rapid prototyping across 10–20+ providers. `genai` is lighter and focused purely on unified model calling, while `rig-core` adds higher-level agent/RAG abstractions.

### 3. Policy Engine & OS Sandboxing
Combine three layers:
1. **Declarative Policy Rules (TOML/JSON):** Match on `(tool_name, args_pattern, mode)` -> `allow | ask | deny`. Support modes: `plan` (read-only), `ask` (default), `auto-edit` (auto-approve workspace edits, ask on shell), `yolo` (auto-approve inside sandbox).
2. **OS Sandbox:**
   - **macOS:** Wrap shell commands with `sandbox-exec -f <profile.sb>` (Seatbelt) restricting writes to workspace + `/tmp` and optionally denying network.
   - **Linux:** `landlock` crate + `seccomp` or `bwrap` (Bubblewrap).
   - **Container fallback:** Optional Docker/Podman isolation for untrusted repos.
3. **Output Guardrails:** Cap tool stdout/stderr (e.g., head + tail truncation with overflow spilled to a temp file path the agent can `read`) so a noisy `cargo test` never blows up the context window.

### 4. Session Persistence, Branching & Context Compaction
- **Storage Format:**
  - **Append-only JSONL** (one event per line, per session): human-inspectable, crash-safe, easy to replay/export, trivial to version.
  - **SQLite (`rusqlite` / `sqlx`)**: ideal for indexing sessions across projects, full-text search, token cost analytics, and tree-structured message graphs (parent message IDs for Pi-style branching/forking).
  - *Sweet spot:* SQLite for metadata + session tree graph (or JSONL with `id`/`parent_id` links like Pi).
- **Context Compaction:** Track token usage per turn. When approaching the context threshold (e.g., 75–85%), trigger either automatic or manual (`/compact`) summarization of older turns while preserving pinned system instructions, active file references, and recent tool results.

### 5. Checkpointing & Workspace Isolation
- **Shadow Git Repo (Gemini CLI style):** Before mutating tools run, snapshot working tree state into a hidden git repo (`GIT_DIR` outside the project) so the user's real git history stays untouched while `/restore` works instantaneously.
- **Worktree / VCS Isolation (Optional):** For parallel subagents or multi-tasking, isolate each agent session in a `git worktree` (or Jujutsu `jj` workspace if using `jj`) so concurrent agents never clobber each other's files.

### 6. Extensibility: Skills, Hooks & Project Instructions
- **Project Instructions:** Auto-discover `AGENTS.md` (walking up from `cwd` to repo root + global `~/.config/<harness>/AGENTS.md`).
- **Skills:** On-demand Markdown instruction bundles (`SKILL.md` with YAML frontmatter) injected only when relevant, avoiding system-prompt bloat.
- **Lifecycle Hooks:** Configurable shell commands for `SessionStart`, `BeforeTool`, `AfterTool`, `AfterTurn` with JSON on stdin/stdout to allow/block/modify.

---

## 4. Recommended Rust Crate Stack

| Layer | Recommended Crates | Notes |
| :--- | :--- | :--- |
| **Async Runtime** | `tokio`, `tokio-util` (`CancellationToken`), `futures` | Standard async backbone |
| **CLI & Config** | `clap` (derive), `serde`, `toml`, `directories` | XDG-compliant config/state paths |
| **TUI (if Rust)** | `ratatui`, `crossterm` (`event-stream`), `unicode-width`, `textwrap` | Or `iocraft` for React-like declarative Rust TUI |
| **Markdown & Diffs** | `pulldown-cmark`, `syntect` (or `two-face`), `similar` | Streaming Markdown, syntax highlighting, inline diffs |
| **LLM HTTP & Streaming** | `reqwest` (`rustls-tls`, `stream`), `eventsource-stream` (or `genai` / `rig-core`) | Thin custom adapters give max control over caching & reasoning tokens |
| **Protocols (MCP / ACP)** | `rmcp`, `agent-client-protocol`, `serde_json`, `schemars` | Official MCP & ACP Rust SDKs. `schemars` auto-generates tool JSON schemas from Rust structs |
| **IPC / Server** | `axum` (HTTP+SSE / WS), `tokio::net::UnixListener` (UDS) | Clean daemon transport |
| **Workspace & Search Tools** | `ignore` (ripgrep walker), `grep-searcher`, `globset`, `portable-pty` | Fast `.gitignore`-aware search and PTY command execution |
| **Persistence** | `rusqlite` (bundled) or `sqlx` (sqlite), `uuid` / `ulid` | Single-file zero-setup local DB + JSONL export |
| **Errors & Observability** | `thiserror`, `anyhow`, `tracing`, `tracing-subscriber` (file appender) | **Critical:** Never log to stdout/stderr while TUI is active. Route `tracing` to a rotating log file! |

---

## 5. Suggested Workspace Skeleton

```text
jj-harness/
├── Cargo.toml                  # Workspace root
├── crates/
│   ├── harness-protocol/       # Shared events, commands, JSON-RPC / ACP types
│   ├── harness-core/           # Agent loop, provider trait, tools, policy, compaction, store
│   ├── harness-mcp/            # MCP client integration (rmcp)
│   ├── harness-sandbox/        # macOS Seatbelt & Linux Landlock/bwrap wrappers
│   ├── harness-server/         # Optional UDS / stdio / HTTP+SSE daemon
│   ├── harness-tui/            # Ratatui (or iocraft) frontend (or apps/tui/ if TS/Ink/OpenTUI)
│   └── harness-cli/            # Binary entrypoint (interactive, --headless, --acp, serve)
└── .agents/
    └── research/               # Architecture research & ADRs
```
