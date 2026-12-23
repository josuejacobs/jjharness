//! Modular trait seams for `harness-core`.
//!
//! Keeping providers, tools, policies, persistence, hooks, and compaction behind
//! narrow traits lets the core agent loop stay small and testable while enabling
//! incremental extensions (MCP, TOML policy rules, shadow-git checkpoints, etc.).

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use harness_protocol::{
    EventEnvelope, PermissionMode, ProtocolResult, SessionId, SessionInfo, TokenUsage,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::types::{ChatMessage, ChatRequest, LlmStream, ToolDefinition};

// ---------------------------------------------------------------------------
// LLM Provider
// ---------------------------------------------------------------------------

/// Streaming LLM completion provider.
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream(&self, req: ChatRequest, cancel: CancellationToken)
        -> anyhow::Result<LlmStream>;
}

// ---------------------------------------------------------------------------
// Tools & Tool Registry
// ---------------------------------------------------------------------------

/// Execution context passed to every [`Tool`] invocation.
#[derive(Debug, Clone)]
pub struct ToolContext {
    pub session_id: SessionId,
    pub cwd: PathBuf,
    pub cancel: CancellationToken,
}

/// Result returned by a [`Tool`] execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub content: String,
    pub is_error: bool,
}

impl ToolOutput {
    pub fn ok(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: false,
        }
    }

    pub fn err(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            is_error: true,
        }
    }
}

/// A workspace or external tool callable by the agent loop.
#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> Value;
    fn is_read_only(&self) -> bool;

    /// Concise human-readable summary shown in interactive approval prompts.
    fn approval_preview(&self, args: &Value) -> String {
        format!("{} {}", self.name(), args)
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput>;
}

/// Registry holding all tools available to a runtime instance.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<T: Tool + 'static>(&mut self, tool: T) -> &mut Self {
        self.tools.insert(tool.name().to_string(), Arc::new(tool));
        self
    }

    pub fn register_arc(&mut self, tool: Arc<dyn Tool>) -> &mut Self {
        self.tools.insert(tool.name().to_string(), tool);
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(name).cloned()
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .map(|t| ToolDefinition {
                name: t.name().to_string(),
                description: t.description().to_string(),
                parameters: t.parameters_schema(),
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Policy Engine
// ---------------------------------------------------------------------------

/// Decision returned by a [`PolicyEngine`] before a tool executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Ask,
    Deny(String),
}

/// Evaluates whether a tool call may run automatically, requires user approval, or is blocked.
pub trait PolicyEngine: Send + Sync {
    fn evaluate(
        &self,
        tool_name: &str,
        is_read_only: bool,
        args: &Value,
        mode: PermissionMode,
        session_allowlist: &HashSet<String>,
    ) -> PolicyDecision;
}

/// Default mode-based policy engine covering `Plan`, `Ask`, `AutoEdit`, and `Yolo`.
#[derive(Debug, Default, Clone)]
pub struct DefaultPolicyEngine;

impl PolicyEngine for DefaultPolicyEngine {
    fn evaluate(
        &self,
        tool_name: &str,
        is_read_only: bool,
        _args: &Value,
        mode: PermissionMode,
        session_allowlist: &HashSet<String>,
    ) -> PolicyDecision {
        if is_read_only {
            return PolicyDecision::Allow;
        }

        match mode {
            PermissionMode::Plan => PolicyDecision::Deny(format!(
                "tool '{tool_name}' is blocked in plan (read-only) mode"
            )),
            PermissionMode::Ask => {
                if session_allowlist.contains(tool_name) {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Ask
                }
            }
            PermissionMode::AutoEdit => {
                if matches!(tool_name, "write_file" | "edit_file")
                    || session_allowlist.contains(tool_name)
                {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Ask
                }
            }
            PermissionMode::Yolo => PolicyDecision::Allow,
        }
    }
}

// ---------------------------------------------------------------------------
// Session Store
// ---------------------------------------------------------------------------

/// Persistence contract for session metadata and monotonic event logs.
#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn create_session(&self, info: SessionInfo) -> ProtocolResult<()>;
    async fn update_session(&self, info: SessionInfo) -> ProtocolResult<()>;
    async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<Option<SessionInfo>>;
    async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>>;
    async fn append_event(&self, envelope: &EventEnvelope) -> ProtocolResult<()>;
    async fn load_events(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> ProtocolResult<Vec<EventEnvelope>>;
}

// ---------------------------------------------------------------------------
// Lifecycle Hooks
// ---------------------------------------------------------------------------

/// Action returned by a pre-execution lifecycle hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookAction {
    Continue,
    Block(String),
}

/// Extension points fired at deterministic points inside the agent loop.
#[async_trait]
pub trait LifecycleHook: Send + Sync {
    async fn before_model(&self, _session_id: &SessionId, _messages: &mut Vec<ChatMessage>) {}

    async fn before_tool(
        &self,
        _session_id: &SessionId,
        _tool_name: &str,
        _args: &Value,
    ) -> HookAction {
        HookAction::Continue
    }

    async fn after_tool(
        &self,
        _session_id: &SessionId,
        _tool_name: &str,
        _output: &ToolOutput,
    ) {
    }

    async fn after_turn(&self, _session_id: &SessionId, _usage: TokenUsage) {}
}

/// Default no-op lifecycle hook.
#[derive(Debug, Default, Clone)]
pub struct NoopHook;

#[async_trait]
impl LifecycleHook for NoopHook {}

// ---------------------------------------------------------------------------
// Compactor
// ---------------------------------------------------------------------------

/// Context compaction seam invoked manually (`/compact`) or when token limits approach.
#[async_trait]
pub trait Compactor: Send + Sync {
    async fn compact(
        &self,
        messages: &mut Vec<ChatMessage>,
        usage: TokenUsage,
    ) -> anyhow::Result<Option<String>>;
}

/// Default no-op compactor (leaves history untouched until Phase 2 summarization is wired).
#[derive(Debug, Default, Clone)]
pub struct NoopCompactor;

#[async_trait]
impl Compactor for NoopCompactor {
    async fn compact(
        &self,
        _messages: &mut Vec<ChatMessage>,
        _usage: TokenUsage,
    ) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn default_policy_modes() {
        let policy = DefaultPolicyEngine;
        let empty = HashSet::new();
        let mut allowed_bash = HashSet::new();
        allowed_bash.insert("bash".to_string());

        // Read-only always allowed.
        assert_eq!(
            policy.evaluate("read_file", true, &json!({}), PermissionMode::Plan, &empty),
            PolicyDecision::Allow
        );

        // Plan denies mutating tools.
        assert!(matches!(
            policy.evaluate("write_file", false, &json!({}), PermissionMode::Plan, &empty),
            PolicyDecision::Deny(_)
        ));

        // Ask prompts unless allowlisted for session.
        assert_eq!(
            policy.evaluate("bash", false, &json!({}), PermissionMode::Ask, &empty),
            PolicyDecision::Ask
        );
        assert_eq!(
            policy.evaluate("bash", false, &json!({}), PermissionMode::Ask, &allowed_bash),
            PolicyDecision::Allow
        );

        // AutoEdit allows write_file/edit_file but asks for bash.
        assert_eq!(
            policy.evaluate("edit_file", false, &json!({}), PermissionMode::AutoEdit, &empty),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy.evaluate("bash", false, &json!({}), PermissionMode::AutoEdit, &empty),
            PolicyDecision::Ask
        );

        // Yolo allows everything.
        assert_eq!(
            policy.evaluate("bash", false, &json!({}), PermissionMode::Yolo, &empty),
            PolicyDecision::Allow
        );
    }
}
