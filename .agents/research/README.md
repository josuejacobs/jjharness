# Agent Harness Research & Landscape Investigation

**Date:** December 2026  
**Goal:** Investigate current architectural patterns, terminal UI (TUI) frameworks, communication protocols, and Rust ecosystem libraries to inform the design of a custom agent harness (TUI frontend + Rust backend).

---

## Research Index

1. [**01: Reference Architectures**](01-reference-architectures.md)  
   Deep dives into OpenAI Codex (`codex-rs`), Google Gemini CLI, OpenRouter's `create-agent-tui`, plus influential peer harnesses (OpenCode and `pi-coding-agent`).
2. [**02: TUI Frameworks & Terminal Rendering**](02-tui-frameworks-and-rendering.md)  
   Comparison of Ratatui, `iocraft`, Ink, OpenTUI, and Bubbletea, along with single-binary vs. split-process trade-offs and hard-won terminal engineering patterns (DECSET 2026 synchronized output, alternate buffer vs. inline viewport, Kitty keyboard protocol, streaming markdown/diffs).
3. [**03: Rust Backend, Protocols & Ecosystem**](03-rust-backend-and-protocols.md)  
   Backend paradigms (direct LLM loop vs. ACP multi-agent orchestrator vs. hybrid), wire protocols (ACP, MCP, JSON-RPC 2.0, HTTP+SSE, UDS), core harness subsystems (sandboxing, policy engine, checkpointing, compaction, hooks), and vetted Rust crates.
4. [**04: Architecture RFC (`jj-harness`)**](04-architecture-rfc.md)  
   Locked architectural decisions (Direct LLM engine, `iocraft` TUI, in-process + `HarnessClient` transport trait, minimal core + modular traits), crate boundaries, core Rust traits, and phased build plan.
5. [**05: Homebrew Distribution Strategy (`jj-harness`)**](05-homebrew-distribution.md)  
   Comparison of custom tap (`josuejacobs/homebrew-tap`) vs. `homebrew-core`, prebuilt binaries (macOS ARM64/Intel + Linux musl/glibc) vs. source builds, release automation (`cargo-dist`, `release-plz`, and custom GitHub Actions + SHA-256 formula updates), and macOS code signing and notarization trade-offs.
6. [**06: Deterministic Codebase Engineering & E2E Testing (`jj-harness`)**](06-deterministic-codebase-and-e2e.md)  
   Grounded audit and roadmap for self-governing Rust engineering across `jj-harness`: type-level state machines and validated newtypes, deep modules, `ast-grep` codemods, strict workspace `clippy`/`rustfmt`/`cargo-deny`/`cargo-machete` and `cargo metadata` boundary checks, snapshot/property/contract/mutation/fuzz testing, offline mock HTTP SSE and two-tier (`iocraft` + `portable-pty`/`vt100`) E2E suites, and concrete GitHub Actions CI workflows.
7. [**07: LLM Evaluation Strategy (`jj-harness`)**](07-evals-strategy.md)  
   Staged LLM evaluation strategy grounded in Hamel Husain's methodology and audited against `jj-harness`: separating deterministic tests (Doc 06) from genuine model-in-the-loop evals, leveraging `events.jsonl` and headless `--print`/`--json` mode for zero-friction trace review, open/axial coding, and Level 1 code assertions, plus strict entry criteria for Level 2 LLM-as-judge evals, cost/CI tradeoffs, and concrete starter schemas.

---

## Executive Summary

