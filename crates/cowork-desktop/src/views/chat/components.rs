//! Shared visual building blocks for chat composer, feed rows, activity timeline, and notices.

use std::rc::Rc;

use rune::{Cursor, El, Link, LinkPaint, Span, TextStyle, Tx, col, el, icon, rich, row, text};
use rune_kit::{ControlSize, Kit};

use crate::actions::{Action, NavAction};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, EmptyState, Tone};

use super::icons;
use super::model::{ComposerSegment, MentionCatalog, MentionItem, parse_composer_segments};

pub type MentionClickHandler = Rc<dyn Fn(&mut AppState, usize, &mut Tx)>;

/// Canonical display metadata for task, subagent, and workflow-run statuses.
#[derive(Debug)]
pub struct StatusPresentation {
    pub label: String,
    pub tone: Tone,
    pub icon: &'static rune::Icon,
}

/// Maps serialized status values to one label, tone, and icon across desktop surfaces.
pub fn status_presentation(status: &str) -> StatusPresentation {
    let normalized = status.trim().to_ascii_lowercase();
    let (label, tone, icon) = match normalized.as_str() {
        "running" | "in_progress" => ("Running", Tone::Accent, &icons::CIRCLE_DASHED),
        "waiting_for_input" | "waiting" | "needs_input" => {
            ("Waiting for input", Tone::Warning, &icons::MESSAGE_SQUARE)
        }
        "completed" | "done" | "closed" => ("Completed", Tone::Success, &icons::CHECK_CIRCLE),
        "accepted" => ("Accepted", Tone::Success, &icons::CHECK_CIRCLE),
        "failed" | "errored" | "error" => ("Failed", Tone::Danger, &icons::X_CIRCLE),
        "cancelled" | "canceled" => ("Cancelled", Tone::Warning, &icons::STOP_SQUARE),
        "queued" | "pending" => ("Queued", Tone::Neutral, &icons::CLOCK),
        "" | "scheduled" => ("Scheduled", Tone::Neutral, &icons::CLOCK),
        "draft" => ("Draft", Tone::Neutral, &crate::views::shell::icons::INFO),
        _ => {
            return StatusPresentation {
                label: humanize_status(status),
                tone: Tone::Neutral,
                icon: &crate::views::shell::icons::INFO,
            };
        }
    };
    StatusPresentation {
        label: label.to_owned(),
        tone,
        icon,
    }
}

