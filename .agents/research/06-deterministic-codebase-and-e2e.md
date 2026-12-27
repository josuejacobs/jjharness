# 06: Deterministic Codebase Engineering & E2E Testing (`jj-harness`)

**Date:** December 2026
**Scope:** Concrete blueprint for evolving `jj-harness` into a self-governing, high-determinism Rust codebase with strict static gates, contract/property/mutation tests, and offline-first local and CI E2E testing.
**Constraint:** Research and implementation roadmap only. No Rust source files are modified by this document.

---

## Executive Summary

When AI agents author and refactor code, prose guidelines degrade as context grows. Every invariant left to agent judgment consumes tokens, invites drift, and fails inconsistently. Pushing judgment into deterministic tooling (the Rust type system, compiler lints, structural AST rules, dependency boundary assertions, contract suites, and fast offline E2E harnesses) turns correctness into a binary signal that agents can verify in seconds.

### Current Workspace Baseline (Audited December 2026)

Inspecting `Cargo.toml`, `crates/harness-protocol`, `crates/harness-core`, `crates/harness-tui`, `crates/harness-cli`, `AGENTS.md`, and `.agents/design/` reveals a clean 4-crate architecture (7,599 total lines of Rust across 23 files) with several concrete gaps that deterministic tooling can close immediately:

| Dimension | Current State in `jj-harness` | Key Findings & Gaps |
| :--- | :--- | :--- |
| **Workspace layout** | 4 crates (`harness-protocol`, `harness-core`, `harness-tui`, `harness-cli`), clean intended DAG | Architecture invariants live only in `.agents/design/architecture.md`, with no automated check preventing `harness-tui` from importing `harness-core`. |
| **Type safety** | `SessionId`, `TurnId`, `RequestId` are `String` type aliases (`crates/harness-protocol/src/lib.rs`) | Swapping IDs compiles silently. Unvalidated `SessionId` is joined straight into paths in `JsonlSessionStore::session_dir` (`store.rs:94`). `ChatMessage`, `UiState`, and `ComposerProps` allow illegal state combinations. API keys derive `Debug` unredacted. |
| **Static analysis** | No `[workspace.lints]`, no `clippy.toml`, no `rustfmt.toml`, no `deny.toml`, no `sgconfig.yml` | Running `rustc -W unreachable-pub` reports **10 unreachable `pub` items** in `harness-cli`. Import auditing shows **2 unused direct dependencies**: `thiserror` in `harness-core/Cargo.toml` and `tracing` in `harness-tui/Cargo.toml`. `tokio` enables `features = ["full"]` workspace-wide. |
| **MSRV accuracy** | `Cargo.toml` declares `rust-version = "1.75"` | Resolved `Cargo.lock` already requires at least **Rust 1.89.0** (`uuid` 1.89.0, `ignore` and `globset` 1.88). No CI job verifies MSRV. |
| **Test coverage** | **43 inline unit tests** (3 protocol, 25 core, 8 TUI, 7 CLI) | **0 integration test suites** (`tests/`), **0 tests** for `OpenAiCompatProvider`, **0 tests** for `harness-cli/src/headless.rs` or `main.rs`, **0 PTY TUI tests**, **0 snapshot/property/mutation tests**. |
| **Known subtle bugs exposed by audit** | Discovered during static inspection | `UiState::session_short_id()` (`crates/harness-tui/src/state.rs:131`) slices `&self.session_id[len - 8..]` by byte index, which panics on non-ASCII session IDs. `--max-steps 0` silently completes with zero LLM calls. |
| **CI / automation** | No `.github/workflows/` files exist yet | No automated fmt, clippy, deny, nextest, snapshot, or E2E gates run on PRs or pushes. |

---

## 1. Codebase Shape: Making Illegal States Unrepresentable & Deepening Boundaries

The cheapest bug to catch is one that fails to compile. Before adding runtime checks or LLM instructions, reshape core types so invalid transitions and misrouted values cannot be constructed.

### 1.1 High-Value Type-Safety Upgrades in `jj-harness`

#### A. Validated Newtype Identifiers (Replacing `String` Aliases)

`.agents/design/protocol-and-core.md` already specifies `SessionId(String)`, `TurnId(String)`, and `RequestId(String)`, yet `crates/harness-protocol/src/lib.rs:16-22` implements them as `pub type` aliases and leaves `call_id` as bare `String`. Today, passing a `call_id` where a `RequestId` is expected compiles without warning, and `JsonlSessionStore::session_dir(&self, session_id: &str)` (`crates/harness-core/src/store.rs:94`) performs `self.root.join(session_id)` directly on CLI `--session` input without rejecting `..` or path separators.

Replace all four with `#[serde(transparent)]` newtypes in `harness-protocol`:

```rust
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct SessionId(String);

impl SessionId {
    /// Validate an external session ID so it is non-empty and safe as a single path segment.
    pub fn parse(raw: impl Into<String>) -> Result<Self, ProtocolError> {
        let s = raw.into();
        let valid = !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
        if !valid {
            return Err(ProtocolError::InvalidRequest(format!(
                "invalid session id '{s}': must be 1..=128 ASCII [A-Za-z0-9_-]"
            )));
        }
        Ok(Self(s))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for SessionId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
```

Applying the same pattern to `TurnId`, `RequestId`, and `CallId` eliminates three classes of bugs at once:
1. Confusing `session_id`, `turn_id`, `request_id`, and `call_id` across `Command`, `HarnessEvent`, and `ApprovalBroker`.
2. Path traversal via `--session ../../etc` in `JsonlSessionStore`.
3. Non-ASCII byte-slice panics in `UiState::session_short_id()`, since ASCII validation makes tail slicing safe (though `.chars().rev().take(8)` is still cleaner defensively).

#### B. 1-Indexed Sequence Numbers (`EventSeq`)

`EventEnvelope.seq` (`crates/harness-protocol/src/lib.rs:195`) documents "`seq` is strictly monotonic (1-indexed) per session", while `SessionInfo.last_seq` uses `0` to mean "no events yet". Using `NonZeroU64` makes a zero-sequenced `EventEnvelope` unrepresentable:

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EventSeq(std::num::NonZeroU64);

impl EventSeq {
    pub const FIRST: Self = Self(std::num::NonZeroU64::MIN);

    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}
```

`SessionInfo.last_seq` becomes `Option<EventSeq>` (or stays `u64` on the wire with `#[serde(default)]` if preserving backward compatibility with existing `meta.json` files), and `subscribe(id, after_seq: Option<EventSeq>)` removes sentinel `0` checks throughout `store.rs` and `runtime.rs`.

#### C. Algebraic `ChatMessage` Enum (Replacing Bag-of-Optionals)

`crates/harness-core/src/types.rs:47-58` represents all four message roles in one flat struct with `reasoning: Option<String>`, `tool_calls: Vec<ToolCall>`, `tool_call_id: Option<String>`, and `tool_name: Option<String>`. Because invalid combinations are representable, `openai_compat.rs:163` falls back to `msg.tool_call_id.clone().unwrap_or_default()` and `gemini.rs:235` falls back to `msg.tool_name.as_deref().unwrap_or("tool")`.

