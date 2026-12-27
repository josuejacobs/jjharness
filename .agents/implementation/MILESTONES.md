# Detailed Milestones & Task Breakdown

Status legend: `[ ]` todo · `[/]` in progress · `[x]` done

---

## M0: Workspace & Protocol (`harness-protocol`)

- [x] Initialize Cargo workspace root (`Cargo.toml`) with shared workspace dependencies and Rust 2021 edition settings.
- [x] Add `.gitignore` for Rust build artifacts (`target/`), local session/log files, and editor swap files.
- [x] Create `crates/harness-protocol` crate with zero UI or runtime transport dependencies.
- [x] Define core identifiers (`SessionId`, `TurnId`, `RequestId`) and configuration enums (`PermissionMode`, `ApprovalDecision`, `StopReason`).
- [x] Define `Command` enum (`SubmitPrompt`, `CancelTurn`, `ResolveApproval`, `SetModel`, `SetMode`, `Compact`).
- [x] Define `EventEnvelope` (monotonic `seq`, `timestamp_ms`, `session_id`) and `HarnessEvent` enum covering session lifecycle, streaming deltas, tool calls, approvals, usage, and errors.
- [x] Define `CreateSessionRequest`, `SessionInfo`, `EventStream`, and the async `HarnessClient` transport trait (`create_session`, `get_session`, `list_sessions`, `send_command`, `subscribe`).
- [x] Add serialization round-trip unit tests for `Command` and `EventEnvelope`.

---

## M1: Core Engine & Event Persistence (`harness-core`)

- [x] Create `crates/harness-core` crate depending on `harness-protocol`.
- [x] Define modular trait seams in `harness-core::traits`:
  - [x] `LlmProvider` + normalized `ChatMessage`, `ChatRequest`, `ToolDefinition`, `LlmEvent`, `TokenUsage`.
  - [x] `Tool` + `ToolContext`, `ToolOutput`, `ToolRegistry`.
  - [x] `PolicyEngine` + `PolicyDecision` (`Allow`, `Ask`, `Deny`).
  - [x] `SessionStore` (session metadata + monotonic event log persistence).
  - [x] `LifecycleHook` (default no-op async hooks for `before_model`, `before_tool`, `after_tool`, `after_turn`).
  - [x] `Compactor` (default pass-through seam for future context summarization).
- [x] Implement `ApprovalBroker` (`HashMap<RequestId, oneshot::Sender<ApprovalDecision>>`) with cancellation cleanup.
- [x] Implement `MemorySessionStore` (for tests) and `JsonlSessionStore` (append-only `.jsonl` event logs + session metadata on disk).
- [x] Implement `HarnessRuntime` and `InProcessClient` (implements `HarnessClient` with event persistence, `broadcast` fan-out, and gap-free `after_seq` replay).
- [x] Implement the core `AgentLoop`:
  - [x] Concurrent-turn guard per session + per-turn `CancellationToken`.
  - [x] Streaming LLM event forwarding + tool-call argument accumulation.
  - [x] Policy evaluation, `ApprovalBroker` pause/resume, session allowlist updates, and tool execution.
  - [x] Max-steps guardrail and graceful cancellation handling.
- [x] Write unit tests using a deterministic `MockLlmProvider` and mock tools covering:
  - [x] Basic streaming text turn.
  - [x] Multi-step tool call loop (`ToolCallStarted` → `ToolCallFinished` → final answer).
  - [x] Approval flow (`Ask` → `AllowOnce`, `AllowSession`, `Deny`).
  - [x] Turn cancellation via `Command::CancelTurn`.
  - [x] Event replay (`subscribe(id, Some(after_seq))`) and JSONL persistence reload.

---

## M2: Built-in Tools & Default Policy (`harness-core`)

- [x] Implement workspace path resolution helper (normalizing relative paths against session `cwd`).
- [x] Implement head+tail output truncation utility (preventing oversized tool outputs from exhausting context).
- [x] Implement `read_file` tool (line-numbered output with optional `start_line` / `end_line` pagination).
- [x] Implement `write_file` tool (creates parent directories, reports bytes/lines written).
- [x] Implement `edit_file` tool (exact target match with uniqueness verification and concise diff preview).
- [x] Implement `bash` tool (`tokio::process::Command`, working directory, timeout, `CancellationToken` kill-on-cancel, captured stdout/stderr).
- [x] Implement `grep` tool (recursive regex/literal search honoring `.gitignore` via `ignore` crate, with file/match caps).
- [x] Implement `DefaultPolicyEngine` honoring `Plan`, `Ask`, `AutoEdit`, and `Yolo` modes plus per-session allowlist.
- [x] Write unit tests for all 5 tools and every `PermissionMode` policy combination.

---

