//! Pure UI view-state reducer mapping [`EventEnvelope`] streams into renderable transcript
//! items, active streaming buffers, tool call cards, token counters, and approval banners.

use std::path::PathBuf;

use harness_protocol::{
    ApprovalDecision, EventEnvelope, HarnessEvent, PermissionMode, RequestId, SessionId,
    SessionInfo, StopReason, TokenUsage,
};
use serde_json::Value;

/// Maximum characters shown inside an inline tool card output preview.
const MAX_TOOL_PREVIEW_CHARS: usize = 600;
/// Maximum lines shown inside an inline tool card output preview.
const MAX_TOOL_PREVIEW_LINES: usize = 8;

/// Lifecycle state of a single tool invocation card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Running,
    AwaitingApproval,
    Done,
    Error,
}

impl ToolStatus {
    pub fn badge(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::AwaitingApproval => "approval",
            Self::Done => "done",
            Self::Error => "error",
        }
    }
}

/// Rendered representation of a single tool invocation in the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallView {
    pub call_id: String,
    pub name: String,
    pub args_summary: String,
    pub status: ToolStatus,
    pub output: String,
}

/// Ordered items displayed inside `TranscriptView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptItem {
    UserMessage {
        text: String,
    },
    AssistantMessage {
        text: String,
        reasoning: Option<String>,
    },
    ToolCall(ToolCallView),
    SystemNotice {
        text: String,
    },
    ErrorNotice {
        text: String,
    },
}

/// Currently active human-in-the-loop approval prompt awaiting `a` / `s` / `d`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingApproval {
    pub request_id: RequestId,
    pub call_id: String,
    pub tool: String,
    pub preview: String,
}

/// Complete domain view state rendered by the `iocraft` component tree.
#[derive(Debug, Clone)]
pub struct UiState {
    pub session_id: SessionId,
    pub cwd: PathBuf,
    pub model: String,
    pub mode: PermissionMode,
    pub show_reasoning: bool,
    pub items: Vec<TranscriptItem>,
    pub streaming_text: String,
    pub streaming_reasoning: String,
    pub turn_running: bool,
    pub usage: TokenUsage,
    pub pending_approval: Option<PendingApproval>,
    pub last_seq: u64,
}

impl UiState {
    pub fn from_session(info: &SessionInfo, show_reasoning: bool) -> Self {
        Self {
            session_id: info.id.clone(),
            cwd: info.cwd.clone(),
            model: info.model.clone(),
            mode: info.mode,
            show_reasoning,
            items: Vec::new(),
            streaming_text: String::new(),
            streaming_reasoning: String::new(),
            turn_running: false,
            usage: TokenUsage::default(),
            pending_approval: None,
            last_seq: 0,
        }
    }

    /// Reset UI state when switching to a brand-new session (`/new`).
    pub fn reset_for_session(&mut self, info: &SessionInfo) {
        self.session_id = info.id.clone();
        self.cwd = info.cwd.clone();
        self.model = info.model.clone();
        self.mode = info.mode;
        self.items.clear();
        self.streaming_text.clear();
        self.streaming_reasoning.clear();
        self.turn_running = false;
        self.usage = TokenUsage::default();
        self.pending_approval = None;
        self.last_seq = 0;
    }

    pub fn push_system_notice(&mut self, text: impl Into<String>) {
        self.items.push(TranscriptItem::SystemNotice { text: text.into() });
    }

    pub fn push_error(&mut self, text: impl Into<String>) {
        self.items.push(TranscriptItem::ErrorNotice { text: text.into() });
    }

    /// Short suffix of the session ID for compact display in the header bar.
    pub fn session_short_id(&self) -> &str {
        let len = self.session_id.len();
        if len <= 8 {
            &self.session_id
        } else {
            &self.session_id[len - 8..]
        }
    }

