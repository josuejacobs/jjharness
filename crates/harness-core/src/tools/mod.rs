//! Built-in workspace tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`)
//! plus shared path resolution and head+tail output truncation helpers.

pub mod bash;
pub mod fs;
pub mod grep;

use std::path::{Path, PathBuf};

use crate::traits::ToolRegistry;

pub use bash::BashTool;
pub use fs::{EditFileTool, ReadFileTool, WriteFileTool};
pub use grep::GrepTool;

/// Default maximum character count retained per tool output before head+tail truncation.
pub const DEFAULT_MAX_OUTPUT_CHARS: usize = 32_000;

/// Build a [`ToolRegistry`] populated with the 5 foundational workspace tools.
pub fn default_tool_registry() -> ToolRegistry {
    let mut reg = ToolRegistry::new();
    reg.register(ReadFileTool)
        .register(WriteFileTool)
        .register(EditFileTool)
        .register(BashTool::default())
        .register(GrepTool::default());
    reg
}

/// Resolve a user/model-supplied path relative to `cwd` if it is not already absolute.
pub fn resolve_path(cwd: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

/// Truncate oversized tool output while preserving both the beginning and the end.
pub fn truncate_output(text: &str, max_chars: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max_chars || max_chars < 64 {
        return text.to_string();
    }

    let head_len = max_chars / 2;
    let tail_len = max_chars.saturating_sub(head_len);
    let omitted = total_chars.saturating_sub(head_len + tail_len);

    let head: String = text.chars().take(head_len).collect();
    let tail: String = text
        .chars()
        .skip(total_chars.saturating_sub(tail_len))
        .collect();

    format!("{head}\n\n... [truncated {omitted} characters] ...\n\n{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_output_preserves_head_and_tail() {
        let input = "a".repeat(200) + &"b".repeat(200);
        let out = truncate_output(&input, 100);
        assert!(out.starts_with(&"a".repeat(50)));
        assert!(out.ends_with(&"b".repeat(50)));
        assert!(out.contains("truncated 300 characters"));
    }

    #[test]
    fn truncate_output_noop_when_under_limit() {
        assert_eq!(truncate_output("hello", 100), "hello");
    }
}