## M3: Streaming LLM Provider & Headless CLI (`harness-core` + `harness-cli`)

- [x] Implement `OpenAiCompatProvider` (`reqwest` + `eventsource-stream`) supporting Chat Completions streaming, tool-call delta assembly, reasoning deltas (when present), and usage reporting.
- [x] Support OpenRouter, OpenAI, and local Ollama/vLLM via `base_url`, `api_key`, and `model` config + env vars (`OPENROUTER_API_KEY` / `OPENAI_API_KEY` / `JJ_HARNESS_BASE_URL` / `JJ_HARNESS_MODEL`).
- [x] Create `crates/harness-cli` with `clap` CLI flags (`--model`, `--base-url`, `--mode`, `--cwd`, `--session`, `--print`, `--json`, `--list-sessions`).
- [x] Configure `tracing` file appender so logs never corrupt TUI output.
- [x] Implement `--print <prompt>` headless streaming mode (plain text, interactive TTY approval fallback, and `--json` NDJSON event stream) plus persistent `--session` history hydration.

---

## M4: Declarative Rust TUI (`harness-tui` with `iocraft`)

- [x] Create `crates/harness-tui` depending only on `harness-protocol` and `iocraft`.
- [x] Build `UiState` reducer mapping `EventEnvelope` streams into renderable transcript items, active streaming buffers, tool cards, token counters, and pending approvals.
- [x] Implement `App` fullscreen loop subscribing to `HarnessClient::subscribe(...)` via `use_future`.
- [x] Implement `HeaderBar`, `TranscriptView` (`ScrollView`), `ToolCallCard`, `ApprovalBanner`, `Composer` (`TextInput`), and `StatusBar`.
- [x] Wire keyboard shortcuts (`Ctrl+C` cancel active turn, `Ctrl+Q` quit, `a`/`s`/`d` approval actions when pending) and slash commands (`/help`, `/model`, `/mode`, `/new`, `/compact`, `/quit`).
- [x] Wire `harness-cli` default interactive command to launch `harness-tui`.

---

## M5: Packaging & Distribution (Homebrew)

Release channels:
- **Prod:** `brew install josuejacobs/tap/jj-harness` (`Formula/jj-harness.rb`, updated on `vX.Y.Z` tags)
- **Beta:** `brew install josuejacobs/tap/jj-harness-beta` (`Formula/jj-harness-beta.rb`, updated on `vX.Y.Z-beta.N` tags, installed side by side as `jj-harness-beta`)

### M5.0: Research & Channel Design
- [x] Research Homebrew distribution options (custom tap vs. `homebrew-core`, prebuilt binaries vs. building from source, `cargo-dist` / `release-plz` / custom GitHub Actions automation, prod + beta dual-formula channels, and macOS code signing/notarization) and document findings in `.agents/research/05-homebrew-distribution.md`.

### M5.1: Workspace Packaging Metadata & Release Profile
- [ ] Add root `LICENSE` (MIT) file matching `Cargo.toml`.
- [ ] Populate `description`, `repository`, `homepage`, and `readme` fields in `[workspace.package]` and `crates/harness-cli/Cargo.toml`.
- [ ] Add `[profile.release]` optimizations (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `panic = "abort"`) and verify `cargo build --release --locked -p harness-cli` and `cargo test --workspace`.
- [ ] Add shell completion generation (`clap_complete` for Bash, Zsh, and Fish) to `harness-cli` with unit tests so Homebrew formulae can install completions via `generate_completions_from_executable`.

### M5.2: Multi-Platform Release Build & GitHub Release Workflow
- [ ] Create `.github/workflows/release.yml` triggered on SemVer tags (`v*.*.*`, covering prod `vX.Y.Z`, beta `vX.Y.Z-beta.N`, and optional alpha `vX.Y.Z-alpha.N`).
- [ ] Build macOS Apple Silicon (`aarch64-apple-darwin`) and cross-compiled Intel (`x86_64-apple-darwin`) binaries on `macos-15`, verifying Mach-O signatures with `codesign --verify --verbose`.
- [ ] Build Linux static `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` binaries and run offline smoke tests (`--version`, `--list-sessions`).
- [ ] Package `jj-harness`, `README.md`, and `LICENSE` into `jj-harness-<tag>-<target>.tar.gz` archives, generate `SHA256SUMS.txt`, publish the GitHub Release (automatically setting `--prerelease` when the tag contains `-`), and attach GitHub Build Provenance Attestations.

