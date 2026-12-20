//! Virtualized, bottom-sticky chat feed shared by `ChatView` and `AgentRunViewer`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{
    Anim, El, ImageCache, ScrollSpec, Spring, SpringPair, Transition, Tx, col, el, memo, row,
};
use rune_kit::{ControlSize, Kit, scroll_bar};

use crate::state::{AppState, ChatInteraction, FeedItem, FeedMessageRole, ThreadAgentSummary};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{TraceSummary, hairline};

use super::activity::{ActivityCardContext, build_activity_group_card};
use super::components::{
    day_separator_row, empty_feed_state, scroll_to_latest_pill, transcript_only_banner,
    working_placeholder_row,
};
use super::feed_row::{FeedRowContext, build_feed_row};
use super::interaction::{build_interaction_card, interaction_card_key};
use super::model::{
    ActivityGroup, ChatRenderItem, MentionCatalog, TurnWork, build_chat_render_items,
    cached_mention_catalog_for_state, day_bucket_key, fold_turn_work, format_day_separator,
    item_id, item_is_streaming, item_timestamp_ms, local_day_bucket, select_feed_window,
    should_show_working_placeholder,
};
use super::row_version::{
    activity_ui_signature, feed_fast_signature, hash_feed_item_or_rev, item_has_images,
    item_has_math, resolve_item_rev, row_copied_key, set_signature,
};
use super::state::FEED_OLDER_PAGE_SIZE;

const FEED_SCROLL_EDGE_FADE: f32 = 16.0;
const FEED_TOP_DIVIDER_THRESHOLD: f32 = 4.0;

/// The state a feed reads, borrowed from `AppState`.
#[derive(Default)]
struct FeedRefs<'s> {
    feed: &'s [FeedItem],
    feed_rev: u64,
    item_revs: &'s [u64],
    last_event_seq: u64,
    pending_interactions: &'s [ChatInteraction],
    agents: &'s [ThreadAgentSummary],
}

fn collect_turn_tools(feed: &[FeedItem], msg_idx: usize) -> Vec<super::state::ToolSourceEntry> {
    let mut start = msg_idx;
    while start > 0 {
        start -= 1;
        if matches!(
            feed[start],
            FeedItem::Message {
                role: FeedMessageRole::User,
                ..
            }
        ) {
            start += 1;
            break;
        }
    }
    let mut out = Vec::new();
    for (offset, item) in feed[start..msg_idx].iter().enumerate() {
        let index = start + offset;
        let FeedItem::Tool {
            id,
            tool_name,
            title,
            status,
            input,
            output,
            error,
            ..
        } = item
        else {
            continue;
        };
        let has_children = super::model::has_runtime_code_mode_children(feed, index, id);
        let parsed = super::model::legacy_code_mode_calls(tool_name, input, has_children, false);
        if parsed.is_empty() {
            out.push(super::state::ToolSourceEntry {
                id: id.clone(),
                tool_name: tool_name.clone(),
                title: title.clone(),
                status: *status,
                input: input.clone(),
                output: output.clone(),
                error: error.clone(),
            });
        } else {
            let total = parsed.len();
            for (sub, call) in parsed.into_iter().enumerate() {
                out.push(super::state::ToolSourceEntry {
                    id: super::model::code_mode_step_id(id, sub, total),
                    tool_name: call.tool_name,
                    title: None,
                    status: *status,
                    input: call.input,
                    output: (total == 1).then(|| output.clone()).flatten(),
                    error: (total == 1).then(|| error.clone()).flatten(),
                });
            }
        }
    }
    out
}

impl<'s> FeedRefs<'s> {
    fn resolve(s: &'s AppState, thread_id: &str, is_agent_viewer: bool) -> Self {
        let Some(rt) = s.thread_runtime_by_id.get(thread_id) else {
            return Self::default();
        };
        Self {
            feed: &rt.feed,
            feed_rev: rt.feed_rev,
            item_revs: &rt.item_revs,
            last_event_seq: rt.last_event_seq,
            pending_interactions: if is_agent_viewer {
                &[]
            } else {
                &rt.pending_interactions
            },
            agents: if is_agent_viewer { &[] } else { &rt.agents },
        }
    }
}

/// Parameters configuring one feed viewport instance (main chat or subagent viewer).
pub struct ChatFeedProps<'a> {
    /// View-local key for paging and scroll state, distinct from the child thread ID in a drawer.
    pub thread_key: &'a str,
    pub thread_id: &'a str,
    pub thread_busy: bool,
    pub hydrating: bool,
    pub transcript_only: bool,
    pub disconnected: bool,
    pub reconnecting: bool,
    pub interaction_errors: &'a HashMap<String, String>,
    pub workspace_id: Option<&'a str>,
    pub workspace_path: Option<&'a str>,
    pub external_cache: Option<Arc<ImageCache>>,
    pub is_agent_viewer: bool,
    pub scroll_area_key: &'a str,
    pub viewport_key: &'a str,
    pub frame_key: &'a str,
}

/// One row of the virtual transcript stack.
enum RowSpec {
    /// A cheap row the view builds outright (banner, pager, day separator, placeholder, card).
    Ready { key: String, el: Box<El> },
    /// A transcript item at `index` in the source feed; memo version is computed lazily on mount.
    Item {
        key: String,
        id: String,
        index: usize,
    },
    /// An activity group with pre-indexed feed references; memo version is computed lazily on mount.
    Group {
        key: String,
        group: ActivityGroup,
        /// Start timestamp of the outer live `TurnWork` header when it was omitted for a single
        /// trailing live group so the group header shows the turn timer while no tool is active.
        inline_turn_started_at_ms: Option<i64>,
    },
    /// The hairline between a turn's folded work and its final answer.
    WorkDivider { key: String },
}

impl RowSpec {
    fn key(&self) -> &str {
        match self {
            RowSpec::Ready { key, .. }
            | RowSpec::Item { key, .. }
            | RowSpec::Group { key, .. }
            | RowSpec::WorkDivider { key } => key,
        }
    }
}

/// Everything a transcript row's build reads besides `AppState`, owned so the rows can be built
/// at layout time after the view has returned.
struct FeedRows {
    rows: Vec<RowSpec>,
    thread_id: String,
    workspace_id: Option<String>,
    workspace_path: Option<String>,
    catalog: Rc<MentionCatalog>,
    catalog_sig: u64,
    shared_version: u64,
    external_cache: Option<Arc<ImageCache>>,
    is_agent_viewer: bool,
    copied_key: Option<String>,
    kit: Kit,
    tokens: ThemeTokens,
}

