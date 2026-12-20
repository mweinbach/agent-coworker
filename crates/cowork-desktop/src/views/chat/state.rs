//! Ephemeral UI state owned by `views/chat/`.
//!
//! Kept isolated here and attached once on `AppState` (`chat_ui`) so chat UI interactions,
//! collapsibles, popovers, scroll indicators, and per-prompt edit buffers stay clean without
//! coupling core store reducers to widget-level details.

use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use rune::TextEdit;
use rune_kit::ComboboxState;
use rune_kit::diff::DiffState;

use crate::state::{ChatInteraction, FeedItem, ToolRunStatus};

use super::model::{MentionItem, awaiting_tool_approval};

pub const DEFAULT_VISIBLE_FEED_COUNT: usize = 80;
pub const FEED_OLDER_PAGE_SIZE: usize = 60;
const COPY_FEEDBACK_DURATION_SECS: f64 = 1.6;
const MAX_TOOL_DIFF_STATES: usize = 32;
const MAX_GENUI_INPUTS: usize = 128;

/// Resolved external source attached to an assistant citation chip or sources popover.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CitationSource {
    pub url: String,
    pub title: Option<String>,
    pub domain: Option<String>,
}

/// Active inline citation carousel popover state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CitationPopoverState {
    pub anchor_key: String,
    pub sources: Vec<CitationSource>,
    pub active_index: usize,
}

/// Tool or MCP call captured in an assistant turn and displayed in the Sources sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolSourceEntry {
    pub id: String,
    pub tool_name: String,
    pub title: Option<String>,
    pub status: ToolRunStatus,
    pub input: serde_json::Value,
    pub output: Option<serde_json::Value>,
    pub error: Option<String>,
}

/// Active right-side Sources drawer opened from an assistant message footer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourcesDrawerState {
    pub message_id: String,
    pub sources: Vec<CitationSource>,
    pub tools: Vec<ToolSourceEntry>,
}

/// Active clicked `@`-mention overview popover state inside a user message bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MentionPopoverState {
    pub anchor_key: String,
    pub item: MentionItem,
}

#[derive(Clone, Copy, Default, Hash)]
pub(super) struct FeedScroll {
    away_from_bottom: bool,
    far_from_bottom: bool,
    scrolled_from_top: bool,
    seen_count: Option<usize>,
}

impl FeedScroll {
    /// Whether the user is detached from the live bottom edge.
    pub(super) fn is_detached(self) -> bool {
        self.away_from_bottom || self.far_from_bottom
    }

    /// Whether the viewport is scrolled down past the top edge.
    pub(super) fn is_scrolled_from_top(self) -> bool {
        self.scrolled_from_top
    }

    /// `Some(0)` still shows the jump button when scrolled far from the latest message.
    pub(super) fn jump_count(self, total_items: usize) -> Option<usize> {
        let unseen = if self.away_from_bottom {
            total_items.saturating_sub(self.seen_count.unwrap_or(total_items))
        } else {
            0
        };
        (self.far_from_bottom || unseen > 0).then_some(unseen)
    }
}

/// Active view mode inside the Canvas pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CanvasTab {
    #[default]
    Document,
    Source,
}

/// Lifecycle phase displayed by a Canvas fixture or document session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CanvasLifecycleKind {
    Loading,
    #[default]
    Ready,
    Saving,
    Conflict,
    LoadError,
    SaveError,
}

/// Self-contained fixture/override state allowing headless tests and stories to render every Canvas state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CanvasFixtureState {
    pub workspace_id: String,
    pub path: String,
    pub title: String,
    pub content: String,
    pub is_markdown: bool,
    pub truncated: bool,
    pub lifecycle: CanvasLifecycleKind,
    pub message: Option<String>,
}

/// Ephemeral UI & editor state for the right-rail Canvas document pane.
pub struct CanvasUiState {
    /// Active tab (`Document` prose preview vs `Source` raw text editor).
    pub active_tab: CanvasTab,
    /// Whether the Markdown formatting toolbar (`B`, `I`, `H1-H3`, lists) is shown.
    pub show_formatting_bar: bool,
    /// Whether Canvas is expanded over the primary chat area instead of docked right.
    pub maximized: bool,
    /// Confirmation modal asking whether to discard local edits and reload from disk.
    pub reload_confirm_open: bool,
    /// Live `TextEdit` buffer for the Canvas source editor.
    pub source_edit: TextEdit,
    /// Bottom collaborative prompt `TextEdit` ("Ask model to edit this document...").
    pub prompt_edit: TextEdit,
    /// Stable document identity (`"{kind}\0{workspace_id}\0{id_or_path}"`) across `Loading -> Ready`, reload, and Save As.
    pub synced_doc_identity: Option<String>,
    /// Snapshot/revision key (`"{workspace_id}\0{path_or_id}\0{generation}\0{phase}"`) of the currently synced buffer.
    pub synced_session_key: Option<String>,
    /// Hash of the disk content snapshot currently synced in `synced_disk_content`.
    pub synced_disk_hash: Option<u64>,
    /// Last synced disk snapshot text used to compute dirty state.
    pub synced_disk_content: String,
    /// Local UI error notice (e.g. Save As canceled/failed validation).
    pub local_error: Option<String>,
    /// Optional explicit fixture override used by headless verification and scenes.
    pub fixture: Option<CanvasFixtureState>,
}

