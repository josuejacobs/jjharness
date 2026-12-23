# 04: Architecture RFC (`jj-harness`)

**Status:** Draft (Locked Core Decisions)  
**Date:** December 2026  

---

## 1. Locked Architectural Decisions

| # | Decision | Choice | Rationale |
| :--- | :--- | :--- | :--- |
| **1** | **Backend Execution Model** | **Direct LLM Engine** | Full control over system prompts, streaming deltas, tool execution, token budgets, prompt caching, and compaction. |
| **2** | **TUI Framework** | **`iocraft` (Rust)** | React-like declarative components + Taffy Flexbox inside a single native Rust binary (zero Node/Bun runtime, zero GC pauses). |
| **3** | **Process Topology** | **In-Process + Transport Trait (`HarnessClient`)** | Fast, simple single-process v0.1 over `tokio` channels, with a strict trait + monotonic event-log boundary so a UDS / HTTP+SSE daemon (live detach/reattach) or `--acp` adapter plugs in later without rewriting core or UI. |
| **4** | **Core Philosophy** | **Minimal Core + Modular Traits** | Lean, inspectable agent loop and minimal foundational tools (Pi-inspired), with clean Rust trait seams for Policy, Hooks, Storage, Compaction, Sandbox, and MCP. |

---

## 2. Workspace Layout

```text
jj-harness/
├── Cargo.toml                     # Workspace root
├── crates/
│   ├── harness-protocol/          # Shared Commands, Events (seq-indexed), Approvals, Transport trait
│   ├── harness-core/              # Agent loop, LLM providers, tools, policy, approval broker, store
│   ├── harness-tui/               # iocraft fullscreen TUI (depends ONLY on harness-protocol)
│   └── harness-cli/               # Thin binary: CLI flags, config, wires InProcessClient + TUI / headless
└── .agents/
    └── research/                  # Research docs & this RFC
```

**Future crates (zero changes required to `harness-core` or `harness-tui`):**
- `harness-server`: Persistent daemon over UDS / HTTP+SSE + `RemoteClient` impl of `HarnessClient` (live detach/reattach & multi-client).
- `harness-acp`: Thin `stdio` ACP server wrapper for Zed/Neovim/JetBrains.
- `harness-mcp`: External tool/resource loading via `rmcp`.
- `harness-sandbox`: macOS Seatbelt (`sandbox-exec`) and Linux Landlock/bwrap wrappers.

---

## 3. Dependency Flow & Strict Boundaries

```text
                   ┌────────────────────┐
                   │    harness-cli     │  (wires config, logging, client + UI)
                   └────┬──────────┬────┘
                        │          │
             ┌──────────▼──┐    ┌──▼──────────┐
             │ harness-tui │    │harness-core │
             │  (iocraft)  │    │(loop, tools)│
             └──────┬──────┘    └──────┬──────┘
                    │                  │
                    └────────►◄────────┘
                             ▼
                   ┌────────────────────┐
                   │  harness-protocol  │  (pure data types + HarnessClient trait)
                   └────────────────────┘
```