fn humanize_status(status: &str) -> String {
    let words: Vec<String> = status
        .trim()
        .split(|c: char| c == '_' || c == '-' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .map(|word| word.chars().flat_map(char::to_lowercase).collect())
        .collect();
    if words.is_empty() {
        return "Unknown".to_owned();
    }

    let label = words.join(" ");
    let mut chars = label.chars();
    let Some(first) = chars.next() else {
        return "Unknown".to_owned();
    };
    first.to_uppercase().chain(chars).collect()
}

/// Builds inline background/foreground pill `Span`s for recognized `@`/`$`/`/` mentions inside `TextEdit`.
pub fn composer_mention_spans(
    input_text: &str,
    catalog: &MentionCatalog,
    k: &Kit,
    t: &ThemeTokens,
) -> Vec<Span> {
    if catalog.names.is_empty() || !input_text.contains('@') {
        return Vec::new();
    }
    let chip_bg = k.alpha(t.accent, if t.dark { 0.18 } else { 0.12 });
    parse_composer_segments(input_text, catalog)
        .into_iter()
        .filter_map(|seg| match seg {
            ComposerSegment::Mention { start, end, .. } if start < end => Some(
                Span::new(start, end)
                    .bg(chip_bg, 3.5)
                    .color(t.accent)
                    .weight(500.0),
            ),
            _ => None,
        })
        .collect()
}

/// Renders sent user message text with interactive mention pills (`@skill`, `$plugin`, `/path`)
/// and neutral monospace chips for inline `` `code` `` spans.
pub fn mention_rich_text(
    body_text: &str,
    catalog: &MentionCatalog,
    k: &Kit,
    t: &ThemeTokens,
    style: TextStyle,
    matched_items_out: Option<&mut Vec<MentionItem>>,
    on_click: Option<MentionClickHandler>,
) -> El {
    let segments = parse_composer_segments(body_text, catalog);
    let chip_bg = k.alpha(t.accent, if t.dark { 0.18 } else { 0.13 });
    let hover_bg = k.alpha(t.accent, if t.dark { 0.28 } else { 0.20 });
    let inline_code_bg = k.alpha(t.text_base, if t.dark { 0.08 } else { 0.07 });
    let inline_code_size = (style.size - 1.5).max(11.0);

    let mut display_text = String::with_capacity(body_text.len());
    let mut spans: Vec<Span> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut items_for_click: Vec<MentionItem> = Vec::new();

    for seg in segments {
        match seg {
            ComposerSegment::Text { text: chunk, .. } => {
                append_inline_code_text(
                    chunk,
                    &mut display_text,
                    &mut spans,
                    inline_code_bg,
                    inline_code_size,
                );
            }
            ComposerSegment::Mention {
                kind, name, raw, ..
            } => {
                let start = display_text.len();
                display_text.push_str(raw);
                let end = display_text.len();
                if start < end {
                    spans.push(
                        Span::new(start, end)
                            .bg(chip_bg, 4.0)
                            .color(t.accent)
                            .weight(550.0),
                    );
                    if let Some(found) = catalog
                        .items
                        .iter()
                        .find(|m| m.kind == kind && m.name == name)
                    {
                        let idx = items_for_click.len();
                        let help_text = if found.description.is_empty() {
                            found.badge.clone()
                        } else {
                            found.description.clone()
                        };
                        items_for_click.push(found.clone());
                        links.push(
                            Link::new(start..end, format!("mention:{idx}"))
                                .hover(LinkPaint::new().bg(hover_bg).ring(t.accent, 1.0))
                                .help(help_text),
                        );
                    }
                }
            }
        }
    }

    if let Some(out) = matched_items_out {
        *out = items_for_click;
    }

    let mut el_text = rich(display_text, spans)
        .font(style)
        .color(t.text_base)
        .wrap()
        .selectable(true);

    for lnk in links {
        el_text = el_text.link(lnk);
    }

    if let Some(cb) = on_click {
        el_text = el_text.on_link(move |s: &mut AppState, dest, tx| {
            if let Some(raw_idx) = dest.strip_prefix("mention:")
                && let Ok(idx) = raw_idx.parse::<usize>()
            {
                cb(s, idx, tx);
            }
        });
    }

    el_text
}

fn append_inline_code_text(
    chunk: &str,
    out: &mut String,
    spans: &mut Vec<Span>,
    code_bg: rune::Color,
    code_size: f32,
) {
    let mut rest = chunk;
    while let Some(open) = rest.find('`') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('`')
            && close > 0
            && !after_open[..close].contains('\n')
        {
            let start = out.len();
            out.push_str(&after_open[..close]);
            let end = out.len();
            spans.push(
                Span::new(start, end)
                    .mono()
                    .size(code_size)
                    .bg(code_bg, 3.0),
            );
            rest = &after_open[close + 1..];
        } else {
            out.push('`');
            rest = after_open;
        }
    }
    out.push_str(rest);
}