impl Default for CanvasUiState {
    fn default() -> Self {
        Self {
            active_tab: CanvasTab::Document,
            show_formatting_bar: true,
            maximized: false,
            reload_confirm_open: false,
            source_edit: TextEdit::default(),
            prompt_edit: TextEdit::default(),
            synced_doc_identity: None,
            synced_session_key: None,
            synced_disk_hash: None,
            synced_disk_content: String::new(),
            local_error: None,
            fixture: None,
        }
    }
}

impl CanvasUiState {
    /// Returns true when the live Source buffer differs from the last synced disk content.
    pub fn is_dirty(&self) -> bool {
        self.synced_session_key.is_some() && self.source_edit.text != self.synced_disk_content
    }

    /// Synchronizes editor buffer and default tab for an opened or reloaded Canvas session.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_session(
        &mut self,
        doc_identity: &str,
        session_key: &str,
        disk_hash: u64,
        disk_content: &str,
        initial_text: &str,
        is_markdown: bool,
        is_live: bool,
        force_reset: bool,
    ) {
        let same_document = self.synced_doc_identity.as_deref() == Some(doc_identity);
        let same_session = self.synced_session_key.as_deref() == Some(session_key);

        if !force_reset && same_session {
            if self.synced_disk_hash != Some(disk_hash) || self.synced_disk_content != disk_content
            {
                let ui_was_clean = !self.is_dirty();
                if is_live {
                    // Save/SaveAs updates `disk_content` without bumping `generation`; refresh
                    // the clean disk baseline in place so caret and in-flight typing stay intact.
                    // When external disk/draft content replaces a clean buffer without bumping
                    // `generation`, sync `source_edit` alongside `synced_disk_content` so the
                    // editor never reverts back to stale text.
                    self.synced_disk_hash = Some(disk_hash);
                    self.synced_disk_content = disk_content.to_string();
                    if ui_was_clean && self.source_edit.text != initial_text {
                        self.source_edit.replace_text(initial_text);
                    }
                } else if ui_was_clean {
                    self.synced_disk_hash = Some(disk_hash);
                    self.synced_disk_content = disk_content.to_string();
                    if self.source_edit.text != initial_text {
                        self.source_edit.replace_text(initial_text);
                    }
                }
            }
            return;
        }

        self.synced_doc_identity = Some(doc_identity.to_string());
        self.synced_session_key = Some(session_key.to_string());
        self.synced_disk_hash = Some(disk_hash);
        self.synced_disk_content = disk_content.to_string();
        self.source_edit.replace_text(initial_text);
        if !same_document || force_reset {
            self.active_tab = if is_markdown {
                CanvasTab::Document
            } else {
                CanvasTab::Source
            };
            self.reload_confirm_open = false;
            self.local_error = None;
        } else {
            self.reload_confirm_open = false;
        }
    }

    /// Clears transient Canvas buffers and overlays when closing the document.
    pub fn clear(&mut self) {
        self.synced_doc_identity = None;
        self.synced_session_key = None;
        self.synced_disk_hash = None;
        self.synced_disk_content.clear();
        self.source_edit.clear();
        self.prompt_edit.clear();
        self.reload_confirm_open = false;
        self.local_error = None;
        self.maximized = false;
        self.fixture = None;
    }
}

