//! Single-row feed items (`User`, `Assistant`, `Error`, `Log`, `System`, `Todos`)
//! and feed-level citation / mention popovers.

use std::borrow::Cow;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cowork_protocol::TurnAttachmentInputPart;
use rune::{
    Cursor, El, ImageCache, Link, LinkPaint, Span, TextStyle, Tx, col, el, icon, rich, row, spacer,
    text,
};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, Placement, scrim};

use crate::actions::{Action, ChatAction, ShellAction};
use crate::state::{AppState, FeedItem, FeedMessageRole, HIDDEN_RETRY_TURN_PROMPT, TodoItemView};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, Tone, secondary_button, status_badge};

use super::attachments::user_attachment_group;
use super::components::{canvas_request_pill, mention_rich_text};
use super::icons;
use super::markdown::{
    MarkdownHooks, citation_sources_trigger, desktop_markdown, is_allowed_external_url,
};
use super::model::{
    MentionCatalog, MentionItem, build_visible_user_message, format_agent_run_message_text,
    format_source_display, truncate_text,
};
use super::state::{CitationPopoverState, CitationSource, MentionPopoverState, ToolSourceEntry};

const MAX_COLLAPSED_ERROR_CHARS: usize = 240;

/// Shared context passed from `ChatFeed` to individual row builders so catalogs and
/// expiration timestamps are computed once per render pass.
pub struct FeedRowContext<'a> {
    pub workspace_id: Option<&'a str>,
    pub workspace_path: Option<&'a str>,
    pub catalog: &'a MentionCatalog,
    pub external_cache: Option<Arc<ImageCache>>,
    pub is_agent_viewer: bool,
    pub copied_key: Option<&'a str>,
    /// An assistant note with an activity group right after it. It reads as a line of prose
    /// between trace groups, so it carries no copy bar and reserves no space for one.
    pub interim_note: bool,
    /// Tool and MCP calls executed during this assistant message's turn.
    pub turn_tools: &'a [ToolSourceEntry],
}

/// Converts protocol citation sources into the compact format consumed by `markdown.rs`.
pub(super) fn to_chat_citations(sources: &[crate::state::CitationSource]) -> Vec<CitationSource> {
    sources
        .iter()
        .map(|src| CitationSource {
            url: src.url.clone(),
            title: src
                .title
                .clone()
                .or_else(|| src.label.clone())
                .or_else(|| src.domain.clone()),
            domain: src.domain.clone(),
        })
        .collect()
}

/// Renders one standalone `FeedItem` row (`Message`, `Error`, `Log`, `System`, or `Todos`).
pub fn build_feed_row(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &FeedRowContext<'_>,
) -> El {
    match item {
        FeedItem::Message {
            id,
            role: FeedMessageRole::User,
            content,
            attachments,
            streaming,
            ..
        } => {
            let row_el = build_user_message_row(k, t, id, content, attachments, ctx);
            wrap_row_growth(row_el, *streaming)
        }
        FeedItem::Message {
            id,
            role: FeedMessageRole::Assistant,
            content,
            citations,
            streaming,
            ..
        } => {
            let row_el =
                build_assistant_message_row(s, k, t, id, content, citations, *streaming, ctx);
            wrap_row_growth(row_el, *streaming)
        }
        FeedItem::Message {
            id,
            role: FeedMessageRole::System,
            content,
            ..
        } => build_diagnostic_row(k, t, id, "system", content, false).arrives_whole(),
        FeedItem::Error {
            id, message, code, ..
        } => build_error_row(s, k, t, id, message, code.as_deref(), ctx).arrives_whole(),
        FeedItem::Log {
            id, level, message, ..
        } => build_diagnostic_row(k, t, id, level, message, true).arrives_whole(),
        FeedItem::System { id, message, .. } => {
            build_diagnostic_row(k, t, id, "system", message, false).arrives_whole()
        }
        FeedItem::Todos { id, items, .. } => build_todos_row(k, t, id, items).arrives_whole(),
        FeedItem::Tool { id, .. } => {
            if let Some(reference) = super::model::html_render_ref(item) {
                super::html_render::inline_view(s, k, t, &reference, ctx.workspace_id, id)
            } else {
                // Standalone tool items are normally grouped via `ActivityGroup`.
                col().key(format!("row:{id}")).w_full().max_w(768.0)
            }
        }
        FeedItem::Reasoning { id, .. } => {
            // Standalone reasoning items are normally grouped via `ActivityGroup`.
            col().key(format!("row:{id}")).w_full().max_w(768.0)
        }
    }
}

fn wrap_row_growth(el_row: El, streaming: bool) -> El {
    if streaming {
        el_row.streaming(true)
    } else {
        el_row.arrives_whole()
    }
}