impl FeedRows {
    fn build(&self, s: &AppState, i: usize) -> El {
        let Some(spec) = self.rows.get(i) else {
            return col();
        };
        let (k, t) = (&self.kit, &self.tokens);
        match spec {
            RowSpec::Ready { el, .. } => el.as_ref().clone(),
            RowSpec::WorkDivider { key } => work_divider_row(t).key(key.as_str()),
            RowSpec::Item { key, id, index } => {
                let refs = FeedRefs::resolve(s, &self.thread_id, self.is_agent_viewer);
                let resolved = refs
                    .feed
                    .get(*index)
                    .filter(|item| item_id(item) == id)
                    .map(|item| (*index, item))
                    .or_else(|| {
                        refs.feed
                            .iter()
                            .enumerate()
                            .find(|(_, item)| item_id(item) == id)
                    });
                let Some((resolved_idx, item)) = resolved else {
                    return col().key(key.as_str());
                };
                let scoped_copied = row_copied_key(self.copied_key.as_deref(), item);
                let interim_note = matches!(
                    item,
                    FeedItem::Message {
                        role: FeedMessageRole::Assistant,
                        ..
                    }
                ) && matches!(
                    self.rows.get(i + 1),
                    Some(RowSpec::Group { .. } | RowSpec::WorkDivider { .. })
                );
                let turn_tools = if matches!(
                    item,
                    FeedItem::Message {
                        role: FeedMessageRole::Assistant,
                        ..
                    }
                ) && !interim_note
                {
                    collect_turn_tools(refs.feed, resolved_idx)
                } else {
                    Vec::new()
                };
                let ctx = FeedRowContext {
                    workspace_id: self.workspace_id.as_deref(),
                    workspace_path: self.workspace_path.as_deref(),
                    catalog: &self.catalog,
                    external_cache: self.external_cache.clone(),
                    is_agent_viewer: self.is_agent_viewer,
                    copied_key: scoped_copied,
                    interim_note,
                    turn_tools: &turn_tools,
                };
                if item_is_streaming(item) {
                    return build_feed_row(s, k, t, item, &ctx);
                }
                let mut h = DefaultHasher::new();
                self.shared_version.hash(&mut h);
                interim_note.hash(&mut h);
                let item_rev = resolve_item_rev(refs.feed, refs.item_revs, resolved_idx);
                hash_feed_item_or_rev(item, item_rev, &mut h);
                scoped_copied.hash(&mut h);
                match item {
                    FeedItem::Message {
                        role: FeedMessageRole::User,
                        ..
                    } => {
                        self.catalog_sig.hash(&mut h);
                    }
                    FeedItem::Message {
                        role: FeedMessageRole::Assistant,
                        ..
                    } => {
                        s.chat_ui
                            .active_sources_drawer
                            .as_ref()
                            .is_some_and(|p| p.message_id == *id)
                            .hash(&mut h);
                        turn_tools.len().hash(&mut h);
                        for t_entry in &turn_tools {
                            t_entry.id.hash(&mut h);
                            t_entry.status.hash(&mut h);
                            t_entry.output.is_some().hash(&mut h);
                        }
                        super::favicons::favicon_generation().hash(&mut h);
                    }
                    FeedItem::Error { .. } => {
                        s.chat_ui.expanded_errors.contains(id).hash(&mut h);
                    }
                    FeedItem::Tool { .. } if super::model::html_render_ref(item).is_some() => {
                        s.chat_ui.html_renders.revision.hash(&mut h);
                    }
                    _ => {}
                }
                if item_has_math(item) {
                    super::math::raster_generation().hash(&mut h);
                }
                if item_has_images(item) {
                    super::attachments::image_decode_generation().hash(&mut h);
                    s.chat_ui.charts.revision.hash(&mut h);
                    s.chat_ui.genui.revision.hash(&mut h);
                }
                memo(key.as_str(), h.finish(), || {
                    build_feed_row(s, k, t, item, &ctx)
                })
            }
            RowSpec::Group {
                key,
                group,
                inline_turn_started_at_ms,
            } => {
                let refs = FeedRefs::resolve(s, &self.thread_id, self.is_agent_viewer);
                // A virtual row can outlive a transcript replacement. Indices are in ascending
                // source order, so checking the last one bounds the entire group.
                if group
                    .indices
                    .last()
                    .is_none_or(|&last| last >= refs.feed.len())
                {
                    return col().key(key.as_str());
                }
                let ctx = ActivityCardContext {
                    thread_id: &self.thread_id,
                    is_agent_viewer: self.is_agent_viewer,
                    workspace_id: self.workspace_id.as_deref(),
                    workspace_path: self.workspace_path.as_deref(),
                    feed: refs.feed,
                    item_revs: refs.item_revs,
                    pending_interactions: refs.pending_interactions,
                    agents: refs.agents,
                    external_cache: self.external_cache.clone(),
                    copied_key: self.copied_key.as_deref(),
                    shared_version: self.shared_version,
                    inline_turn_started_at_ms: *inline_turn_started_at_ms,
                };
                build_activity_group_card(s, k, t, key, group, &ctx)
            }
        }
    }
}

fn compute_shared_row_version(s: &AppState, t: &ThemeTokens, props: &ChatFeedProps<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    let ds = &s.desktop_settings;
    (
        t.dark,
        s.effective_reduced_transparency(),
        s.effective_high_contrast(),
        ds.accent_palette,
        ds.motion_style,
    )
        .hash(&mut h);
    (
        s.effective_reduce_motion(),
        s.ui_scale.to_bits(),
        s.services.waker.is_some(),
    )
        .hash(&mut h);
    (props.thread_key, props.workspace_id, props.workspace_path).hash(&mut h);
    super::html_render::workspace_endpoint_sig(s, props.workspace_id).hash(&mut h);
    s.chat_ui.image_viewer.expanded_html_key().hash(&mut h);
    props.is_agent_viewer.hash(&mut h);
    props
        .external_cache
        .as_ref()
        .map(|c| Arc::as_ptr(c) as usize)
        .hash(&mut h);
    h.finish()
}