    /// Workspace directory basename for compact display in the header bar.
    pub fn workspace_name(&self) -> String {
        self.cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.cwd.display().to_string())
    }

    /// Reduce a single backend [`EventEnvelope`] into UI state.
    pub fn apply_event(&mut self, env: &EventEnvelope) {
        if env.session_id != self.session_id {
            return;
        }
        if env.seq <= self.last_seq {
            return;
        }
        self.last_seq = env.seq;

        match &env.event {
            HarnessEvent::SessionCreated { cwd, model, mode } => {
                self.cwd = cwd.clone();
                self.model = model.clone();
                self.mode = *mode;
            }
            HarnessEvent::TurnStarted { prompt, .. } => {
                self.flush_streaming();
                self.items.push(TranscriptItem::UserMessage {
                    text: prompt.clone(),
                });
                self.turn_running = true;
            }
            HarnessEvent::ReasoningDelta { delta, .. } => {
                self.streaming_reasoning.push_str(delta);
            }
            HarnessEvent::TextDelta { delta, .. } => {
                self.streaming_text.push_str(delta);
            }
            HarnessEvent::ToolCallStarted {
                call_id,
                name,
                args,
                ..
            } => {
                self.flush_streaming();
                self.items.push(TranscriptItem::ToolCall(ToolCallView {
                    call_id: call_id.clone(),
                    name: name.clone(),
                    args_summary: summarize_tool_args(name, args),
                    status: ToolStatus::Running,
                    output: String::new(),
                }));
            }
            HarnessEvent::ApprovalRequested {
                request_id,
                call_id,
                tool,
                preview,
                ..
            } => {
                if let Some(card) = self.find_tool_mut(call_id) {
                    card.status = ToolStatus::AwaitingApproval;
                }
                self.pending_approval = Some(PendingApproval {
                    request_id: request_id.clone(),
                    call_id: call_id.clone(),
                    tool: tool.clone(),
                    preview: preview.clone(),
                });
            }
            HarnessEvent::ApprovalResolved {
                request_id,
                decision,
            } => {
                let resolved_call_id = self
                    .pending_approval
                    .as_ref()
                    .filter(|p| p.request_id == *request_id)
                    .map(|p| p.call_id.clone());

                if resolved_call_id.is_some() {
                    self.pending_approval = None;
                }

                if let Some(call_id) = resolved_call_id {
                    if let Some(card) = self.find_tool_mut(&call_id) {
                        card.status = match decision {
                            ApprovalDecision::AllowOnce | ApprovalDecision::AllowSession => {
                                ToolStatus::Running
                            }
                            ApprovalDecision::Deny { .. } => ToolStatus::Error,
                        };
                    }
                }
            }
            HarnessEvent::ToolCallOutputDelta { call_id, chunk } => {
                if let Some(card) = self.find_tool_mut(call_id) {
                    card.output.push_str(chunk);
                }
            }
            HarnessEvent::ToolCallFinished {
                call_id,
                output,
                is_error,
            } => {
                if let Some(card) = self.find_tool_mut(call_id) {
                    card.output = output.clone();
                    card.status = if *is_error {
                        ToolStatus::Error
                    } else {
                        ToolStatus::Done
                    };
                }
            }
            HarnessEvent::UsageUpdated { cumulative, .. } => {
                self.usage = *cumulative;
            }
            HarnessEvent::ModelChanged { model } => {
                self.model = model.clone();
                self.push_system_notice(format!("Model switched to {model}"));
            }
            HarnessEvent::ModeChanged { mode } => {
                self.mode = *mode;
                self.push_system_notice(format!("Permission mode set to {mode}"));
            }
            HarnessEvent::Compacted { summary } => {
                self.push_system_notice(format!("Context compacted: {summary}"));
            }
            HarnessEvent::TurnFinished { stop_reason, .. } => {
                self.flush_streaming();
                self.turn_running = false;
                self.pending_approval = None;
                match stop_reason {
                    StopReason::Completed => {}
                    StopReason::Cancelled => self.push_system_notice("Turn cancelled."),
                    StopReason::MaxSteps => {
                        self.push_system_notice("Turn stopped after reaching max steps.")
                    }
                    StopReason::Error => {}
                }
            }
            HarnessEvent::Error { message } => {
                self.flush_streaming();
                self.push_error(message.clone());
            }
        }
    }

    fn flush_streaming(&mut self) {
        if self.streaming_text.is_empty() && self.streaming_reasoning.is_empty() {
            return;
        }
        let text = std::mem::take(&mut self.streaming_text);
        let reasoning = if self.streaming_reasoning.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.streaming_reasoning))
        };
        self.items
            .push(TranscriptItem::AssistantMessage { text, reasoning });
    }

    fn find_tool_mut(&mut self, call_id: &str) -> Option<&mut ToolCallView> {
        self.items.iter_mut().rev().find_map(|item| match item {
            TranscriptItem::ToolCall(card) if card.call_id == call_id => Some(card),
            _ => None,
        })
    }
}