Convert `ChatMessage` into an internally tagged enum:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum ChatMessage {
    System {
        content: String,
    },
    User {
        content: String,
    },
    Assistant {
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        tool_call_id: CallId,
        tool_name: String,
        content: String,
    },
}
```

Every provider (`OpenAiCompatProvider`, `GeminiProvider`, future `AnthropicProvider`) now matches exhaustively with zero fallback defaults.

#### D. Explicit Lifecycle State Machines in `UiState`, `Composer`, and `SessionState`

Three places currently track mutually dependent states using independent booleans and `Option`s:

1. **`UiState` (`crates/harness-tui/src/state.rs:69-82`)**: `turn_running: bool`, `pending_approval: Option<PendingApproval>`, `streaming_text: String`, and `streaming_reasoning: String` can drift out of sync. Replace them with a `TurnPhase` enum:
   ```rust
   pub enum TurnPhase {
       Idle,
       Running(ActiveTurn),
   }

   pub struct ActiveTurn {
       pub streaming_text: String,
       pub streaming_reasoning: String,
       pub pending_approval: Option<PendingApproval>,
   }
   ```
   Transitioning to `TurnPhase::Idle` on `TurnFinished` makes lingering approvals or unflushed buffers structurally impossible.

2. **`ComposerProps` (`crates/harness-tui/src/components.rs:344-349`)**: `has_focus: bool` and `disabled_hint: Option<String>` are always inverses of each other. Replacing them with `ComposerMode::Active { value: String }` vs `ComposerMode::Disabled { hint: String }` eliminates the contradictory focused-and-disabled state.

3. **`SessionState` (`crates/harness-core/src/runtime.rs:58-64`)**: `active_cancel: Option<CancellationToken>` implicitly represents whether a turn is running. Modeling `TurnLifecycle::Idle` vs `TurnLifecycle::Running { turn_id: TurnId, cancel: CancellationToken }` clarifies ownership and prepares for future per-turn cancellation commands.

#### E. Refinement & Security Newtypes

| Current Representation | Problem in Current Code | Target Newtype / Refinement |
| :--- | :--- | :--- |
| `resolve_path(...) -> Result<PathBuf>` (`tools/mod.rs:42`) | Nothing prevents a new tool from calling `tokio::fs` on an unvalidated `PathBuf`. | `WorkspacePath(PathBuf)` with private inner field, constructible only via `WorkspacePath::resolve(cwd, raw)`. |
| `api_key: String` / `Option<String>` (`gemini.rs`, `openai_compat.rs`, `provider/mod.rs`, `cli/config.rs`) | All four config structs derive `Debug`, risking accidental secret printing in tracing/panics. | `SecretString(String)` with manual `Debug` printing `"[REDACTED]"` and explicit `.expose_secret()` accessor. |
| `max_steps_per_turn: usize` (`runtime.rs:43`, `cli/main.rs:77`) | `--max-steps 0` skips the `0..0` loop and exits `StopReason::Completed` with zero LLM calls. | `NonZeroUsize` (supported natively by `clap` value parsing). |
| `prompt: String` in `Command::SubmitPrompt` | Checked ad hoc inside `handle_submit_prompt` (`runtime.rs:285`). | `NonEmptyText` validated at command construction / deserialization. |
| Hardcoded tool name strings `"write_file" \| "edit_file"` (`traits.rs:163`, `state.rs:297`) | Silent policy/UI mismatch if a tool is renamed. | `ToolCapability` enum (`ReadOnly`, `WorkspaceWrite`, `ShellExec`, `External`) on `Tool` trait instead of boolean `is_read_only()` + string matching in `DefaultPolicyEngine`. |

That last point is especially clean: replacing `fn is_read_only(&self) -> bool` with `fn capability(&self) -> ToolCapability` lets `DefaultPolicyEngine` match exhaustively on `ToolCapability` without hardcoding `"write_file" | "edit_file"` inside `PermissionMode::AutoEdit`.

### 1.2 Deep Modules, Visibility Narrowing & Boundary Hygiene

John Ousterhout's "deep modules" principle (narrow, stable public interfaces hiding substantial implementation complexity) is ideal for AI-maintained codebases because agents only need to hold small interfaces in context.

Concrete structural improvements for `jj-harness`:

1. **Decompose `crates/harness-core/src/runtime.rs` (1,385 LOC)**:
   - `runtime.rs` currently mixes session state locking, event hydration (`hydrate_from_events`), streaming tool-call delta assembly (`ToolCallBuilder`), the ~450-line `run_turn` loop, `InProcessClient`, and 400 lines of tests.
   - Split into an internal directory module `crates/harness-core/src/runtime/` with `mod.rs` (public `HarnessConfig`, `HarnessRuntime`, `InProcessClient`), `session.rs` (`SessionEntry`, `emit`), `hydration.rs` (`hydrate_from_events`), and `turn.rs` (turn step execution and tool dispatch helper to eliminate the 5 repeated "emit error + push tool result" blocks at lines 480-690).
   - Keep `session`, `hydration`, and `turn` private (`mod`, not `pub mod`) so external callers see one cohesive facade.

2. **Single Canonical Import Path in `harness-core/src/lib.rs`**:
   - Currently `crates/harness-core/src/lib.rs` marks all 7 submodules `pub mod` AND re-exports their items at crate root. That creates dual import paths (`harness_core::runtime::HarnessRuntime` and `harness_core::HarnessRuntime`) and blinds `rustc`'s `dead_code` lint to unused public items inside submodules.
   - Keep submodules private by default (`mod approval`, `mod runtime`, `mod store`, `mod traits`, `mod types`), exposing only curated crate-root re-exports (plus `pub mod tools` or `pub mod provider` only if namespacing adds clarity).

3. **Consolidate Provider Defaults & Shared SSE Plumbing**:
   - `DEFAULT_OPENROUTER_URL` is duplicated as a literal in `provider/openai_compat.rs:30` and `provider/mod.rs:24`. The `"X-Title": "jj-harness"` header is added in three places: `provider/openai_compat.rs:32`, `provider/mod.rs:193`, and `harness-cli/src/config.rs:137`. Move all provider default URLs, models, and headers exclusively into `harness-core::provider`.
   - `openai_compat.rs` and `gemini.rs` duplicate ~70 lines of `reqwest` send + `CancellationToken` select + HTTP status check + `eventsource()` + `mpsc::channel` + `unfold` boilerplate. Extract a private `provider/sse.rs` helper before implementing `anthropic.rs` in M5.

4. **Resolve Protocol / Provider Drift Explicitly**:
   - `ProviderKind::Anthropic` (`provider/mod.rs:38`) is accepted by `clap` and then rejected at runtime in `build_provider` (`provider/mod.rs:219`). Either keep `ProviderKind` strictly to implemented backends until M5 ships `anthropic.rs`, or split `ImplementedProvider` from planned metadata so invalid CLI combinations fail at parse time with clear guidance.
   - `HarnessEvent::ToolCallOutputDelta` (`harness-protocol/src/lib.rs:236`) is handled by `harness-tui` but never emitted by `harness-core` (`bash.rs` buffers output until completion). Either stream `bash` stdout/stderr chunks incrementally or track unused protocol variants explicitly with an integration test so dead protocol paths do not accumulate.

### 1.3 Deleting Dead Code & Unused Surface Area

Agents imitate whatever already exists in a repository. Dead constructors, unused constants, and over-broad `pub` items act as false examples. Our workspace audit found these concrete cleanup candidates:

- **Unused direct dependencies**:
  - `thiserror.workspace = true` in `crates/harness-core/Cargo.toml` (zero references in `crates/harness-core/src/`).
  - `tracing.workspace = true` in `crates/harness-tui/Cargo.toml` (zero references in `crates/harness-tui/src/`).
- **10 `unreachable_pub` items in `crates/harness-cli`**:
  - `ResolvedProvider`, `into_provider_config`, `display_base_url`, `ProviderInputs`, `resolve_provider`, `default_sessions_dir`, `default_log_file` in `crates/harness-cli/src/config.rs`.
  - `HeadlessOptions`, `run_headless` in `crates/harness-cli/src/headless.rs`.
  - `init_file_logging` in `crates/harness-cli/src/logging.rs`.
  - All should become `pub(crate)` (unless extracted into a small `harness-cli` library target if needed for in-process CLI tests, though black-box binary E2E tests are preferable).
- **Unused public items inside `harness-core`**:
  - `OpenAiCompatConfig::openrouter` and `OpenAiCompatConfig::openai` (`crates/harness-core/src/provider/openai_compat.rs:28-44`).
  - `InProcessClient::runtime(&self)` (`crates/harness-core/src/runtime.rs:845`), which also breaks encapsulation of `HarnessClient`.
  - `ProviderKind::ALL` and `ProviderConfig::resolved_base_url` (`crates/harness-core/src/provider/mod.rs:58, 151`).
  - `DEFAULT_ANTHROPIC_URL` and `DEFAULT_ANTHROPIC_MODEL` (`crates/harness-core/src/provider/mod.rs:26, 30`).

### 1.4 AST-Based Codemods & Structural Rules for Rust (`ast-grep`)

Text regexes break on multiline Rust expressions, comments, and string literals. When migrating patterns across the workspace (for example, adopting `SessionId::parse`, moving `ChatMessage::user(...)` to enum variants, or removing `.unwrap()` calls), combine three complementary tools:

1. **`ast-grep` (`sg`)**: Tree-sitter AST pattern matching, custom structural lints (`ast-grep scan`), and declarative codemods (`ast-grep scan --rewrite`), running in under 100ms on a workspace of this size.
2. **`cargo clippy --fix`**: Compiler-verified auto-fixes for idioms (such as the 5 `clippy::unnested_or_patterns` and `clippy::cast_lossless` diagnostics found in `crates/harness-tui/src/app.rs`).
3. **`rust-analyzer` Structural Search & Replace (SSR)**: Use when a codemod requires type resolution (for example, rewriting `.id` only on `SessionInfo` and not on `ToolCall`), since `ast-grep` is syntax-only.

#### Concrete `ast-grep` Configuration for `jj-harness`

Place `sgconfig.yml` at the repository root:

```yaml
# sgconfig.yml
ruleDirs:
  - .config/ast-grep/rules
testConfigs:
  - testDir: .config/ast-grep/tests
```

Three high-signal structural lint rules tailored to `jj-harness` invariants:

```yaml
# .config/ast-grep/rules/no-stdio-macros-in-libs.yml
id: no-stdio-macros-in-libs
language: Rust
severity: error
message: "Do not write to stdout/stderr directly in library crates. Use tracing (file-backed) or HarnessEvent."
files:
  - "crates/harness-protocol/src/**/*.rs"
  - "crates/harness-core/src/**/*.rs"
  - "crates/harness-tui/src/**/*.rs"
rule:
  any:
    - pattern: println!($$$ARGS)
    - pattern: print!($$$ARGS)
    - pattern: eprintln!($$$ARGS)
    - pattern: eprint!($$$ARGS)
    - pattern: dbg!($$$ARGS)
```

```yaml
# .config/ast-grep/rules/no-side-effects-in-tui.yml
id: no-side-effects-in-tui
language: Rust
severity: error
message: "harness-tui must never perform filesystem or subprocess I/O (Architectural Invariant #2)."
files:
  - "crates/harness-tui/src/**/*.rs"
rule:
  any:
    - pattern: std::fs::$FN($$$ARGS)
    - pattern: tokio::fs::$FN($$$ARGS)
    - pattern: std::process::Command::new($$$ARGS)
    - pattern: tokio::process::Command::new($$$ARGS)
```

```yaml
# .config/ast-grep/rules/no-raw-tool-result-fallback.yml
id: no-direct-env-var-outside-cli
language: Rust
severity: error
message: "Read environment variables only in harness-cli composition root and pass explicit config structs."
files:
  - "crates/harness-protocol/src/**/*.rs"
  - "crates/harness-core/src/**/*.rs"
  - "crates/harness-tui/src/**/*.rs"
rule:
  any:
    - pattern: std::env::var($$$ARGS)
    - pattern: std::env::var_os($$$ARGS)
```

Add snapshot tests for each rule under `.config/ast-grep/tests/` and run `ast-grep test && ast-grep scan` in CI so custom rules never silently break.

---

## 2. Static Analysis: Self-Governing Workspace Guardrails

Static analysis turns conventions into instant, zero-token compiler errors. Configure every tool once at the workspace root so every current and future crate (`harness-mcp`, `harness-server`, `harness-sandbox`, `harness-acp`) inherits the same floor automatically.

### 2.1 Strict Workspace Lints (`Cargo.toml`)

Running `cargo clippy --workspace --all-targets -- -W clippy::pedantic` on the current repository surfaced only a small set of actionable items (`unnested_or_patterns`, `cast_lossless`, `missing_errors_doc`), which means turning on strict workspace lints has low migration friction today and prevents future entropy.

Add `[workspace.lints]` to the root `Cargo.toml`:

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
unreachable_pub = "warn"
missing_debug_implementations = "warn"
rust_2018_idioms = { level = "warn", priority = -1 }

[workspace.lints.clippy]
# Correctness & bugs
correctness = { level = "deny", priority = -1 }
suspicious = { level = "deny", priority = -1 }
perf = { level = "warn", priority = -1 }
complexity = { level = "warn", priority = -1 }
style = { level = "warn", priority = -1 }

# Pedantic with noisy-for-agents lints explicitly relaxed
pedantic = { level = "warn", priority = -1 }
module_name_repetitions = "allow"
missing_errors_doc = "allow"
missing_panics_doc = "allow"
must_use_candidate = "allow"
doc_markdown = "allow"
similar_names = "allow"

# High-ROI restriction lints
dbg_macro = "deny"
todo = "deny"
unimplemented = "deny"
unwrap_used = "deny"
expect_used = "warn"
exit = "deny"
print_stdout = "deny"
print_stderr = "deny"
wildcard_dependencies = "deny"
disallowed_methods = "deny"
disallowed_types = "deny"
await_holding_lock = "deny"
large_futures = "warn"
```

