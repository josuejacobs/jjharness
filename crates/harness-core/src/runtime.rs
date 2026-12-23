//! Core agent runtime, streaming ReAct execution loop, and [`InProcessClient`].

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use futures::StreamExt;
use harness_protocol::{
    ApprovalDecision, Command, CreateSessionRequest, EventEnvelope, EventStream, HarnessClient,
    HarnessEvent, ProtocolError, ProtocolResult, SessionId, SessionInfo, StopReason, TokenUsage,
};
use serde_json::Value;
use tokio::sync::{broadcast, Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::approval::ApprovalBroker;
use crate::traits::{
    Compactor, DefaultPolicyEngine, HookAction, LifecycleHook, LlmProvider, NoopCompactor,
    NoopHook, PolicyDecision, PolicyEngine, SessionStore, ToolContext, ToolOutput, ToolRegistry,
};
use crate::types::{ChatMessage, ChatRequest, LlmEvent, ToolCall};

const DEFAULT_SYSTEM_PROMPT: &str = "\
You are a concise, accurate software engineering assistant operating inside a local workspace. \
Inspect files before editing, keep changes minimal and well-tested, and explain what you did clearly.";

const BROADCAST_CAPACITY: usize = 512;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Runtime configuration knobs for [`HarnessRuntime`].
#[derive(Debug, Clone)]
pub struct HarnessConfig {
    pub default_system_prompt: String,
    pub max_steps_per_turn: usize,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

impl Default for HarnessConfig {
    fn default() -> Self {
        Self {
            default_system_prompt: DEFAULT_SYSTEM_PROMPT.to_string(),
            max_steps_per_turn: 30,
            max_tokens: None,
            temperature: None,
        }
    }
}

struct SessionState {
    info: SessionInfo,
    messages: Vec<ChatMessage>,
    session_allowlist: HashSet<String>,
    cumulative_usage: TokenUsage,
    active_cancel: Option<CancellationToken>,
}

struct SessionEntry {
    state: Mutex<SessionState>,
    /// Serializes sequence assignment + store append + broadcast delivery.
    emit_lock: Mutex<()>,
    tx: broadcast::Sender<EventEnvelope>,
}

impl SessionEntry {
    fn new(info: SessionInfo, system_prompt: String) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let state = SessionState {
            info,
            messages: vec![ChatMessage::system(system_prompt)],
            session_allowlist: HashSet::new(),
            cumulative_usage: TokenUsage::default(),
            active_cancel: None,
        };
        Self {
            state: Mutex::new(state),
            emit_lock: Mutex::new(()),
            tx,
        }
    }

    fn from_persisted(
        info: SessionInfo,
        system_prompt: String,
        events: &[EventEnvelope],
    ) -> Self {
        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (messages, cumulative_usage) = hydrate_from_events(system_prompt, events);
        let state = SessionState {
            info,
            messages,
            session_allowlist: HashSet::new(),
            cumulative_usage,
            active_cancel: None,
        };
        Self {
            state: Mutex::new(state),
            emit_lock: Mutex::new(()),
            tx,
        }
    }
}

/// Reconstruct conversation messages and token usage from persisted session events.
fn hydrate_from_events(
    system_prompt: String,
    events: &[EventEnvelope],
) -> (Vec<ChatMessage>, TokenUsage) {
    let mut messages = vec![ChatMessage::system(system_prompt)];
    let mut usage = TokenUsage::default();
    let mut pending_text = String::new();
    let mut pending_reasoning = String::new();
    let mut pending_calls: Vec<ToolCall> = Vec::new();
    let mut call_names: HashMap<String, String> = HashMap::new();

    let flush_assistant = |messages: &mut Vec<ChatMessage>,
                           text: &mut String,
                           reasoning: &mut String,
                           calls: &mut Vec<ToolCall>| {
        if !text.is_empty() || !reasoning.is_empty() || !calls.is_empty() {
            let r = if reasoning.is_empty() {
                None
            } else {
                Some(std::mem::take(reasoning))
            };
            messages.push(ChatMessage::assistant(
                std::mem::take(text),
                r,
                std::mem::take(calls),
            ));
        }
    };

    for env in events {
        match &env.event {
            HarnessEvent::TurnStarted { prompt, .. } => {
                flush_assistant(
                    &mut messages,
                    &mut pending_text,
                    &mut pending_reasoning,
                    &mut pending_calls,
                );
                messages.push(ChatMessage::user(prompt.clone()));
            }
            HarnessEvent::TextDelta { delta, .. } => pending_text.push_str(delta),
            HarnessEvent::ReasoningDelta { delta, .. } => pending_reasoning.push_str(delta),
            HarnessEvent::ToolCallStarted {
                call_id,
                name,
                args,
                ..
            } => {
                call_names.insert(call_id.clone(), name.clone());
                pending_calls.push(ToolCall {
                    id: call_id.clone(),
                    name: name.clone(),
                    arguments: args.to_string(),
                    provider_metadata: None,
                });
            }
            HarnessEvent::ToolCallFinished {
                call_id, output, ..
            } => {
                flush_assistant(
                    &mut messages,
                    &mut pending_text,
                    &mut pending_reasoning,
                    &mut pending_calls,
                );
                let name = call_names.get(call_id).cloned().unwrap_or_default();
                messages.push(ChatMessage::tool_result(call_id.clone(), name, output.clone()));
            }
            HarnessEvent::UsageUpdated { cumulative, .. } => {
                usage = *cumulative;
            }
            HarnessEvent::TurnFinished { .. } => {
                flush_assistant(
                    &mut messages,
                    &mut pending_text,
                    &mut pending_reasoning,
                    &mut pending_calls,
                );
            }
            _ => {}
        }
    }
    flush_assistant(
        &mut messages,
        &mut pending_text,
        &mut pending_reasoning,
        &mut pending_calls,
    );

    (messages, usage)
}

/// Central in-process engine coordinating sessions, LLM calls, tools, policies, and persistence.
pub struct HarnessRuntime {
    config: HarnessConfig,
    provider: Arc<dyn LlmProvider>,
    tools: Arc<ToolRegistry>,
    policy: Arc<dyn PolicyEngine>,
    store: Arc<dyn SessionStore>,
    hook: Arc<dyn LifecycleHook>,
    compactor: Arc<dyn Compactor>,
    approvals: Arc<ApprovalBroker>,
    sessions: RwLock<HashMap<SessionId, Arc<SessionEntry>>>,
}

impl HarnessRuntime {
    pub fn new(
        config: HarnessConfig,
        provider: Arc<dyn LlmProvider>,
        tools: ToolRegistry,
        store: Arc<dyn SessionStore>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            provider,
            tools: Arc::new(tools),
            policy: Arc::new(DefaultPolicyEngine),
            store,
            hook: Arc::new(NoopHook),
            compactor: Arc::new(NoopCompactor),
            approvals: Arc::new(ApprovalBroker::new()),
            sessions: RwLock::new(HashMap::new()),
        })
    }

    pub fn with_components(
        config: HarnessConfig,
        provider: Arc<dyn LlmProvider>,
        tools: ToolRegistry,
        policy: Arc<dyn PolicyEngine>,
        store: Arc<dyn SessionStore>,
        hook: Arc<dyn LifecycleHook>,
        compactor: Arc<dyn Compactor>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            provider,
            tools: Arc::new(tools),
            policy,
            store,
            hook,
            compactor,
            approvals: Arc::new(ApprovalBroker::new()),
            sessions: RwLock::new(HashMap::new()),
        })
    }

    async fn get_entry(&self, session_id: &SessionId) -> ProtocolResult<Arc<SessionEntry>> {
        if let Some(entry) = self.sessions.read().await.get(session_id).cloned() {
            return Ok(entry);
        }

        // Lazy hydration from persistent store if the session exists on disk.
        let Some(info) = self.store.get_session(session_id).await? else {
            return Err(ProtocolError::SessionNotFound(session_id.clone()));
        };

        let events = self.store.load_events(session_id, None).await?;
        let entry = Arc::new(SessionEntry::from_persisted(
            info,
            self.config.default_system_prompt.clone(),
            &events,
        ));
        let mut sessions = self.sessions.write().await;
        let stored = sessions
            .entry(session_id.clone())
            .or_insert_with(|| entry.clone())
            .clone();
        Ok(stored)
    }

    /// Assign the next monotonic `seq`, persist the event, update metadata, and broadcast live.
    async fn emit(&self, entry: &SessionEntry, event: HarnessEvent) -> ProtocolResult<EventEnvelope> {
        let _guard = entry.emit_lock.lock().await;
        let (envelope, updated_info) = {
            let mut st = entry.state.lock().await;
            st.info.last_seq += 1;
            let ts = now_ms();
            st.info.updated_at_ms = ts;
            let env = EventEnvelope {
                seq: st.info.last_seq,
                timestamp_ms: ts,
                session_id: st.info.id.clone(),
                event,
            };
            (env, st.info.clone())
        };

        self.store.append_event(&envelope).await?;
        let _ = self.store.update_session(updated_info).await;
        let _ = entry.tx.send(envelope.clone());
        Ok(envelope)
    }

    async fn handle_submit_prompt(
        self: &Arc<Self>,
        session_id: SessionId,
        prompt: String,
    ) -> ProtocolResult<()> {
        if prompt.trim().is_empty() {
            return Err(ProtocolError::InvalidRequest("prompt cannot be empty".into()));
        }

        let entry = self.get_entry(&session_id).await?;
        let cancel = CancellationToken::new();

        {
            let mut st = entry.state.lock().await;
            if st.active_cancel.is_some() {
                return Err(ProtocolError::TurnAlreadyRunning(session_id));
            }
            st.active_cancel = Some(cancel.clone());
        }

        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            runtime.run_turn(entry, prompt, cancel).await;
        });

        Ok(())
    }

    async fn run_turn(
        self: Arc<Self>,
        entry: Arc<SessionEntry>,
        prompt: String,
        cancel: CancellationToken,
    ) {
        let turn_id = Uuid::new_v4().to_string();
        let _ = self
            .emit(
                &entry,
                HarnessEvent::TurnStarted {
                    turn_id: turn_id.clone(),
                    prompt: prompt.clone(),
                },
            )
            .await;

        let (session_id, cwd) = {
            let mut st = entry.state.lock().await;
            st.messages.push(ChatMessage::user(prompt));
            (st.info.id.clone(), st.info.cwd.clone())
        };

        let mut stop_reason = StopReason::Completed;

        for step in 0..self.config.max_steps_per_turn {
            if cancel.is_cancelled() {
                stop_reason = StopReason::Cancelled;
                break;
            }

            let (model, mut messages) = {
                let st = entry.state.lock().await;
                (st.info.model.clone(), st.messages.clone())
            };

            self.hook.before_model(&session_id, &mut messages).await;

            let req = ChatRequest {
                model,
                messages,
                tools: self.tools.definitions(),
                max_tokens: self.config.max_tokens,
                temperature: self.config.temperature,
            };

            let mut llm_stream = match self.provider.stream(req, cancel.clone()).await {
                Ok(stream) => stream,
                Err(e) => {
                    if cancel.is_cancelled() {
                        stop_reason = StopReason::Cancelled;
                    } else {
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::Error {
                                    message: format!("LLM stream failed: {e}"),
                                },
                            )
                            .await;
                        stop_reason = StopReason::Error;
                    }
                    break;
                }
            };

            let mut text_buf = String::new();
            let mut reasoning_buf = String::new();
            let mut tool_builders: BTreeMap<usize, ToolCallBuilder> = BTreeMap::new();
            let mut stream_failed = false;

            loop {
                let next_event = tokio::select! {
                    _ = cancel.cancelled() => {
                        stop_reason = StopReason::Cancelled;
                        break;
                    }
                    item = llm_stream.next() => item,
                };

                let Some(item) = next_event else {
                    break;
                };

                match item {
                    Ok(LlmEvent::TextDelta(delta)) => {
                        text_buf.push_str(&delta);
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::TextDelta {
                                    turn_id: turn_id.clone(),
                                    delta,
                                },
                            )
                            .await;
                    }
                    Ok(LlmEvent::ReasoningDelta(delta)) => {
                        reasoning_buf.push_str(&delta);
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ReasoningDelta {
                                    turn_id: turn_id.clone(),
                                    delta,
                                },
                            )
                            .await;
                    }
                    Ok(LlmEvent::ToolCallDelta {
                        index,
                        id,
                        name,
                        arguments_delta,
                        provider_metadata,
                    }) => {
                        let builder = tool_builders.entry(index).or_default();
                        if let Some(id) = id {
                            builder.id = id;
                        }
                        if let Some(name) = name {
                            builder.name = name;
                        }
                        builder.arguments.push_str(&arguments_delta);
                        if let Some(meta) = provider_metadata {
                            builder.provider_metadata = Some(meta);
                        }
                    }
                    Ok(LlmEvent::Usage(usage)) => {
                        let cumulative = {
                            let mut st = entry.state.lock().await;
                            st.cumulative_usage.accumulate(usage);
                            st.cumulative_usage
                        };
                        let _ = self
                            .emit(&entry, HarnessEvent::UsageUpdated { usage, cumulative })
                            .await;
                    }
                    Ok(LlmEvent::Done(_)) => break,
                    Err(e) => {
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::Error {
                                    message: format!("LLM stream error: {e}"),
                                },
                            )
                            .await;
                        stop_reason = StopReason::Error;
                        stream_failed = true;
                        break;
                    }
                }
            }

            if cancel.is_cancelled() {
                stop_reason = StopReason::Cancelled;
                break;
            }
            if stream_failed {
                break;
            }

            let tool_calls: Vec<ToolCall> = tool_builders
                .into_values()
                .map(|b| b.finalize())
                .collect();

            {
                let mut st = entry.state.lock().await;
                let reasoning = if reasoning_buf.is_empty() {
                    None
                } else {
                    Some(reasoning_buf)
                };
                st.messages
                    .push(ChatMessage::assistant(text_buf, reasoning, tool_calls.clone()));
            }

            if tool_calls.is_empty() {
                stop_reason = StopReason::Completed;
                break;
            }

            for call in tool_calls {
                if cancel.is_cancelled() {
                    stop_reason = StopReason::Cancelled;
                    break;
                }

                let parsed_args: Value = match serde_json::from_str(&call.arguments) {
                    Ok(v) => v,
                    Err(e) => {
                        let msg = format!(
                            "invalid JSON arguments for tool '{}': {e} (raw: {})",
                            call.name, call.arguments
                        );
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ToolCallStarted {
                                    turn_id: turn_id.clone(),
                                    call_id: call.id.clone(),
                                    name: call.name.clone(),
                                    args: Value::String(call.arguments.clone()),
                                },
                            )
                            .await;
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ToolCallFinished {
                                    call_id: call.id.clone(),
                                    output: msg.clone(),
                                    is_error: true,
                                },
                            )
                            .await;
                        entry
                            .state
                            .lock()
                            .await
                            .messages
                            .push(ChatMessage::tool_result(call.id, call.name, msg));
                        continue;
                    }
                };

                let _ = self
                    .emit(
                        &entry,
                        HarnessEvent::ToolCallStarted {
                            turn_id: turn_id.clone(),
                            call_id: call.id.clone(),
                            name: call.name.clone(),
                            args: parsed_args.clone(),
                        },
                    )
                    .await;

                let Some(tool) = self.tools.get(&call.name) else {
                    let msg = format!("unknown tool '{}'", call.name);
                    let _ = self
                        .emit(
                            &entry,
                            HarnessEvent::ToolCallFinished {
                                call_id: call.id.clone(),
                                output: msg.clone(),
                                is_error: true,
                            },
                        )
                        .await;
                    entry
                        .state
                        .lock()
                        .await
                        .messages
                        .push(ChatMessage::tool_result(call.id, call.name, msg));
                    continue;
                };

                // 1. Pre-tool lifecycle hook
                if let HookAction::Block(reason) = self
                    .hook
                    .before_tool(&session_id, tool.name(), &parsed_args)
                    .await
                {
                    let msg = format!("blocked by hook: {reason}");
                    let _ = self
                        .emit(
                            &entry,
                            HarnessEvent::ToolCallFinished {
                                call_id: call.id.clone(),
                                output: msg.clone(),
                                is_error: true,
                            },
                        )
                        .await;
                    entry
                        .state
                        .lock()
                        .await
                        .messages
                        .push(ChatMessage::tool_result(call.id, call.name, msg));
                    continue;
                }

                // 2. Policy evaluation + optional human approval
                let decision = {
                    let st = entry.state.lock().await;
                    self.policy.evaluate(
                        tool.name(),
                        tool.is_read_only(),
                        &parsed_args,
                        st.info.mode,
                        &st.session_allowlist,
                    )
                };

                match decision {
                    PolicyDecision::Allow => {}
                    PolicyDecision::Deny(reason) => {
                        let msg = format!("denied by policy: {reason}");
                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ToolCallFinished {
                                    call_id: call.id.clone(),
                                    output: msg.clone(),
                                    is_error: true,
                                },
                            )
                            .await;
                        entry
                            .state
                            .lock()
                            .await
                            .messages
                            .push(ChatMessage::tool_result(call.id, call.name, msg));
                        continue;
                    }
                    PolicyDecision::Ask => {
                        let request_id = Uuid::new_v4().to_string();
                        let rx = self.approvals.register(request_id.clone());
                        let preview = tool.approval_preview(&parsed_args);

                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ApprovalRequested {
                                    turn_id: turn_id.clone(),
                                    request_id: request_id.clone(),
                                    call_id: call.id.clone(),
                                    tool: call.name.clone(),
                                    preview,
                                },
                            )
                            .await;

                        let resolved = tokio::select! {
                            _ = cancel.cancelled() => {
                                self.approvals.cancel(&request_id);
                                stop_reason = StopReason::Cancelled;
                                break;
                            }
                            res = rx => match res {
                                Ok(d) => d,
                                Err(_) => ApprovalDecision::Deny {
                                    reason: Some("approval channel closed".into()),
                                },
                            }
                        };

                        let _ = self
                            .emit(
                                &entry,
                                HarnessEvent::ApprovalResolved {
                                    request_id,
                                    decision: resolved.clone(),
                                },
                            )
                            .await;

                        match resolved {
                            ApprovalDecision::AllowOnce => {}
                            ApprovalDecision::AllowSession => {
                                entry
                                    .state
                                    .lock()
                                    .await
                                    .session_allowlist
                                    .insert(call.name.clone());
                            }
                            ApprovalDecision::Deny { reason } => {
                                let msg = match reason {
                                    Some(r) if !r.trim().is_empty() => {
                                        format!("denied by user: {r}")
                                    }
                                    _ => "denied by user".to_string(),
                                };
                                let _ = self
                                    .emit(
                                        &entry,
                                        HarnessEvent::ToolCallFinished {
                                            call_id: call.id.clone(),
                                            output: msg.clone(),
                                            is_error: true,
                                        },
                                    )
                                    .await;
                                entry.state.lock().await.messages.push(
                                    ChatMessage::tool_result(call.id, call.name, msg),
                                );
                                continue;
                            }
                        }
                    }
                }

                // 3. Execute tool
                let tool_ctx = ToolContext {
                    session_id: session_id.clone(),
                    cwd: cwd.clone(),
                    cancel: cancel.clone(),
                };
                let output = match tool.execute(&tool_ctx, parsed_args).await {
                    Ok(out) => out,
                    Err(e) => ToolOutput::err(format!("tool execution error: {e}")),
                };

                self.hook.after_tool(&session_id, tool.name(), &output).await;

                let _ = self
                    .emit(
                        &entry,
                        HarnessEvent::ToolCallFinished {
                            call_id: call.id.clone(),
                            output: output.content.clone(),
                            is_error: output.is_error,
                        },
                    )
                    .await;

                entry.state.lock().await.messages.push(
                    ChatMessage::tool_result(call.id, call.name, output.content),
                );
            }

            if stop_reason == StopReason::Cancelled {
                break;
            }

            if step + 1 == self.config.max_steps_per_turn {
                stop_reason = StopReason::MaxSteps;
            }
        }

        let usage = {
            let mut st = entry.state.lock().await;
            st.active_cancel = None;
            st.cumulative_usage
        };

        self.hook.after_turn(&session_id, usage).await;
        let _ = self
            .emit(
                &entry,
                HarnessEvent::TurnFinished {
                    turn_id,
                    stop_reason,
                },
            )
            .await;
    }
}