/// Computes a lightweight surface-level memo version for `build_chat_feed_memoized`.
/// Returns `None` when interactive cards (pending approvals/asks or expanded diffs) require
/// direct rebuilds so their embedded inputs stay live while unchanged transcript rows still hit
/// their per-row memos.
pub(super) fn compute_feed_surface_version(
    s: &AppState,
    t: &ThemeTokens,
    props: &ChatFeedProps<'_>,
) -> Option<u64> {
    let refs = FeedRefs::resolve(s, props.thread_id, props.is_agent_viewer);
    let developer_mode = s.desktop_settings.developer_mode && !props.is_agent_viewer;
    let visible_count = s.chat_ui.visible_count_for(props.thread_key);
    if !refs.pending_interactions.is_empty()
        || super::model::has_visible_diff(&s.chat_ui, refs.feed, developer_mode, visible_count)
    {
        return None;
    }
    let copied_key = s
        .chat_ui
        .copied_feedback
        .as_ref()
        .filter(|(k, _)| s.chat_ui.is_copied(k, s.now_secs))
        .map(|(k, _)| k.as_str());
    let (_, catalog_sig) = cached_mention_catalog_for_state(s);
    let mut h = DefaultHasher::new();
    compute_shared_row_version(s, t, props).hash(&mut h);
    (
        developer_mode,
        props.thread_busy,
        props.hydrating,
        props.transcript_only,
        props.disconnected,
        props.reconnecting,
        props.scroll_area_key,
        props.viewport_key,
        props.frame_key,
    )
        .hash(&mut h);
    (
        visible_count,
        s.chat_ui.feed_scroll(props.thread_key),
        s.chat_ui.dismissed_stop_group(props.thread_key),
        copied_key,
        catalog_sig,
        refs.last_event_seq,
    )
        .hash(&mut h);
    feed_fast_signature(
        refs.feed,
        refs.feed_rev,
        refs.item_revs,
        developer_mode,
        visible_count,
    )
    .hash(&mut h);
    refs.agents.hash(&mut h);
    activity_ui_signature(&s.chat_ui).hash(&mut h);
    s.chat_ui
        .active_sources_drawer
        .as_ref()
        .map(|p| p.message_id.as_str())
        .hash(&mut h);
    super::favicons::favicon_generation().hash(&mut h);
    (
        s.chat_ui.expanded_errors.len(),
        set_signature(s.chat_ui.expanded_errors.iter()),
    )
        .hash(&mut h);
    if props.thread_busy {
        (1u8, s.live_clock_secs() as i64).hash(&mut h);
    } else {
        (0u8, local_day_bucket(s.now_secs)).hash(&mut h);
    }
    super::math::raster_generation().hash(&mut h);
    super::attachments::image_decode_generation().hash(&mut h);
    s.chat_ui.charts.revision.hash(&mut h);
    s.chat_ui.genui.revision.hash(&mut h);
    s.chat_ui.html_renders.revision.hash(&mut h);
    Some(h.finish())
}

/// Memoized entry point around `build_chat_feed` wrapped in `surface_key` so typing in the
/// composer, opening pickers, or hovering chrome skips `select_feed_window` /
/// `build_chat_render_items` entirely while preserving the exact `"chat-feed-surface"` key.
pub fn build_chat_feed_surface(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    props: &ChatFeedProps<'_>,
    surface_key: &str,
) -> El {
    let build = || {
        col()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(build_chat_feed(s, k, t, props))
    };
    match compute_feed_surface_version(s, t, props) {
        Some(ver) => memo(surface_key, ver, build),
        None => build().key(surface_key),
    }
}

fn estimate_virtual_row_height(
    feed: &[FeedItem],
    render_items: &[ChatRenderItem],
    ui: &super::state::ChatUiState,
) -> f32 {
    if render_items.is_empty() {
        return 84.0;
    }
    let mut sum = 0.0_f32;
    for node in render_items {
        let est = match node {
            ChatRenderItem::Row(index) => match &feed[*index] {
                FeedItem::Message {
                    role: FeedMessageRole::User,
                    content,
                    attachments,
                    ..
                } => {
                    let lines = (content.len() as f32 / 64.0).max(1.0);
                    let att = if attachments.is_empty() { 0.0 } else { 52.0 };
                    (52.0 + lines * 22.0 + att).clamp(64.0, 320.0)
                }
                FeedItem::Message {
                    role: FeedMessageRole::Assistant,
                    content,
                    ..
                } => {
                    let newlines =
                        content.as_bytes().iter().filter(|&&b| b == b'\n').count() as f32;
                    let wrapped = (content.len() as f32 / 78.0).max(1.0);
                    (46.0 + wrapped.max(newlines) * 22.4).clamp(64.0, 440.0)
                }
                FeedItem::Error { .. } => 104.0,
                item @ FeedItem::Tool { .. } => super::model::html_render_ref(item)
                    .map_or(56.0, |r| (r.height as f32).clamp(80.0, 2000.0)),
                _ => 56.0,
            },
            ChatRenderItem::ActivityGroup(group) => {
                if ui.is_activity_expanded(&group.id, group.default_open) {
                    (64.0 + (group.indices.len() as f32) * 38.0).clamp(96.0, 360.0)
                } else {
                    36.0
                }
            }
            ChatRenderItem::WorkHeader(_) => 26.0,
            ChatRenderItem::WorkDivider(_) => 1.0,
        };
        sum += est;
    }
    (sum / render_items.len() as f32).clamp(84.0, 220.0)
}