/// Local UI state for the chat view, landing composer, feed, tool cards, and chat dialogs.
pub struct ChatUiState {
    pub(crate) comparison: Option<super::comparison::ComparisonView>,
    pub(crate) charts: super::interactive_chart::Charts,
    pub(crate) genui: super::genui::GenUiHost,
    pub(crate) genui_inputs: HashMap<String, TextEdit>,
    genui_inputs_order: VecDeque<String>,
    pub(crate) genui_inputs_snapshot: Rc<HashMap<String, TextEdit>>,
    pub(crate) genui_inputs_dirty: bool,
    pub(crate) html_renders: super::html_render::HtmlRenders,
    pub(crate) working_orbs: super::working::WorkingOrbs,
    pub(crate) image_viewer: super::image_preview::ImageViewer,
    /// Explicit open/closed overrides for grouped activity cards, keyed by group ID.
    pub expanded_activity_groups: HashMap<String, bool>,
    /// Expanded reasoning timeline section keys (`"{item_id}:{section_index}"`), plus the trace
    /// card's reasoning-row overrides (`"reason:{item_id}:open"` / `":closed"`, see
    /// [`Self::is_reasoning_open`]).
    pub expanded_reasoning_sections: HashSet<String>,
    /// Subagent IDs whose prompt card in the subagent detail view is expanded ("Show more").
    pub expanded_agent_prompts: HashSet<String>,
    /// Explicit open/closed overrides for individual tool detail panels, keyed by tool item ID.
    pub expanded_tool_details: HashMap<String, bool>,
    /// Tool item IDs whose raw input/output JSON section is expanded.
    pub expanded_raw_io: HashSet<String>,
    /// Interactive `DiffView` state cache keyed by tool item ID.
    pub tool_diff_states: HashMap<String, DiffState>,
    /// Cached `(file_count, total_lines)` per interactive diff tool ID so expanded cards don't re-run `extract_tool_diff`.
    pub tool_diff_meta: HashMap<String, (usize, usize)>,
    /// Content fingerprint (`tool_diff_fingerprint`) corresponding to each cached `tool_diff_states` entry.
    pub tool_diff_fingerprints: HashMap<String, u64>,
    /// Per-tool revision counter bumped when `tool_diff_states` is created or switched between Unified/Split.
    pub tool_diff_rev: HashMap<String, u64>,
    /// Insertion/refresh order of cached `tool_diff_states` keys (oldest at front).
    tool_diff_order: VecDeque<String>,
    /// Immutable empty fallback used by `DiffView` closures if a state entry is cleared mid-frame.
    pub(super) empty_diff_state: DiffState,
    /// Error feed row IDs whose full text is expanded.
    pub expanded_errors: HashSet<String>,
    /// Currently open right-side `Sources` drawer for an assistant message.
    pub active_sources_drawer: Option<SourcesDrawerState>,
    /// Currently open citation chip carousel popover.
    pub active_citation_popover: Option<CitationPopoverState>,
    /// Currently open clicked `@`-mention detail popover.
    pub active_mention_popover: Option<MentionPopoverState>,
    /// Highlighted option index in the active `@`-mention autocomplete list.
    pub mention_active_index: usize,
    /// Query token dismissed via Escape so the popover stays hidden until the query changes.
    pub mention_dismissed_query: Option<String>,
    /// Active drag-over visual highlight on the composer drop zone.
    pub composer_drop_hover: bool,
    /// Searchable model selector state (tracks open/closed & keyboard highlight).
    pub model_combobox: ComboboxState,
    /// Live search input buffer inside the split provider/model picker.
    pub model_picker_search: TextEdit,
    /// Selected provider ID filter in the split model picker (`None` = all providers).
    pub model_provider_filter: Option<String>,
    /// Reasoning effort selector open flag.
    pub reasoning_open: bool,
    /// Landing workspace/project target popover open flag.
    pub landing_target_open: bool,
    /// Explicit local file selection for starter suggestions (workspace ID, relative paths).
    /// Not part of the composer or sent with a turn.
    pub landing_starter_files: Option<(String, Vec<String>)>,
    /// Developer-mode vertical composer resize override (points).
    pub composer_height_override: Option<f32>,
    /// Starting height captured on drag start of the developer composer resizer bar.
    pub composer_resize_start_height: Option<f32>,
    /// Rubber-band overshoot preview height while dragging past composer height bounds.
    pub composer_rubber_band_height: Option<f32>,
    /// Pointer velocity tracker for vertical composer resize releases.
    pub composer_resize_velocity: crate::motion::VelocityTracker,
    /// Live visual thumb position `(slider_key_prefix, track_x)` while dragging a reasoning effort slider.
    pub effort_drag_state: Option<(String, f32)>,
    /// Pointer velocity tracker for reasoning effort slider momentum detent snapping.
    pub effort_drag_velocity: crate::motion::VelocityTracker,
    /// Confirmation modal when stopping a turn that has running subagents.
    pub cancel_subagents_open: bool,
    /// Originating thread ID captured when opening the cancel-subagents modal.
    pub cancel_subagents_thread_id: Option<String>,
    /// Number of tail feed items currently rendered per thread key.
    pub feed_visible_count_by_thread: HashMap<String, usize>,
    feed_scroll_by_thread: HashMap<String, FeedScroll>,
    /// Live activity group ID whose one-shot `stick_bottom_stop_at` guard has already fired or
    /// been explicitly scrolled past/jumped past, so toggling `stick_bottom` cannot re-arm it.
    dismissed_stop_group_by_thread: HashMap<String, String>,
    /// Nested live activity timeline scroll at-bottom tracking, keyed by group ID.
    pub activity_at_bottom: HashMap<String, bool>,
    /// Transient `"Copied"` indicator `(target_key, expires_at_secs)`.
    pub copied_feedback: Option<(String, f64)>,
    /// Freeform `TextEdit` inputs for pending `ask` interactions, keyed by `"{request_id}:{question_id}"`.
    pub ask_text_edits: HashMap<String, TextEdit>,
    /// Selected option labels for pending `ask` interactions, keyed by `"{request_id}:{question_id}"`.
    pub ask_selected_options: HashMap<String, Vec<String>>,
    /// Active step index for multi-question `ask` interactions, keyed by request ID string.
    pub ask_active_question_idx: HashMap<String, usize>,
    /// Last `composer_key()` synced with `AppState::composer_edit`.
    pub synced_composer_key: Option<String>,
    /// Cached `TextEdit` snapshot per composer key so thread switching keeps local cursor/drafts.
    pub cached_composer_edits: HashMap<String, TextEdit>,
    /// Right-rail Canvas document view/edit UI state.
    pub canvas: CanvasUiState,
}