**Golden Rules:**
1. `harness-tui` **never** depends on `harness-core`. It only sees `harness-protocol` (`HarnessClient`, `Command`, `EventEnvelope`).
2. `harness-core` **never** touches terminal I/O, ANSI codes, or HTTP/stdio transport framing.
3. All workspace tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`) execute inside `harness-core`, never in the TUI.
4. `tracing` logs always go to a file (`~/.local/state/jj-harness/harness.log`), never stdout/stderr while the TUI is running.

---

## 4. Core Protocol & Transport Boundary (`harness-protocol`)

Designing around **async commands + a monotonic, replayable event stream** from day one makes future HTTP+SSE / UDS detach-reattach nearly free:

```rust
pub type SessionId = String;
pub type TurnId = String;
pub type RequestId = String;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,                 // Monotonic per session (enables after_seq replay / SSE Last-Event-ID)
    pub timestamp_ms: u64,
    pub session_id: SessionId,
    pub event: HarnessEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    SubmitPrompt { session_id: SessionId, text: String },
    CancelTurn { session_id: SessionId },
    ResolveApproval { session_id: SessionId, request_id: RequestId, decision: ApprovalDecision },
    SetModel { session_id: SessionId, model: String },
    SetMode { session_id: SessionId, mode: PermissionMode },
    Compact { session_id: SessionId },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HarnessEvent {
    SessionCreated { cwd: PathBuf, model: String, mode: PermissionMode },
    TurnStarted { turn_id: TurnId, prompt: String },
    TextDelta { turn_id: TurnId, delta: String },
    ReasoningDelta { turn_id: TurnId, delta: String },
    ToolCallStarted { turn_id: TurnId, call_id: String, name: String, args: serde_json::Value },
    ApprovalRequested { turn_id: TurnId, request_id: RequestId, call_id: String, tool: String, preview: String },
    ApprovalResolved { request_id: RequestId, decision: ApprovalDecision },
    ToolCallOutputDelta { call_id: String, chunk: String },
    ToolCallFinished { call_id: String, output: String, is_error: bool },
    UsageUpdated { input_tokens: u64, output_tokens: u64, cache_read_tokens: u64 },
    TurnFinished { turn_id: TurnId, stop_reason: StopReason },
    Error { message: String },
}
```

### The `HarnessClient` Transport Trait

```rust
#[async_trait]
pub trait HarnessClient: Send + Sync {
    async fn create_session(&self, req: CreateSessionRequest) -> Result<SessionInfo>;
    async fn list_sessions(&self) -> Result<Vec<SessionInfo>>;
    async fn send_command(&self, cmd: Command) -> Result<()>;
    async fn subscribe(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> Result<Pin<Box<dyn Stream<Item = EventEnvelope> + Send>>>;
}
```

- **Phase 1 (`InProcessClient`):** Holds `Arc<HarnessRuntime>`, appends every `EventEnvelope` to `SessionStore`, broadcasts on `tokio::sync::broadcast`, and replays `seq > after_seq` on subscribe.
- **Phase 2 (`RemoteClient`):** Calls `POST /sessions/{id}/commands` and `GET /sessions/{id}/events?after={seq}` (HTTP+SSE or UDS JSON-RPC) with zero changes to `harness-tui`.

---

## 5. Modular Trait Seams (`harness-core`)

Every subsystem sits behind a narrow, testable trait:

1. **`LlmProvider`:** Streams normalized `LlmStreamEvent`s (`TextDelta`, `ReasoningDelta`, `ToolCallDelta`, `Usage`, `Done`) from any model API.
   - *v0.1 provider:* **OpenAI-compatible Chat Completions SSE** (`reqwest` + `eventsource-stream`), which immediately covers **OpenRouter**, OpenAI, Ollama, and local vLLM via `base_url` + `api_key` + `model`.
   - *Next:* Native Anthropic Messages API (prompt caching + extended thinking) and Gemini API.
2. **`Tool`:**
   ```rust
   #[async_trait]
   pub trait Tool: Send + Sync {
       fn name(&self) -> &str;
       fn description(&self) -> &str;
       fn parameters_schema(&self) -> serde_json::Value;
       fn is_read_only(&self) -> bool;
       async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput>;
   }
   ```
   - *v0.1 built-in tools (5):* `read_file`, `write_file`, `edit_file`, `bash`, `grep` (with head+tail output truncation so massive stdout never blows up context).
3. **`PolicyEngine`:** Evaluates `(tool_name, is_read_only, args, PermissionMode)` → `Allow | Ask | Deny`.
   - Modes: `Plan` (read-only), `Ask` (default: auto-allow reads, prompt on writes/bash), `AutoEdit` (auto-allow workspace edits, prompt on bash), `Yolo` (allow all).
   - Paired with an **`ApprovalBroker`** (`HashMap<RequestId, oneshot::Sender<ApprovalDecision>>`) so pending approvals pause cleanly and survive transport upgrades.
4. **`SessionStore`:** Appends `EventEnvelope`s and loads history.
   - *v0.1 implementation:* Append-only **JSONL** files (`~/.local/share/jj-harness/sessions/<id>.jsonl`), which are human-inspectable, crash-safe, and require zero native build deps.
   - *Later:* SQLite (`rusqlite`) for cross-project search and branching session trees.
5. **`LifecycleHook` & `Compactor`:** No-op default implementations in v0.1, providing clean hook points (`before_model`, `before_tool`, `after_tool`, `after_turn`) and token-budget compaction in Phase 2.

---

## 6. `iocraft` TUI Design (`harness-tui`)

A clean, componentized fullscreen layout driven by `HarnessClient::subscribe(...)`:

```text
┌─ jj-harness ────────── model: anthropic/claude-sonnet-4 ── mode: ask ───────┐
│                                                                              │
│  You                                                                         │
│  Add a unit test for the config loader                                       │
│                                                                              │
│  Assistant                                                                   │
│  I'll inspect `src/config.rs` first to see how settings are parsed.          │
│                                                                              │
│  ▸ read_file  src/config.rs                                          [done]  │
│  ▾ bash       cargo test config                                  [pending]   │
│                                                                              │
│  ┌─ Approval Required ────────────────────────────────────────────────────┐  │
│  │ Run shell command: `cargo test config`                                 │  │
│  │ [a] Allow once   [s] Allow for session   [d] Deny                      │  │
│  └────────────────────────────────────────────────────────────────────────┘  │
├──────────────────────────────────────────────────────────────────────────────┤
│ > Type a prompt or /help...                                                  │
└─ tokens: 1.4k in / 320 out ────────────── Ctrl+C cancel │ Ctrl+Q quit ───────┘
```

### Component Hierarchy
- `App`: Connects `use_future` to `client.subscribe(...)`, reduces incoming `EventEnvelope`s into view state, dispatches keyboard shortcuts via `use_terminal_events`.
- `HeaderBar`: Session ID, active model, permission mode, working directory.
- `TranscriptView` (`ScrollView`): Renders user turns, streaming assistant text, collapsible `ToolCallCard`s.
- `ApprovalBanner`: Shown conditionally when `pending_approval.is_some()`, capturing `a`/`s`/`d` hotkeys.
- `Composer` (`TextInput`): Prompt input + slash command dispatch (`/model`, `/mode`, `/new`, `/clear`, `/help`, `/quit`).
- `StatusBar`: Live spinner while running, token counts, keybinding hints.

---

## 7. Phased Implementation Plan

### Phase 1: Vertical Slice (v0.1)
1. Scaffold Cargo workspace (`harness-protocol`, `harness-core`, `harness-tui`, `harness-cli`).
2. Implement `harness-protocol` types + `HarnessClient` trait.
3. Implement `harness-core`:
   - `InProcessClient` + JSONL `SessionStore`
   - OpenAI-compatible streaming `LlmProvider` (works with OpenRouter, OpenAI, Ollama)
   - Core tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`) with output truncation & `CancellationToken`
   - `DefaultPolicyEngine` + `ApprovalBroker`
   - Agent loop with unit tests (mock `LlmProvider` + mock `Tool`)
4. Implement `harness-tui` with `iocraft` fullscreen UI, streaming output, tool cards, approval bar, and slash commands.
5. Wire `harness-cli` with both interactive TUI mode and `--print` headless mode (great for quick smoke tests!).

### Phase 2: Daily-Driver Ergonomics
- Native Anthropic & Gemini providers (prompt caching, reasoning/thinking blocks).
- `AGENTS.md` project instruction discovery + `Compactor` (`/compact`).
- Shadow-git checkpointing (`/restore`).
- Markdown/diff styling in `harness-tui` + scrollable history polish.
- MCP client integration (`harness-mcp` via `rmcp`) + TOML policy/hooks config.

### Phase 3: Multi-Client, Daemon & Isolation
- `harness-server` (UDS / HTTP+SSE daemon) + `RemoteClient` (live detach/reattach).
- `harness-sandbox` (macOS Seatbelt / Linux Landlock).
- Optional `harness-acp` (`--acp` stdio adapter for editors).