/// Renders the canvas file tag pill shown at the top of structured canvas user prompts.
pub fn canvas_request_pill(k: &Kit, t: &ThemeTokens, filename: &str, spreadsheet: bool) -> El {
    let glyph = if spreadsheet {
        &icons::SPREADSHEET
    } else {
        &icons::FILE_TEXT
    };
    // A soft badge with a file glyph (borderless soft wash, badge metrics).
    row()
        .help(filename.to_owned())
        .items_center()
        .gap(5.0)
        .h(layout::BADGE_HEIGHT + 4.0)
        .px(layout::BADGE_PX)
        .radius(layout::RADIUS_SM)
        .fill(t.fill_soft)
        .child(icon(glyph, 12.0).color(t.text_muted))
        .child(
            text(filename.to_owned())
                .font(k.ty.small_medium)
                .color(t.text_base)
                .max_w(200.0)
                .truncate(),
        )
}

/// The status badge for a serialized task / subagent / workflow-run status: the canonical
/// label, tone and glyph from [`status_presentation`] on a base
/// [`status_badge_with_icon`](base::status_badge_with_icon).
pub fn status_badge_for(k: &Kit, t: &ThemeTokens, status: &str) -> El {
    let p = status_presentation(status);
    base::status_badge_with_icon(k, t, p.label, p.tone, p.icon)
}

/// Renders a quiet centered day label when a conversation crosses calendar days.
pub fn day_separator_row(k: &Kit, t: &ThemeTokens, label: impl rune::IntoTextStr) -> El {
    row()
        .w_full()
        .justify_center()
        .items_center()
        .py(8.0)
        .child(text(label).font(k.ty.text_xsmall).color(t.text_faint))
}

/// Renders the initial pending/working row displayed before the first tool/reasoning/reply item lands.
pub fn working_placeholder_row(t: &ThemeTokens, indicator: El) -> El {
    row()
        .w_full()
        .max_w(768.0)
        .center_y()
        .py(2.0)
        .child(
            row()
                .w(crate::views::base::trace::WORKING_SLOT)
                .child(indicator),
        )
        .child(
            text("Working")
                .font(crate::views::base::trace::trace_font(t))
                .color(t.text_muted),
        )
}

/// Renders empty, hydrating, or disconnected transcript placeholder card (`Empty` in `ChatFeed`).
pub fn empty_feed_state(
    k: &Kit,
    t: &ThemeTokens,
    hydrating: bool,
    disconnected: bool,
    reconnecting: bool,
) -> El {
    let (title, description, glyph) = if hydrating {
        (
            "Loading chat",
            "Restoring messages and reconnecting the session.",
            &icons::CIRCLE_DASHED,
        )
    } else if disconnected {
        if reconnecting {
            (
                "Reconnecting",
                "Reconnecting automatically. Your draft is safe.",
                &icons::CIRCLE_DASHED,
            )
        } else {
            (
                "Disconnected",
                "Send a message or use Reconnect to continue.",
                &icons::MESSAGE_SQUARE,
            )
        }
    } else {
        (
            "No messages yet",
            "Send a message to start.",
            &icons::MESSAGE_SQUARE,
        )
    };

    col().w_full().min_h(288.0).center().child(
        EmptyState::new(title)
            .icon(glyph)
            .subtitle(description)
            .build(k, t),
    )
}

/// Renders the transcript-only notice shown above read-only imported/forked histories.
pub fn transcript_only_banner(k: &Kit, t: &ThemeTokens) -> El {
    base::Callout::new("Transcript view")
        .icon(&icons::ALERT)
        .description("Sending a message will continue in a new chat.")
        .inline()
        .build(k, t)
}

/// Bottom replacement bar when a thread belongs to an active background task.
pub fn locked_task_bar(k: &Kit, t: &ThemeTokens, task_id: String, task_title: String) -> El {
    notice_bar(
        t,
        base::Callout::new("This chat is locked while its task is active.")
            .icon(&icons::LOCK)
            .description(task_title)
            .action(
                base::primary_button("Open task")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        s.dispatch_tx(Action::Navigate(NavAction::OpenTask(task_id.clone())), tx);
                    })
                    .build(k),
            )
            .inline()
            .soft()
            .build(k, t),
    )
}