#[derive(Debug, Default)]
struct ToolCallBuilder {
    id: String,
    name: String,
    arguments: String,
    provider_metadata: Option<Value>,
}

impl ToolCallBuilder {
    fn finalize(self) -> ToolCall {
        let id = if self.id.is_empty() {
            Uuid::new_v4().to_string()
        } else {
            self.id
        };
        let arguments = if self.arguments.trim().is_empty() {
            "{}".to_string()
        } else {
            self.arguments
        };
        ToolCall {
            id,
            name: self.name,
            arguments,
            provider_metadata: self.provider_metadata,
        }
    }
}

/// In-process implementation of [`HarnessClient`] backed by [`HarnessRuntime`].
///
/// Frontends (`harness-tui`, CLI) program strictly against [`HarnessClient`] so swapping
/// this for a remote UDS / HTTP+SSE client requires zero UI changes.
#[derive(Clone)]
pub struct InProcessClient {
    runtime: Arc<HarnessRuntime>,
}

impl InProcessClient {
    pub fn new(runtime: Arc<HarnessRuntime>) -> Self {
        Self { runtime }
    }

    pub fn runtime(&self) -> &Arc<HarnessRuntime> {
        &self.runtime
    }
}

#[async_trait]
impl HarnessClient for InProcessClient {
    async fn create_session(&self, req: CreateSessionRequest) -> ProtocolResult<SessionInfo> {
        let now = now_ms();
        let id = Uuid::new_v4().to_string();
        let info = SessionInfo {
            id: id.clone(),
            cwd: req.cwd.clone(),
            model: req.model.clone(),
            mode: req.mode,
            created_at_ms: now,
            updated_at_ms: now,
            last_seq: 0,
        };

        self.runtime.store.create_session(info.clone()).await?;
        let system_prompt = req
            .system_prompt
            .unwrap_or_else(|| self.runtime.config.default_system_prompt.clone());
        let entry = Arc::new(SessionEntry::new(info, system_prompt));

        self.runtime
            .sessions
            .write()
            .await
            .insert(id, entry.clone());

        self.runtime
            .emit(
                &entry,
                HarnessEvent::SessionCreated {
                    cwd: req.cwd,
                    model: req.model,
                    mode: req.mode,
                },
            )
            .await?;

        let updated = entry.state.lock().await.info.clone();
        Ok(updated)
    }

