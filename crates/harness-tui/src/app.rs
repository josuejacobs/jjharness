//! Root `iocraft` application component (`App`) and `run_tui` entrypoint.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use futures::StreamExt;
use harness_protocol::{
    ApprovalDecision, Command, CreateSessionRequest, HarnessClient, PermissionMode, SessionId,
    SessionInfo,
};
use iocraft::prelude::*;
use tokio::sync::mpsc;

use crate::commands::{parse_slash_command, SlashCommand, HELP_TEXT};
use crate::components::{ApprovalBanner, Composer, HeaderBar, StatusBar, TranscriptView};
use crate::state::UiState;

/// Startup configuration passed from `harness-cli` into [`run_tui`].
#[derive(Debug, Clone)]
pub struct TuiOptions {
    pub cwd: PathBuf,
    pub model: String,
    pub mode: PermissionMode,
    pub session_id: Option<SessionId>,
    pub show_reasoning: bool,
}

/// Asynchronous command dispatched from keyboard/composer handlers to `HarnessClient`.
enum UiAction {
    SubmitPrompt(String),
    CancelTurn,
    ResolveApproval {
        request_id: String,
        decision: ApprovalDecision,
    },
    SetModel(String),
    SetMode(PermissionMode),
    Compact,
    NewSession,
}

/// Signal sent to the event subscription task when switching to a newly created session.
struct SessionSwitch {
    session_id: SessionId,
    after_seq: Option<u64>,
}

/// Launch the fullscreen `iocraft` interactive TUI against any [`HarnessClient`].
pub async fn run_tui(client: Arc<dyn HarnessClient>, opts: TuiOptions) -> Result<()> {
    let initial_session = match opts.session_id {
        Some(id) => {
            let info = client.get_session(&id).await?;
            if info.model != opts.model {
                client
                    .send_command(Command::SetModel {
                        session_id: id.clone(),
                        model: opts.model.clone(),
                    })
                    .await?;
            }
            if info.mode != opts.mode {
                client
                    .send_command(Command::SetMode {
                        session_id: id.clone(),
                        mode: opts.mode,
                    })
                    .await?;
            }
            client.get_session(&id).await?
        }
        None => {
            client
                .create_session(CreateSessionRequest {
                    cwd: opts.cwd.clone(),
                    model: opts.model.clone(),
                    mode: opts.mode,
                    system_prompt: None,
                })
                .await?
        }
    };

    let (switch_tx, switch_rx) = mpsc::unbounded_channel::<SessionSwitch>();

    element! {
        App(
            client: client,
            initial_session: initial_session,
            show_reasoning: opts.show_reasoning,
            switch_tx: switch_tx,
            switch_rx: Arc::new(Mutex::new(Some(switch_rx))),
        )
    }
    .fullscreen()
    .ignore_ctrl_c()
    .enable_bracketed_paste()
    .await?;

    Ok(())
}

#[derive(Props)]
struct AppProps {
    #[iocraft(required)]
    client: Arc<dyn HarnessClient>,
    #[iocraft(required)]
    initial_session: SessionInfo,
    show_reasoning: bool,
    #[iocraft(required)]
    switch_tx: mpsc::UnboundedSender<SessionSwitch>,
    #[iocraft(required)]
    switch_rx: Arc<Mutex<Option<mpsc::UnboundedReceiver<SessionSwitch>>>>,
}

