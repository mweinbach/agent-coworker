//! The activity trace in the chat feed: one quiet summary line per group of reasoning and tool
//! steps ("Read 8 files, ran a command, 1 failed ›"), opening onto an outlined card whose
//! hairline-divided cells are the group's reasoning notes and steps. A step opens in place to its
//! detail: a command block and output, a read's path and image, an edit's diff, or the tool's
//! formatted fields, plus its error and raw JSON. Built from `views::base::trace`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{Direction, El, ImageCache, SurfaceFit, Tx, col, el, icon, memo, row, spacer, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff, LineKind};
use rune_kit::{ControlSize, Kit};
use serde::Serialize;
use serde_json::Value;

use crate::actions::{Action, ChatAction, ShellAction};
use crate::state::{AppState, ChatInteraction, FeedItem, ThreadAgentSummary, ToolRunStatus};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::trace::{WORKING_SLOT, trace_font, trace_mono};
use crate::views::base::{
    Tone, TraceNote, TraceStep, TraceSummary, command_block, ghost_button, quiet_button,
    secondary_button, trace_card, trace_detail_text, trace_output,
};

use super::attachments::decode_image_from_uri;
use super::icons;
use super::markdown::{MarkdownHooks, desktop_markdown};
use super::model::{
    ActivityGroup, ActivityNode, StepKind, active_child_agent_labels, command_line,
    extract_tool_diff, format_duration_compact, format_tool_card, group_line_stats,
    image_read_path, item_is_streaming, middle_truncate_path, step_kind, step_object, step_verb,
    tool_diff_fingerprint, tool_file_path, tool_line_stats, tool_text_output, truncate_text,
};
use super::row_version::{
    hash_feed_item_or_rev, node_agents_signature, node_copied_key, node_has_active_diff_state,
    node_has_images, node_has_math, node_interactions_signature, node_ui_signature,
    resolve_item_rev_by_ptr,
};

const RAW_JSON_PREVIEW_LIMIT: usize = 12_000;
/// Characters of command output shown under a command block.
const OUTPUT_PREVIEW_LIMIT: usize = 8_000;
/// Reasoning up to this long shows in full by default; longer reasoning starts cut to a line.
const REASONING_OPEN_CHARS: usize = 400;

/// Context passed into `build_activity_group_card`.
pub struct ActivityCardContext<'a> {
    pub thread_id: &'a str,
    pub workspace_id: Option<&'a str>,
    pub workspace_path: Option<&'a str>,
    pub feed: &'a [FeedItem],
    pub item_revs: &'a [u64],
    pub pending_interactions: &'a [ChatInteraction],
    pub agents: &'a [ThreadAgentSummary],
    pub external_cache: Option<Arc<ImageCache>>,
    pub copied_key: Option<&'a str>,
    pub shared_version: u64,
}

fn node_is_streaming(node: &ActivityNode<'_>) -> bool {
    match node {
        ActivityNode::Reasoning(item) => item_is_streaming(item),
        ActivityNode::ToolCluster { items, .. } => items.iter().copied().any(item_is_streaming),
    }
}

fn node_memo_version(
    s: &AppState,
    pos: (usize, usize),
    node: &ActivityNode<'_>,
    ctx: &ActivityCardContext<'_>,
) -> u64 {
    let mut h = DefaultHasher::new();
    let (node_idx, total_nodes) = pos;
    (ctx.shared_version, node_idx, node_idx + 1 == total_nodes).hash(&mut h);
    match node {
        ActivityNode::Reasoning(item) => {
            0u8.hash(&mut h);
            let rev = resolve_item_rev_by_ptr(ctx.feed, ctx.item_revs, item);
            hash_feed_item_or_rev(item, rev, &mut h);
        }
        ActivityNode::ToolCluster {
            cluster_id,
            title,
            items,
        } => {
            (2u8, cluster_id.as_str(), title.as_str(), items.len()).hash(&mut h);
            for item in items {
                let rev = resolve_item_rev_by_ptr(ctx.feed, ctx.item_revs, item);
                hash_feed_item_or_rev(item, rev, &mut h);
            }
        }
    }
    node_copied_key(ctx.copied_key, node).hash(&mut h);
    node_ui_signature(&s.chat_ui, node).hash(&mut h);
    node_interactions_signature(ctx.pending_interactions, node).hash(&mut h);
    node_agents_signature(ctx.agents, node).hash(&mut h);
    if node_has_math(node) {
        super::math::raster_generation().hash(&mut h);
    }
    if node_has_images(node) {
        super::attachments::image_decode_generation().hash(&mut h);
    }
    h.finish()
}

