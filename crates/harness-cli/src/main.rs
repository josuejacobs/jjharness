//! `jj-harness` CLI entrypoint wiring configuration, file logging, [`InProcessClient`],
//! interactive `iocraft` TUI mode, and headless `--print` / `--json` streaming execution.

mod config;
mod headless;
mod logging;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{bail, Result};
use clap::{CommandFactory, Parser};
use clap_complete::{generate, Shell};
use harness_core::{
    build_provider, default_tool_registry, HarnessConfig, HarnessRuntime, InProcessClient,
    JsonlSessionStore, ProviderKind, SessionStore,
};
use harness_protocol::{HarnessClient, PermissionMode};
use harness_tui::{run_tui, TuiOptions};

use crate::config::{default_log_file, default_sessions_dir, resolve_provider, ProviderInputs};
use crate::headless::{run_headless, HeadlessOptions};
use crate::logging::init_file_logging;

const fn resolve_build_version(override_version: Option<&'static str>) -> &'static str {
    match override_version {
        Some(v) => {
            if v.is_empty() {
                env!("CARGO_PKG_VERSION")
            } else {
                v
            }
        }
        None => env!("CARGO_PKG_VERSION"),
    }
}

const BUILD_VERSION: &str = resolve_build_version(option_env!("JJ_HARNESS_BUILD_VERSION"));

#[derive(Debug, Parser)]
#[command(
    name = "jj-harness",
    version = BUILD_VERSION,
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

    /// Generate shell completion script (bash, zsh, fish, powershell, elvish) and exit.
    #[arg(long, value_enum, value_name = "SHELL")]
    completions: Option<Shell>,
}

fn completion_bin_name(argv0: Option<&str>) -> &str {
    argv0
        .and_then(|raw| Path::new(raw).file_name())
        .and_then(|name| name.to_str())
        .filter(|name| name.starts_with("jj-harness"))
        .unwrap_or("jj-harness")
}

fn write_completions<W: Write>(shell: Shell, bin_name: &str, out: &mut W) {
    let mut cmd = Cli::command();
    generate(shell, &mut cmd, bin_name, out);
}

#[tokio::main]
async fn main() -> Result<ExitCode> {
    let cli = Cli::parse();
    if let Some(shell) = cli.completions {
        let argv0 = std::env::args().next();
        let bin_name = completion_bin_name(argv0.as_deref());
        write_completions(shell, bin_name, &mut io::stdout());
        return Ok(ExitCode::SUCCESS);
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_build_version_uses_override_when_non_empty() {
        assert_eq!(resolve_build_version(None), env!("CARGO_PKG_VERSION"));
        assert_eq!(resolve_build_version(Some("")), env!("CARGO_PKG_VERSION"));
        assert_eq!(resolve_build_version(Some("0.1.0-beta.1")), "0.1.0-beta.1");
    }

    #[test]
    fn completion_bin_name_supports_prod_and_beta_binaries() {
        assert_eq!(completion_bin_name(Some("/opt/homebrew/bin/jj-harness")), "jj-harness");
        assert_eq!(
            completion_bin_name(Some("/opt/homebrew/bin/jj-harness-beta")),
            "jj-harness-beta"
        );
        assert_eq!(completion_bin_name(Some("target/debug/harness_cli-1234")), "jj-harness");
        assert_eq!(completion_bin_name(None), "jj-harness");
    }

    #[test]
    fn generates_bash_zsh_and_fish_completions() {
        for (shell, bin_name, expected) in [
            (Shell::Bash, "jj-harness", "jj-harness"),
            (Shell::Zsh, "jj-harness-beta", "#compdef jj-harness-beta"),
            (Shell::Fish, "jj-harness", "complete -c jj-harness"),
        ] {
            let mut buf = Vec::new();
            write_completions(shell, bin_name, &mut buf);
            let script = String::from_utf8(buf).expect("valid utf8 completion script");
            assert!(
                script.contains(expected),
                "expected {shell:?} script to contain {expected:?}"
            );
            assert!(
                script.contains("completions"),
                "expected {shell:?} script to include --completions flag"
            );
        }
    }
}