### M5.3: Homebrew Tap Setup & Dual Formula Templates (`josuejacobs/homebrew-tap`)
- [ ] Create the public `josuejacobs/homebrew-tap` repository with `README.md` and `Formula/`.
- [ ] Add formula templates / rendering script in `jj-harness` (e.g. `scripts/render-homebrew-formula.py` or `.sh`) supporting both channels:
  - [ ] Prod `Formula/jj-harness.rb` (`bin.install "jj-harness"`, `on_macos`/`on_linux` + `on_arm`/`on_intel`, shell completions, offline `test do`).
  - [ ] Beta `Formula/jj-harness-beta.rb` (`bin.install "jj-harness" => "jj-harness-beta"` for side-by-side installation, `on_macos`/`on_linux` + `on_arm`/`on_intel`, shell completions, offline `test do`).
- [ ] Add tap PR verification workflow in `josuejacobs/homebrew-tap` running `brew style` and `brew audit --strict`.

### M5.4: Automated Tag-to-Channel Formula Publishing
- [ ] Provision a scoped `HOMEBREW_TAP_TOKEN` secret (fine-grained PAT or GitHub App limited to `josuejacobs/homebrew-tap`) in the `jj-harness` repo.
- [ ] Add the `update-homebrew` job to `.github/workflows/release.yml` with explicit tag routing:
  - [ ] `vX.Y.Z` (prod) -> update `Formula/jj-harness.rb` in `josuejacobs/homebrew-tap`.
  - [ ] `vX.Y.Z-beta.N` (beta) -> update `Formula/jj-harness-beta.rb` in `josuejacobs/homebrew-tap`.
  - [ ] Other prereleases (e.g. `vX.Y.Z-alpha.N`) -> publish GitHub Pre-release only without touching Homebrew formulae.

### M5.5: Beta Dry-Run, Prod Release & End-to-End Verification
- [ ] Cut `v0.1.0-beta.1` to test the full pipeline end-to-end without affecting prod.
- [ ] Verify on macOS: `brew style`, `brew audit --strict --online`, `brew install josuejacobs/tap/jj-harness-beta`, `brew test jj-harness-beta`, and `codesign --verify` on Apple Silicon.
- [ ] Cut `v0.1.0` (prod) and verify `brew install josuejacobs/tap/jj-harness`, `brew test jj-harness`, side-by-side coexistence with `jj-harness-beta`, and `brew upgrade`.
- [ ] Update root `README.md` with Prod (`jj-harness`) and Beta (`jj-harness-beta`) Homebrew install and upgrade instructions.

### M5.6: Post-v0.1 Automation & Distribution Hardening (Optional)
- [ ] Add `release-plz` workflow (`git_release_enable = false`, `git_tag_enable = true`, `RELEASE_PLZ_TOKEN`) for automated version bump and changelog PRs.
- [ ] Add optional secret-gated Apple Developer ID `codesign --options runtime --timestamp` and `xcrun notarytool` steps for direct tarball downloads and MDM-managed Macs.
- [ ] Submit a source-build formula (`depends_on "rust" => :build`, `std_cargo_args(path: "crates/harness-cli")`) to `homebrew-core` once repository notability thresholds are met.

---

## M6: Deterministic Hardening & E2E Testing

### M6.0: Audit & Deterministic Engineering Blueprint
- [x] Audit workspace types, lints, dependencies, and test coverage, and document the deterministic engineering and offline E2E roadmap in `.agents/research/06-deterministic-codebase-and-e2e.md`.

### M6.1: Hygiene & Baseline Lint Activation
- [ ] Remove unused direct dependencies (`thiserror` in `harness-core`, `tracing` in `harness-tui`).
- [ ] Fix `unreachable_pub` warnings in `harness-cli`, prune dead public constructors/helpers, and fix the `UiState::session_short_id()` non-ASCII byte-slice panic.
- [ ] Minimize `tokio` features per crate instead of workspace-wide `features = ["full"]` (keeping `fs`/`process`/`net` out of `harness-tui`).
- [ ] Align `rust-version = "1.89"` in `Cargo.toml` with `Cargo.lock`.
- [ ] Add `rustfmt.toml`, root `[workspace.lints]` + `[lints] workspace = true` in all crates, and `clippy.toml` (`disallowed-methods`/`disallowed-types`).

### M6.2: Architecture Guardrails & CI Bootstrap
- [ ] Add `crates/harness-cli/tests/architecture_boundaries.rs` enforcing workspace dependency DAG invariants via `cargo metadata`.
- [ ] Add `deny.toml` (v2) banning `openssl`/`openssl-sys`, unapproved licenses, yanked advisories, and unknown registries.
- [ ] Add `.config/ast-grep/` (`sgconfig.yml`, rules banning stdio macros in libs, filesystem/process I/O in `harness-tui`, and direct `std::env::var` outside `harness-cli`, plus rule tests).
- [ ] Add `.config/nextest.toml`, `justfile`, and `.github/workflows/ci.yml` (`static-gates`, `test-and-e2e` on Ubuntu + macOS, and `msrv`).

