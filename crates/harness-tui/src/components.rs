//! Declarative `iocraft` UI components for `harness-tui`.

use harness_protocol::{PermissionMode, TokenUsage};
use iocraft::prelude::*;

use crate::state::{
    format_tokens, preview_tool_output, PendingApproval, ToolCallView, ToolStatus, TranscriptItem,
};

// ---------------------------------------------------------------------------
// HeaderBar
// ---------------------------------------------------------------------------

#[derive(Default, Props)]
pub struct HeaderBarProps {
    pub workspace: String,
    pub model: String,
    pub mode: PermissionMode,
    pub session_short_id: String,
}

#[component]
pub fn HeaderBar(props: &HeaderBarProps) -> impl Into<AnyElement<'static>> {
    let mode_color = match props.mode {
        PermissionMode::Plan => Color::Cyan,
        PermissionMode::Ask => Color::Yellow,
        PermissionMode::AutoEdit => Color::Green,
        PermissionMode::Yolo => Color::Red,
    };

    element! {
        View(
            width: 100pct,
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            padding_left: 1,
            padding_right: 1,
            border_style: BorderStyle::Single,
            border_edges: Edges::Bottom,
            border_color: Color::DarkGrey,
        ) {
            View(flex_direction: FlexDirection::Row, gap: 2) {
                Text(content: "jj-harness", color: Color::Cyan, weight: Weight::Bold)
                Text(content: props.workspace.clone(), color: Color::Grey)
            }
            View(flex_direction: FlexDirection::Row, gap: 2) {
                Text(content: format!("model: {}", props.model), color: Color::White)
                Text(content: format!("mode: {}", props.mode), color: mode_color, weight: Weight::Bold)
                Text(content: format!("#{}", props.session_short_id), color: Color::DarkGrey)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ToolCallCard
// ---------------------------------------------------------------------------

#[derive(Props)]
pub struct ToolCallCardProps {
    #[iocraft(required)]
    pub call: ToolCallView,
}

#[component]
pub fn ToolCallCard(props: &ToolCallCardProps) -> impl Into<AnyElement<'static>> {
    let call = &props.call;
    let (status_color, border_color) = match call.status {
        ToolStatus::Running => (Color::Cyan, Color::DarkCyan),
        ToolStatus::AwaitingApproval => (Color::Yellow, Color::Yellow),
        ToolStatus::Done => (Color::Green, Color::DarkGrey),
        ToolStatus::Error => (Color::Red, Color::DarkRed),
    };
    let preview = preview_tool_output(&call.output);

    element! {
        View(
            width: 100pct,
            flex_direction: FlexDirection::Column,
            border_style: BorderStyle::Round,
            border_color: border_color,
            padding_left: 1,
            padding_right: 1,
        ) {
            View(
                width: 100pct,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                gap: 1,
            ) {
                View(flex_direction: FlexDirection::Row, gap: 1, flex_shrink: 1.0) {
                    Text(content: call.name.clone(), color: Color::White, weight: Weight::Bold)
                    Text(content: call.args_summary.clone(), color: Color::Grey, wrap: TextWrap::Wrap)
                }
                Text(
                    content: format!("[{}]", call.status.badge()),
                    color: status_color,
                    weight: Weight::Bold,
                )
            }
            #(if !preview.is_empty() {
                Some(element! {
                    View(padding_top: 1) {
                        Text(content: preview, color: Color::DarkGrey, wrap: TextWrap::Wrap)
                    }
                })
            } else {
                None
            })
        }
    }
}

// ---------------------------------------------------------------------------
// TranscriptView
// ---------------------------------------------------------------------------

#[derive(Default, Props)]
pub struct TranscriptViewProps {
    pub items: Vec<TranscriptItem>,
    pub streaming_text: String,
    pub streaming_reasoning: String,
    pub show_reasoning: bool,
    pub turn_running: bool,
    pub scroll_handle: Option<Ref<ScrollViewHandle>>,
}

