# System Architecture

## 1. Core Architectural Decisions

| # | Area | Decision | Key Trade-off / Rationale |
| :--- | :--- | :--- | :--- |
| **1** | **Backend Model** | **Direct LLM Engine** | Rust backend owns the ReAct loop, tool execution, prompt assembly, token accounting, and compaction directly against LLM HTTP APIs. |
| **2** | **TUI Stack** | **`iocraft` (Rust)** | React-like declarative components + Taffy flexbox inside a single native binary, with no Node/Bun runtime and no GC pauses during token streaming. |
| **3** | **Process Topology** | **In-Process First + Transport Trait (`HarnessClient`)** | Fast, zero-plumbing v0.1 running in a single process over `tokio` channels, while enforcing a strict async command + monotonic event-log contract so a persistent daemon (UDS or HTTP+SSE) drops in later with zero core/UI rewrites. |
| **4** | **Core Philosophy** | **Minimal Core + Modular Traits** | Lean, inspectable core loop and 5 foundational tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`), with narrow Rust traits for extensibility (`PolicyEngine`, `LifecycleHook`, `Compactor`, `SessionStore`, MCP, Sandbox). |

---

## 2. Cargo Workspace & Crate Boundaries

```text
jj-harness/
├── Cargo.toml                     # Workspace root (shared dependency versions)
├── crates/
│   ├── harness-protocol/          # Pure types (Command, EventEnvelope, HarnessEvent, Approval) + HarnessClient trait
│   ├── harness-core/              # Runtime, AgentLoop, LlmProvider, Tools, PolicyEngine, ApprovalBroker, SessionStore
│   ├── harness-tui/               # iocraft fullscreen TUI (depends ONLY on harness-protocol)
│   └── harness-cli/               # Thin binary wiring config, file logging, InProcessClient, TUI & headless modes
└── .agents/
    ├── research/                  # Ecosystem investigation
    ├── design/                    # System & subsystem design specs
    └── implementation/            # Milestones & task tracking
```

### Dependency Graph

```text
                   ┌────────────────────┐
                   │    harness-cli     │
                   └────┬──────────┬────┘
                        │          │
             ┌──────────▼──┐    ┌──▼──────────┐
             │ harness-tui │    │harness-core │
             │  (iocraft)  │    │(engine/core)│
             └──────┬──────┘    └──────┬──────┘
                    │                  │
                    └────────►◄────────┘
                             ▼
                   ┌────────────────────┐
                   │  harness-protocol  │
                   └────────────────────┘
```

### Architectural Invariants

1. **Strict UI/Engine Isolation:** `harness-tui` has **no Cargo dependency** on `harness-core`. All interaction flows through `HarnessClient` and `EventEnvelope`.
2. **Backend-Owned Tools:** All filesystem I/O, search, shell execution, and MCP calls execute inside `harness-core`. The TUI never mutates workspace files or spawns shell commands.
3. **Transport-Agnostic Core:** `harness-core` contains no terminal escape codes, no `stdio` framing, and no HTTP server code.
4. **Monotonic Event Log:** Every state transition produces a serialized `EventEnvelope` with a monotonically increasing per-session `seq: u64`. Replay (`after_seq`) works identically in-process, over UDS, or over HTTP+SSE (`Last-Event-ID`).
5. **TUI-Safe Logging:** `tracing` logs are routed exclusively to a rotating log file (or disabled), never to `stdout`/`stderr` while interactive TUI mode is active.

---

## 3. Evolution Path (Zero-Rewrite Upgrades)

Because `harness-core` owns tools, persists monotonic events, and parks approvals in an internal `ApprovalBroker`, future capabilities plug in as sibling crates:

- **`harness-server` (Phase 3):** Wraps `harness-core` in an `axum` HTTP + SSE (or Unix Domain Socket JSON-RPC) daemon and provides `RemoteClient: HarnessClient` for live detach/reattach and multi-client sessions.
- **`harness-acp` (Phase 3):** Thin `stdio` ACP wrapper translating ACP JSON-RPC into `HarnessClient` calls so Zed/Neovim/JetBrains can drive `jj-harness`.
- **`harness-mcp` (Phase 2):** Bridges external MCP servers (`rmcp`) into `harness-core`'s `Tool` trait.
- **`harness-sandbox` (Phase 3):** Wraps `bash` execution in macOS Seatbelt (`sandbox-exec`) or Linux Landlock/Bubblewrap.