Then add this two-line stanza to every member `Cargo.toml` (`harness-protocol`, `harness-core`, `harness-tui`, `harness-cli`):

```toml
[lints]
workspace = true
```

**Handling `harness-cli` stdout/stderr cleanly:** Because `headless.rs` already writes via `writeln!(stdout, ...)` rather than `println!`, only `main.rs` (`--list-sessions`) calls `println!`. Either switch `main.rs` to `writeln!(io::stdout(), ...)` or annotate that single display helper with `#[allow(clippy::print_stdout)]`. That keeps `print_stdout = "deny"` active everywhere else without sacrificing CLI clarity.

**Handling `ApprovalBroker` mutex poisoning:** `crates/harness-core/src/approval.rs` currently calls `.lock().expect("approval broker mutex poisoned")`. With `expect_used = "warn"`, either switch `ApprovalBroker`'s internal lock to `parking_lot::Mutex` (non-poisoning, already in `Cargo.lock` via `iocraft` and `tokio`!) or recover via `.unwrap_or_else(PoisonError::into_inner)`.

### 2.2 Deterministic Formatting (`rustfmt.toml`)

Keep `rustfmt.toml` restricted to **stable** options so neither CI nor local agent runs require nightly rustfmt:

```toml
# rustfmt.toml
edition = "2021"
max_width = 100
newline_style = "Unix"
use_field_init_shorthand = true
use_try_shorthand = true
```

Enforce `cargo fmt --all -- --check` as the first CI step (~200ms).

### 2.3 Custom Lint Rules: Three-Tier Strategy

| Tier | Mechanism | Cost | Best Used For in `jj-harness` |
| :--- | :--- | :--- | :--- |
| **Tier 1** | `clippy.toml` (`disallowed-methods`, `disallowed-types`, test allowances) | Zero extra build time (runs inside `cargo clippy`) | Banning `std::thread::sleep` in async crates, banning `std::env::set_var` (unsound in multithreaded tests), banning `reqwest::blocking::Client`, banning `std::fs` inside `harness-tui`. |
| **Tier 2** | `ast-grep` (`sgconfig.yml`) | <100ms, no nightly | Crate-path-scoped syntax rules (`no-stdio-macros-in-libs`, `no-side-effects-in-tui`), mechanical codemods. |
| **Tier 3** | `cargo-dylint` | Pins nightly rustc, compiles custom lint dylib | Defer until needed. Only adopt if type-level newtypes + Tier 1 + Tier 2 leave a semantic gap (for example, proving a custom taint flow across HIR). |

#### Concrete Workspace `clippy.toml`

```toml
# clippy.toml (workspace root)
msrv = "1.89.0"
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-dbg-in-tests = true
too-many-lines-threshold = 120

disallowed-types = [
    { path = "reqwest::blocking::Client", allow-invalid = true, reason = "Use async reqwest::Client inside tokio runtime" },
]

disallowed-methods = [
    { path = "std::thread::sleep", reason = "Do not block tokio worker threads; use tokio::time::sleep in async code or event-driven waits in tests" },
    { path = "std::env::set_var", reason = "Mutating process env is unsound across concurrent tests; inject configuration structs instead" },
    { path = "std::env::remove_var", reason = "Mutating process env is unsound across concurrent tests; inject configuration structs instead" },
    { path = "std::process::exit", reason = "Return std::process::ExitCode from main so destructors and terminal cleanup run" },
]
```

And a crate-local `crates/harness-tui/clippy.toml` (remembering that a crate-local `clippy.toml` replaces the root file, so repeat shared entries or keep TUI-specific restrictions in `ast-grep` to avoid duplication). Keeping shared rules in root `clippy.toml` and crate-path-scoped restrictions in `.config/ast-grep/rules/` avoids duplicating `clippy.toml` across crates.

### 2.4 Enforcing Architecture & Import Boundaries

#### A. Zero-Dependency `cargo metadata` DAG Invariant Test

`.agents/design/architecture.md` states five non-negotiable architectural invariants. Enforce the crate-dependency DAG deterministically as a fast Rust integration test in `crates/harness-cli/tests/architecture_boundaries.rs` (running in every `cargo test` and CI run):

```rust
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::process::Command;

fn transitive_deps(graph: &BTreeMap<String, Vec<String>>, root: &str) -> BTreeSet<String> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::from([root.to_string()]);
    while let Some(pkg) = queue.pop_front() {
        if let Some(deps) = graph.get(&pkg) {
            for dep in deps {
                if visited.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }
    visited
}

#[test]
fn workspace_dependency_boundaries_hold() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .output()
        .expect("run cargo metadata");
    assert!(output.status.success());

    let meta: serde_json::Value = serde_json::from_slice(&output.stdout).expect("parse metadata");
    // Map package id -> package name and normal (non-dev) dependency graph
    let id_to_name: BTreeMap<String, String> = meta["packages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["id"].as_str().unwrap().to_string(), p["name"].as_str().unwrap().to_string()))
        .collect();

    let mut normal_graph: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in meta["resolve"]["nodes"].as_array().unwrap() {
        let pkg = id_to_name[node["id"].as_str().unwrap()].clone();
        let deps = node["deps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| {
                d["dep_kinds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|k| k["kind"].is_null())
            })
            .map(|d| id_to_name[d["pkg"].as_str().unwrap()].clone())
            .collect();
        normal_graph.insert(pkg, deps);
    }

    // Invariant #1: harness-tui never depends on harness-core or HTTP/tool crates
    let tui_deps = transitive_deps(&normal_graph, "harness-tui");
    for forbidden in ["harness-core", "reqwest", "eventsource-stream", "ignore", "similar"] {
        assert!(
            !tui_deps.contains(forbidden),
            "Architectural violation: harness-tui transitively depends on {forbidden}"
        );
    }

    // Invariant #3: harness-core never depends on UI/CLI crates
    let core_deps = transitive_deps(&normal_graph, "harness-core");
    for forbidden in ["harness-tui", "iocraft", "crossterm", "clap", "directories"] {
        assert!(
            !core_deps.contains(forbidden),
            "Architectural violation: harness-core transitively depends on {forbidden}"
        );
    }

    // Protocol purity: harness-protocol has zero runtime, HTTP, or UI dependencies
    let proto_deps = transitive_deps(&normal_graph, "harness-protocol");
    for forbidden in ["harness-core", "harness-tui", "tokio", "reqwest", "iocraft", "crossterm"] {
        assert!(
            !proto_deps.contains(forbidden),
            "Architectural violation: harness-protocol transitively depends on {forbidden}"
        );
    }
}
```

This single 70-line test requires zero third-party tools, runs in ~150ms, checks **transitive** normal dependencies (while still allowing `harness-cli` dev-dependencies), and immediately blocks any PR that violates `.agents/design/architecture.md`.

#### B. `cargo-deny` (`deny.toml`, version 2)

`cargo-deny` enforces supply-chain security, license compliance, source pinning, and banned crates (such as `openssl-sys`, which would break the static Linux musl release builds planned in `.agents/research/05-homebrew-distribution.md`):

```toml
# deny.toml
version = 2

[graph]
targets = [
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "x86_64-unknown-linux-gnu",
    "x86_64-unknown-linux-musl",
    "aarch64-unknown-linux-musl",
]
all-features = true

[advisories]
version = 2
yanked = "deny"
ignore = []

[licenses]
version = 2
confidence-threshold = 0.93
allow = [
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Unicode-3.0",
    "Zlib",
    "CDLA-Permissive-2.0",
]

[bans]
multiple-versions = "warn"
wildcards = "deny"
highlight = "all"
deny = [
    { crate = "openssl", reason = "Use rustls-tls to preserve static musl builds and avoid system OpenSSL" },
    { crate = "openssl-sys", reason = "Use rustls-tls to preserve static musl builds and avoid system OpenSSL" },
]

[sources]
unknown-registry = "deny"
unknown-git = "deny"
allow-registry = ["https://github.com/rust-lang/crates.io-index"]
allow-git = []
```

#### C. `tokio` Feature Minimization

Root `Cargo.toml` currently declares `tokio = { version = "1", features = ["full"] }`. That exposes `tokio::fs`, `tokio::process`, and `tokio::net` inside `harness-tui` and compiles unused features (such as `parking_lot` / `io-std` / `net` where unneeded). Switch root `Cargo.toml` to `tokio = { version = "1", default-features = false }` and enable exact features per crate:

- `harness-tui`: `features = ["sync", "time", "macros"]` (no `fs`, no `process`, no `net`!)
- `harness-core`: `features = ["fs", "io-util", "macros", "process", "rt", "sync", "time"]`
- `harness-cli`: `features = ["macros", "rt-multi-thread", "signal"]` (plus `net` in `[dev-dependencies]` for the mock SSE server)

This physically removes `tokio::fs` and `tokio::process` from `harness-tui`'s compilation unit, backing up Architectural Invariant #2 at the Cargo feature level.

### 2.5 Unused Dependencies, Dead Code & Public API Surface