### M6.3: Offline Mock SSE Server, Contract Suites & Headless CLI E2E
- [ ] Create dev-only `crates/harness-test-support` with an offline loopback `MockLlmServer` supporting both OpenAI-compat and native Gemini SSE endpoints.
- [ ] Add `crates/harness-core/tests/provider_contract.rs` covering `OpenAiCompatProvider` and `GeminiProvider` wire framing, tool-call deltas, metadata echo, HTTP errors, and cancellation.
- [ ] Add `crates/harness-core/tests/store_contract.rs` and `client_contract.rs` for `SessionStore` and `HarnessClient`.
- [ ] Add `crates/harness-cli/tests/e2e_cli_headless.rs` exercising the compiled binary (`--print`, `--json`, workspace tools, path-escape blocking, permission modes, `--session` resume, `--list-sessions`, HTTP errors, `SIGINT`).

### M6.4: Two-Tier TUI E2E & Snapshot Testing
- [ ] Add `crates/harness-tui/tests/e2e_iocraft.rs` with virtual terminal rendering and `insta` `Canvas` snapshots (`80x24`, `120x36`), plus `crates/harness-protocol/tests/wire_golden.rs` wire compatibility snapshots.
- [ ] Add `crates/harness-cli/tests/e2e_tui_mock_term.rs` (full-stack `iocraft` + `InProcessClient` + `MockLlmServer`).
- [ ] Add `crates/harness-cli/tests/e2e_tui_pty.rs` (`portable-pty` + `vt100` event-driven `PtyHarness`) covering interactive TUI approvals, cancellation, slash commands, and interactive headless `--mode ask`.
- [ ] Add `crates/harness-cli/tests/e2e_live_smoke.rs` (`#[ignore]`, `JJ_HARNESS_LIVE_E2E=1`) and manual `workflow_dispatch` job in `.github/workflows/nightly.yml`.

### M6.5: Type-Level Hardening & Deep Modules
- [ ] Replace stringly-typed IDs with validated newtypes (`SessionId`, `TurnId`, `RequestId`, `CallId`, `EventSeq`) in `harness-protocol` and add `WorkspacePath`, `SecretString`, `NonZeroUsize` max steps, and `ToolCapability` in `harness-core`.
- [ ] Convert `ChatMessage`, `UiState` (`TurnPhase`), `SessionState` (`TurnLifecycle`), and `Composer` (`ComposerMode`) to algebraic enums.
- [ ] Split `crates/harness-core/src/runtime.rs` into private submodules, narrow `harness-core/src/lib.rs` exports, unify provider defaults and SSE plumbing, and derive tool schemas via `schemars`.
- [ ] Update `.agents/design/protocol-and-core.md` and `.agents/design/tui-design.md` to match the hardened types.

### M6.6: Property Testing, Mutation Testing, Fuzzing & Deterministic Simulation
- [ ] Add `proptest` suites (`harness-protocol`, `resolve_path`, `truncate_output`, `UiState`, `hydrate_from_events`, and differential `MemorySessionStore` vs. `JsonlSessionStore` oracle).
- [ ] Configure `[profile.mutants]` and `.cargo/mutants.toml`, enable PR `--in-diff` mutation testing in `ci.yml`, and schedule nightly sweeps on critical modules in `nightly.yml`.
- [ ] Add `fuzz/` targets (`fuzz_openai_sse`, `fuzz_gemini_sse`, `fuzz_jsonl_store`, `fuzz_resolve_path`) with committed regression corpora.
- [ ] Inject `Clock` and `IdGenerator` into `HarnessRuntime` for deterministic simulation tests, add targeted Kani/Stateright checks prior to `harness-server`, and prune redundant prose from `AGENTS.md`.

---

## M7: Phase 2 & 3 Extensions (Post-MVP)

- [ ] Native Anthropic Messages API provider (prompt caching, extended thinking).
- [x] Native Gemini API provider.
- [ ] Automatic `AGENTS.md` workspace instruction loading.
- [ ] Context `Compactor` implementation (automatic threshold + `/compact`).
- [ ] Shadow-git checkpointing and `/restore` rollback.
- [ ] `harness-mcp` crate bridging external MCP servers via `rmcp` into `ToolRegistry`.
- [ ] `harness-server` daemon (UDS / HTTP+SSE) + `RemoteClient` impl of `HarnessClient` for live detach/reattach and multi-client sessions.
- [ ] `harness-sandbox` OS isolation (macOS Seatbelt `sandbox-exec`, Linux Landlock/bwrap).
- [ ] Optional `harness-acp` (`--acp` stdio server) for editor integration (Zed, Neovim, JetBrains).
