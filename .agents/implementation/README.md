# `jj-harness` Implementation Plan

This folder tracks the phased implementation of `jj-harness` based on the architecture in [`.agents/design/`](../design/README.md). See [MILESTONES.md](MILESTONES.md) for the full task-by-task checklist.

## Milestone Summary

- [x] **M0: Workspace & Protocol (`harness-protocol`)** *(complete, 3 tests passing)*: Cargo workspace setup, shared domain types (`Command`, `EventEnvelope`, `HarnessEvent`, `ApprovalDecision`, `PermissionMode`), and the `HarnessClient` transport trait.
- [x] **M1: Core Engine & Event Persistence (`harness-core`)** *(complete, verified with mock-provider tests)*: Modular trait seams (`LlmProvider`, `Tool`, `PolicyEngine`, `SessionStore`, `LifecycleHook`, `Compactor`), `ApprovalBroker`, append-only JSONL & in-memory stores, `InProcessClient`, and the core streaming ReAct agent loop.
- [x] **M2: Built-in Tools & Safety (`harness-core`)** *(complete, 13 core/tool/policy tests passing)*: 5 foundational workspace-scoped tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`) with output truncation, cancellation support, and `DefaultPolicyEngine` rules.
- [x] **M3: OpenAI-Compatible Provider & Headless CLI (`harness-core` + `harness-cli`)** *(complete, 7 CLI tests + 25 core tests + 3 protocol tests passing)*: Streaming SSE `OpenAiCompatProvider` (OpenRouter / OpenAI / Ollama / vLLM) and native `GeminiProvider`, config resolution, file-based `tracing` logs, `--print` / `--json` headless mode, and cross-run `--session` resumption.
- [x] **M4: Declarative Rust TUI (`harness-tui`)** *(complete, 7 TUI tests passing)*: Fullscreen `iocraft` interface consuming only `harness-protocol`, with a live streaming transcript, tool cards, interactive approval banner, slash commands, and status bar.
- [ ] **M5: Packaging & Distribution (Homebrew)** *(in progress: M5.0–M5.3 + M5.4 workflow merged to `main`; `HOMEBREW_TAP_TOKEN` secret and M5.5 beta/prod verification remaining)*: Automated multi-platform GitHub Release builds, SHA-256 checksums, dual-channel `josuejacobs/homebrew-tap` formulae (`jj-harness` prod + `jj-harness-beta` beta), and `brew audit` / `brew test` verification.
- [ ] **M6: Deterministic Hardening & E2E Testing** *(M6.0 audit/research complete, split into M6.1–M6.6)*: Strict workspace lints, architecture boundary enforcement, offline mock SSE contract & headless/TUI/PTY E2E suites, validated newtypes and algebraic state machines, plus property/mutation/fuzz testing.
- [ ] **M7: Phase 2 & 3 Extensions (Post-MVP)**: Native Anthropic provider (Gemini already implemented), `AGENTS.md` discovery, context compaction, shadow-git checkpointing (`/restore`), MCP (`rmcp`), daemon server (`harness-server` over UDS / HTTP+SSE), OS sandboxing, and optional `--acp` adapter.