fn build_user_message_row(
    k: &Kit,
    t: &ThemeTokens,
    id: &str,
    content: &str,
    attachments: &[TurnAttachmentInputPart],
    ctx: &FeedRowContext<'_>,
) -> El {
    let visible = build_visible_user_message(content);
    let anchor_key = format!("mention-anchor:{id}");
    let copy_key = format!("msg:{id}:user-copy");
    let copied = ctx.copied_key == Some(copy_key.as_str());

    let mut bubble = col()
        .key(anchor_key.clone())
        .max_w_full()
        .min_w(0.0)
        .shrink()
        .gap(8.0)
        .px(14.0)
        .py(9.0)
        .radius(layout::RADIUS_XL)
        .fill(t.fill_soft);

    if let Some(title) = visible.canvas_title {
        let spreadsheet = content.contains("<spreadsheet_canvas_request>");
        bubble = bubble.child(canvas_request_pill(k, t, &title, spreadsheet));
    }

    if !visible.text.is_empty() {
        let matched_box: Rc<RefCell<Vec<MentionItem>>> = Rc::new(RefCell::new(Vec::new()));
        let matched_cb = Rc::clone(&matched_box);
        let anchor_cb = anchor_key;
        let body_el = mention_rich_text(
            &visible.text,
            ctx.catalog,
            k,
            t,
            TextStyle {
                line_height: 22.0,
                ..t.body_lg
            },
            Some(&mut *matched_box.borrow_mut()),
            Some(Rc::new(
                move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                    if let Some(item) = matched_cb.borrow().get(idx).cloned() {
                        s.chat_ui.active_citation_popover = None;
                        s.chat_ui.active_mention_popover = Some(MentionPopoverState {
                            anchor_key: anchor_cb.clone(),
                            item,
                        });
                    }
                },
            )),
        );
        bubble = bubble.child(body_el.wrap_anywhere());
    }

    if let Some(att_group) = user_attachment_group(
        k,
        t,
        attachments,
        &format!("msg:{id}:att"),
        ctx.external_cache.as_deref(),
    ) {
        bubble = bubble.child(att_group);
    } else if !visible.attached_names.is_empty() {
        let mut names_row = row().w_full().flex_wrap().gap(6.0);
        for (idx, name) in visible.attached_names.iter().enumerate() {
            names_row = names_row.child(
                row()
                    .key(format!("msg:{id}:attname:{idx}"))
                    .shrink()
                    .help(name.clone())
                    .items_center()
                    .gap(5.0)
                    .h(layout::BADGE_HEIGHT + 4.0)
                    .px(layout::BADGE_PX)
                    .radius(layout::RADIUS_SM)
                    .fill(t.fill_soft)
                    .child(icon(&icons::PAPERCLIP, 12.0).color(t.text_muted))
                    .child(
                        text(name.clone())
                            .font(k.ty.small_medium)
                            .color(t.text_muted)
                            .truncate(),
                    ),
            );
        }
        bubble = bubble.child(names_row);
    }

    let mut bubble_col = col()
        .hover_group()
        .max_w(580.0)
        .shrink()
        .min_w(0.0)
        .items_end()
        .gap(4.0)
        .child(bubble);

    if !visible.text.is_empty() {
        bubble_col = bubble_col.child(
            row()
                .justify_end()
                .group_opacity(if copied { 1.0 } else { 0.0 }, 1.0)
                .child(build_copy_chip_button(
                    k,
                    t,
                    copy_key,
                    visible.text,
                    copied,
                    "Copy message",
                )),
        );
    }

    col()
        .key(format!("row:{id}"))
        .w_full()
        .max_w(768.0)
        .items_end()
        .animate_layout()
        .child(
            row()
                .w_full()
                .pl(layout::SPACE_LG)
                .justify_end()
                .child(bubble_col),
        )
}

#[allow(clippy::too_many_arguments)]
fn build_assistant_message_row(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    id: &str,
    content: &str,
    citations: &[crate::state::CitationSource],
    streaming: bool,
    ctx: &FeedRowContext<'_>,
) -> El {
    let body_text: Cow<'_, str> = if ctx.is_agent_viewer {
        Cow::Owned(format_agent_run_message_text(content))
    } else {
        Cow::Borrowed(content)
    };
    let chat_citations = if citations.is_empty() {
        Vec::new()
    } else {
        to_chat_citations(citations)
    };
    let md_key = format!("msg:{id}");
    let md_anchor = format!("msg:{id}:md");
    let copy_key = format!("msg:{id}:assistant-copy");
    let copied = ctx.copied_key == Some(copy_key.as_str());

    let copied_owned = ctx.copied_key.map(str::to_owned);
    let on_citation_click = if chat_citations.is_empty() {
        None
    } else {
        let cit_for_click = chat_citations.clone();
        let anchor_for_click = md_anchor.clone();
        Some(Rc::new(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
            if idx < cit_for_click.len() {
                s.chat_ui.active_mention_popover = None;
                s.chat_ui.active_citation_popover = Some(CitationPopoverState {
                    anchor_key: anchor_for_click.clone(),
                    sources: cit_for_click.clone(),
                    active_index: idx,
                });
            }
        }) as super::markdown::CitationClickHandler)
    };
    let hooks = MarkdownHooks {
        is_copied: Some(Rc::new({
            let copied_cb = copied_owned.clone();
            move |key: &str| copied_cb.as_deref() == Some(key)
        })),
        active_copied_key: copied_owned,
        on_copy: Some(Rc::new(
            move |s: &mut AppState, key: String, tx: &mut Tx| {
                let _ = &key;
                s.chat_ui.mark_copied(&key, s.now_secs);
                let _ = tx;
            },
        )),
        on_citation_click,
        charts: s.chat_ui.charts.clone(),
        genui: s.chat_ui.genui.clone(),
        genui_inputs: s.chat_ui.genui_inputs_snapshot.clone(),
        genui_waker: s
            .services
            .poll_waker
            .clone()
            .or_else(|| s.services.waker.clone()),
        genui_sync_eval: s.scene_mode
            && s.services.poll_waker.is_none()
            && s.services.waker.is_none(),
        math_waker: s.services.waker.clone(),
        math_scale: Some((2.0 * s.ui_scale).clamp(2.0, 4.0)),
    };

    let md_el = desktop_markdown(
        k,
        t,
        body_text.as_ref(),
        &md_key,
        ctx.is_agent_viewer,
        streaming,
        s.effective_reduce_motion(),
        ctx.workspace_id,
        ctx.workspace_path,
        &chat_citations,
        ctx.external_cache.clone(),
        hooks,
    );

    let mut container = col()
        .key(format!("row:{id}"))
        .hover_group()
        .w_full()
        .max_w(768.0)
        .gap(8.0)
        .child(col().key(md_anchor).w_full().child(md_el));

    let show_copy = !body_text.trim().is_empty() && !ctx.interim_note;
    let sources_open = s
        .chat_ui
        .active_sources_drawer
        .as_ref()
        .is_some_and(|p| p.message_id == id)
        && s.shell_ui.active_side_tab == Some(crate::views::shell::side_tabs::SideTab::Sources)
        && if crate::views::shell::state::right_rail_uses_overlay(s) {
            s.shell_ui.right_overlay_open
        } else {
            s.context_sidebar.is_open()
        };
    let summary = if streaming || (chat_citations.is_empty() && ctx.turn_tools.is_empty()) {
        None
    } else {
        let s_data = super::sources_drawer::summarize_turn_sources(&chat_citations, ctx.turn_tools);
        (!s_data.is_empty()).then_some(s_data)
    };
    let sources_chip = summary.and_then(|summary_data| {
        let total_count = summary_data.chip_count();
        let cached_favicons: Vec<(String, rune::Image)> = summary_data
            .web_sites
            .iter()
            .filter_map(|g| {
                let img = super::favicons::get_favicon(
                    &g.favicon_domain,
                    ctx.external_cache.as_deref(),
                    s.services.waker.as_ref(),
                    false,
                )?;
                Some((g.favicon_domain.clone(), img))
            })
            .take(3)
            .collect();
        let msg_id = id.to_string();
        let sources_for_toggle = chat_citations.clone();
        let tools_for_toggle = ctx.turn_tools.to_vec();
        citation_sources_trigger(
            k,
            t,
            total_count,
            format!("msg:{id}:sources-trigger"),
            sources_open,
            cached_favicons,
            move |s: &mut AppState| {
                crate::views::shell::side_tabs::toggle_sources_tab(
                    s,
                    msg_id.clone(),
                    sources_for_toggle.clone(),
                    tools_for_toggle.clone(),
                );
            },
        )
    });

    if !streaming && (show_copy || sources_chip.is_some()) {
        let mut footer = row()
            .w_full()
            .items_center()
            .gap(4.0)
            .group_opacity(if copied || sources_open { 1.0 } else { 0.0 }, 1.0);
        if show_copy {
            footer = footer.child(build_copy_chip_button(
                k,
                t,
                copy_key,
                body_text.into_owned(),
                copied,
                "Copy response",
            ));
        }
        if let Some(chip) = sources_chip {
            footer = footer.child(chip);
        }
        container = container.child(footer);
    } else if show_copy && streaming {
        // Reserve the footer action bar's height during streaming to prevent a layout jump on completion.
        container = container.child(el().w_full().h(24.0).a11y_hidden());
    }

    container
}

