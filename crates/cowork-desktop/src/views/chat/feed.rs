//! Virtualized, bottom-sticky chat feed shared by `ChatView` and `AgentRunViewer`.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{El, ImageCache, ScrollSpec, Tx, col, memo, row};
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
    Group { key: String, group: ActivityGroup },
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
                let ctx = FeedRowContext {
                    workspace_id: self.workspace_id.as_deref(),
                    workspace_path: self.workspace_path.as_deref(),
                    catalog: &self.catalog,
                    external_cache: self.external_cache.clone(),
                    is_agent_viewer: self.is_agent_viewer,
                    copied_key: scoped_copied,
                    interim_note,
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
                        s.chat_ui.open_citation_sources.contains(id).hash(&mut h);
                    }
                    FeedItem::Error { .. } => {
                        s.chat_ui.expanded_errors.contains(id).hash(&mut h);
                    }
                    _ => {}
                }
                if item_has_math(item) {
                    super::math::raster_generation().hash(&mut h);
                }
                if item_has_images(item) {
                    super::attachments::image_decode_generation().hash(&mut h);
                    s.chat_ui.charts.revision.hash(&mut h);
                }
                memo(key.as_str(), h.finish(), || {
                    build_feed_row(s, k, t, item, &ctx)
                })
            }
            RowSpec::Group { key, group } => {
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
    (
        s.chat_ui.open_citation_sources.len(),
        set_signature(s.chat_ui.open_citation_sources.iter()),
    )
        .hash(&mut h);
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
    // The placeholder and a trailing live group are one continuous appearance.
    // A streaming assistant message takes both away, even within the same turn.
    if !show_placeholder
        && !matches!(render_items.last(), Some(ChatRenderItem::ActivityGroup(group)) if group.is_live)
    {
        working.hide();
    }
    for node in render_items {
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
                rows.push(RowSpec::Group {
                    key: format!("group:{}", group.id),
                    group,
                });
            }
            ChatRenderItem::WorkHeader(work) => {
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
                    t.dark,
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
    let frame_key_str = props.frame_key.to_string();

    // Rows are built by index at layout time, so a commit builds and hashes only the mounted
    // window (the viewport and its overscan) rather than every row in the loaded page.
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

    let viewport = col()
        .key(props.viewport_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: true })
        .on_at_bottom(move |s: &mut AppState, at| {
            s.chat_ui
                .update_scroll_state(&tk_at, Some(at), None, total_items);
        })
        .on_far_from_bottom_under(160.0, &frame_key_str, move |s: &mut AppState, far| {
            s.chat_ui
                .update_scroll_state(&tk_far, None, Some(far), total_items);
        })
        .child(rows_stack);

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

    if let Some(unseen) = s
        .chat_ui
        .feed_scroll(props.thread_key)
        .jump_count(total_items)
    {
        let motion = s.motion_tokens();
        let tk_jump = props.thread_key.to_string();
        let vp_jump = props.viewport_key.to_string();
        let pill = scroll_to_latest_pill(k, t, unseen, move |s: &mut AppState, tx: &mut Tx| {
            s.chat_ui.mark_jumped_to_latest(&tk_jump, total_items);
            tx.scroll_to_bottom(&vp_jump);
        });
        frame = frame.child(
            row()
                .key("jump-to-latest-wrap")
                .pin(Some(0.0), None, Some(0.0), Some(14.0))
                .justify_center()
                .transition(motion.floating_pill_transition())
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
}
