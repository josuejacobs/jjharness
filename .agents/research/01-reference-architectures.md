# 01 — Reference Architectures

An analysis of the three target references — **OpenAI Codex**, **Google Gemini CLI**, and **OpenRouter `create-agent-tui`** — alongside two influential peer harnesses (**OpenCode** and **`pi-coding-agent`**) that highlight important design extremes.

---

## 1. OpenAI Codex (`openai/codex` — `codex-rs`)

OpenAI originally shipped Codex CLI in TypeScript/Node.js + Ink, then executed a ground-up rewrite in **Rust (`codex-rs`)** to achieve instant startup, zero runtime dependencies, lower memory footprint, and native OS sandboxing.

### Workspace Modularity
`codex-rs` is structured as a multi-crate Cargo workspace with strict separation of concerns:
- **`cli`**: Entrypoint, argument parsing, config resolution, and subcommand dispatch.
- **`core`**: Agent loop, session/turn state machine, model provider clients, authentication, tool orchestration, context compaction, and policy enforcement.
- **`protocol`**: Strongly-typed definitions for submissions, events, sessions, turns, and JSON-RPC schemas.
- **`tui`**: Native terminal UI built with **Ratatui** + **Crossterm**.
- **`exec` / `exec-server`**: Non-interactive execution, structured stdout streaming, and sandboxed command execution.
- **`app-server`**: Decoupled server exposing the core engine over **newline-delimited JSON-RPC 2.0** (stdio / WebSocket) so the TUI, IDE extensions, and desktop app act as peer clients.
- **`sandboxing` / `linux-sandbox`**: Platform-native isolation.

### Key Patterns Worth Borrowing
1. **Queue-Driven Decoupling (`SQ` / `EQ`) -> `app-server` Protocol:**  
   Internally, `codex-core` communicates through an asynchronous **SubmissionQueue (SQ)** (inbound commands like user prompts, approval decisions, interrupts) and **EventQueue (EQ)** (outbound streaming deltas, tool start/end, approval requests, turn completion). Evolving this into a JSON-RPC 2.0 `app-server` (`thread/start`, `turn/start`, streaming notifications, bidirectional approval requests) allows the TUI and external GUIs/IDEs to drive the exact same backend.
2. **Inline Viewport & Alternate Screen Policies:**  
   Ratatui traditionally wants the alternate screen buffer, which hides native terminal scrollback. Codex invests heavily in configurable screen buffer policies (`auto` / `always` / `never`) and an **inline viewport** strategy with custom scrollback history management, leveraging Ratatui's scrolling regions and synchronized frame intervals (`TARGET_FRAME_INTERVAL`) to prevent UI freezes during high-velocity streaming.
3. **OS-Level Native Sandboxing:**  
   Rather than relying solely on prompt-level confirmation:
   - **macOS:** Compiles filesystem and network policies into **Apple Seatbelt (`sandbox-exec` / SBPL)** profiles.
   - **Linux:** Combines **Landlock** (filesystem access control), **seccomp** (syscall filtering), and **Bubblewrap (`bwrap`)** (namespace isolation).

---

## 2. Google Gemini CLI (`google-gemini/gemini-cli`)

Gemini CLI is a TypeScript/Node.js monorepo (NPM Workspaces) split into two primary packages: `packages/core` (`@google/gemini-cli-core`) and `packages/cli` (`@google/gemini-cli`).

### Architecture & Layering
- **`packages/core`**: API clients (Gemini API, Vertex AI, OAuth), dynamic prompt assembly (including project memory files like `GEMINI.md`), session & history management, tool registry (`read-file`, `write-file`, `edit`, `read-many-files`, `grep`, `glob`, `shell`, `web-fetch`, `web-search`), MCP server integration, policy engine, and hooks.
- **`packages/cli`**: Interactive TUI built on **React + Ink**, plus non-interactive automation modes (`--output-format json` and `stream-json`) and native **ACP** server mode (`--acp`).

### Key Patterns Worth Borrowing
1. **Ink Rendering Lessons (Flicker Mitigation):**  
   Early Gemini CLI suffered from classic Ink issues under fast LLM streaming: screen flicker, bouncing prompts, and resize artifacts. Google solved this by moving to an **alternate screen buffer** (`ui.useAlternateBuffer`) paired with **incremental rendering** (`ui.incrementalRendering`), while dumping/preserving chat history cleanly on exit. This is an important warning if choosing Ink: out-of-the-box Ink requires non-trivial rendering engineering for streaming agents.
2. **Declarative Policy Engine (TOML):**  
   Instead of ad-hoc `--allowed-tools` flags, Gemini CLI uses a TOML-based **Policy Engine** (`--policy`, `--admin-policy`) that intercepts every tool call (built-in or MCP) and evaluates mode-aware rules (`default`, `autoEdit`, `yolo`, read-only `Plan Mode`).
3. **Deterministic Lifecycle Hooks:**  
   User-defined shell commands/scripts fire synchronously at deterministic points in the agent loop: `SessionStart`, `BeforeModel`, `AfterModel`, `BeforeTool`, `AfterTool`, `AfterAgent`. Hooks allow teams to inject git context, redact PII, run linters, or block unsafe operations without forking the harness.