fn build_error_row(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    id: &str,
    message: &str,
    code: Option<&str>,
    ctx: &FeedRowContext<'_>,
) -> El {
    let expanded = s.chat_ui.expanded_errors.contains(id);
    let is_long = message.len() > MAX_COLLAPSED_ERROR_CHARS
        && message.chars().count() > MAX_COLLAPSED_ERROR_CHARS;
    let truncated = is_long && !expanded;
    let shown_text = if !truncated {
        message.to_string()
    } else {
        truncate_text(message, MAX_COLLAPSED_ERROR_CHARS)
    };
    let copy_key = format!("err:{id}:copy");
    let copied = ctx.copied_key == Some(copy_key.as_str());
    let retry_thread_id = error_row_retry_thread_id(s, id, ctx).map(str::to_string);

    let mut header = row()
        .w_full()
        .items_center()
        .gap(8.0)
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.danger))
        .child(
            text("Turn error")
                .font(k.ty.ui_medium)
                .color(t.danger)
                .grow(1.0),
        );
    if let Some(code_str) = code.filter(|c| !c.trim().is_empty()) {
        header = header.child(status_badge(k, t, code_str, Tone::Danger));
    }

    let mut actions = row().items_center().gap(6.0);
    if is_long {
        let toggle_id = id.to_string();
        actions = actions.child(
            base::ghost_button(if expanded { "Show less" } else { "Show more" })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut AppState| {
                    if !s.chat_ui.expanded_errors.remove(&toggle_id) {
                        s.chat_ui.expanded_errors.insert(toggle_id.clone());
                    }
                })
                .build(k)
                .key(format!("err-more:{id}")),
        );
    }
    if let Some(retry_tid) = retry_thread_id {
        actions = actions.child(
            secondary_button("Retry")
                .control_size(ControlSize::Small)
                .icon(&icons::ROTATE_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
                        thread_id: retry_tid.clone(),
                    }));
                })
                .build(k)
                .key(format!("retry-err:{id}")),
        );
    }
    actions = actions.child(build_copy_chip_button(
        k,
        t,
        copy_key,
        message.to_string(),
        copied,
        "Copy error",
    ));

    col()
        .key(format!("row:{id}"))
        .w_full()
        .max_w(768.0)
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .radius(layout::RADIUS_LG)
        .fill(Tone::Danger.fill(k, t))
        .child(header)
        .child(build_error_message_text(k, t, &shown_text, truncated))
        .child(row().w_full().justify_end().child(actions))
}

fn error_row_retry_thread_id<'a>(
    s: &'a AppState,
    error_id: &str,
    ctx: &FeedRowContext<'_>,
) -> Option<&'a str> {
    if ctx.is_agent_viewer {
        return None;
    }
    let thread_id = [
        s.nav.current().active_thread_id.as_deref(),
        s.thread_window_target.as_deref(),
    ]
    .into_iter()
    .flatten()
    .find(|tid| {
        s.thread_runtime_by_id.get(*tid).is_some_and(|rt| {
            rt.feed
                .iter()
                .any(|item| matches!(item, FeedItem::Error { id, .. } if id == error_id))
        })
    })?;
    let rt = s.thread_runtime_by_id.get(thread_id)?;
    if rt.streaming
        || rt.active_turn_id.is_some()
        || rt.pending_turn_count > 0
        || rt.sending_composer_message()
        || rt.read_only_notice.is_some()
        || rt.source_task.is_some()
        || rt.transcript_only
        || rt.hydrating
        || rt.usage_hard_cap_reached
    {
        return None;
    }
    let err_idx = rt
        .feed
        .iter()
        .rposition(|item| matches!(item, FeedItem::Error { id, .. } if id == error_id))?;
    let superseded = rt.feed[err_idx + 1..].iter().any(|item| match item {
        FeedItem::Error { .. } => true,
        FeedItem::Message {
            role: FeedMessageRole::User,
            content,
            ..
        } => content.trim() != HIDDEN_RETRY_TURN_PROMPT,
        _ => false,
    });
    if superseded {
        return None;
    }
    let has_pending = s
        .pending_thread_messages
        .get(thread_id)
        .is_some_and(|q| !q.is_empty());
    let has_retryable_user_prompt = rt.feed[..err_idx].iter().any(|item| {
        matches!(
            item,
            FeedItem::Message {
                role: FeedMessageRole::User,
                content,
                attachments,
                ..
            } if content.trim() != HIDDEN_RETRY_TURN_PROMPT
                && (!content.trim().is_empty() || !attachments.is_empty())
        )
    });
    (has_pending || has_retryable_user_prompt).then_some(thread_id)
}