/// Renders one activity group: its summary line and, while open, the trace card of its notes
/// and steps. Every group starts shut, including a live one leading with the working dots, so a
/// turn that is searching or thinking reads as one quiet line until it is opened by hand; only
/// groups with a pending approval or a failed step open on their own.
pub fn build_activity_group_card(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    group: &ActivityGroup<'_>,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let expanded = s
        .chat_ui
        .is_activity_expanded(&group.id, group.default_open());

    let mut card = col()
        .key(format!("group:{}", group.id))
        .w_full()
        .min_w(0.0)
        .max_w(768.0)
        .gap(layout::SPACE_SM)
        .child(build_group_summary(s, k, t, group, expanded, ctx));

    if expanded && !group.nodes.is_empty() {
        let total_nodes = group.nodes.len();
        let memoize_settled_children = group.is_live
            || super::row_version::group_has_active_diff_state(
                &s.chat_ui,
                group,
                ctx.pending_interactions,
            );
        let mut cells = Vec::with_capacity(total_nodes);
        for (idx, node) in group.nodes.iter().enumerate() {
            let cell = if memoize_settled_children
                && !node_is_streaming(node)
                && !node_has_active_diff_state(&s.chat_ui, node, ctx.pending_interactions)
            {
                let ver = node_memo_version(s, (idx, total_nodes), node, ctx);
                memo(format!("{}:node:{idx}", group.id), ver, || {
                    build_activity_node(s, k, t, &group.id, idx, node, ctx)
                })
            } else {
                build_activity_node(s, k, t, &group.id, idx, node, ctx)
            };
            cells.push(cell);
        }
        let motion = s.motion_tokens();
        let body = trace_card(t, cells)
            .key(format!("group-body:{}", group.id))
            .transition(motion.disclosure_body_transition())
            .motion_intent(motion.overshoot_intent());
        card = card.child(if group.is_live {
            // The live card lines up with the summary text, right of the working dots.
            row()
                .key(format!("group-body-row:{}", group.id))
                .w_full()
                .min_w(0.0)
                .child(el().w(WORKING_SLOT))
                .child(col().grow(1.0).min_w(0.0).child(body))
        } else {
            body
        });
    }

    if group.is_live {
        card.streaming(true)
    } else {
        card.arrives_whole()
    }
}

/// The group's one-line summary: the live phrase with elapsed time while it runs; a lone
/// step's own line ("Read  default.png"); otherwise the summary sentence. All end with the
/// group's `+N −N` and a chevron; a failed turn adds Retry.
fn build_group_summary(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    group: &ActivityGroup<'_>,
    expanded: bool,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let (added, removed) = group_line_stats(&group.items);
    let only_step = (group.tool_count == 1)
        .then(|| {
            group
                .items
                .iter()
                .copied()
                .find(|i| matches!(i, FeedItem::Tool { .. }))
        })
        .flatten();

    let mut summary = if group.is_live {
        let active_agents = active_child_agent_labels(ctx.agents);
        let phrase = match active_agents.len() {
            0 => group.current_action.clone(),
            _ if group.current_action != "Thinking" => group.current_action.clone(),
            1 => "Running subagent".to_string(),
            n => format!("Running {n} subagents"),
        };
        let elapsed_ms = if group.started_at_ms > 0 {
            ((s.live_clock_secs() * 1000.0) as i64 - group.started_at_ms).max(0)
        } else {
            0
        };
        let mut live = TraceSummary::new(phrase).working(true);
        if elapsed_ms >= 1000 {
            live = live.meta(format_duration_compact(elapsed_ms));
        }
        if !active_agents.is_empty() {
            live = live.help(active_agents.join(", "));
        }
        live
    } else if let Some(FeedItem::Tool {
        tool_name,
        input,
        status,
        title,
        ..
    }) = only_step
    {
        let kind = step_kind(tool_name);
        let mut line = TraceSummary::new(step_verb(kind, tool_name, *status)).object(
            step_display_object(kind, tool_name, input, title.as_deref()),
        );
        if let Some((word, tone)) = step_status_word(*status, false) {
            line = line.status(word, tone);
        }
        line
    } else {
        TraceSummary::new(group.summary_label.clone())
    };

    if !group.is_live {
        let duration_ms = (group.ended_at_ms - group.started_at_ms).max(0);
        if group.is_retryable {
            summary = summary.help(if duration_ms >= 1000 {
                format!(
                    "Couldn't finish after {}",
                    format_duration_compact(duration_ms)
                )
            } else {
                "Couldn't finish".to_string()
            });
        } else if group.started_at_ms > 0 && duration_ms >= 1000 {
            summary = summary.help(format!(
                "Worked for {}",
                format_duration_compact(duration_ms)
            ));
        }
    }
    if group.has_pending_approval {
        summary = summary.status("Needs review", Tone::Danger);
    }
    if group.is_retryable {
        let retry_tid = ctx.thread_id.to_string();
        summary = summary.trailing(
            secondary_button("Retry")
                .control_size(ControlSize::Small)
                .icon(&icons::ROTATE_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Chat(ChatAction::RetryFailedTurn {
                        thread_id: retry_tid.clone(),
                    }));
                })
                .build(k)
                .key(format!("retry-group:{}", group.id)),
        );
    }

    let toggle_id = group.id.clone();
    summary
        .diff_stat(added, removed)
        .open(expanded)
        .on_toggle(move |s: &mut AppState| s.chat_ui.toggle_activity(&toggle_id, expanded))
        .build(k, t)
        .key(format!("group-hdr:{}", group.id))
}