/// Builds the scrollable transcript area including day separators, progressive windowing,
/// live growth stack animation, and floating jump-to-latest pill.
pub fn build_chat_feed(s: &AppState, k: &Kit, t: &ThemeTokens, props: &ChatFeedProps<'_>) -> El {
    let developer_mode = s.desktop_settings.developer_mode && !props.is_agent_viewer;
    let refs = FeedRefs::resolve(s, props.thread_id, props.is_agent_viewer);
    let visible_count = s.chat_ui.visible_count_for(props.thread_key);
    let (visible, hidden_count) = select_feed_window(refs.feed, developer_mode, visible_count);
    let total_items = visible.len() + hidden_count;

    let working = s.chat_ui.working_orbs.slot(props.is_agent_viewer);
    if visible.is_empty() && refs.pending_interactions.is_empty() {
        working.hide();
        let mut empty_col = col()
            .key(props.frame_key)
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_center()
            .px(24.0)
            .py(20.0);
        if props.transcript_only {
            empty_col = empty_col.child(
                col()
                    .w_full()
                    .max_w(768.0)
                    .pb(16.0)
                    .child(transcript_only_banner(k, t)),
            );
        }
        return empty_col.child(empty_feed_state(
            k,
            t,
            props.hydrating,
            props.disconnected,
            props.reconnecting,
        ));
    }

    let render_items = fold_turn_work(
        refs.feed,
        build_chat_render_items(refs.feed, &visible, props.thread_busy),
        props.thread_busy,
        |id, default_open| s.chat_ui.is_activity_expanded(id, default_open),
    );
    let (catalog, catalog_sig) = cached_mention_catalog_for_state(s);
    let copied_key = s
        .chat_ui
        .copied_feedback
        .as_ref()
        .filter(|(k, _)| s.chat_ui.is_copied(k, s.now_secs))
        .map(|(k, _)| k.as_str());

    let mut rows: Vec<RowSpec> = Vec::with_capacity(render_items.len() + 6);
    if props.transcript_only {
        rows.push(RowSpec::Ready {
            key: "transcript-only-banner".into(),
            el: Box::new(
                col()
                    .w_full()
                    .max_w(768.0)
                    .child(transcript_only_banner(k, t)),
            ),
        });
    }

    if hidden_count > 0 {
        let next_batch = hidden_count.min(FEED_OLDER_PAGE_SIZE);
        let thread_key_older = props.thread_key.to_string();
        let older_btn = crate::views::base::secondary_button(format!(
            "Show {next_batch} older messages ({hidden_count} hidden)"
        ))
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState| {
            s.chat_ui
                .show_older_messages(&thread_key_older, total_items, FEED_OLDER_PAGE_SIZE);
        })
        .build(k)
        .key("older-messages-btn");
        rows.push(RowSpec::Ready {
            key: "older-messages".into(),
            el: Box::new(
                row()
                    .w_full()
                    .max_w(768.0)
                    .justify_center()
                    .py(4.0)
                    .child(older_btn),
            ),
        });
    }

    let shared_version = compute_shared_row_version(s, t, props);
    let est_row_height = estimate_virtual_row_height(refs.feed, &render_items, &s.chat_ui);

    let mut prev_bucket: Option<(i32, u32)> = None;
    let mut day_bucket_occurrences: HashMap<(i32, u32), usize> = HashMap::new();
    let show_placeholder = should_show_working_placeholder(refs.feed, &visible, props.thread_busy);
    let last_is_live_group = matches!(
        render_items.last(),
        Some(ChatRenderItem::ActivityGroup(group)) if group.is_live
    );
    // The placeholder and a trailing live group are one continuous appearance.
    // A streaming assistant message takes both away, even within the same turn.
    if !show_placeholder && !last_is_live_group {
        working.hide();
    }
    let scroll_state = s.chat_ui.feed_scroll(props.thread_key);
    // Avoid yanking an expanded tool card or raw JSON payload out from under the user's pointer
    // when a new reasoning/tool row arrives inside the trailing live group.
    let live_detail_open = props.thread_busy
        && render_items.last().is_some_and(|node| {
            matches!(node, ChatRenderItem::ActivityGroup(group) if group.is_live
            && group.indices.iter().any(|&idx| {
                let id = item_id(&refs.feed[idx]);
                s.chat_ui.expanded_tool_details.get(id).copied() == Some(true)
                    || s.chat_ui.expanded_raw_io.contains(id)
            }))
        });

    let mut pending_inline_turn_started_at_ms: Option<i64> = None;
    let render_items_len = render_items.len();
    for (node_idx, node) in render_items.into_iter().enumerate() {
        let ts = match &node {
            ChatRenderItem::Row(index) => Some(item_timestamp_ms(&refs.feed[*index])),
            ChatRenderItem::ActivityGroup(group) => {
                Some(item_timestamp_ms(&refs.feed[group.indices[0]]))
            }
            // A turn's header and divider sit inside the day its user message opened.
            ChatRenderItem::WorkHeader(_) | ChatRenderItem::WorkDivider(_) => None,
        };
        if let Some((ts, bucket)) = ts.and_then(|ts| Some((ts, day_bucket_key(ts)?))) {
            if prev_bucket.is_some() && prev_bucket != Some(bucket) {
                let key = next_day_separator_key(bucket, &mut day_bucket_occurrences);
                rows.push(RowSpec::Ready {
                    key,
                    el: Box::new(row().w_full().max_w(768.0).child(day_separator_row(
                        k,
                        t,
                        format_day_separator(ts, s.now_secs),
                    ))),
                });
            }
            prev_bucket = Some(bucket);
        }

        match node {
            ChatRenderItem::Row(index) => {
                let id = item_id(&refs.feed[index]);
                rows.push(RowSpec::Item {
                    key: format!("row:{id}"),
                    id: id.to_string(),
                    index,
                });
            }
            ChatRenderItem::ActivityGroup(group) => {
                let inline_turn_started_at_ms = pending_inline_turn_started_at_ms
                    .take()
                    .filter(|_| group.is_live && node_idx + 1 == render_items_len);
                rows.push(RowSpec::Group {
                    key: format!("group:{}", group.id),
                    group,
                    inline_turn_started_at_ms,
                });
            }
            ChatRenderItem::WorkHeader(work) => {
                // Avoid stacking "Working for Xs" directly above a single live ActivityGroup's
                // own disclosure header; multi-step live turns, folded live turns, and completed
                // turns keep their outer TurnWork header.
                let redundant_live_single =
                    work.is_live() && node_idx + 2 == render_items_len && last_is_live_group;
                if redundant_live_single {
                    pending_inline_turn_started_at_ms = Some(work.started_at_ms);
                    continue;
                }
                let now_ms = (s.live_clock_secs() * 1000.0) as i64;
                let open = s
                    .chat_ui
                    .is_activity_expanded(&work.id, work.default_open());
                rows.push(RowSpec::Ready {
                    key: format!("work:{}", work.id),
                    el: Box::new(work_header_row(k, t, &work, open, now_ms)),
                });
            }
            ChatRenderItem::WorkDivider(id) => {
                rows.push(RowSpec::WorkDivider {
                    key: format!("work-divider:{id}"),
                });
            }
        }
    }

    if show_placeholder {
        rows.push(RowSpec::Ready {
            key: "working-placeholder".into(),
            el: Box::new(working_placeholder_row(
                t,
                working.show(
                    props.thread_id,
                    t.accent,
                    s.effective_reduce_motion(),
                    s.app_elapsed_secs,
                ),
            )),
        });
    }

    let total_interactions = refs.pending_interactions.len();
    for (idx, interaction) in refs.pending_interactions.iter().enumerate() {
        rows.push(RowSpec::Ready {
            key: interaction_card_key(interaction),
            el: Box::new(build_interaction_card(
                s,
                k,
                t,
                props.workspace_id,
                props.thread_key,
                interaction,
                idx + 1,
                total_interactions,
                props.interaction_errors,
            )),
        });
    }

    let tk_at = props.thread_key.to_string();
    let tk_far = props.thread_key.to_string();
    let tk_top = props.thread_key.to_string();
    let frame_key_str = props.frame_key.to_string();

    // Rows are built by index at layout time, so a commit builds and hashes only the mounted
    // window (the viewport and its overscan) rather than every row in the loaded page.
    let expanded_live_group_id = props.thread_busy.then_some(()).and_then(|()| {
        if let Some(RowSpec::Group { group, .. }) = rows
            .iter()
            .rev()
            .find(|r| matches!(r, RowSpec::Group { .. }))
            && group.is_live
            && s.chat_ui.expanded_activity_groups.get(&group.id).copied() == Some(true)
        {
            Some(group.id.clone())
        } else {
            None
        }
    });
    // Track one-shot dismissal in `ChatUiState` rather than relying solely on Rune's internal
    // `StopState`: toggling `stick_bottom` to `false` while detached clears Rune's disarmed key,
    // which otherwise re-arms the guard and snaps the viewport back to the group header every time
    // the user scrolls down to the bottom.
    let expanded_live_group_header = expanded_live_group_id
        .as_deref()
        .filter(|id| {
            !scroll_state.is_detached()
                && !live_detail_open
                && s.chat_ui.dismissed_stop_group(props.thread_key) != Some(*id)
        })
        .map(|id| format!("group-hdr:{id}"));
    let stop_group_at = expanded_live_group_id.clone();
    let row_count = rows.len();
    let feed_rows = Rc::new(FeedRows {
        rows,
        thread_id: props.thread_id.to_string(),
        workspace_id: props.workspace_id.map(str::to_string),
        workspace_path: props.workspace_path.map(str::to_string),
        catalog,
        catalog_sig,
        shared_version,
        external_cache: props.external_cache.clone(),
        is_agent_viewer: props.is_agent_viewer,
        copied_key: copied_key.map(str::to_string),
        kit: k.clone(),
        tokens: *t,
    });
    let keys = Rc::clone(&feed_rows);

    let rows_stack = col()
        .key("chat-feed-rows")
        .w_full()
        .items_center()
        .px(layout::TRANSCRIPT_PX)
        .pt(20.0)
        .pb(layout::TRANSCRIPT_BOTTOM_GAP)
        .gap(14.0)
        // Clear row/action hover fills immediately on pointer exit so rapid upward sweeps never
        // leave multiple transcript items visibly highlighted simultaneously.
        .hover_motion_within(Anim::INSTANT, Anim::INSTANT)
        .growth(s.motion_tokens().growth_spec())
        .virtual_rows(
            row_count,
            est_row_height,
            move |_: &AppState, i| {
                Cow::Owned(
                    keys.rows
                        .get(i)
                        .map(RowSpec::key)
                        .unwrap_or_default()
                        .to_string(),
                )
            },
            move |s: &AppState, i| feed_rows.build(s, i),
        )
        // A single rich reply can fill the viewport. Size the buffer by viewport
        // instead of building Rune's default minimum of 32 rows at the pinned end.
        .virtual_overscan(1.0, 0.5);

    let mut viewport = col()
        .key(props.viewport_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: !scroll_state.is_detached() && !live_detail_open,
        })
        .scroll_edge_fade(FEED_SCROLL_EDGE_FADE)
        .on_at_bottom(move |s: &mut AppState, at| {
            let was_detached = s.chat_ui.feed_scroll(&tk_at).is_detached();
            s.chat_ui
                .update_scroll_state(&tk_at, Some(at), None, total_items);
            if let Some(group_id) = &stop_group_at
                && (!at || was_detached)
            {
                s.chat_ui.dismiss_stop_group(&tk_at, group_id);
            }
        })
        .on_far_from_bottom_under(160.0, &frame_key_str, move |s: &mut AppState, far| {
            s.chat_ui
                .update_scroll_state(&tk_far, None, Some(far), total_items);
        })
        .on_near_top_if(FEED_TOP_DIVIDER_THRESHOLD, move |s: &mut AppState, near| {
            s.chat_ui.update_near_top(&tk_top, near)
        })
        .child(rows_stack);
    if let Some(hdr_key) = expanded_live_group_header {
        viewport = viewport.stick_bottom_stop_at(hdr_key, 12.0);
    }

    let scrolled = scroll_bar(k, props.scroll_area_key, props.viewport_key, viewport)
        .w_full()
        .grow(1.0)
        .min_h(0.0);

    let mut frame = col()
        .key(props.frame_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(scrolled);

    if scroll_state.is_scrolled_from_top() {
        frame = frame.child(
            el().key("chat-feed-top-divider")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(1.0)
                .fill(t.border_muted)
                .transition(Transition::none())
                .a11y_hidden(),
        );
    }

    if let Some(unseen) = scroll_state.jump_count(total_items) {
        let motion = s.motion_tokens();
        let enter = motion.floating_pill_transition();
        // Pop in crisply on appear, dismiss immediately on click or bottom return so no ghost
        // lingers over transcript rows and no exiting box lets underlying I-beam cursors bleed.
        let pill_transition = Transition::asymmetric(enter, Transition::none())
            .springs(SpringPair::new(enter.springs.enter, Spring::NONE));
        let tk_jump = props.thread_key.to_string();
        let vp_jump = props.viewport_key.to_string();
        let stop_group_jump = expanded_live_group_id.clone();
        let pill = scroll_to_latest_pill(k, t, unseen, move |s: &mut AppState, tx: &mut Tx| {
            s.chat_ui.mark_jumped_to_latest(&tk_jump, total_items);
            if let Some(group_id) = &stop_group_jump {
                s.chat_ui.dismiss_stop_group(&tk_jump, group_id);
            }
            tx.scroll_to_bottom(&vp_jump);
        });
        frame = frame.child(
            row()
                .key("jump-to-latest-wrap")
                .pin(Some(0.0), None, Some(0.0), Some(8.0))
                .justify_center()
                .transition(pill_transition)
                .motion_intent(motion.overshoot_intent())
                .child(pill),
        );
    }

    frame
}