| Tool | What It Catches | CI Cadence & Trade-offs |
| :--- | :--- | :--- |
| **`cargo-machete`** | Unused entries in `Cargo.toml` (immediately catches `thiserror` in `harness-core` and `tracing` in `harness-tui`) | Every PR (<1s, stable toolchain, heuristic AST scan, zero compilation). |
| **`rustc -W unused-crate-dependencies`** | Compiler-exact unused dependencies | Optional per-lib check. Note that enabling it globally produces false positives when a `[dev-dependencies]` crate is used in `tests/` but not `src/lib.rs`, so `cargo-machete` is far less noisy in PR CI. |
| **`unreachable_pub` + narrow `lib.rs` exports** | Over-exposed `pub` items inside private modules or bin crates (immediately catches 10 items in `harness-cli`, plus dead constructors once `harness-core` modules become private) | Every PR via `[workspace.lints.rust]` + `RUSTFLAGS="-D warnings"`. |
| **`cargo-public-api`** (optional, post-v0.1) | Unintended breaking changes to `harness-protocol` public types and `HarnessClient` trait | Snapshot `harness-protocol`'s public API once `v0.1` stabilizes so wire-contract changes stand out in PR diffs. |
| **MSRV Alignment** | Drift between `Cargo.toml`'s `rust-version` and `Cargo.lock` | Update `rust-version = "1.89"` (or add `rust-toolchain.toml`) and verify with a dedicated CI job so `rust-version` is always truthful. |

---

## 3. Testing Strategy: High-Signal, Behavior-Driven Verification

### 3.1 Rebalancing Toward Integration & E2E Tests

All 43 existing tests in `jj-harness` are inline `#[cfg(test)] mod tests` unit tests. Inline unit tests are appropriate for pure algorithms (`resolve_path`, `truncate_output`, `parse_slash_command`, `UiState` state transitions), yet testing `HarnessRuntime`, providers, `JsonlSessionStore`, and CLI flows only via private internals makes refactors brittle while leaving real HTTP/SSE wire framing, CLI argument parsing, signal handling, and terminal raw mode completely untested.

Adopt a **Testing Trophy** layout:

```text
crates/
├── harness-protocol/
│   ├── src/lib.rs              # Pure unit + proptest round-trip tests
│   └── tests/wire_golden.rs    # insta JSON wire compatibility snapshots
├── harness-core/
│   ├── src/...                 # Pure unit tests only (resolve_path, truncate_output, policy)
│   └── tests/
│       ├── store_contract.rs   # Contract + differential tests (Memory vs Jsonl)
│       ├── client_contract.rs  # HarnessClient contract suite (InProcessClient now, RemoteClient later)
│       └── provider_contract.rs# OpenAiCompat + Gemini against mock HTTP SSE server
├── harness-tui/
│   ├── src/...                 # Pure UiState + slash command unit/proptest tests
│   └── tests/
│       └── e2e_iocraft.rs      # Virtual terminal render loop + insta Canvas snapshots
└── harness-cli/
    └── tests/
        ├── architecture_boundaries.rs  # cargo metadata DAG invariant enforcement
        ├── e2e_cli_headless.rs         # Real binary --print / --json / tools / --session
        ├── e2e_tui_mock_term.rs        # Full-stack iocraft + InProcessClient + mock SSE
        ├── e2e_tui_pty.rs              # Real binary inside portable-pty + vt100
        └── e2e_live_smoke.rs           # #[ignore] secret-gated live provider smoke tests
```

### 3.2 Snapshot & Golden Testing (`insta` + `expect-test`)

Use **`insta`** (with `features = ["json", "redactions"]`) for multi-line, structured, and visual golden files, and **`expect-test`** for compact inline assertions:

| Target in `jj-harness` | Tool | What It Locks Down |
| :--- | :--- | :--- |
| `harness-protocol` `Command` / `EventEnvelope` wire JSON | `insta` (`assert_json_snapshot!`) | Guarantees JSONL session files remain backward-compatible across refactors. |
| `OpenAiCompatProvider::build_payload` & `GeminiProvider::build_payload` | `insta` (`assert_json_snapshot!`) | Locks down `systemInstruction`, `parametersJsonSchema`, `thoughtSignature`, grouped `functionResponse` parts, and `stream_options`. |
| `iocraft` `Canvas` frames (`80x24`, `120x36`) and `vt100` PTY screens | `insta` (`assert_snapshot!`) | Catches visual layout, border, truncation, and wrapping regressions deterministically. |
| `--print --json` NDJSON CLI output | `insta` with redactions | Redacts dynamic `session_id`, `turn_id`, `request_id`, and `timestamp_ms`, asserting the full event sequence structure. |
| `read_file`, `edit_file` diff, `grep`, `bash` output formatting, `HELP_TEXT`, `resolve_provider` error message | `expect-test` (`expect![[...]]`) | Zero-boilerplate inline expectations updated via `UPDATE_EXPECT=1 cargo test`. |

In CI, always set `INSTA_UPDATE=no` so any unreviewed snapshot change fails the job immediately.

### 3.3 Property-Based Testing (`proptest`) & Fuzzing (`cargo-fuzz`)

#### High-ROI `proptest` Targets

1. **`harness-protocol` Serialization & Arithmetic**:
   - Arbitrary `Command`, `EventEnvelope`, `SessionInfo` survive `to_string` -> `from_str` round-trip identically.
   - `PermissionMode` `Display` -> `FromStr` round-trips for all variants.
   - `TokenUsage::accumulate` is associative, monotonic, and never overflows on `u64::MAX` inputs.
2. **`tools::resolve_path` Containment Property**:
   - For any generated relative/absolute path mixing normal segments, `.`, `..`, repeated slashes, NUL bytes, and symlinks pointing inside or outside a tempdir, whenever `resolve_path(cwd, raw)` returns `Ok(p)`, `p.starts_with(canonical_cwd)` MUST hold.
3. **`truncate_output` & `preview_tool_output` UTF-8 Safety**:
   - Arbitrary UTF-8 strings (including multi-byte emojis, CJK characters, combining marks, and `\r\n`) across `max_chars in 0..=4096` never panic on char boundaries, preserve no-op behavior under limit, and preserve head/tail prefixes when truncated.
4. **`UiState::apply_event` Reducer Invariants**:
   - Feed arbitrary generated sequences of `EventEnvelope`s (including duplicate `seq`, out-of-order `seq`, foreign `session_id`, interleaved deltas, approvals, errors, and `TurnFinished`):
     - Never panics (this property immediately catches the real byte-slicing panic bug in `UiState::session_short_id()` at `crates/harness-tui/src/state.rs:131` if a multi-byte UTF-8 `session_id` is passed!).
     - `last_seq` never decreases.
     - Re-applying an already-seen `seq` or foreign `session_id` is a strict no-op.
     - After `TurnFinished`, `turn_running` is `false`, `pending_approval` is `None`, and streaming buffers are empty.
5. **`hydrate_from_events` (`harness-core/src/runtime.rs`)**:
   - Replaying any valid recorded session trace never panics, always starts with the system message, preserves cumulative token usage from the final `UsageUpdated`, and flushes all assistant text/tool calls before subsequent user turns.
6. **`parse_slash_command` (`harness-tui/src/commands.rs`)**:
   - Arbitrary UTF-8 inputs never panic, and any trimmed input not starting with `/` returns `None`.

#### `cargo-fuzz` Targets (Untrusted Wire & Disk Parsers)

Keep a lightweight `fuzz/` workspace directory (excluded from root `[workspace]`) with four `libFuzzer` targets for code that parses external bytes:

- `fuzz_openai_sse`: chunks arbitrary byte slices across random chunk boundaries through `eventsource-stream` and `OpenAiCompatProvider`'s SSE decoder.
- `fuzz_gemini_sse`: feeds arbitrary SSE frames through `GeminiProvider`'s `process_chunk` + `finalize_stream`.
- `fuzz_jsonl_store`: parses arbitrary/truncated `events.jsonl` and `meta.json` content via `JsonlSessionStore::load_events` and `get_session`.
- `fuzz_resolve_path`: feeds arbitrary UTF-8 strings into `resolve_path` against a fixed tempdir fixture.

Run time-boxed fuzzing (`cargo +nightly fuzz run <target> -- -max_total_time=60`) on a nightly schedule and commit minimized crashing/interesting inputs into `fuzz/corpus/` so a fast deterministic regression test replays them on stable Rust in every PR.

### 3.4 Model-Based, Differential & Contract Tests

`jj-harness` is built around narrow traits (`SessionStore`, `HarnessClient`, `LlmProvider`). Writing shared **contract test suites** once per trait means every new implementation (`RemoteClient`, `AnthropicProvider`, SQLite `SessionStore`) is verified against the exact same behavioral specification.

#### 1. `SessionStore` Contract & Differential Oracle Suite

Define a reusable `async fn verify_session_store<S: SessionStore>(factory: impl Fn() -> S)` suite executed for both `MemorySessionStore` and `JsonlSessionStore`:

- **Contract assertions**: `create_session` / `get_session` round-trip, `update_session` on unknown ID yields `ProtocolError::SessionNotFound`, `append_event` + `load_events(None)` preserves exact order, `load_events(Some(k))` filters strictly `seq > k`, `list_sessions` orders by `updated_at_ms` descending, and concurrent `append_event` calls never interleave partial JSON lines.
- **Differential model test**: Use `proptest` to generate random operation traces (`Create`, `Update`, `AppendEvent`, `Load(after_seq)`, `List`) and execute them lock-step against `MemorySessionStore` (the simple in-memory reference model) and `JsonlSessionStore` (the disk implementation), asserting identical return values after every step.

#### 2. `HarnessClient` Transport Contract Suite

Define `async fn verify_harness_client(factory: ...)` executed against `InProcessClient` today and `RemoteClient` (UDS / HTTP+SSE) in M5:

- Gap-free, duplicate-free `subscribe(id, after_seq)` transition from replayed history to live events while events are emitted concurrently.
- Strict monotonic `seq` (`1, 2, 3, ...`) with zero gaps across multi-turn sessions.
- Rejecting concurrent `SubmitPrompt` with `ProtocolError::TurnAlreadyRunning` and blank prompts with `ProtocolError::InvalidRequest`.
- Clean `CancelTurn` during both active LLM streaming and parked `ApprovalRequested` (verifying `StopReason::Cancelled` and `ApprovalBroker::pending_count() == 0`).
- `ResolveApproval` semantics (`AllowOnce`, `AllowSession` persisting on a second call, `Deny { reason }`, and `ApprovalNotFound` for unknown/already-resolved IDs).
- `SetModel` and `SetMode` emitting `ModelChanged` / `ModeChanged` and taking effect on the next turn.

#### 3. `LlmProvider` Wire Contract Suite

Drive BOTH `OpenAiCompatProvider` and `GeminiProvider` (and future `AnthropicProvider`) over loopback HTTP against the local mock SSE server (Section 4.2):

