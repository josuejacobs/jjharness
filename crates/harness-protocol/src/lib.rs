//! Shared wire/protocol types and the transport-agnostic [`HarnessClient`] trait.
//!
//! This crate intentionally has zero UI, terminal, HTTP, or runtime dependencies so
//! both `harness-core` and frontends (`harness-tui`, future daemons/ACP adapters)
//! communicate strictly through stable, serializable contracts.

use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::str::FromStr;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Unique identifier for a persistent agent session.
pub type SessionId = String;

/// Unique identifier for a single user-prompt -> completion turn.
pub type TurnId = String;

/// Unique identifier correlating an approval request with its resolution.
pub type RequestId = String;

/// Boxed async stream of sequenced [`EventEnvelope`] items.
pub type EventStream = Pin<Box<dyn Stream<Item = EventEnvelope> + Send + 'static>>;

/// Protocol-level result alias.
pub type ProtocolResult<T> = Result<T, ProtocolError>;

/// Errors returned across the [`HarnessClient`] transport boundary.
#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("session not found: {0}")]
    SessionNotFound(SessionId),

    #[error("a turn is already running for session: {0}")]
    TurnAlreadyRunning(SessionId),

    #[error("approval request not found or already resolved: {0}")]
    ApprovalNotFound(RequestId),

    #[error("invalid request: {0}")]
    InvalidRequest(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("transport error: {0}")]
    Transport(String),

    #[error("internal error: {0}")]
    Internal(String),
}

/// Controls how tool executions are gated by the policy engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Read-only exploration mode; mutating tools are denied.
    Plan,
    /// Default safe mode: read-only tools auto-allow, mutating tools ask.
    #[default]
    Ask,
    /// Auto-allow file reads/writes/edits inside workspace; ask for shell commands.
    AutoEdit,
    /// Allow all tools without prompting.
    Yolo,
}

impl fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plan => write!(f, "plan"),
            Self::Ask => write!(f, "ask"),
            Self::AutoEdit => write!(f, "auto-edit"),
            Self::Yolo => write!(f, "yolo"),
        }
    }
}

impl FromStr for PermissionMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "plan" => Ok(Self::Plan),
            "ask" => Ok(Self::Ask),
            "auto-edit" | "autoedit" => Ok(Self::AutoEdit),
            "yolo" => Ok(Self::Yolo),
            other => Err(format!(
                "unknown permission mode '{other}' (expected: plan, ask, auto-edit, yolo)"
            )),
        }
    }
}

/// User decision for a pending tool approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Allow this single tool invocation.
    AllowOnce,
    /// Allow this tool for the remainder of the current session.
    AllowSession,
    /// Deny this tool invocation and pass an optional reason back to the model.
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Reason a turn terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    Completed,
    Cancelled,
    MaxSteps,
    Error,
}

/// Token accounting snapshot reported by an LLM provider.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
}

impl TokenUsage {
    pub fn accumulate(&mut self, other: TokenUsage) {
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(other.cache_read_tokens);
    }
}

/// Request payload for creating a new session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSessionRequest {
    pub cwd: PathBuf,
    pub model: String,
    #[serde(default)]
    pub mode: PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
}

/// Metadata describing an existing session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: SessionId,
    pub cwd: PathBuf,
    pub model: String,
    pub mode: PermissionMode,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub last_seq: u64,
}

/// Inbound commands sent from a client/frontend to the backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    SubmitPrompt {
        session_id: SessionId,
        text: String,
    },
    CancelTurn {
        session_id: SessionId,
    },
    ResolveApproval {
        session_id: SessionId,
        request_id: RequestId,
        decision: ApprovalDecision,
    },
    SetModel {
        session_id: SessionId,
        model: String,
    },
    SetMode {
        session_id: SessionId,
        mode: PermissionMode,
    },
    Compact {
        session_id: SessionId,
    },
}

