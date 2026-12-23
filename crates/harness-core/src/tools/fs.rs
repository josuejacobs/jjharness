//! Filesystem tools: `read_file`, `write_file`, and `edit_file`.

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use similar::TextDiff;
use tokio::fs;

use crate::tools::{resolve_path, truncate_output, DEFAULT_MAX_OUTPUT_CHARS};
use crate::traits::{Tool, ToolContext, ToolOutput};

// ---------------------------------------------------------------------------
// read_file
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct ReadFileTool;

#[derive(Debug, Deserialize)]
struct ReadFileArgs {
    path: String,
    #[serde(default)]
    start_line: Option<usize>,
    #[serde(default)]
    end_line: Option<usize>,
}

#[async_trait]
impl Tool for ReadFileTool {
    fn name(&self) -> &str {
        "read_file"
    }

    fn description(&self) -> &str {
        "Read a file from the workspace with 1-indexed line numbers and optional start_line/end_line range."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path to the file within the workspace (relative to workspace cwd or absolute inside cwd)." },
                "start_line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed start line (inclusive)." },
                "end_line": { "type": "integer", "minimum": 1, "description": "Optional 1-indexed end line (inclusive)." }
            },
            "required": ["path"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self) -> bool {
        true
    }

    fn approval_preview(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        format!("read_file {path}")
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput> {
        let parsed: ReadFileArgs = serde_json::from_value(args)?;
        let path = match resolve_path(&ctx.cwd, &parsed.path) {
            Ok(p) => p,
            Err(e) => return Ok(ToolOutput::err(e.to_string())),
        };

        let content = match fs::read_to_string(&path).await {
            Ok(c) => c,
            Err(e) => return Ok(ToolOutput::err(format!("failed to read {}: {e}", path.display()))),
        };

        let lines: Vec<&str> = content.lines().collect();
        let total = lines.len();
        if total == 0 {
            return Ok(ToolOutput::ok(format!("(empty file: {})", path.display())));
        }

        let start = parsed.start_line.unwrap_or(1).max(1);
        let end = parsed.end_line.unwrap_or(total).min(total);
        if start > end || start > total {
            return Ok(ToolOutput::err(format!(
                "invalid line range {start}..={end} for file with {total} lines"
            )));
        }

        let mut rendered = String::new();
        for (idx, line) in lines[(start - 1)..end].iter().enumerate() {
            let line_no = start + idx;
            rendered.push_str(&format!("{line_no:>5} | {line}\n"));
        }

        Ok(ToolOutput::ok(truncate_output(
            &rendered,
            DEFAULT_MAX_OUTPUT_CHARS,
        )))
    }
}

// ---------------------------------------------------------------------------
// write_file
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct WriteFileTool;

#[derive(Debug, Deserialize)]
struct WriteFileArgs {
    path: String,
    content: String,
}

#[async_trait]
impl Tool for WriteFileTool {
    fn name(&self) -> &str {
        "write_file"
    }

    fn description(&self) -> &str {
        "Create or overwrite a file at the given path (creating parent directories as needed)."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Destination file path." },
                "content": { "type": "string", "description": "Full text content to write." }
            },
            "required": ["path", "content"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn approval_preview(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        let len = args
            .get("content")
            .and_then(Value::as_str)
            .map(str::len)
            .unwrap_or(0);
        format!("write_file {path} ({len} bytes)")
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput> {
        let parsed: WriteFileArgs = serde_json::from_value(args)?;
        let path = match resolve_path(&ctx.cwd, &parsed.path) {
            Ok(p) => p,
            Err(e) => return Ok(ToolOutput::err(e.to_string())),
        };

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).await?;
            }
        }

        fs::write(&path, parsed.content.as_bytes()).await?;
        let line_count = parsed.content.lines().count();
        Ok(ToolOutput::ok(format!(
            "wrote {} ({} bytes, {} lines)",
            path.display(),
            parsed.content.len(),
            line_count
        )))
    }
}

// ---------------------------------------------------------------------------
// edit_file
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone)]
pub struct EditFileTool;

#[derive(Debug, Deserialize)]
struct EditFileArgs {
    path: String,
    old_text: String,
    new_text: String,
    #[serde(default)]
    replace_all: bool,
}

#[async_trait]
impl Tool for EditFileTool {
    fn name(&self) -> &str {
        "edit_file"
    }

