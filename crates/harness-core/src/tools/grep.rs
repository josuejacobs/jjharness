//! Workspace search tool (`grep`) honoring `.gitignore` via the `ignore` crate.

use async_trait::async_trait;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::tools::{resolve_path, truncate_output, DEFAULT_MAX_OUTPUT_CHARS};
use crate::traits::{Tool, ToolContext, ToolOutput};

const DEFAULT_MAX_MATCHES: usize = 200;

#[derive(Debug, Clone)]
pub struct GrepTool {
    pub default_max_matches: usize,
}

impl Default for GrepTool {
    fn default() -> Self {
        Self {
            default_max_matches: DEFAULT_MAX_MATCHES,
        }
    }
}

#[derive(Debug, Deserialize)]
struct GrepArgs {
    pattern: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    max_matches: Option<usize>,
}

#[async_trait]
impl Tool for GrepTool {
    fn name(&self) -> &str {
        "grep"
    }

    fn description(&self) -> &str {
        "Search files recursively for a regex pattern while respecting .gitignore. Returns matching file paths, line numbers, and lines."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string", "description": "Regular expression pattern to search for." },
                "path": { "type": "string", "description": "Optional file or subdirectory to scope the search." },
                "case_insensitive": { "type": "boolean", "description": "Case-insensitive matching." },
                "max_matches": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Maximum matches to return (default 200)." }
            },
            "required": ["pattern"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn approval_preview(&self, args: &Value) -> String {
        let pat = args.get("pattern").and_then(Value::as_str).unwrap_or("?");
        format!("grep '{pat}'")
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput> {
        let parsed: GrepArgs = serde_json::from_value(args)?;
        let cwd = match std::fs::canonicalize(&ctx.cwd) {
            Ok(p) => p,
            Err(e) => {
                return Ok(ToolOutput::err(format!(
                    "failed to resolve workspace root {}: {e}",
                    ctx.cwd.display()
                )))
            }
        };
        let search_root = match parsed.path {
            Some(ref rel) => match resolve_path(&cwd, rel) {
                Ok(p) => p,
                Err(e) => return Ok(ToolOutput::err(e.to_string())),
            },
            None => cwd.clone(),
        };
        let max_matches = parsed
            .max_matches
            .unwrap_or(self.default_max_matches)
            .clamp(1, 1000);

        let regex = match RegexBuilder::new(&parsed.pattern)
            .case_insensitive(parsed.case_insensitive)
            .build()
        {
            Ok(r) => r,
            Err(e) => return Ok(ToolOutput::err(format!("invalid regex '{}': {e}", parsed.pattern))),
        };

        let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
            let mut out = String::new();
            let mut count = 0usize;
            let mut truncated_hits = false;

            let walker = WalkBuilder::new(&search_root)
                .hidden(true)
                .follow_links(false)
                .git_ignore(true)
                .git_global(true)
                .git_exclude(true)
                .build();

            for entry in walker.flatten() {
                if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                    continue;
                }
                let path = entry.path();
                let Ok(bytes) = std::fs::read(path) else {
                    continue;
                };
                // Skip binary files containing NUL bytes.
                if bytes.iter().take(4096).any(|&b| b == 0) {
                    continue;
                }
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };

                let display_path = path
                    .strip_prefix(&cwd)
                    .unwrap_or(path)
                    .display()
                    .to_string();

                for (idx, line) in text.lines().enumerate() {
                    if regex.is_match(line) {
                        count += 1;
                        out.push_str(&format!("{display_path}:{}: {line}\n", idx + 1));
                        if count >= max_matches {
                            truncated_hits = true;
                            break;
                        }
                    }
                }
                if truncated_hits {
                    break;
                }
            }

            if count == 0 {
                Ok("no matches found".to_string())
            } else {
                if truncated_hits {
                    out.push_str(&format!("\n... [stopped after {max_matches} matches] ...\n"));
                }
                Ok(truncate_output(&out, DEFAULT_MAX_OUTPUT_CHARS))
            }
        })
        .await??;

        Ok(ToolOutput::ok(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn grep_finds_matching_lines() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("alpha.rs"), "fn hello() {}\nfn world() {}\n").unwrap();
        std::fs::write(dir.path().join("beta.rs"), "const HELLO: &str = \"hi\";\n").unwrap();

        let ctx = ToolContext {
            session_id: "s1".into(),
            cwd: dir.path().to_path_buf(),
            cancel: CancellationToken::new(),
        };

        let res = GrepTool::default()
            .execute(&ctx, json!({"pattern": "hello", "case_insensitive": true}))
            .await
            .unwrap();
        assert!(!res.is_error);
        assert!(res.content.contains("alpha.rs:1:"));
        assert!(res.content.contains("beta.rs:1:"));
    }

    #[tokio::test]
    async fn grep_blocks_paths_outside_workspace() {
        let outside = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "needle_secret\n").unwrap();

        let ctx = ToolContext {
            session_id: "s1".into(),
            cwd: workspace.path().to_path_buf(),
            cancel: CancellationToken::new(),
        };

        let res = GrepTool::default()
            .execute(
                &ctx,
                json!({
                    "pattern": "needle_secret",
                    "path": outside.path().to_string_lossy()
                }),
            )
            .await
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("outside workspace"));
    }
}
