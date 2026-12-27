# `jj-harness` Implementation Plan

This folder tracks the phased implementation of `jj-harness` based on the architecture in [`.agents/design/`](../design/README.md). See [MILESTONES.md](MILESTONES.md) for the full task-by-task checklist.

## Milestone Summary

- **M0: Workspace & Protocol (`harness-protocol`)** *(complete, 3 tests passing)*: Cargo workspace setup, shared domain types (`Command`, `EventEnvelope`, `HarnessEvent`, `ApprovalDecision`, `PermissionMode`), and the `HarnessClient` transport trait.
- **M1: Core Engine & Event Persistence (`harness-core`)** *(complete, verified with mock-provider tests)*: Modular trait seams (`LlmProvider`, `Tool`, `PolicyEngine`, `SessionStore`, `LifecycleHook`, `Compactor`), `ApprovalBroker`, append-only JSONL & in-memory stores, `InProcessClient`, and the core streaming ReAct agent loop.
- **M2: Built-in Tools & Safety (`harness-core`)** *(complete, 13 core/tool/policy tests passing)*: 5 foundational workspace-scoped tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`) with output truncation, cancellation support, and `DefaultPolicyEngine` rules.
- **M3: OpenAI-Compatible Provider & Headless CLI (`harness-core` + `harness-cli`)** *(complete, 7 CLI tests + 25 core tests + 3 protocol tests passing)*: Streaming SSE `OpenAiCompatProvider` (OpenRouter / OpenAI / Ollama / vLLM) and native `GeminiProvider`, config resolution, file-based `tracing` logs, `--print` / `--json` headless mode, and cross-run `--session` resumption.
- **M4: Declarative Rust TUI (`harness-tui`)** *(complete, 7 TUI tests passing)*: Fullscreen `iocraft` interface consuming only `harness-protocol`, with a live streaming transcript, tool cards, interactive approval banner, slash commands, and status bar.
- **M5: Phase 2/3 Extensions (Post-MVP)**: Native Anthropic provider, `AGENTS.md` discovery, context compaction, shadow-git checkpointing (`/restore`), MCP (`rmcp`), daemon server (`harness-server` over UDS / HTTP+SSE), OS sandboxing, and optional `--acp` adapter.
- **M6: Packaging & Distribution (Homebrew)** *(in progress: M6.0 research complete, split into M6.1–M6.6)*: Automated multi-platform GitHub Release builds, SHA-256 checksums, dual-channel `josuejacobs/homebrew-tap` formulae (`jj-harness` prod + `jj-harness-beta` beta), and `brew audit` / `brew test` verification.
