# Protocol & Core Engine Design

## 1. `harness-protocol` Contracts

### Identifiers & Core Types
- `SessionId(String)` — ULID/UUID identifying a persistent session.
- `TurnId(String)` — Identifier for a single user prompt → assistant completion cycle.
- `RequestId(String)` — Identifier correlating an `ApprovalRequested` event with a `ResolveApproval` command.

### Commands (Client → Backend)
All mutations enter through `HarnessClient::send_command(Command)`:
- `SubmitPrompt { session_id, text }` — Starts a new asynchronous turn (returns immediately; progress streams via events).
- `CancelTurn { session_id }` — Signals the active turn's `CancellationToken` to abort LLM streaming and kill running child processes.
- `ResolveApproval { session_id, request_id, decision }` — Unblocks a parked tool approval (`AllowOnce`, `AllowSession`, `Deny { reason }`).
- `SetModel { session_id, model }` — Hot-swaps the active model for subsequent turns.
- `SetMode { session_id, mode }` — Switches `PermissionMode` (`Plan`, `Ask`, `AutoEdit`, `Yolo`).
- `Compact { session_id }` — Requests explicit context compaction.

### Events (Backend → Client)
Every event is wrapped in an `EventEnvelope`:
```rust
pub struct EventEnvelope {
    pub seq: u64,              // 1-indexed, strictly monotonic per session
    pub timestamp_ms: u64,
    pub session_id: SessionId,
    pub event: HarnessEvent,
}
```
Key `HarnessEvent` variants:
- `SessionCreated { cwd, model, mode }`
- `TurnStarted { turn_id, prompt }`
- `TextDelta { turn_id, delta }`
- `ReasoningDelta { turn_id, delta }`
- `ToolCallStarted { turn_id, call_id, name, args }`
- `ApprovalRequested { turn_id, request_id, call_id, tool, preview }`
- `ApprovalResolved { request_id, decision }`
- `ToolCallOutputDelta { call_id, chunk }`
- `ToolCallFinished { call_id, output, is_error }`
- `UsageUpdated { input_tokens, output_tokens, cache_read_tokens }`
- `ModeChanged { mode }` / `ModelChanged { model }`
- `TurnFinished { turn_id, stop_reason }`
- `Error { message }`

### `HarnessClient` Trait
```rust
#[async_trait]
pub trait HarnessClient: Send + Sync {
    async fn create_session(&self, req: CreateSessionRequest) -> Result<SessionInfo>;
    async fn get_session(&self, session_id: &SessionId) -> Result<SessionInfo>;
    async fn list_sessions(&self) -> Result<Vec<SessionInfo>>;
    async fn send_command(&self, cmd: Command) -> Result<()>;
    async fn subscribe(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> Result<EventStream>;
}
```
**Subscribe Semantics:** Returns all persisted events with `seq > after_seq` followed seamlessly by live events without gaps or duplicates.

---

## 2. `harness-core` Modular Traits

### `LlmProvider`
Normalizes streaming chat completions across providers into a unified `LlmEvent` stream:
- `TextDelta(String)`
- `ReasoningDelta(String)`
- `ToolCallDelta { index, id, name, arguments_delta }`
- `Usage(TokenUsage)`
- `Done(StopReason)`

**v0.1 Implementation:** `OpenAiCompatProvider` (OpenAI Chat Completions SSE via `reqwest` + `eventsource-stream`). Works out of the box with OpenRouter, OpenAI, Ollama, and local vLLM via `base_url` + `api_key` + `model`.

### `Tool` & `ToolRegistry`
```rust
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> serde_json::Value;
    fn is_read_only(&self) -> bool;
    fn approval_preview(&self, args: &serde_json::Value) -> String;
    async fn execute(&self, ctx: &ToolContext, args: serde_json::Value) -> Result<ToolOutput>;
}
```
**v0.1 Built-in Tools (5):**
1. `read_file` *(read-only)* — Reads a workspace file with optional `start_line` / `end_line` pagination and line numbers.
2. `write_file` *(mutating)* — Creates or overwrites a file (creating parent directories as needed).
3. `edit_file` *(mutating)* — Exact search-and-replace edit with uniqueness check (refuses ambiguous edits) and unified diff preview.
4. `bash` *(mutating)* — Runs a shell command in `cwd` with timeout, `CancellationToken` kill-on-cancel, and head+tail output truncation.
5. `grep` *(read-only)* — Recursive regex/literal search across workspace respecting `.gitignore` with match/line caps.

### `PolicyEngine` & `ApprovalBroker`
- `PolicyEngine::evaluate(tool_name, is_read_only, args, mode, session_allowlist) -> PolicyDecision` (`Allow`, `Ask`, `Deny(reason)`).
- Mode matrix:
  - `Plan`: Read-only tools `Allow`; all mutating tools `Deny`.
  - `Ask` (default): Read-only tools `Allow`; mutating tools `Ask` (unless tool is in `session_allowlist`).
  - `AutoEdit`: Read-only + file edit/write tools `Allow`; `bash` `Ask`.
  - `Yolo`: All tools `Allow`.
- `ApprovalBroker`: Stores `HashMap<RequestId, oneshot::Sender<ApprovalDecision>>`. When `PolicyEngine` returns `Ask`, the loop registers a request ID, emits `ApprovalRequested`, and `tokio::select!`s between the `oneshot` receiver and `CancellationToken`.

### `SessionStore`
- `create_session(info)`, `append_event(envelope)`, `load_events(session_id, after_seq)`, `list_sessions()`.
- **v0.1 Implementation:** `JsonlSessionStore` (append-only `.jsonl` per session + `meta.json` index) and `MemorySessionStore` (for fast unit tests).

### `LifecycleHook` & `Compactor`
- `LifecycleHook`: Async hooks for `before_model`, `before_tool`, `after_tool`, `after_turn` (allowing context injection or deterministic tool blocking).
- `Compactor`: Evaluates token/message thresholds and summarizes older turns when triggered manually (`/compact`) or automatically.

---

## 3. Agent Loop Execution Flow

1. Receive `Command::SubmitPrompt` → reject if a turn is already active for that session.
2. Spawn turn task with a fresh `CancellationToken`, emit `TurnStarted`, append user message to conversation history.
3. Loop (up to `max_steps`, default 30):
   a. Run `LifecycleHook::before_model`.
   b. Call `LlmProvider::stream(request)` and forward `TextDelta` / `ReasoningDelta` / `UsageUpdated` events while assembling any tool calls.
   c. Append assistant message (text + tool calls) to history.
   d. If no tool calls → emit `TurnFinished { stop_reason }` and exit loop.
   e. For each tool call:
      - Emit `ToolCallStarted`.
      - Run `LifecycleHook::before_tool` and `PolicyEngine::evaluate`.
      - If `Ask`, await `ApprovalBroker` (recording `AllowSession` into session allowlist if chosen).
      - If denied, emit `ToolCallFinished { is_error: true }` and feed denial reason back to model.
      - Otherwise execute `Tool::execute` under `CancellationToken`, truncate oversized output, run `LifecycleHook::after_tool`, emit `ToolCallFinished`, and append tool result message to history.
   f. Repeat loop.
4. On cancellation, abort active HTTP stream or child process, emit `TurnFinished { stop_reason: Cancelled }`, and release the turn lock.