    async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<SessionInfo> {
        let entry = self.runtime.get_entry(session_id).await?;
        let info = entry.state.lock().await.info.clone();
        Ok(info)
    }

    async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>> {
        self.runtime.store.list_sessions().await
    }

    async fn send_command(&self, cmd: Command) -> ProtocolResult<()> {
        match cmd {
            Command::SubmitPrompt { session_id, text } => {
                self.runtime.handle_submit_prompt(session_id, text).await
            }
            Command::CancelTurn { session_id } => {
                let entry = self.runtime.get_entry(&session_id).await?;
                let cancel = entry.state.lock().await.active_cancel.clone();
                if let Some(token) = cancel {
                    token.cancel();
                }
                Ok(())
            }
            Command::ResolveApproval {
                session_id,
                request_id,
                decision,
            } => {
                // Ensure session exists before resolving.
                let _ = self.runtime.get_entry(&session_id).await?;
                self.runtime.approvals.resolve(&request_id, decision)
            }
            Command::SetModel { session_id, model } => {
                let entry = self.runtime.get_entry(&session_id).await?;
                {
                    let mut st = entry.state.lock().await;
                    st.info.model = model.clone();
                }
                self.runtime
                    .emit(&entry, HarnessEvent::ModelChanged { model })
                    .await?;
                Ok(())
            }
            Command::SetMode { session_id, mode } => {
                let entry = self.runtime.get_entry(&session_id).await?;
                {
                    let mut st = entry.state.lock().await;
                    st.info.mode = mode;
                }
                self.runtime
                    .emit(&entry, HarnessEvent::ModeChanged { mode })
                    .await?;
                Ok(())
            }
            Command::Compact { session_id } => {
                let entry = self.runtime.get_entry(&session_id).await?;
                let (mut messages, usage) = {
                    let st = entry.state.lock().await;
                    if st.active_cancel.is_some() {
                        return Err(ProtocolError::TurnAlreadyRunning(session_id));
                    }
                    (st.messages.clone(), st.cumulative_usage)
                };
                match self.runtime.compactor.compact(&mut messages, usage).await {
                    Ok(Some(summary)) => {
                        entry.state.lock().await.messages = messages;
                        self.runtime
                            .emit(&entry, HarnessEvent::Compacted { summary })
                            .await?;
                        Ok(())
                    }
                    Ok(None) => Ok(()),
                    Err(e) => Err(ProtocolError::Internal(format!("compaction failed: {e}"))),
                }
            }
        }
    }