    fn description(&self) -> &str {
        "Replace exact text in a file. Fails if old_text is not found, or if it matches multiple times unless replace_all is true."
    }

    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Path to the file to edit." },
                "old_text": { "type": "string", "description": "Exact existing text to replace." },
                "new_text": { "type": "string", "description": "Replacement text." },
                "replace_all": { "type": "boolean", "description": "Replace all occurrences instead of requiring a unique match." }
            },
            "required": ["path", "old_text", "new_text"],
            "additionalProperties": false
        })
    }

    fn is_read_only(&self) -> bool {
        false
    }

    fn approval_preview(&self, args: &Value) -> String {
        let path = args.get("path").and_then(Value::as_str).unwrap_or("?");
        format!("edit_file {path}")
    }

    async fn execute(&self, ctx: &ToolContext, args: Value) -> anyhow::Result<ToolOutput> {
        let parsed: EditFileArgs = serde_json::from_value(args)?;
        if parsed.old_text.is_empty() {
            return Ok(ToolOutput::err("old_text must not be empty"));
        }

        let path = match resolve_path(&ctx.cwd, &parsed.path) {
            Ok(p) => p,
            Err(e) => return Ok(ToolOutput::err(e.to_string())),
        };
        let original = match fs::read_to_string(&path).await {
            Ok(c) => c,
            Err(e) => return Ok(ToolOutput::err(format!("failed to read {}: {e}", path.display()))),
        };

        let match_count = original.matches(&parsed.old_text).count();
        if match_count == 0 {
            return Ok(ToolOutput::err(format!(
                "old_text not found in {}",
                path.display()
            )));
        }
        if match_count > 1 && !parsed.replace_all {
            return Ok(ToolOutput::err(format!(
                "old_text matched {match_count} times in {}; provide more context or set replace_all=true",
                path.display()
            )));
        }

        let updated = if parsed.replace_all {
            original.replace(&parsed.old_text, &parsed.new_text)
        } else {
            original.replacen(&parsed.old_text, &parsed.new_text, 1)
        };

        fs::write(&path, updated.as_bytes()).await?;

        let diff = TextDiff::from_lines(&original, &updated);
        let old_hdr = format!("a/{}", parsed.path);
        let new_hdr = format!("b/{}", parsed.path);
        let diff_str = diff.unified_diff().header(&old_hdr, &new_hdr).to_string();

        Ok(ToolOutput::ok(truncate_output(
            &format!(
                "edited {} ({match_count} replacement(s))\n{diff_str}",
                path.display()
            ),
            DEFAULT_MAX_OUTPUT_CHARS,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use tokio_util::sync::CancellationToken;

    fn test_ctx(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            session_id: "s1".into(),
            cwd: dir.to_path_buf(),
            cancel: CancellationToken::new(),
        }
    }

    #[tokio::test]
    async fn write_read_and_edit_round_trip() {
        let dir = tempdir().unwrap();
        let ctx = test_ctx(dir.path());

        let write_res = WriteFileTool
            .execute(
                &ctx,
                json!({"path": "nested/hello.txt", "content": "line one\nline two\nline three\n"}),
            )
            .await
            .unwrap();
        assert!(!write_res.is_error);

        let read_res = ReadFileTool
            .execute(
                &ctx,
                json!({"path": "nested/hello.txt", "start_line": 2, "end_line": 3}),
            )
            .await
            .unwrap();
        assert!(!read_res.is_error);
        assert!(read_res.content.contains("2 | line two"));
        assert!(read_res.content.contains("3 | line three"));
        assert!(!read_res.content.contains("line one"));

        let edit_res = EditFileTool
            .execute(
                &ctx,
                json!({
                    "path": "nested/hello.txt",
                    "old_text": "line two",
                    "new_text": "line TWO"
                }),
            )
            .await
            .unwrap();
        assert!(!edit_res.is_error);
        assert!(edit_res.content.contains("-line two"));
        assert!(edit_res.content.contains("+line TWO"));
    }

    #[tokio::test]
    async fn edit_rejects_ambiguous_match() {
        let dir = tempdir().unwrap();
        let ctx = test_ctx(dir.path());
        fs::write(dir.path().join("dup.txt"), "foo\nfoo\n")
            .await
            .unwrap();

        let res = EditFileTool
            .execute(&ctx, json!({"path": "dup.txt", "old_text": "foo", "new_text": "bar"}))
            .await
            .unwrap();
        assert!(res.is_error);
        assert!(res.content.contains("matched 2 times"));
    }

    #[tokio::test]
    async fn fs_tools_block_paths_outside_workspace() {
        let outside = tempdir().unwrap();
        let workspace = tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").await.unwrap();

        let ctx = test_ctx(workspace.path());

        let read_res = ReadFileTool
            .execute(&ctx, json!({"path": secret.to_string_lossy()}))
            .await
            .unwrap();
        assert!(read_res.is_error);
        assert!(read_res.content.contains("outside workspace"));

        let write_target = outside.path().join("pwned.txt");
        let write_res = WriteFileTool
            .execute(
                &ctx,
                json!({"path": write_target.to_string_lossy(), "content": "nope"}),
            )
            .await
            .unwrap();
        assert!(write_res.is_error);
        assert!(write_res.content.contains("outside workspace"));
        assert!(!write_target.exists());

        let edit_res = EditFileTool
            .execute(
                &ctx,
                json!({
                    "path": secret.to_string_lossy(),
                    "old_text": "top-secret",
                    "new_text": "changed"
                }),
            )
            .await
            .unwrap();
        assert!(edit_res.is_error);
        assert!(edit_res.content.contains("outside workspace"));
        assert_eq!(fs::read_to_string(&secret).await.unwrap(), "top-secret");
    }
}