Across modern coding and general-purpose agent harnesses (`openai/codex`, `google-gemini/gemini-cli`, OpenCode, Pi, OpenRouter's TUI templates), the industry has converged on five core architectural principles:

1. **Strict UI / Engine Decoupling:** Never tangle terminal rendering with LLM loops or tool execution. Modern harnesses separate the core engine from the TUI via an explicit typed protocol, using either in-process async channels (`SubmissionQueue` / `EventQueue` as in early `codex-rs`) or out-of-process IPC (**JSON-RPC 2.0 over stdio/UDS/WebSocket** as in Codex's `app-server` and **ACP**, or **HTTP + SSE** as in OpenCode). This unlocks headless/CI scripting, IDE integrations, and detachable sessions for free.
2. **Event-Driven State Machines:** Every turn, streaming token delta, tool call, permission request, and cancellation is modeled as a typed, serializable event. Persistence (JSONL event logs or SQLite), session resume/branching, and TUI state updates all consume the exact same event stream.
3. **Standardized Protocol Boundaries:**
   - **MCP (Model Context Protocol)** for **Agent -> Tools/Resources** (via `rmcp` in Rust).
   - **ACP (Agent Client Protocol)** for **Client/TUI/Editor -> Agent** (via `agent-client-protocol` in Rust), enabling one harness to drive or expose agents like Gemini CLI, Codex, and Claude Code uniformly.
4. **Terminal Rendering Without Flicker:** High-velocity token streaming (50–150+ tok/s) broke naïve terminal UIs. Production agent TUIs require **DECSET 2026 Synchronized Output** (`\x1b[?2026h` / `\x1b[?2026l`), careful **alternate screen vs. inline viewport** strategy, differential cell rendering, and **Kitty Keyboard Protocol** support for reliable multiline input (`Shift+Enter`, bracketed paste).
5. **Defense-in-Depth Safety:** Harnesses rely on three orthogonal layers: a **Policy Engine** (declarative allow/ask/deny rules), **OS-level Sandboxing** (macOS Seatbelt/`sandbox-exec`, Linux Landlock + seccomp + Bubblewrap), and **Checkpointing** (automatic shadow-git or VCS snapshots before file mutations for instant `/restore`).

---

## Key Architectural Decisions to Make Next

Before writing code, four foundational design forks should be decided:

| Decision | Option A | Option B | Option C (Hybrid) |
| :--- | :--- | :--- | :--- |
| **1. What the Rust Backend Calls** | **Direct LLM Engine:** Rust runs the ReAct loop & tools directly against OpenRouter / Anthropic / OpenAI / Gemini APIs. | **Agent Orchestrator:** Rust spawns & manages external coding agents (Codex, Gemini CLI, Claude Code) via **ACP** / JSON-RPC. | **Hybrid Runtime:** Unified internal `AgentProvider` trait supporting both a native Rust LLM loop and external ACP agents. |
| **2. TUI Technology** | **Ratatui (Rust):** Single binary, zero GC pauses, native performance, massive widget ecosystem. | **Ink / OpenTUI (TS):** React/Solid DX, rapid UI iteration, talks to Rust backend via IPC (UDS/stdio/HTTP+SSE). | **`iocraft` (Rust):** React-like declarative components + Flexbox (Taffy) inside a single Rust binary. |
| **3. Process Topology** | **In-Process (Monolith Binary):** TUI & core in separate crates connected via `tokio::mpsc` queues, with optional headless `--acp` / `--json` flags. | **Client-Server Daemon:** Long-lived Rust daemon over Unix Domain Socket (or HTTP+SSE) that the TUI attaches and detaches from cleanly. | **Core Library + Dual Transport:** Core runs over an abstract transport trait (in-process channels by default, UDS/stdio server on demand). |
| **4. Tool & Context Philosophy** | **Minimalist Core (Pi style):** 4–6 core tools (`read`, `write`, `edit`, `bash`, `glob`, `grep`), transparent system prompt, extensions/MCP optional. | **Batteries-Included (Gemini/Codex style):** Built-in policy engine, hooks, subagents, checkpointing, web search, MCP client, skills. | **Minimal Core + Modular Traits:** Start with minimal loop + clean extension points (Policy, Hooks, MCP, Checkpointing) layered in phases. |

---

## Recommended Starting Path (Strawman)

If optimizing for **performance, maintainability, and future flexibility** with a Rust backend:

- **Workspace Layout:** Cargo workspace with strictly decoupled crates:
  - `harness-protocol`: Shared message/event types (aligned with ACP / JSON-RPC 2.0 semantics).
  - `harness-core`: Agent loop, provider abstraction (native LLM + ACP adapter), tool registry, policy engine, session store.
  - `harness-server`: Optional stdio / UDS / HTTP+SSE server wrapper exposing `harness-core`.
  - `harness-tui`: **Ratatui** (or separate TS **OpenTUI/Ink** frontend if React DX is strongly preferred) consuming only `harness-protocol`.
  - `harness-cli`: Thin binary wiring CLI flags, interactive TUI mode, headless JSON-stream mode, and server mode.
- **Why this works:** Even if you start with a Ratatui TUI (or start with an Ink TUI), enforcing a clean `harness-protocol` boundary from day one means you can swap or add frontends (Ratatui, Ink/OpenTUI, Web UI, IDE plugin) without rewriting the Rust backend.