    async fn subscribe(
        &self,
        session_id: &SessionId,
        after_seq: Option<u64>,
    ) -> ProtocolResult<EventStream> {
        let entry = self.runtime.get_entry(session_id).await?;

        // Subscribe BEFORE loading persisted events so no live event is missed in between.
        let rx = entry.tx.subscribe();
        let replay: VecDeque<EventEnvelope> = self
            .runtime
            .store
            .load_events(session_id, after_seq)
            .await?
            .into();
        let initial_floor = after_seq.unwrap_or(0);

        let stream = futures::stream::unfold(
            (replay, rx, initial_floor),
            |(mut replay, mut rx, mut last_seq)| async move {
                if let Some(env) = replay.pop_front() {
                    last_seq = last_seq.max(env.seq);
                    return Some((env, (replay, rx, last_seq)));
                }

                loop {
                    match rx.recv().await {
                        Ok(env) if env.seq > last_seq => {
                            last_seq = env.seq;
                            return Some((env, (replay, rx, last_seq)));
                        }
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            },
        );

        Ok(Box::pin(stream))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemorySessionStore;
    use crate::tools::default_tool_registry;
    use crate::types::LlmFinishReason;
    use harness_protocol::PermissionMode;
    use serde_json::json;
    use std::path::PathBuf;
    use tempfile::tempdir;

    /// Deterministic scripted LLM provider for unit testing the agent loop.
    struct MockLlmProvider {
        scripts: Mutex<VecDeque<Vec<LlmEvent>>>,
        delay_ms: u64,
    }

    impl MockLlmProvider {
        fn new(scripts: Vec<Vec<LlmEvent>>) -> Arc<Self> {
            Arc::new(Self {
                scripts: Mutex::new(scripts.into()),
                delay_ms: 0,
            })
        }

        fn with_delay(scripts: Vec<Vec<LlmEvent>>, delay_ms: u64) -> Arc<Self> {
            Arc::new(Self {
                scripts: Mutex::new(scripts.into()),
                delay_ms,
            })
        }
    }

    #[async_trait]
    impl LlmProvider for MockLlmProvider {
        async fn stream(
            &self,
            _req: ChatRequest,
            cancel: CancellationToken,
        ) -> anyhow::Result<crate::types::LlmStream> {
            let events = self
                .scripts
                .lock()
                .await
                .pop_front()
                .unwrap_or_else(|| vec![LlmEvent::Done(LlmFinishReason::Stop)]);
            let delay = self.delay_ms;

            let (tx, rx) = tokio::sync::mpsc::channel(32);
            tokio::spawn(async move {
                for ev in events {
                    if delay > 0 {
                        tokio::select! {
                            _ = cancel.cancelled() => return,
                            _ = tokio::time::sleep(std::time::Duration::from_millis(delay)) => {}
                        }
                    }
                    if cancel.is_cancelled() || tx.send(Ok(ev)).await.is_err() {
                        return;
                    }
                }
            });

            let stream = futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|item| (item, rx))
            });
            Ok(Box::pin(stream))
        }
    }

