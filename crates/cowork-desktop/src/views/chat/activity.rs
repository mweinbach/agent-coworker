//! The activity trace in the chat feed: one quiet summary line per group of reasoning and tool
//! steps ("Read 8 files, ran a command, 1 failed ›"), opening onto an outlined card whose
//! hairline-divided cells are the group's reasoning notes and steps. A step opens in place to its
//! detail: a command block and output, a read's path and image, an edit's diff, or the tool's
//! formatted fields, plus its error and raw JSON. Built from `views::base::trace`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{Direction, El, ImageCache, Tx, col, el, icon, memo, row, spacer, text};
use rune_kit::diff::{DiffMode, DiffState, DiffView, FileDiff, LineKind};
use rune_kit::{ControlSize, Kit, Spinner};
use serde::Serialize;
use serde_json::Value;

use crate::actions::{Action, ChatAction, ShellAction};
use crate::state::{AppState, ChatInteraction, FeedItem, ThreadAgentSummary, ToolRunStatus};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::trace::{WORKING_SLOT, code_block, trace_font, trace_mono};
use crate::views::base::{
    Tone, TraceNote, TraceStep, TraceSummary, command_block, ghost_button, quiet_button,
    secondary_button, trace_card, trace_detail_text, trace_output,
};

use cowork_protocol::code_mode::is_code_mode_tool_name;

use super::attachments::{decode_image_from_uri, fitted_image, image_placeholder};
use super::icons;
use super::markdown::{MarkdownHooks, desktop_markdown};
use super::model::{
    ActivityGroup, StepKind, active_child_agent_labels, ascii_contains_ignore_case,
    awaiting_tool_approval, code_mode_step_id, command_line, command_script, extract_tool_diff,
    format_duration_compact, format_parsed_code_mode_summary_name, format_tool_card,
    group_line_stats, has_runtime_code_mode_children, image_read_path, item_is_streaming,
    item_timestamp_ms, legacy_code_mode_calls, middle_truncate_path, parse_code_mode_step_id,
    step_kind, step_object, step_verb, tool_code_preview, tool_diff_fingerprint, tool_file_path,
    tool_line_stats, tool_text_output, truncate_text,
};
use super::row_version::{
    hash_activity_item_ui, hash_feed_item_or_rev, item_has_images, item_has_math, resolve_item_rev,
    row_copied_key,
};

/// Safe pretty-printed JSON budget rendered directly inside the bounded scrollable raw payload
/// viewer; covers max `html_render` HTML (64 KiB) and `codeMode` scripts (32 KiB) intact.
const RAW_JSON_SAFE_LIMIT: usize = 100_000;
/// Progressive per-string character caps applied only when a raw payload exceeds
/// `RAW_JSON_SAFE_LIMIT`, keeping top-level keys (`input`, `output`, `error`) valid and visible.
const RAW_JSON_FIELD_LIMITS: [usize; 4] = [8_000, 2_000, 500, 200];
/// Safe unescaped source preview budget inside the bounded code viewer.
const CODE_PREVIEW_SAFE_LIMIT: usize = 100_000;
/// Maximum height of formatted Code Mode / Visualize previews before internal scrolling.
const CODE_PREVIEW_MAX_HEIGHT: f32 = 280.0;
/// Maximum height of the raw JSON payload viewer body before internal scrolling.
const RAW_JSON_MAX_HEIGHT: f32 = 340.0;
/// Characters of command output shown under a command block.
const OUTPUT_PREVIEW_LIMIT: usize = 8_000;
/// Reasoning up to this long shows in full by default; longer reasoning starts cut to a line.
const REASONING_OPEN_CHARS: usize = 400;

/// Context passed into `build_activity_group_card`.
pub(super) struct ActivityCardContext<'a> {
    pub thread_key: &'a str,
    pub thread_id: &'a str,
    pub is_agent_viewer: bool,
    pub workspace_id: Option<&'a str>,
    pub workspace_path: Option<&'a str>,
    pub feed: &'a [FeedItem],
    pub item_revs: &'a [u64],
    pub pending_interactions: &'a [ChatInteraction],
    pub agents: &'a [ThreadAgentSummary],
    pub external_cache: Option<Arc<ImageCache>>,
    pub copied_key: Option<&'a str>,
    pub shared_version: u64,
    /// Carries the trailing live turn's opening user-message timestamp so the live group header
    /// displays turn elapsed time while no tool is running.
    pub inline_turn_started_at_ms: Option<i64>,
}

impl ActivityCardContext<'_> {
    fn developer_mode(&self, s: &AppState) -> bool {
        s.desktop_settings.developer_mode && !self.is_agent_viewer
    }

    /// A settled card and a settled step within a live card depend on the same item state.
    fn version(&self, s: &AppState, indices: &[usize], state: impl Hash) -> u64 {
        let mut h = DefaultHasher::new();
        (
            self.shared_version,
            self.developer_mode(s),
            state,
            indices.len(),
        )
            .hash(&mut h);
        let mut uses_agents = false;
        for &index in indices {
            let item = &self.feed[index];
            let rev = resolve_item_rev(self.feed, self.item_revs, index);
            hash_feed_item_or_rev(item, rev, &mut h);
            row_copied_key(self.copied_key, item).hash(&mut h);
            hash_activity_item_ui(&s.chat_ui, item, &mut h);
            if let FeedItem::Tool { id, tool_name, .. } = item {
                awaiting_tool_approval(self.pending_interactions, id).hash(&mut h);
                uses_agents |= ascii_contains_ignore_case(tool_name, "agent");
                if is_code_mode_tool_name(tool_name) {
                    has_runtime_code_mode_children(self.feed, index, id).hash(&mut h);
                }
            }
            if item_has_math(item) {
                super::math::raster_generation().hash(&mut h);
            }
            if item_has_images(item) {
                super::attachments::image_decode_generation().hash(&mut h);
            }
        }
        if uses_agents {
            self.agents.hash(&mut h);
        }
        h.finish()
    }
}

fn live_group_phrase(
    group: &ActivityGroup,
    ctx: &ActivityCardContext<'_>,
    developer_mode: bool,
) -> String {
    let active_agents = active_child_agent_labels(ctx.agents);
    let action = group.current_action_for_mode(ctx.feed, developer_mode);
    match active_agents.len() {
        0 => action,
        _ if action != "Thinking" => action,
        1 => "Running subagent".to_string(),
        n => format!("Running {n} subagents"),
    }
}