4. **Shadow-Git Checkpointing (`/restore`):**  
   Before any mutating file tool runs, Gemini CLI snapshots the workspace into a hidden shadow git repository (`~/.gemini/history/`) alongside a conversation state snapshot. Users can roll back both filesystem changes and chat state atomically with `/restore`.
5. **First-Class ACP Support (`--acp`):**  
   Gemini CLI serves as a reference **Agent Client Protocol (ACP)** implementation, allowing editors (Zed, JetBrains, Neovim) or custom harnesses to spawn it as a subprocess and drive it over JSON-RPC 2.0 stdio.

---

## 3. OpenRouter `create-agent-tui` & `@openrouter/agent`

OpenRouter provides official cookbook blueprints and installable agent skills (`OpenRouterTeam/skills`: `create-agent-tui` and `create-headless-agent`) that codify a clean, model-agnostic TypeScript harness pattern.

### Architecture & Philosophy
- **Model-Agnostic Routing (`@openrouter/sdk`):** Treats the LLM provider as a swappable commodity (600+ models behind a unified OpenAI-compatible/OpenRouter API), making runtime model switching (`/model`) a first-class user command.
- **Core Loop Abstraction (`@openrouter/agent`):** Encapsulates the inner agent loop — streaming model handshakes, tool schema binding, multi-step execution, stop conditions, and error handling — completely separately from the TUI.
- **Dual-Mode Design:** Explicitly separates interactive terminal harnesses (`create-agent-tui`, typically React/Ink or OpenTUI) from non-interactive workers (`create-headless-agent`) sharing the same core agent package.
- **Standardized TUI Ergonomics:** Emphasizes ergonomic UX primitives that users now expect out of the box:
  - Configurable tool-display verbosity (compact vs. expanded tool cards)
  - Slash command registry (`/model`, `/new`, `/compact`, `/export`)
  - Session persistence and context compaction
  - Mix of local tools (filesystem, shell) and server-side tools (web search, image gen)

---

## 4. Notable Peer Architectures

### OpenCode (`opencode`)
- **Client-Server HTTP + SSE Architecture:** Runs the core engine as a local or remote HTTP server (`opencode serve`) with an OpenAPI contract for commands (sessions, prompts, model switching, permissions) and **Server-Sent Events (SSE)** for real-time event streaming.
- **TUI Layer (`OpenTUI`):** After hitting performance ceilings with Go/Bubbletea and pure-JS Ink, the OpenCode team built **OpenTUI** — a native **Zig** layout/rendering core (Yoga flexbox + cell diffing) exposed via FFI to TypeScript/SolidJS/React.
- **Takeaway:** Separating the backend into a local server lets TUI, Web UI, desktop apps, and scripts attach concurrently to the same live session.

### Pi (`pi-coding-agent` by Mario Zechner)
- **Minimalist Counter-Philosophy ("Four Tools"):** Rejects feature bloat and hidden prompt engineering. Ships with only four core tools (`read`, `write`, `edit`, `bash`) and a ~150-word inspectable system prompt. Everything else (MCP, subagents, plan mode) is opt-in via extensions.
- **Tree-Structured Sessions:** Persists conversations as branching trees rather than flat linear logs, making backtracking and experimenting effortless.
- **Custom Retained-Mode TUI (`pi-tui`):** Uses differential line/region rendering with synchronized output to avoid flicker without heavy framework overhead.
- **Four Execution Modes:** Interactive TUI, print/one-shot mode, JSON stream mode, and headless JSON-line **RPC mode** for embedding.

---

## Comparative Matrix

| Dimension | OpenAI Codex (`codex-rs`) | Google Gemini CLI | OpenRouter Cookbook | OpenCode | Pi (`pi-coding-agent`) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Backend Language** | Rust | TypeScript (Node.js) | TypeScript (Bun/Node) | TypeScript (Bun) | TypeScript (Node.js) |
| **TUI Stack** | Ratatui + Crossterm | React + Ink (alt buffer) | Ink / OpenTUI | OpenTUI (Zig + Solid/TS) | Custom `pi-tui` |
| **Decoupling Protocol** | SQ/EQ -> JSON-RPC 2.0 (`app-server`) | In-process + `--acp` (JSON-RPC) | Package boundary | HTTP REST + SSE | In-process + JSON-line RPC |
| **Sandboxing** | Seatbelt (macOS), Landlock/seccomp/bwrap (Linux) | Docker / Podman / Seatbelt | App-defined | Permissions + sandbox | Minimal (user-controlled) |
| **Safety / Undo** | Approval flow + sandbox | TOML Policy Engine + Shadow-Git Checkpoints | Approval hooks + stop conditions | Permission rules | Tree branching + extensions |
| **Extensibility** | MCP, Skills, `AGENTS.md` | MCP, Hooks, Extensions, `GEMINI.md` | Tools, Slash Commands, Skills | MCP, Plugins, LSP | TS Extensions, Skills, Packages |
| **Key Lesson** | Single native binary + JSON-RPC server scales across TUI, IDE & Desktop | Policy engine, hooks & checkpoints make agents production-safe; Ink needs alt-buffer care | Model-agnostic gateway + clean interactive/headless split | HTTP+SSE daemon enables multi-client & detach/reattach | Radical simplicity, tree sessions, and transparent context win on debuggability |
