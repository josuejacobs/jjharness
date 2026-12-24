//! `jj-harness` CLI entrypoint wiring configuration, file logging, [`InProcessClient`],
//! interactive `iocraft` TUI mode, and headless `--print` / `--json` streaming execution.

mod config;
mod headless;
mod logging;

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Result};
use clap::Parser;
use harness_core::{
    build_provider, default_tool_registry, HarnessConfig, HarnessRuntime, InProcessClient,
    JsonlSessionStore, ProviderKind, SessionStore,
};
use harness_protocol::{HarnessClient, PermissionMode};
use harness_tui::{run_tui, TuiOptions};

use crate::config::{default_log_file, default_sessions_dir, resolve_provider, ProviderInputs};
use crate::headless::{run_headless, HeadlessOptions};
use crate::logging::init_file_logging;

#[derive(Debug, Parser)]
#[command(
    name = "jj-harness",
    version,
    about = "Minimal, modular Rust AI agent harness"
)]
struct Cli {
    /// Run a single prompt non-interactively and stream the response to stdout.
    #[arg(short = 'p', long = "print", value_name = "PROMPT")]
    print: Option<String>,

    /// Emit raw EventEnvelope JSON lines (NDJSON) instead of formatted text.
    #[arg(long)]
    json: bool,

    /// LLM provider backend: gemini, openai, openrouter, anthropic, openai-compat.
    #[arg(long, env = "JJ_HARNESS_PROVIDER")]
    provider: Option<ProviderKind>,

    /// Model identifier (e.g. gemini-3.5-flash-lite, anthropic/claude-sonnet-4, gpt-4o, qwen2.5-coder).
    #[arg(short = 'm', long, env = "JJ_HARNESS_MODEL")]
    model: Option<String>,

    /// API base URL override (e.g. https://generativelanguage.googleapis.com/v1beta or http://localhost:11434/v1).
    #[arg(long, env = "JJ_HARNESS_BASE_URL")]
    base_url: Option<String>,

    /// Explicit API key override (falls back to GEMINI_API_KEY / OPENROUTER_API_KEY / OPENAI_API_KEY / ANTHROPIC_API_KEY).
    #[arg(long, env = "JJ_HARNESS_API_KEY", hide_env_values = true)]
    api_key: Option<String>,

    /// Permission mode gating mutating tools: plan, ask, auto-edit, yolo.
    #[arg(long, default_value = "ask", env = "JJ_HARNESS_MODE")]
    mode: PermissionMode,

    /// Workspace working directory (defaults to current directory).
    #[arg(long)]
    cwd: Option<PathBuf>,

    /// Resume an existing session by ID.
    #[arg(short = 's', long = "session")]
    session: Option<String>,

    /// List persisted sessions and exit.
    #[arg(long)]
    list_sessions: bool,

    /// Override directory where session JSONL files are stored.
    #[arg(long, env = "JJ_HARNESS_SESSIONS_DIR")]
    sessions_dir: Option<PathBuf>,

    /// Override tracing log file path.
    #[arg(long, env = "JJ_HARNESS_LOG_FILE")]
    log_file: Option<PathBuf>,

    /// Maximum model/tool loop iterations per turn.
    #[arg(long, default_value_t = 30)]
    max_steps: usize,

    /// Show reasoning/thinking deltas in text mode and the interactive TUI.
    #[arg(long)]
    show_reasoning: bool,
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    let log_path = cli.log_file.clone().unwrap_or_else(default_log_file);
    init_file_logging(&log_path)?;

    let sessions_dir = cli.sessions_dir.clone().unwrap_or_else(default_sessions_dir);
    let store = Arc::new(JsonlSessionStore::new(sessions_dir));

    if cli.list_sessions {
        let sessions = store.list_sessions().await?;
        if sessions.is_empty() {
            println!("No saved sessions.");
        } else {
            for s in sessions {
                println!(
                    "{}  mode={:<9}  events={:<4}  model={}  cwd={}",
                    s.id,
                    s.mode,
                    s.last_seq,
                    s.model,
                    s.cwd.display()
                );
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    if cli.print.is_none() && (!io::stdin().is_terminal() || !io::stdout().is_terminal()) {
        bail!(
            "Interactive TUI requires a TTY terminal. Use --print \"<prompt>\" for non-interactive execution."
        );
    }

    let resolved = resolve_provider(ProviderInputs {
        provider: cli.provider,
        base_url: cli.base_url,
        api_key: cli.api_key,
        model: cli.model,
        gemini_api_key: std::env::var("GEMINI_API_KEY")
            .ok()
            .or_else(|| std::env::var("GOOGLE_API_KEY").ok()),
        openrouter_api_key: std::env::var("OPENROUTER_API_KEY").ok(),
        openai_api_key: std::env::var("OPENAI_API_KEY").ok(),
        anthropic_api_key: std::env::var("ANTHROPIC_API_KEY").ok(),
    })?;

    let model = resolved.model.clone();
    tracing::info!(
        provider = %resolved.kind,
        base_url = %resolved.display_base_url(),
        model = %model,
        interactive = cli.print.is_none(),
        "starting jj-harness"
    );

    let provider = build_provider(resolved.into_provider_config())?;
    let runtime = HarnessRuntime::new(
        HarnessConfig {
            max_steps_per_turn: cli.max_steps,
            ..HarnessConfig::default()
        },
        provider,
        default_tool_registry(),
        store,
    );
    let client: Arc<dyn HarnessClient> = Arc::new(InProcessClient::new(runtime));

    let cwd = match cli.cwd {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };

    match cli.print {
        Some(prompt) => {
            run_headless(
                client,
                HeadlessOptions {
                    prompt,
                    cwd,
                    model,
                    mode: cli.mode,
                    session_id: cli.session,
                    json: cli.json,
                    show_reasoning: cli.show_reasoning,
                },
            )
            .await
        }
        None => {
            run_tui(
                client,
                TuiOptions {
                    cwd,
                    model,
                    mode: cli.mode,
                    session_id: cli.session,
                    show_reasoning: cli.show_reasoning,
                },
            )
            .await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}