#[component]
pub fn TranscriptView(props: &mut TranscriptViewProps) -> impl Into<AnyElement<'static>> {
    let is_empty = props.items.is_empty()
        && props.streaming_text.is_empty()
        && props.streaming_reasoning.is_empty()
        && !props.turn_running;

    let rendered_items: Vec<AnyElement<'static>> = props
        .items
        .iter()
        .enumerate()
        .map(|(idx, item)| match item {
            TranscriptItem::UserMessage { text } => element! {
                View(key: idx, flex_direction: FlexDirection::Column, width: 100pct) {
                    Text(content: "You", color: Color::Blue, weight: Weight::Bold)
                    Text(content: text.clone(), color: Color::White, wrap: TextWrap::Wrap)
                }
            }
            .into_any(),
            TranscriptItem::AssistantMessage { text, reasoning } => {
                let reasoning_view = if props.show_reasoning {
                    reasoning.as_ref().map(|r| {
                        element! {
                            Text(
                                content: format!("[thinking] {r}"),
                                color: Color::DarkGrey,
                                italic: true,
                                wrap: TextWrap::Wrap,
                            )
                        }
                    })
                } else {
                    None
                };

                element! {
                    View(key: idx, flex_direction: FlexDirection::Column, width: 100pct) {
                        Text(content: "Assistant", color: Color::Green, weight: Weight::Bold)
                        #(reasoning_view)
                        #(if !text.is_empty() {
                            Some(element! {
                                Text(content: text.clone(), color: Color::White, wrap: TextWrap::Wrap)
                            })
                        } else {
                            None
                        })
                    }
                }
                .into_any()
            }
            TranscriptItem::ToolCall(call) => element! {
                View(key: idx, width: 100pct) {
                    ToolCallCard(call: call.clone())
                }
            }
            .into_any(),
            TranscriptItem::SystemNotice { text } => element! {
                View(key: idx, width: 100pct) {
                    Text(content: text.clone(), color: Color::DarkYellow, wrap: TextWrap::Wrap)
                }
            }
            .into_any(),
            TranscriptItem::ErrorNotice { text } => element! {
                View(key: idx, width: 100pct) {
                    Text(
                        content: format!("Error: {text}"),
                        color: Color::Red,
                        weight: Weight::Bold,
                        wrap: TextWrap::Wrap,
                    )
                }
            }
            .into_any(),
        })
        .collect();

    let has_streaming = !props.streaming_text.is_empty()
        || (props.show_reasoning && !props.streaming_reasoning.is_empty())
        || props.turn_running;

    let streaming_section = if has_streaming {
        let reasoning_block = if props.show_reasoning && !props.streaming_reasoning.is_empty() {
            Some(element! {
                Text(
                    content: format!("[thinking] {}", props.streaming_reasoning),
                    color: Color::DarkGrey,
                    italic: true,
                    wrap: TextWrap::Wrap,
                )
            })
        } else {
            None
        };

        let body_block = if !props.streaming_text.is_empty() {
            Some(element! {
                Text(
                    content: props.streaming_text.clone(),
                    color: Color::White,
                    wrap: TextWrap::Wrap,
                )
            })
        } else if props.turn_running && reasoning_block.is_none() {
            Some(element! {
                Text(content: "Thinking...", color: Color::DarkGrey, italic: true)
            })
        } else {
            None
        };

        Some(element! {
            View(flex_direction: FlexDirection::Column, width: 100pct) {
                Text(content: "Assistant", color: Color::Green, weight: Weight::Bold)
                #(reasoning_block)
                #(body_block)
            }
        })
    } else {
        None
    };

    element! {
        View(
            width: 100pct,
            flex_grow: 1.0,
            flex_basis: FlexBasis::Length(0),
            min_height: 1,
            overflow: Overflow::Hidden,
        ) {
            ScrollView(
                auto_scroll: true,
                keyboard_scroll: Some(false),
                handle: props.scroll_handle,
            ) {
                View(
                    width: 100pct,
                    flex_direction: FlexDirection::Column,
                    padding_left: 1,
                    padding_right: 1,
                    padding_top: 1,
                    padding_bottom: 1,
                    gap: 1,
                ) {
                    #(if is_empty {
                        Some(element! {
                            View(flex_direction: FlexDirection::Column) {
                                Text(
                                    content: "Ready. Type a prompt below or run /help for commands.",
                                    color: Color::DarkGrey,
                                )
                            }
                        })
                    } else {
                        None
                    })
                    #(rendered_items)
                    #(streaming_section)
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// ApprovalBanner
// ---------------------------------------------------------------------------

#[derive(Props)]
pub struct ApprovalBannerProps {
    #[iocraft(required)]
    pub approval: PendingApproval,
}

#[component]
pub fn ApprovalBanner(props: &ApprovalBannerProps) -> impl Into<AnyElement<'static>> {
    let approval = &props.approval;

    element! {
        View(
            width: 100pct,
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            border_style: BorderStyle::Round,
            border_color: Color::Yellow,
            padding_left: 1,
            padding_right: 1,
            margin_left: 1,
            margin_right: 1,
        ) {
            Text(
                content: format!("Approval Required ({})", approval.tool),
                color: Color::Yellow,
                weight: Weight::Bold,
            )
            Text(content: approval.preview.clone(), color: Color::White, wrap: TextWrap::Wrap)
            View(flex_direction: FlexDirection::Row, gap: 3, padding_top: 1) {
                Text(content: "[a] Allow once", color: Color::Green, weight: Weight::Bold)
                Text(content: "[s] Allow for session", color: Color::Cyan, weight: Weight::Bold)
                Text(content: "[d] Deny", color: Color::Red, weight: Weight::Bold)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Composer
// ---------------------------------------------------------------------------

#[derive(Default, Props)]
pub struct ComposerProps {
    pub value: String,
    pub has_focus: bool,
    pub disabled_hint: Option<String>,
    pub on_change: HandlerMut<'static, String>,
}

#[component]
pub fn Composer(props: &mut ComposerProps) -> impl Into<AnyElement<'static>> {
    let border_color = if props.has_focus {
        Color::Cyan
    } else {
        Color::DarkGrey
    };

    element! {
        View(
            width: 100pct,
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Row,
            border_style: BorderStyle::Round,
            border_color: border_color,
            padding_left: 1,
            padding_right: 1,
            gap: 1,
        ) {
            Text(content: ">", color: Color::Cyan, weight: Weight::Bold)
            View(flex_grow: 1.0, height: 1) {
                #(if let Some(ref hint) = props.disabled_hint {
                    element! {
                        Text(content: hint.clone(), color: Color::DarkGrey, italic: true)
                    }.into_any()
                } else {
                    element! {
                        TextInput(
                            has_focus: props.has_focus,
                            value: props.value.clone(),
                            on_change: props.on_change.take(),
                            multiline: false,
                            color: Color::White,
                            cursor_color: Color::Cyan,
                        )
                    }.into_any()
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// StatusBar
// ---------------------------------------------------------------------------

#[derive(Default, Props)]
pub struct StatusBarProps {
    pub turn_running: bool,
    pub awaiting_approval: bool,
    pub usage: TokenUsage,
}

#[component]
pub fn StatusBar(props: &StatusBarProps) -> impl Into<AnyElement<'static>> {
    let (status_label, status_color) = if props.awaiting_approval {
        ("awaiting approval", Color::Yellow)
    } else if props.turn_running {
        ("running...", Color::Cyan)
    } else {
        ("ready", Color::Green)
    };

    let token_str = if props.usage.cache_read_tokens > 0 {
        format!(
            "tokens: {} in / {} out ({} cached)",
            format_tokens(props.usage.input_tokens),
            format_tokens(props.usage.output_tokens),
            format_tokens(props.usage.cache_read_tokens)
        )
    } else {
        format!(
            "tokens: {} in / {} out",
            format_tokens(props.usage.input_tokens),
            format_tokens(props.usage.output_tokens)
        )
    };

    let hints = if props.awaiting_approval {
        "a once | s session | d deny | Ctrl+C cancel | Ctrl+Q quit"
    } else if props.turn_running {
        "PgUp/PgDn scroll | Ctrl+C cancel | Ctrl+Q quit"
    } else {
        "Enter send | /help commands | PgUp/PgDn scroll | Ctrl+Q quit"
    };

    element! {
        View(
            width: 100pct,
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Row,
            justify_content: JustifyContent::SpaceBetween,
            padding_left: 1,
            padding_right: 1,
        ) {
            View(flex_direction: FlexDirection::Row, gap: 2) {
                Text(content: status_label, color: status_color, weight: Weight::Bold)
                Text(content: token_str, color: Color::Grey)
            }
            Text(content: hints, color: Color::DarkGrey)
        }
    }
}