impl Default for ChatUiState {
    fn default() -> Self {
        Self {
            comparison: None,
            image_viewer: Default::default(),
            charts: Default::default(),
            genui: Default::default(),
            genui_inputs: HashMap::new(),
            genui_inputs_order: VecDeque::new(),
            genui_inputs_snapshot: Rc::new(HashMap::new()),
            genui_inputs_dirty: false,
            html_renders: Default::default(),
            working_orbs: Default::default(),
            expanded_activity_groups: HashMap::new(),
            expanded_reasoning_sections: HashSet::new(),
            expanded_agent_prompts: HashSet::new(),
            expanded_tool_details: HashMap::new(),
            expanded_raw_io: HashSet::new(),
            tool_diff_states: HashMap::new(),
            tool_diff_meta: HashMap::new(),
            tool_diff_fingerprints: HashMap::new(),
            tool_diff_rev: HashMap::new(),
            tool_diff_order: VecDeque::new(),
            empty_diff_state: DiffState::new(Vec::new()),
            expanded_errors: HashSet::new(),
            active_sources_drawer: None,
            active_citation_popover: None,
            active_mention_popover: None,
            mention_active_index: 0,
            mention_dismissed_query: None,
            composer_drop_hover: false,
            model_combobox: ComboboxState::default(),
            model_picker_search: TextEdit::default(),
            model_provider_filter: None,
            reasoning_open: false,
            landing_target_open: false,
            landing_starter_files: None,
            composer_height_override: None,
            composer_resize_start_height: None,
            composer_rubber_band_height: None,
            composer_resize_velocity: crate::motion::VelocityTracker::new(),
            effort_drag_state: None,
            effort_drag_velocity: crate::motion::VelocityTracker::new(),
            cancel_subagents_open: false,
            cancel_subagents_thread_id: None,
            feed_visible_count_by_thread: HashMap::new(),
            feed_scroll_by_thread: HashMap::new(),
            dismissed_stop_group_by_thread: HashMap::new(),
            activity_at_bottom: HashMap::new(),
            copied_feedback: None,
            ask_text_edits: HashMap::new(),
            ask_selected_options: HashMap::new(),
            ask_active_question_idx: HashMap::new(),
            synced_composer_key: None,
            cached_composer_edits: HashMap::new(),
            canvas: CanvasUiState::default(),
        }
    }
}

impl std::fmt::Debug for ChatUiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatUiState")
            .field(
                "expanded_activity_groups",
                &self.expanded_activity_groups.len(),
            )
            .field("expanded_tool_details", &self.expanded_tool_details.len())
            .field("cancel_subagents_open", &self.cancel_subagents_open)
            .field("reasoning_open", &self.reasoning_open)
            .field("landing_target_open", &self.landing_target_open)
            .finish_non_exhaustive()
    }
}

impl ChatUiState {
    /// Returns a mutable GenUI text input buffer for `key`, seeding it with `seed` when absent,
    /// marking the snapshot dirty, refreshing recency, and evicting the oldest entries past
    /// `MAX_GENUI_INPUTS`.
    pub(crate) fn genui_input_mut(&mut self, key: &str, seed: &str) -> &mut TextEdit {
        self.genui_inputs_dirty = true;
        let is_new = !self.genui_inputs.contains_key(key);
        self.genui_inputs_order.retain(|existing| existing != key);
        if is_new {
            while self.genui_inputs.len() >= MAX_GENUI_INPUTS {
                let Some(oldest) = self.genui_inputs_order.pop_front() else {
                    break;
                };
                self.genui_inputs.remove(&oldest);
            }
        }
        self.genui_inputs_order.push_back(key.to_string());
        self.genui_inputs.entry(key.to_string()).or_insert_with(|| {
            let mut edit = TextEdit::default();
            edit.replace_text(seed);
            edit
        })
    }