fn build_activity_node(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    group_id: &str,
    node_idx: usize,
    node: &ActivityNode<'_>,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let cell = match node {
        ActivityNode::Reasoning(item) => build_reasoning_cell(s, k, t, item, ctx),
        ActivityNode::ToolCluster { items, .. } => {
            let mut steps = items.iter().map(|item| build_step_cell(s, k, t, item, ctx));
            match (steps.next(), items.len()) {
                (Some(only), 1) => only,
                (first, _) => col().w_full().children(first).children(steps).gap(0.0),
            }
        }
    };
    cell.key(format!("{group_id}:node:{node_idx}"))
}

/// Tokens whose base ink is the muted ink, so reasoning markdown reads as quiet thinking.
fn muted_tokens(t: &ThemeTokens) -> ThemeTokens {
    ThemeTokens {
        text_base: t.text_muted,
        ..*t
    }
}

/// The first line of reasoning with inline emphasis markers dropped, for its cut-down row.
fn reasoning_first_line(content: &str) -> String {
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    line.trim_start_matches('#')
        .trim()
        .replace("**", "")
        .replace("__", "")
}

fn build_reasoning_cell(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let FeedItem::Reasoning {
        id,
        content,
        mode,
        streaming,
        ..
    } = item
    else {
        return col().w_full();
    };
    let default_open = *streaming || content.chars().count() <= REASONING_OPEN_CHARS;
    let open = s.chat_ui.is_reasoning_open(id, default_open);
    let body = if content.trim().is_empty() {
        text(
            if mode.is_empty() {
                "Thinking"
            } else {
                mode.as_str()
            }
            .to_string(),
        )
        .font(trace_font(t))
        .color(t.text_muted)
    } else if open {
        let quiet = muted_tokens(t);
        desktop_markdown(
            k,
            &quiet,
            content,
            &format!("reason:{id}"),
            false,
            *streaming,
            s.effective_reduce_motion(),
            ctx.workspace_id,
            ctx.workspace_path,
            &[],
            ctx.external_cache.clone(),
            activity_markdown_hooks(s, ctx.copied_key),
        )
    } else {
        text(reasoning_first_line(content))
            .font(trace_font(t))
            .color(t.text_muted)
            .truncate()
            .w_full()
            .min_w(0.0)
    };
    let toggle_id = id.clone();
    TraceNote::new(col().key(format!("reason:{id}")).w_full().child(body))
        .open(open)
        .label(if mode.is_empty() {
            "Thinking"
        } else {
            mode.as_str()
        })
        .on_toggle(move |s: &mut AppState| s.chat_ui.toggle_reasoning(&toggle_id, open))
        .build(k, t)
}

/// The status word after a step's object, if any: failures and denials in danger ink, a
/// pending approval as "Review".
fn step_status_word(
    status: ToolRunStatus,
    awaiting_approval: bool,
) -> Option<(&'static str, Tone)> {
    if awaiting_approval {
        return Some(("Review", Tone::Danger));
    }
    match status {
        ToolRunStatus::Failed => Some(("Failed", Tone::Danger)),
        ToolRunStatus::Declined => Some(("Denied", Tone::Danger)),
        _ => None,
    }
}

/// A step's object, falling back to the tool's own title for tools whose input names nothing.
fn step_display_object(
    kind: StepKind,
    tool_name: &str,
    input: &Value,
    title: Option<&str>,
) -> String {
    let object = step_object(kind, tool_name, input);
    if object.is_empty() && matches!(kind, StepKind::Other | StepKind::Subagent) {
        title.unwrap_or_default().to_string()
    } else {
        object
    }
}

