//! Slash command parsing and help text for the interactive TUI composer.

use harness_protocol::PermissionMode;

/// Parsed result when a user submits input starting with `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    Help,
    Model(String),
    Mode(PermissionMode),
    New,
    Compact,
    Quit,
    /// Invalid arguments or syntax for a known slash command.
    Usage(String),
    /// Unrecognized slash command name.
    Unknown(String),
}

/// Help summary printed as a `SystemNotice` when the user runs `/help`.
pub const HELP_TEXT: &str = "\
Slash commands:
  /help                           Show available commands and shortcuts
  /model <name>                   Switch active model for subsequent turns
  /mode <plan|ask|auto-edit|yolo> Switch tool permission mode
  /new                            Create and switch to a fresh session
  /compact                        Trigger context compaction
  /quit                           Exit jj-harness

Keyboard shortcuts:
  Enter           Submit prompt or slash command
  Ctrl+C          Cancel active turn (or clear draft when idle)
  Ctrl+Q          Quit jj-harness
  PageUp/PageDown Scroll transcript (or use mouse wheel)
  a / s / d       Allow once / Allow session / Deny (when approval banner is shown)";

/// Parse a composer submission as a slash command if it starts with `/`.
///
/// Returns `None` for ordinary prompt text.
pub fn parse_slash_command(input: &str) -> Option<SlashCommand> {
    let trimmed = input.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or_default().to_ascii_lowercase();
    let arg = parts.next().map(str::trim).unwrap_or("");

    Some(match cmd.as_str() {
        "/help" | "/?" => SlashCommand::Help,
        "/model" => {
            if arg.is_empty() {
                SlashCommand::Usage("Usage: /model <model-name>".to_string())
            } else {
                SlashCommand::Model(arg.to_string())
            }
        }
        "/mode" => {
            if arg.is_empty() {
                SlashCommand::Usage("Usage: /mode <plan|ask|auto-edit|yolo>".to_string())
            } else {
                match arg.parse::<PermissionMode>() {
                    Ok(mode) => SlashCommand::Mode(mode),
                    Err(err) => SlashCommand::Usage(err),
                }
            }
        }
        "/new" => SlashCommand::New,
        "/compact" => SlashCommand::Compact,
        "/quit" | "/exit" | "/q" => SlashCommand::Quit,
        _ => SlashCommand::Unknown(format!(
            "Unknown command '{cmd}'. Type /help for available commands."
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returns_none_for_regular_prompts() {
        assert_eq!(parse_slash_command("explain Cargo.toml"), None);
        assert_eq!(parse_slash_command("   hello world  "), None);
    }

    #[test]
    fn parses_all_supported_slash_commands() {
        assert_eq!(parse_slash_command("/help"), Some(SlashCommand::Help));
        assert_eq!(
            parse_slash_command("/model gemini-2.5-pro"),
            Some(SlashCommand::Model("gemini-2.5-pro".into()))
        );
        assert_eq!(
            parse_slash_command("/mode auto-edit"),
            Some(SlashCommand::Mode(PermissionMode::AutoEdit))
        );
        assert_eq!(
            parse_slash_command("/mode YOLO"),
            Some(SlashCommand::Mode(PermissionMode::Yolo))
        );
        assert_eq!(parse_slash_command("/new"), Some(SlashCommand::New));
        assert_eq!(parse_slash_command("/compact"), Some(SlashCommand::Compact));
        assert_eq!(parse_slash_command("/quit"), Some(SlashCommand::Quit));
        assert_eq!(parse_slash_command("/exit"), Some(SlashCommand::Quit));
    }

    #[test]
    fn reports_usage_and_unknown_commands() {
        assert!(matches!(
            parse_slash_command("/model"),
            Some(SlashCommand::Usage(_))
        ));
        assert!(matches!(
            parse_slash_command("/mode invalid"),
            Some(SlashCommand::Usage(_))
        ));
        assert!(matches!(
            parse_slash_command("/bogus"),
            Some(SlashCommand::Unknown(_))
        ));
    }
}