#[component]
fn App(mut hooks: Hooks, props: &AppProps) -> impl Into<AnyElement<'static>> {
    let system = hooks.use_context::<SystemContext>().clone();
    let (term_width, term_height) = hooks.use_terminal_size();
    let ui_state = hooks.use_state(|| {
        UiState::from_session(&props.initial_session, props.show_reasoning)
    });
    let mut draft = hooks.use_state(String::new);
    let scroll_handle = hooks.use_ref_default::<ScrollViewHandle>();

    // Long-lived subscription pump consuming `HarnessClient::subscribe(...)` and supporting
    // seamless session switching when `/new` creates a fresh session.
    {
        let client = Arc::clone(&props.client);
        let initial_id = props.initial_session.id.clone();
        let switch_rx_holder = Arc::clone(&props.switch_rx);
        let mut ui_state = ui_state;
        hooks.use_future(async move {
            let mut switch_rx = switch_rx_holder
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            let mut active_stream = match client.subscribe(&initial_id, None).await {
                Ok(s) => Some(s),
                Err(e) => {
                    ui_state
                        .write()
                        .push_error(format!("Failed to subscribe to session: {e}"));
                    None
                }
            };

            loop {
                match (&mut active_stream, &mut switch_rx) {
                    (Some(stream), Some(rx)) => {
                        tokio::select! {
                            maybe_env = stream.next() => {
                                match maybe_env {
                                    Some(env) => ui_state.write().apply_event(&env),
                                    None => active_stream = None,
                                }
                            }
                            maybe_sw = rx.recv() => {
                                let Some(sw) = maybe_sw else { break; };
                                match client.subscribe(&sw.session_id, sw.after_seq).await {
                                    Ok(s) => active_stream = Some(s),
                                    Err(e) => {
                                        ui_state
                                            .write()
                                            .push_error(format!("Failed to subscribe to new session: {e}"));
                                        active_stream = None;
                                    }
                                }
                            }
                        }
                    }
                    (Some(stream), None) => match stream.next().await {
                        Some(env) => ui_state.write().apply_event(&env),
                        None => break,
                    },
                    (None, Some(rx)) => {
                        let Some(sw) = rx.recv().await else { break; };
                        match client.subscribe(&sw.session_id, sw.after_seq).await {
                            Ok(s) => active_stream = Some(s),
                            Err(e) => {
                                ui_state
                                    .write()
                                    .push_error(format!("Failed to subscribe to new session: {e}"));
                            }
                        }
                    }
                    (None, None) => break,
                }
            }
        });
    }

    // Async command dispatcher for all HarnessClient mutations.
    let dispatch = hooks.use_async_handler({
        let client = Arc::clone(&props.client);
        let switch_tx = props.switch_tx.clone();
        let mut ui_state = ui_state;
        move |action: UiAction| {
            let client = Arc::clone(&client);
            let switch_tx = switch_tx.clone();
            async move {
                let (session_id, cwd, model, mode) = {
                    let st = ui_state.read();
                    (
                        st.session_id.clone(),
                        st.cwd.clone(),
                        st.model.clone(),
                        st.mode,
                    )
                };

                match action {
                    UiAction::SubmitPrompt(text) => {
                        if let Err(e) = client
                            .send_command(Command::SubmitPrompt { session_id, text })
                            .await
                        {
                            ui_state.write().push_error(e.to_string());
                        }
                    }
                    UiAction::CancelTurn => {
                        if let Err(e) = client
                            .send_command(Command::CancelTurn { session_id })
                            .await
                        {
                            ui_state.write().push_error(e.to_string());
                        }
                    }
                    UiAction::ResolveApproval {
                        request_id,
                        decision,
                    } => {
                        if let Err(e) = client
                            .send_command(Command::ResolveApproval {
                                session_id,
                                request_id,
                                decision,
                            })
                            .await
                        {
                            ui_state.write().push_error(e.to_string());
                        }
                    }
                    UiAction::SetModel(new_model) => {
                        if let Err(e) = client
                            .send_command(Command::SetModel {
                                session_id,
                                model: new_model,
                            })
                            .await
                        {
                            ui_state.write().push_error(e.to_string());
                        }
                    }
                    UiAction::SetMode(new_mode) => {
                        if let Err(e) = client
                            .send_command(Command::SetMode {
                                session_id,
                                mode: new_mode,
                            })
                            .await
                        {
                            ui_state.write().push_error(e.to_string());
                        }
                    }
                    UiAction::Compact => {
                        match client
                            .send_command(Command::Compact { session_id })
                            .await
                        {
                            Ok(()) => {
                                ui_state
                                    .write()
                                    .push_system_notice("Compaction check complete.");
                            }
                            Err(e) => ui_state.write().push_error(e.to_string()),
                        }
                    }
                    UiAction::NewSession => {
                        match client
                            .create_session(CreateSessionRequest {
                                cwd,
                                model,
                                mode,
                                system_prompt: None,
                            })
                            .await
                        {
                            Ok(info) => {
                                let new_id = info.id.clone();
                                {
                                    let mut st = ui_state.write();
                                    st.reset_for_session(&info);
                                    let short_id = st.session_short_id().to_string();
                                    st.push_system_notice(format!(
                                        "Started new session #{short_id}"
                                    ));
                                }
                                let _ = switch_tx.send(SessionSwitch {
                                    session_id: new_id,
                                    after_seq: None,
                                });
                            }
                            Err(e) => ui_state.write().push_error(e.to_string()),
                        }
                    }
                }
            }
        }
    });

    // Global keyboard shortcut & approval handler.
    hooks.use_terminal_events({
        let system = system.clone();
        let dispatch = dispatch.clone();
        let mut ui_state = ui_state;
        let mut draft = draft;
        let mut scroll_handle = scroll_handle;
        move |event| {
            let TerminalEvent::Key(KeyEvent {
                code,
                modifiers,
                kind,
                ..
            }) = event
            else {
                return;
            };
            if kind == KeyEventKind::Release {
                return;
            }

            // Ctrl+Q always exits cleanly (cancelling an active turn if needed).
            if modifiers.contains(KeyModifiers::CONTROL)
                && matches!(code, KeyCode::Char('q') | KeyCode::Char('Q'))
            {
                if ui_state.read().turn_running {
                    dispatch(UiAction::CancelTurn);
                }
                system.exit();
                return;
            }

            // Ctrl+C cancels active turn; when idle, clears draft or exits if already empty.
            if modifiers.contains(KeyModifiers::CONTROL)
                && matches!(code, KeyCode::Char('c') | KeyCode::Char('C'))
            {
                if ui_state.read().turn_running {
                    dispatch(UiAction::CancelTurn);
                } else if !draft.read().is_empty() {
                    draft.set(String::new());
                } else {
                    system.exit();
                }
                return;
            }

            // Transcript scrolling via PageUp / PageDown.
            match code {
                KeyCode::PageUp => {
                    scroll_handle.write().scroll_by(-10);
                    return;
                }
                KeyCode::PageDown => {
                    scroll_handle.write().scroll_by(10);
                    return;
                }
                _ => {}
            }

            // Approval banner hotkeys (`a` allow once, `s` allow session, `d` deny).
            let pending_req_id = ui_state
                .read()
                .pending_approval
                .as_ref()
                .map(|p| p.request_id.clone());
            if let Some(request_id) = pending_req_id {
                if !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                    let decision = match code {
                        KeyCode::Char('a') | KeyCode::Char('A') => {
                            Some(ApprovalDecision::AllowOnce)
                        }
                        KeyCode::Char('s') | KeyCode::Char('S') => {
                            Some(ApprovalDecision::AllowSession)
                        }
                        KeyCode::Char('d') | KeyCode::Char('D') | KeyCode::Esc => {
                            Some(ApprovalDecision::Deny { reason: None })
                        }
                        _ => None,
                    };
                    if let Some(decision) = decision {
                        dispatch(UiAction::ResolveApproval {
                            request_id,
                            decision,
                        });
                    }
                }
                return;
            }

            // Enter submits the composer prompt or slash command.
            if code == KeyCode::Enter
                && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                let submitted = draft.read().trim().to_string();
                if submitted.is_empty() {
                    return;
                }

                if let Some(slash) = parse_slash_command(&submitted) {
                    draft.set(String::new());
                    match slash {
                        SlashCommand::Help => {
                            ui_state.write().push_system_notice(HELP_TEXT);
                        }
                        SlashCommand::Usage(msg) | SlashCommand::Unknown(msg) => {
                            ui_state.write().push_error(msg);
                        }
                        SlashCommand::Model(model) => dispatch(UiAction::SetModel(model)),
                        SlashCommand::Mode(mode) => dispatch(UiAction::SetMode(mode)),
                        SlashCommand::New => {
                            if ui_state.read().turn_running {
                                ui_state.write().push_error(
                                    "Cancel the running turn (Ctrl+C) before starting a new session.",
                                );
                            } else {
                                dispatch(UiAction::NewSession);
                            }
                        }
                        SlashCommand::Compact => dispatch(UiAction::Compact),
                        SlashCommand::Quit => {
                            if ui_state.read().turn_running {
                                dispatch(UiAction::CancelTurn);
                            }
                            system.exit();
                        }
                    }
                    return;
                }

                if ui_state.read().turn_running {
                    ui_state.write().push_system_notice(
                        "A turn is already running. Press Ctrl+C to cancel it first.",
                    );
                    return;
                }

                draft.set(String::new());
                scroll_handle.write().scroll_to_bottom();
                dispatch(UiAction::SubmitPrompt(submitted));
            }
        }
    });

    // Snapshot view state once per render pass so no StateRef guard is held during layout.
    let snapshot = ui_state.read().clone();
    let draft_value = draft.read().clone();
    let has_pending_approval = snapshot.pending_approval.is_some();
    let disabled_hint = if has_pending_approval {
        Some("Resolve approval above ([a] once / [s] session / [d] deny)...".to_string())
    } else {
        None
    };

    let root_width = if term_width > 0 {
        Size::Length(term_width as u32)
    } else {
        Size::Percent(100.0)
    };
    let root_height = if term_height > 0 {
        Size::Length(term_height as u32)
    } else {
        Size::Length(24)
    };

    element! {
        View(
            width: root_width,
            height: root_height,
            flex_direction: FlexDirection::Column,
        ) {
            HeaderBar(
                workspace: snapshot.workspace_name(),
                model: snapshot.model.clone(),
                mode: snapshot.mode,
                session_short_id: snapshot.session_short_id().to_string(),
            )
            TranscriptView(
                items: snapshot.items,
                streaming_text: snapshot.streaming_text,
                streaming_reasoning: snapshot.streaming_reasoning,
                show_reasoning: snapshot.show_reasoning,
                turn_running: snapshot.turn_running,
                scroll_handle: Some(scroll_handle),
            )
            #(snapshot.pending_approval.map(|approval| element! {
                ApprovalBanner(approval: approval)
            }))
            Composer(
                value: draft_value,
                has_focus: !has_pending_approval,
                disabled_hint: disabled_hint,
                on_change: move |new_val| draft.set(new_val),
            )
            StatusBar(
                turn_running: snapshot.turn_running,
                awaiting_approval: has_pending_approval,
                usage: snapshot.usage,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use harness_protocol::{EventEnvelope, EventStream, HarnessEvent, ProtocolResult};

    struct StubClient;

    #[async_trait]
    impl HarnessClient for StubClient {
        async fn create_session(&self, req: CreateSessionRequest) -> ProtocolResult<SessionInfo> {
            Ok(SessionInfo {
                id: "sess-12345678".into(),
                cwd: req.cwd,
                model: req.model,
                mode: req.mode,
                created_at_ms: 1,
                updated_at_ms: 1,
                last_seq: 0,
            })
        }

        async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<SessionInfo> {
            Ok(SessionInfo {
                id: session_id.clone(),
                cwd: PathBuf::from("/tmp/demo"),
                model: "gemini-2.5-flash".into(),
                mode: PermissionMode::Ask,
                created_at_ms: 1,
                updated_at_ms: 1,
                last_seq: 0,
            })
        }

        async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>> {
            Ok(Vec::new())
        }

        async fn send_command(&self, _cmd: Command) -> ProtocolResult<()> {
            Ok(())
        }

        async fn subscribe(
            &self,
            session_id: &SessionId,
            _after_seq: Option<u64>,
        ) -> ProtocolResult<EventStream> {
            let env = EventEnvelope {
                seq: 1,
                timestamp_ms: 10,
                session_id: session_id.clone(),
                event: HarnessEvent::TurnStarted {
                    turn_id: "t1".into(),
                    prompt: "Hello TUI".into(),
                },
            };
            Ok(Box::pin(futures::stream::iter(vec![env])))
        }
    }

    #[tokio::test]
    async fn app_renders_and_exits_on_ctrl_q() {
        let info = SessionInfo {
            id: "sess-abcdef12".into(),
            cwd: PathBuf::from("/tmp/demo"),
            model: "gemini-2.5-flash".into(),
            mode: PermissionMode::Ask,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_seq: 0,
        };
        let (switch_tx, switch_rx) = mpsc::unbounded_channel();

        let mut quit_key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('q'));
        quit_key.modifiers = KeyModifiers::CONTROL;
        let events = futures::stream::iter(vec![TerminalEvent::Key(quit_key)]);

        let client: Arc<dyn HarnessClient> = Arc::new(StubClient);
        let canvases: Vec<_> = element! {
            App(
                client: client,
                initial_session: info,
                show_reasoning: false,
                switch_tx: switch_tx,
                switch_rx: Arc::new(Mutex::new(Some(switch_rx))),
            )
        }
        .mock_terminal_render_loop(MockTerminalConfig::with_events(events))
        .collect()
        .await;

        assert!(!canvases.is_empty());
        let first_frame = canvases[0].to_string();
        assert!(first_frame.contains("jj-harness"));
        assert!(first_frame.contains("gemini-2.5-flash"));
        assert!(first_frame.contains("mode: ask"));
    }

    #[tokio::test]
    async fn app_displays_submitted_prompt_response_and_errors_in_viewport() {
        struct InteractiveStubClient {
            tx: tokio::sync::broadcast::Sender<EventEnvelope>,
        }

        #[async_trait]
        impl HarnessClient for InteractiveStubClient {
            async fn create_session(&self, req: CreateSessionRequest) -> ProtocolResult<SessionInfo> {
                Ok(SessionInfo {
                    id: "sess-live1234".into(),
                    cwd: req.cwd,
                    model: req.model,
                    mode: req.mode,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                    last_seq: 0,
                })
            }

            async fn get_session(&self, session_id: &SessionId) -> ProtocolResult<SessionInfo> {
                Ok(SessionInfo {
                    id: session_id.clone(),
                    cwd: PathBuf::from("/tmp/demo"),
                    model: "gemini-3.5-flash-lite".into(),
                    mode: PermissionMode::Ask,
                    created_at_ms: 1,
                    updated_at_ms: 1,
                    last_seq: 0,
                })
            }

            async fn list_sessions(&self) -> ProtocolResult<Vec<SessionInfo>> {
                Ok(Vec::new())
            }

            async fn send_command(&self, cmd: Command) -> ProtocolResult<()> {
                if let Command::SubmitPrompt { session_id, text } = cmd {
                    let _ = self.tx.send(EventEnvelope {
                        seq: 1,
                        timestamp_ms: 10,
                        session_id: session_id.clone(),
                        event: HarnessEvent::TurnStarted {
                            turn_id: "t1".into(),
                            prompt: text,
                        },
                    });
                    let _ = self.tx.send(EventEnvelope {
                        seq: 2,
                        timestamp_ms: 11,
                        session_id: session_id.clone(),
                        event: HarnessEvent::TextDelta {
                            turn_id: "t1".into(),
                            delta: "Hello from assistant!".into(),
                        },
                    });
                    let _ = self.tx.send(EventEnvelope {
                        seq: 3,
                        timestamp_ms: 12,
                        session_id: session_id.clone(),
                        event: HarnessEvent::Error {
                            message: "simulated provider error".into(),
                        },
                    });
                    let _ = self.tx.send(EventEnvelope {
                        seq: 4,
                        timestamp_ms: 13,
                        session_id,
                        event: HarnessEvent::TurnFinished {
                            turn_id: "t1".into(),
                            stop_reason: harness_protocol::StopReason::Error,
                        },
                    });
                }
                Ok(())
            }

            async fn subscribe(
                &self,
                _session_id: &SessionId,
                _after_seq: Option<u64>,
            ) -> ProtocolResult<EventStream> {
                let rx = self.tx.subscribe();
                let stream = futures::stream::unfold(rx, |mut rx| async move {
                    loop {
                        match rx.recv().await {
                            Ok(env) => return Some((env, rx)),
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                        }
                    }
                });
                Ok(Box::pin(stream))
            }
        }

        let (tx, _) = tokio::sync::broadcast::channel(16);
        let client: Arc<dyn HarnessClient> = Arc::new(InteractiveStubClient { tx });
        let info = SessionInfo {
            id: "sess-live1234".into(),
            cwd: PathBuf::from("/tmp/demo"),
            model: "gemini-3.5-flash-lite".into(),
            mode: PermissionMode::Ask,
            created_at_ms: 1,
            updated_at_ms: 1,
            last_seq: 0,
        };
        let (switch_tx, switch_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = futures::channel::mpsc::unbounded();

        let mut app = element! {
            App(
                client: client,
                initial_session: info,
                show_reasoning: false,
                switch_tx: switch_tx,
                switch_rx: Arc::new(Mutex::new(Some(switch_rx))),
            )
        };
        let mut frames =
            app.mock_terminal_render_loop(MockTerminalConfig::with_events(ev_rx));

        // Initial frame + resize to 80x24
        let _ = frames.next().await.unwrap();
        ev_tx.unbounded_send(TerminalEvent::Resize(80, 24)).unwrap();
        let _ = frames.next().await.unwrap();

        // Type "hi" and press Enter
        ev_tx
            .unbounded_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Char('h'),
            )))
            .unwrap();
        ev_tx
            .unbounded_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Char('i'),
            )))
            .unwrap();
        ev_tx
            .unbounded_send(TerminalEvent::Key(KeyEvent::new(
                KeyEventKind::Press,
                KeyCode::Enter,
            )))
            .unwrap();

        let mut saw_all = false;
        for _ in 0..20 {
            let frame = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                frames.next(),
            )
            .await
            .expect("timed out waiting for TUI frame")
            .expect("frame stream ended early")
            .to_string();

            if frame.contains("hi")
                && frame.contains("Hello from assistant!")
                && frame.contains("Error: simulated provider error")
            {
                saw_all = true;
                break;
            }
        }
        assert!(saw_all, "rendered TUI frame did not display prompt, response, and error");

        let mut quit_key = KeyEvent::new(KeyEventKind::Press, KeyCode::Char('q'));
        quit_key.modifiers = KeyModifiers::CONTROL;
        ev_tx.unbounded_send(TerminalEvent::Key(quit_key)).unwrap();
        while frames.next().await.is_some() {}
    }
}