fn build_step_cell(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let FeedItem::Tool {
        id,
        tool_name,
        title,
        status,
        input,
        output,
        diff,
        timestamp_ms,
        completed_at_ms,
        ..
    } = item
    else {
        return col().w_full();
    };

    let kind = step_kind(tool_name);
    let awaiting_approval = ctx.pending_interactions.iter().any(|p| match p {
        ChatInteraction::CommandApproval { item_id, .. }
        | ChatInteraction::FileChangeApproval { item_id, .. } => item_id == id,
        ChatInteraction::UserInput { .. } => false,
    });
    let default_open = awaiting_approval || matches!(status, ToolRunStatus::Failed);
    let expanded = s.chat_ui.is_tool_expanded(id, default_open);
    let agent_ref = extract_child_agent_ref(tool_name, input, output.as_ref(), ctx.agents);

    let mut object = step_display_object(kind, tool_name, input, title.as_deref());
    // A subagent reads as its title when the thread knows it, else as its task.
    if let Some((_, Some(agent_title))) = &agent_ref
        && (object.is_empty() || kind == StepKind::Subagent)
    {
        object = agent_title.clone();
    }
    let (added, removed) =
        tool_line_stats(tool_name, input, output.as_ref(), diff.as_deref()).unwrap_or_default();

    let mut step = TraceStep::new(step_verb(kind, tool_name, *status))
        .object(object)
        .diff_stat(added, removed);
    if let Some((word, tone)) = step_status_word(*status, awaiting_approval) {
        step = step.status(word, tone);
    }
    if let Some(end_ms) = completed_at_ms
        && *timestamp_ms > 0
        && *end_ms > *timestamp_ms
        && end_ms - timestamp_ms >= 500
    {
        step = step.help(format!(
            "Took {}",
            format_duration_compact(end_ms - timestamp_ms)
        ));
    }

    step = match agent_ref {
        // A subagent step opens the subagent's own detail view.
        Some((agent_id, agent_title)) if !expanded => {
            step.opens().on_toggle(move |s: &mut AppState| {
                s.dispatch(Action::Shell(ShellAction::SetContextSidebarOpen(false)));
                s.dispatch(Action::Chat(ChatAction::OpenAgentViewer {
                    agent_id: agent_id.clone(),
                    title: agent_title.clone(),
                }));
            })
        }
        _ => {
            let toggle_id = id.clone();
            let toggle_thread_id = ctx.thread_id.to_string();
            step = step.open(expanded).on_toggle(move |s: &mut AppState| {
                s.chat_ui.toggle_tool(&toggle_id, expanded);
                if !expanded {
                    ensure_tool_diff_state_loaded(s, &toggle_thread_id, &toggle_id);
                }
            });
            if expanded {
                step.body(build_step_body(s, k, t, kind, item, ctx))
            } else {
                step
            }
        }
    };
    step.build(k, t).key(format!("tool:{id}"))
}