/// Only mounted cards need summaries. Keep live cards and interactive diffs responsive while
/// reusing their settled steps; an entirely settled card can be reused as a unit.
pub(super) fn build_activity_group_card(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    key: &str,
    group: &ActivityGroup,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let developer_mode = ctx.developer_mode(s);
    let expanded = s
        .chat_ui
        .is_activity_expanded(&group.id, group.default_open);
    let group_user_opened =
        s.chat_ui.expanded_activity_groups.get(&group.id).copied() == Some(true);
    let keep_reasoning_open = group.is_live && group_user_opened;
    let single_reasoning_group = group.indices.len() == 1
        && matches!(ctx.feed[group.indices[0]], FeedItem::Reasoning { .. });
    let open_diff = |item: &FeedItem| s.chat_ui.has_open_diff(item, ctx.pending_interactions);
    let interactive = group.is_live
        || (expanded
            && !s.chat_ui.tool_diff_states.is_empty()
            && group.items(ctx.feed).any(open_diff));
    let build = || {
        let mut card = col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .max_w(768.0)
            .gap(layout::SPACE_SM)
            .child(build_group_summary(s, k, t, group, expanded, ctx));

        if expanded {
            let motion = s.motion_tokens();
            let fold_spring = motion.fold_spring();
            let mut cells = Vec::with_capacity(group.indices.len() + usize::from(group.is_live));
            for (pos, &index) in group.indices.iter().enumerate() {
                let item = &ctx.feed[index];
                let can_memo = interactive && !item_is_streaming(item) && !open_diff(item);
                if let FeedItem::Tool {
                    id,
                    tool_name,
                    status,
                    input,
                    output,
                    error,
                    streaming,
                    timestamp_ms,
                    completed_at_ms,
                    output_truncated,
                    ..
                } = item
                {
                    let has_children = has_runtime_code_mode_children(ctx.feed, index, id);
                    let parsed =
                        legacy_code_mode_calls(tool_name, input, has_children, developer_mode);
                    let total = parsed.len();
                    if total > 0
                        && !(total > 1
                            && matches!(status, ToolRunStatus::Failed | ToolRunStatus::Declined))
                    {
                        let script = command_script(input);
                        for (sub, call) in parsed.into_iter().enumerate() {
                            let cell_key = format!("{}:node:{pos}:{sub}", group.id);
                            let build_sub = || {
                                let synthetic = FeedItem::Tool {
                                    id: code_mode_step_id(id, sub, total),
                                    tool_name: call.tool_name,
                                    title: None,
                                    call_id: None,
                                    status: *status,
                                    input: call.input,
                                    output: None,
                                    error: (total == 1).then(|| error.clone()).flatten(),
                                    diff: None,
                                    streaming: *streaming,
                                    timestamp_ms: *timestamp_ms,
                                    completed_at_ms: *completed_at_ms,
                                    output_truncated: *output_truncated,
                                };
                                let extra = ParsedCodeModeExtra {
                                    script,
                                    raw_input: input,
                                    raw_output: output.as_ref(),
                                    raw_error: error.as_deref(),
                                    script_default_open: matches!(
                                        status,
                                        ToolRunStatus::Failed | ToolRunStatus::Declined
                                    ),
                                };
                                build_step_cell_inner(
                                    s,
                                    k,
                                    t,
                                    &synthetic,
                                    ctx,
                                    &cell_key,
                                    None,
                                    Some(extra),
                                )
                                .key(cell_key.as_str())
                                .fold_glide(fold_spring)
                                .fold_feather(12.0)
                            };
                            cells.push(if can_memo {
                                memo(
                                    cell_key.as_str(),
                                    ctx.version(s, &[index], (pos, sub, keep_reasoning_open)),
                                    build_sub,
                                )
                            } else {
                                build_sub()
                            });
                        }
                        continue;
                    }
                    if total > 1 {
                        let cell_key = format!("{}:node:{pos}", group.id);
                        let summary_name = format_parsed_code_mode_summary_name(&parsed);
                        let build_cell = || {
                            build_step_cell_inner(
                                s,
                                k,
                                t,
                                item,
                                ctx,
                                &cell_key,
                                Some(&summary_name),
                                None,
                            )
                            .key(cell_key.as_str())
                            .fold_glide(fold_spring)
                            .fold_feather(12.0)
                        };
                        cells.push(if can_memo {
                            memo(
                                cell_key.as_str(),
                                ctx.version(s, &[index], (pos, keep_reasoning_open)),
                                build_cell,
                            )
                        } else {
                            build_cell()
                        });
                        continue;
                    }
                }
                let cell_key = format!("{}:node:{pos}", group.id);
                let build_cell = || {
                    let cell = match item {
                        FeedItem::Reasoning { .. } => build_reasoning_cell(
                            s,
                            k,
                            t,
                            item,
                            ctx,
                            &cell_key,
                            keep_reasoning_open,
                            single_reasoning_group,
                        ),
                        _ => build_step_cell(s, k, t, item, ctx, &cell_key),
                    };
                    cell.key(cell_key.as_str())
                        .fold_glide(fold_spring)
                        .fold_feather(12.0)
                };
                let cell = if can_memo {
                    memo(
                        cell_key.as_str(),
                        ctx.version(s, &[index], (pos, keep_reasoning_open)),
                        build_cell,
                    )
                } else {
                    build_cell()
                };
                cells.push(cell);
            }
            if group.is_live {
                let phrase = live_group_phrase(group, ctx, developer_mode);
                let footer_label = if let Some(FeedItem::Tool { timestamp_ms, .. }) =
                    group.active_tool(ctx.feed)
                    && *timestamp_ms > 0
                {
                    let tool_elapsed =
                        ((s.live_clock_secs() * 1000.0) as i64 - *timestamp_ms).max(0);
                    if tool_elapsed >= 1000 {
                        format!("{phrase}… {}", format_duration_compact(tool_elapsed))
                    } else {
                        format!("{phrase}…")
                    }
                } else {
                    format!("{phrase}…")
                };
                cells.push(
                    row()
                        .key(format!("{}:live-footer", group.id))
                        .w_full()
                        .min_w(0.0)
                        .center_y()
                        .gap(layout::SPACE_SM)
                        .px(12.0)
                        .py(8.0)
                        .child(Spinner::new().size(14.0).color(t.text_muted).build(k))
                        .child(
                            text(footer_label)
                                .font(trace_font(t))
                                .color(t.text_muted)
                                .truncate()
                                .shrink()
                                .min_w(0.0),
                        ),
                );
            }
            // Nest a `fold_growth_spec` stack inside the outer `fold_glide` row so toggling the
            // group header folds `card` smoothly AND toggling individual notes, steps, or raw
            // payloads folds their own cell height smoothly in flow without `RowLayout::Snaps`
            // collapsing descendants instantaneously.
            let body_tr = motion.fold_body_transition();
            let body = trace_card(t, cells)
                .key(format!("group-body:{}", group.id))
                .growth(motion.fold_growth_spec());
            card = card.child(if group.is_live {
                row()
                    .key(format!("group-body-row:{}", group.id))
                    .w_full()
                    .min_w(0.0)
                    .clip_rounded(0.0)
                    .transition(body_tr)
                    .child(el().w(WORKING_SLOT))
                    .child(col().grow(1.0).min_w(0.0).child(body))
            } else {
                body.transition(body_tr)
            });
        }

        // Use fold_glide (which implies arrives_whole and lands off-screen height instantly)
        // for live groups too so expanding a tall live trace doesn't crawl at Rune's
        // streaming-text speed cap.
        card.fold_glide(s.motion_tokens().fold_spring())
            .fold_feather(14.0)
    };
    if interactive {
        build()
    } else {
        memo(
            key,
            ctx.version(s, &group.indices, (expanded, group.is_retryable)),
            build,
        )
    }
}