/// Produce a concise single-line summary of tool arguments for `ToolCallCard`.
pub fn summarize_tool_args(tool_name: &str, args: &Value) -> String {
    let preferred = match tool_name {
        "read_file" | "write_file" | "edit_file" => args.get("path").and_then(Value::as_str),
        "bash" => args.get("command").and_then(Value::as_str),
        "grep" => args.get("pattern").and_then(Value::as_str),
        _ => None,
    };

    let raw = match preferred {
        Some(s) => s.to_string(),
        None => args.to_string(),
    };
    truncate_single_line(&raw, 96)
}

/// Produce a compact preview of tool output for display inside `ToolCallCard`.
pub fn preview_tool_output(output: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    let mut lines: Vec<&str> = Vec::new();
    let mut total_lines = 0usize;
    for line in trimmed.lines() {
        total_lines += 1;
        if lines.len() < MAX_TOOL_PREVIEW_LINES {
            lines.push(line);
        }
    }

    let mut joined = lines.join("\n");
    if joined.chars().count() > MAX_TOOL_PREVIEW_CHARS {
        let clipped: String = joined.chars().take(MAX_TOOL_PREVIEW_CHARS).collect();
        joined = format!("{clipped}...");
    }

    if total_lines > MAX_TOOL_PREVIEW_LINES {
        let omitted = total_lines - MAX_TOOL_PREVIEW_LINES;
        joined.push_str(&format!("\n... ({omitted} more lines)"));
    }
    joined
}

/// Format token counts compactly (e.g. `1.4k` for `1420`).
pub fn format_tokens(count: u64) -> String {
    if count >= 1_000_000 {
        format!("{:.1}M", count as f64 / 1_000_000.0)
    } else if count >= 1_000 {
        format!("{:.1}k", count as f64 / 1_000.0)
    } else {
        count.to_string()
    }
}