/// Bottom read-only bar rendered when a thread is archived/locked for viewing only.
pub fn read_only_notice_bar(
    k: &Kit,
    t: &ThemeTokens,
    title: &str,
    detail: &str,
    action_btn: Option<El>,
) -> El {
    let mut callout = base::Callout::new(title)
        .icon(&icons::LOCK)
        .description(detail)
        .inline()
        .soft();
    if let Some(btn) = action_btn {
        callout = callout.action(btn);
    }
    notice_bar(t, callout.build(k, t))
}

/// The band under the feed that holds a bottom notice in place of the composer: panel fill, a
/// hairline on top, the notice centred at the feed's reading width.
fn notice_bar(t: &ThemeTokens, notice: El) -> El {
    col()
        .w_full()
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
        .fill(t.panel_bg)
        .px(16.0)
        .py(12.0)
        .child(el().w_full().max_w(768.0).child(notice))
}

/// Floating pill shown when the user scrolls away from the bottom of the transcript.
pub fn scroll_to_latest_pill(
    k: &Kit,
    t: &ThemeTokens,
    unseen_count: usize,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = if unseen_count > 0 {
        format!(
            "{unseen_count} new {}",
            if unseen_count == 1 {
                "update"
            } else {
                "updates"
            }
        )
    } else {
        "Scroll to bottom".to_string()
    };

    let mut pill = row()
        .key("jump-to-latest-pill")
        .role("button")
        .label(label.clone())
        .focusable(true)
        .hit()
        .items_center()
        .gap(6.0)
        .px(12.0)
        .py(5.0)
        .radius(layout::RADIUS_PILL)
        .fill(t.popover_bg)
        .hover(t.hover)
        .press(rune_kit::press_over(t.hover, t.pressed))
        .hover_motion(rune::Anim::INSTANT, rune::Anim::INSTANT)
        .cursor(Cursor::Pointer)
        .on_press(on_press)
        .child(
            icon(&icons::ARROW_DOWN, 14.0)
                .color(t.text_base)
                .cursor(Cursor::Pointer)
                .a11y_hidden(),
        )
        .child(
            text(label)
                .font(k.ty.text_xsmall_medium)
                .color(t.text_base)
                .selectable(false)
                .cursor(Cursor::Pointer)
                .a11y_hidden(),
        );
    #[cfg(target_os = "windows")]
    {
        // Rune cuts Win32 `SetWindowRgn` holes along the pill's layout rect, which hides outer
        // `box_shadow` layers when the pill floats over an inline WebView2. Render the zero-blur
        // ring as an inset border so the pill edge stays visible over embeds.
        for s in k.shadow_layers(&k.elevation.floating) {
            if s.blur == 0.0 && s.spread > 0.0 {
                pill = pill.border(s.spread.max(1.0), s.color);
            } else {
                pill = pill.box_shadow(s);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        pill = k.elevate(pill, &k.elevation.floating);
    }
    if k.motion.control != rune::Spring::NONE {
        pill = pill.press_scale(0.975).scale_motion(k.motion.control);
    }
    pill
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SkillSummary;
    use crate::theme;
    use crate::views::chat::model::build_mention_catalog;

    #[test]
    fn status_presentation_unifies_aliases_and_humanizes_unknown_statuses() {
        let cases = [
            ("in_progress", "Running", Tone::Accent, "chat-circle-dashed"),
            (
                "waiting_for_input",
                "Waiting for input",
                Tone::Warning,
                "chat-message-square",
            ),
            ("done", "Completed", Tone::Success, "chat-check-circle"),
            ("error", "Failed", Tone::Danger, "chat-x-circle"),
            ("canceled", "Cancelled", Tone::Warning, "chat-stop-square"),
            ("pending", "Queued", Tone::Neutral, "chat-clock"),
        ];
        for (raw, label, tone, icon_name) in cases {
            let status = status_presentation(raw);
            assert_eq!(status.label, label, "label for {raw}");
            assert_eq!(status.tone, tone, "tone for {raw}");
            assert_eq!(status.icon.name, icon_name, "icon for {raw}");
        }

        let unknown = status_presentation("awaiting_final_review");
        assert_eq!(unknown.label, "Awaiting final review");
        assert_eq!(unknown.tone, Tone::Neutral);
        assert_eq!(unknown.icon.name, "cowork-info");
    }

    #[test]
    fn composer_mention_spans_highlight_known_tokens_only() {
        let catalog = build_mention_catalog(
            &[SkillSummary {
                name: "review".to_string(),
                description: "Review code".to_string(),
                scope: "project".to_string(),
                enabled: true,
                ..Default::default()
            }],
            &[],
        );
        let (k, t) = theme::build_kit(false, false, false);
        let spans = composer_mention_spans("Run @review and @unknown", &catalog, &k, &t);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start, 4);
        assert_eq!(spans[0].end, 11);
    }

    #[test]
    fn scroll_to_latest_pill_blocks_ibeam_cursor_and_fires_press() {
        use rune::{Env, Runtime};

        let mut s = AppState::default();
        s.chat_ui.mark_jumped_to_latest("pill-test", 10);
        s.chat_ui
            .update_scroll_state("pill-test", Some(false), None, 10);
        let view = |state: &AppState, _cx: &mut rune::Cx<AppState>| -> El {
            let (k, t) = theme::build_kit(false, false, false);
            let mut root = col().w_full().h_full().child(
                text("Selectable table cell text underneath the floating pill.")
                    .w_full()
                    .h_full()
                    .selectable(true),
            );
            if let Some(unseen) = state.chat_ui.feed_scroll("pill-test").jump_count(12) {
                root = root.child(
                    row()
                        .key("wrap")
                        .pin(Some(0.0), None, Some(0.0), Some(8.0))
                        .justify_center()
                        .transition(rune::Transition::none())
                        .child(scroll_to_latest_pill(&k, &t, unseen, |st, _tx| {
                            st.chat_ui.mark_jumped_to_latest("pill-test", 12);
                        })),
                );
            }
            root
        };
        let mut rt = Runtime::new(s, view, (420.0, 80.0), Env::new(false, 2.0));
        rt.frame(0.0);
        let ([left, top, w, h], _) = rt.presented("jump-to-latest-pill").unwrap();
        let tree = rt.accessibility_json().to_string();
        assert!(
            tree.contains("2 new updates"),
            "unexpected a11y tree: {tree}"
        );

        // Outside the pill the underlying text shows I-beam.
        rt.pointer_move(10.0, 10.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.cursor(), Cursor::Text);

        // Pointer across the pill (including label region) must stay Pointer, not leak I-beam.
        for frac in [0.2, 0.5, 0.8] {
            rt.pointer_move(left + w * frac, top + h * 0.5);
            rt.frame(1.0 / 60.0);
            assert_eq!(rt.cursor(), Cursor::Pointer, "frac={frac}");
        }

        // Pressing dismisses immediately and removes the pill cleanly.
        let (cx, cy) = (left + w * 0.5, top + h * 0.5);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.chat_ui.feed_scroll("pill-test").jump_count(12),
            None
        );
        assert!(rt.presented("jump-to-latest-pill").is_none());

        // Zero unseen count renders "Scroll to bottom".
        let view_zero = |_: &AppState, _cx: &mut rune::Cx<AppState>| -> El {
            let (k, t) = theme::build_kit(false, false, false);
            scroll_to_latest_pill(&k, &t, 0, |_, _| {})
        };
        let mut rt_zero = Runtime::new(
            AppState::default(),
            view_zero,
            (320.0, 60.0),
            Env::new(false, 2.0),
        );
        rt_zero.frame(0.0);
        assert!(
            rt_zero
                .accessibility_json()
                .to_string()
                .contains("Scroll to bottom")
        );
    }
}
