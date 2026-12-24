//! Declarative Rust TUI for `jj-harness` built with `iocraft`.
//!
//! Depends strictly on `harness-protocol` (`HarnessClient`, `Command`, `EventEnvelope`)
//! and never on `harness-core`.

pub mod app;
pub mod commands;
pub mod components;
pub mod state;

pub use app::{run_tui, TuiOptions};
pub use commands::{parse_slash_command, SlashCommand, HELP_TEXT};
pub use state::{PendingApproval, ToolCallView, ToolStatus, TranscriptItem, UiState};