fn truncate_single_line(text: &str, max_chars: usize) -> String {
    let single = text.replace(['\n', '\r'], " ");
    let count = single.chars().count();
    if count <= max_chars {
        single
    } else {
        let head: String = single.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{head}...")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_session() -> SessionInfo {
        SessionInfo {
            id: "12345678-aaaa-bbbb-cccc-abcdef123456".into(),
            cwd: PathBuf::from("/tmp/jj-harness"),
            model: "gemini-2.5-flash".into(),
            mode: PermissionMode::Ask,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_seq: 0,
        }
    }

    fn env(seq: u64, event: HarnessEvent) -> EventEnvelope {
        EventEnvelope {
            seq,
            timestamp_ms: seq * 10,
            session_id: sample_session().id,
            event,
        }
    }

    #[test]
    fn reduces_streaming_turn_with_tool_approval_and_usage() {
        let info = sample_session();
        let mut state = UiState::from_session(&info, true);
        assert_eq!(state.session_short_id(), "ef123456");
        assert_eq!(state.workspace_name(), "jj-harness");

        state.apply_event(&env(
            1,
            HarnessEvent::TurnStarted {
                turn_id: "t1".into(),
                prompt: "Check tests".into(),
            },
        ));
        assert!(state.turn_running);

        state.apply_event(&env(
            2,
            HarnessEvent::ReasoningDelta {
                turn_id: "t1".into(),
                delta: "Let me run cargo test.".into(),
            },
        ));
        state.apply_event(&env(
            3,
            HarnessEvent::TextDelta {
                turn_id: "t1".into(),
                delta: "Running ".into(),
            },
        ));
        state.apply_event(&env(
            4,
            HarnessEvent::TextDelta {
                turn_id: "t1".into(),
                delta: "tests now.".into(),
            },
        ));
        assert_eq!(state.streaming_text, "Running tests now.");

        // Starting a tool flushes active streaming buffers into an AssistantMessage.
        state.apply_event(&env(
            5,
            HarnessEvent::ToolCallStarted {
                turn_id: "t1".into(),
                call_id: "c1".into(),
                name: "bash".into(),
                args: json!({"command": "cargo test"}),
            },
        ));
        assert!(state.streaming_text.is_empty());
        assert_eq!(state.items.len(), 3); // user, assistant, tool

        // Approval requested sets banner and tool status.
        state.apply_event(&env(
            6,
            HarnessEvent::ApprovalRequested {
                turn_id: "t1".into(),
                request_id: "req1".into(),
                call_id: "c1".into(),
                tool: "bash".into(),
                preview: "bash: cargo test".into(),
            },
        ));
        assert_eq!(
            state.pending_approval.as_ref().map(|p| p.request_id.as_str()),
            Some("req1")
        );
        assert!(matches!(
            state.items.last(),
            Some(TranscriptItem::ToolCall(ToolCallView {
                status: ToolStatus::AwaitingApproval,
                ..
            }))
        ));

        // Approval resolved clears banner and resumes Running.
        state.apply_event(&env(
            7,
            HarnessEvent::ApprovalResolved {
                request_id: "req1".into(),
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        assert!(state.pending_approval.is_none());

        state.apply_event(&env(
            8,
            HarnessEvent::ToolCallFinished {
                call_id: "c1".into(),
                output: "test result: ok.".into(),
                is_error: false,
            },
        ));
        state.apply_event(&env(
            9,
            HarnessEvent::TextDelta {
                turn_id: "t1".into(),
                delta: "All tests pass.".into(),
            },
        ));
        state.apply_event(&env(
            10,
            HarnessEvent::UsageUpdated {
                usage: TokenUsage {
                    input_tokens: 1200,
                    output_tokens: 300,
                    cache_read_tokens: 0,
                },
                cumulative: TokenUsage {
                    input_tokens: 1200,
                    output_tokens: 300,
                    cache_read_tokens: 0,
                },
            },
        ));
        state.apply_event(&env(
            11,
            HarnessEvent::TurnFinished {
                turn_id: "t1".into(),
                stop_reason: StopReason::Completed,
            },
        ));

        assert!(!state.turn_running);
        assert_eq!(state.usage.input_tokens, 1200);
        assert_eq!(state.usage.output_tokens, 300);
        assert_eq!(state.items.len(), 4);
        assert!(matches!(
            state.items.last(),
            Some(TranscriptItem::AssistantMessage { text, .. }) if text == "All tests pass."
        ));
    }

    #[test]
    fn deduplicates_replayed_events_and_ignores_other_sessions() {
        let info = sample_session();
        let mut state = UiState::from_session(&info, false);

        let e1 = env(
            1,
            HarnessEvent::ModeChanged {
                mode: PermissionMode::AutoEdit,
            },
        );
        state.apply_event(&e1);
        state.apply_event(&e1); // duplicate seq ignored
        assert_eq!(state.items.len(), 1);
        assert_eq!(state.mode, PermissionMode::AutoEdit);

        let other = EventEnvelope {
            seq: 2,
            timestamp_ms: 20,
            session_id: "other-session".into(),
            event: HarnessEvent::ModeChanged {
                mode: PermissionMode::Yolo,
            },
        };
        state.apply_event(&other);
        assert_eq!(state.mode, PermissionMode::AutoEdit);
    }

    #[test]
    fn formats_tokens_and_tool_preview() {
        assert_eq!(format_tokens(420), "420");
        assert_eq!(format_tokens(1450), "1.4k");
        assert_eq!(format_tokens(2_500_000), "2.5M");

        let many_lines = (1..=12)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let preview = preview_tool_output(&many_lines);
        assert!(preview.contains("line 1"));
        assert!(preview.contains("line 8"));
        assert!(preview.contains("4 more lines"));
    }
}