/// What an opened step shows in its cell: its error, then by kind a command block and output, a
/// read's path and image, an edit's diff, or the tool's formatted fields; then any images the
/// tool returned, a truncation note, and the raw JSON disclosure.
fn build_step_body(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    kind: StepKind,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let FeedItem::Tool {
        id,
        tool_name,
        status,
        input,
        output,
        error,
        diff,
        output_truncated,
        ..
    } = item
    else {
        return col().w_full();
    };
    let formatted = format_tool_card(tool_name, input, output.as_ref(), error.as_deref(), *status);
    let motion = s.motion_tokens();
    let mut body = col()
        .key(format!("tool-details:{id}"))
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .transition(motion.disclosure_body_transition())
        .motion_intent(motion.overshoot_intent());

    if let Some(err_msg) = error.as_deref().filter(|e| !e.trim().is_empty()) {
        body = body.child(
            row()
                .key("error")
                .w_full()
                .items_start()
                .gap(layout::SPACE_SM)
                .child(icon(&icons::ALERT, 14.0).color(t.danger).mt(3.0))
                .child(
                    text(err_msg.trim().to_string())
                        .font(trace_font(t))
                        .color(t.danger)
                        .wrap()
                        .selectable(true)
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }

    let mut skip: Vec<&str> = vec!["Error"];
    let mut images_shown = false;
    match kind {
        StepKind::Command => {
            if let Some(cmd) = command_line(input) {
                body = body.child(command_block(k, t, &cmd));
            }
            if let Some(out) = output.as_ref().and_then(tool_text_output) {
                body = body.child(trace_output(t, truncate_text(&out, OUTPUT_PREVIEW_LIMIT)));
            }
            let meta: Vec<String> = formatted
                .details
                .iter()
                .filter(|(label, _)| matches!(label.as_str(), "Exit code" | "Directory"))
                .map(|(label, value)| format!("{label} {value}"))
                .collect();
            if !meta.is_empty() {
                body = body.child(
                    text(meta.join(" · "))
                        .font(t.ui_small)
                        .color(t.text_muted)
                        .truncate()
                        .w_full(),
                );
            }
            skip.extend(["Command", "Exit code", "Directory"]);
        }
        StepKind::Read => {
            if let Some(path) = tool_file_path(input) {
                body = body.child(trace_detail_text(t, middle_truncate_path(path, 160)));
            }
            if let Some(images) = build_native_tool_images(
                output.as_ref(),
                ctx.workspace_path,
                ctx.external_cache.as_deref(),
                t,
                &format!("tool:{id}"),
            ) {
                body = body.child(images);
                images_shown = true;
            } else if let Some(path) = image_read_path(tool_name, input)
                && let Some(img) =
                    decode_image_from_uri(path, ctx.workspace_path, ctx.external_cache.as_deref())
            {
                body = body.child(image_frame(t, &img, path));
                images_shown = true;
            }
            skip.push("Path");
        }
        StepKind::Edit | StepKind::Create => {
            skip.push("File");
        }
        _ => {}
    }

    let detail_rows: Vec<El> = formatted
        .details
        .iter()
        .enumerate()
        .filter(|(_, (label, _))| !skip.contains(&label.as_str()))
        .map(|(d_idx, (label, value))| {
            row()
                .key(format!("tool:{id}:det:{d_idx}"))
                .w_full()
                .items_start()
                .gap(layout::SPACE_MD)
                .child(
                    text(label.clone())
                        .font(trace_font(t))
                        .color(t.text_muted)
                        .w(104.0)
                        .shrink(),
                )
                .child(
                    text(value.clone())
                        .dir(Direction::Ltr)
                        .font(trace_mono(t))
                        .color(t.text_base)
                        .wrap_anywhere()
                        .selectable(true)
                        .grow(1.0)
                        .min_w(0.0),
                )
        })
        .collect();
    if !detail_rows.is_empty() {
        body = body.child(col().w_full().gap(6.0).children(detail_rows));
    }

    if !images_shown
        && let Some(images_node) = build_native_tool_images(
            output.as_ref(),
            ctx.workspace_path,
            ctx.external_cache.as_deref(),
            t,
            &format!("tool:{id}"),
        )
    {
        body = body.child(images_node);
    }

    if *output_truncated {
        body = body.child(text("Output truncated").font(t.ui_small).color(t.warning));
    }

    let current_fp = tool_diff_fingerprint(tool_name, input, output.as_ref(), diff.as_deref());
    let cached_diff_fresh = s.chat_ui.tool_diff_states.contains_key(id)
        && s.chat_ui.tool_diff_fingerprints.get(id).copied() == Some(current_fp);
    if cached_diff_fresh {
        body = body.child(build_diff_section_interactive(s, k, t, id));
    } else if let Some(files) =
        extract_tool_diff(tool_name, input, output.as_ref(), diff.as_deref())
    {
        body = body.child(build_diff_section_preview(k, t, id, current_fp, &files));
    }

    body.child(build_raw_io_section(
        s,
        k,
        t,
        id,
        input,
        output.as_ref(),
        ctx.copied_key,
    ))
}

/// A decoded image in the trace: bordered, rounded, at most 420 pt wide.
fn image_frame(t: &ThemeTokens, img: &rune::Image, label: &str) -> El {
    let natural_w = img.size().map(|[w, _]| w as f32).unwrap_or(320.0);
    el().role("image")
        .label(label)
        .w_full()
        .max_w(natural_w.min(420.0))
        .max_h(280.0)
        .pixels_fit(img.pixels(), SurfaceFit::Fit)
        .radius(layout::RADIUS_MD)
        .clip_rounded(layout::RADIUS_MD)
        .border(1.0, t.border_muted)
}

fn build_native_tool_images(
    output: Option<&Value>,
    workspace_path: Option<&str>,
    external_cache: Option<&ImageCache>,
    t: &ThemeTokens,
    key_prefix: &str,
) -> Option<El> {
    let images = output?.get("images")?.as_array()?;
    if images.is_empty() {
        return None;
    }
    let mut wrap = col().w_full().gap(6.0);
    let mut rendered = 0usize;
    for (idx, image) in images.iter().take(6).enumerate() {
        let src = image
            .get("data")
            .and_then(Value::as_str)
            .filter(|data| !data.is_empty())
            .map(|data| {
                let mime = image
                    .get("mimeType")
                    .or_else(|| image.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png");
                format!("data:{mime};base64,{data}")
            })
            .or_else(|| {
                image
                    .get("uri")
                    .and_then(Value::as_str)
                    .filter(|uri| !uri.is_empty())
                    .map(str::to_string)
            });
        let Some(src) = src else { continue };
        let label = image
            .get("title")
            .or_else(|| image.get("sourceUrl"))
            .or_else(|| image.get("url"))
            .and_then(Value::as_str)
            .unwrap_or("Search image");
        let frame = if let Some(img) = decode_image_from_uri(&src, workspace_path, external_cache) {
            image_frame(t, &img, label)
        } else {
            row()
                .w_full()
                .items_center()
                .gap(6.0)
                .px(8.0)
                .py(7.0)
                .radius(layout::RADIUS_MD)
                .fill(t.fill_soft)
                .child(icon(&icons::IMAGE, 13.0).color(t.text_faint))
                .child(
                    text(format!("Image unavailable: {label}"))
                        .font(t.ui_small)
                        .color(t.text_muted)
                        .truncate(),
                )
        };
        let mut cell = col()
            .key(format!("{key_prefix}:img:{idx}"))
            .w_full()
            .gap(3.0)
            .child(frame);
        if label != "Search image" {
            cell = cell.child(
                text(label.to_string())
                    .font(t.ui_small)
                    .color(t.text_muted)
                    .truncate(),
            );
        }
        wrap = wrap.child(cell);
        rendered += 1;
    }
    (rendered > 0).then_some(wrap)
}

fn diff_meta_counts(files: &[FileDiff]) -> (usize, usize) {
    let total_lines: usize = files
        .iter()
        .map(|f| f.hunks.iter().map(|h| h.lines.len() + 2).sum::<usize>() + 2)
        .sum();
    (files.len(), total_lines)
}

fn find_tool_item_in_state<'a>(
    s: &'a AppState,
    thread_id: &str,
    tool_id: &str,
) -> Option<&'a FeedItem> {
    let find_in = |feed: &'a [FeedItem]| {
        feed.iter()
            .rev()
            .find(|item| matches!(item, FeedItem::Tool { id, .. } if id == tool_id))
    };
    if let Some(agent_id) = thread_id.strip_prefix("agent:") {
        if let Some(rt) = s.thread_runtime_by_id.get(agent_id)
            && let Some(found) = find_in(&rt.feed)
        {
            return Some(found);
        }
        if let Some(viewer) = s.agent_viewer.as_ref()
            && let Some(rt) = s.thread_runtime_by_id.get(&viewer.thread_id)
            && let Some(feed) = rt.agent_run_feeds.get(agent_id)
            && let Some(found) = find_in(feed)
        {
            return Some(found);
        }
    }
    s.thread_runtime_by_id
        .get(thread_id)
        .and_then(|rt| find_in(&rt.feed))
}