    async fn collect_until_turn_finished(stream: &mut EventStream) -> Vec<EventEnvelope> {
        let mut out = Vec::new();
        while let Some(env) = stream.next().await {
            let done = matches!(env.event, HarnessEvent::TurnFinished { .. });
            out.push(env);
            if done {
                break;
            }
        }
        out
    }

    #[tokio::test]
    async fn streams_text_turn_and_replays_after_seq() {
        let provider = MockLlmProvider::new(vec![vec![
            LlmEvent::TextDelta("Hello ".into()),
            LlmEvent::TextDelta("world!".into()),
            LlmEvent::Usage(TokenUsage {
                input_tokens: 10,
                output_tokens: 4,
                cache_read_tokens: 0,
            }),
            LlmEvent::Done(LlmFinishReason::Stop),
        ]]);

        let store = Arc::new(MemorySessionStore::new());
        let runtime = HarnessRuntime::new(
            HarnessConfig::default(),
            provider,
            default_tool_registry(),
            store,
        );
        let client = InProcessClient::new(runtime);

        let sess = client
            .create_session(CreateSessionRequest {
                cwd: PathBuf::from("/tmp"),
                model: "mock-model".into(),
                mode: PermissionMode::Ask,
                system_prompt: None,
            })
            .await
            .unwrap();

        let mut stream = client.subscribe(&sess.id, None).await.unwrap();
        client
            .send_command(Command::SubmitPrompt {
                session_id: sess.id.clone(),
                text: "Say hi".into(),
            })
            .await
            .unwrap();

        let events = collect_until_turn_finished(&mut stream).await;
        let text: String = events
            .iter()
            .filter_map(|e| match &e.event {
                HarnessEvent::TextDelta { delta, .. } => Some(delta.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello world!");
        assert!(matches!(
            events.last().unwrap().event,
            HarnessEvent::TurnFinished {
                stop_reason: StopReason::Completed,
                ..
            }
        ));

        // Verify replay after seq=2 skips seq 1..=2 and returns the rest in order.
        let mut replay_stream = client.subscribe(&sess.id, Some(2)).await.unwrap();
        let replayed = collect_until_turn_finished(&mut replay_stream).await;
        assert_eq!(replayed.first().unwrap().seq, 3);
        assert_eq!(replayed.last().unwrap().seq, events.last().unwrap().seq);
    }

    #[tokio::test]
    async fn executes_tool_loop_and_honors_approval_flow() {
        let dir = tempdir().unwrap();
        let provider = MockLlmProvider::new(vec![
            // Step 1: request write_file (mutating -> triggers ApprovalRequested in Ask mode)
            vec![
                LlmEvent::ToolCallDelta {
                    index: 0,
                    id: Some("call-write".into()),
                    name: Some("write_file".into()),
                    arguments_delta: json!({"path": "note.txt", "content": "hi"}).to_string(),
                    provider_metadata: None,
                },
                LlmEvent::Done(LlmFinishReason::ToolCalls),
            ],
            // Step 2: request read_file (read-only -> auto-allowed)
            vec![
                LlmEvent::ToolCallDelta {
                    index: 0,
                    id: Some("call-read".into()),
                    name: Some("read_file".into()),
                    arguments_delta: json!({"path": "note.txt"}).to_string(),
                    provider_metadata: None,
                },
                LlmEvent::Done(LlmFinishReason::ToolCalls),
            ],
            // Step 3: final text answer
            vec![
                LlmEvent::TextDelta("All done.".into()),
                LlmEvent::Done(LlmFinishReason::Stop),
            ],
        ]);

        let store = Arc::new(MemorySessionStore::new());
        let runtime = HarnessRuntime::new(
            HarnessConfig::default(),
            provider,
            default_tool_registry(),
            store,
        );
        let client = InProcessClient::new(runtime);

        let sess = client
            .create_session(CreateSessionRequest {
                cwd: dir.path().to_path_buf(),
                model: "mock-model".into(),
                mode: PermissionMode::Ask,
                system_prompt: None,
            })
            .await
            .unwrap();

        let mut stream = client.subscribe(&sess.id, None).await.unwrap();
        client
            .send_command(Command::SubmitPrompt {
                session_id: sess.id.clone(),
                text: "Write and read note.txt".into(),
            })
            .await
            .unwrap();

        let mut saw_approval = false;
        let mut saw_finished_text = String::new();
        while let Some(env) = stream.next().await {
            match env.event {
                HarnessEvent::ApprovalRequested { request_id, tool, .. } => {
                    assert_eq!(tool, "write_file");
                    saw_approval = true;
                    client
                        .send_command(Command::ResolveApproval {
                            session_id: sess.id.clone(),
                            request_id,
                            decision: ApprovalDecision::AllowOnce,
                        })
                        .await
                        .unwrap();
                }
                HarnessEvent::TextDelta { delta, .. } => saw_finished_text.push_str(&delta),
                HarnessEvent::TurnFinished { stop_reason, .. } => {
                    assert_eq!(stop_reason, StopReason::Completed);
                    break;
                }
                _ => {}
            }
        }

        assert!(saw_approval);
        assert_eq!(saw_finished_text, "All done.");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("note.txt")).unwrap(),
            "hi"
        );
    }

    #[tokio::test]
    async fn cancels_active_turn_cleanly() {
        let provider = MockLlmProvider::with_delay(
            vec![vec![
                LlmEvent::TextDelta("part 1 ".into()),
                LlmEvent::TextDelta("part 2 ".into()),
                LlmEvent::TextDelta("part 3".into()),
                LlmEvent::Done(LlmFinishReason::Stop),
            ]],
            80,
        );

        let store = Arc::new(MemorySessionStore::new());
        let runtime = HarnessRuntime::new(
            HarnessConfig::default(),
            provider,
            default_tool_registry(),
            store,
        );
        let client = InProcessClient::new(runtime);

        let sess = client
            .create_session(CreateSessionRequest {
                cwd: PathBuf::from("/tmp"),
                model: "mock-model".into(),
                mode: PermissionMode::Ask,
                system_prompt: None,
            })
            .await
            .unwrap();

        let mut stream = client.subscribe(&sess.id, None).await.unwrap();
        client
            .send_command(Command::SubmitPrompt {
                session_id: sess.id.clone(),
                text: "Slow stream".into(),
            })
            .await
            .unwrap();

        while let Some(env) = stream.next().await {
            match env.event {
                HarnessEvent::TextDelta { .. } => {
                    client
                        .send_command(Command::CancelTurn {
                            session_id: sess.id.clone(),
                        })
                        .await
                        .unwrap();
                }
                HarnessEvent::TurnFinished { stop_reason, .. } => {
                    assert_eq!(stop_reason, StopReason::Cancelled);
                    break;
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn resumes_persisted_session_with_prior_context() {
        let dir = tempdir().unwrap();
        let store = Arc::new(crate::store::JsonlSessionStore::new(dir.path()));

        // Run #1: create session and finish a turn.
        let provider1 = MockLlmProvider::new(vec![vec![
            LlmEvent::TextDelta("Remembered: 42".into()),
            LlmEvent::Done(LlmFinishReason::Stop),
        ]]);
        let rt1 = HarnessRuntime::new(
            HarnessConfig::default(),
            provider1,
            default_tool_registry(),
            store.clone(),
        );
        let client1 = InProcessClient::new(rt1);
        let sess = client1
            .create_session(CreateSessionRequest {
                cwd: dir.path().to_path_buf(),
                model: "mock-model".into(),
                mode: PermissionMode::Ask,
                system_prompt: None,
            })
            .await
            .unwrap();

        let mut stream1 = client1.subscribe(&sess.id, None).await.unwrap();
        client1
            .send_command(Command::SubmitPrompt {
                session_id: sess.id.clone(),
                text: "Remember 42".into(),
            })
            .await
            .unwrap();
        let _ = collect_until_turn_finished(&mut stream1).await;

        // Run #2: fresh HarnessRuntime hydrated from disk checks prior history.
        let recorded_messages: Arc<Mutex<Vec<ChatMessage>>> = Arc::new(Mutex::new(Vec::new()));
        struct CapturingProvider {
            captured: Arc<Mutex<Vec<ChatMessage>>>,
        }
        #[async_trait]
        impl LlmProvider for CapturingProvider {
            async fn stream(
                &self,
                req: ChatRequest,
                _cancel: CancellationToken,
            ) -> anyhow::Result<crate::types::LlmStream> {
                *self.captured.lock().await = req.messages;
                let items = vec![
                    Ok(LlmEvent::TextDelta("Still 42".into())),
                    Ok(LlmEvent::Done(LlmFinishReason::Stop)),
                ];
                Ok(Box::pin(futures::stream::iter(items)))
            }
        }

        let rt2 = HarnessRuntime::new(
            HarnessConfig::default(),
            Arc::new(CapturingProvider {
                captured: recorded_messages.clone(),
            }),
            default_tool_registry(),
            store,
        );
        let client2 = InProcessClient::new(rt2);
        let info = client2.get_session(&sess.id).await.unwrap();
        let mut stream2 = client2.subscribe(&sess.id, Some(info.last_seq)).await.unwrap();
        client2
            .send_command(Command::SubmitPrompt {
                session_id: sess.id.clone(),
                text: "What was the number?".into(),
            })
            .await
            .unwrap();
        let _ = collect_until_turn_finished(&mut stream2).await;

        let sent = recorded_messages.lock().await;
        assert!(sent.iter().any(|m| m.content == "Remember 42"));
        assert!(sent.iter().any(|m| m.content == "Remembered: 42"));
        assert!(sent.iter().any(|m| m.content == "What was the number?"));
    }
}
