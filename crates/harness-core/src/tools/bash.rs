//! Shell execution tool (`bash`) with timeout, cancellation kill, and output truncation.

use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::process::Command;

use crate::tools::{truncate_output, DEFAULT_MAX_OUTPUT_CHARS};
use crate::traits::{Tool, ToolContext, ToolOutput};

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;

#[derive(Debug, Clone)]
pub struct BashTool {
    pub default_timeout_secs: u64,
    pub max_output_chars: usize,
}

impl Default for BashTool {
    fn default() -> Self {
        Self {
            default_timeout_secs: DEFAULT_TIMEOUT_SECS,
            max_output_chars: DEFAULT_MAX_OUTPUT_CHARS,
        }
    }
}

#[derive(Debug, Deserialize)]
struct BashArgs {
    command: String,
    #[serde(default)]
    timeout_secs: Option<u64>,
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        "Execute a shell command in the workspace directory using sh -c, returning exit code, stdout, and stderr."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": "Shell command to execute." },
                "timeout_secs": { "type": "integer", "minimum": 1, "maximum": 600, "description": "Optional timeout in seconds (default 120)." }
            },
            "required": ["command"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn approval_preview(&self, args: &Value) -> String {
        let cmd = args.get("command").and_then(Value::as_str).unwrap_or("?");
        format!("bash: {cmd}")
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput> {
        let parsed: BashArgs = serde_json::from_value(args)?;
        let timeout_secs = parsed
            .timeout_secs
            .unwrap_or(self.default_timeout_secs)
            .clamp(1, MAX_TIMEOUT_SECS);

        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(&parsed.command)
            .current_dir(&ctx.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = cmd.spawn()?;
        let output_fut = child.wait_with_output();

        let output = tokio::select! {
            _ = ctx.cancel.cancelled() => {
                return Ok(ToolOutput::err("command cancelled by user"));
            }
            res = tokio::time::timeout(Duration::from_secs(timeout_secs), output_fut) => {
                match res {
                    Ok(Ok(out)) => out,
                    Ok(Err(e)) => return Ok(ToolOutput::err(format!("command failed to run: {e}"))),
                    Err(_) => return Ok(ToolOutput::err(format!("command timed out after {timeout_secs}s"))),
                }
            }
        };

        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        let mut combined = String::new();
        combined.push_str(&format!("exit_code: {code}\n"));
        if !stdout.is_empty() {
            combined.push_str("--- stdout ---\n");
            combined.push_str(&stdout);
            if !stdout.ends_with('\n') {
                combined.push('\n');
            }
        }
        if !stderr.is_empty() {
            combined.push_str("--- stderr ---\n");
            combined.push_str(&stderr);
            if !stderr.ends_with('\n') {
                combined.push('\n');
            }
        }

        let truncated = truncate_output(&combined, self.max_output_chars);
        if output.status.success() {
            Ok(ToolOutput::ok(truncated))
        } else {
            Ok(ToolOutput::err(truncated))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn bash_captures_stdout_and_exit_status() {
        let dir = tempdir().unwrap();
        let ctx = ToolContext {
            session_id: "s1".into(),
            cwd: dir.path().to_path_buf(),
            cancel: CancellationToken::new(),
        };

        let ok = BashTool::default()
            .execute(&ctx, json!({"command": "echo hello-harness"}))
            .await
            .unwrap();
        assert!(!ok.is_error);
        assert!(ok.content.contains("hello-harness"));

        let fail = BashTool::default()
            .execute(&ctx, json!({"command": "echo oops >&2; exit 7"}))
            .await
            .unwrap();
        assert!(fail.is_error);
        assert!(fail.content.contains("exit_code: 7"));
        assert!(fail.content.contains("oops"));
    }
}