    /// Refreshes the immutable `Rc` snapshot of interactive GenUI text inputs when edited.
    pub(crate) fn sync_genui_inputs_snapshot(&mut self) -> bool {
        if !self.genui_inputs_dirty {
            return false;
        }
        self.genui_inputs_dirty = false;
        self.genui_inputs_snapshot = Rc::new(self.genui_inputs.clone());
        self.genui.bump();
        true
    }

    /// Returns true while a copy badge for `key` should show confirmation feedback.
    pub fn is_copied(&self, key: &str, now_secs: f64) -> bool {
        matches!(
            &self.copied_feedback,
            Some((active_key, expires_at)) if active_key == key && now_secs < *expires_at
        )
    }

    /// Marks `key` as recently copied for brief visual confirmation.
    pub fn mark_copied(&mut self, key: impl Into<String>, now_secs: f64) {
        self.copied_feedback = Some((key.into(), now_secs + COPY_FEEDBACK_DURATION_SECS));
    }

    /// Resolves whether an activity group card should currently be expanded.
    pub fn is_activity_expanded(&self, group_id: &str, default_open: bool) -> bool {
        self.expanded_activity_groups
            .get(group_id)
            .copied()
            .unwrap_or(default_open)
    }

    /// Toggles an activity group card relative to its current resolved open state.
    pub fn toggle_activity(&mut self, group_id: &str, currently_open: bool) {
        self.expanded_activity_groups
            .insert(group_id.to_string(), !currently_open);
        if currently_open {
            self.dismissed_stop_group_by_thread
                .retain(|_, dismissed| dismissed != group_id);
        }
    }

    /// Returns whether an individual tool detail card should be expanded.
    pub fn is_tool_expanded(&self, tool_id: &str, default_open: bool) -> bool {
        self.expanded_tool_details
            .get(tool_id)
            .copied()
            .unwrap_or(default_open)
    }

    pub(super) fn has_open_diff(&self, item: &FeedItem, pending: &[ChatInteraction]) -> bool {
        let FeedItem::Tool {
            id,
            tool_name,
            status,
            ..
        } = item
        else {
            return false;
        };
        let default_open = awaiting_tool_approval(pending, id) || *status == ToolRunStatus::Failed;
        if self.tool_diff_states.contains_key(id) && self.is_tool_expanded(id, default_open) {
            return true;
        }
        if cowork_protocol::code_mode::is_code_mode_tool_name(tool_name)
            && !self.tool_diff_states.is_empty()
        {
            return self.tool_diff_states.keys().any(|k| {
                super::model::parse_code_mode_step_id(k).is_some_and(|(parent, _)| parent == id)
                    && self.is_tool_expanded(k, default_open)
            });
        }
        false
    }

    /// Toggles an individual tool detail card relative to its current state.
    pub fn toggle_tool(&mut self, tool_id: &str, currently_open: bool) {
        self.expanded_tool_details
            .insert(tool_id.to_string(), !currently_open);
    }

    /// Whether the trace card's reasoning row for `item_id` shows its full text, given its
    /// default. Stored as an explicit override under the reasoning item's own key prefix
    /// (`"reason:{item_id}:"`), which the row-version signatures already hash.
    pub fn is_reasoning_open(&self, item_id: &str, default_open: bool) -> bool {
        if self.expanded_reasoning_sections.is_empty() {
            return default_open;
        }
        if self
            .expanded_reasoning_sections
            .contains(&format!("reason:{item_id}:open"))
        {
            true
        } else if self
            .expanded_reasoning_sections
            .contains(&format!("reason:{item_id}:closed"))
        {
            false
        } else {
            default_open
        }
    }

    /// Flips the trace card's reasoning row for `item_id` relative to its current state.
    pub fn toggle_reasoning(&mut self, item_id: &str, currently_open: bool) {
        let open = format!("reason:{item_id}:open");
        let closed = format!("reason:{item_id}:closed");
        self.expanded_reasoning_sections.remove(&open);
        self.expanded_reasoning_sections.remove(&closed);
        self.expanded_reasoning_sections
            .insert(if currently_open { closed } else { open });
    }