fn ensure_tool_diff_state_loaded(s: &mut AppState, thread_id: &str, tool_id: &str) {
    let inspected = find_tool_item_in_state(s, thread_id, tool_id).and_then(|item| match item {
        FeedItem::Tool {
            tool_name,
            input,
            output,
            diff,
            ..
        } => Some((
            tool_diff_fingerprint(tool_name, input, output.as_ref(), diff.as_deref()),
            extract_tool_diff(tool_name, input, output.as_ref(), diff.as_deref()),
        )),
        _ => None,
    });
    let Some((fp, extracted)) = inspected else {
        return;
    };
    if s.chat_ui.tool_diff_states.contains_key(tool_id)
        && s.chat_ui.tool_diff_fingerprints.get(tool_id).copied() == Some(fp)
    {
        return;
    }
    if let Some(files) = extracted {
        let meta = diff_meta_counts(&files);
        let prev_mode = s.chat_ui.tool_diff_states.get(tool_id).map(DiffState::mode);
        let mut next_state = DiffState::new(files);
        if let Some(mode) = prev_mode {
            next_state.set_mode(mode);
        }
        s.chat_ui
            .tool_diff_states
            .insert(tool_id.to_string(), next_state);
        s.chat_ui.tool_diff_meta.insert(tool_id.to_string(), meta);
        s.chat_ui
            .tool_diff_fingerprints
            .insert(tool_id.to_string(), fp);
        s.chat_ui.bump_tool_diff_rev(tool_id);
    } else if s.chat_ui.tool_diff_states.remove(tool_id).is_some() {
        s.chat_ui.tool_diff_meta.remove(tool_id);
        s.chat_ui.tool_diff_fingerprints.remove(tool_id);
        s.chat_ui.bump_tool_diff_rev(tool_id);
    }
}

fn build_diff_section_interactive(s: &AppState, k: &Kit, t: &ThemeTokens, tool_id: &str) -> El {
    let Some(diff_state) = s.chat_ui.tool_diff_states.get(tool_id) else {
        return col().w_full();
    };
    let (file_count, total_lines) = s
        .chat_ui
        .tool_diff_meta
        .get(tool_id)
        .copied()
        .unwrap_or((1, 10));
    let bounded_h = ((total_lines as f32) * 20.0 + 52.0).clamp(120.0, 320.0);
    let current_mode = diff_state.mode();
    let id_unified = tool_id.to_string();
    let id_split = tool_id.to_string();
    let id_get = tool_id.to_string();
    let id_get_mut = tool_id.to_string();
    let mode_button = |label: &str, active: bool| {
        if active {
            secondary_button(label)
        } else {
            ghost_button(label)
        }
        .control_size(ControlSize::Small)
    };

    let mode_bar = row()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            text(format!(
                "{file_count} {}",
                if file_count == 1 {
                    "file changed"
                } else {
                    "files changed"
                }
            ))
            .font(trace_font(t))
            .color(t.text_muted),
        )
        .child(spacer())
        .child(
            mode_button("Unified", current_mode == DiffMode::Unified)
                .on_press(move |s: &mut AppState| {
                    if let Some(st) = s.chat_ui.tool_diff_states.get_mut(&id_unified) {
                        st.set_mode(DiffMode::Unified);
                        s.chat_ui.bump_tool_diff_rev(&id_unified);
                    }
                })
                .build(k)
                .key(format!("diff-unified:{tool_id}")),
        )
        .child(
            mode_button("Split", current_mode == DiffMode::Split)
                .on_press(move |s: &mut AppState| {
                    if let Some(st) = s.chat_ui.tool_diff_states.get_mut(&id_split) {
                        st.set_mode(DiffMode::Split);
                        s.chat_ui.bump_tool_diff_rev(&id_split);
                    }
                })
                .build(k)
                .key(format!("diff-split:{tool_id}")),
        );

    let diff_view = DiffView::new(
        move |s: &AppState| {
            s.chat_ui
                .tool_diff_states
                .get(&id_get)
                .unwrap_or(&s.chat_ui.empty_diff_state)
        },
        move |s: &mut AppState| {
            s.chat_ui
                .tool_diff_states
                .entry(id_get_mut.clone())
                .or_insert_with(|| DiffState::new(Vec::new()))
        },
    )
    .key(format!("diffview:{tool_id}"))
    // The box has a bounded height: a bar says the diff continues and how far.
    .scroll_bar(true)
    .build(s, k);

    col().w_full().gap(6.0).child(mode_bar).child(
        col()
            .w_full()
            .h(bounded_h)
            .min_h(120.0)
            .radius(COMMAND_LIKE_RADIUS)
            .clip_rounded(COMMAND_LIKE_RADIUS)
            .border(1.0, t.border_muted)
            .child(diff_view),
    )
}

