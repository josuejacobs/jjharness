//! Built-in workspace tools (`read_file`, `write_file`, `edit_file`, `bash`, `grep`)
//! plus shared path resolution and head+tail output truncation helpers.

pub mod bash;
pub mod fs;
pub mod grep;

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context};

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

/// Resolve a user/model-supplied path and verify it stays strictly within `cwd`.
///
/// Resolves existing path components and symlinks step-by-step so that:
/// - `..` traversals, absolute paths outside `cwd`, sibling prefix collisions
///   (`/tmp/app` vs `/tmp/app2`), symlinks pointing outside `cwd`, and dangling
///   symlinks are all rejected.
/// - Non-existent target files/subdirectories inside `cwd` (for `write_file`)
///   are allowed once their existing ancestors are verified inside `cwd`.
pub fn resolve_path(cwd: &Path, raw: &str) -> anyhow::Result<PathBuf> {
    if raw.contains('\0') {
        bail!("invalid path: contains NUL byte");
    }

    let canonical_cwd = std::fs::canonicalize(cwd)
        .with_context(|| format!("failed to resolve workspace root '{}'", cwd.display()))?;

    let candidate = {
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            canonical_cwd.join(p)
        }
    };

    let mut cur = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Prefix(prefix) => cur.push(prefix.as_os_str()),
            Component::RootDir => cur.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                cur.pop();
            }
            Component::Normal(seg) => {
                cur.push(seg);
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            cur = std::fs::canonicalize(&cur).with_context(|| {
                                format!("refusing to follow dangling or inaccessible symlink '{raw}'")
                            })?;
                        } else if let Ok(canon) = std::fs::canonicalize(&cur) {
                            cur = canon;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(e)
                            .with_context(|| format!("failed to inspect path component in '{raw}'"));
                    }
                }
            }
        }
    }

    if !cur.starts_with(&canonical_cwd) {
        bail!(
            "path '{raw}' resolves outside workspace root '{}'",
            canonical_cwd.display()
        );
    }

    Ok(cur)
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

    #[test]
    fn resolve_path_allows_paths_inside_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let canonical_root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(dir.path().join("existing.txt"), "ok").unwrap();

        let existing = resolve_path(dir.path(), "existing.txt").unwrap();
        assert_eq!(existing, canonical_root.join("existing.txt"));

        let nested_new = resolve_path(dir.path(), "nested/sub/new.txt").unwrap();
        assert_eq!(nested_new, canonical_root.join("nested/sub/new.txt"));

        let abs_inside =
            resolve_path(dir.path(), &dir.path().join("existing.txt").to_string_lossy()).unwrap();
        assert_eq!(abs_inside, canonical_root.join("existing.txt"));

        let normalized = resolve_path(dir.path(), "newdir/../existing.txt").unwrap();
        assert_eq!(normalized, canonical_root.join("existing.txt"));
    }

    #[test]
    fn resolve_path_blocks_traversal_and_absolute_escapes() {
        let parent = tempfile::tempdir().unwrap();
        let ws = parent.path().join("app");
        let sibling = parent.path().join("app2");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(sibling.join("secret.txt"), "nope").unwrap();

        assert!(resolve_path(&ws, "../app2/secret.txt").is_err());
        assert!(resolve_path(&ws, "..").is_err());
        assert!(resolve_path(&ws, "/etc/passwd").is_err());
        assert!(resolve_path(&ws, &sibling.join("secret.txt").to_string_lossy()).is_err());
        assert!(resolve_path(&ws, "bad\0path").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_path_blocks_symlink_escapes_and_dangling_links() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.txt");
        std::fs::write(&outside_file, "secret").unwrap();

        // Symlink to outside file
        symlink(&outside_file, ws.path().join("link_file")).unwrap();
        assert!(resolve_path(ws.path(), "link_file").is_err());

        // Symlink to outside directory (both existing and non-existent targets inside it)
        symlink(outside.path(), ws.path().join("link_dir")).unwrap();
        assert!(resolve_path(ws.path(), "link_dir/secret.txt").is_err());
        assert!(resolve_path(ws.path(), "link_dir/new_file.txt").is_err());
        assert!(resolve_path(ws.path(), "nonexistent/../link_dir/new_file.txt").is_err());

        // Dangling symlink pointing outside
        symlink(outside.path().join("does_not_exist"), ws.path().join("dangling")).unwrap();
        assert!(resolve_path(ws.path(), "dangling").is_err());

        // Symlink staying inside workspace should still be allowed
        let inside_file = ws.path().join("real.txt");
        std::fs::write(&inside_file, "ok").unwrap();
        symlink(&inside_file, ws.path().join("inside_link")).unwrap();
        let resolved = resolve_path(ws.path(), "inside_link").unwrap();
        assert_eq!(resolved, std::fs::canonicalize(&inside_file).unwrap());
    }
}