    /// Bumps the memo revision for an interactive diff tool card.
    pub fn bump_tool_diff_rev(&mut self, tool_id: &str) {
        let entry = self.tool_diff_rev.entry(tool_id.to_string()).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    /// Inserts or replaces an interactive diff state and its paired caches, keeping at most
    /// `MAX_TOOL_DIFF_STATES` entries and refreshing recency on re-insert.
    pub(crate) fn insert_tool_diff_state(
        &mut self,
        tool_id: &str,
        state: DiffState,
        meta: (usize, usize),
        fp: u64,
    ) {
        self.tool_diff_order.retain(|id| id != tool_id);
        self.tool_diff_order.push_back(tool_id.to_string());
        self.tool_diff_states.insert(tool_id.to_string(), state);
        self.tool_diff_meta.insert(tool_id.to_string(), meta);
        self.tool_diff_fingerprints.insert(tool_id.to_string(), fp);
        self.bump_tool_diff_rev(tool_id);
        while self.tool_diff_states.len() > MAX_TOOL_DIFF_STATES {
            let Some(oldest) = self.tool_diff_order.pop_front() else {
                break;
            };
            if oldest == tool_id {
                continue;
            }
            self.tool_diff_states.remove(&oldest);
            self.tool_diff_meta.remove(&oldest);
            self.tool_diff_fingerprints.remove(&oldest);
            self.tool_diff_rev.remove(&oldest);
        }
    }

    /// Removes a cached interactive diff state and keeps `tool_diff_order` in sync.
    pub(crate) fn remove_tool_diff_state(&mut self, tool_id: &str) {
        if self.tool_diff_states.remove(tool_id).is_some() {
            self.tool_diff_order.retain(|id| id != tool_id);
            self.tool_diff_meta.remove(tool_id);
            self.tool_diff_fingerprints.remove(tool_id);
            self.bump_tool_diff_rev(tool_id);
        }
    }

    /// Drops per-thread UI caches for a deleted thread or removed workspace.
    /// Subagent feed keys (`"agent:{agent_id}"`) are left untouched.
    pub(crate) fn prune_for_removed_thread(&mut self, thread_id: &str) {
        self.feed_visible_count_by_thread.remove(thread_id);
        self.feed_scroll_by_thread.remove(thread_id);
        self.dismissed_stop_group_by_thread.remove(thread_id);
        self.activity_at_bottom.remove(thread_id);
        self.cached_composer_edits.remove(thread_id);
    }

    /// Returns the number of tail feed items visible for `thread_key`.
    pub fn visible_count_for(&self, thread_key: &str) -> usize {
        self.feed_visible_count_by_thread
            .get(thread_key)
            .copied()
            .unwrap_or(DEFAULT_VISIBLE_FEED_COUNT)
    }

    /// Expands the rendered window upward to reveal older messages.
    pub fn show_older_messages(&mut self, thread_key: &str, total_items: usize, page_size: usize) {
        let current = self.visible_count_for(thread_key);
        let next = current.saturating_add(page_size.max(1)).min(total_items);
        self.feed_visible_count_by_thread
            .insert(thread_key.to_string(), next);
    }

    /// Records viewport scroll state reported by Rune's edge callbacks.
    pub fn update_scroll_state(
        &mut self,
        thread_key: &str,
        at_bottom: Option<bool>,
        far_from_bottom: Option<bool>,
        total_items: usize,
    ) {
        let scroll = self
            .feed_scroll_by_thread
            .entry(thread_key.to_owned())
            .or_default();
        let was_away = scroll.away_from_bottom;
        if let Some(at) = at_bottom {
            scroll.away_from_bottom = !at;
        }
        if let Some(far) = far_from_bottom {
            scroll.far_from_bottom = far;
        }
        // Refresh the seen baseline on bottom return, near-bottom entry, and on the initial
        // bottom -> detached transition so items that arrived while pinned are never counted
        // as unseen updates when the user scrolls up slightly.
        if at_bottom == Some(true)
            || far_from_bottom == Some(false)
            || (!was_away && at_bottom == Some(false))
        {
            scroll.seen_count = Some(total_items);
        }
    }

    /// Records whether the viewport is near the top edge, returning `true` only when the
    /// scrolled-from-top divider state changed.
    pub fn update_near_top(&mut self, thread_key: &str, near_top: bool) -> bool {
        let scrolled = !near_top;
        let scroll = self
            .feed_scroll_by_thread
            .entry(thread_key.to_owned())
            .or_default();
        if scroll.scrolled_from_top == scrolled {
            return false;
        }
        scroll.scrolled_from_top = scrolled;
        true
    }

    /// Clears unseen update count when the user jumps back to the bottom.
    pub fn mark_jumped_to_latest(&mut self, thread_key: &str, total_items: usize) {
        self.update_scroll_state(thread_key, Some(true), Some(false), total_items);
    }

    pub(super) fn feed_scroll(&self, thread_key: &str) -> FeedScroll {
        self.feed_scroll_by_thread
            .get(thread_key)
            .copied()
            .unwrap_or_default()
    }

    pub(super) fn dismissed_stop_group(&self, thread_key: &str) -> Option<&str> {
        self.dismissed_stop_group_by_thread
            .get(thread_key)
            .map(String::as_str)
    }

    pub(super) fn dismiss_stop_group(&mut self, thread_key: &str, group_id: &str) {
        if self
            .dismissed_stop_group_by_thread
            .get(thread_key)
            .is_none_or(|existing| existing != group_id)
        {
            self.dismissed_stop_group_by_thread
                .insert(thread_key.to_owned(), group_id.to_owned());
        }
    }

    /// Clears transient `ask` form buffers and active step for `req_key` after WS confirmation.
    pub fn clear_ask_request_by_key(&mut self, req_key: &str) {
        self.ask_active_question_idx.remove(req_key);
        let prefix = format!("{req_key}:");
        self.ask_text_edits.retain(|k, _| !k.starts_with(&prefix));
        self.ask_selected_options
            .retain(|k, _| !k.starts_with(&prefix));
    }

    /// Prunes `ask` form buffers whose request keys are no longer pending on any thread runtime.
    pub fn retain_active_ask_requests(&mut self, active_req_keys: &HashSet<String>) {
        self.ask_active_question_idx
            .retain(|req_key, _| active_req_keys.contains(req_key));
        self.ask_text_edits.retain(|q_key, _| {
            active_req_keys
                .iter()
                .any(|rk| q_key.starts_with(rk) && q_key.as_bytes().get(rk.len()) == Some(&b':'))
        });
        self.ask_selected_options.retain(|q_key, _| {
            active_req_keys
                .iter()
                .any(|rk| q_key.starts_with(rk) && q_key.as_bytes().get(rk.len()) == Some(&b':'))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_count_tracks_detached_updates_per_view_and_resets_on_return() {
        let mut ui = ChatUiState::default();
        ui.mark_jumped_to_latest("chat", 10);
        ui.update_scroll_state("chat", Some(false), None, 10);
        assert_eq!(ui.feed_scroll("chat").jump_count(12), Some(2));
        assert_eq!(ui.feed_scroll("agent:child").jump_count(12), None);
        ui.update_scroll_state("chat", None, Some(true), 12);
        assert_eq!(ui.feed_scroll("chat").jump_count(9), Some(0));
        ui.update_scroll_state("chat", None, Some(false), 12);
        assert_eq!(ui.feed_scroll("chat").jump_count(12), None);
        assert_eq!(ui.feed_scroll("chat").jump_count(13), Some(1));
        ui.mark_jumped_to_latest("chat", 13);
        assert_eq!(ui.feed_scroll("chat").jump_count(14), None);
    }

    #[test]
    fn detached_after_pinned_arrivals_does_not_count_prior_items_as_new_updates() {
        let mut ui = ChatUiState::default();
        // Mounted at bottom with 10 items; two items then arrive while pinned.
        ui.update_scroll_state("chat", Some(true), Some(false), 10);
        assert!(!ui.feed_scroll("chat").is_detached());
        assert_eq!(ui.feed_scroll("chat").jump_count(12), None);

        // User scrolls up slightly while total_items is already 12.
        ui.update_scroll_state("chat", Some(false), None, 12);
        assert!(ui.feed_scroll("chat").is_detached());
        assert_eq!(ui.feed_scroll("chat").jump_count(12), None);

        // A second detached callback must not clear unseen items arriving after detach.
        ui.update_scroll_state("chat", Some(false), Some(false), 12);
        assert_eq!(ui.feed_scroll("chat").jump_count(12), None);
        ui.update_scroll_state("chat", Some(false), Some(true), 13);
        assert_eq!(ui.feed_scroll("chat").jump_count(13), Some(1));

        assert!(!ui.update_near_top("chat", true));
        assert!(ui.update_near_top("chat", false));
        assert!(ui.feed_scroll("chat").is_scrolled_from_top());
        assert!(!ui.update_near_top("chat", false));
        assert!(ui.update_near_top("chat", true));
        assert!(!ui.feed_scroll("chat").is_scrolled_from_top());
    }

    #[test]
    fn insert_tool_diff_state_evicts_oldest_and_refreshes_reinsert_order() {
        let mut ui = ChatUiState::default();
        for i in 0..MAX_TOOL_DIFF_STATES {
            let id = format!("tool-{i}");
            ui.insert_tool_diff_state(&id, DiffState::new(Vec::new()), (1, i), i as u64);
        }
        assert_eq!(ui.tool_diff_states.len(), MAX_TOOL_DIFF_STATES);
        assert_eq!(ui.tool_diff_meta.len(), MAX_TOOL_DIFF_STATES);
        assert_eq!(ui.tool_diff_fingerprints.len(), MAX_TOOL_DIFF_STATES);
        assert_eq!(ui.tool_diff_rev.len(), MAX_TOOL_DIFF_STATES);

        // Refreshing tool-0 moves it to the back so tool-1 is evicted next.
        ui.insert_tool_diff_state("tool-0", DiffState::new(Vec::new()), (2, 10), 999);
        assert_eq!(ui.tool_diff_rev.get("tool-0").copied(), Some(2));
        ui.insert_tool_diff_state("tool-extra", DiffState::new(Vec::new()), (1, 1), 1000);

        assert_eq!(ui.tool_diff_states.len(), MAX_TOOL_DIFF_STATES);
        assert!(ui.tool_diff_states.contains_key("tool-0"));
        assert!(ui.tool_diff_states.contains_key("tool-extra"));
        assert!(!ui.tool_diff_states.contains_key("tool-1"));
        assert!(!ui.tool_diff_meta.contains_key("tool-1"));
        assert!(!ui.tool_diff_fingerprints.contains_key("tool-1"));
        assert!(!ui.tool_diff_rev.contains_key("tool-1"));

        ui.remove_tool_diff_state("tool-0");
        assert!(!ui.tool_diff_states.contains_key("tool-0"));
        assert!(!ui.tool_diff_order.iter().any(|id| id == "tool-0"));
    }

    #[test]
    fn prune_for_removed_thread_clears_matching_keys_and_preserves_subagents() {
        let mut ui = ChatUiState::default();
        ui.feed_visible_count_by_thread.insert("th-1".into(), 120);
        ui.feed_visible_count_by_thread
            .insert("agent:child-1".into(), 80);
        ui.update_scroll_state("th-1", Some(false), None, 10);
        ui.update_scroll_state("agent:child-1", Some(false), None, 10);
        ui.activity_at_bottom.insert("th-1".into(), true);
        ui.activity_at_bottom.insert("group-1".into(), false);
        ui.cached_composer_edits
            .insert("th-1".into(), TextEdit::new("draft"));
        ui.cached_composer_edits
            .insert("th-2".into(), TextEdit::new("keep"));

        ui.prune_for_removed_thread("th-1");

        assert!(!ui.feed_visible_count_by_thread.contains_key("th-1"));
        assert_eq!(
            ui.feed_visible_count_by_thread.get("agent:child-1"),
            Some(&80)
        );
        assert!(!ui.feed_scroll("th-1").is_detached());
        assert!(ui.feed_scroll("agent:child-1").is_detached());
        assert!(!ui.activity_at_bottom.contains_key("th-1"));
        assert_eq!(ui.activity_at_bottom.get("group-1"), Some(&false));
        assert!(!ui.cached_composer_edits.contains_key("th-1"));
        assert_eq!(
            ui.cached_composer_edits
                .get("th-2")
                .map(|e| e.text.as_str()),
            Some("keep")
        );
    }

    #[test]
    fn genui_input_mut_caps_entries_and_refreshes_recency() {
        let mut ui = ChatUiState::default();
        for i in 0..MAX_GENUI_INPUTS {
            let key = format!("field-{i}");
            let seed = format!("seed-{i}");
            assert_eq!(ui.genui_input_mut(&key, &seed).text, seed);
        }
        assert_eq!(ui.genui_inputs.len(), MAX_GENUI_INPUTS);
        assert_eq!(ui.genui_inputs_order.len(), MAX_GENUI_INPUTS);
        assert!(ui.genui_inputs_dirty);

        // Accessing field-0 preserves its existing buffer, marks dirty, and moves it to newest.
        ui.genui_inputs_dirty = false;
        assert_eq!(ui.genui_input_mut("field-0", "ignored-seed").text, "seed-0");
        assert!(ui.genui_inputs_dirty);

        ui.genui_input_mut("field-extra", "extra");
        assert_eq!(ui.genui_inputs.len(), MAX_GENUI_INPUTS);
        assert_eq!(ui.genui_inputs_order.len(), MAX_GENUI_INPUTS);
        assert!(ui.genui_inputs.contains_key("field-0"));
        assert!(ui.genui_inputs.contains_key("field-extra"));
        assert!(!ui.genui_inputs.contains_key("field-1"));
        assert!(!ui.genui_inputs_order.iter().any(|k| k == "field-1"));
    }
}