fn is_allowed_external_http_url(raw: &str) -> bool {
    is_allowed_external_url(raw)
        && url::Url::parse(raw.trim())
            .is_ok_and(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
}

fn is_url_boundary_char(ch: char) -> bool {
    ch.is_whitespace()
        || ch.is_control()
        || matches!(
            ch,
            '<' | '>'
                | '"'
                | '\''
                | '`'
                | '\\'
                | '^'
                | '{'
                | '}'
                | '|'
                | '…'
                | '\u{2019}'
                | '\u{201d}'
        )
}

fn trim_url_trailing_punctuation(raw: &str) -> &str {
    let mut end = raw.len();
    loop {
        let slice = &raw[..end];
        let Some(ch) = slice.chars().next_back() else {
            break;
        };
        let strip = match ch {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => slice.matches(')').count() > slice.matches('(').count(),
            ']' => slice.matches(']').count() > slice.matches('[').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        end -= ch.len_utf8();
    }
    &raw[..end]
}

fn find_external_url_ranges(text: &str, truncated: bool) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let rest = &text[pos..];
        let scheme_len = if rest
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
        {
            Some(8)
        } else if rest
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        {
            Some(7)
        } else {
            None
        };
        if let Some(len) = scheme_len {
            let valid_prefix = text[..pos].chars().next_back().is_none_or(|ch| {
                !(ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.' | ':'))
            });
            if valid_prefix {
                let raw_rel_end = rest[len..]
                    .find(is_url_boundary_char)
                    .map_or(rest.len(), |offset| len + offset);
                let raw_end = pos + raw_rel_end;
                let trimmed = trim_url_trailing_punctuation(&text[pos..raw_end]);
                let end = pos + trimmed.len();
                let cut_by_truncation =
                    truncated && (text[raw_end..].starts_with('…') || text[end..].starts_with('…'));
                if !cut_by_truncation && is_allowed_external_http_url(trimmed) {
                    ranges.push(pos..end);
                }
                pos = raw_end.max(pos + len);
                continue;
            }
        }
        pos += rest.chars().next().map_or(1, char::len_utf8);
    }
    ranges
}

fn build_error_message_text(k: &Kit, t: &ThemeTokens, message: &str, truncated: bool) -> El {
    let url_ranges = find_external_url_ranges(message, truncated);
    if url_ranges.is_empty() {
        return text(message.to_string())
            .font(k.ty.ui)
            .color(t.text_base)
            .wrap()
            .selectable(true)
            .w_full();
    }

    let mut spans = Vec::with_capacity(url_ranges.len());
    let mut links = Vec::with_capacity(url_ranges.len());
    for range in url_ranges {
        let url = message[range.clone()].to_string();
        spans.push(Span::new(range.start, range.end).color(t.accent));
        links.push(
            Link::new(range, url.clone())
                .hover(
                    LinkPaint::new()
                        .color(t.accent_hover)
                        .underline(t.accent_hover),
                )
                .help(url),
        );
    }

    let mut el_text = rich(message.to_string(), spans)
        .font(k.ty.ui)
        .color(t.text_base)
        .wrap()
        .selectable(true)
        .w_full();
    for lnk in links {
        el_text = el_text.link(lnk);
    }
    el_text.on_link(|s: &mut AppState, dest, _tx| {
        if is_allowed_external_http_url(dest) {
            s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                dest.to_string(),
            )));
        }
    })
}

fn build_diagnostic_row(
    k: &Kit,
    t: &ThemeTokens,
    id: &str,
    badge: &str,
    message: &str,
    mono: bool,
) -> El {
    let tone = match badge {
        "error" | "fatal" => Tone::Danger,
        "warn" | "warning" => Tone::Warning,
        _ => Tone::Neutral,
    };
    let text_font = if mono { k.ty.mono } else { t.ui_small };

    row()
        .key(format!("row:{id}"))
        .w_full()
        .max_w(768.0)
        .items_start()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_MD)
        .py(layout::SPACE_SM)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .child(status_badge(k, t, badge, tone))
        .child(
            text(message.to_string())
                .font(text_font)
                .color(t.text_muted)
                .wrap()
                .selectable(true)
                .grow(1.0)
                .min_w(0.0),
        )
}

