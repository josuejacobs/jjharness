//! Headless (`--print` / `--json`) execution loop consuming [`HarnessClient`].

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Result;
use futures::StreamExt;
use harness_protocol::{
    ApprovalDecision, Command, CreateSessionRequest, HarnessClient, HarnessEvent, PermissionMode,
    SessionId, StopReason, TokenUsage,
};

#[derive(Debug, Clone)]
pub struct HeadlessOptions {
    pub prompt: String,
    pub cwd: PathBuf,
    pub model: String,
    pub mode: PermissionMode,
    pub session_id: Option<SessionId>,
    pub json: bool,
    pub show_reasoning: bool,
}

/// Execute a single turn against `client` and stream output until completion or cancellation.
pub async fn run_headless(
    client: Arc<dyn HarnessClient>,
    opts: HeadlessOptions,
) -> Result<ExitCode> {
    let (session_id, after_seq) = match opts.session_id {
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
            let refreshed = client.get_session(&id).await?;
            (id, Some(refreshed.last_seq))
        }
        None => {
            let info = client
                .create_session(CreateSessionRequest {
                    cwd: opts.cwd,
                    model: opts.model,
                    mode: opts.mode,
                    system_prompt: None,
                })
                .await?;
            (info.id, None)
        }
    };

    let mut stream = client.subscribe(&session_id, after_seq).await?;

    // Forward Ctrl+C to Command::CancelTurn so the active LLM stream / subprocess aborts cleanly.
    let cancel_client = Arc::clone(&client);
    let cancel_session = session_id.clone();
    let ctrl_c_handle = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            let _ = cancel_client
                .send_command(Command::CancelTurn {
                    session_id: cancel_session,
                })
                .await;
        }
    });

    client
        .send_command(Command::SubmitPrompt {
            session_id: session_id.clone(),
            text: opts.prompt,
        })
        .await?;

    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    let mut printed_text = false;
    let mut printed_reasoning = false;
    let mut last_usage = TokenUsage::default();
    let mut final_stop = StopReason::Completed;

    while let Some(env) = stream.next().await {
        if opts.json {
            let line = serde_json::to_string(&env)?;
            writeln!(stdout, "{line}")?;
            stdout.flush()?;

            if let HarnessEvent::ApprovalRequested { request_id, .. } = &env.event {
                client
                    .send_command(Command::ResolveApproval {
                        session_id: session_id.clone(),
                        request_id: request_id.clone(),
                        decision: ApprovalDecision::Deny {
                            reason: Some(
                                "non-interactive --json mode; re-run with --mode auto-edit or --mode yolo to allow mutating tools"
                                    .to_string(),
                            ),
                        },
                    })
                    .await?;
            }
            if let HarnessEvent::TurnFinished { stop_reason, .. } = env.event {
                final_stop = stop_reason;
                break;
            }
            continue;
        }

        match env.event {
            HarnessEvent::ReasoningDelta { delta, .. } if opts.show_reasoning => {
                if !printed_reasoning {
                    let _ = write!(stderr, "[thinking] ");
                    printed_reasoning = true;
                }
                let _ = write!(stderr, "{delta}");
                let _ = stderr.flush();
            }
            HarnessEvent::TextDelta { delta, .. } => {
                if printed_reasoning {
                    let _ = writeln!(stderr);
                    printed_reasoning = false;
                }
                write!(stdout, "{delta}")?;
                stdout.flush()?;
                printed_text = true;
            }
            HarnessEvent::ToolCallStarted { name, args, .. } => {
                if printed_text {
                    writeln!(stdout)?;
                    stdout.flush()?;
                    printed_text = false;
                }
                if printed_reasoning {
                    let _ = writeln!(stderr);
                    printed_reasoning = false;
                }
                let _ = writeln!(stderr, "[tool] {name} {args}");
            }
            HarnessEvent::ApprovalRequested {
                request_id,
                tool,
                preview,
                ..
            } => {
                let decision = prompt_approval(&tool, &preview).await;
                client
                    .send_command(Command::ResolveApproval {
                        session_id: session_id.clone(),
                        request_id,
                        decision,
                    })
                    .await?;
            }
            HarnessEvent::ToolCallFinished {
                call_id: _,
                output,
                is_error,
            } => {
                let status = if is_error { "error" } else { "ok" };
                let first_line = output.lines().next().unwrap_or("");
                let snippet: String = first_line.chars().take(120).collect();
                let _ = writeln!(stderr, "[tool:{status}] {snippet}");
            }
            HarnessEvent::UsageUpdated { cumulative, .. } => {
                last_usage = cumulative;
            }
            HarnessEvent::Error { message } => {
                let _ = writeln!(stderr, "error: {message}");
            }
            HarnessEvent::TurnFinished { stop_reason, .. } => {
                final_stop = stop_reason;
                break;
            }
            _ => {}
        }
    }

    ctrl_c_handle.abort();

    if !opts.json {
        if printed_text {
            writeln!(stdout)?;
            stdout.flush()?;
        }
        let _ = writeln!(
            stderr,
            "[done: {:?} | session: {} | tokens: {} in / {} out]",
            final_stop, session_id, last_usage.input_tokens, last_usage.output_tokens
        );
    }

    let code = match final_stop {
        StopReason::Completed => ExitCode::SUCCESS,
        StopReason::Cancelled => ExitCode::from(130),
        StopReason::MaxSteps | StopReason::Error => ExitCode::FAILURE,
    };
    Ok(code)
}

async fn prompt_approval(tool: &str, preview: &str) -> ApprovalDecision {
    if !io::stdin().is_terminal() {
        let _ = writeln!(
            io::stderr(),
            "[approval] non-interactive stdin — denying '{tool}' (use --mode auto-edit or --mode yolo)"
        );
        return ApprovalDecision::Deny {
            reason: Some("stdin is not interactive".to_string()),
        };
    }

    let tool_owned = tool.to_string();
    let preview_owned = preview.to_string();
    tokio::task::spawn_blocking(move || {
        let mut stderr = io::stderr();
        let _ = writeln!(stderr, "\n[approval required] {preview_owned}");
        let _ = write!(
            stderr,
            "Allow '{tool_owned}'? [a] once / [s] session / [d] deny: "
        );
        let _ = stderr.flush();

        let mut line = String::new();
        let stdin = io::stdin();
        if stdin.lock().read_line(&mut line).is_err() {
            return ApprovalDecision::Deny {
                reason: Some("failed to read approval input".to_string()),
            };
        }
        match line.trim().to_ascii_lowercase().as_str() {
            "a" | "y" | "yes" | "once" => ApprovalDecision::AllowOnce,
            "s" | "session" | "always" => ApprovalDecision::AllowSession,
            _ => ApprovalDecision::Deny { reason: None },
        }
    })
    .await
    .unwrap_or(ApprovalDecision::Deny {
        reason: Some("approval prompt task failed".to_string()),
    })
}
