# 02: TUI Frameworks & Terminal Rendering

Choosing a TUI framework for an AI agent harness is fundamentally different from building a normal CLI. Agent harnesses stream 50–150+ tokens/second, render incremental Markdown and syntax-highlighted diffs, show live concurrent tool outputs, and prompt for interactive approvals, all while accepting multi-line user input.

---

## 1. Framework Comparison

| Framework | Language & Runtime | Rendering Paradigm | Layout Engine | Pairing with Rust Backend | Strengths | Risks / Trade-offs |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **Ratatui** | Rust (native binary) | Immediate-mode cell buffer + diffing | Constraint splits (`Layout`, `Constraint`) | **Native (Same Binary)** or IPC | Zero GC pauses, negligible memory, instant startup, battle-tested (`codex-rs`), huge widget ecosystem, direct access to backend types | Higher UI boilerplate, manual state/event loop (TEA pattern), and text wrapping & scrolling require explicit care |
| **`iocraft`** | Rust (native binary) | Declarative Virtual DOM + hooks (`use_state`, `use_future`) | **Taffy** (CSS Flexbox) | **Native (Same Binary)** or IPC | React/Ink-like ergonomics in pure Rust, single binary, native async hooks | Smaller ecosystem & fewer complex widgets than Ratatui, newer project |
| **Ink** | TypeScript (Node.js / Bun) | React reconciler -> ANSI strings | **Yoga** (CSS Flexbox) | **Multi-Process IPC** (stdio / UDS / HTTP+SSE) | Fastest UI iteration if you know React, with a rich component ecosystem (`gemini-cli`, early Claude Code) | V8 memory & startup overhead, notorious flicker/reconciler lag under heavy streaming without alt-buffer + sync-output patches, and ships Node/Bun + Rust binary |
| **OpenTUI** | TypeScript (Solid/React) + **Zig native core** | Native Zig cell buffer + diffing via FFI | **Yoga** (via Zig) | **Multi-Process IPC** | Solves Ink's JS rendering bottleneck while keeping React/Solid DX (powers OpenCode) | Requires Bun or bleeding-edge Node FFI, two native toolchains (Rust backend + Zig TUI core), and rapid ecosystem churn |
| **Bubbletea** | Go (native binary) | Elm Architecture (TEA) string views | `lipgloss` box styling | **Multi-Process IPC** | Clean TEA model, great styling (`lipgloss`) | Adds Go toolchain alongside Rust for no clear benefit over Ratatui |

---

## 2. Pairing Options with a Rust Backend

### Option 1: All-Rust (`Ratatui` or `iocraft`), Single Binary
```text
┌──────────────────────────────────────────────────────────┐
│                     Single Rust Binary                   │
│  ┌──────────────────┐  protocol   ┌───────────────────┐  │
│  │   harness-tui    │ ◄─────────► │   harness-core    │  │
│  │ (Ratatui/iocraft)│  mpsc / UDS │  (Tokio runtime)  │  │
│  └──────────────────┘             └───────────────────┘  │
└──────────────────────────────────────────────────────────┘
```
- **Pros:** One language, one build (`cargo build`), instant `<10ms` startup, zero serialization overhead when embedded (while still supporting UDS/stdio IPC for daemon or external clients), zero GC jitter during token streaming, trivial single-binary distribution.
- **Cons:** Building complex rich-text chat views, smooth scrollback, and custom text editors takes more upfront engineering in Ratatui than composing React components in Ink.

### Option 2: TypeScript TUI (`Ink` or `OpenTUI`) + Rust Backend Daemon
```text
┌──────────────────────┐   JSON-RPC 2.0 / HTTP+SSE    ┌──────────────────────┐
│  TS TUI Frontend     │ ◄──────────────────────────► │  Rust Backend Daemon │
│  (Ink / OpenTUI)     │   (stdio / UDS / localhost)  │  (harness-core)      │
└──────────────────────┘                              └──────────────────────┘
```
- **Pros:** Rapid UI/UX experimentation with React/Solid components, Tailwind/Flexbox-like mental model, easy to reuse frontend state logic if you ever build a web UI.
- **Cons:** Two build toolchains (Cargo + Bun/Node), two-process lifecycle management (spawning, crash recovery, orphan cleanup), higher RAM usage, and Ink flicker engineering unless using OpenTUI or alt-buffer incremental rendering.

**Recommendation:** If you want a crisp, rock-solid native developer tool (following the exact trajectory OpenAI took when rewriting Codex from Ink to Ratatui), **Ratatui** is the strongest default. If you want React ergonomics *inside* Rust without adding Node/Bun, prototype a small screen with **`iocraft`** first to see if it covers your layout needs. Only pick **Ink / OpenTUI** if rapid React/Solid UI iteration outweighs shipping a two-runtime architecture.