/// "Worked for 1m 14s ›": pressing it opens or folds the turn's work above its answer.
fn work_header_row(k: &Kit, t: &ThemeTokens, work: &TurnWork, open: bool, now_ms: i64) -> El {
    let toggle_id = work.id.clone();
    let line = TraceSummary::new(work.label(now_ms))
        .open(open)
        .on_toggle(move |s: &mut AppState| s.chat_ui.toggle_activity(&toggle_id, open))
        .build(k, t);
    row().w_full().max_w(768.0).min_w(0.0).child(line)
}

/// The hairline between a finished turn's work line and its answer.
fn work_divider_row(t: &ThemeTokens) -> El {
    col().w_full().max_w(768.0).child(hairline(t))
}

fn next_day_separator_key(
    bucket: (i32, u32),
    occurrences: &mut HashMap<(i32, u32), usize>,
) -> String {
    let occ = occurrences.entry(bucket).or_insert(0);
    let key = if *occ == 0 {
        format!("day:{}:{}", bucket.0, bucket.1)
    } else {
        format!("day:{}:{}:{}", bucket.0, bucket.1, *occ)
    };
    *occ += 1;
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FeedItem, FeedMessageRole, ToolRunStatus};
    use rune::{Env, Runtime};
    use serde_json::json;

    #[test]
    fn non_monotonic_day_buckets_produce_unique_separator_keys() {
        let mut occ = HashMap::new();
        let keys = [
            next_day_separator_key((2026, 336), &mut occ),
            next_day_separator_key((2026, 335), &mut occ),
            next_day_separator_key((2026, 336), &mut occ),
        ];
        assert_eq!(
            keys,
            [
                "day:2026:336".to_string(),
                "day:2026:335".to_string(),
                "day:2026:336:1".to_string(),
            ]
        );
    }

    fn live_demo_runtime(feed: Vec<FeedItem>, streaming: bool) -> Runtime<AppState> {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.onboarding.completed = true;
        s.shell_ui.viewport_width = 1100.0;
        s.desktop_settings.reduce_motion = false;
        crate::scene_chat_demo(&mut s);
        let rt = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
        rt.pending_interactions.clear();
        rt.streaming = streaming;
        rt.replace_feed(feed);
        let mut runtime = Runtime::new(s, crate::root_view, (1100.0, 720.0), Env::new(false, 2.0));
        runtime.frame(0.0);
        for _ in 0..8 {
            runtime.frame(1.0 / 60.0);
        }
        runtime
    }

    #[test]
    fn live_scroll_up_does_not_false_count_or_snap_back() {
        let mut feed: Vec<FeedItem> = (0..18)
            .map(|i| {
                crate::demo_text(
                    &format!("m{i}"),
                    if i % 2 == 0 {
                        FeedMessageRole::User
                    } else {
                        FeedMessageRole::Assistant
                    },
                    &"Long enough line to make the chat transcript scroll comfortably. ".repeat(3),
                    1_700_000_000_000 + i * 1_000,
                )
            })
            .collect();
        feed.push(crate::demo_text(
            "u-live",
            FeedMessageRole::User,
            "Explain this carefully.",
            1_700_000_020_000,
        ));
        let mut rt = live_demo_runtime(feed, true);
        assert_eq!(rt.scroll_at_bottom("chat-feed-scroll"), Some(true));

        // Two items arrive while pinned at the bottom (user already sees them).
        rt.update(|s, _| {
            let tr = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
            let mut r =
                crate::demo_reasoning("r-live", "Thinking through the steps", 1_700_000_021_000);
            if let FeedItem::Reasoning { streaming, .. } = &mut r {
                *streaming = true;
            }
            tr.push_feed_item(r);
            tr.push_feed_item(crate::demo_tool(
                "t-live",
                "read",
                ToolRunStatus::Running,
                json!({ "path": "src/main.rs" }),
                None,
                1_700_000_022_000,
            ));
        });
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.scroll_at_bottom("chat-feed-scroll"), Some(true));

        // Scroll up slightly during the live turn.
        let (x, y) = rt.find("chat-feed-scroll").unwrap();
        rt.wheel(x, y, 48.0);
        for _ in 0..12 {
            rt.frame(1.0 / 60.0);
        }
        let (_, offset_after_up) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, max_after_up) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(
            offset_after_up < max_after_up - 1.0,
            "expected detached offset"
        );
        assert!(
            rt.presented("jump-to-latest-pill").is_none(),
            "prior pinned arrivals must not trigger false '2 new updates' pill"
        );

        // Simulate ~300ms of routine timer ticks and streaming text deltas.
        for tick in 0..18 {
            rt.update(|s, _| {
                if tick % 6 == 0 {
                    s.now_secs += 1.0;
                }
                let tr = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
                if let Some(FeedItem::Reasoning { content, .. }) =
                    tr.feed.iter_mut().find(|it| item_id(it) == "r-live")
                {
                    content.push_str(" more detail");
                }
                tr.feed_rev = tr.feed_rev.wrapping_add(1);
                tr.sync_item_revs();
            });
            rt.frame(1.0 / 60.0);
        }
        let (_, offset_later) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        assert!(
            (offset_later - offset_after_up).abs() < 1.0,
            "detached viewport snapped back: before={offset_after_up} after={offset_later}"
        );
        assert!(
            rt.presented("jump-to-latest-pill").is_none(),
            "timer ticks and streaming deltas must not invent unseen updates"
        );

        // A genuinely new item arriving while detached DOES show "1 new update".
        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(crate::demo_reasoning(
                    "r-live-2",
                    "New reasoning step",
                    1_700_000_025_000,
                ));
        });
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.presented("jump-to-latest-pill").is_some());
        assert!(rt.accessibility_json().to_string().contains("1 new update"));

        // Clicking the pill dismisses it immediately (no lingering exiting ghost).
        let (px, py) = rt.find("jump-to-latest-pill").unwrap();
        rt.pointer_move(px, py);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.cursor(), rune::Cursor::Pointer);
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.presented("jump-to-latest-pill").is_none(),
            "pill must dismiss crisply without lingering ghost"
        );
    }

    #[test]
    fn expanding_live_tool_pauses_auto_scroll_for_new_thinking() {
        let mut feed: Vec<FeedItem> = (0..16)
            .map(|i| {
                crate::demo_text(
                    &format!("m{i}"),
                    if i % 2 == 0 {
                        FeedMessageRole::User
                    } else {
                        FeedMessageRole::Assistant
                    },
                    &"Scrollable conversation row content. ".repeat(3),
                    1_700_000_000_000 + i * 1_000,
                )
            })
            .collect();
        feed.push(crate::demo_text(
            "u-live",
            FeedMessageRole::User,
            "Inspect file",
            1_700_000_020_000,
        ));
        feed.push(crate::demo_tool(
            "t-inspect",
            "read",
            ToolRunStatus::Completed,
            json!({ "path": "Cargo.toml" }),
            Some(json!({ "content": "[package]\nname = \"demo\"\n" })),
            1_700_000_021_000,
        ));
        let mut rt = live_demo_runtime(feed, true);
        rt.update(|s, _| {
            s.chat_ui
                .expanded_activity_groups
                .insert("activity-t-inspect".into(), true);
            s.chat_ui
                .expanded_tool_details
                .insert("t-inspect".into(), true);
        });
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        let ([_, raw_y_before, _, _], _) = rt
            .presented("raw-toggle:t-inspect")
            .expect("Show raw JSON should be visible");

        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(crate::demo_reasoning(
                    "r-next",
                    "A newly arriving thinking block that would otherwise shift rows up.\n\nSecond paragraph.",
                    1_700_000_022_000,
                ));
        });
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let ([_, raw_y_after, _, _], _) = rt
            .presented("raw-toggle:t-inspect")
            .expect("Show raw JSON should stay visible");
        assert!(
            (raw_y_after - raw_y_before).abs() < 1.0,
            "auto-scroll shifted Show raw JSON from y={raw_y_before} to y={raw_y_after}"
        );
    }

    #[test]
    fn feed_top_divider_tracks_scroll_and_hover_clears_immediately() {
        let mut feed: Vec<FeedItem> = (0..18)
            .map(|i| {
                crate::demo_text(
                    &format!("m{i}"),
                    if i % 2 == 0 {
                        FeedMessageRole::User
                    } else {
                        FeedMessageRole::Assistant
                    },
                    &"Scrollable conversation row content to overflow the feed viewport. "
                        .repeat(3),
                    1_700_000_000_000 + i * 1_000,
                )
            })
            .collect();
        feed.push(crate::demo_tool(
            "t0",
            "read",
            ToolRunStatus::Completed,
            json!({ "path": "src/file_0.rs" }),
            Some(json!({ "ok": true })),
            1_700_000_020_000,
        ));
        feed.push(crate::demo_tool(
            "t1",
            "read",
            ToolRunStatus::Completed,
            json!({ "path": "src/file_1.rs" }),
            Some(json!({ "ok": true })),
            1_700_000_021_000,
        ));
        let mut rt = live_demo_runtime(feed, false);
        rt.update(|s, _| {
            s.chat_ui
                .expanded_activity_groups
                .insert("activity-t0".into(), true);
        });
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.presented("chat-feed-top-divider").is_some(),
            "top divider should show when scrolled down from top"
        );

        // Hover two rows back-to-back within one 60Hz frame; only the latest row stays lit.
        let r0 = rt.presented("activity-t0:node:0").unwrap().0;
        let r1 = rt.presented("activity-t0:node:1").unwrap().0;
        let lit_steps =
            |rt: &Runtime<AppState>| -> Vec<(Option<String>, [f32; 4], Option<rune::Color>)> {
                rt.elements()
                    .into_iter()
                    .filter(|e| {
                        e.key.as_deref() == Some("step-line")
                            && e.rect[1] >= r0[1] - 2.0
                            && e.rect[1] <= r1[1] + r1[3] + 2.0
                            && e.effective_fill.is_some_and(|c| c.a > 0.01)
                    })
                    .map(|e| (e.key, e.rect, e.effective_fill))
                    .collect()
            };
        let step_lines_debug =
            |rt: &Runtime<AppState>| -> Vec<(Option<String>, [f32; 4], Option<rune::Color>)> {
                rt.elements()
                    .into_iter()
                    .filter(|e| {
                        e.key.as_deref() == Some("step-line")
                            || e.key.as_deref() == Some("activity-t0:node:0")
                            || e.key.as_deref() == Some("activity-t0:node:1")
                    })
                    .map(|e| (e.key, e.rect, e.effective_fill))
                    .collect()
            };
        rt.pointer_move(r0[0] + 40.0, r0[1] + r0[3] * 0.5);
        rt.frame(1.0 / 60.0);
        let first = lit_steps(&rt);
        assert_eq!(
            first.len(),
            1,
            "expected first hovered row to light up; steps={:?}",
            step_lines_debug(&rt)
        );
        rt.pointer_move(r1[0] + 40.0, r1[1] + r1[3] * 0.5);
        rt.frame(1.0 / 60.0);
        let second = lit_steps(&rt);
        assert_eq!(
            second.len(),
            1,
            "rapid pointer sweep must clear previous row hover immediately; lit={second:?}"
        );

        // Scroll to the top edge: top divider hides. Scroll down again: top divider returns.
        let (x, y) = rt.find("chat-feed-scroll").unwrap();
        for _ in 0..4 {
            rt.wheel(x, y, 100_000.0);
            for _ in 0..4 {
                rt.frame(1.0 / 60.0);
            }
        }
        let (_, offset_top) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        assert!(offset_top < 4.0, "expected scroll at top, got {offset_top}");
        assert!(
            rt.presented("chat-feed-top-divider").is_none(),
            "top divider should hide at the top edge"
        );
        rt.wheel(x, y, -120.0);
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.presented("chat-feed-top-divider").is_some(),
            "top divider should reappear after scrolling away from top"
        );
    }

    #[test]
    fn live_single_group_omits_redundant_work_header_but_preserves_multi_and_completed() {
        let single_live = vec![
            crate::demo_text("u1", FeedMessageRole::User, "Go", 1_700_000_000_000),
            crate::demo_reasoning("r1", "Thinking", 1_700_000_001_000),
        ];
        let mut rt_single = live_demo_runtime(single_live, true);
        rt_single.update(|s, _| s.now_secs = 1_700_000_014.0);
        rt_single.frame(1.0 / 60.0);
        assert!(rt_single.presented("work:work-u1").is_none());
        assert!(rt_single.presented("group-hdr:activity-r1").is_some());
        let single_a11y = rt_single.accessibility_json().to_string();
        assert!(
            single_a11y.contains("Thinking 14s"),
            "single live group must display turn elapsed time when WorkHeader is omitted: {single_a11y}"
        );
        assert!(
            !single_a11y.contains("Thinking 13s"),
            "single live group must use turn start time (u1), not reasoning start time (r1)"
        );

        // Advancing the live clock by 1s must invalidate the feed surface and tick the timer.
        rt_single.update(|s, _| s.now_secs = 1_700_000_015.0);
        rt_single.frame(1.0 / 60.0);
        assert!(
            rt_single
                .accessibility_json()
                .to_string()
                .contains("Thinking 15s"),
            "omitted-WorkHeader live timer must re-render every second"
        );

        // Starting a tool switches the header timer to the tool's own elapsed time (2s, not 15s).
        rt_single.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(crate::demo_tool(
                    "cm-1",
                    "codeMode",
                    ToolRunStatus::Running,
                    json!({ "code": "return 1;" }),
                    None,
                    1_700_000_013_000,
                ));
        });
        rt_single.frame(1.0 / 60.0);
        let running_a11y = rt_single.accessibility_json().to_string();
        assert!(
            running_a11y.contains("Running Code Mode 2s"),
            "active tool must show its own elapsed time: {running_a11y}"
        );
        assert!(
            !running_a11y.contains("15s"),
            "active tool must not show cumulative turn time"
        );

        let multi_live = vec![
            crate::demo_text("u1", FeedMessageRole::User, "Go", 1_700_000_000_000),
            crate::demo_reasoning("r1", "First thought", 1_700_000_001_000),
            crate::demo_text(
                "a-mid",
                FeedMessageRole::Assistant,
                "Interim update",
                1_700_000_002_000,
            ),
            crate::demo_reasoning("r2", "Second thought", 1_700_000_003_000),
        ];
        let mut rt_multi = live_demo_runtime(multi_live, true);
        rt_multi.update(|s, _| s.now_secs = 1_700_000_014.0);
        rt_multi.frame(1.0 / 60.0);
        assert!(rt_multi.presented("work:work-u1").is_some());
        let multi_a11y = rt_multi.accessibility_json().to_string();
        assert!(
            multi_a11y.contains("Working for 14s"),
            "multi-step live turn must keep outer Working for 14s header: {multi_a11y}"
        );
        assert!(
            !multi_a11y.contains("Thinking 14s") && !multi_a11y.contains("Thinking 11s"),
            "multi-step live turn must not show a duplicate timer on inner Thinking: {multi_a11y}"
        );

        let completed = vec![
            crate::demo_text("u1", FeedMessageRole::User, "Go", 1_700_000_000_000),
            crate::demo_reasoning("r1", "Thought", 1_700_000_001_000),
            crate::demo_text(
                "a-final",
                FeedMessageRole::Assistant,
                "Done.",
                1_700_000_014_000,
            ),
        ];
        let rt_done = live_demo_runtime(completed, false);
        assert!(rt_done.presented("work:work-u1").is_some());
    }

    #[test]
    fn expanded_live_group_stop_fires_once_and_does_not_snap_back_on_scroll_down() {
        let mut feed: Vec<FeedItem> = (0..18)
            .map(|i| {
                crate::demo_text(
                    &format!("m{i}"),
                    if i % 2 == 0 {
                        FeedMessageRole::User
                    } else {
                        FeedMessageRole::Assistant
                    },
                    &"Long enough line to make the chat transcript scroll comfortably. ".repeat(5),
                    1_700_000_000_000 + i * 1_000,
                )
            })
            .collect();
        feed.push(crate::demo_text(
            "u-live",
            FeedMessageRole::User,
            "Explain more",
            1_700_000_020_000,
        ));
        for k in 0..4 {
            let mut r = crate::demo_reasoning(
                &format!("r{k}"),
                &format!(
                    "**Step {k}**\n\n{}",
                    "Detailed thinking paragraph explaining what we are checking and why it matters. "
                        .repeat(8)
                ),
                1_700_000_021_000 + k * 2_000,
            );
            if let FeedItem::Reasoning { streaming, .. } = &mut r {
                *streaming = k == 3;
            }
            feed.push(r);
            if k < 3 {
                feed.push(crate::demo_tool(
                    &format!("t{k}"),
                    "codeMode",
                    ToolRunStatus::Completed,
                    json!({ "code": "return 1;" }),
                    Some(json!({ "ok": true })),
                    1_700_000_022_000 + k * 2_000,
                ));
            }
        }
        let mut rt = live_demo_runtime(feed, true);

        // Expanding a tall live group stops once at its header instead of burying the header.
        rt.update(|s, _| s.chat_ui.toggle_activity("activity-r0", false));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        let (_, stopped_off) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, stopped_max) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(
            stopped_off < stopped_max - 100.0,
            "expected stop above bottom"
        );
        assert!(
            rt.presented("group-hdr:activity-r0")
                .is_some_and(|(r, _)| r[1] > 0.0 && r[1] < 80.0),
            "expected group header anchored near viewport top"
        );

        // Scrolling down past the header to the bottom (and continuing into the bottom wall)
        // must be strictly monotonic and stay pinned without snapping back to the header.
        let (x, y) = rt.find("chat-feed-scroll").unwrap();
        let mut prev_off = stopped_off;
        for step in 0..20 {
            rt.wheel(x, y, -120.0);
            rt.frame(1.0 / 60.0);
            let (_, off) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
            assert!(
                off >= prev_off - 0.5,
                "step {step}: downward scroll snapped back from {prev_off} to {off}"
            );
            prev_off = off;
        }
        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        let (_, off) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, max) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(
            (off - max).abs() < 1.0,
            "expected at bottom: off={off} max={max}"
        );
        assert_eq!(rt.scroll_pinned("chat-feed-scroll"), Some(true));

        // Extra bottom-wall ticks (and phased trackpad momentum) must not snap back.
        for dy in [-2.0, -40.0, -1.0] {
            rt.wheel(x, y, dy);
            rt.frame(1.0 / 60.0);
            let (_, off_now) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
            let (_, max_now) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
            assert!(
                (off_now - max_now).abs() < 1.0,
                "wall tick dy={dy} snapped back: off={off_now} max={max_now}"
            );
        }

        // Appending a new running tool keeps the pinned viewport at the bottom.
        rt.update(|s, _| {
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(crate::demo_tool(
                    "t3",
                    "codeMode",
                    ToolRunStatus::Running,
                    json!({ "code": "return 2;" }),
                    None,
                    1_700_000_035_000,
                ));
        });
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        let (_, off_after) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, max_after) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(max_after > max);
        assert!(
            (off_after - max_after).abs() < 1.0,
            "new tool detached pinned bottom: off={off_after} max={max_after}"
        );
        assert_eq!(rt.scroll_pinned("chat-feed-scroll"), Some(true));

        // Opening and closing a tool detail while at bottom must not re-arm the snap-back.
        rt.update(|s, _| s.chat_ui.toggle_tool("t2", false));
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, _| s.chat_ui.toggle_tool("t2", true));
        for _ in 0..15 {
            rt.frame(1.0 / 60.0);
        }
        rt.wheel(x, y, -20.0);
        for _ in 0..5 {
            rt.frame(1.0 / 60.0);
        }
        let (_, off_tool) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, max_tool) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(
            (off_tool - max_tool).abs() < 2.0,
            "closing tool detail snapped back: off={off_tool} max={max_tool}"
        );

        // Scrolling up stays detached even across `tx.settle()` (e.g. toggling a toolbar popover).
        rt.wheel(x, y, 400.0);
        for _ in 0..10 {
            rt.frame(1.0 / 60.0);
        }
        let (_, detached_off) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        rt.update(|s, tx| {
            s.shell_ui.toolbar_popover_open = true;
            tx.settle();
        });
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let (_, settled_off) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        assert!(
            (settled_off - detached_off).abs() < 2.0,
            "tx.settle() yanked detached viewport: before={detached_off} after={settled_off}"
        );

        // Clicking the jump pill after a new item arrives lands and stays at the bottom.
        rt.update(|s, _| {
            s.shell_ui.toolbar_popover_open = false;
            s.thread_runtime_by_id
                .get_mut("th-demo")
                .unwrap()
                .push_feed_item(crate::demo_reasoning(
                    "r4",
                    "More thought",
                    1_700_000_040_000,
                ));
        });
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let (px, py) = rt.find("jump-to-latest-pill").expect("jump pill");
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
        rt.wheel(x, y, -20.0);
        for _ in 0..6 {
            rt.frame(1.0 / 60.0);
        }
        let (_, off_pill) = rt.scroll_offset_f64("chat-feed-scroll").unwrap();
        let (_, max_pill) = rt.scroll_max_f64("chat-feed-scroll").unwrap();
        assert!(
            (off_pill - max_pill).abs() < 1.0,
            "jump pill did not stay at bottom: off={off_pill} max={max_pill}"
        );

        // Collapsing and re-opening the live group re-arms the stop guard once.
        rt.update(|s, _| s.chat_ui.toggle_activity("activity-r0", true));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        rt.update(|s, _| s.chat_ui.toggle_activity("activity-r0", false));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.presented("group-hdr:activity-r0")
                .is_some_and(|(r, _)| r[1] > 0.0 && r[1] < 80.0),
            "re-opened live group should stop once at header again"
        );
    }
}
