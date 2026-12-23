# TUI Design (`harness-tui` with `iocraft`)

## 1. Architecture & Data Flow

`harness-tui` is a pure consumer of `Arc<dyn HarnessClient>` from `harness-protocol`.

```text
  HarnessClient::subscribe(session_id) ──► use_future ──► UiState::apply(EventEnvelope)
                                                                     │
  use_terminal_events (keys/resize)    ──► dispatch ──► Command ─────┘
                                               │                     ▼
                                               ▼               iocraft element!
                                  HarnessClient::send_command    (Taffy Flexbox)
```

## 2. Screen Layout

```text
┌─ jj-harness ────────── model: <active-model> ──────────── mode: ask ────────┐
│                                                                              │
│  [ScrollView: Transcript]                                                    │
│   • User messages                                                            │
│   • Assistant messages (streaming live text & optional dimmed reasoning)     │
│   • Collapsible ToolCallCard (status badge, args summary, output preview)    │
│                                                                              │
│  [Conditional: ApprovalBanner when pending_approval is active]               │
│   Tool: bash — `cargo test`                                                  │
│   [a] Allow once   [s] Allow for session   [d] Deny                          │
├──────────────────────────────────────────────────────────────────────────────┤
│ > [TextInput: Composer]                                                      │
└─ status/spinner │ tokens: in/out ─────── Ctrl+C cancel │ Ctrl+Q quit ────────┘
```

## 3. Component Tree

- `App` — Root component owning `UiState` (`use_state`), event subscription (`use_future`), and global key handling (`use_terminal_events`).
- `HeaderBar` — Displays workspace basename, active model, permission mode, and session ID suffix.
- `TranscriptView` — Scrollable list of `TranscriptItem`s (`UserMessage`, `AssistantMessage`, `ToolCall`, `SystemNotice`, `ErrorNotice`).
- `ToolCallCard` — Shows tool name, status (`running` / `awaiting approval` / `done` / `error`), preview, and expandable/truncated output.
- `ApprovalBanner` — Captures `a` (AllowOnce), `s` (AllowSession), `d` (Deny) while a permission request is pending.
- `Composer` — `iocraft` `TextInput` handling prompt submission and slash commands.
- `StatusBar` — Active turn indicator, cumulative token usage, keybinding hints.

## 4. Slash Commands (v0.1)

- `/help` — Show available slash commands and keybindings.
- `/model <name>` — Switch active model (`Command::SetModel`).
- `/mode <plan|ask|auto-edit|yolo>` — Switch permission mode (`Command::SetMode`).
- `/new` — Create and switch to a fresh session.
- `/compact` — Trigger context compaction (`Command::Compact`).
- `/quit` — Exit cleanly.