fn build_todos_row(k: &Kit, t: &ThemeTokens, id: &str, items: &[TodoItemView]) -> El {
    let mut card = col()
        .key(format!("row:{id}"))
        .w_full()
        .max_w(768.0)
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .child(
            row()
                .items_center()
                .gap(layout::SPACE_SM)
                .child(icon(&icons::CHECKLIST, layout::ICON_SM).color(t.text_muted))
                .child(
                    text(format!("Plan ({} items)", items.len()))
                        .font(k.ty.ui_medium)
                        .color(t.text_base),
                ),
        );

    for item in items {
        let completed = item.status.eq_ignore_ascii_case("completed");
        let in_progress = item.status.eq_ignore_ascii_case("in_progress");
        let (glyph, fg) = if completed {
            (&icons::CHECK_CIRCLE, t.success)
        } else if in_progress {
            (&icons::CLOCK, t.accent)
        } else {
            (&icons::CIRCLE_DASHED, t.text_faint)
        };
        card = card.child(
            row()
                .key(format!("todo:{id}:{}", item.id))
                .w_full()
                .items_start()
                .gap(8.0)
                .child(icon(glyph, 14.0).color(fg).mt(2.0))
                .child(
                    text(item.content.clone())
                        .font(t.body)
                        .color(if completed { t.text_muted } else { t.text_base })
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    base::content_card(t, card)
}

fn build_copy_chip_button(
    k: &Kit,
    t: &ThemeTokens,
    copy_key: String,
    payload: String,
    copied: bool,
    help: &str,
) -> El {
    let glyph = if copied {
        &k.glyph.check
    } else {
        &k.glyph.copy
    };
    let label = if copied { "Copied" } else { "Copy" };
    let fg = if copied { t.success } else { t.text_faint };

    k.interactive_with(
        row()
            .key(copy_key.clone())
            .items_center()
            .gap(4.0)
            .px(6.0)
            .py(3.0)
            .radius(layout::RADIUS_SM)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(help)
            .help(help)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(&payload);
                s.chat_ui.mark_copied(&copy_key, s.now_secs);
            }),
        t.hover,
        t.pressed,
    )
    .child(icon(glyph, 12.0).color(fg))
    .child(text(label).font(k.ty.small_medium).color(fg))
}

/// Renders active inline citation or mention detail popovers into the shell overlay layer.
pub fn render_active_feed_popovers(s: &AppState, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) {
    if let Some(pop) = &s.chat_ui.active_mention_popover {
        overlays.push(
            scrim("mention-popover-scrim", |s: &mut AppState| {
                s.chat_ui.active_mention_popover = None;
            })
            .transition(rune::Transition::none()),
        );
        let title = format!("@{}", pop.item.name);
        let desc = if pop.item.description.trim().is_empty() {
            format!("{} reference", pop.item.badge)
        } else {
            pop.item.description.clone()
        };
        let close_btn = IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Close")
            .on_press(|s: &mut AppState| s.chat_ui.active_mention_popover = None)
            .build(k)
            .key("mention-popover-close");
        let card = col()
            .key("mention-popover-card")
            .w(280.0)
            .padding(layout::SPACE_MD)
            .gap(layout::SPACE_SM)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(
                        text(title)
                            .font(k.ty.ui_medium)
                            .color(t.text_base)
                            .truncate(),
                    )
                    .child(base::soft_badge(k, t, pop.item.badge.clone()))
                    .child(spacer())
                    .child(close_btn),
            )
            .child(text(desc).font(t.body).color(t.text_muted).wrap().w_full());
        let surface = base::popover_surface(k, t, card);
        overlays.push(s.motion_tokens().anchored_popover(
            surface,
            &pop.anchor_key,
            Placement::BottomEnd,
            6.0,
        ));
    }

    if let Some(pop) = &s.chat_ui.active_citation_popover
        && !pop.sources.is_empty()
    {
        overlays.push(
            scrim("citation-popover-scrim", |s: &mut AppState| {
                s.chat_ui.active_citation_popover = None;
            })
            .transition(rune::Transition::none()),
        );
        let total = pop.sources.len();
        let active_idx = pop.active_index.min(total - 1);
        let source = &pop.sources[active_idx];
        let display = format_source_display(
            &source.url,
            source.title.as_deref(),
            source.domain.as_deref(),
        );
        let domain = display.secondary.clone().unwrap_or_else(|| {
            if display.is_redirect {
                "Google Search".into()
            } else {
                display.primary.clone()
            }
        });
        let title_text = display.primary.clone();
        let url_line = if display.is_redirect {
            None
        } else {
            Some(source.url.clone())
        };
        let url_open = source.url.clone();

        let close_btn = IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .label("Close")
            .on_press(|s: &mut AppState| s.chat_ui.active_citation_popover = None)
            .build(k)
            .key("citation-popover-close");

        let mut header = row()
            .w_full()
            .items_center()
            .gap(6.0)
            .child(icon(&icons::GLOBE, layout::ICON_SM).color(t.text_muted))
            .child(
                text(format!("Source {} of {total}", active_idx + 1))
                    .font(t.body)
                    .color(t.text_muted),
            )
            .child(spacer());

        if total > 1 {
            header = header
                .child(
                    base::ghost_button("Prev")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            if let Some(c) = &mut s.chat_ui.active_citation_popover {
                                c.active_index = if active_idx == 0 {
                                    total - 1
                                } else {
                                    active_idx - 1
                                };
                            }
                        })
                        .build(k)
                        .key("citation-prev"),
                )
                .child(
                    base::ghost_button("Next")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            if let Some(c) = &mut s.chat_ui.active_citation_popover {
                                c.active_index = (active_idx + 1) % total;
                            }
                        })
                        .build(k)
                        .key("citation-next"),
                );
        }
        header = header.child(close_btn);

        let mut body = col()
            .w_full()
            .gap(4.0)
            .padding(layout::ROW_PX)
            .radius(layout::RADIUS_MD)
            .fill(t.fill_soft)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(domain)
                            .font(k.ty.small_medium)
                            .color(t.text_muted)
                            .grow(1.0),
                    )
                    .child(icon(&icons::EXTERNAL_LINK, 12.0).color(t.text_faint)),
            )
            .child(
                text(title_text)
                    .font(k.ty.ui_medium)
                    .color(t.text_base)
                    .wrap()
                    .w_full(),
            );
        if let Some(url_text) = url_line {
            body = body.child(
                text(url_text)
                    .font(t.ui_small)
                    .color(t.text_faint)
                    .truncate()
                    .w_full(),
            );
        }
        if is_allowed_external_url(&url_open) {
            body = k
                .interactive_with(body.focusable(true), t.hover, t.pressed)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    s.chat_ui.active_citation_popover = None;
                    s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                        url_open.clone(),
                    )));
                });
        }

        let card = col()
            .key("citation-popover-card")
            .w(316.0)
            .padding(layout::SPACE_MD)
            .gap(layout::SPACE_SM)
            .child(header)
            .child(body);
        let surface = base::popover_surface(k, t, card);
        overlays.push(s.motion_tokens().anchored_popover(
            surface,
            &pop.anchor_key,
            Placement::BottomStart,
            6.0,
        ));
    }

    super::genui::render_active_genui_popovers(s, k, t, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_and_both_kinds_of_attachment_fit_the_available_column() {
        use rune::{Cx, Env, Runtime};

        fn view(
            s: &(String, Vec<TurnAttachmentInputPart>),
            _: &mut Cx<(String, Vec<TurnAttachmentInputPart>)>,
        ) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let ctx = FeedRowContext {
                workspace_id: None,
                workspace_path: None,
                catalog: &MentionCatalog::default(),
                external_cache: None,
                is_agent_viewer: false,
                copied_key: None,
                interim_note: false,
                turn_tools: &[],
            };
            build_user_message_row(&k, &t, "request", &s.0, &s.1, &ctx)
        }
        let name = format!("{}.csv", "QuarterlyRevenue".repeat(8));
        let request = format!(
            "Compare the two production quotes. What does the extra money buy? {}",
            "x".repeat(90)
        );
        for attachments in [
            vec![],
            vec![TurnAttachmentInputPart::InlineFile {
                filename: name.clone(),
                content_base64: String::new(),
                mime_type: "text/csv".to_string(),
            }],
        ] {
            let raw = format!("{request}\nAttached: [{name}]");
            let mut rt = Runtime::new(
                (raw, attachments),
                view,
                (246.0, 520.0),
                Env::new(false, 1.5),
            );
            for width in [246.0, 368.0, 750.0] {
                rt.set_viewport((width, 520.0), 1.5);
                rt.frame(0.0);
                rt.settle_all();
                rt.frame(0.0);
                let [x, _, w, _] = rt.presented("mention-anchor:request").unwrap().0;
                assert!(
                    x >= layout::SPACE_LG && w <= 580.0 && (x + w - width).abs() < 1.0,
                    "{x} {w} in {width}"
                );
                let elements = rt.elements();
                let message = elements
                    .iter()
                    .find(|e| e.text.as_deref() == Some(&request))
                    .unwrap();
                assert!(message.rect[3] >= 44.0);
                let file = elements
                    .iter()
                    .find(|e| {
                        e.key
                            .as_deref()
                            .is_some_and(|key| key.starts_with("msg:request:att"))
                    })
                    .unwrap();
                for element in [message, file] {
                    let [left, _, size, _] = element.rect;
                    assert!(left >= x && left + size <= x + w, "{:?}", element.rect);
                }
            }
        }
    }

    #[test]
    fn to_chat_citations_prefers_title_then_label_then_domain() {
        let input = vec![
            crate::state::CitationSource {
                label: Some("Docs".into()),
                title: Some("Rune Kit Docs".into()),
                url: "https://rune.example/kit".into(),
                domain: Some("rune.example".into()),
                snippet: None,
                reference_id: None,
            },
            crate::state::CitationSource {
                label: Some("Fallback Label".into()),
                title: None,
                url: "https://example.org/post".into(),
                domain: Some("example.org".into()),
                snippet: None,
                reference_id: None,
            },
        ];
        let converted = to_chat_citations(&input);
        assert_eq!(converted[0].title.as_deref(), Some("Rune Kit Docs"));
        assert_eq!(converted[1].title.as_deref(), Some("Fallback Label"));
    }

    #[test]
    fn find_external_url_ranges_handles_safe_schemes_punctuation_and_truncation() {
        let sample = "HTTP 404: see (https://ai.google.dev/gemini-api/docs/models). Also http://example.com/a, https://en.wikipedia.org/wiki/Rust_(programming_language); HTTPS://example.org/b! Check https://example.net/c? Ignored: javascript:alert(1) file:///etc/passwd data:text/html,hi mailto:a@b.com ftp://x.example foohttps://bad.example javascript:http://bad.example https:// https://.";
        let urls: Vec<&str> = find_external_url_ranges(sample, false)
            .into_iter()
            .map(|r| &sample[r])
            .collect();
        assert_eq!(
            urls,
            vec![
                "https://ai.google.dev/gemini-api/docs/models",
                "http://example.com/a",
                "https://en.wikipedia.org/wiki/Rust_(programming_language)",
                "HTTPS://example.org/b",
                "https://example.net/c",
            ]
        );

        let truncated = "See https://example.com/ok and https://ai.google.dev/gemini-api/docs/mod…";
        let truncated_urls: Vec<&str> = find_external_url_ranges(truncated, true)
            .into_iter()
            .map(|r| &truncated[r])
            .collect();
        assert_eq!(truncated_urls, vec!["https://example.com/ok"]);
    }

    #[test]
    fn find_external_url_ranges_handles_multibyte_utf8_boundaries() {
        assert!(find_external_url_ranges("Error — timeout", false).is_empty());
        assert!(find_external_url_ranges("a—b—c—d—e", false).is_empty());

        let mixed = "エラー — 参照: https://example.com/docs を確認, 日本語http://example.org/a";
        let urls: Vec<&str> = find_external_url_ranges(mixed, false)
            .into_iter()
            .map(|r| &mixed[r])
            .collect();
        assert_eq!(
            urls,
            vec!["https://example.com/docs", "http://example.org/a"]
        );
    }

    fn error_card_test_state() -> AppState {
        let mut s = AppState::default();
        s.workspaces.push(crate::state::WorkspaceRecord::new(
            "ws-1",
            "Demo",
            "/tmp/demo",
            1,
        ));
        s.threads.push(crate::state::ThreadRecord {
            id: "th-1".into(),
            workspace_id: "ws-1".into(),
            session_id: Some("th-1".into()),
            provider: Some("google".into()),
            model: Some("gemini-4-example-a-eap".into()),
            ..Default::default()
        });
        let rt = s.thread_runtime_by_id.entry("th-1".into()).or_default();
        rt.hydrated = true;
        rt.push_feed_item(FeedItem::Message {
            id: "u-1".into(),
            role: FeedMessageRole::User,
            content: "Make a diagram".into(),
            client_message_id: Some("cm-1".into()),
            attachments: Vec::new(),
            references: Vec::new(),
            citations: Vec::new(),
            streaming: false,
            timestamp_ms: 1,
        });
        rt.push_feed_item(FeedItem::Error {
            id: "err-1".into(),
            message: "HTTP 404: Model not found. See https://ai.google.dev/gemini-api/docs/models."
                .into(),
            code: Some("provider_error".into()),
            timestamp_ms: 2,
        });
        s.dispatch(Action::Navigate(crate::actions::NavAction::OpenThread(
            "th-1".into(),
        )));
        s
    }

    #[test]
    fn error_row_retry_visibility_and_action_respect_thread_state() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let ctx = FeedRowContext {
                workspace_id: Some("ws-1"),
                workspace_path: Some("/tmp/demo"),
                catalog: &MentionCatalog::default(),
                external_cache: None,
                is_agent_viewer: false,
                copied_key: None,
                interim_note: false,
                turn_tools: &[],
            };
            let item = s.thread_runtime_by_id["th-1"].feed[1].clone();
            build_feed_row(s, &k, &t, &item, &ctx)
        }

        let mut rt = Runtime::new(
            error_card_test_state(),
            view,
            (768.0, 400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_some());

        // Hidden while streaming.
        rt.update(|s, _| {
            s.thread_runtime_by_id.get_mut("th-1").unwrap().streaming = true;
        });
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_none());

        // Hidden while read-only or locked by source_task.
        rt.update(|s, _| {
            let tr = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            tr.streaming = false;
            tr.read_only_notice = Some(crate::state::ChatViewReadOnlyNotice {
                id: None,
                title: "Read only".into(),
                detail: "Archived".into(),
            });
        });
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_none());

        rt.update(|s, _| {
            let tr = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            tr.read_only_notice = None;
            tr.source_task = Some(crate::state::SourceTaskLock {
                task_id: "task-1".into(),
                task_title: "Task".into(),
                read_only: true,
            });
        });
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_none());

        // Hidden when pending_turn_count > 0.
        rt.update(|s, _| {
            let tr = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            tr.source_task = None;
            tr.pending_turn_count = 1;
        });
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_none());

        // Hidden in agent viewer.
        let (k, t) = crate::theme::build_kit(false, false, false);
        let viewer_ctx = FeedRowContext {
            workspace_id: Some("ws-1"),
            workspace_path: Some("/tmp/demo"),
            catalog: &MentionCatalog::default(),
            external_cache: None,
            is_agent_viewer: true,
            copied_key: None,
            interim_note: false,
            turn_tools: &[],
        };
        assert!(error_row_retry_thread_id(&rt.state, "err-1", &viewer_ctx).is_none());
        let _ = (k, t);

        // Hidden once superseded by a newer user message.
        rt.update(|s, _| {
            let tr = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            tr.pending_turn_count = 0;
            tr.push_feed_item(FeedItem::Message {
                id: "u-2".into(),
                role: FeedMessageRole::User,
                content: "again".into(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 3,
            });
        });
        rt.frame(0.0);
        assert!(rt.find("retry-err:err-1").is_none());

        // Restore trailing error, switch model, click Retry -> emits turn/start with failed prompt.
        rt.update(|s, _| {
            s.thread_runtime_by_id.get_mut("th-1").unwrap().feed.pop();
            s.threads[0].model = Some("gemini-4-example-b-eap".into());
        });
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (rect, _) = rt
            .presented("retry-err:err-1")
            .expect("retry button mounted");
        let x = rect[0] + rect[2] * 0.5;
        let y = rect[1] + rect[3] * 0.5;
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let retried = rt
            .state
            .services
            .emitted_ws_commands
            .iter()
            .rev()
            .find_map(|cmd| match cmd {
                crate::ws::WsCommand::SendRequest { method, params, .. }
                    if method == "turn/start" =>
                {
                    Some(params.clone())
                }
                _ => None,
            })
            .expect("clicking Retry must emit turn/start");
        assert_eq!(retried["threadId"], "th-1");
        assert_eq!(retried["input"], "Make a diagram");
        assert_eq!(
            rt.state.threads[0].model.as_deref(),
            Some("gemini-4-example-b-eap")
        );
    }

    #[test]
    fn error_row_external_url_click_requests_safe_external_open() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let ctx = FeedRowContext {
                workspace_id: Some("ws-1"),
                workspace_path: Some("/tmp/demo"),
                catalog: &MentionCatalog::default(),
                external_cache: None,
                is_agent_viewer: false,
                copied_key: None,
                interim_note: false,
                turn_tools: &[],
            };
            let item = s.thread_runtime_by_id["th-1"].feed[1].clone();
            build_feed_row(s, &k, &t, &item, &ctx)
        }

        let mut rt = Runtime::new(
            error_card_test_state(),
            view,
            (768.0, 400.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let url = "https://ai.google.dev/gemini-api/docs/models";
        let link_el = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.role == "link"
                    || e.help.as_deref() == Some(url)
                    || e.text.as_deref().is_some_and(|t| t.contains(url))
            })
            .expect("error card link element");
        let rect = if link_el.help.as_deref() == Some(url) || link_el.role == "link" {
            link_el.rect
        } else {
            // Fall back to scanning across the rendered text line for the URL hit target.
            let y = link_el.rect[1] + 8.0;
            let mut found = None;
            let mut x = link_el.rect[0] + 10.0;
            while x < link_el.rect[0] + link_el.rect[2] {
                rt.pointer_move(x, y);
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(0.0);
                if rt.state.pending_external_url.is_some() {
                    found = Some(link_el.rect);
                    break;
                }
                x += 24.0;
            }
            assert_eq!(rt.state.pending_external_url.as_deref(), Some(url));
            found.expect("clicking URL must set pending_external_url")
        };
        if rt.state.pending_external_url.is_none() {
            let x = rect[0] + rect[2] * 0.5;
            let y = rect[1] + rect[3] * 0.5;
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(0.0);
        }
        assert_eq!(rt.state.pending_external_url.as_deref(), Some(url));
    }

    #[test]
    fn user_message_copy_hover_is_scoped_to_right_aligned_bubble_column() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let ctx = FeedRowContext {
                workspace_id: None,
                workspace_path: None,
                catalog: &MentionCatalog::default(),
                external_cache: None,
                is_agent_viewer: false,
                copied_key: None,
                interim_note: false,
                turn_tools: &[],
            };
            let _ = s;
            build_user_message_row(
                &k,
                &t,
                "u-1",
                "oh can you make me a diagram to really show it off",
                &[],
                &ctx,
            )
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (768.0, 200.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        let [bx, by, bw, bh] = rt
            .presented("mention-anchor:u-1")
            .expect("user bubble mounted")
            .0;
        assert!(
            bx > 150.0,
            "expected right-aligned bubble with whitespace to its left, got x={bx}"
        );

        // Hover empty whitespace far to the left of the bubble: Copy must stay hidden.
        rt.pointer_move(24.0, by + bh * 0.5);
        rt.frame(0.0);
        let (_, left_op) = rt
            .presented("msg:u-1:user-copy")
            .expect("copy chip mounted");
        assert!(
            left_op < 0.05,
            "hovering empty space left of the bubble must not reveal Copy (opacity={left_op})"
        );

        // Hover inside the bubble: Copy must appear.
        rt.pointer_move(bx + bw * 0.5, by + bh * 0.5);
        rt.frame(0.0);
        let (_, bubble_op) = rt
            .presented("msg:u-1:user-copy")
            .expect("copy chip mounted");
        assert!(
            bubble_op > 0.95,
            "hovering the user bubble must reveal Copy (opacity={bubble_op})"
        );
    }

    #[test]
    fn sources_pill_shares_footer_row_and_popover_hides_grounding_redirect_hosts() {
        use rune::{Cx, Env, Runtime};

        fn sample_citations() -> Vec<crate::state::CitationSource> {
            let domains = [
                "9to5google.com",
                "karlobag.eu",
                "cyberscoop.com",
                "zdnet.com",
                "toolai.io",
                "maccus.fr",
                "google.com",
                "digitbin.com",
                "thedefiant.io",
                "unite.ai",
                "cellcog.ai",
                "mlq.ai",
                "unite.ai",
                "google.com",
                "thedefiant.io",
                "wiz.io",
                "reddit.com",
                "venturebeat.com",
                "9to5google.com",
                "datacamp.com",
            ];
            domains
                .into_iter()
                .enumerate()
                .map(|(i, domain)| crate::state::CitationSource {
                    label: None,
                    title: Some(domain.to_string()),
                    url: format!(
                        "https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQToken{i}"
                    ),
                    domain: None,
                    snippet: None,
                    reference_id: None,
                })
                .collect()
        }

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let turn_tools = vec![
                ToolSourceEntry {
                    id: "tool-mcp-1".into(),
                    tool_name: "mcp__gmail__read_message".into(),
                    title: None,
                    status: crate::state::ToolRunStatus::Completed,
                    input: serde_json::json!({}),
                    output: None,
                    error: None,
                },
                ToolSourceEntry {
                    id: "tool-mcp-2".into(),
                    tool_name: "mcp__gmail__send_message".into(),
                    title: None,
                    status: crate::state::ToolRunStatus::Completed,
                    input: serde_json::json!({}),
                    output: None,
                    error: None,
                },
                ToolSourceEntry {
                    id: "tool-viz-1".into(),
                    tool_name: "html_render".into(),
                    title: None,
                    status: crate::state::ToolRunStatus::Completed,
                    input: serde_json::json!({ "title": "Release timeline" }),
                    output: None,
                    error: None,
                },
                ToolSourceEntry {
                    id: "tool-web-1".into(),
                    tool_name: "nativeWebSearch".into(),
                    title: None,
                    status: crate::state::ToolRunStatus::Completed,
                    input: serde_json::json!({ "queries": ["Gemini Live Duplex 1"] }),
                    output: None,
                    error: None,
                },
            ];
            let ctx = FeedRowContext {
                workspace_id: None,
                workspace_path: None,
                catalog: &MentionCatalog::default(),
                external_cache: None,
                is_agent_viewer: false,
                copied_key: None,
                interim_note: false,
                turn_tools: &turn_tools,
            };
            let citations = sample_citations();
            let row_el = build_assistant_message_row(
                s,
                &k,
                &t,
                "a-1",
                "*(Note: If you also saw headlines about **Gemini Decision 2**, that model launched yesterday.)*",
                &citations,
                false,
                &ctx,
            );
            let main_col = col()
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .fill(t.panel_bg)
                .justify_center()
                .px(32.0)
                .child(row_el);
            let mut split = row().w_full().h_full().fill(t.panel_bg).child(main_col);
            if let Some(drawer) =
                crate::views::chat::sources_drawer::build_sources_drawer(s, &k, &t, Some(980.0))
            {
                split = split.child(drawer);
            }
            split
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (980.0, 560.0),
            Env::new(false, 2.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        // At rest (unhovered), both Copy and Sources stay hidden.
        let ([sx, sy, sw, sh], rest_sop) = rt
            .presented("msg:a-1:sources-trigger")
            .expect("sources chip mounted");
        let ([cx, cy, cw, ch], rest_cop) = rt
            .presented("msg:a-1:assistant-copy")
            .expect("copy chip mounted");
        assert!(
            rest_sop < 0.05 && rest_cop < 0.05,
            "footer actions hidden at rest"
        );
        let s_mid = sy + sh * 0.5;
        let c_mid = cy + ch * 0.5;
        assert!(
            (s_mid - c_mid).abs() < 2.0,
            "sources chip (mid={s_mid}) and copy button (mid={c_mid}) must share one footer row"
        );
        assert!(
            sx >= cx + cw - 0.5,
            "sources chip (x={sx}) must sit beside copy button (right={})",
            cx + cw
        );

        let snap_dir = std::env::var("COWORK_WRITE_SOURCES_SNAP").ok();
        let mut snap_gpu = snap_dir.as_ref().map(|_| {
            use rune::render::{Gpu, OFFSCREEN_FORMAT, Renderer};
            let gpu = Gpu::headless();
            let renderer = Renderer::new(&gpu.device, OFFSCREEN_FORMAT);
            (gpu, renderer)
        });
        let render_snap = |rt: &mut Runtime<AppState>,
                           pair: &mut (rune::render::Gpu, rune::render::Renderer),
                           dir: &str,
                           name: &str| {
            use rune::render::{Offscreen, write_png};
            let (gpu, renderer) = pair;
            let scale = rt.env().scale;
            let dw = (980.0 * scale) as u32;
            let dh = (560.0 * scale) as u32;
            let target = Offscreen::new(&gpu.device, dw, dh);
            renderer.upload_images(&gpu.device, &gpu.queue, &mut rt.images);
            renderer.prepare(
                &gpu.device,
                &gpu.queue,
                &mut rt.text.atlas,
                &rt.instances,
                (dw, dh),
            );
            let (_, t) = crate::theme::build_kit(false, false, false);
            let clear = [t.panel_bg.r, t.panel_bg.g, t.panel_bg.b, t.panel_bg.a];
            let mut enc = gpu.device.create_command_encoder(&Default::default());
            renderer.draw(&mut enc, &target.view, clear);
            target.copy(&mut enc);
            renderer.submit(&gpu.queue, enc);
            let rgba = target.read(&gpu.device);
            std::fs::create_dir_all(dir).expect("mkdir");
            write_png(
                &std::path::Path::new(dir).join(format!("{name}.png")),
                dw,
                dh,
                &rgba,
            )
            .expect("write png");
        };

        // Hover near the message: both Copy and Sources reveal together.
        rt.pointer_move(cx + 10.0, cy - 20.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (_, hover_sop) = rt
            .presented("msg:a-1:sources-trigger")
            .expect("sources chip mounted");
        let (_, hover_cop) = rt
            .presented("msg:a-1:assistant-copy")
            .expect("copy chip mounted");
        assert!(
            hover_sop > 0.95 && hover_cop > 0.95,
            "hovering message reveals both buttons"
        );
        if let (Some(dir), Some(pair)) = (snap_dir.as_deref(), snap_gpu.as_mut()) {
            render_snap(&mut rt, pair, dir, "sources-hover");
        }

        // Click the Sources button to open the right-side Sources sidebar.
        rt.pointer_move(sx + sw * 0.5, sy + sh * 0.5);
        rt.pointer_down(sx + sw * 0.5, sy + sh * 0.5);
        rt.pointer_up(sx + sw * 0.5, sy + sh * 0.5);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        assert!(
            rt.state.chat_ui.active_sources_drawer.is_some(),
            "clicking Sources must open active_sources_drawer"
        );
        let [dx, _dy, dw, dh] = rt
            .presented("sources-drawer")
            .expect("sources drawer mounted")
            .0;
        assert!(
            dw >= 280.0 && dh >= 500.0,
            "sources drawer fills right rail height"
        );
        assert!(dx > 500.0, "sources drawer sits on the trailing right side");
        assert!(
            rt.presented("sources-drawer-web-search").is_some()
                && rt.presented("sources-drawer-row:0").is_some()
                && rt.presented("sources-drawer-row:15").is_some()
                && rt.presented("sources-drawer-row:16").is_none(),
            "Web Search header + 16 grouped unique web sites"
        );
        assert!(
            rt.presented("sources-drawer-tool:visualize").is_some()
                && rt.presented("sources-drawer-tool:mcp:0").is_some()
                && rt.presented("sources-drawer-tool:mcp:1").is_none(),
            "Visualize appears once and multiple Gmail MCP calls collapse into one Gmail row"
        );

        if let (Some(dir), Some(pair)) = (snap_dir.as_deref(), snap_gpu.as_mut()) {
            render_snap(&mut rt, pair, dir, "sources-drawer-open");
        }

        // Escape closes the drawer.
        assert!(crate::views::shell::state::handle_escape(&mut rt.state));
        assert!(rt.state.chat_ui.active_sources_drawer.is_none());
    }
}