/// Corner radius of the diff box, matching the trace's command block.
const COMMAND_LIKE_RADIUS: f32 = 10.0;

fn build_diff_section_preview(
    k: &Kit,
    t: &ThemeTokens,
    tool_id: &str,
    fingerprint: u64,
    files: &[FileDiff],
) -> El {
    let meta = diff_meta_counts(files);
    // Fallback compact static preview when pre-expanded before first user click.
    let init_id = tool_id.to_string();
    let init_files = files.to_vec();
    let mono = trace_mono(t);
    let mut preview = col()
        .w_full()
        .gap(4.0)
        .px(layout::SPACE_MD)
        .py(10.0)
        .radius(COMMAND_LIKE_RADIUS)
        .border(1.0, t.border_muted)
        .child(
            row()
                .w_full()
                .items_center()
                .child(text("Changes").font(trace_font(t)).color(t.text_muted))
                .child(spacer())
                .child(
                    secondary_button("Interactive diff")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            let prev_mode = s
                                .chat_ui
                                .tool_diff_states
                                .get(&init_id)
                                .map(DiffState::mode);
                            let mut next_state = DiffState::new(init_files.clone());
                            if let Some(mode) = prev_mode {
                                next_state.set_mode(mode);
                            }
                            s.chat_ui
                                .tool_diff_states
                                .insert(init_id.clone(), next_state);
                            s.chat_ui.tool_diff_meta.insert(init_id.clone(), meta);
                            s.chat_ui
                                .tool_diff_fingerprints
                                .insert(init_id.clone(), fingerprint);
                            s.chat_ui.bump_tool_diff_rev(&init_id);
                        })
                        .build(k)
                        .key(format!("diff-open:{tool_id}")),
                ),
        );

    for file in files.iter().take(2) {
        let path_lbl = file
            .new_path
            .as_deref()
            .or(file.old_path.as_deref())
            .unwrap_or("file");
        preview = preview.child(
            text(middle_truncate_path(path_lbl, 64))
                .font(trace_font(t))
                .color(t.text_base),
        );
        if let Some(hunk) = file.hunks.first() {
            for line in hunk.lines.iter().take(12) {
                let (prefix, color) = match line.kind {
                    LineKind::Added => ("+", t.success),
                    LineKind::Removed => ("-", t.danger),
                    LineKind::Context => (" ", t.text_muted),
                };
                preview = preview.child(
                    text(format!("{prefix}{}", line.text))
                        .dir(Direction::Ltr)
                        .font(mono)
                        .color(color)
                        .truncate()
                        .w_full(),
                );
            }
        }
    }
    preview
}

fn build_raw_io_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    tool_id: &str,
    input: &Value,
    output: Option<&Value>,
    copied_key: Option<&str>,
) -> El {
    let open = s.chat_ui.expanded_raw_io.contains(tool_id);
    let toggle_id = tool_id.to_string();

    let mut root = col().w_full().gap(6.0).child(
        row().w_full().items_center().child(
            quiet_button(if open {
                "Hide raw JSON"
            } else {
                "Show raw JSON"
            })
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                if !s.chat_ui.expanded_raw_io.remove(&toggle_id) {
                    s.chat_ui.expanded_raw_io.insert(toggle_id.clone());
                }
            })
            .build(k)
            .key(format!("raw-toggle:{tool_id}")),
        ),
    );

    if !open {
        return root;
    }

    #[derive(Serialize)]
    struct RawToolPayload<'a> {
        input: &'a Value,
        output: &'a Value,
    }
    let payload = RawToolPayload {
        input,
        output: output.unwrap_or(&Value::Null),
    };
    let pretty = serde_json::to_string_pretty(&payload)
        .unwrap_or_else(|_| serde_json::to_string(&payload).unwrap_or_default());
    let truncated = truncate_text(&pretty, RAW_JSON_PREVIEW_LIMIT);
    let copy_key = format!("tool:{tool_id}:raw");
    let copied = copied_key == Some(copy_key.as_str());
    let copy_payload = pretty;
    let copy_key_cb = copy_key.clone();

    root = root.child(
        col()
            .dir(Direction::Ltr)
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .px(layout::SPACE_MD)
            .py(10.0)
            .radius(COMMAND_LIKE_RADIUS)
            .border(1.0, t.border_muted)
            .border_layout()
            .clip_rounded(COMMAND_LIKE_RADIUS)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .child(text("Raw payload").font(trace_font(t)).color(t.text_muted))
                    .child(spacer())
                    .child(
                        ghost_button(if copied { "Copied" } else { "Copy JSON" })
                            .control_size(ControlSize::Small)
                            .icon(if copied { k.glyph.check } else { k.glyph.copy })
                            .on_press_tx(move |s: &mut AppState, tx: &mut Tx| {
                                tx.copy(&copy_payload);
                                s.chat_ui.mark_copied(&copy_key_cb, s.now_secs);
                            })
                            .build(k)
                            .key(copy_key),
                    ),
            )
            .child(
                text(truncated)
                    .font(trace_mono(t))
                    .color(t.text_base)
                    .wrap_anywhere()
                    .selectable(true)
                    .w_full()
                    .min_w(0.0),
            ),
    );

    root
}