- Chunked text deltas, including multi-byte UTF-8 characters split across TCP chunks.
- Reasoning deltas (`reasoning` / `reasoning_content` vs Gemini `thought: true`).
- Multi-tool calls with streamed argument fragments and opaque `provider_metadata` echoed back on turn 2 (`extra_content` vs `thoughtSignature` + `server_call_id`).
- Token usage accounting (`input_tokens`, `output_tokens`, `cache_read_tokens`).
- Non-2xx HTTP status error formatting (401, 429, 500) without swallowing response bodies.
- Pre-response and mid-stream `CancellationToken` aborts.
- Resilience to empty keepalive SSE frames, malformed JSON chunks, and streams closing without `[DONE]`.

### 3.5 Mutation Testing (`cargo-mutants`)

AI-written tests frequently assert only `res.is_ok()` while leaving boundary conditions untested. `cargo-mutants` injects systematic mutations into Rust ASTs (flipping `>` to `>=` in `load_events`, inverting `cur.starts_with(&canonical_cwd)` in `resolve_path`, replacing `PolicyDecision::Deny` with `Allow`) and verifies that the test suite kills every mutant.

#### Configuration

Add a fast debug-stripped profile to root `Cargo.toml`:

```toml
[profile.mutants]
inherits = "test"
debug = "none"
```

Create `.cargo/mutants.toml`:

```toml
profile = "mutants"
test_tool = "nextest"
timeout_multiplier = 3.0
minimum_test_timeout = 20.0
exclude_globs = [
    "crates/harness-cli/src/logging.rs",
    "crates/harness-tui/src/components.rs",
]
```

**Priority mutation targets** (highest defect impact per CPU minute):
1. `crates/harness-core/src/tools/mod.rs` (`resolve_path`, `truncate_output`)
2. `crates/harness-core/src/traits.rs` (`DefaultPolicyEngine`)
3. `crates/harness-core/src/approval.rs` (`ApprovalBroker`)
4. `crates/harness-core/src/store.rs` (`JsonlSessionStore` replay filtering)
5. `crates/harness-tui/src/state.rs` and `commands.rs`

**CI strategy:** Run `cargo mutants --in-diff git.diff --no-shuffle` on PRs (mutating only changed Rust hunks, keeping runtime under 1-3 minutes and emitting native GitHub inline annotations), and run a full sweep of priority modules in the nightly workflow.

---

## 4. Deep Dive: Configuring & Running E2E Tests Locally and in GitHub Actions CI

### 4.1 Workspace Test-Support Architecture

Both `harness-core`'s `LlmProvider` contract tests and `harness-cli`'s headless and PTY E2E tests need the exact same deterministic mock HTTP SSE LLM server. To avoid duplicating server code while keeping production binaries untouched:

- Add a private workspace crate `crates/harness-test-support` (`publish = false`, excluded from `default-members` if desired, referenced ONLY under `[dev-dependencies]` in `harness-core` and `harness-cli`, and NEVER in `harness-protocol` or `harness-tui`).
- Keep `crates/harness-tui/tests/e2e_iocraft.rs` dependent only on `harness-protocol` + `harness-tui` (preserving Architectural Invariant #1).
- Place full-stack `iocraft` + `InProcessClient` + mock SSE tests in `crates/harness-cli/tests/e2e_tui_mock_term.rs`, since `harness-cli` is the designated composition root.

Dev-dependencies to add at workspace root `[workspace.dependencies]`:

```toml
axum = "0.8"          # Minimal local mock HTTP + SSE server (dev-only)
expect-test = "1.5"   # Inline snapshot assertions
insta = { version = "1.42", features = ["json", "redactions"] }
portable-pty = "0.9"  # Cross-platform pseudo-terminal for real binary TUI E2E
proptest = "1.6"      # Property-based testing
vt100 = "0.15"        # Headless VT100/ANSI screen parser for PTY assertions
```

*(Note: `axum` shares `hyper`, `tower`, and `tokio` already present in `Cargo.lock` via `reqwest`, keeping compile overhead small.)*

### 4.2 Deterministic Offline Mock Local HTTP SSE LLM Server

The mock server binds `127.0.0.1:0` (ephemeral OS-assigned port) so dozens of E2E tests execute concurrently under `cargo-nextest` with zero port collisions and zero network access.

#### Supported Endpoints & Capabilities

1. **OpenAI-compatible route**: `POST /v1/chat/completions`
   - Validates `Content-Type: application/json`, records `Authorization` and `X-Title` headers and full JSON body.
   - Streams `text/event-stream` SSE chunks (`data: {...}\n\n`, terminating with `data: [DONE]\n\n`).
2. **Native Gemini route**: `POST /v1beta/models/{model_action}` (matching `{model}:streamGenerateContent` with `?alt=sse`)
   - Validates `x-goog-api-key` header and records full JSON body (`systemInstruction`, `contents`, `tools`, `generationConfig`).
   - Streams Gemini native SSE frames (`candidates[].content.parts[]` with `text`, `thought`, `functionCall`, `thoughtSignature`, and `usageMetadata`).
3. **Scripted deterministic responses** (`VecDeque<ScriptedTurn>`):
   - `ScriptedTurn::Sse(Vec<SseFrame>)` with optional per-frame `delay: Duration` (for testing cancellation or streaming UI updates).
   - `ScriptedTurn::HttpError { status: u16, body: String }` (for 401/429/500 resilience tests).
   - `ScriptedTurn::HangUntilCancelled` (sends headers, holds stream open until client cancels, asserting clean HTTP drop on `Ctrl+C`).
4. **Request inspection handle**: `server.recorded_requests()` returns `Vec<RecordedRequest>` so tests verify multi-turn conversation history, tool output injection, and `--session` resumption payloads deterministically.

#### Concrete Blueprint (`crates/harness-test-support/src/mock_llm.rs`)

```rust
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        sse::{Event, Sse},
        IntoResponse, Response,
    },
    routing::post,
    Json, Router,
};
use futures::stream;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct RecordedRequest {
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct SseFrame {
    pub data: String,
    pub delay: Duration,
}

#[derive(Debug, Clone)]
pub enum ScriptedResponse {
    Sse(Vec<SseFrame>),
    Error { status: u16, body: String },
    HangAfter { initial: Vec<SseFrame> },
}

struct SharedState {
    scripts: Mutex<VecDeque<ScriptedResponse>>,
    requests: Mutex<Vec<RecordedRequest>>,
}

pub struct MockLlmServer {
    addr: SocketAddr,
    state: Arc<SharedState>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockLlmServer {
    pub async fn start(scripts: Vec<ScriptedResponse>) -> Self {
        let state = Arc::new(SharedState {
            scripts: Mutex::new(scripts.into()),
            requests: Mutex::new(Vec::new()),
        });

        let app = Router::new()
            .route("/v1/chat/completions", post(handle_openai))
            .route("/v1beta/models/{model_action}", post(handle_gemini))
            .with_state(Arc::clone(&state));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();

        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });

        Self {
            addr,
            state,
            shutdown: Some(tx),
        }
    }

    pub fn openai_base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    pub fn gemini_base_url(&self) -> String {
        format!("http://{}/v1beta", self.addr)
    }

    pub fn recorded_requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for MockLlmServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Convenience constructors for readable E2E test scripts.
pub fn openai_text_turn(chunks: &[&str], input_tokens: u64, output_tokens: u64) -> ScriptedResponse {
    let mut frames: Vec<SseFrame> = chunks
        .iter()
        .map(|text| SseFrame {
            data: json!({ "choices": [{ "delta": { "content": text } }] }).to_string(),
            delay: Duration::ZERO,
        })
        .collect();
    frames.push(SseFrame {
        data: json!({
            "choices": [{ "delta": {}, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": input_tokens, "completion_tokens": output_tokens }
        })
        .to_string(),
        delay: Duration::ZERO,
    });
    frames.push(SseFrame {
        data: "[DONE]".to_string(),
        delay: Duration::ZERO,
    });
    ScriptedResponse::Sse(frames)
}

pub fn openai_tool_call_turn(call_id: &str, name: &str, args: Value) -> ScriptedResponse {
    let args_str = args.to_string();
    let mid = args_str.len() / 2;
    let (part1, part2) = args_str.split_at(mid);
    // Split arguments across two SSE chunks to exercise real fragment assembly!
    ScriptedResponse::Sse(vec![
        SseFrame {
            data: json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "id": call_id,
                            "function": { "name": name, "arguments": part1 }
                        }]
                    }
                }]
            })
            .to_string(),
            delay: Duration::ZERO,
        },
        SseFrame {
            data: json!({
                "choices": [{
                    "delta": {
                        "tool_calls": [{
                            "index": 0,
                            "function": { "arguments": part2 }
                        }]
                    }
                }]
            })
            .to_string(),
            delay: Duration::ZERO,
        },
        SseFrame {
            data: json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }).to_string(),
            delay: Duration::ZERO,
        },
        SseFrame {
            data: "[DONE]".to_string(),
            delay: Duration::ZERO,
        },
    ])
}

async fn handle_openai(
    State(state): State<Arc<SharedState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    serve_scripted(state, "/v1/chat/completions".to_string(), query, headers, body).await
}

async fn handle_gemini(
    State(state): State<Arc<SharedState>>,
    Path(model_action): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let path = format!("/v1beta/models/{model_action}");
    serve_scripted(state, path, query, headers, body).await
}

async fn serve_scripted(
    state: Arc<SharedState>,
    path: String,
    query: HashMap<String, String>,
    headers: HeaderMap,
    body: Value,
) -> Response {
    let header_map = headers
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .collect();
    state.requests.lock().unwrap().push(RecordedRequest {
        path,
        query,
        headers: header_map,
        body,
    });

    let next = state
        .scripts
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or(ScriptedResponse::Error {
            status: 500,
            body: "mock server ran out of scripted responses".to_string(),
        });

    match next {
        ScriptedResponse::Error { status, body } => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (code, body).into_response()
        }
        ScriptedResponse::Sse(frames) => {
            let s = stream::unfold(frames.into_iter(), |mut iter| async move {
                let frame = iter.next()?;
                if !frame.delay.is_zero() {
                    tokio::time::sleep(frame.delay).await;
                }
                Some((Ok::<Event, Infallible>(Event::default().data(frame.data)), iter))
            });
            Sse::new(s).into_response()
        }
        ScriptedResponse::HangAfter { initial } => {
            let s = stream::unfold((initial.into_iter(), false), |(mut iter, hung)| async move {
                if let Some(frame) = iter.next() {
                    if !frame.delay.is_zero() {
                        tokio::time::sleep(frame.delay).await;
                    }
                    return Some((
                        Ok::<Event, Infallible>(Event::default().data(frame.data)),
                        (iter, false),
                    ));
                }
                if !hung {
                    std::future::pending::<()>().await;
                }
                None
            });
            Sse::new(s).into_response()
        }
    }
}
```

### 4.3 Headless CLI E2E Flows (`crates/harness-cli/tests/e2e_cli_headless.rs`)

Every headless E2E test spawns the real compiled `env!("CARGO_BIN_EXE_jj-harness")` binary with hermetic isolation:

```rust
fn cli_cmd(workspace: &Path, state_dir: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_jj-harness"));
    // Scrub ambient provider keys so local dev machines never leak into offline E2E tests
    for var in [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "OPENROUTER_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "JJ_HARNESS_PROVIDER",
        "JJ_HARNESS_MODEL",
        "JJ_HARNESS_BASE_URL",
        "JJ_HARNESS_API_KEY",
        "JJ_HARNESS_MODE",
        "JJ_HARNESS_SESSIONS_DIR",
        "JJ_HARNESS_LOG_FILE",
    ] {
        cmd.env_remove(var);
    }
    cmd.args([
        "--cwd",
        workspace.to_str().unwrap(),
        "--sessions-dir",
        state_dir.join("sessions").to_str().unwrap(),
        "--log-file",
        state_dir.join("harness.log").to_str().unwrap(),
    ]);
    cmd
}
```

#### Core E2E Scenarios Matrix

| Test Case | Flags & Mode | Assertions |
| :--- | :--- | :--- |
| **`headless_print_openai_compat`** | `--base-url <mock>/v1 --model test-m --print "Hi"` | Exit `0`, stdout equals streamed text, stderr contains `[done: Completed`, log file created and non-empty, zero tracing lines on stdout. |
| **`headless_print_gemini_native`** | `--provider gemini --base-url <mock>/v1beta --api-key k --model gemini-3.5-flash-lite --show-reasoning --print "Think"` | Exit `0`, request hit `/v1beta/models/gemini-3.5-flash-lite:streamGenerateContent?alt=sse` with `x-goog-api-key: k`, stderr includes `[thinking]`, stdout includes final text. |
| **`headless_json_ndjson_contract`** | `--print "Hi" --json` | Every stdout line parses as `EventEnvelope`, `seq` is `1..=N` with zero gaps, `insta` snapshot matches redacted JSON event sequence. |
| **`headless_temp_workspace_tools_yolo`** | `--mode yolo --print "Create and edit"` | Scripted calls execute `write_file` -> `edit_file` -> `read_file` -> `grep` -> `bash` inside `tempfile::tempdir()`. Verify edited file contents on disk and verify subsequent HTTP requests contain tool outputs. |
| **`headless_workspace_escape_blocked`** | `--mode yolo --print "Read outside"` | Scripted `read_file` targets `../outside.txt`. Verify `ToolCallFinished { is_error: true }` contains `"outside workspace"`, outside file untouched, turn finishes cleanly. |
| **`headless_plan_mode_denies_writes`** | `--mode plan --json --print "Edit"` | `read_file` succeeds while `write_file` receives policy denial without emitting `ApprovalRequested`. |
| **`headless_ask_mode_json_auto_denies`** | `--mode ask --json --print "Write"` | `ApprovalRequested` emitted, followed immediately by `ApprovalResolved { decision: Deny }`, file not created on disk. |
| **`headless_session_resume_and_list`** | Two sequential CLI runs with `--session <id>` + `--list-sessions` | `--list-sessions` prints created session ID. Run #2's captured HTTP payload includes Run #1's user prompt and assistant response. |
| **`headless_provider_http_500_exits_nonzero`** | Mock returns HTTP 500 | Exit code non-zero, `--json` contains `HarnessEvent::Error` and `TurnFinished { stop_reason: Error }`. |
| **`headless_sigint_cancels_cleanly`** | Mock uses `HangAfter`, test sends `SIGINT` (Unix) | Exits promptly with code `130` and records `TurnFinished { stop_reason: Cancelled }` in `events.jsonl`. |
| **`interactive_without_tty_fails_cleanly`** | No `--print`, piped stdin/stdout | Exits non-zero with `"Interactive TUI requires a TTY terminal"` on stderr. |

### 4.4 Two-Tier TUI E2E Testing (`iocraft` Virtual Terminal + Real PTY / `vt100`)

Testing TUIs effectively requires two complementary tiers because no single layer tests everything cleanly.

#### Tier A: Deterministic `iocraft` Virtual Terminal (`mock_terminal_render_loop`)

`crates/harness-tui/src/app.rs` already validates `App` with `mock_terminal_render_loop(MockTerminalConfig::with_events(ev_rx))`. Today `App` and `SessionSwitch` are private to `app.rs`, which forces all `iocraft` tests to live inline inside `app.rs`.

Expose a minimal public test entry point (or `pub fn mount_app(...) -> AnyElement<'static>`) on `harness-tui` so integration tests can drive the real `App` component without touching private internals:

1. **In `crates/harness-tui/tests/e2e_iocraft.rs`** (mock `HarnessClient`, zero `harness-core` dep):
   - Resize to `(80, 24)` and `(120, 36)` and snapshot initial rendered `Canvas` via `insta`.
   - Type `/help`, `/model gpt-4o`, `/mode auto-edit`, `/compact`, `/new`, `/bogus` and verify exact `Command`s dispatched and rendered notices/header updates.
   - Trigger `ApprovalRequested`, verify `ApprovalBanner` appears and `Composer` displays disabled hint, test `a` (`AllowOnce`), `s` (`AllowSession`), `d`/`Esc` (`Deny`).
   - Test `Ctrl+C` three-state behavior: cancels active turn when running, clears draft when idle with text, exits cleanly when idle with empty draft.
   - Test `show_reasoning: true` vs `false` rendering of `[thinking]` blocks.
2. **In `crates/harness-cli/tests/e2e_tui_mock_term.rs`** (full-stack `App` + `InProcessClient` + `HarnessRuntime` + `JsonlSessionStore` + `MockLlmServer`):
   - Drives a complete multi-step tool + approval + file write flow through `iocraft`'s virtual terminal at ~20ms per test, verifying both the rendered `Canvas` AND the written file on disk AND persisted `events.jsonl`.

#### Tier B: Real Binary PTY + `vt100` E2E Tests (`crates/harness-cli/tests/e2e_tui_pty.rs`)

Tier A does not exercise `crossterm` raw mode, alternate screen setup (`\x1b[?1049h`), bracketed paste (`\x1b[?2004h`), `IsTerminal` checks in `main.rs`, `ignore_ctrl_c()`, or clean terminal teardown on exit. Tier B runs the compiled `jj-harness` binary inside a real OS pseudo-terminal (`portable-pty`) and parses every ANSI byte through `vt100::Parser`.

**Eliminating PTY Flakiness (The Event-Driven Rule):** Never use `thread::sleep` to wait for UI paints. Spawn one dedicated reader thread per PTY that continuously drains master bytes into a mutex-protected `vt100::Parser` and signals a `Condvar` after every read. Test assertions call `pty.wait_for(|screen| screen.contains("..."), Duration::from_secs(5))`, which completes in a few milliseconds when fast and waits safely up to the deadline on slower CI runners.

#### Concrete PTY Harness Blueprint

```rust
use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct PtyHarness {
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    screen: Arc<(Mutex<vt100::Parser>, Condvar)>,
}

impl PtyHarness {
    pub fn spawn(mut cmd: CommandBuilder, cols: u16, rows: u16) -> anyhow::Result<Self> {
        cmd.env("TERM", "xterm-256color");
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;

        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave); // Important: close slave in parent so EOF propagates on child exit

        let mut reader = pair.master.try_clone_reader()?;
        let writer = pair.master.take_writer()?;
        let screen = Arc::new((Mutex::new(vt100::Parser::new(rows, cols, 0)), Condvar::new()));

        let screen_bg = Arc::clone(&screen);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let (lock, cvar) = &*screen_bg;
                if let Ok(mut parser) = lock.lock() {
                    parser.process(&buf[..n]);
                    cvar.notify_all();
                }
            }
        });

        Ok(Self {
            writer,
            child,
            screen,
        })
    }

    pub fn send_bytes(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        self.writer.write_all(bytes)?;
        self.writer.flush()?;
        Ok(())
    }

    pub fn wait_for_text(&self, needle: &str, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        let (lock, cvar) = &*self.screen;
        let mut parser = lock.lock().unwrap();
        loop {
            let contents = parser.screen().contents();
            if contents.contains(needle) {
                return Ok(contents);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "timed out waiting for '{needle}'. Last VT100 screen:\n{contents}"
                ));
            }
            let (guard, _) = cvar.wait_timeout(parser, deadline - now).unwrap();
            parser = guard;
        }
    }

    pub fn wait_exit(&mut self) -> anyhow::Result<portable_pty::ExitStatus> {
        Ok(self.child.wait()?)
    }
}
```

#### Key Real-PTY E2E Tests

1. **`pty_tui_full_tool_approval_and_quit`**:
   - Launch `jj-harness` at `80x24` pointed at `MockLlmServer` (`--mode ask`).
   - `wait_for_text("jj-harness")` and `wait_for_text("mode: ask")`.
   - Send `"write greeting\r"`.
   - `wait_for_text("Approval Required (write_file)")`.
   - Send `b"a"` (allow once).
   - `wait_for_text("[done]")` and assistant confirmation text. Verify file created inside temp workspace.
   - Snapshot normalized screen (replacing dynamic `#<8-hex>` session ID and temp workspace name) with `insta`.
   - Send `b"\x11"` (`Ctrl+Q`), assert exit status `0`, and assert `harness.log` has `"starting jj-harness"` while VT100 screen contains zero log lines.
2. **`pty_tui_slash_commands_and_ctrl_c_cancel`**:
   - Launch against `MockLlmServer` with `HangAfter`.
   - Submit prompt, wait for `"Thinking..."` or streamed prefix, send `b"\x03"` (`Ctrl+C`), wait for `"Turn cancelled."`.
   - Submit `"/mode plan\r"`, wait for `"mode: plan"` in header, then `"/quit\r"`, assert exit status `0`.
3. **`pty_headless_interactive_approval`**:
   - Launch `jj-harness --print "write file" --mode ask` inside a PTY (where `stdin.is_terminal()` is `true`), wait for `"[approval required]"`, send `b"a\n"`, verify exit `0` and file written! This covers `prompt_approval` in `crates/harness-cli/src/headless.rs:212-252`, which cannot be tested with piped stdin.

### 4.5 Optional Secret-Gated Live-Provider Smoke Tests

Live provider tests should never gate pull requests (nondeterminism, API latency, rate limits, and forked PR secret restrictions). Isolate them cleanly:

- File: `crates/harness-cli/tests/e2e_live_smoke.rs`.
- Annotate every test with `#[ignore = "live provider smoke test (requires JJ_HARNESS_LIVE_E2E=1 and API key)"]`.
- Guard runtime execution on `std::env::var("JJ_HARNESS_LIVE_E2E").as_deref() == Ok("1")`.
- Use `--mode plan` (read-only safety), low-cost fast models (`gemini-2.5-flash` / `gpt-4o-mini`), tiny temp workspace containing one `fixture.txt`, and verify:
  1. Plain `--print` response completes with exit `0` and non-empty stdout.
  2. `--print --json` emits valid NDJSON with at least one `read_file` tool call on `fixture.txt` and `TurnFinished { stop_reason: Completed }`.
- Local invocation: `JJ_HARNESS_LIVE_E2E=1 GEMINI_API_KEY=... cargo nextest run --test e2e_live_smoke --run-ignored only`.

### 4.6 Fast Local Developer & Agent Runner Setup

#### `.config/nextest.toml`

`cargo-nextest` runs every test in its own OS process (critical for PTY hygiene, clean working directories, and killing hung tests via `slow-timeout`):

```toml
[store]
dir = "target/nextest"

[profile.default]
fail-fast = true
slow-timeout = { period = "15s", terminate-after = 2, grace-period = "5s" }

[profile.ci]
fail-fast = false
retries = 0
flaky-result = "fail"
slow-timeout = { period = "30s", terminate-after = 2, grace-period = "5s" }
status-level = "pass"
final-status-level = "flaky"

[profile.ci.junit]
path = "junit.xml"

# PTY tests may take slightly longer on loaded CI runners
[[profile.ci.overrides]]
filter = "test(pty_)"
slow-timeout = { period = "45s", terminate-after = 2, grace-period = "10s" }
```

Notice `retries = 0` and `flaky-result = "fail"` in `[profile.ci]`: hiding flaky E2E tests behind retries undermines determinism. Fix timing root causes (event-driven waits) instead.

#### `justfile` (Single Canonical Command Vocabulary for Humans & Agents)

```makefile
set shell := ["bash", "-euo", "pipefail", "-c"]

# Fast inner-loop feedback (~2-4s incremental)
test-fast:
    cargo nextest run --workspace --lib

# Full offline test suite including mock-SSE and PTY E2E + doctests
test:
    INSTA_UPDATE=no cargo nextest run --workspace --all-targets
    cargo test --workspace --doc

# Run only E2E tests (headless + iocraft + PTY)
e2e:
    INSTA_UPDATE=no cargo nextest run --workspace --test 'e2e_*'

# Run only real-PTY E2E tests
e2e-pty:
    INSTA_UPDATE=no cargo nextest run -p harness-cli --test e2e_tui_pty

# Static analysis gates (exact match for CI)
lint:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
    ast-grep test
    ast-grep scan
    cargo machete
    cargo deny check

# Diff-scoped mutation test against main
mutants-diff:
    git diff origin/main...HEAD > /tmp/jj-harness.diff
    cargo mutants --no-shuffle --in-diff /tmp/jj-harness.diff

# Full deterministic pre-push gate
check: lint test

# Optional live smoke tests (explicit opt-in only)
e2e-live:
    JJ_HARNESS_LIVE_E2E=1 cargo nextest run -p harness-cli --test e2e_live_smoke --run-ignored only
```

### 4.7 Concrete GitHub Actions CI Workflow Design

#### Primary PR & Push Workflow (`.github/workflows/ci.yml`)

```yaml
name: CI

on:
  push:
    branches: [main]
  pull_request:
    branches: [main]

concurrency:
  group: ci-${{ github.workflow }}-${{ github.ref }}
  cancel-in-progress: true

env:
  CARGO_TERM_COLOR: always
  RUSTFLAGS: "-D warnings"
  INSTA_UPDATE: "no"

jobs:
  static-gates:
    name: Format, Clippy, AST-Grep, Machete & Deny
    runs-on: ubuntu-latest
    timeout-minutes: 15
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy

      - uses: Swatinem/rust-cache@v2
        with:
          key: static-gates

      - name: Install static analysis tools
        uses: taiki-e/install-action@v2
        with:
          tool: cargo-deny,cargo-machete,ast-grep

      - name: Check formatting
        run: cargo fmt --all -- --check

      - name: Run strict workspace clippy
        run: cargo clippy --workspace --all-targets --locked -- -D warnings

      - name: Verify and run ast-grep rules
        run: |
          ast-grep test
          ast-grep scan

      - name: Detect unused dependencies
        run: cargo machete --with-metadata

      - name: Audit supply chain, licenses, and bans
        run: cargo deny check

  test-and-e2e:
    name: Test & Offline E2E (${{ matrix.os }})
    runs-on: ${{ matrix.os }}
    timeout-minutes: 20
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-latest, macos-15]
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable

      - uses: Swatinem/rust-cache@v2
        with:
          key: test-${{ matrix.os }}

      - name: Install cargo-nextest
        uses: taiki-e/install-action@v2
        with:
          tool: cargo-nextest

      - name: Run unit, integration, contract, iocraft, and PTY E2E tests
        run: cargo nextest run --profile ci --workspace --all-targets --locked

      - name: Run documentation tests
        run: cargo test --workspace --doc --locked

      - name: Upload test reports and snapshot diffs on failure
        if: failure()
        uses: actions/upload-artifact@v4
        with:
          name: test-diagnostics-${{ matrix.os }}
          if-no-files-found: ignore
          path: |
            target/nextest/ci/junit.xml
            **/*.snap.new

  msrv:
    name: MSRV Check (1.89.0)
    runs-on: ubuntu-latest
    timeout-minutes: 15
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@1.89.0

      - uses: Swatinem/rust-cache@v2
        with:
          key: msrv-1.89.0

      - name: Verify workspace compiles on declared rust-version
        run: cargo check --workspace --locked

  mutants-diff:
    name: Incremental Mutation Testing (PR Diff)
    if: github.event_name == 'pull_request'
    runs-on: ubuntu-latest
    timeout-minutes: 20
    env:
      CARGO_INCREMENTAL: "1"
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0

      - uses: dtolnay/rust-toolchain@stable

      - uses: Swatinem/rust-cache@v2
        with:
          key: mutants-diff

      - name: Install cargo-mutants and cargo-nextest
        uses: taiki-e/install-action@v2
        with:
          tool: cargo-mutants,cargo-nextest

      - name: Generate PR diff
        run: git diff "origin/${{ github.base_ref }}...HEAD" > pr.diff

      - name: Mutate changed Rust lines
        run: cargo mutants --no-shuffle --in-diff pr.diff

      - name: Upload surviving mutant report
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: mutants-pr-out
          if-no-files-found: ignore
          path: mutants.out/
```

#### Scheduled Nightly & Manual Live-Smoke Workflow (`.github/workflows/nightly.yml`)

```yaml
name: Nightly Verification & Live Smoke

on:
  schedule:
    - cron: "0 7 * * *"
  workflow_dispatch:
    inputs:
      run_live_smoke:
        description: "Run secret-gated live provider smoke tests"
        type: boolean
        default: false

jobs:
  mutants-core:
    name: Full Mutation Sweep (Critical Modules)
    runs-on: ubuntu-latest
    timeout-minutes: 45
    env:
      CARGO_INCREMENTAL: "1"
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-mutants,cargo-nextest
      - name: Sweep security, policy, protocol, and UI state modules
        run: |
          cargo mutants --no-shuffle \
            -f crates/harness-protocol/src/lib.rs \
            -f crates/harness-core/src/tools/mod.rs \
            -f crates/harness-core/src/traits.rs \
            -f crates/harness-core/src/approval.rs \
            -f crates/harness-core/src/store.rs \
            -f crates/harness-tui/src/state.rs \
            -f crates/harness-tui/src/commands.rs
      - uses: actions/upload-artifact@v4
        if: always()
        with:
          name: mutants-nightly-out
          path: mutants.out/

  fuzz-smoke:
    name: Time-Boxed Fuzzing (SSE, JSONL, Paths)
    runs-on: ubuntu-latest
    timeout-minutes: 20
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@nightly
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-fuzz
      - name: Fuzz wire and disk parsers
        run: |
          for target in fuzz_openai_sse fuzz_gemini_sse fuzz_jsonl_store fuzz_resolve_path; do
            cargo +nightly fuzz run "$target" -- -max_total_time=60
          done

  live-provider-smoke:
    name: Live Provider Smoke Test (Gated)
    if: github.event_name == 'workflow_dispatch' && inputs.run_live_smoke == true
    runs-on: ubuntu-latest
    environment: live-smoke
    timeout-minutes: 5
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-nextest
      - name: Run live Gemini smoke test
        env:
          JJ_HARNESS_LIVE_E2E: "1"
          GEMINI_API_KEY: ${{ secrets.GEMINI_API_KEY }}
        run: cargo nextest run -p harness-cli --test e2e_live_smoke --run-ignored only
```

#### Why This CI Topology Works Well for `jj-harness`

- **Matches release targets**: Running `test-and-e2e` on both `ubuntu-latest` and `macos-15` validates real PTY behavior, symlink canonicalization (`/var` -> `/private/var` on macOS!), and `iocraft` rendering on both primary Homebrew targets from `.agents/research/05-homebrew-distribution.md`.
- **Zero-compile tool install**: `taiki-e/install-action@v2` fetches prebuilt binaries for `cargo-nextest`, `cargo-deny`, `cargo-machete`, `cargo-mutants`, and `ast-grep` in ~3-5 seconds instead of spending minutes compiling tools from source.
- **Branch protection**: Require `static-gates`, `test-and-e2e (ubuntu-latest)`, `test-and-e2e (macos-15)`, and `msrv` on `main`. Keep `mutants-diff` advisory for the first two weeks while baseline tests harden, then promote it to required.

---

## 5. Completing the Stack: Formal Methods, Runtime Invariants, CI Loops & Minimal Agent Rules

Sections 1 through 4 establish the foundation. Four higher-leverage layers fit cleanly on top once those gates are green:

### 5.1 Targeted Formal Methods (Lightweight, High ROI)

Apply formal verification only to small, security-critical or concurrency-critical kernels where bugs are expensive:

- **Typed Tool Schemas (`schemars`)**: Derive `Tool::parameters_schema()` directly from `ReadFileArgs`, `WriteFileArgs`, `EditFileArgs`, `BashArgs`, and `GrepArgs` via `#[derive(Deserialize, JsonSchema)]` instead of maintaining hand-written `serde_json::json!({...})` blocks. That guarantees the JSON Schema advertised to the LLM can never drift from the struct parsed in `Tool::execute`.
- **Bounded Model Checking (`kani`)**: Prove invariants on pure Rust functions with zero mocks:
  - `DefaultPolicyEngine::evaluate` never returns `Allow` or `Ask` for non-read-only tools when `mode == PermissionMode::Plan`.
  - `TokenUsage::accumulate` never panics or wraps across all `u64` inputs.
  - `truncate_output` never panics on arbitrary byte/char lengths.
- **Protocol Model Checking (`stateright`)**: Before shipping `harness-server` (M5), model-check the `HarnessRuntime` replay-to-live subscription handoff (`subscribe(id, after_seq)`) and `ApprovalBroker` cancellation race under arbitrary task interleavings to prove zero missed events, zero duplicates, and zero leaked approvals.

### 5.2 Runtime Invariants & Deterministic Simulation Testing (DST)

Today `crates/harness-core/src/runtime.rs` calls `SystemTime::now()` (`now_ms()` at line 32) and `Uuid::new_v4()` (lines 313, 594, 819) directly. Extracting two tiny traits (`Clock` and `IdGenerator`, defaulting to `SystemClock` and `UuidV4Generator`) unlocks two capabilities immediately:

1. **Byte-for-Byte Deterministic E2E Traces**: Injecting `FixedClock` + `SequentialIds` turns `EventEnvelope` streams and `events.jsonl` files into exact golden artifacts without even needing timestamp or UUID redactions in core integration tests.
2. **Seed-Based Deterministic Simulation**: Combine `tokio::time::pause()` + `Clock` + `IdGenerator` + a fault-injecting `LlmProvider` / `SessionStore` to run hundreds of seeded scenarios per second (random chunk splits, broadcast channel lag, mid-tool `CancelTurn`, crash-and-hydrate from `JsonlSessionStore`) and assert runtime invariants at every transition (`debug_assert!` checking `env.seq == prev_seq + 1`, `WorkspacePath` containment, and `approvals.pending_count() == 0` on turn completion).

### 5.3 CI Feedback Loops

Deterministic verification only changes agent behavior when feedback is **fast, structured, and unambiguous**:

- Keep the inner loop under 5 seconds (`just test-fast`), static checks under 15 seconds cached (`just lint`), and full offline E2E under 30 seconds (`just test`).
- Emit concise diagnostics (`--message-format=short` for clippy when desired, `nextest` failure summaries, uploaded `.snap.new` and `mutants.out/` artifacts) so agents diagnose failures in one turn instead of re-running exploratory commands.
- Treat any flaky test as a P0 defect rather than masking it with retries.

### 5.4 Minimal, Eval-ed Agent Rules (`AGENTS.md`)

As deterministic checks come online, **shrink `AGENTS.md` rather than growing it**:

- Never keep a prose rule in `AGENTS.md` once a compiler lint, `clippy.toml` ban, `ast-grep` rule, or `cargo metadata` test enforces it.
- Keep `AGENTS.md` focused on what tools cannot infer: workspace map, the single canonical check command (`just check`), `.agents/` tracking workflow, and non-mechanizable architectural trade-offs.
- Apply a closed-loop rule discipline: whenever an agent makes a repeatable mistake in `jj-harness`, prefer adding a newtype, clippy rule, `ast-grep` check, or contract test over adding another bullet to `AGENTS.md`. Periodically test whether removing a prose rule changes agent output. If not, delete the rule to save tokens.

---

## 6. Phased Implementation Roadmap

Each phase is scoped to fit into clean, isolated worktree PRs (with `.agents/` milestone updates applied on `main` per `AGENTS.md`) and integrates directly with existing milestones in `.agents/implementation/MILESTONES.md`.

### Phase 0: Hygiene & Baseline Lint Activation (~1 day)
- Remove unused dependencies (`thiserror` in `harness-core`, `tracing` in `harness-tui`).
- Fix the 10 `unreachable_pub` warnings in `harness-cli`, remove dead `OpenAiCompatConfig` constructors and `InProcessClient::runtime`, and fix `UiState::session_short_id()` UTF-8 byte-slice panic.
- Minimize `tokio` features per crate instead of `features = ["full"]`.
- Update `rust-version = "1.89"` in `Cargo.toml` to match `Cargo.lock`.
- Add `rustfmt.toml`, root `[workspace.lints]`, `[lints] workspace = true` in all 4 crates, and `clippy.toml`.
- **Exit criterion:** `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` passes cleanly.

### Phase 1: Architecture Guardrails & CI Bootstrap (~1-2 days)
- Add `crates/harness-cli/tests/architecture_boundaries.rs` (`cargo metadata` DAG invariant enforcement).
- Add `deny.toml` (v2) and `.config/ast-grep/` (`sgconfig.yml` + rules + rule tests).
- Add `.config/nextest.toml` and `justfile`.
- Add `.github/workflows/ci.yml` (`static-gates`, `test-and-e2e` on Ubuntu + macOS, `msrv`).
- **Exit criterion:** All CI checks green on both `ubuntu-latest` and `macos-15`, and intentionally adding `harness-core` to `harness-tui/Cargo.toml` fails CI immediately.

### Phase 2: Offline Mock SSE Server, Contract Suites & Headless CLI E2E (~2-3 days)
- Create dev-only `crates/harness-test-support` with `MockLlmServer` supporting both OpenAI-compat and native Gemini SSE endpoints.
- Add `crates/harness-core/tests/provider_contract.rs` (closing the 0-test gap on `OpenAiCompatProvider` and adding wire tests for `GeminiProvider`).
- Add `crates/harness-core/tests/store_contract.rs` and `client_contract.rs`.
- Add `crates/harness-cli/tests/e2e_cli_headless.rs` covering `--print`, `--json`, temp-workspace tools, escape blocking, permission modes, `--session` resume, `--list-sessions`, HTTP errors, and `SIGINT` cancellation.
- **Exit criterion:** 100% offline deterministic E2E pass rate with zero ambient API keys set.

### Phase 3: Two-Tier TUI E2E & Snapshot Testing (~2-3 days)
- Expose minimal `App` test mount helper in `harness-tui` and add `crates/harness-tui/tests/e2e_iocraft.rs` with `insta` `Canvas` snapshots (`80x24`, `120x36`).
- Add `crates/harness-cli/tests/e2e_tui_mock_term.rs` (full-stack `iocraft` + `InProcessClient` + `MockLlmServer`).
- Add `crates/harness-cli/tests/e2e_tui_pty.rs` (`portable-pty` + `vt100` event-driven `PtyHarness`) covering interactive TUI approval/cancel/slash commands and interactive headless `--print --mode ask` approval.
- Add `crates/harness-cli/tests/e2e_live_smoke.rs` (`#[ignore]`, `JJ_HARNESS_LIVE_E2E=1`) and wire manual `workflow_dispatch` job in `.github/workflows/nightly.yml`.
- **Exit criterion:** PTY and `iocraft` E2E tests pass 10 consecutive runs on both macOS and Linux with zero sleeps and zero flakes.

### Phase 4: Type-Level Hardening & Deep Modules (~3-4 days)
- Introduce validated newtypes in `harness-protocol` (`SessionId`, `TurnId`, `RequestId`, `CallId`, `EventSeq`) and `harness-core` (`WorkspacePath`, `SecretString`, `NonZeroUsize` max steps, `ToolCapability`).
- Convert `ChatMessage`, `UiState` (`TurnPhase`), `SessionState` (`TurnLifecycle`), and `Composer` (`ComposerMode`) to algebraic enums.
- Split `crates/harness-core/src/runtime.rs` into focused private submodules, narrow `harness-core/src/lib.rs` exports, unify provider defaults and SSE plumbing, and adopt `schemars` for tool parameter schemas.
- Update `.agents/design/protocol-and-core.md` and `.agents/design/tui-design.md` in the same PRs to keep design docs authoritative.
- **Exit criterion:** Zero stringly-typed IDs across crate boundaries, zero unredacted secret `Debug` impls, and all Phase 2/3 E2E and snapshot tests green.

### Phase 5: Property Testing, Mutation Testing, Fuzzing & Deterministic Simulation (Ongoing)
- Add `proptest` suites for `harness-protocol`, `resolve_path`, `truncate_output`, `UiState`, `hydrate_from_events`, and `SessionStore` differential oracle testing.
- Configure `[profile.mutants]` and `.cargo/mutants.toml`, enable PR `--in-diff` mutation testing in `ci.yml`, and schedule nightly full sweeps on critical modules in `nightly.yml`.
- Add `fuzz/` targets for OpenAI SSE, Gemini SSE, JSONL loading, and `resolve_path`, committing corpus regressions.
- Inject `Clock` and `IdGenerator` into `HarnessRuntime` for deterministic simulation tests, add targeted Kani/Stateright checks prior to M5 `harness-server`, and prune redundant prose from `AGENTS.md`.
- **Exit criterion:** High mutant kill rate (>85%) on policy/path/protocol/state kernels, nightly fuzzing green, and minimal `AGENTS.md` backed by `just check`.