---

## 3. Hard-Won Terminal Rendering Engineering Lessons

Regardless of framework, every production AI coding TUI runs into five specific terminal engineering traps. Plan for these up front:

### A. Flicker Elimination: DECSET 2026 Synchronized Output
Modern GPU-accelerated terminals (Ghostty, Kitty, WezTerm, Alacritty, iTerm2, Windows Terminal) render bytes as soon as they arrive on the PTY. Without frame bracketing, a terminal draws half-cleared frames between cursor movements, causing visible flicker during fast LLM streaming.
- **Fix:** Wrap every frame flush in **DEC Mode 2026**:
  - Begin frame: `\x1b[?2026h`
  - End frame: `\x1b[?2026l`
- **Frame Throttling:** Coalesce incoming token deltas and cap redraws to ~30–60 FPS (e.g., 16ms–33ms tick budget) rather than redrawing on every single 1–2 byte SSE chunk.
- **Multiplexer Note:** Document tmux passthrough (`set -as terminal-features ',xterm*:sync'`) for users running inside `tmux`.

### B. Alternate Screen Buffer vs. Inline Viewport (The Scrollback Trap)
| Strategy | How It Works | Pros | Cons |
| :--- | :--- | :--- | :--- |
| **Alternate Screen (`EnterAlternateScreen`)** | Full-screen canvas like `vim`/`htop` that restores the terminal on exit. | Clean modals, sidebars, pinned input bar, zero flicker, full mouse/scroll control. | Disables native terminal scrollback & sometimes breaks native mouse text selection (requires custom copy/scroll handling). |
| **Inline Viewport (Ratatui `Viewport::Inline` / Codex pattern)** | Commits finished conversation items into native scrollback (`insert_before`) while keeping only the active spinner + input box live at the bottom. | Native terminal scrollback & text selection work naturally, and it feels like a real CLI. | Tricky resize handling, harder to render full-screen overlays, sidebars, or split diff panes, and more edge cases across terminal emulators. |

- **Emerging Best Practice:** Support **Alternate Screen** with crisp internal scrollback + mouse-wheel support + copy shortcuts (`Ctrl+Y`/OSC 52 clipboard) as the reliable default (the path Gemini CLI moved *to*), OR adopt Codex's **inline viewport + committed history** pattern with a toggleable full-screen view for diffs/inspectors.

### C. Modern Input Handling: Kitty Keyboard Protocol & Bracketed Paste
Classic ANSI terminals cannot distinguish `Enter` from `Shift+Enter` or `Ctrl+M`, and multi-line pastes can accidentally submit half-pasted prompts.
- **Bracketed Paste (`EnableBracketedPaste`):** Essential from day one so pasting code blocks inserts them into the input buffer rather than triggering submit.
- **Kitty Keyboard Protocol (`PushKeyboardEnhancementFlags` in Crossterm):** Enables unambiguous `Shift+Enter` (newline) vs. `Enter` (submit), key release events, and modifier combos across modern terminals (Ghostty, Kitty, WezTerm, Foot, iTerm2), with graceful fallback (`Alt+Enter` / `Ctrl+J` / trailing `\`) for legacy terminals.

### D. Streaming Markdown, Code Blocks & Diffs
- Don't re-parse the entire conversation history on every token!
- **Memoize completed blocks:** Once a message or tool output is finalized, cache its rendered `Vec<Line>` (with wrapped width keyed to terminal columns) and only re-parse the *currently streaming* tail block.
- **Rust Rendering Pipeline:** `pulldown-cmark` (Markdown AST) + `syntect` or `two-face` (syntax highlighting with cached `SyntaxSet` / `ThemeSet`) + `similar` (unified/inline word-level diffs) + `unicode-width` / `textwrap` (accurate CJK & emoji column wrapping).

### E. UI Architecture Pattern (TEA / Elm Architecture in Ratatui)
Structure `harness-tui` around unidirectional data flow:
```text
Terminal Events (Crossterm) ──┐
                              ├──► Event Loop ──► App::update(Action) ──► State
Backend Events (Protocol) ────┘                                             │
                                                                            ▼
                                                                   App::render(Frame)
```
- Separate **Widget/Component State** (scroll offsets, input buffer, modal focus, collapsed tool cards) from **Domain State** (messages, active turn, pending approvals, token counts).
- Never block the render loop on I/O, disk reads, or HTTP calls. Dispatch commands asynchronously over channels to `harness-core`.