/// The child agent a subagent tool started or waited on: `(agent_id, title)`.
pub(super) fn extract_child_agent_ref(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    agents: &[ThreadAgentSummary],
) -> Option<(String, Option<String>)> {
    if !super::model::ascii_contains_ignore_case(tool_name, "agent") {
        return None;
    }
    let id_from_val = |v: &Value| -> Option<String> {
        v.as_object().and_then(|obj| {
            ["agentId", "agent_id", "id"]
                .into_iter()
                .find_map(|key| obj.get(key).and_then(Value::as_str))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
    };

    let agent_id = output
        .and_then(id_from_val)
        .or_else(|| id_from_val(input))?;
    let title = agents
        .iter()
        .find(|a| a.agent_id == agent_id)
        .map(|a| a.title.clone().unwrap_or_else(|| a.name.clone()));
    Some((agent_id, title))
}

fn activity_markdown_hooks(s: &AppState, copied_key: Option<&str>) -> MarkdownHooks {
    let copied_owned = copied_key.map(str::to_owned);
    MarkdownHooks {
        is_copied: Some(Rc::new({
            let copied_cb = copied_owned.clone();
            move |key: &str| copied_cb.as_deref() == Some(key)
        })),
        active_copied_key: copied_owned,
        on_copy: Some(Rc::new(|s: &mut AppState, key: String, _tx: &mut Tx| {
            s.chat_ui.mark_copied(&key, s.now_secs);
        })),
        on_citation_click: None,
        math_waker: s.services.waker.clone(),
        math_scale: Some((2.0 * s.ui_scale).clamp(2.0, 4.0)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_child_agent_ref_matches_agent_tools_and_titles() {
        let agents = vec![ThreadAgentSummary {
            agent_id: "sub-42".into(),
            name: "researcher".into(),
            title: Some("Code Explorer".into()),
            ..Default::default()
        }];
        let found = extract_child_agent_ref(
            "spawnAgent",
            &json!({"task": "check"}),
            Some(&json!({"agentId": "sub-42"})),
            &agents,
        );
        assert_eq!(
            found,
            Some(("sub-42".to_string(), Some("Code Explorer".to_string())))
        );
        assert_eq!(
            extract_child_agent_ref("read_file", &json!({"id": "sub-42"}), None, &agents),
            None
        );
    }

    #[test]
    fn reasoning_first_line_drops_markdown_emphasis() {
        assert_eq!(
            reasoning_first_line("\n**Evaluating the patch** The button still uses it.\nMore"),
            "Evaluating the patch The button still uses it."
        );
        assert_eq!(reasoning_first_line("## Plan\nstep"), "Plan");
    }

    #[test]
    fn ensure_tool_diff_state_loaded_invalidates_when_tool_diff_updates() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        let rt = s.thread_runtime_by_id.entry("th-1".into()).or_default();
        rt.push_feed_item(FeedItem::Tool {
            id: "call-1".into(),
            tool_name: "edit".into(),
            title: None,
            call_id: None,
            status: ToolRunStatus::Running,
            input: json!({
                "file_path": "src/a.rs",
                "old_string": "old_v1",
                "new_string": "new_v1"
            }),
            output: None,
            error: None,
            diff: Some(
                "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,1 @@\n-old_v1\n+new_v1\n".into(),
            ),
            streaming: true,
            timestamp_ms: 1,
            completed_at_ms: None,
            output_truncated: false,
        });

        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1");
        let rev_1 = s.chat_ui.tool_diff_rev.get("call-1").copied().unwrap_or(0);
        let fp_1 = s.chat_ui.tool_diff_fingerprints.get("call-1").copied();
        assert!(fp_1.is_some());

        // Calling again without changes must be a no-op (preserve rev).
        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1");
        assert_eq!(s.chat_ui.tool_diff_rev.get("call-1").copied(), Some(rev_1));

        // Update tool diff live and verify DiffState refreshes with a new fingerprint and rev.
        if let Some(FeedItem::Tool { diff, .. }) = s
            .thread_runtime_by_id
            .get_mut("th-1")
            .and_then(|r| r.feed.get_mut(0))
        {
            *diff = Some(
                "--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,1 +1,2 @@\n-old_v1\n+new_v2\n+extra_line\n"
                    .into(),
            );
        }
        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1");
        let rev_2 = s.chat_ui.tool_diff_rev.get("call-1").copied().unwrap_or(0);
        let fp_2 = s.chat_ui.tool_diff_fingerprints.get("call-1").copied();
        assert!(rev_2 > rev_1, "updated diff must bump tool_diff_rev");
        assert_ne!(fp_1, fp_2, "updated diff must update fingerprint");
    }
}