/// Sequenced wrapper around every outbound backend event.
///
/// `seq` is strictly monotonic (1-indexed) per session so any transport
/// (in-process, Unix socket, or HTTP+SSE `Last-Event-ID`) can support gap-free replay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub seq: u64,
    pub timestamp_ms: u64,
    pub session_id: SessionId,
    pub event: HarnessEvent,
}

/// Outbound domain events emitted by the backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HarnessEvent {
    SessionCreated {
        cwd: PathBuf,
        model: String,
        mode: PermissionMode,
    },
    TurnStarted {
        turn_id: TurnId,
        prompt: String,
    },
    TextDelta {
        turn_id: TurnId,
        delta: String,
    },
    ReasoningDelta {
        turn_id: TurnId,
        delta: String,
    },
    ToolCallStarted {
        turn_id: TurnId,
        call_id: String,
        name: String,
        args: Value,
    },
    ApprovalRequested {
        turn_id: TurnId,
        request_id: RequestId,
        call_id: String,
        tool: String,
        preview: String,
    },
    ApprovalResolved {
        request_id: RequestId,
        decision: ApprovalDecision,
    },
    ToolCallOutputDelta {
        call_id: String,
        chunk: String,
    },
    ToolCallFinished {
        call_id: String,
        output: String,
        is_error: bool,
    },
    UsageUpdated {
        usage: TokenUsage,
        cumulative: TokenUsage,
    },
    ModelChanged {
        model: String,
    },
    ModeChanged {
        mode: PermissionMode,
    },
    Compacted {
        summary: String,
    },
    TurnFinished {
        turn_id: TurnId,
        stop_reason: StopReason,
    },
    Error {
        message: String,
    },
}

/// Transport-agnostic client boundary between any frontend (`harness-tui`, CLI, web)
/// and the backend engine (in-process runtime or remote daemon).
#[async_trait]
pub trait HarnessClient: Send + Sync {
    async fn create_session(&self, req: CreateSessionRequest) -> ProtocolResult<SessionInfo>;

    async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<SessionInfo>;

    async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>>;

    async fn send_command(&self, cmd: Command) -> ProtocolResult<()>;

    /// Subscribe to session events.
    ///
    /// Replays persisted events with `seq > after_seq` (or all events when `None`)
    /// and seamlessly transitions to live events without gaps or duplicates.
    async fn subscribe(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> ProtocolResult<EventStream>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn command_round_trip_json() {
        let cmd = Command::ResolveApproval {
            session_id: "sess-1".into(),
            request_id: "req-42".into(),
            decision: ApprovalDecision::Deny {
                reason: Some("unsafe command".into()),
            },
        };
        let encoded = serde_json::to_string(&cmd).expect("serialize command");
        let decoded: Command = serde_json::from_str(&encoded).expect("deserialize command");
        assert_eq!(cmd, decoded);
    }

    #[test]
    fn event_envelope_round_trip_json() {
        let env = EventEnvelope {
            seq: 7,
            timestamp_ms: 1_700_000_000_000,
            session_id: "sess-1".into(),
            event: HarnessEvent::ToolCallStarted {
                turn_id: "turn-1".into(),
                call_id: "call-1".into(),
                name: "read_file".into(),
                args: json!({"path": "Cargo.toml"}),
            },
        };
        let encoded = serde_json::to_string(&env).expect("serialize envelope");
        let decoded: EventEnvelope = serde_json::from_str(&encoded).expect("deserialize envelope");
        assert_eq!(env, decoded);
    }

    #[test]
    fn permission_mode_parsing() {
        assert_eq!("plan".parse::<PermissionMode>().unwrap(), PermissionMode::Plan);
        assert_eq!("ask".parse::<PermissionMode>().unwrap(), PermissionMode::Ask);
        assert_eq!(
            "auto-edit".parse::<PermissionMode>().unwrap(),
            PermissionMode::AutoEdit
        );
        assert_eq!("yolo".parse::<PermissionMode>().unwrap(), PermissionMode::Yolo);
        assert!("unknown".parse::<PermissionMode>().is_err());
    }
}