/// The group's one-line summary: the live phrase while it runs (showing the active tool's own
/// duration, or the turn's elapsed time when no tool is running); a lone step's own line
/// ("Read  default.png"); a reasoning-only group's first line; otherwise the summary sentence.
/// All end with the group's `+N −N` and a chevron; a failed turn adds Retry.
fn build_group_summary(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    group: &ActivityGroup,
    expanded: bool,
    ctx: &ActivityCardContext<'_>,
) -> El {
    let developer_mode = ctx.developer_mode(s);
    let (added, removed) = group_line_stats(ctx.feed, &group.indices, developer_mode);
    let started_at_ms = item_timestamp_ms(&ctx.feed[group.indices[0]]);
    let mut tools = group
        .indices
        .iter()
        .copied()
        .filter(|&i| matches!(ctx.feed[i], FeedItem::Tool { .. }));
    let first_tool = tools.next();
    let has_tools = first_tool.is_some();
    let only_step = first_tool
        .filter(|_| tools.next().is_none())
        .map(|i| (i, &ctx.feed[i]));

    let mut summary = if group.is_live {
        let active_agents = active_child_agent_labels(ctx.agents);
        let phrase = live_group_phrase(group, ctx, developer_mode);
        let indicator = s.chat_ui.working_orbs.slot(ctx.is_agent_viewer).show(
            ctx.thread_id,
            t.accent,
            s.effective_reduce_motion(),
            s.app_elapsed_secs,
        );
        let mut live = TraceSummary::new(phrase).working(indicator);
        // Active tools time only their own duration. While thinking with no running tool on the
        // trailing live group, show the turn's elapsed time.
        let now_ms = (s.live_clock_secs() * 1000.0) as i64;
        if let Some(FeedItem::Tool { timestamp_ms, .. }) = group.active_tool(ctx.feed)
            && *timestamp_ms > 0
        {
            let tool_elapsed_ms = (now_ms - *timestamp_ms).max(0);
            if tool_elapsed_ms >= 1000 {
                live = live.meta(format_duration_compact(tool_elapsed_ms));
            }
        } else if let Some(turn_started_at_ms) = ctx.inline_turn_started_at_ms
            && turn_started_at_ms > 0
        {
            let turn_elapsed_ms = (now_ms - turn_started_at_ms).max(0);
            if turn_elapsed_ms >= 1000 {
                live = live.meta(format_duration_compact(turn_elapsed_ms));
            }
        }
        if !active_agents.is_empty() {
            live = live.help(active_agents.join(", "));
        }
        live
    } else if !has_tools {
        TraceSummary::new(
            reasoning_group_summary(ctx.feed, &group.indices)
                .unwrap_or_else(|| "Thought".to_string()),
        )
    } else if let Some((
        only_idx,
        FeedItem::Tool {
            id,
            tool_name,
            input,
            status,
            title,
            ..
        },
    )) = only_step
    {
        let parsed = legacy_code_mode_calls(
            tool_name,
            input,
            has_runtime_code_mode_children(ctx.feed, only_idx, id),
            developer_mode,
        );
        if parsed.len() > 1 {
            TraceSummary::new(group.summary_label_for_mode(ctx.feed, developer_mode))
        } else {
            let (eff_name, eff_input, eff_title) = match parsed.first() {
                Some(call) => (call.tool_name.as_str(), &call.input, None),
                None => (tool_name.as_str(), input, title.as_deref()),
            };
            let kind = step_kind(eff_name);
            let mut line = TraceSummary::new(step_verb(kind, eff_name, *status))
                .object(step_display_object(kind, eff_name, eff_input, eff_title));
            if let Some((word, tone)) = step_status_word(*status, false) {
                line = line.status(word, tone);
            }
            line
        }
    } else {
        TraceSummary::new(group.summary_label_for_mode(ctx.feed, developer_mode))
    };

    if !group.is_live {
        let ended_at_ms = item_timestamp_ms(&ctx.feed[group.indices[group.indices.len() - 1]]);
        let duration_ms = (ended_at_ms - started_at_ms).max(0);
        if group.is_retryable {
            summary = summary.help(if duration_ms >= 1000 {
                format!(
                    "Couldn't finish after {}",
                    format_duration_compact(duration_ms)
                )
            } else {
                "Couldn't finish".to_string()
            });
        } else if started_at_ms > 0 && duration_ms >= 1000 {
            summary = summary.help(format_duration_compact(duration_ms));
        }
    }
    if group.is_retryable && !ctx.is_agent_viewer {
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
    // Pin currently streaming reasoning notes open when the user expands a live group so they
    // don't abruptly auto-collapse to one line when streaming finishes and the next tool starts.
    let pin_reasoning_ids: Vec<String> = if !expanded && group.is_live {
        group
            .items(ctx.feed)
            .filter_map(|item| match item {
                FeedItem::Reasoning {
                    id,
                    streaming: true,
                    ..
                } if !s
                    .chat_ui
                    .expanded_reasoning_sections
                    .contains(&format!("reason:{id}:closed")) =>
                {
                    Some(id.clone())
                }
                _ => None,
            })
            .collect()
    } else {
        Vec::new()
    };
    let hdr_key = format!("group-hdr:{}", group.id);
    let keep_key = hdr_key.clone();
    let keep_thread_key = ctx.thread_key.to_string();
    let is_live = group.is_live;
    summary
        .diff_stat(added, removed)
        .open(expanded)
        .on_toggle_tx(move |s: &mut AppState, tx: &mut Tx| {
            // Keep the header anchored under the pointer so Rune's virtualized growth stack
            // runs the `fold_glide` open/close animation instead of snapping (which would leave
            // the exiting card body unclipped behind the following reply). When expanding a live
            // group while already pinned at the bottom, let `stick_bottom_stop_at` reveal it.
            if expanded || !is_live || s.chat_ui.feed_scroll(&keep_thread_key).is_detached() {
                tx.keep_on_screen(&keep_key);
            }
            if !expanded {
                for rid in &pin_reasoning_ids {
                    let closed = format!("reason:{rid}:closed");
                    if !s.chat_ui.expanded_reasoning_sections.contains(&closed) {
                        s.chat_ui
                            .expanded_reasoning_sections
                            .insert(format!("reason:{rid}:open"));
                    }
                }
            }
            s.chat_ui.toggle_activity(&toggle_id, expanded);
        })
        .build(k, t)
        .key(hdr_key)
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

/// First non-empty reasoning line in a reasoning-only group, used as its quiet summary line.
fn reasoning_group_summary(feed: &[FeedItem], indices: &[usize]) -> Option<String> {
    indices.iter().find_map(|&i| match &feed[i] {
        FeedItem::Reasoning { content, .. } => {
            let line = reasoning_first_line(content);
            (!line.is_empty()).then_some(line)
        }
        _ => None,
    })
}

#[allow(clippy::too_many_arguments)]
fn build_reasoning_cell(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
    cell_key: &str,
    keep_open: bool,
    direct: bool,
) -> El {
    let FeedItem::Reasoning {
        id,
        content,
        streaming,
        ..
    } = item
    else {
        return col().w_full();
    };
    if content.trim().is_empty() {
        return TraceNote::new(text("Thinking").font(trace_font(t)).color(t.text_muted))
            .build(k, t);
    }
    let is_short = content.chars().count() <= REASONING_OPEN_CHARS;
    // Show reasoning prose directly without a redundant "Thinking" header or chevron when:
    // - the outer summary line already represents this single reasoning item (`direct`), or
    // - the note is a short inline thought inside a multi-step card.
    if direct || is_short || *streaming || keep_open {
        let quiet = muted_tokens(t);
        let body = desktop_markdown(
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
            activity_markdown_hooks(s, row_copied_key(ctx.copied_key, item)),
        );
        return TraceNote::new(col().key(format!("reason:{id}")).w_full().child(body)).build(k, t);
    }
    let open = s.chat_ui.is_reasoning_open(id, false);
    let body = if open {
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
            activity_markdown_hooks(s, row_copied_key(ctx.copied_key, item)),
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
    let keep_key = cell_key.to_string();
    TraceNote::new(col().key(format!("reason:{id}")).w_full().child(body))
        .open(open)
        .label("Thinking")
        .body_transition(
            s.motion_tokens().fold_body_transition(),
            rune::MotionIntent::NONE,
        )
        .on_toggle_tx(move |s: &mut AppState, tx: &mut Tx| {
            tx.keep_on_screen(&keep_key);
            s.chat_ui.toggle_reasoning(&toggle_id, open);
        })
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

/// Parent `codeMode` payload attached to a statically parsed legacy/streaming step cell so its
/// disclosure still exposes the originating JavaScript script and raw JSON payload.
struct ParsedCodeModeExtra<'a> {
    script: Option<&'a str>,
    raw_input: &'a Value,
    raw_output: Option<&'a Value>,
    raw_error: Option<&'a str>,
    script_default_open: bool,
}

fn build_step_cell(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
    cell_key: &str,
) -> El {
    build_step_cell_inner(s, k, t, item, ctx, cell_key, None, None)
}

#[allow(clippy::too_many_arguments)]
fn build_step_cell_inner(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
    cell_key: &str,
    verb_override: Option<&str>,
    parsed_extra: Option<ParsedCodeModeExtra<'_>>,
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
    let awaiting_approval = awaiting_tool_approval(ctx.pending_interactions, id);
    let default_open = awaiting_approval || matches!(status, ToolRunStatus::Failed);
    let expanded = s.chat_ui.is_tool_expanded(id, default_open);
    let agent_ref = extract_child_agent_ref(tool_name, input, output.as_ref(), ctx.agents);

    let (verb, mut object) = if let Some(verb) = verb_override {
        (std::borrow::Cow::Owned(verb.to_owned()), String::new())
    } else {
        let object = step_display_object(kind, tool_name, input, title.as_deref());
        (step_verb(kind, tool_name, *status), object)
    };
    // A subagent reads as its title when the thread knows it, else as its task.
    if verb_override.is_none()
        && let Some((_, Some(agent_title))) = &agent_ref
        && (object.is_empty() || kind == StepKind::Subagent)
    {
        object = agent_title.clone();
    }
    let (added, removed) =
        tool_line_stats(tool_name, input, output.as_ref(), diff.as_deref()).unwrap_or_default();

    let mut step = TraceStep::new(verb)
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
            let is_agent_viewer = ctx.is_agent_viewer;
            let keep_key = cell_key.to_string();
            step = step
                .open(expanded)
                .on_toggle_tx(move |s: &mut AppState, tx: &mut Tx| {
                    tx.keep_on_screen(&keep_key);
                    s.chat_ui.toggle_tool(&toggle_id, expanded);
                    if !expanded {
                        ensure_tool_diff_state_loaded(
                            s,
                            &toggle_thread_id,
                            &toggle_id,
                            is_agent_viewer,
                        );
                    }
                });
            if expanded {
                step.body(build_step_body_inner(
                    s,
                    k,
                    t,
                    kind,
                    item,
                    ctx,
                    parsed_extra,
                ))
                .body_transition(
                    s.motion_tokens().fold_body_transition(),
                    rune::MotionIntent::NONE,
                )
            } else {
                step
            }
        }
    };
    step.build(k, t).key(format!("tool:{id}"))
}

/// Normalizes a tool error message for inline display next to the alert icon by stripping a
/// redundant leading `"Error: "` (ASCII case-insensitive) when non-empty text follows it.
fn format_tool_error_display(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some((prefix, rest)) = trimmed.split_at_checked("Error: ".len())
        && prefix.eq_ignore_ascii_case("error: ")
    {
        let stripped = rest.trim_start();
        if !stripped.is_empty() {
            return stripped;
        }
    }
    trimmed
}

/// What an opened step shows in its cell: its error, then by kind a command block and output, a
/// read's path and image, an edit's diff, or the tool's formatted fields; then any images the
/// tool returned, a truncation note, and the raw JSON disclosure.
fn build_step_body_inner(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    kind: StepKind,
    item: &FeedItem,
    ctx: &ActivityCardContext<'_>,
    parsed_extra: Option<ParsedCodeModeExtra<'_>>,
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
    let mut body = col()
        .key(format!("tool-details:{id}"))
        .w_full()
        .min_w(0.0)
        .gap(10.0);

    if let Some(err_msg) = error.as_deref().filter(|e| !e.trim().is_empty()) {
        body = body.child(
            row()
                .key("error")
                .w_full()
                .items_start()
                .gap(layout::SPACE_SM)
                .child(icon(&icons::ALERT, 14.0).color(t.danger).mt(3.0))
                .child(
                    text(format_tool_error_display(err_msg).to_string())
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
    let copied_for_item = row_copied_key(ctx.copied_key, item);
    match kind {
        StepKind::Command => {
            if let Some(cmd) = command_line(input) {
                body = body.child(command_block(k, t, &cmd));
            } else if let Some(code) = command_script(input) {
                body = body.child(build_code_preview_block(
                    k,
                    t,
                    id,
                    "JavaScript",
                    "javascript",
                    code,
                    copied_for_item,
                ));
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
        _ => {
            if let Some(preview) = tool_code_preview(tool_name, input) {
                body = body.child(build_code_preview_block(
                    k,
                    t,
                    id,
                    preview.label,
                    preview.lang,
                    &preview.code,
                    copied_for_item,
                ));
            }
        }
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

    let (raw_input, raw_output, raw_error) = match parsed_extra {
        Some(extra) => {
            if let Some(script) = extra.script {
                body = body.child(build_script_disclosure_section(
                    s,
                    k,
                    t,
                    id,
                    script,
                    extra.script_default_open,
                    copied_for_item,
                ));
            }
            (extra.raw_input, extra.raw_output, extra.raw_error)
        }
        None => (input, output.as_ref(), error.as_deref()),
    };

    body.child(build_raw_io_section(
        s,
        k,
        t,
        id,
        raw_input,
        raw_output,
        raw_error,
        copied_for_item,
    ))
}

fn build_script_disclosure_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    tool_id: &str,
    script: &str,
    default_open: bool,
    copied_key: Option<&str>,
) -> El {
    let script_key = format!("{tool_id}:script");
    let preview_id = script_key.clone();
    let keep_key = format!("script-disclosure:{tool_id}");
    let open = default_open ^ s.chat_ui.expanded_raw_io.contains(&script_key);
    let toggle_btn = quiet_button(if open { "Hide script" } else { "Show script" })
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.keep_on_screen(&keep_key);
            if !s.chat_ui.expanded_raw_io.remove(&script_key) {
                s.chat_ui.expanded_raw_io.insert(script_key.clone());
            }
        })
        .build(k)
        .key(if open {
            format!("script-hide:{tool_id}")
        } else {
            format!("script-toggle:{tool_id}")
        });

    let mut container = col()
        .key(format!("script-disclosure:{tool_id}"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(
            row()
                .key(format!("script-toggle-row:{tool_id}"))
                .w_full()
                .items_center()
                .transition(rune::Transition::none())
                .child(toggle_btn),
        );
    if open {
        container = container.child(build_code_preview_block(
            k,
            t,
            &preview_id,
            "JavaScript",
            "javascript",
            script,
            copied_key,
        ));
    }
    container
}

/// A decoded image in the trace: bordered, rounded, at most 420 pt wide.
fn image_frame(t: &ThemeTokens, img: &rune::Image, label: &str) -> El {
    if img.size().is_none() {
        return image_placeholder(t, Some(img.clone()), Some(label));
    }
    fitted_image(el().role("image").label(label), img, 420.0, 280.0)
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
) -> Option<(usize, &'a [FeedItem], &'a FeedItem)> {
    let feed = s.thread_runtime_by_id.get(thread_id)?.feed.as_slice();
    let idx = feed
        .iter()
        .rposition(|item| matches!(item, FeedItem::Tool { id, .. } if id == tool_id))?;
    Some((idx, feed, &feed[idx]))
}

fn ensure_tool_diff_state_loaded(
    s: &mut AppState,
    thread_id: &str,
    tool_id: &str,
    is_agent_viewer: bool,
) {
    let developer_mode = s.desktop_settings.developer_mode && !is_agent_viewer;
    let (lookup_id, sub_index) = match parse_code_mode_step_id(tool_id) {
        Some((parent, sub)) => (parent, Some(sub)),
        None => (tool_id, None),
    };
    let inspected =
        find_tool_item_in_state(s, thread_id, lookup_id).and_then(|(idx, feed, item)| {
            let FeedItem::Tool {
                id,
                tool_name,
                input,
                output,
                diff,
                ..
            } = item
            else {
                return None;
            };
            if is_code_mode_tool_name(tool_name) {
                let parsed = legacy_code_mode_calls(
                    tool_name,
                    input,
                    has_runtime_code_mode_children(feed, idx, id),
                    developer_mode,
                );
                let target = match sub_index {
                    Some(sub) => parsed.get(sub),
                    None if parsed.len() == 1 => parsed.first(),
                    None => None,
                };
                if let Some(call) = target {
                    return Some((
                        tool_diff_fingerprint(&call.tool_name, &call.input, None, None),
                        extract_tool_diff(&call.tool_name, &call.input, None, None),
                    ));
                }
                if sub_index.is_some() {
                    return None;
                }
            }
            Some((
                tool_diff_fingerprint(tool_name, input, output.as_ref(), diff.as_deref()),
                extract_tool_diff(tool_name, input, output.as_ref(), diff.as_deref()),
            ))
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
            .insert_tool_diff_state(tool_id, next_state, meta, fp);
    } else {
        s.chat_ui.remove_tool_diff_state(tool_id);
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
                            s.chat_ui.insert_tool_diff_state(
                                &init_id,
                                next_state,
                                meta,
                                fingerprint,
                            );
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

fn build_code_preview_block(
    k: &Kit,
    t: &ThemeTokens,
    tool_id: &str,
    label: &str,
    lang: &str,
    source: &str,
    copied_key: Option<&str>,
) -> El {
    let copy_key = format!("tool:{tool_id}:code");
    let copied = copied_key == Some(copy_key.as_str());
    let copy_payload = source.to_string();
    let copy_key_cb = copy_key.clone();
    let copy_btn = ghost_button(if copied { "Copied" } else { "Copy code" })
        .control_size(ControlSize::Small)
        .icon(if copied { k.glyph.check } else { k.glyph.copy })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.copy(&copy_payload);
            s.chat_ui.mark_copied(&copy_key_cb, s.now_secs);
        })
        .build(k)
        .key(copy_key);

    let total_chars = source.chars().count();
    let (shown, notice) = if total_chars > CODE_PREVIEW_SAFE_LIMIT {
        let omitted = total_chars - (CODE_PREVIEW_SAFE_LIMIT - 1);
        (
            truncate_text(source, CODE_PREVIEW_SAFE_LIMIT),
            Some(
                text(format!(
                    "Showing first {} chars ({omitted} omitted). Copy code copies the full source.",
                    CODE_PREVIEW_SAFE_LIMIT - 1
                ))
                .font(t.ui_small)
                .color(t.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
            ),
        )
    } else {
        (source.to_string(), None)
    };

    code_block(
        k,
        t,
        format!("code-preview:{tool_id}"),
        label,
        lang,
        &shown,
        CODE_PREVIEW_MAX_HEIGHT,
        vec![copy_btn],
        notice,
    )
}

#[derive(Serialize)]
struct RawToolPayload<'a> {
    input: &'a Value,
    output: &'a Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

fn shrink_json_value(
    value: &Value,
    max_str_chars: usize,
    max_array_items: Option<usize>,
) -> (Value, usize) {
    match value {
        Value::String(s) => {
            let len = s.chars().count();
            if len > max_str_chars {
                let omitted = len - max_str_chars;
                let prefix: String = s.chars().take(max_str_chars).collect();
                (
                    Value::String(format!("{prefix}… [truncated {omitted} chars]")),
                    omitted,
                )
            } else {
                (value.clone(), 0)
            }
        }
        Value::Array(items) => {
            let cap = max_array_items.unwrap_or(items.len());
            let mut omitted = 0usize;
            let mut out = Vec::with_capacity(items.len().min(cap) + 1);
            for item in items.iter().take(cap) {
                let (shrunk, dropped) = shrink_json_value(item, max_str_chars, max_array_items);
                out.push(shrunk);
                omitted += dropped;
            }
            if items.len() > cap {
                let dropped_items = items.len() - cap;
                out.push(Value::String(format!(
                    "… [truncated {dropped_items} items]"
                )));
                for item in items.iter().skip(cap) {
                    omitted += serde_json::to_string(item).map_or(0, |s| s.chars().count());
                }
            }
            (Value::Array(out), omitted)
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            let mut omitted = 0usize;
            for (k, v) in map {
                let (shrunk, dropped) = shrink_json_value(v, max_str_chars, max_array_items);
                out.insert(k.clone(), shrunk);
                omitted += dropped;
            }
            (Value::Object(out), omitted)
        }
        _ => (value.clone(), 0),
    }
}

/// Formats a raw tool payload into `(full_pretty_json, valid_display_json, omitted_chars)`.
/// Never slices serialized JSON mid-token: oversized payloads shrink leaf strings/arrays while
/// keeping top-level `input`, `output`, and `error` keys intact and syntactically valid JSON.
fn format_raw_payload_display(
    input: &Value,
    output: Option<&Value>,
    error: Option<&str>,
) -> (String, String, Option<usize>) {
    let payload = RawToolPayload {
        input,
        output: output.unwrap_or(&Value::Null),
        error: error.filter(|e| !e.trim().is_empty()).map(str::trim),
    };
    let full = serde_json::to_string_pretty(&payload)
        .unwrap_or_else(|_| serde_json::to_string(&payload).unwrap_or_default());
    if full.chars().count() <= RAW_JSON_SAFE_LIMIT {
        return (full.clone(), full, None);
    }

    let raw_val = serde_json::to_value(&payload).unwrap_or(Value::Null);
    for str_limit in RAW_JSON_FIELD_LIMITS {
        let (candidate, omitted) = shrink_json_value(&raw_val, str_limit, None);
        if let Ok(pretty) = serde_json::to_string_pretty(&candidate)
            && pretty.chars().count() <= RAW_JSON_SAFE_LIMIT
        {
            return (full, pretty, (omitted > 0).then_some(omitted));
        }
    }
    for array_cap in [64, 16, 4] {
        let (candidate, omitted) = shrink_json_value(&raw_val, 200, Some(array_cap));
        if let Ok(pretty) = serde_json::to_string_pretty(&candidate)
            && pretty.chars().count() <= RAW_JSON_SAFE_LIMIT
        {
            return (full, pretty, (omitted > 0).then_some(omitted));
        }
    }
    let (candidate, omitted) = shrink_json_value(&raw_val, 120, Some(1));
    let pretty = serde_json::to_string_pretty(&candidate).unwrap_or_else(|_| full.clone());
    (full, pretty, (omitted > 0).then_some(omitted))
}

#[allow(clippy::too_many_arguments)]
fn build_raw_io_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    tool_id: &str,
    input: &Value,
    output: Option<&Value>,
    error: Option<&str>,
    copied_key: Option<&str>,
) -> El {
    let open = s.chat_ui.expanded_raw_io.contains(tool_id);
    let toggle_id = tool_id.to_string();
    let keep_key = format!("raw-io:{tool_id}");
    let toggle_key = if open {
        format!("raw-hide:{tool_id}")
    } else {
        format!("raw-toggle:{tool_id}")
    };
    let toggle_btn = quiet_button(if open {
        "Hide raw JSON"
    } else {
        "Show raw JSON"
    })
    .control_size(ControlSize::Small)
    .on_press(move |s: &mut AppState, tx: &mut Tx| {
        tx.keep_on_screen(&keep_key);
        if !s.chat_ui.expanded_raw_io.remove(&toggle_id) {
            s.chat_ui.expanded_raw_io.insert(toggle_id.clone());
        }
    })
    .build(k)
    .key(toggle_key);

    let mut container = col()
        .key(format!("raw-io:{tool_id}"))
        .w_full()
        .min_w(0.0)
        .gap(0.0);

    if !open {
        return container.child(
            row()
                .key(format!("raw-toggle-row:{tool_id}"))
                .w_full()
                .items_center()
                .transition(rune::Transition::none())
                .child(toggle_btn),
        );
    }

    let (copy_payload, display_json, omitted) = format_raw_payload_display(input, output, error);
    let copy_key = format!("tool:{tool_id}:raw");
    let copied = copied_key == Some(copy_key.as_str());
    let copy_key_cb = copy_key.clone();
    let copy_btn = ghost_button(if copied { "Copied" } else { "Copy JSON" })
        .control_size(ControlSize::Small)
        .icon(if copied { k.glyph.check } else { k.glyph.copy })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.copy(&copy_payload);
            s.chat_ui.mark_copied(&copy_key_cb, s.now_secs);
        })
        .build(k)
        .key(copy_key);

    let notice = omitted.map(|chars| {
        text(format!(
            "Shortened valid JSON preview ({chars} chars omitted). Copy JSON copies the full payload."
        ))
        .font(t.ui_small)
        .color(t.warning)
        .wrap()
        .w_full()
        .min_w(0.0)
    });

    container = container.child(
        col()
            .key(format!("raw-payload-wrap:{tool_id}"))
            .w_full()
            .min_w(0.0)
            .clip_rounded(0.0)
            .transition(rune::Transition::none())
            .child(code_block(
                k,
                t,
                format!("raw-payload:{tool_id}"),
                "Raw payload",
                "json",
                &display_json,
                RAW_JSON_MAX_HEIGHT,
                vec![toggle_btn, copy_btn],
                notice,
            )),
    );
    container
}

/// The child agent a subagent tool started or waited on: `(agent_id, title)`.
pub(super) fn extract_child_agent_ref(
    tool_name: &str,
    input: &Value,
    output: Option<&Value>,
    agents: &[ThreadAgentSummary],
) -> Option<(String, Option<String>)> {
    if !ascii_contains_ignore_case(tool_name, "agent") {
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

        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1", false);
        let rev_1 = s.chat_ui.tool_diff_rev.get("call-1").copied().unwrap_or(0);
        let fp_1 = s.chat_ui.tool_diff_fingerprints.get("call-1").copied();
        assert!(fp_1.is_some());

        // Calling again without changes must be a no-op (preserve rev).
        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1", false);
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
        ensure_tool_diff_state_loaded(&mut s, "th-1", "call-1", false);
        let rev_2 = s.chat_ui.tool_diff_rev.get("call-1").copied().unwrap_or(0);
        let fp_2 = s.chat_ui.tool_diff_fingerprints.get("call-1").copied();
        assert!(rev_2 > rev_1, "updated diff must bump tool_diff_rev");
        assert_ne!(fp_1, fp_2, "updated diff must update fingerprint");
    }

    #[test]
    fn raw_payload_includes_error_keeps_large_json_complete_and_valid_when_shrunk() {
        let medium = "a".repeat(25_000);
        let (full, shown, omitted) = format_raw_payload_display(
            &json!({ "code": medium }),
            Some(&json!({ "ok": false })),
            Some("Document types are not supported"),
        );
        assert_eq!(full, shown);
        assert!(omitted.is_none());
        let parsed: Value = serde_json::from_str(&shown).expect("medium JSON must be valid");
        assert_eq!(parsed["error"], "Document types are not supported");
        assert_eq!(parsed["output"]["ok"], false);

        let huge = "x".repeat(150_000);
        let (full_huge, shown_huge, omitted_huge) = format_raw_payload_display(
            &json!({ "code": huge, "keep": "tail-field" }),
            Some(&json!({ "status": "failed" })),
            Some("Boom"),
        );
        assert!(omitted_huge.is_some());
        assert!(full_huge.len() > shown_huge.len());
        let parsed_full: Value = serde_json::from_str(&full_huge).expect("full copy JSON valid");
        assert_eq!(
            parsed_full["input"]["code"].as_str().unwrap().len(),
            150_000
        );
        let parsed_shown: Value = serde_json::from_str(&shown_huge).expect("shrunk JSON valid");
        assert_eq!(parsed_shown["input"]["keep"], "tail-field");
        assert_eq!(parsed_shown["output"]["status"], "failed");
        assert_eq!(parsed_shown["error"], "Boom");
        assert!(
            parsed_shown["input"]["code"]
                .as_str()
                .unwrap()
                .contains("truncated")
        );
    }

    #[test]
    fn live_group_timers_pin_user_opened_reasoning_and_render_code_preview() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let rt = &s.thread_runtime_by_id["th-1"];
            let group = ActivityGroup {
                id: "activity-r1".into(),
                indices: (0..rt.feed.len()).collect(),
                is_live: true,
                is_retryable: false,
                default_open: false,
            };
            let ctx = ActivityCardContext {
                thread_key: "th-1",
                thread_id: "th-1",
                is_agent_viewer: false,
                workspace_id: None,
                workspace_path: None,
                feed: &rt.feed,
                item_revs: &rt.item_revs,
                pending_interactions: &[],
                agents: &[],
                external_cache: None,
                copied_key: None,
                shared_version: 0,
                inline_turn_started_at_ms: None,
            };
            build_activity_group_card(s, &k, &t, "group:activity-r1", &group, &ctx)
        }

        let long_reasoning = "Detailed reasoning paragraph. ".repeat(30);
        let mut s = AppState {
            scene_mode: true,
            now_secs: 18.25,
            app_elapsed_secs: 18.25,
            ..Default::default()
        };
        let rt_data = s.thread_runtime_by_id.entry("th-1".into()).or_default();
        rt_data.push_feed_item(FeedItem::Reasoning {
            id: "r1".into(),
            content: long_reasoning,
            mode: "reasoning".into(),
            streaming: true,
            timestamp_ms: 1_000,
        });

        let mut rt = Runtime::new(s, view, (760.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        // Inner Thinking row must not show a duplicate ticking turn timer (17s).
        let tree_thinking = rt.accessibility_json().to_string();
        assert!(tree_thinking.contains("Thinking"));
        assert!(!tree_thinking.contains("17s"));

        // User opens the live group while reasoning r1 is streaming.
        let trigger = rt.presented("trace-summary").expect("trace summary").0;
        rt.pointer_down(trigger[0] + 10.0, trigger[1] + trigger[3] * 0.5);
        rt.pointer_up(trigger[0] + 10.0, trigger[1] + trigger[3] * 0.5);
        rt.frame(0.0);
        assert!(
            rt.state
                .chat_ui
                .expanded_reasoning_sections
                .contains("reason:r1:open"),
            "opening a live group must pin streaming reasoning open"
        );
        assert!(rt.presented("activity-r1:live-footer").is_some());

        // Code Mode starts at 18_000ms (0.25s ago) and reasoning stops streaming.
        rt.update(|s, _| {
            let thread = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            if let FeedItem::Reasoning { streaming, .. } = &mut thread.feed[0] {
                *streaming = false;
            }
            thread.push_feed_item(FeedItem::Tool {
                id: "cm-1".into(),
                tool_name: "codeMode".into(),
                title: None,
                call_id: None,
                status: ToolRunStatus::Running,
                input: json!({ "code": "const answer = 42;\nreturn answer;" }),
                output: None,
                error: None,
                diff: None,
                streaming: true,
                timestamp_ms: 18_000,
                completed_at_ms: None,
                output_truncated: false,
            });
            s.chat_ui.toggle_tool("cm-1", false);
        });
        rt.frame(0.0);
        let tree_running = rt.accessibility_json().to_string();
        assert!(
            tree_running.contains("Running Code Mode"),
            "header must switch to active tool phrase"
        );
        assert!(
            !tree_running.contains("17s"),
            "frame 1 of Code Mode must not reuse the 17s reasoning elapsed time"
        );
        assert!(
            rt.presented("code-preview:cm-1").is_some(),
            "expanded Code Mode step must render formatted code preview"
        );
        assert!(
            rt.elements().iter().any(|e| e
                .text
                .as_deref()
                .is_some_and(|tx| tx.contains("Detailed reasoning"))),
            "reasoning note pinned by user opening the group must not auto-collapse"
        );

        // Two seconds later, Code Mode timer reads 2s (not 19s).
        rt.update(|s, _| {
            s.now_secs = 20.1;
            s.app_elapsed_secs = 20.1;
        });
        rt.frame(0.0);
        let tree_2s = rt.accessibility_json().to_string();
        assert!(tree_2s.contains("2s"));
        assert!(!tree_2s.contains("19s"));
    }

    #[test]
    fn inline_turn_timer_shows_when_work_header_omitted_and_yields_to_active_tool() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let rt = &s.thread_runtime_by_id["th-1"];
            let group = ActivityGroup {
                id: "activity-r1".into(),
                indices: (0..rt.feed.len()).collect(),
                is_live: true,
                is_retryable: false,
                default_open: false,
            };
            let ctx = ActivityCardContext {
                thread_key: "th-1",
                thread_id: "th-1",
                is_agent_viewer: false,
                workspace_id: None,
                workspace_path: None,
                feed: &rt.feed,
                item_revs: &rt.item_revs,
                pending_interactions: &[],
                agents: &[],
                external_cache: None,
                copied_key: None,
                shared_version: 0,
                inline_turn_started_at_ms: Some(1_000),
            };
            build_activity_group_card(s, &k, &t, "group:activity-r1", &group, &ctx)
        }

        // Under 1000ms elapsed: no timer shown yet.
        let mut s = AppState {
            scene_mode: true,
            now_secs: 1.8,
            app_elapsed_secs: 1.8,
            ..Default::default()
        };
        s.thread_runtime_by_id
            .entry("th-1".into())
            .or_default()
            .push_feed_item(FeedItem::Reasoning {
                id: "r1".into(),
                content: "Planning".into(),
                mode: "reasoning".into(),
                streaming: true,
                timestamp_ms: 5_000,
            });
        let mut rt = Runtime::new(s, view, (760.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        assert!(rt.accessibility_json().to_string().contains("Thinking"));
        assert!(!rt.accessibility_json().to_string().contains("0s"));

        // At 15.0s, turn elapsed time is 14s (using turn start 1_000ms, not reasoning start 5_000ms).
        rt.update(|s, _| {
            s.now_secs = 15.0;
            s.app_elapsed_secs = 15.0;
        });
        rt.frame(0.0);
        let a11y_thinking = rt.accessibility_json().to_string();
        assert!(a11y_thinking.contains("Thinking 14s"), "{a11y_thinking}");
        assert!(!a11y_thinking.contains("10s"), "{a11y_thinking}");

        // Once a tool runs, show only the tool's own elapsed time (2s, not cumulative 15s).
        rt.update(|s, _| {
            s.now_secs = 16.0;
            s.app_elapsed_secs = 16.0;
            let thread = s.thread_runtime_by_id.get_mut("th-1").unwrap();
            if let FeedItem::Reasoning { streaming, .. } = &mut thread.feed[0] {
                *streaming = false;
            }
            thread.push_feed_item(FeedItem::Tool {
                id: "cm-1".into(),
                tool_name: "codeMode".into(),
                title: None,
                call_id: None,
                status: ToolRunStatus::Running,
                input: json!({ "code": "return 42;" }),
                output: None,
                error: None,
                diff: None,
                streaming: true,
                timestamp_ms: 14_000,
                completed_at_ms: None,
                output_truncated: false,
            });
        });
        rt.frame(0.0);
        let a11y_tool = rt.accessibility_json().to_string();
        assert!(
            a11y_tool.contains("Running Code Mode 2s"),
            "expected active tool duration: {a11y_tool}"
        );
        assert!(
            !a11y_tool.contains("15s"),
            "must not display cumulative turn duration while a tool is active: {a11y_tool}"
        );
    }

    #[test]
    fn tool_error_display_strips_redundant_prefix_and_preserves_raw_json() {
        use rune::{Cx, Env, Runtime};

        assert_eq!(
            format_tool_error_display("Error: Document types are not supported"),
            "Document types are not supported"
        );
        assert_eq!(format_tool_error_display("error:   Boom"), "Boom");
        assert_eq!(format_tool_error_display("ERROR: failed"), "failed");
        assert_eq!(
            format_tool_error_display("  Error: trailing space  "),
            "trailing space"
        );
        assert_eq!(format_tool_error_display("Error:"), "Error:");
        assert_eq!(format_tool_error_display("Error:   "), "Error:");
        assert_eq!(format_tool_error_display("Error:ENOENT"), "Error:ENOENT");
        assert_eq!(
            format_tool_error_display("Unsupported chart element or placement: <filter>"),
            "Unsupported chart element or placement: <filter>"
        );

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let rt = &s.thread_runtime_by_id["th-1"];
            let group = ActivityGroup {
                id: "activity-cm-err".into(),
                indices: vec![0],
                is_live: false,
                is_retryable: false,
                default_open: true,
            };
            let ctx = ActivityCardContext {
                thread_key: "th-1",
                thread_id: "th-1",
                is_agent_viewer: false,
                workspace_id: None,
                workspace_path: None,
                feed: &rt.feed,
                item_revs: &rt.item_revs,
                pending_interactions: &[],
                agents: &[],
                external_cache: None,
                copied_key: None,
                shared_version: 0,
                inline_turn_started_at_ms: None,
            };
            build_activity_group_card(s, &k, &t, "group:activity-cm-err", &group, &ctx)
        }

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.thread_runtime_by_id
            .entry("th-1".into())
            .or_default()
            .push_feed_item(FeedItem::Tool {
                id: "cm-err".into(),
                tool_name: "codeMode".into(),
                title: None,
                call_id: None,
                status: ToolRunStatus::Failed,
                input: json!({ "code": "return 1;" }),
                output: Some(json!({ "ok": false })),
                error: Some("Error: Document types are not supported".into()),
                diff: None,
                streaming: false,
                timestamp_ms: 1_000,
                completed_at_ms: Some(1_500),
                output_truncated: false,
            });
        s.chat_ui.expanded_raw_io.insert("cm-err".into());
        let mut rt = Runtime::new(s, view, (760.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);

        let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            texts
                .iter()
                .any(|tx| tx == "Document types are not supported"),
            "inline error callout must strip leading 'Error: ': {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|tx| tx.contains("\"error\": \"Error: Document types are not supported\"")),
            "raw JSON payload must keep exact original error string: {texts:?}"
        );
    }

    #[test]
    fn legacy_code_mode_renders_real_tool_steps_and_script_toggle() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let rt = &s.thread_runtime_by_id["th-1"];
            let group = ActivityGroup {
                id: "activity-cm".into(),
                indices: (0..rt.feed.len()).collect(),
                is_live: false,
                is_retryable: false,
                default_open: true,
            };
            let ctx = ActivityCardContext {
                thread_key: "th-1",
                thread_id: "th-1",
                is_agent_viewer: false,
                workspace_id: None,
                workspace_path: None,
                feed: &rt.feed,
                item_revs: &rt.item_revs,
                pending_interactions: &[],
                agents: &[],
                external_cache: None,
                copied_key: None,
                shared_version: 0,
                inline_turn_started_at_ms: None,
            };
            build_activity_group_card(s, &k, &t, "group:activity-cm", &group, &ctx)
        }

        let screenshot_script = r#"const raw = await tools.read({ filePath: "C:\\Users\\maxw6\\Documents\\Reports\\.cowork\\.cowork-scratchpad\\codeMode-call_17396528638166435099.json", offset: 1, limit: 1000 });
const cleaned = String(raw).split("\n").map(l => l.replace(/^\d+:\s?/, "")).join("\n");
return JSON.parse(cleaned);"#;

        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.thread_runtime_by_id
            .entry("th-1".into())
            .or_default()
            .replace_feed(vec![crate::demo_tool(
                "cm-read",
                "codeMode",
                ToolRunStatus::Completed,
                json!({ "code": screenshot_script }),
                Some(json!({ "ok": true })),
                1_000,
            )]);
        s.chat_ui.toggle_tool("cm-read", false);

        let mut rt = Runtime::new(s, view, (760.0, 900.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let a11y = rt.accessibility_json().to_string();
        assert!(
            a11y.contains("Read codeMode-call_17396528638166435099.json"),
            "expected parsed Read step instead of Code Mode: {a11y}"
        );
        assert!(
            !a11y.contains("Code Mode"),
            "parsed single-call script should not label itself Code Mode: {a11y}"
        );
        assert!(rt.find("script-toggle:cm-read").is_some());
        assert!(rt.presented("code-preview:cm-read:script").is_none());

        // Toggling Show script reveals the underlying JavaScript code preview.
        rt.update(|s, _| {
            s.chat_ui.expanded_raw_io.insert("cm-read:script".into());
        });
        rt.frame(0.0);
        assert!(rt.presented("code-preview:cm-read:script").is_some());

        // Developer mode reverts to the raw Code Mode step.
        rt.update(|s, _| {
            s.desktop_settings.developer_mode = true;
        });
        rt.frame(0.0);
        assert!(rt.accessibility_json().to_string().contains("Code Mode"));

        // Multi-call legacy script expands into separate real tool steps.
        rt.update(|s, _| {
            s.desktop_settings.developer_mode = false;
            s.thread_runtime_by_id
                .get_mut("th-1")
                .unwrap()
                .replace_feed(vec![crate::demo_tool(
                    "cm-multi",
                    "codeMode",
                    ToolRunStatus::Completed,
                    json!({
                        "code": r#"
                            await tools.webSearch({ query: "lutnick nvidia" });
                            await tools.webFetch({ url: "https://example.com/report" });
                        "#
                    }),
                    None,
                    2_000,
                )]);
            s.chat_ui.toggle_tool("cm-multi:step:0", false);
        });
        rt.frame(0.0);
        let multi_a11y = rt.accessibility_json().to_string();
        assert!(
            multi_a11y.contains("Searched the web, fetched a page"),
            "{multi_a11y}"
        );
        assert!(multi_a11y.contains("lutnick nvidia"), "{multi_a11y}");
        assert!(
            multi_a11y.contains("https://example.com/report"),
            "{multi_a11y}"
        );
        assert!(rt.find("script-toggle:cm-multi:step:0").is_some());
        assert!(rt.find("script-toggle:cm-multi:step:1").is_none());

        // Failed multi-call legacy script stays as one summarized step with the raw script visible.
        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-1")
                .unwrap()
                .replace_feed(vec![crate::demo_tool(
                    "cm-fail-multi",
                    "codeMode",
                    ToolRunStatus::Failed,
                    json!({
                        "code": r#"
                            await tools.webSearch({ query: "alpha" });
                            await tools.webFetch({ url: "https://example.com/beta" });
                        "#
                    }),
                    None,
                    3_000,
                )]);
        });
        rt.frame(0.0);
        let fail_multi_a11y = rt.accessibility_json().to_string();
        assert!(
            fail_multi_a11y.contains("Web Search + Web Fetch"),
            "{fail_multi_a11y}"
        );
        assert!(rt.find("script-toggle:cm-fail-multi:step:0").is_none());
        assert!(rt.presented("code-preview:cm-fail-multi").is_some());

        // Failed codeMode with a runtime child does not re-parse and duplicate the child call.
        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-1")
                .unwrap()
                .replace_feed(vec![
                    crate::demo_tool(
                        "toolCall:t1:cm-rt-fail",
                        "codeMode",
                        ToolRunStatus::Failed,
                        json!({ "code": "await tools.read({ filePath: 'a.rs' }); throw new Error('boom');" }),
                        None,
                        4_000,
                    ),
                    crate::demo_tool(
                        "toolCall:t1:cm-rt-fail:codeMode:u1",
                        "read",
                        ToolRunStatus::Completed,
                        json!({ "filePath": "a.rs" }),
                        Some(json!("ok")),
                        4_100,
                    ),
                ]);
        });
        rt.frame(0.0);
        let rt_fail_a11y = rt.accessibility_json().to_string();
        assert_eq!(
            rt_fail_a11y.matches("Read a.rs").count(),
            1,
            "runtime child should not be duplicated by static parsing: {rt_fail_a11y}"
        );
        assert!(rt_fail_a11y.contains("Code Mode"), "{rt_fail_a11y}");
    }
}
