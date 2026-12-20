//! Shared composer card, model/reasoning pickers, attachments, drag/drop/paste, and `@`/`/` menus.

use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use cowork_protocol::{CommandInfo, TurnAttachmentInputPart, TurnReference};
use rune::{
    Align, Color, Cursor, Cx, Drag, El, Key, Phase, ScrollSpec, Side, TextEdit, auto_grow, col, el,
    icon, memo, row, text, text_input,
};
use rune_kit::{
    Button, ButtonVariant, ComboboxEvent, ComboboxOption, ControlSize, IconButton,
    IconButtonVariant, Kit, Placement, PopupItem, PopupList, ScrollBar, ScrollBarStyle, TextInput,
    scrim,
};

use crate::actions::{Action, ChatAction, NativeAction, NavAction};
use crate::router::SettingsPageId;
use crate::state::{
    AppState, ComposerDraft, ComposerSubmissionStatus, ProviderModelSummary, ProviderStatusSummary,
    ProviderSummary, ReasoningEffortValue, ThreadBusyPolicy, ThreadRecord, ThreadRuntime,
    WorkspaceRecord, draft_attachment_preview,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, EmptyState, Tone, ToolbarButton};
use crate::views::settings::primitives::{EntityIconSize, entity_icon};
use crate::views::settings::providers::{is_provider_connected, open_manage_models};
use crate::ws::WsConnectionState;

use super::attachments::{
    file_attachment_card_for_part, image_decode_generation, shared_waker_image_cache,
};
use super::icons;
use super::model::{
    MentionCatalog, MentionItem, MentionKind, ascii_contains_ignore_case,
    cached_mention_catalog_for_state, detect_active_mention_query, extract_references_from_text,
    filter_mention_items, is_active_child_agent,
};
use super::state::ChatUiState;

const MENTION_POPUP_WIDTH: f32 = 384.0;
const COMPOSER_HEIGHT_DEFAULT: f32 = 160.0;
const COMPOSER_HEIGHT_MIN: f32 = 88.0;
const COMPOSER_HEIGHT_MAX: f32 = 360.0;
const DEFAULT_REASONING_EFFORTS: &[&str] = &["low", "medium", "high"];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResolvedComposerModel {
    pub provider_id: String,
    pub provider_name: String,
    pub model_id: String,
    pub model_label: String,
    pub supports_reasoning: bool,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning_effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SlashQuery<'a> {
    query: &'a str,
}

enum ActiveSuggestion<'a> {
    Mention {
        start: usize,
        query: String,
        items: Vec<&'a MentionItem>,
    },
    Slash {
        commands: Vec<&'a CommandInfo>,
    },
}

enum OwnedSuggestionPick {
    Mention { start: usize, name: String },
    Slash { name: String },
}

fn hash_draft_attachments_sig<H: Hasher>(
    s: &AppState,
    key: &str,
    draft: Option<&ComposerDraft>,
    h: &mut H,
) {
    let Some(draft) = draft else {
        0usize.hash(h);
        return;
    };
    draft.attachments.len().hash(h);
    for part in &draft.attachments {
        match part {
            TurnAttachmentInputPart::InlineFile {
                filename,
                content_base64,
                mime_type,
            } => (
                0u8,
                filename.as_str(),
                mime_type.as_str(),
                content_base64.len(),
                content_base64.as_ptr() as usize,
            )
                .hash(h),
            TurnAttachmentInputPart::UploadedFile {
                filename,
                path,
                mime_type,
            } => (1u8, filename.as_str(), path.as_str(), mime_type.as_str()).hash(h),
        }
    }
    if let Some(previews) = s.attachment_previews_by_key.get(key) {
        previews.len().hash(h);
        for meta in previews {
            (
                meta.filename.as_str(),
                meta.mime_type.as_str(),
                meta.data_url
                    .as_ref()
                    .map(|u| (u.len(), u.as_ptr() as usize)),
            )
                .hash(h);
        }
    } else {
        0usize.hash(h);
    }
}

/// Renders the shared message composer used by both `ChatView` and `NewChatLanding`.
pub fn build_composer(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    is_landing: bool,
) -> El {
    let key = s.composer_key();
    let thread = s.active_thread();
    let runtime = s.active_thread_runtime();
    let ws = resolve_composer_workspace(s, thread, is_landing);
    let ws_id = ws.map(|w| w.id.as_str());

    let draft = s.composer_drafts.get(&key);
    let (catalog, catalog_sig) = cached_mention_catalog_for_state(s);
    let slash_commands = ws_id
        .and_then(|id| s.commands_by_workspace.get(id))
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let sock = ws_id.and_then(|id| s.workspace_socket_by_id.get(id));
    let ws_reconnecting = ws_id
        .and_then(|id| s.workspace_runtime_by_id.get(id))
        .is_some_and(|rt| rt.reconnecting)
        || matches!(sock, Some(WsConnectionState::Reconnecting { .. }));
    let disconnected = ws_id.is_some()
        && !matches!(
            sock,
            Some(
                WsConnectionState::Connected
                    | WsConnectionState::Connecting
                    | WsConnectionState::Handshaking
            )
        );

    let streaming = runtime.is_some_and(|rt| rt.streaming);
    let attachment_ingesting = runtime.is_some_and(|rt| rt.attachment_ingesting);
    let usage_hard_cap = runtime.is_some_and(|rt| rt.usage_hard_cap_reached);
    let input_disabled = !is_landing
        && runtime.is_some_and(|rt| rt.read_only_notice.is_some() || rt.source_task.is_some());
    let hydrating = runtime.is_some_and(|rt| rt.hydrating);
    let transcript_only = runtime.is_some_and(|rt| rt.transcript_only);
    let file_drop_disabled = input_disabled || (!is_landing && transcript_only);
    let thread_disconnected = disconnected
        || (!hydrating
            && !transcript_only
            && thread.is_some_and(|tr| tr.status != crate::state::ThreadStatus::Active));
    let session_missing = thread.is_some_and(|tr| tr.session_id.is_none());
    let is_draft = thread.is_some_and(|tr| tr.draft);
    // Note: `ThreadRuntime` does not carry `session_kind` yet; opening `AgentRunViewer`
    // inspects a child run without locking the main thread's selectors.
    let non_draft_locked = thread.is_some_and(|tr| !tr.draft)
        && (streaming || hydrating || transcript_only || thread_disconnected || session_missing);
    let stream_submit_blocked =
        !is_landing && streaming && !is_draft && (thread_disconnected || session_missing);
    let can_submit = !input_disabled
        && !stream_submit_blocked
        && !runtime.is_some_and(ThreadRuntime::sending_composer_message)
        && composer_can_submit(
            &s.composer_edit.text,
            draft,
            attachment_ingesting,
            usage_hard_cap,
        );

    let status_disconnected = !is_landing && !hydrating && !transcript_only && thread_disconnected;
    let resolved_model = resolve_composer_model(s, thread, draft, ws);

    let model_picker_open =
        s.chat_ui.model_combobox.is_open() && !(input_disabled || non_draft_locked);
    let reasoning_picker_open =
        s.chat_ui.reasoning_open && !(input_disabled || streaming || non_draft_locked);
    let possible_suggestion_popup = !input_disabled
        && s.composer_edit.focused
        && (s.composer_edit.text.starts_with('/') || s.composer_edit.text.contains('@'));
    let has_preedit = s.composer_edit.preedit().is_some();
    let compact = cx
        .layout_size("chat-view")
        .map_or_else(|| cx.window_size().0, |v| v[0])
        < 520.0;

    let root_key = if is_landing {
        "chat-composer-landing"
    } else {
        "chat-composer-dock"
    };

    let build_inner = |overlays: &mut Vec<El>| {
        let input_area = build_composer_input_area(
            s,
            k,
            t,
            &catalog,
            is_landing,
            input_disabled,
            transcript_only,
            status_disconnected,
            ws_reconnecting,
            compact,
        );
        let attachments_strip = build_draft_attachments_row(s, k, t, &key, draft, input_disabled);
        let ctx = FooterCtx {
            cx,
            compact,
            key: &key,
            thread,
            runtime,
            ws,
            draft,
            resolved_model: resolved_model.as_ref(),
            is_landing,
            streaming,
            input_disabled,
            non_draft_locked,
            can_submit,
            usage_hard_cap,
            disconnected: status_disconnected,
            ws_reconnecting,
        };
        let status_hint = if is_landing {
            None
        } else {
            build_composer_status_hint(
                t,
                runtime,
                status_disconnected && !compact,
                ws_reconnecting && !compact,
            )
        };
        let under_bar = build_under_bar(s, k, t, overlays, &ctx, status_hint);

        if possible_suggestion_popup {
            build_suggestion_popup(
                s,
                k,
                &catalog,
                slash_commands,
                is_landing,
                cx.window_size().0,
                overlays,
            );
        }

        let motion = s.motion_tokens();
        let radius = crate::theme::layout::RADIUS_COMPOSER;
        let focused_active = s.composer_edit.focused && !input_disabled;
        let border_color = if s.chat_ui.composer_drop_hover && !file_drop_disabled {
            t.accent
        } else if focused_active {
            k.alpha(t.accent, if t.dark { 0.58 } else { 0.50 })
        } else {
            t.border
        };

        // Inherit `main-pane`'s motion (`width_spring` during sidebar/inspector transitions,
        // `Spring::NONE` at rest) so the card and its right-aligned submit controls glide 1:1
        // with side panes without snapping width on frame 0 or bouncing height while typing.
        let mut card = col()
            .key("chat-composer-card")
            .w_full()
            .radius(radius)
            .fill(t.input_bg)
            .border(1.0, border_color);
        for shadow in crate::views::base::composer_shadows(t) {
            card = card.box_shadow(shadow);
        }
        if focused_active {
            card = card.box_shadow(rune::Shadow {
                spread: 2.0,
                color: k.alpha(t.accent, if t.dark { 0.18 } else { 0.12 }),
                ..rune::Shadow::default()
            });
        }
        if !file_drop_disabled {
            card = card
                .on_drop_hover(|s: &mut AppState, over, _| {
                    s.chat_ui.composer_drop_hover = over;
                })
                .on_drop_files(|s: &mut AppState, files, _| {
                    s.chat_ui.composer_drop_hover = false;
                    let key = s.composer_key();
                    if !files.is_empty() {
                        s.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
                            key,
                            paths: files.to_vec(),
                        }));
                    }
                });
        }

        if !is_landing && s.desktop_settings.developer_mode {
            card = card.child(build_dev_resizer_bar(s, k, t));
        }
        if let Some(strip) = attachments_strip {
            card = card.child(strip);
        }
        // Keep the text column clear for wrapping and put every action on one stable baseline.
        card = card
            .child(
                col()
                    .key("composer-bar")
                    .w_full()
                    .px(layout::COMPOSER_BAR_PL)
                    .pt(layout::SPACE_MD + 2.0)
                    .pb(layout::SPACE_SM)
                    .child(input_area),
            )
            .child(under_bar);

        let mut stack = col().w_full();
        if !is_landing
            && let Some(banner) = build_submission_feedback(k, t, motion, thread, runtime)
        {
            stack = stack.child(banner.mb(layout::SPACE_SM));
        }
        stack = stack.child(card);

        if is_landing {
            return stack;
        }

        // The dock shares the transcript's content column, so the bar's edges line up with the
        // conversation above it and nothing but the transcript's own bottom gap separates them.
        col()
            .w_full()
            .items_center()
            .px(layout::TRANSCRIPT_PX)
            .pb(layout::COMPOSER_DOCK_PB)
            .fill(t.panel_bg)
            .child(
                col()
                    .w_full()
                    .max_w(layout::TRANSCRIPT_MAX_WIDTH)
                    .child(stack),
            )
    };

    if model_picker_open || reasoning_picker_open || possible_suggestion_popup || has_preedit {
        return build_inner(overlays).key(root_key);
    }

    let mut h = DefaultHasher::new();
    let ds = &s.desktop_settings;
    (
        is_landing,
        compact,
        key.as_str(),
        t.dark,
        s.effective_reduced_transparency(),
        s.effective_high_contrast(),
        ds.accent_palette,
        ds.developer_mode,
        s.ui_scale.to_bits(),
        s.services.waker.is_some(),
    )
        .hash(&mut h);
    (
        s.composer_edit.text.as_str(),
        s.composer_edit.anchor,
        s.composer_edit.focus,
        s.composer_edit.focused,
        s.chat_ui.composer_drop_hover,
        s.chat_ui.composer_height_override.map(f32::to_bits),
        s.chat_ui.composer_rubber_band_height.map(f32::to_bits),
        s.desktop_settings.motion_style,
        s.effective_reduce_motion(),
    )
        .hash(&mut h);
    if s.composer_edit.text.contains('@') {
        catalog_sig.hash(&mut h);
    }
    (
        streaming,
        attachment_ingesting,
        usage_hard_cap,
        input_disabled,
        hydrating,
        transcript_only,
        file_drop_disabled,
    )
        .hash(&mut h);
    (
        thread_disconnected,
        session_missing,
        is_draft,
        non_draft_locked,
        can_submit,
        status_disconnected,
        ws_reconnecting,
    )
        .hash(&mut h);
    (ws_id, thread.map(|tr| tr.id.as_str())).hash(&mut h);
    hash_composer_model_state(
        s.provider_catalog_rev,
        resolved_model.as_ref(),
        draft,
        thread,
        ws,
        &mut h,
    );
    if let Some(rt) = runtime {
        (
            rt.pending_turn_count,
            steer_preview(rt),
            streaming && rt.agents.iter().any(is_active_child_agent),
        )
            .hash(&mut h);
        match rt.composer_submission.as_ref().map(|sub| &sub.status) {
            None => 0u8.hash(&mut h),
            Some(ComposerSubmissionStatus::Sending(id)) => (1u8, id).hash(&mut h),
            Some(ComposerSubmissionStatus::AcceptedSteer { steer_request_id }) => {
                (2u8, steer_request_id.as_deref()).hash(&mut h);
            }
            Some(ComposerSubmissionStatus::Failed(err)) => (3u8, err.as_str()).hash(&mut h),
        }
    } else {
        0u8.hash(&mut h);
    }
    hash_draft_attachments_sig(s, &key, draft, &mut h);
    if draft.is_some_and(|d| !d.attachments.is_empty()) {
        image_decode_generation().hash(&mut h);
    }

    memo(root_key, h.finish(), || {
        let mut ignored_overlays = Vec::new();
        build_inner(&mut ignored_overlays)
    })
}

#[allow(clippy::too_many_arguments)]
fn build_composer_input_area(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    catalog: &MentionCatalog,
    is_landing: bool,
    input_disabled: bool,
    transcript_only: bool,
    disconnected: bool,
    ws_reconnecting: bool,
    compact: bool,
) -> El {
    let decorations =
        super::components::composer_mention_spans(&s.composer_edit.text, catalog, k, t);
    let placeholder = if input_disabled {
        "Read-only conversation"
    } else if !is_landing && transcript_only {
        "Continue in a new thread…"
    } else if disconnected {
        if ws_reconnecting {
            "Keep writing while reconnecting…"
        } else {
            "Send a message to reconnect…"
        }
    } else if compact {
        if is_landing {
            "Ask anything…"
        } else {
            "Reply…"
        }
    } else if is_landing {
        "Ask anything, @ for skills or / for commands"
    } else {
        "Reply, @ for skills or / for commands"
    };

    // Pad editable placeholders by a single space so Rune's x=0 caret does not collide with the first glyph.
    let placeholder = if input_disabled {
        placeholder.to_string()
    } else {
        format!(" {placeholder}")
    };

    let mut field = text_input(&s.composer_edit, t.body_lg)
        .key("composer-input")
        .label("Message")
        .w_full()
        .placeholder(placeholder, t.text_faint)
        .caret(t.accent, t.selection_bg)
        .decorations(decorations)
        .disabled(input_disabled);
    if !input_disabled {
        field = field
            .on_edit(|s: &mut AppState| &mut s.composer_edit)
            .on_input_change(|s: &mut AppState, _| {
                let key = s.composer_key();
                s.composer_drafts
                    .entry(key)
                    .or_default()
                    .text
                    .clone_from(&s.composer_edit.text);
                if s.composer_edit.text.contains('@') || s.chat_ui.mention_dismissed_query.is_some()
                {
                    let current_q =
                        detect_active_mention_query(&s.composer_edit.text, s.composer_edit.focus)
                            .map(|q| q.query);
                    if s.chat_ui.mention_dismissed_query.as_ref() != current_q.as_ref() {
                        s.chat_ui.mention_dismissed_query = None;
                        s.chat_ui.mention_active_index = 0;
                    }
                }
            })
            .on_input_paste(|s: &mut AppState, content, _| {
                let key = s.composer_key();
                if content.text().is_empty()
                    && let Some(img) = content.image()
                {
                    s.dispatch(Action::Native(NativeAction::PasteClipboardImage {
                        key,
                        bytes: img.png().to_vec(),
                        mime_type: "image/png".to_string(),
                        filename: Some("pasted-image.png".to_string()),
                    }));
                    return true;
                }
                if content.text().is_empty() && !content.files().is_empty() {
                    s.dispatch(Action::Native(NativeAction::IngestDroppedFiles {
                        key,
                        paths: content.files().to_vec(),
                    }));
                    return true;
                }
                false
            })
            .on_input_key(|s: &mut AppState, ev, _| handle_composer_key(s, ev))
            .on_submit(|s: &mut AppState, _| {
                submit_composer_message(s);
            });
    }

    let box_wrapper = if let Some(h) = s
        .chat_ui
        .composer_rubber_band_height
        .or(s.chat_ui.composer_height_override)
        .filter(|_| !is_landing)
    {
        let display_h = if s.chat_ui.composer_rubber_band_height.is_some() {
            h.max(40.0)
        } else {
            h.clamp(COMPOSER_HEIGHT_MIN, COMPOSER_HEIGHT_MAX)
        };
        col()
            .key("composer-height-box")
            .w_full()
            .h(display_h)
            .scroll(rune::ScrollSpec {
                stick_bottom: false,
            })
            .child(field)
    } else {
        let min_lines = if is_landing { 2 } else { 1 };
        auto_grow(field, min_lines, layout::COMPOSER_MAX_LINES)
    };

    col().w_full().child(box_wrapper)
}

fn pick_from_active(active: &ActiveSuggestion<'_>, idx: usize) -> Option<OwnedSuggestionPick> {
    match active {
        ActiveSuggestion::Mention { start, items, .. } => items
            .get(idx.min(items.len().saturating_sub(1)))
            .map(|item| OwnedSuggestionPick::Mention {
                start: *start,
                name: item.name.clone(),
            }),
        ActiveSuggestion::Slash { commands } => commands
            .get(idx.min(commands.len().saturating_sub(1)))
            .map(|cmd| OwnedSuggestionPick::Slash {
                name: cmd.name.clone(),
            }),
    }
}

fn active_suggestion_meta(
    s: &AppState,
    idx: usize,
) -> Option<(usize, String, OwnedSuggestionPick)> {
    let (catalog, _) = cached_mention_catalog_for_state(s);
    let thread = s.active_thread();
    let ws_id = resolve_composer_workspace(s, thread, thread.is_none()).map(|w| w.id.as_str());
    let commands = ws_id
        .and_then(|id| s.commands_by_workspace.get(id))
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let active = detect_active_suggestions(&s.composer_edit, &s.chat_ui, &catalog, commands)?;
    let count = match &active {
        ActiveSuggestion::Mention { items, .. } => items.len(),
        ActiveSuggestion::Slash { commands } => commands.len(),
    };
    if count == 0 {
        return None;
    }
    let dismiss_key = match &active {
        ActiveSuggestion::Mention { query, .. } => query.clone(),
        ActiveSuggestion::Slash { .. } => "/".to_string(),
    };
    let pick = pick_from_active(&active, idx)?;
    Some((count, dismiss_key, pick))
}

fn handle_composer_key(s: &mut AppState, ev: &rune::KeyEvent) -> bool {
    // Plain typing never interacts with the suggestion popup; skip rebuilding the mention catalog
    // on every keystroke.
    let navigates = match &ev.key {
        Key::Down | Key::Up | Key::Escape | Key::Tab => true,
        Key::Enter => !ev.mods.shift && !ev.mods.alt,
        _ => false,
    };
    if !navigates {
        return false;
    }
    let Some((count, dismiss_key, pick)) =
        active_suggestion_meta(s, s.chat_ui.mention_active_index)
    else {
        return false;
    };

    match &ev.key {
        Key::Down => {
            s.chat_ui.mention_active_index = (s.chat_ui.mention_active_index + 1) % count;
            true
        }
        Key::Up => {
            s.chat_ui.mention_active_index = if s.chat_ui.mention_active_index == 0 {
                count - 1
            } else {
                s.chat_ui.mention_active_index - 1
            };
            true
        }
        Key::Escape => {
            s.chat_ui.mention_dismissed_query = Some(dismiss_key);
            true
        }
        Key::Tab => {
            apply_suggestion_pick(s, pick);
            true
        }
        Key::Enter if !ev.mods.shift && !ev.mods.alt => {
            apply_suggestion_pick(s, pick);
            true
        }
        _ => false,
    }
}

fn apply_suggestion_pick(s: &mut AppState, pick: OwnedSuggestionPick) {
    match pick {
        OwnedSuggestionPick::Mention { start, name } => {
            let end = s.composer_edit.focus.min(s.composer_edit.text.len());
            s.composer_edit.anchor = start.min(end);
            s.composer_edit.focus = end;
            s.composer_edit.insert(&format!("@{name} "));
            sync_edit_back_to_draft(s);
        }
        OwnedSuggestionPick::Slash { name } => {
            let replacement = format!("/{name} ");
            s.composer_edit = TextEdit::new(&replacement);
            s.composer_edit.focused = true;
            sync_edit_back_to_draft(s);
        }
    }
    s.chat_ui.mention_active_index = 0;
    s.chat_ui.mention_dismissed_query = None;
}

fn sync_edit_back_to_draft(s: &mut AppState) {
    let key = s.composer_key();
    s.composer_drafts.entry(key).or_default().text = s.composer_edit.text.clone();
}

fn build_suggestion_popup(
    s: &AppState,
    k: &Kit,
    catalog: &MentionCatalog,
    commands: &[CommandInfo],
    is_landing: bool,
    window_width: f32,
    overlays: &mut Vec<El>,
) {
    let Some(active) = detect_active_suggestions(&s.composer_edit, &s.chat_ui, catalog, commands)
    else {
        return;
    };

    let (side, align) = if is_landing {
        (Side::Bottom, Align::Start)
    } else {
        (Side::Top, Align::Start)
    };

    let items: Vec<PopupItem> = match &active {
        ActiveSuggestion::Mention { items, .. } => items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let glyph = match item.kind {
                    MentionKind::Skill => &icons::SPARKLES,
                    MentionKind::Plugin => &icons::WRENCH,
                };
                PopupItem::new(format!("mention:{i}"), format!("@{}", item.name))
                    .description(item.description.clone())
                    .leading(icon(glyph, layout::ICON_SM).color(k.c.text_muted))
                    .trailing(
                        text(item.badge.clone())
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    )
            })
            .collect(),
        ActiveSuggestion::Slash { commands } => commands
            .iter()
            .enumerate()
            .map(|(i, cmd)| {
                PopupItem::new(format!("slash:{i}"), format!("/{}", cmd.name))
                    .description(cmd.description.clone().unwrap_or_default())
                    .leading(icon(&icons::TERMINAL, layout::ICON_SM).color(k.c.text_muted))
                    .trailing(
                        text(cmd.source.clone())
                            .font(k.ty.small)
                            .color(k.c.text_faint),
                    )
            })
            .collect(),
    };

    if items.is_empty() {
        return;
    }

    let active_idx = s.chat_ui.mention_active_index.min(items.len() - 1);
    let dismissed_val = match &active {
        ActiveSuggestion::Mention { query, .. } => query.clone(),
        ActiveSuggestion::Slash { .. } => "/".to_string(),
    };

    PopupList::new("composer-mention-menu", "composer-input")
        .anchored("composer-input", side, align, 6.0)
        .width(picker_width(window_width, MENTION_POPUP_WIDTH))
        .max_height(224.0)
        .padding(layout::MENU_PADDING)
        .row_radius(layout::RADIUS_MD)
        .open(true)
        .items(items)
        .active(Some(active_idx))
        .on_active(|s: &mut AppState, idx| {
            s.chat_ui.mention_active_index = idx;
        })
        .on_close(move |s: &mut AppState| {
            s.chat_ui.mention_dismissed_query = Some(dismissed_val.clone());
        })
        .on_choose(|s: &mut AppState, id, _| {
            if let Some((_, raw_idx)) = id.split_once(':')
                && let Ok(idx) = raw_idx.parse::<usize>()
                && let Some((_, _, pick)) = active_suggestion_meta(s, idx)
            {
                apply_suggestion_pick(s, pick);
            }
        })
        .build(k, overlays);
    s.motion_tokens()
        .polish_pushed_popover(overlays, !is_landing);
}

fn build_draft_attachments_row(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    key: &str,
    draft: Option<&ComposerDraft>,
    input_disabled: bool,
) -> Option<El> {
    let draft = draft?;
    if draft.attachments.is_empty() {
        return None;
    }
    let image_cache = shared_waker_image_cache(s.services.waker.as_ref());
    let strip_key = format!("draft-att-strip:{key}");
    let mut h = DefaultHasher::new();
    let ds = &s.desktop_settings;
    (
        key,
        input_disabled,
        t.dark,
        ds.reduced_transparency,
        ds.high_contrast,
        ds.accent_palette,
        image_cache.as_ref().map(|c| Arc::as_ptr(c) as usize),
        image_decode_generation(),
    )
        .hash(&mut h);
    hash_draft_attachments_sig(s, key, Some(draft), &mut h);
    let ver = h.finish();

    Some(memo(strip_key.as_str(), ver, || {
        let previews = s.attachment_previews_by_key.get(key).map(Vec::as_slice);
        let mut strip = row()
            .w_full()
            .flex_wrap()
            .gap(layout::SPACE_SM)
            .px(layout::COMPOSER_BAR_PR)
            .pt(layout::COMPOSER_BAR_PR);
        for (idx, part) in draft.attachments.iter().enumerate() {
            let preview_data_url =
                draft_attachment_preview(previews, part).and_then(|meta| meta.data_url.as_deref());
            let remove_key = key.to_string();
            let remove_btn = IconButton::new(k.glyph.close)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Mini)
                .label("Remove attachment")
                .disabled(input_disabled)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Chat(ChatAction::RemoveComposerAttachment {
                        key: remove_key.clone(),
                        index: idx,
                    }));
                })
                .build(k);
            strip = strip.child(file_attachment_card_for_part(
                k,
                t,
                part,
                preview_data_url,
                format!("draft-att:{key}:{idx}"),
                Some(remove_btn),
                image_cache.as_deref(),
            ));
        }
        strip
    }))
}

struct FooterCtx<'a> {
    cx: &'a Cx<AppState>,
    compact: bool,
    key: &'a str,
    thread: Option<&'a ThreadRecord>,
    runtime: Option<&'a ThreadRuntime>,
    ws: Option<&'a WorkspaceRecord>,
    draft: Option<&'a ComposerDraft>,
    resolved_model: Option<&'a ResolvedComposerModel>,
    is_landing: bool,
    streaming: bool,
    input_disabled: bool,
    non_draft_locked: bool,
    can_submit: bool,
    usage_hard_cap: bool,
    disconnected: bool,
    ws_reconnecting: bool,
}

/// The compact row under the bar: the attach control at the leading edge, the muted status hint
/// in the middle, and the model, effort and contextual (Reconnect) triggers at the trailing edge.
///
/// When the row runs short of room the hint yields first (it only takes the space left over),
/// then the model name truncates down to a floor; the attach control and the other triggers keep
/// their size, so nothing overlaps or wraps into the bar.
fn build_under_bar(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    ctx: &FooterCtx<'_>,
    hint: Option<El>,
) -> El {
    let key_attach = ctx.key.to_string();
    let attach_btn = ToolbarButton::new(&icons::PAPERCLIP, "Attach files")
        .help("Attach image or file")
        .muted(true)
        .disabled(ctx.input_disabled)
        .on_click(move |s: &mut AppState| {
            s.dispatch(Action::Native(NativeAction::PickComposerAttachments {
                key: key_attach.clone(),
            }));
        })
        .build(k, t)
        .key("composer-attach-btn");

    let model_picker = build_model_selector(s, k, t, overlays, ctx, ctx.resolved_model);
    let reasoning_picker = build_reasoning_selector(s, k, t, overlays, ctx, ctx.resolved_model);

    let mut trailing = row()
        .key("composer-under-bar-trailing")
        .items_center()
        .gap(2.0)
        .shrink()
        .min_w(0.0)
        .child(model_picker);
    if let Some(rp) = reasoning_picker {
        trailing = trailing.child(rp);
    }
    if ctx.disconnected
        && !ctx.ws_reconnecting
        && let Some(ws) = ctx.ws
    {
        let ws_id = ws.id.clone();
        let motion = s.motion_tokens();
        trailing = trailing.child(
            motion.apply_tactile_press(
                quiet_trigger(s, t, "composer-reconnect-btn", false)
                    .role("button")
                    .label("Reconnect")
                    .focusable(true)
                    .help("Restart the workspace server")
                    .hover(t.pressed)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Native(NativeAction::RestartWorkspaceServer(
                            ws_id.clone(),
                        )));
                    })
                    .child(if ctx.compact {
                        icon(&crate::views::shell::icons::REFRESH, layout::ICON_SM)
                            .color(t.text_muted)
                            .a11y_hidden()
                    } else {
                        text("Reconnect")
                            .font(t.ui_small)
                            .color(t.text_base)
                            .a11y_hidden()
                    }),
            ),
        );
    }

    // The hint takes only the space left between the two ends (`grow` sets a zero basis), so
    // it is the first thing to give way.
    let mut hint = hint;
    let center = row()
        .key("composer-under-bar-hint")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .justify_center()
        .px(if ctx.compact { 0.0 } else { layout::SPACE_SM })
        .clip_rounded(0.0)
        .children(if ctx.compact { None } else { hint.take() });

    let controls = row()
        .key("composer-under-bar")
        .w_full()
        .pl(layout::SPACE_SM)
        .pr(layout::COMPOSER_BAR_PR)
        .pb(layout::SPACE_SM)
        .items_center()
        .child(attach_btn)
        .child(center)
        .child(trailing)
        .child(build_send_slot(s, k, t, ctx).ml(layout::SPACE_XS));
    if let Some(hint) = hint {
        col()
            .w_full()
            .gap(layout::SPACE_XS)
            .child(row().w_full().px(layout::SPACE_MD).child(hint))
            .child(controls)
    } else {
        controls
    }
}

/// The quiet text-style trigger the under-bar row is made of: clear at rest, the gray wash on
/// hover (when enabled) and while its popover is open.
fn quiet_trigger(s: &AppState, t: &ThemeTokens, key: &'static str, open: bool) -> El {
    row()
        .key(key)
        .items_center()
        .gap(layout::SPACE_XS)
        .h(layout::COMPOSER_TRIGGER_HEIGHT)
        .px(layout::COMPOSER_TRIGGER_PX)
        .radius(layout::RADIUS_SM)
        .fill(base::ghost_trigger_fill(t, open))
        .motion(s.motion_tokens().effects.fast)
        .frame_motion(rune::Anim::INSTANT)
}

const MODEL_POPOVER_WIDTH: f32 = 576.0;
const MODEL_RAIL_WIDTH: f32 = 188.0;
const MODEL_LIST_HEIGHT: f32 = 308.0;
const MODEL_PANE_PAD: f32 = 8.0;
const MODEL_ROW_HEIGHT: f32 = 32.0;
const MODEL_ROW_PX: f32 = 8.0;
const MODEL_FOOTER_NOTE_HEIGHT: f32 = 42.0;
const EFFORT_POPOVER_WIDTH: f32 = 280.0;

fn picker_width(window_width: f32, preferred: f32) -> f32 {
    (window_width - 2.0 * layout::SPACE_MD).clamp(1.0, preferred)
}
/// Inset of popover content that lines up with menu rows (menu padding + row padding).
const MENU_CONTENT_PX: f32 = layout::MENU_PADDING + layout::ROW_PX;

struct ProviderModelGroup<'a> {
    provider: &'a ProviderSummary,
    models: Vec<&'a ProviderModelSummary>,
}

fn configured_provider_groups<'a>(
    providers: &'a [ProviderSummary],
    statuses: &[ProviderStatusSummary],
    ws: Option<&WorkspaceRecord>,
    hidden_lmstudio_models: &[String],
) -> Vec<ProviderModelGroup<'a>> {
    providers
        .iter()
        .filter(|p| {
            let status = statuses.iter().find(|st| st.provider == p.id);
            let connected = if p.id == "lmstudio" && status.is_none() {
                AppState::is_provider_enabled_for_workspace(p, ws)
            } else {
                is_provider_connected(p, status, ws)
            };
            connected
                && cowork_config::ProviderName::parse(&p.id)
                    .map(|prov| prov.is_user_facing())
                    .unwrap_or(true)
        })
        .filter_map(|p| {
            let models: Vec<&ProviderModelSummary> = p
                .models
                .iter()
                .filter(|m| {
                    m.enabled && !is_hidden_lmstudio_model(&p.id, m, hidden_lmstudio_models)
                })
                .collect();
            (!models.is_empty()).then_some(ProviderModelGroup {
                provider: p,
                models,
            })
        })
        .collect()
}

fn provider_display_name(provider: &ProviderSummary) -> &str {
    let trimmed = provider.name.trim();
    if trimmed.is_empty() {
        provider.id.as_str()
    } else {
        trimmed
    }
}

fn model_display_label(model: &ProviderModelSummary) -> &str {
    let trimmed = model.name.trim();
    if trimmed.is_empty() {
        model.id.as_str()
    } else {
        trimmed
    }
}

#[allow(clippy::too_many_arguments)]
fn build_provider_rail_row(
    k: &Kit,
    t: &ThemeTokens,
    name: String,
    badge: El,
    count: usize,
    compact: bool,
    selected: bool,
    warning_help: Option<String>,
    on_click: impl Fn(&mut AppState) + 'static,
) -> El {
    let label_style = rune::TextStyle {
        weight: if selected { 600.0 } else { 400.0 },
        ..t.body
    };
    let count_style = t.caption.features("'tnum' 1");
    let mut r = row()
        .role("menuitem")
        .label(name.clone())
        .w_full()
        .h(MODEL_ROW_HEIGHT)
        .px(MODEL_ROW_PX)
        .gap(8.0)
        .center_y()
        .radius(layout::RADIUS_MD)
        .focusable(true);
    if compact {
        r = r.help(name.clone());
    } else {
        r = r.description(count.to_string()).child(badge.a11y_hidden());
    }
    r = r.child(
        text(name)
            .key("label")
            .font(label_style)
            .color(t.text_base)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .truncate()
            .a11y_hidden(),
    );
    if let Some(help) = warning_help {
        r = r.child(
            icon(&crate::views::shell::icons::ALERT_TRIANGLE, 12.0)
                .key("warning")
                .color(t.warning)
                .shrink()
                .help(help),
        );
    }
    if !compact {
        r = r.child(
            text(count.to_string())
                .key("detail")
                .font(count_style)
                .color(if selected { t.text_base } else { t.text_faint })
                .shrink()
                .a11y_hidden(),
        );
    }
    if selected {
        r = r
            .fill(k.alpha(t.text_base, if t.dark { 0.12 } else { 0.08 }))
            .border(1.0, t.border);
    }
    let r = if selected {
        k.interactive_with(
            r,
            k.alpha(t.text_base, if t.dark { 0.11 } else { 0.03 }),
            k.alpha(t.text_base, if t.dark { 0.14 } else { 0.06 }),
        )
    } else {
        k.interactive(r)
    };
    r.cursor(Cursor::Pointer).on_press(on_click)
}

fn model_section_header(t: &ThemeTokens, label: String, is_first: bool) -> El {
    el().w_full()
        .px(MODEL_ROW_PX)
        .pt(if is_first { 4.0 } else { 12.0 })
        .pb(4.0)
        .role("heading")
        .child(text(label).font(t.label).color(t.text_muted))
}

#[allow(clippy::too_many_arguments)]
fn build_model_option_row(
    k: &Kit,
    t: &ThemeTokens,
    label: String,
    is_selected: bool,
    is_highlighted: bool,
    reasoning_help: Option<String>,
    on_click: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut r = row()
        .role("menuitemradio")
        .label(label.clone())
        .checked(is_selected)
        .w_full()
        .h(MODEL_ROW_HEIGHT)
        .px(MODEL_ROW_PX)
        .gap(6.0)
        .center_y()
        .radius(layout::RADIUS_MD)
        .focusable(true);
    if let Some(ref h) = reasoning_help {
        r = r.help(h.clone()).description(h.clone());
    }
    let label_style = rune::TextStyle {
        weight: if is_selected { 500.0 } else { 400.0 },
        ..t.body
    };
    r = r.child(
        text(label)
            .key("label")
            .font(label_style)
            .color(t.text_base)
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .truncate()
            .a11y_hidden(),
    );
    if let Some(h) = reasoning_help {
        let icon_ink = if is_selected {
            t.accent
        } else if is_highlighted {
            t.text_muted
        } else {
            k.alpha(t.text_faint, 0.78)
        };
        r = r.child(
            row()
                .key("reasoning")
                .size(18.0, 18.0)
                .center()
                .shrink()
                .help(h)
                .child(icon(&icons::LIGHTBULB, 13.5).color(icon_ink)),
        );
    }
    let check_slot = if is_selected {
        row()
            .key("check")
            .size(16.0, 16.0)
            .center()
            .shrink()
            .a11y_hidden()
            .child(icon(&base::icons::CHECK, 14.0).color(t.text_base))
    } else {
        el().size(16.0, 16.0).shrink().a11y_hidden()
    };
    r = r.child(check_slot);
    if is_highlighted {
        r = r.fill(t.pressed);
    }
    k.interactive(r).cursor(Cursor::Pointer).on_press(on_click)
}

/// Strips a leading `[Confidential]` tag from a model label for the compact composer trigger,
/// keeping the core variant readable without truncation while preserving the full name in tooltips.
fn compact_model_trigger_label(label: &str) -> (&str, bool) {
    let trimmed = label.trim();
    const TAG: &str = "[confidential]";
    if let Some((prefix, rest)) = trimmed.split_at_checked(TAG.len())
        && prefix.eq_ignore_ascii_case(TAG)
    {
        let rest =
            rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '·' | '-' | ':'));
        if !rest.is_empty() {
            return (rest, true);
        }
        return (trimmed, true);
    }
    (trimmed, false)
}

fn model_matches_query_tokens(
    provider: &ProviderSummary,
    model: &ProviderModelSummary,
    tokens: &[String],
) -> bool {
    tokens.iter().all(|tok| {
        ascii_contains_ignore_case(&provider.name, tok)
            || ascii_contains_ignore_case(&provider.id, tok)
            || ascii_contains_ignore_case(&model.name, tok)
            || ascii_contains_ignore_case(&model.id, tok)
    })
}

fn filter_provider_groups<'a>(
    groups: &'a [ProviderModelGroup<'a>],
    provider_filter: Option<&str>,
    query: &str,
) -> Vec<(&'a ProviderSummary, Vec<&'a ProviderModelSummary>)> {
    let query_tokens: Vec<String> = query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let searching = !query_tokens.is_empty();
    let mut out = Vec::new();
    for g in groups {
        if !searching
            && let Some(filter_id) = provider_filter
            && g.provider.id != filter_id
        {
            continue;
        }
        let matched: Vec<&ProviderModelSummary> = if !searching {
            g.models.clone()
        } else {
            g.models
                .iter()
                .copied()
                .filter(|m| model_matches_query_tokens(g.provider, m, &query_tokens))
                .collect()
        };
        if !matched.is_empty() {
            out.push((g.provider, matched));
        }
    }
    out
}

fn close_model_picker(s: &mut AppState) {
    s.chat_ui.model_combobox.close();
    s.chat_ui.model_picker_search.focused = false;
    s.chat_ui.model_picker_search.clear();
}

fn apply_model_selection(
    s: &mut AppState,
    composer_key: &str,
    thread_id: Option<&str>,
    provider: String,
    model: String,
) {
    let rollback = thread_id.map(|_| {
        s.composer_drafts
            .get(composer_key)
            .map(|draft| crate::actions::ComposerModelRollbackSnapshot {
                key: composer_key.to_string(),
                provider: draft.provider.clone(),
                model: draft.model.clone(),
                reasoning_effort: draft.reasoning_effort,
            })
            .unwrap_or(crate::actions::ComposerModelRollbackSnapshot {
                key: composer_key.to_string(),
                provider: None,
                model: None,
                reasoning_effort: None,
            })
    });
    s.dispatch(Action::Chat(ChatAction::SetComposerDraftModel {
        key: composer_key.to_string(),
        provider: provider.clone(),
        model: model.clone(),
    }));
    if let Some(tid) = thread_id {
        s.dispatch(Action::Chat(ChatAction::SetThreadModel {
            thread_id: tid.to_string(),
            provider,
            model,
            rollback,
        }));
    }
}

fn apply_effort_selection(
    s: &mut AppState,
    composer_key: &str,
    thread_id: Option<&str>,
    provider: &str,
    effort: ReasoningEffortValue,
) {
    let draft_same = s
        .composer_drafts
        .get(composer_key)
        .is_some_and(|d| d.reasoning_effort == Some(effort));
    let thread_same = thread_id.is_none_or(|tid| {
        s.threads
            .iter()
            .find(|tr| tr.id == tid)
            .and_then(|tr| tr.reasoning_effort.as_deref())
            .and_then(parse_reasoning_effort)
            == Some(effort)
    });
    if draft_same && thread_same {
        return;
    }

    s.dispatch(Action::Chat(ChatAction::SetComposerDraftEffort {
        key: composer_key.to_string(),
        effort: Some(effort),
    }));
    if let Some(tid) = thread_id {
        s.dispatch(Action::Chat(ChatAction::SetThreadReasoningEffort {
            thread_id: tid.to_string(),
            provider: provider.to_string(),
            effort,
        }));
    }
}

fn resolved_effort_refs(model: &ResolvedComposerModel) -> Option<Vec<&str>> {
    if !model.supports_reasoning && model.reasoning_efforts.is_empty() {
        return None;
    }
    if model.reasoning_efforts.is_empty() {
        Some(DEFAULT_REASONING_EFFORTS.to_vec())
    } else {
        Some(model.reasoning_efforts.iter().map(String::as_str).collect())
    }
}

pub(crate) fn effort_index_from_drag_x(x: f32, width: f32, pad: f32, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let usable = (width - 2.0 * pad).max(1.0);
    let ratio = ((x - pad) / usable).clamp(0.0, 1.0);
    (ratio * (count - 1) as f32).round() as usize
}

fn format_effort_short_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "none" => "Off".to_string(),
        "minimal" => "Min".to_string(),
        "light" => "Light".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Med".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "XHigh".to_string(),
        "max" => "Max".to_string(),
        "dynamic" => "Auto".to_string(),
        other => other.to_string(),
    }
}

fn format_effort_description(effort: &str) -> &'static str {
    match effort.trim().to_ascii_lowercase().as_str() {
        "none" => "No extended thinking",
        "minimal" => "Fastest responses",
        "light" => "Light, fast reasoning",
        "low" => "Quick, light reasoning",
        "medium" => "Balanced speed and depth",
        "high" => "Thorough multi-step analysis",
        "xhigh" => "Deepest verification",
        "max" => "Maximum thinking budget",
        "dynamic" => "Adapts to task complexity",
        _ => "Adjusts reasoning depth",
    }
}

#[allow(clippy::too_many_arguments)]
fn build_effort_drag_bar(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    key_prefix: &str,
    track_w: f32,
    raw_efforts: &[&str],
    current: ReasoningEffortValue,
    composer_key: String,
    thread_id: Option<String>,
    provider_id: String,
    disabled: bool,
) -> El {
    let track_w = if track_w.is_finite() {
        track_w.max(4.0)
    } else {
        4.0
    };
    let motion = s.motion_tokens();
    let effort_vals: Vec<ReasoningEffortValue> = raw_efforts
        .iter()
        .filter_map(|e| parse_reasoning_effort(e))
        .collect();
    let count = effort_vals.len().max(1);
    let active_idx = effort_vals
        .iter()
        .position(|v| *v == current)
        .unwrap_or(0)
        .min(count - 1);

    let pad = 7.0_f32;
    let usable = (track_w - 2.0 * pad).max(1.0);
    let stop_cx = |idx: usize| -> f32 {
        if count <= 1 {
            pad + usable
        } else {
            pad + usable * (idx as f32 / (count - 1) as f32)
        }
    };
    let active_cx = stop_cx(active_idx);
    let live_drag_x = s
        .chat_ui
        .effort_drag_state
        .as_ref()
        .filter(|(prefix, _)| prefix == key_prefix)
        .map(|(_, x)| *x);
    let is_dragging = live_drag_x.is_some();
    let visual_cx = live_drag_x.unwrap_or(active_cx);
    let fill_w = visual_cx.clamp(4.0, track_w);
    let slider_spring = motion.slider_spring();
    let track_frame_motion: rune::Anim = if is_dragging {
        rune::Anim::INSTANT
    } else {
        slider_spring.into()
    };

    let mut track = row()
        .key(format!("{key_prefix}-track"))
        .animated_changes()
        .role("slider")
        .label("Reasoning effort")
        .a11y_value(format_effort_label(current.as_str()))
        .range_value(active_idx as f64, 0.0, (count - 1) as f64)
        .range_step(1.0)
        .w(track_w)
        .h(22.0)
        .child(
            el().key(format!("{key_prefix}-rail"))
                .h(4.0)
                .radius(layout::RADIUS_PILL)
                .fill(k.alpha(t.text_base, if t.dark { 0.13 } else { 0.10 }))
                .pin(Some(0.0), Some(9.0), Some(0.0), None)
                .a11y_hidden(),
        )
        .child(
            el().key(format!("{key_prefix}-fill"))
                .w(fill_w)
                .h(4.0)
                .radius(layout::RADIUS_PILL)
                .fill(t.accent)
                .motion(motion.effects.fast)
                .frame_motion(track_frame_motion)
                .motion_intent(rune::MotionIntent::NONE)
                .pin(Some(0.0), Some(9.0), None, None)
                .a11y_hidden(),
        );

    for idx in 0..count {
        let dot_cx = stop_cx(idx);
        let dot_reached = if is_dragging {
            visual_cx + 1.0 >= dot_cx
        } else {
            idx <= active_idx
        };
        let dot_color = if dot_reached {
            t.accent
        } else {
            k.alpha(t.text_base, if t.dark { 0.24 } else { 0.20 })
        };
        track = track.child(
            el().key(format!("{key_prefix}-dot-{idx}"))
                .size(4.0, 4.0)
                .radius(layout::RADIUS_PILL)
                .fill(dot_color)
                .motion(motion.effects.fast)
                .frame_motion(rune::Anim::INSTANT)
                .pin(Some(dot_cx - 2.0), Some(9.0), None, None)
                .a11y_hidden(),
        );
    }

    let thumb_fill = if t.dark { Color::WHITE } else { t.elevated_bg };
    let thumb_scale = if is_dragging && !motion.reduced {
        1.08
    } else {
        1.0
    };
    track = track.child(
        el().key(format!("{key_prefix}-thumb"))
            .size(14.0, 14.0)
            .radius(layout::RADIUS_PILL)
            .fill(thumb_fill)
            .border(2.0, t.accent)
            .scale(thumb_scale)
            .motion(motion.effects.fast)
            .frame_motion(track_frame_motion)
            .scale_motion(motion.spatial.interactive)
            .motion_intent(rune::MotionIntent::NONE)
            .pin(Some(visual_cx - 7.0), Some(4.0), None, None)
            .a11y_hidden(),
    );

    if disabled || effort_vals.is_empty() {
        track = track.focusable(false).disabled(true);
    } else {
        let last_idx = effort_vals.len() - 1;
        let live_idx = Rc::new(Cell::new(active_idx));
        let select = {
            let ck = composer_key.clone();
            let tid = thread_id.clone();
            let pid = provider_id.clone();
            let vals = effort_vals.clone();
            Rc::new(move |s: &mut AppState, idx: usize| {
                if let Some(&next) = vals.get(idx) {
                    apply_effort_selection(s, &ck, tid.as_deref(), &pid, next);
                }
            })
        };

        let live_drag = Rc::clone(&live_idx);
        let select_drag = Rc::clone(&select);
        let drag_prefix = key_prefix.to_string();
        track = track.focusable(true).cursor(Cursor::Pointer).on_drag(
            move |s: &mut AppState, d: &mut Drag, tx: &mut rune::Tx| {
                if d.phase == Phase::Down {
                    d.data = live_drag.get() as f32;
                }
                let max_x = (d.w - pad).max(pad);
                match d.phase {
                    Phase::Down => {
                        s.chat_ui.effort_drag_state = None;
                        s.chat_ui.effort_drag_velocity.reset();
                        s.chat_ui.effort_drag_velocity.push(d.x, d.y, tx.clock());
                        let idx = effort_index_from_drag_x(d.x, d.w, pad, last_idx + 1);
                        live_drag.set(idx);
                        select_drag(s, idx);
                    }
                    Phase::Move => {
                        s.chat_ui.effort_drag_velocity.push(d.x, d.y, tx.clock());
                        let rb_x = crate::motion::rubber_band_clamp(d.x, pad, max_x, 10.0);
                        s.chat_ui.effort_drag_state = Some((drag_prefix.clone(), rb_x));
                        let idx = effort_index_from_drag_x(d.x, d.w, pad, last_idx + 1);
                        live_drag.set(idx);
                        select_drag(s, idx);
                    }
                    Phase::Up => {
                        let dragged = s
                            .chat_ui
                            .effort_drag_state
                            .take()
                            .filter(|(p, _)| p == &drag_prefix);
                        let (vx, _) = s.chat_ui.effort_drag_velocity.velocity_at(Some(tx.clock()));
                        s.chat_ui.effort_drag_velocity.reset();
                        if d.cancelled() {
                            let idx = (d.data.round() as usize).min(last_idx);
                            live_drag.set(idx);
                            select_drag(s, idx);
                        } else if let Some((_, released_x)) = dragged {
                            let released_idx =
                                effort_index_from_drag_x(released_x, d.w, pad, last_idx + 1);
                            let projected_x = crate::motion::project_destination(
                                released_x,
                                vx,
                                crate::motion::DECEL_FAST,
                            );
                            let raw_idx =
                                effort_index_from_drag_x(projected_x, d.w, pad, last_idx + 1);
                            let idx = raw_idx.clamp(
                                released_idx.saturating_sub(1),
                                (released_idx + 1).min(last_idx),
                            );
                            live_drag.set(idx);
                            select_drag(s, idx);
                            let target_cx = if last_idx == 0 {
                                max_x
                            } else {
                                pad + (max_x - pad).max(1.0) * (idx as f32 / last_idx as f32)
                            };
                            tx.motion_curve(crate::motion::release_anim(
                                s.motion_tokens().slider_spring(),
                                vx,
                                released_x,
                                target_cx,
                            ));
                        }
                    }
                }
            },
        );

        let live_step = Rc::clone(&live_idx);
        let select_step = Rc::clone(&select);
        track = track.on_step(move |s: &mut AppState, delta, _tx| {
            let idx = (live_step.get() as i32)
                .saturating_add(delta)
                .clamp(0, last_idx as i32) as usize;
            live_step.set(idx);
            select_step(s, idx);
        });

        let live_limit = Rc::clone(&live_idx);
        let select_limit = Rc::clone(&select);
        track = track.on_step_limit(move |s: &mut AppState, to_max, _tx| {
            let idx = if to_max { last_idx } else { 0 };
            live_limit.set(idx);
            select_limit(s, idx);
        });

        track = track.on_set_value(move |s: &mut AppState, target, _tx| {
            let idx = target.round().clamp(0.0, last_idx as f64) as usize;
            live_idx.set(idx);
            select(s, idx);
        });
    }

    let use_short = raw_efforts.len() >= 5;
    let mut labels_row = el().w(track_w).h(18.0);
    let slot_w = if count > 1 {
        (usable / (count - 1) as f32).max(1.0)
    } else {
        track_w
    };
    for (idx, &raw) in raw_efforts.iter().enumerate() {
        let label = if use_short {
            format_effort_short_label(raw)
        } else {
            format_effort_label(raw)
        };
        let selected = idx == active_idx;
        let mut lbl_el = row()
            .key(format!("{key_prefix}-stop-{idx}"))
            .center_y()
            .px(3.0)
            .py(1.0)
            .radius(layout::RADIUS_XS)
            .child(
                text(label)
                    .font(rune::TextStyle {
                        weight: if selected { 600.0 } else { 400.0 },
                        ..k.ty.text_xsmall
                    })
                    .color(if selected { t.text_base } else { t.text_faint })
                    .motion(motion.effects.fast),
            );
        if !disabled && let Some(val) = parse_reasoning_effort(raw) {
            let ck_click = composer_key.clone();
            let tid_click = thread_id.clone();
            let pid_click = provider_id.clone();
            lbl_el =
                lbl_el
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut AppState| {
                        apply_effort_selection(s, &ck_click, tid_click.as_deref(), &pid_click, val);
                    });
            lbl_el = k.interactive_with(lbl_el, t.hover, t.pressed);
            lbl_el = motion.apply_tactile_press(lbl_el);
        }

        let positioned = if count <= 1 || idx == count - 1 {
            lbl_el.pin(None, Some(0.0), Some(0.0), Some(0.0))
        } else if idx == 0 {
            lbl_el.pin(Some(0.0), Some(0.0), None, Some(0.0))
        } else {
            let left = (stop_cx(idx) - slot_w * 0.5).clamp(0.0, (track_w - slot_w).max(0.0));
            row()
                .w(slot_w)
                .center()
                .pin(Some(left), Some(0.0), None, Some(0.0))
                .child(lbl_el)
        };
        labels_row = labels_row.child(positioned);
    }

    let mut container = col().w(track_w).gap(2.0).child(track).child(labels_row);
    if disabled {
        container = container.layer_opacity(0.5);
    }
    container
}

#[allow(clippy::too_many_arguments)]
fn build_reasoning_effort_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    key_prefix: &str,
    title: &str,
    track_w: f32,
    effort_refs: &[&str],
    current_effort: ReasoningEffortValue,
    composer_key: String,
    thread_id: Option<String>,
    provider_id: String,
    disabled: bool,
    trailing_action: Option<El>,
) -> El {
    let current_label = format_effort_label(current_effort.as_str());
    let current_desc = format_effort_description(current_effort.as_str());
    let mut header = row()
        .w_full()
        .items_center()
        .gap(layout::SPACE_SM)
        .child(text(title).font(k.ty.ui_medium).color(t.text_base))
        .child(base::soft_badge(k, t, current_label));
    if let Some(action) = trailing_action {
        header = header.child(el().grow(1.0).min_w(0.0)).child(action);
    } else {
        header = header.justify_between();
    }

    col()
        .w_full()
        .gap(layout::SPACE_SM)
        .child(header)
        .child(build_effort_drag_bar(
            s,
            k,
            t,
            key_prefix,
            track_w,
            effort_refs,
            current_effort,
            composer_key,
            thread_id,
            provider_id,
            disabled,
        ))
        .child(
            text(current_desc)
                .font(t.ui_small)
                .color(t.text_muted)
                .truncate(),
        )
}

fn build_model_selector(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    ctx: &FooterCtx<'_>,
    resolved: Option<&ResolvedComposerModel>,
) -> El {
    let motion = s.motion_tokens();
    let current_id = resolved.map(|r| encode_model_option_id(&r.provider_id, &r.model_id));
    let model_disabled = ctx.input_disabled || ctx.non_draft_locked;
    let is_open = s.chat_ui.model_combobox.is_open() && !model_disabled;

    // The provider is named in the tooltip; the row shows only the model, so a long name has the
    // whole trigger to truncate in.
    let help = match resolved {
        Some(res) if !res.provider_name.trim().is_empty() => format!(
            "{} / {} · Choose provider and model",
            res.provider_name, res.model_label
        ),
        _ => "Choose provider and model".to_string(),
    };
    let mut trigger = quiet_trigger(s, t, "composer-model-picker-button", is_open)
        .role("combobox")
        .label("Model")
        .expanded(is_open)
        .disabled(model_disabled)
        .focusable(!model_disabled)
        .shrink()
        .min_w(layout::COMPOSER_MODEL_LABEL_MIN_WIDTH + 2.0 * layout::COMPOSER_TRIGGER_PX)
        .help(help);

    // The model name is the one piece of the row in base ink when enabled; disabled triggers dim
    // uniformly to muted ink at 0.5 opacity while keeping the chevron so layout width stays stable.
    let model_ink = if model_disabled {
        t.text_muted
    } else {
        t.text_base
    };
    trigger = match resolved {
        Some(res) => {
            let (display_label, is_confidential) = compact_model_trigger_label(&res.model_label);
            let mut t_el = trigger;
            if is_confidential {
                t_el = t_el.child(
                    icon(&icons::LOCK, 11.0)
                        .color(t.text_muted)
                        .shrink()
                        .a11y_hidden(),
                );
            }
            t_el.child(
                text(display_label)
                    .key("composer-model-picker-label")
                    .font(t.ui_small)
                    .color(model_ink)
                    .max_w(layout::COMPOSER_MODEL_LABEL_MAX_WIDTH)
                    .shrink()
                    .truncate(),
            )
        }
        None => trigger.child(
            text("Select model")
                .key("composer-model-picker-placeholder")
                .font(t.ui_small)
                .color(t.text_muted)
                .shrink()
                .truncate(),
        ),
    };
    trigger = trigger.child(
        icon(&base::icons::CHEVRON_DOWN, 12.0)
            .color(t.text_muted)
            .shrink()
            .a11y_hidden(),
    );

    if model_disabled {
        trigger = trigger.layer_opacity(0.5);
    } else {
        let current_for_toggle = current_id.clone();
        trigger =
            motion.apply_tactile_press(trigger.hover(t.pressed).cursor(Cursor::Pointer).on_press(
                move |s: &mut AppState| {
                    s.chat_ui.reasoning_open = false;
                    if s.chat_ui.model_combobox.is_open() {
                        close_model_picker(s);
                    } else {
                        s.chat_ui.model_picker_search.clear();
                        s.chat_ui.model_picker_search.focused = true;
                        let _ = s.chat_ui.model_combobox.step(ComboboxEvent::Toggle {
                            current: current_for_toggle.as_deref(),
                        });
                    }
                },
            ));
    }

    if !is_open {
        return trigger;
    }

    let (window_w, window_h) = ctx.cx.window_size();
    let picker_w = picker_width(window_w, MODEL_POPOVER_WIDTH);
    let chrome_h = ctx
        .cx
        .chrome_insets()
        .height
        .max(layout::SHELL_TOOLBAR_HEIGHT);
    let list_h =
        (window_h - chrome_h - 2.0 * layout::SPACE_MD - 168.0).clamp(64.0, MODEL_LIST_HEIGHT);
    let compact = picker_w < 460.0;
    let settings_ws = s.resolve_provider_settings_workspace(ctx.ws);
    let provider_statuses: &[ProviderStatusSummary] = settings_ws
        .and_then(|ws| s.workspace_runtime_by_id.get(&ws.id))
        .map(|rt| rt.provider_statuses.as_slice())
        .unwrap_or(&[]);
    let groups = configured_provider_groups(
        &s.provider_catalog,
        provider_statuses,
        settings_ws,
        &s.desktop_settings.lmstudio_hidden_models,
    );

    let mount = |body: El, width: f32, overlays: &mut Vec<El>| {
        let surface = base::popover_surface(
            k,
            t,
            col()
                .key("composer-model-picker-content")
                .role("dialog")
                .label("Model and reasoning selector")
                .w(width)
                .padding(1.0)
                .child(body),
        );
        // An anchored panel is clipped to the space on one side of its trigger. A
        // centered landing composer and short windows cannot fit the split list there.
        if ctx.is_landing || window_h < chrome_h + MODEL_LIST_HEIGHT + 212.0 {
            overlays.push(
                el().key("composer-model-picker-scrim")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .fill(t.scrim)
                    .transition(motion.scrim_transition())
                    .a11y_hidden(),
            );
            overlays.push(
                col()
                    .key("composer-model-picker-layer")
                    .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                    .pt(chrome_h)
                    .items_center()
                    .justify_center()
                    .transition(motion.dialog_layer_transition())
                    .motion_intent(motion.overshoot_intent())
                    .child(surface.modal(true, close_model_picker)),
            );
        } else {
            overlays.push(
                scrim("composer-model-picker-scrim", close_model_picker)
                    .transition(rune::Transition::none()),
            );
            overlays.push(
                motion
                    .anchored_popover(surface, "chat-composer-card", Placement::TopEnd, 8.0)
                    .modal(true, close_model_picker),
            );
        }
    };
    let manage = |s: &mut AppState, tx: &mut rune::Tx| {
        close_model_picker(s);
        if s.window_mode == crate::state::WindowMode::Main {
            s.dispatch_tx(
                Action::Navigate(NavAction::OpenSettings(Some(SettingsPageId::Models))),
                tx,
            );
        } else {
            s.send_window(crate::state::WindowCommand::OpenMainSettings(
                SettingsPageId::Models,
            ));
        }
    };
    if groups.is_empty() {
        mount(
            col()
                .w_full()
                .padding(layout::SPACE_LG)
                .gap(layout::SPACE_SM)
                .child(
                    text("No configured models")
                        .font(k.ty.ui_medium)
                        .color(t.text_base),
                )
                .child(
                    text("Connect a provider in Settings to choose a model.")
                        .font(t.body)
                        .color(t.text_muted)
                        .wrap_anywhere(),
                )
                .child(
                    row().w_full().justify_end().child(
                        base::primary_button("Open Settings")
                            .on_press(manage)
                            .build(k)
                            .key("composer-model-manage"),
                    ),
                ),
            picker_w.min(340.0),
            overlays,
        );
        return trigger;
    }
    let key_choose = ctx.key.to_string();
    let tid_choose = ctx.thread.filter(|tr| !tr.draft).map(|tr| tr.id.clone());

    // Ensure provider filter still points to an existing configured provider.
    let active_filter = s
        .chat_ui
        .model_provider_filter
        .as_deref()
        .filter(|fid| groups.iter().any(|g| g.provider.id == *fid));

    let query = s.chat_ui.model_picker_search.text.as_str();
    let visible_groups = filter_provider_groups(&groups, active_filter, query);
    let flat_ids: Vec<(String, String, String)> = visible_groups
        .iter()
        .flat_map(|(p, ms)| {
            ms.iter().map(move |m| {
                (
                    encode_model_option_id(&p.id, &m.id),
                    p.id.clone(),
                    m.id.clone(),
                )
            })
        })
        .collect();

    let highlighted_id = s
        .chat_ui
        .model_combobox
        .active()
        .filter(|id| flat_ids.iter().any(|(enc, _, _)| enc == id))
        .map(str::to_owned)
        .or_else(|| {
            current_id
                .as_deref()
                .filter(|id| flat_ids.iter().any(|(enc, _, _)| enc == id))
                .map(str::to_owned)
        })
        .or_else(|| flat_ids.first().map(|(enc, _, _)| enc.clone()));

    let flat_for_keys = flat_ids.clone();
    let ck_key = key_choose.clone();
    let tid_key = tid_choose.clone();
    let search_field = TextInput::new(&s.chat_ui.model_picker_search)
        .placeholder("Search providers or models…")
        .label("Search providers or models")
        .on_edit(|s: &mut AppState| &mut s.chat_ui.model_picker_search)
        .on_change(|s: &mut AppState, _tx| {
            let _ = s.chat_ui.model_combobox.step(ComboboxEvent::Edited);
        })
        .on_key(move |s: &mut AppState, ev, tx| {
            if s.chat_ui.model_picker_search.preedit().is_some() {
                return false;
            }
            if ev.key == Key::Escape {
                if !tx.key_repeat() {
                    close_model_picker(s);
                }
                return true;
            }
            if ev.mods.alt || ev.mods.logo {
                return false;
            }
            if ev.key == Key::Enter {
                if tx.key_repeat() {
                    return true;
                }
                let chosen = s
                    .chat_ui
                    .model_combobox
                    .active()
                    .and_then(|aid| flat_for_keys.iter().find(|(enc, _, _)| enc == aid))
                    .or_else(|| flat_for_keys.first())
                    .cloned();
                close_model_picker(s);
                if let Some((_, pid, mid)) = chosen {
                    apply_model_selection(s, &ck_key, tid_key.as_deref(), pid, mid);
                }
                return true;
            }
            let control = ev.mods.ctrl && !ev.mods.shift;
            let delta = match &ev.key {
                Key::Down if !ev.mods.cmd && !ev.mods.ctrl => 1isize,
                Key::Up if !ev.mods.cmd && !ev.mods.ctrl => -1isize,
                Key::Text(c) if control && c == "n" => 1isize,
                Key::Text(c) if control && c == "p" => -1isize,
                Key::Command('n') if control => 1isize,
                Key::Command('p') if control => -1isize,
                _ => return false,
            };
            if !flat_for_keys.is_empty() {
                let cur_idx = s
                    .chat_ui
                    .model_combobox
                    .active()
                    .and_then(|aid| flat_for_keys.iter().position(|(enc, _, _)| enc == aid))
                    .unwrap_or(0);
                let next_idx =
                    (cur_idx as isize + delta).rem_euclid(flat_for_keys.len() as isize) as usize;
                let next_id = flat_for_keys[next_idx].0.clone();
                let _ = s.chat_ui.model_combobox.step(ComboboxEvent::Highlight {
                    id: next_id.clone(),
                    reveal: true,
                });
                tx.scroll_into_view(format!("model-opt:{next_id}"));
            }
            true
        });

    // The menu search line; the field drives the listbox from its keys.
    let clear_search = (!query.is_empty()).then(|| {
        IconButton::new(k.glyph.close)
            .variant(IconButtonVariant::GhostMuted)
            .control_size(ControlSize::Mini)
            .label("Clear search")
            .on_press(|s: &mut AppState| {
                s.chat_ui.model_picker_search.clear();
                let _ = s.chat_ui.model_combobox.step(ComboboxEvent::Edited);
            })
            .build(k)
    });
    let search_bar =
        base::menu_search_input(search_field, clear_search, k, t).key("composer-model-search-bar");

    // Left provider rail: subtly tinted master column with monogram tiles and small tabular
    // counts; the active filter lifts into a crisp neutral pill.
    let total_models: usize = groups.iter().map(|g| g.models.len()).sum();
    let all_selected = active_filter.is_none();
    let mut rail_items = col().w_full().padding(MODEL_PANE_PAD).gap(2.0);

    rail_items = rail_items.child(
        build_provider_rail_row(
            k,
            t,
            "All providers".into(),
            base::monogram_tile(
                t,
                layout::ROW_ICON,
                icon(&icons::GRID_2X2, 11.0).color(t.text_muted),
            )
            .radius(5.0)
            .fill(if all_selected {
                k.alpha(t.text_base, if t.dark { 0.12 } else { 0.07 })
            } else {
                t.fill_soft
            }),
            total_models,
            compact,
            all_selected,
            None,
            |s: &mut AppState| {
                s.chat_ui.model_provider_filter = None;
                s.chat_ui.model_picker_search.clear();
            },
        )
        .key("model-rail:all"),
    );

    for g in &groups {
        let pid = g.provider.id.clone();
        let pname = provider_display_name(g.provider).to_string();
        let badge = entity_icon(s, None, &pname, EntityIconSize::Xs, k, t);
        let selected = active_filter == Some(pid.as_str());
        let warning_help = (g.provider.catalog_state() == Some("unreachable")).then(|| {
            g.provider
                .catalog_message()
                .unwrap_or("Provider is currently unreachable.")
                .to_string()
        });
        let pid_click = pid.clone();

        rail_items = rail_items.child(
            build_provider_rail_row(
                k,
                t,
                pname,
                badge,
                g.models.len(),
                compact,
                selected,
                warning_help,
                move |s: &mut AppState| {
                    s.chat_ui.model_provider_filter = Some(pid_click.clone());
                    s.chat_ui.model_picker_search.clear();
                },
            )
            .key(format!("model-rail:{pid}")),
        );
    }

    let manage_btn = base::quiet_button("Manage…")
        .icon(&crate::views::shell::icons::SETTINGS)
        .control_size(ControlSize::Small)
        .on_press(manage)
        .build(k)
        .w_full()
        .justify_start()
        .key("composer-model-manage");

    let rail_fill = k.alpha(t.text_base, if t.dark { 0.03 } else { 0.024 });
    let rail_pane = col()
        .key("composer-model-rail")
        .w(if compact {
            picker_w * 0.37
        } else {
            MODEL_RAIL_WIDTH
        })
        .h(list_h)
        .shrink()
        .fill(rail_fill)
        .border_sides([0.0, 1.0, 0.0, 0.0], t.border_muted)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(16.0)
                .child(rail_items),
        )
        .child(
            el().w_full()
                .shrink()
                .padding(MODEL_PANE_PAD)
                .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
                .child(manage_btn),
        );

    // Right models list: quiet provider section labels over compact option rows; the current
    // model uses medium weight + trailing check, and the keyboard highlight holds the pressed wash.
    let show_group_headers = !query.trim().is_empty() || active_filter.is_none();
    let mut models_list = col()
        .w_full()
        .pt(MODEL_PANE_PAD)
        .pb(MODEL_PANE_PAD)
        .pl(MODEL_PANE_PAD)
        .pr(MODEL_PANE_PAD + 6.0)
        .gap(1.0)
        .instant_changes();
    if visible_groups.is_empty() {
        models_list = models_list.child(
            EmptyState::new("No matching models")
                .icon(&base::icons::SEARCH)
                .subtitle("Try another model or provider name.")
                .build(k, t),
        );
    } else {
        for (group_idx, (provider, models)) in visible_groups.iter().enumerate() {
            if show_group_headers {
                models_list = models_list.child(model_section_header(
                    t,
                    provider_display_name(provider).to_string(),
                    group_idx == 0,
                ));
            }
            for model in models {
                let opt_id = encode_model_option_id(&provider.id, &model.id);
                let is_selected = current_id.as_deref() == Some(opt_id.as_str());
                let is_highlighted = highlighted_id.as_deref() == Some(opt_id.as_str());
                let supports_think = model.supports_reasoning
                    || model.built_in_reasoning
                    || !model.reasoning_efforts.is_empty();
                let reasoning_help = supports_think.then(|| {
                    if !model.reasoning_efforts.is_empty() {
                        format!(
                            "Supports reasoning effort ({})",
                            model.reasoning_efforts.join(", ")
                        )
                    } else if model.built_in_reasoning && !model.supports_reasoning {
                        "Built-in reasoning".to_string()
                    } else {
                        "Supports configurable reasoning effort".to_string()
                    }
                });
                let pid_pick = provider.id.clone();
                let mid_pick = model.id.clone();
                let ck_pick = key_choose.clone();
                let tid_pick = tid_choose.clone();

                models_list = models_list.child(
                    build_model_option_row(
                        k,
                        t,
                        model_display_label(model).to_string(),
                        is_selected,
                        is_highlighted,
                        reasoning_help,
                        move |s: &mut AppState| {
                            close_model_picker(s);
                            apply_model_selection(
                                s,
                                &ck_pick,
                                tid_pick.as_deref(),
                                pid_pick.clone(),
                                mid_pick.clone(),
                            );
                        },
                    )
                    .key(format!("model-opt:{opt_id}")),
                );
            }
        }
    }

    if query.trim().is_empty()
        && let Some(filter_id) = active_filter
        && let Some(group) = groups.iter().find(|g| g.provider.id == filter_id)
    {
        let disabled_count = group
            .provider
            .models
            .iter()
            .filter(|m| {
                !m.enabled
                    && !is_hidden_lmstudio_model(
                        &group.provider.id,
                        m,
                        &s.desktop_settings.lmstudio_hidden_models,
                    )
            })
            .count();
        if disabled_count > 0 {
            let pid_manage = group.provider.id.clone();
            let note_text = format!(
                "{disabled_count} other model{} disabled",
                if disabled_count == 1 { "" } else { "s" }
            );
            models_list = models_list.child(
                row()
                    .key("composer-model-disabled-hint")
                    .w_full()
                    .px(MODEL_ROW_PX)
                    .pt(8.0)
                    .pb(4.0)
                    .gap(6.0)
                    .center_y()
                    .child(
                        text(note_text)
                            .font(t.caption)
                            .color(t.text_muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                    )
                    .child(
                        base::quiet_button("Manage…")
                            .control_size(ControlSize::Mini)
                            .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                                close_model_picker(s);
                                if s.window_mode == crate::state::WindowMode::Main {
                                    s.dispatch_tx(
                                        Action::Navigate(NavAction::OpenSettings(Some(
                                            SettingsPageId::Models,
                                        ))),
                                        tx,
                                    );
                                } else {
                                    s.send_window(crate::state::WindowCommand::OpenMainSettings(
                                        SettingsPageId::Models,
                                    ));
                                }
                                open_manage_models(s, &pid_manage);
                            })
                            .build(k)
                            .key("composer-model-disabled-manage"),
                    ),
            );
        }
    }

    let models_pane = col()
        .key("composer-model-list")
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h(list_h)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(20.0)
        .child(models_list)
        .scroll_bar_styled(ScrollBarStyle::scroll_view(k).always_visible().inside());

    let split_body = row().w_full().h(list_h).child(rail_pane).child(models_pane);

    // Footer: reasoning effort slider (or a quiet vertically centered note).
    let footer_fill = k.alpha(t.text_base, if t.dark { 0.02 } else { 0.018 });
    let footer_px = 14.0;
    let footer_band = || {
        col()
            .key("composer-model-footer")
            .w_full()
            .gap(6.0)
            .px(footer_px)
            .pt(10.0)
            .pb(layout::SPACE_MD)
            .fill(footer_fill)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
    };
    let footer_note = |note: &'static str| {
        row()
            .key("composer-model-footer")
            .w_full()
            .h(MODEL_FOOTER_NOTE_HEIGHT)
            .px(footer_px)
            .items_center()
            .gap(6.0)
            .fill(footer_fill)
            .border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
            .child(
                icon(&base::icons::INFO, 13.0)
                    .color(t.text_faint)
                    .shrink()
                    .a11y_hidden(),
            )
            .child(
                text(note)
                    .font(t.ui_small)
                    .color(t.text_faint)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
    };

    let effort_footer = if let Some(active_model) = resolved {
        if let Some(effort_refs) = resolved_effort_refs(active_model) {
            let current_effort = resolve_current_effort(
                ctx.draft,
                ctx.thread,
                ctx.ws,
                &effort_refs,
                active_model.default_reasoning_effort.as_deref(),
            );
            let reasoning_disabled = ctx.input_disabled || ctx.streaming || ctx.non_draft_locked;
            let track_w = picker_w - 2.0 - 2.0 * footer_px;
            let title = if compact {
                "Effort"
            } else {
                "Reasoning effort"
            };

            footer_band().child(build_reasoning_effort_section(
                s,
                k,
                t,
                "model-popover-effort",
                title,
                track_w,
                &effort_refs,
                current_effort,
                key_choose,
                tid_choose,
                active_model.provider_id.clone(),
                reasoning_disabled,
                None,
            ))
        } else {
            footer_note("Reasoning not configurable for this model")
        }
    } else {
        footer_note("Choose a model to configure reasoning")
    };

    let inner = col()
        .w_full()
        .radius(base::popover_inner_radius())
        .clip_rounded(base::popover_inner_radius())
        .child(search_bar)
        .child(split_body)
        .child(effort_footer);

    mount(inner, picker_w, overlays);

    trigger
}

fn build_reasoning_selector(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    ctx: &FooterCtx<'_>,
    resolved: Option<&ResolvedComposerModel>,
) -> Option<El> {
    let motion = s.motion_tokens();
    let model = resolved?;
    let effort_refs = resolved_effort_refs(model)?;
    let current_effort = resolve_current_effort(
        ctx.draft,
        ctx.thread,
        ctx.ws,
        &effort_refs,
        model.default_reasoning_effort.as_deref(),
    );
    let current_label = format_effort_label(current_effort.as_str());

    let reasoning_disabled = ctx.input_disabled || ctx.streaming || ctx.non_draft_locked;
    let is_open = s.chat_ui.reasoning_open && !reasoning_disabled;

    let mut trigger = quiet_trigger(s, t, "composer-reasoning-select-trigger", is_open)
        .role("button")
        .label("Reasoning effort")
        .expanded(is_open)
        .disabled(reasoning_disabled)
        .focusable(!reasoning_disabled)
        .help(format!("Reasoning effort: {current_label}"))
        .child(
            text(current_label.clone())
                .key("composer-reasoning-label")
                .font(t.ui_small)
                .color(t.text_muted),
        );

    if reasoning_disabled {
        trigger = trigger.layer_opacity(0.5);
    } else {
        trigger =
            motion.apply_tactile_press(trigger.hover(t.pressed).cursor(Cursor::Pointer).on_press(
                |s: &mut AppState| {
                    close_model_picker(s);
                    s.chat_ui.reasoning_open = !s.chat_ui.reasoning_open;
                },
            ));
    }

    if is_open {
        let key_choose = ctx.key.to_string();
        let tid_choose = ctx.thread.filter(|tr| !tr.draft).map(|tr| tr.id.clone());
        let provider_choose = model.provider_id.clone();
        let placement = trigger_popover_placement(ctx.is_landing);
        let (anchor_key, gap) = if ctx.is_landing {
            ("composer-reasoning-select-trigger", 6.0)
        } else {
            ("chat-composer-card", 8.0)
        };
        let width = picker_width(ctx.cx.window_size().0, EFFORT_POPOVER_WIDTH);
        let track_w = width - 2.0 * MENU_CONTENT_PX;
        let surface = col()
            .key("composer-reasoning-popover")
            .role("dialog")
            .label("Reasoning effort")
            .w(width)
            .px(MENU_CONTENT_PX)
            .pt(layout::SPACE_MD)
            .pb(layout::SPACE_MD)
            .child(build_reasoning_effort_section(
                s,
                k,
                t,
                "composer-reasoning",
                "Reasoning effort",
                track_w,
                &effort_refs,
                current_effort,
                key_choose,
                tid_choose,
                provider_choose,
                false,
                None,
            ));

        overlays.push(
            scrim("composer-reasoning-scrim", |s: &mut AppState| {
                s.chat_ui.reasoning_open = false;
            })
            .transition(rune::Transition::none()),
        );
        overlays.push(
            motion
                .anchored_popover(
                    base::popover_surface(k, t, surface),
                    anchor_key,
                    placement,
                    gap,
                )
                .modal(true, |s: &mut AppState| {
                    s.chat_ui.reasoning_open = false;
                }),
        );
    }

    Some(trigger)
}

/// Popovers from the under-bar triggers open away from the window edge they sit by: upward from
/// the thread dock at the bottom of the window, downward on the landing, and aligned to the
/// trigger's trailing edge since the triggers sit at the row's trailing end. They are fitted to
/// the window, so a narrow one keeps them on screen.
fn trigger_popover_placement(is_landing: bool) -> Placement {
    if is_landing {
        Placement::BottomEnd
    } else {
        Placement::TopEnd
    }
}

/// The trailing slot inside the bar: the send (return) button, or while a turn runs the stop
/// button and, once there is a follow-up to send, the steer send.
fn build_send_slot(s: &AppState, k: &Kit, t: &ThemeTokens, ctx: &FooterCtx<'_>) -> El {
    let motion = s.motion_tokens();
    let mut slot = row()
        .key("composer-send-slot")
        .min_h(layout::TOOLBAR_BUTTON_SIZE)
        .items_center()
        .gap(6.0);

    if ctx.streaming
        && let Some(thread) = ctx.thread
    {
        let stop_tid = thread.id.clone();
        let has_active_subagents = ctx
            .runtime
            .is_some_and(|rt| rt.agents.iter().any(is_active_child_agent));
        let stop_btn = motion.apply_tactile_press(
            IconButton::new(&icons::STOP_SQUARE)
                .variant(IconButtonVariant::Neutral)
                .control_size(ControlSize::Large)
                .label("Stop")
                .help("Stop generating")
                .on_press(move |s: &mut AppState| {
                    if has_active_subagents {
                        s.chat_ui.cancel_subagents_thread_id = Some(stop_tid.clone());
                        s.chat_ui.cancel_subagents_open = true;
                    } else {
                        s.dispatch(Action::Chat(ChatAction::CancelTurn {
                            thread_id: stop_tid.clone(),
                            include_subagents: false,
                        }));
                    }
                })
                .build(k)
                .key("composer-stop-btn")
                .radius(layout::RADIUS_PILL)
                .transition(rune::Transition::none()),
        );
        slot = slot.child(stop_btn);
    }

    if !ctx.streaming || ctx.can_submit {
        let send_help = if ctx.usage_hard_cap {
            "Usage cap reached"
        } else if ctx.streaming {
            "Send follow-up steer"
        } else {
            "Send message"
        };
        // The one primary action: the accent fill once there is something to send, a quiet
        // glyph until then.
        let send_variant = if ctx.can_submit {
            IconButtonVariant::Submit
        } else {
            IconButtonVariant::Neutral
        };
        let mut send_btn = IconButton::new(&icons::ARROW_UP)
            .variant(send_variant)
            .control_size(ControlSize::Large)
            .label(send_help)
            .help(send_help)
            .disabled(!ctx.can_submit);
        if ctx.can_submit {
            send_btn = send_btn.on_press(|s: &mut AppState| {
                submit_composer_message(s);
            });
        }
        let mut built = send_btn
            .build(k)
            .key("composer-send-btn")
            .radius(layout::RADIUS_PILL)
            .motion(motion.effects.fast)
            .frame_motion(rune::Anim::INSTANT)
            .transition(rune::Transition::none());
        if ctx.can_submit {
            built = motion.apply_tactile_press(built);
        }
        // Keep the optional Steer label as a keyed sibling so typing while streaming never
        // reparents `composer-send-btn` or overlaps it with `composer-stop-btn`.
        if ctx.can_submit && ctx.streaming && !ctx.compact {
            slot = slot.child(
                text("Steer")
                    .key("composer-steer-label")
                    .font(k.ty.small_medium)
                    .color(t.text_muted)
                    .transition(rune::Transition::none()),
            );
        }
        slot = slot.child(built);
    }

    slot
}

fn build_dev_resizer_bar(s: &AppState, k: &Kit, t: &ThemeTokens) -> El {
    let custom = s
        .chat_ui
        .composer_rubber_band_height
        .or(s.chat_ui.composer_height_override);
    row()
        .key("composer-dev-resizer")
        .w_full()
        .items_center()
        .justify_between()
        .px(12.0)
        .py(3.0)
        .cursor(rune::Cursor::ResizeRow)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_muted)
        .on_drag(|s: &mut AppState, d, tx: &mut rune::Tx| match d.phase {
            rune::Phase::Down => {
                let start = s
                    .chat_ui
                    .composer_height_override
                    .unwrap_or(COMPOSER_HEIGHT_DEFAULT);
                s.chat_ui.composer_resize_start_height = Some(start);
                s.chat_ui.composer_rubber_band_height = None;
                s.chat_ui.composer_resize_velocity.reset();
                s.chat_ui
                    .composer_resize_velocity
                    .push(d.x, d.y, tx.clock());
            }
            rune::Phase::Move => {
                tx.instant();
                s.chat_ui
                    .composer_resize_velocity
                    .push(d.x, d.y, tx.clock());
                if let Some(start) = s.chat_ui.composer_resize_start_height {
                    // Dragging upward (negative dy) expands the bottom-anchored composer.
                    let raw = start - d.dy;
                    if !(COMPOSER_HEIGHT_MIN..=COMPOSER_HEIGHT_MAX).contains(&raw) {
                        let rb = crate::motion::rubber_band_clamp(
                            raw,
                            COMPOSER_HEIGHT_MIN,
                            COMPOSER_HEIGHT_MAX,
                            36.0,
                        );
                        s.chat_ui.composer_height_override =
                            Some(raw.clamp(COMPOSER_HEIGHT_MIN, COMPOSER_HEIGHT_MAX));
                        s.chat_ui.composer_rubber_band_height = Some(rb);
                    } else {
                        s.chat_ui.composer_rubber_band_height = None;
                        s.chat_ui.composer_height_override = Some(raw);
                    }
                }
            }
            rune::Phase::Up => {
                let start = s.chat_ui.composer_resize_start_height.take();
                let prev_rb = s.chat_ui.composer_rubber_band_height.take();
                let (_, vy) = s
                    .chat_ui
                    .composer_resize_velocity
                    .velocity_at(Some(tx.clock()));
                s.chat_ui.composer_resize_velocity.reset();
                if d.cancelled() {
                    s.chat_ui.composer_height_override = start;
                    return;
                }
                if let Some(rb) = prev_rb
                    && let Some(target) = s.chat_ui.composer_height_override
                    && (rb - target).abs() > 0.5
                {
                    let motion = s.motion_tokens();
                    // Upward velocity (negative vy) increases height.
                    tx.motion_curve(crate::motion::release_anim(
                        motion.spatial.interactive,
                        -vy,
                        rb,
                        target,
                    ));
                }
            }
        })
        .child(
            text(match custom {
                Some(h) => format!("Composer height: {}pt", h.round() as i32),
                None => "Composer: auto".to_string(),
            })
            .font(k.ty.small)
            .color(t.text_faint),
        )
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(
                    Button::new("−")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Mini)
                        .on_press(|s: &mut AppState| {
                            let cur = s
                                .chat_ui
                                .composer_height_override
                                .unwrap_or(COMPOSER_HEIGHT_DEFAULT);
                            s.chat_ui.composer_height_override =
                                Some((cur - 40.0).clamp(COMPOSER_HEIGHT_MIN, COMPOSER_HEIGHT_MAX));
                        })
                        .build(k),
                )
                .child(
                    Button::new("+")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Mini)
                        .on_press(|s: &mut AppState| {
                            let cur = s
                                .chat_ui
                                .composer_height_override
                                .unwrap_or(COMPOSER_HEIGHT_DEFAULT);
                            s.chat_ui.composer_height_override =
                                Some((cur + 40.0).clamp(COMPOSER_HEIGHT_MIN, COMPOSER_HEIGHT_MAX));
                        })
                        .build(k),
                )
                .child(
                    Button::new("Auto")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Mini)
                        .on_press(|s: &mut AppState| {
                            s.chat_ui.composer_height_override = None;
                        })
                        .build(k),
                ),
        )
}

/// An earlier correction can still be waiting after a newer one has been consumed.
fn steer_preview(rt: &ThreadRuntime) -> Option<(&str, usize, bool)> {
    if !rt.streaming {
        return None;
    }
    let mut accepted = rt
        .displaced_submissions
        .iter()
        .chain(rt.composer_submission.as_ref())
        .filter(|sub| matches!(sub.status, ComposerSubmissionStatus::AcceptedSteer { .. }));
    let first = accepted.next();
    let sending = rt.pending_steer.is_some() && rt.sending_composer_message();
    let count = usize::from(first.is_some()) + accepted.count() + usize::from(sending);
    let preview = rt
        .pending_steer
        .as_ref()
        .map(|p| p.text.as_str())
        .or_else(|| first.map(|sub| sub.message.text.as_str()))?;
    Some((preview, count.max(1), sending))
}

fn build_submission_feedback(
    k: &Kit,
    t: &ThemeTokens,
    motion: crate::motion::MotionTokens,
    thread: Option<&ThreadRecord>,
    runtime: Option<&ThreadRuntime>,
) -> Option<El> {
    let tid = thread?.id.clone();
    let rt = runtime?;

    if rt.usage_hard_cap_reached {
        let cap_tid = tid.clone();
        return Some(
            row()
                .key("composer-usage-hard-cap-banner")
                .w_full()
                .items_center()
                .gap(layout::ROW_GAP)
                .px(layout::SPACE_MD)
                .py(layout::SPACE_SM)
                .radius(layout::RADIUS_BASE)
                .fill(Tone::Warning.fill(k, t))
                .transition(motion.banner_transition())
                .motion_intent(rune::MotionIntent::NONE)
                .child(icon(&icons::ALERT, layout::ICON_SM).color(Tone::Warning.ink(t)))
                .child(
                    text("Thread spend cap reached.")
                        .font(t.body)
                        .color(t.text_base)
                        .grow(1.0),
                )
                .child(
                    base::secondary_button("Continue")
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut AppState| {
                            s.dispatch(Action::Chat(ChatAction::ClearThreadUsageHardCap(
                                cap_tid.clone(),
                            )));
                        })
                        .build(k),
                ),
        );
    }

    if let Some((message, count, sending)) = steer_preview(rt) {
        let label = if sending { "Sending…" } else { "Steering…" };
        let mut preview = row()
            .key("composer-steer-preview")
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(layout::SPACE_SM)
            .px(layout::SPACE_MD)
            .py(layout::SPACE_SM)
            .radius(layout::RADIUS_BASE)
            .fill(t.fill_soft)
            .transition(motion.banner_transition())
            .motion_intent(rune::MotionIntent::NONE)
            .child(text(label).font(t.ui_small).color(t.accent))
            .child(
                text(message.to_owned())
                    .key("composer-steer-text")
                    .font(t.body)
                    .color(t.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            );
        if count > 1 {
            preview = preview.child(base::status_badge(
                k,
                t,
                format!("+{}", count - 1),
                Tone::Neutral,
            ));
        }
        return Some(preview);
    }

    let ComposerSubmissionStatus::Failed(error) = &rt.composer_submission.as_ref()?.status else {
        return None;
    };
    let retry_tid = tid.clone();
    let err_msg = format!("Message wasn’t sent. {error}");

    Some(
        row()
            .key("composer-submission-failed-banner")
            .w_full()
            .items_center()
            .gap(layout::ROW_GAP)
            .px(layout::SPACE_MD)
            .py(layout::SPACE_SM)
            .radius(layout::RADIUS_BASE)
            .fill(Tone::Danger.fill(k, t))
            .transition(motion.banner_transition())
            .motion_intent(rune::MotionIntent::NONE)
            .child(icon(&icons::ALERT, layout::ICON_SM).color(Tone::Danger.ink(t)))
            .child(
                text(err_msg)
                    .font(t.body)
                    .color(t.text_base)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            )
            .child(
                base::danger_button("Retry exact message")
                    .control_size(ControlSize::Small)
                    .icon(&icons::ROTATE_CCW)
                    .disabled(rt.streaming)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::RetryComposerSubmission(
                            retry_tid.clone(),
                        )));
                    })
                    .build(k)
                    .key("composer-retry-submission"),
            )
            .child(
                IconButton::new(k.glyph.close)
                    .variant(IconButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .label("Dismiss send failure")
                    .help("Dismiss send failure")
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Chat(ChatAction::DismissComposerFailure(
                            tid.clone(),
                        )));
                    })
                    .build(k)
                    .key("composer-dismiss-failure"),
            ),
    )
}

/// The muted follow-up or connection hint yields to controls when space is tight.
fn build_composer_status_hint(
    t: &ThemeTokens,
    runtime: Option<&ThreadRuntime>,
    disconnected: bool,
    ws_reconnecting: bool,
) -> Option<El> {
    let line = |label: String| {
        text(label)
            .key("composer-status-hint")
            .font(t.ui_small)
            .color(t.text_faint)
            .align(Align::Center)
            .grow(1.0)
            .min_w(0.0)
            .truncate()
    };
    if let Some(rt) = runtime {
        // `state.rs` increments `pending_turn_count` for the initial in-flight `turn/start`
        // before `turn/started` arrives, so subtract that unstarted turn while idle to avoid
        // flashing "1 queued follow-up waiting" during normal turn submission.
        let queued = if rt.streaming {
            rt.pending_turn_count
        } else {
            rt.pending_turn_count.saturating_sub(1)
        };
        if queued > 0 {
            let label = if queued == 1 {
                "1 queued follow-up waiting".to_string()
            } else {
                format!("{queued} queued follow-ups waiting")
            };
            return Some(line(label));
        }
    }

    if ws_reconnecting {
        return Some(line("Reconnecting…".to_string()));
    }
    if disconnected {
        return Some(line("Workspace offline".to_string()));
    }

    None
}

/// Dispatches `ChatAction::SendMessage` using the live editor text, draft attachments, and `@` references.
pub fn submit_composer_message(s: &mut AppState) {
    let key = s.composer_key();
    let thread_id = s.nav.current().active_thread_id.clone();
    let tr_ref = thread_id
        .as_deref()
        .and_then(|id| s.threads.iter().find(|t| t.id == id));
    let rt_ref = thread_id
        .as_deref()
        .and_then(|id| s.thread_runtime_by_id.get(id));
    if rt_ref.is_some_and(|rt| {
        rt.read_only_notice.is_some() || rt.source_task.is_some() || rt.sending_composer_message()
    }) {
        return;
    }
    let streaming = rt_ref.is_some_and(|rt| rt.streaming);
    let hydrating = rt_ref.is_some_and(|rt| rt.hydrating);
    let transcript_only = rt_ref.is_some_and(|rt| rt.transcript_only);
    let ws_id = resolve_composer_workspace(s, tr_ref, tr_ref.is_none()).map(|w| w.id.as_str());
    let sock = ws_id.and_then(|id| s.workspace_socket_by_id.get(id));
    let sock_disconnected = ws_id.is_some()
        && !matches!(
            sock,
            Some(
                WsConnectionState::Connected
                    | WsConnectionState::Connecting
                    | WsConnectionState::Handshaking
            )
        );
    let thread_disconnected = sock_disconnected
        || (!hydrating
            && !transcript_only
            && tr_ref.is_some_and(|tr| tr.status != crate::state::ThreadStatus::Active));
    let session_missing = tr_ref.is_some_and(|tr| tr.session_id.is_none());
    let is_draft = tr_ref.is_some_and(|tr| tr.draft);
    if tr_ref.is_some() && streaming && !is_draft && (thread_disconnected || session_missing) {
        return;
    }
    let attachment_ingesting = rt_ref.is_some_and(|rt| rt.attachment_ingesting);
    let usage_hard_cap = rt_ref.is_some_and(|rt| rt.usage_hard_cap_reached);

    let draft = s.composer_drafts.get(&key).cloned().unwrap_or_default();
    if !composer_can_submit(
        &s.composer_edit.text,
        Some(&draft),
        attachment_ingesting,
        usage_hard_cap,
    ) {
        return;
    }

    let (catalog, _) = cached_mention_catalog_for_state(s);
    let text = s.composer_edit.text.clone();
    let references: Vec<TurnReference> = extract_references_from_text(&text, &catalog);
    let busy_policy = if streaming {
        ThreadBusyPolicy::Steer
    } else {
        draft.busy_policy
    };

    s.chat_ui.mention_dismissed_query = None;
    s.chat_ui.mention_active_index = 0;

    s.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id,
        text,
        busy_policy,
        attachments: draft.attachments,
        references,
    }));
}

pub fn composer_can_submit(
    text: &str,
    draft: Option<&ComposerDraft>,
    attachment_ingesting: bool,
    usage_hard_cap: bool,
) -> bool {
    if attachment_ingesting || usage_hard_cap {
        return false;
    }
    !text.trim().is_empty() || draft.is_some_and(|d| !d.attachments.is_empty())
}

pub fn resolve_composer_workspace<'a>(
    s: &'a AppState,
    thread: Option<&ThreadRecord>,
    is_landing: bool,
) -> Option<&'a WorkspaceRecord> {
    if !is_landing && let Some(tr) = thread {
        return s.workspaces.iter().find(|w| w.id == tr.workspace_id);
    }
    if s.landing_workspace_id.as_deref() == Some(crate::state::ONE_OFF_LANDING_SENTINEL) {
        return None;
    }
    let id = s
        .landing_workspace_id
        .as_deref()
        .or(s.active_workspace_id.as_deref())
        .or_else(|| s.resolve_management_workspace_id());
    id.and_then(|target| s.workspaces.iter().find(|w| w.id == target && !w.archived))
        .or_else(|| s.resolve_workspace_display_targets().into_iter().next())
}

/// Whether the picker leaves `model` out: the built-in LM Studio heuristic or a model the user
/// hid in Settings → Providers → LM Studio (`hidden_lmstudio_models`).
pub fn is_hidden_lmstudio_model(
    provider_id: &str,
    model: &ProviderModelSummary,
    hidden_lmstudio_models: &[String],
) -> bool {
    crate::state::is_model_hidden_from_picker(provider_id, &model.id, hidden_lmstudio_models)
}

pub fn build_model_options(
    providers: &[ProviderSummary],
    hidden_lmstudio_models: &[String],
) -> Vec<ComboboxOption> {
    let mut out = Vec::new();
    for provider in providers.iter().filter(|p| p.configured) {
        for model in provider.models.iter().filter(|m| {
            m.enabled && !is_hidden_lmstudio_model(&provider.id, m, hidden_lmstudio_models)
        }) {
            let label = if model.name.trim().is_empty() {
                model.id.clone()
            } else {
                model.name.clone()
            };
            let mut opt =
                ComboboxOption::new(encode_model_option_id(&provider.id, &model.id), label);
            opt.detail = provider.name.clone();
            out.push(opt);
        }
    }
    out
}

pub fn resolve_composer_model(
    s: &AppState,
    thread: Option<&ThreadRecord>,
    draft: Option<&ComposerDraft>,
    ws: Option<&WorkspaceRecord>,
) -> Option<ResolvedComposerModel> {
    let (pid, mid) = s.resolve_submission_model(thread, draft, ws)?;
    Some(lookup_or_fallback_model(&s.provider_catalog, &pid, &mid))
}

fn lookup_or_fallback_model(
    catalog: &[ProviderSummary],
    provider_id: &str,
    model_id: &str,
) -> ResolvedComposerModel {
    if let Some(provider) = catalog.iter().find(|p| p.id == provider_id) {
        if let Some(model) = provider.models.iter().find(|m| m.id == model_id) {
            return resolved_from_summary(provider, model);
        }
        return ResolvedComposerModel {
            provider_id: provider.id.clone(),
            provider_name: provider.name.clone(),
            model_id: model_id.to_string(),
            model_label: model_id.to_string(),
            supports_reasoning: false,
            reasoning_efforts: Vec::new(),
            default_reasoning_effort: None,
        };
    }
    ResolvedComposerModel {
        provider_id: provider_id.to_string(),
        provider_name: provider_id.to_string(),
        model_id: model_id.to_string(),
        model_label: model_id.to_string(),
        supports_reasoning: false,
        reasoning_efforts: Vec::new(),
        default_reasoning_effort: None,
    }
}

fn resolved_from_summary(
    provider: &ProviderSummary,
    model: &ProviderModelSummary,
) -> ResolvedComposerModel {
    ResolvedComposerModel {
        provider_id: provider.id.clone(),
        provider_name: provider.name.clone(),
        model_id: model.id.clone(),
        model_label: if model.name.trim().is_empty() {
            model.id.clone()
        } else {
            model.name.clone()
        },
        supports_reasoning: model.supports_reasoning,
        reasoning_efforts: model.reasoning_efforts.clone(),
        default_reasoning_effort: model.default_reasoning_effort.clone(),
    }
}

fn hash_composer_model_state<H: Hasher>(
    provider_catalog_rev: u64,
    resolved_model: Option<&ResolvedComposerModel>,
    draft: Option<&ComposerDraft>,
    thread: Option<&ThreadRecord>,
    ws: Option<&WorkspaceRecord>,
    h: &mut H,
) {
    provider_catalog_rev.hash(h);
    resolved_model.hash(h);
    if let Some(model) = resolved_model
        && let Some(efforts) = resolved_effort_refs(model)
    {
        resolve_current_effort(
            draft,
            thread,
            ws,
            &efforts,
            model.default_reasoning_effort.as_deref(),
        )
        .as_str()
        .hash(h);
    }
}

fn resolve_current_effort(
    draft: Option<&ComposerDraft>,
    thread: Option<&ThreadRecord>,
    ws: Option<&WorkspaceRecord>,
    allowed: &[&str],
    model_default: Option<&str>,
) -> ReasoningEffortValue {
    let raw = draft
        .and_then(|d| d.reasoning_effort)
        .or_else(|| {
            thread
                .and_then(|t| t.reasoning_effort.as_deref())
                .and_then(parse_reasoning_effort)
        })
        .or_else(|| {
            ws.and_then(|w| w.defaults.get("reasoningEffort"))
                .and_then(|v| v.as_str())
                .and_then(parse_reasoning_effort)
        });

    if let Some(val) = raw
        && (allowed.is_empty() || allowed.contains(&val.as_str()))
    {
        return val;
    }

    if let Some(def) = model_default.and_then(parse_reasoning_effort)
        && (allowed.is_empty() || allowed.contains(&def.as_str()))
    {
        return def;
    }

    allowed
        .iter()
        .copied()
        .find(|e| *e == "medium")
        .or_else(|| allowed.first().copied())
        .and_then(parse_reasoning_effort)
        .unwrap_or(ReasoningEffortValue::Medium)
}

fn parse_reasoning_effort(raw: &str) -> Option<ReasoningEffortValue> {
    ReasoningEffortValue::parse(raw)
}

#[cfg(test)]
fn parse_reasoning_effort_label(label: &str) -> Option<ReasoningEffortValue> {
    parse_reasoning_effort(label)
}

fn format_effort_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "none" => "None".to_string(),
        "minimal" => "Minimal".to_string(),
        "light" => "Light".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Medium".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "Extra high".to_string(),
        "max" => "Max".to_string(),
        "dynamic" => "Dynamic".to_string(),
        other => other.to_string(),
    }
}

fn detect_active_slash_query(text: &str, focus: usize) -> Option<SlashQuery<'_>> {
    if !text.starts_with('/') || focus < 1 || focus > text.len() || !text.is_char_boundary(focus) {
        return None;
    }
    let slice = &text[1..focus];
    if slice.contains(char::is_whitespace) {
        return None;
    }
    Some(SlashQuery { query: slice })
}

fn detect_active_suggestions<'a>(
    edit: &TextEdit,
    ui: &ChatUiState,
    catalog: &'a MentionCatalog,
    commands: &'a [CommandInfo],
) -> Option<ActiveSuggestion<'a>> {
    if !edit.focused {
        return None;
    }
    if let Some(q) = detect_active_mention_query(&edit.text, edit.focus) {
        if ui.mention_dismissed_query.as_deref() == Some(q.query.as_str()) {
            return None;
        }
        let items = filter_mention_items(catalog, &q.query, 8);
        return (!items.is_empty()).then_some(ActiveSuggestion::Mention {
            start: q.start,
            query: q.query,
            items,
        });
    }
    if let Some(sq) = detect_active_slash_query(&edit.text, edit.focus) {
        if ui.mention_dismissed_query.as_deref() == Some("/") {
            return None;
        }
        let lower = sq.query.to_ascii_lowercase();
        let filtered: Vec<&CommandInfo> = commands
            .iter()
            .filter(|cmd| lower.is_empty() || ascii_contains_ignore_case(&cmd.name, &lower))
            .take(8)
            .collect();
        return (!filtered.is_empty()).then_some(ActiveSuggestion::Slash { commands: filtered });
    }
    None
}

fn encode_model_option_id(provider_id: &str, model_id: &str) -> String {
    format!("{provider_id}\x1f{model_id}")
}

#[cfg(test)]
fn decode_model_option_id(encoded: &str) -> Option<(String, String)> {
    let (provider, model) = encoded.split_once('\x1f')?;
    Some((provider.to_string(), model.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn quick_chat(configured: bool) -> Runtime<AppState> {
        let mut state = AppState {
            scene_mode: true,
            window_mode: crate::state::WindowMode::QuickChat,
            ..Default::default()
        };
        state.onboarding.completed = true;
        if configured {
            state.provider_catalog = vec![sample_provider()];
        }
        let mut rt = Runtime::new(
            state,
            crate::root_view,
            (360.0, 420.0),
            Env::new(false, 1.5),
        );
        let mut insets = rune::ChromeInsets::default();
        insets.height = 40.0;
        insets.trailing = 138.0;
        rt.set_chrome_insets(insets);
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        for _ in 0..40 {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn quick_chat_starter_keeps_the_input_and_actions_in_place() {
        let mut rt = quick_chat(false);
        let keys = ["composer-input", "composer-attach-btn", "composer-send-btn"];
        let before = keys.map(|key| rt.presented(key).unwrap().0);
        click(&mut rt, "starter:draft-plan");
        assert!(rt.state.composer_edit.text.starts_with("Help me"));
        assert!(rt.state.composer_edit.focused);
        assert!(rt.state.services.emitted_ws_commands.is_empty());
        for (key, rect) in keys.into_iter().zip(before) {
            let after = rt.presented(key).unwrap().0;
            assert!(
                (after[1] - rect[1]).abs() < 1.0,
                "{key} {rect:?} -> {after:?}"
            );
            assert!(after[0] > 0.0 && after[0] + after[2] <= 360.0);
        }
    }

    #[test]
    fn quick_chat_picker_contains_its_actions_below_the_caption_and_opens_settings_in_main() {
        for configured in [false, true] {
            let mut rt = quick_chat(configured);
            click(&mut rt, "composer-model-picker-button");
            let ([x, y, w, h], _) = rt.presented("composer-model-picker-content").unwrap();
            assert!(
                x >= 8.0 && y >= 40.0 && x + w <= 352.0 && y + h <= 412.0,
                "{x},{y} {w}x{h}"
            );
            assert_eq!(rt.find("composer-model-rail").is_some(), configured);
            let ([bx, by, bw, bh], _) = rt.presented("composer-model-manage").unwrap();
            assert!(bx >= x && by >= y && bx + bw <= x + w && by + bh <= y + h);
            click(&mut rt, "composer-model-manage");
            assert!(!rt.state.chat_ui.model_combobox.is_open());
            assert_eq!(rt.state.route().view, crate::router::ViewId::Chat);
            assert_eq!(
                rt.state.services.emitted_window_commands.last(),
                Some(&crate::state::WindowCommand::OpenMainSettings(
                    SettingsPageId::Models
                ))
            );
        }
    }

    fn sample_provider() -> ProviderSummary {
        ProviderSummary {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            configured: true,
            models: vec![
                ProviderModelSummary {
                    id: "gpt-5".to_string(),
                    name: "GPT-5".to_string(),
                    enabled: true,
                    custom: false,
                    supports_reasoning: true,
                    built_in_reasoning: false,
                    reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
                ProviderModelSummary {
                    id: "text-embedding-3".to_string(),
                    name: "Embedding".to_string(),
                    enabled: false,
                    custom: false,
                    supports_reasoning: false,
                    built_in_reasoning: false,
                    reasoning_efforts: vec![],
                    default_reasoning_effort: None,
                    compaction: Default::default(),
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn resolve_composer_model_prefers_draft_over_thread_and_catalog() {
        let mut s = AppState {
            provider_catalog: vec![sample_provider()],
            ..Default::default()
        };
        let thread = ThreadRecord {
            id: "th-1".into(),
            provider: Some("openai".into()),
            model: Some("gpt-5".into()),
            ..Default::default()
        };
        let draft = ComposerDraft {
            provider: Some("anthropic".into()),
            model: Some("claude-sonnet".into()),
            ..Default::default()
        };

        let resolved = resolve_composer_model(&s, Some(&thread), Some(&draft), None)
            .expect("draft model should resolve");
        assert_eq!(resolved.provider_id, "anthropic");
        assert_eq!(resolved.model_id, "claude-sonnet");

        let from_thread = resolve_composer_model(&s, Some(&thread), None, None)
            .expect("thread model should resolve");
        assert_eq!(from_thread.model_label, "GPT-5");
        assert!(from_thread.supports_reasoning);

        s.default_model_by_provider
            .insert("openai".into(), "gpt-5".into());
        let from_catalog =
            resolve_composer_model(&s, None, None, None).expect("catalog fallback should work");
        assert_eq!(from_catalog.model_id, "gpt-5");
    }

    #[test]
    fn build_model_options_filters_hidden_lmstudio_and_disabled_models() {
        let providers = vec![
            sample_provider(),
            ProviderSummary {
                id: "lmstudio".into(),
                name: "LM Studio".into(),
                configured: true,
                models: vec![
                    ProviderModelSummary {
                        id: "nomic-embed-text-v1.5".into(),
                        name: "Nomic Embed".into(),
                        enabled: true,
                        ..Default::default()
                    },
                    ProviderModelSummary {
                        id: "qwen2.5-coder".into(),
                        name: "Qwen 2.5 Coder".into(),
                        enabled: true,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        ];

        let opts = build_model_options(&providers, &[]);
        let ids: Vec<&str> = opts.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"openai\x1fgpt-5"));
        assert!(ids.contains(&"lmstudio\x1fqwen2.5-coder"));
    }

    #[test]
    fn model_option_id_roundtrips_with_colons_and_slashes() {
        let encoded = encode_model_option_id("openrouter", "openai/gpt-5:free");
        assert_eq!(
            decode_model_option_id(&encoded),
            Some(("openrouter".into(), "openai/gpt-5:free".into()))
        );
    }

    #[test]
    fn reasoning_effort_parser_and_resolver_preserve_dynamic_and_max() {
        assert_eq!(
            parse_reasoning_effort_label(&format_effort_label("dynamic")),
            Some(ReasoningEffortValue::Dynamic)
        );
        assert_eq!(
            parse_reasoning_effort_label(&format_effort_label("max")),
            Some(ReasoningEffortValue::Max)
        );
        let thread_dynamic = ThreadRecord {
            reasoning_effort: Some("dynamic".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_current_effort(
                None,
                Some(&thread_dynamic),
                None,
                &["none", "minimal", "low", "medium", "high", "dynamic"],
                None,
            ),
            ReasoningEffortValue::Dynamic
        );
        let thread_max = ThreadRecord {
            reasoning_effort: Some("max".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_current_effort(
                None,
                Some(&thread_max),
                None,
                &["none", "low", "medium", "high", "xhigh", "max"],
                None,
            ),
            ReasoningEffortValue::Max
        );
    }

    #[test]
    fn resolve_current_effort_prefers_model_default_over_medium_fallback() {
        assert_eq!(
            resolve_current_effort(
                None,
                None,
                None,
                &["low", "medium", "high", "xhigh"],
                Some("high"),
            ),
            ReasoningEffortValue::High
        );
        assert_eq!(
            resolve_current_effort(
                None,
                None,
                None,
                &["minimal", "low", "medium", "high"],
                Some("minimal"),
            ),
            ReasoningEffortValue::Minimal
        );
        // Stale unsupported effort on a thread snaps to the model's real default.
        let stale_thread = ThreadRecord {
            reasoning_effort: Some("dynamic".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_current_effort(
                None,
                Some(&stale_thread),
                None,
                &["low", "medium", "high", "xhigh"],
                Some("high"),
            ),
            ReasoningEffortValue::High
        );
        // Explicit valid draft effort still wins over model default.
        let draft = ComposerDraft {
            reasoning_effort: Some(ReasoningEffortValue::Low),
            ..Default::default()
        };
        assert_eq!(
            resolve_current_effort(
                Some(&draft),
                None,
                None,
                &["low", "medium", "high", "xhigh"],
                Some("high"),
            ),
            ReasoningEffortValue::Low
        );
        // Unsupported model default falls back to "medium".
        assert_eq!(
            resolve_current_effort(
                None,
                None,
                None,
                &["low", "medium", "high"],
                Some("dynamic"),
            ),
            ReasoningEffortValue::Medium
        );
    }

    #[test]
    fn composer_model_hash_changes_when_provider_catalog_rev_increments() {
        let model = ResolvedComposerModel {
            provider_id: "google".into(),
            provider_name: "Google".into(),
            model_id: "gemini-4-example-b-eap".into(),
            model_label: "Gemini 4 Example B EAP".into(),
            supports_reasoning: true,
            reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_reasoning_effort: Some("high".into()),
        };
        let hash_for = |rev: u64, m: &ResolvedComposerModel| {
            let mut h = DefaultHasher::new();
            hash_composer_model_state(rev, Some(m), None, None, None, &mut h);
            h.finish()
        };
        let h1 = hash_for(1, &model);
        let h2 = hash_for(2, &model);
        assert_ne!(h1, h2);

        let mut probed = model.clone();
        probed.reasoning_efforts.push("xhigh".into());
        assert_ne!(hash_for(2, &model), hash_for(2, &probed));
    }

    #[test]
    fn detect_active_slash_query_ignores_caret_before_leading_slash() {
        assert!(detect_active_slash_query("/help", 0).is_none());
        assert!(detect_active_slash_query("/", 0).is_none());
        assert_eq!(detect_active_slash_query("/", 1).map(|q| q.query), Some(""));
        assert_eq!(
            detect_active_slash_query("/help", 5).map(|q| q.query),
            Some("help")
        );
        assert_eq!(
            detect_active_slash_query("/help", 3).map(|q| q.query),
            Some("he")
        );
        assert!(detect_active_slash_query("/help arg", 9).is_none());
    }

    #[test]
    fn effort_drag_bar_snaps_cleanly_across_stops_and_bounds() {
        // 4 stops across width=200, pad=7 -> usable=186, centers at 7, 69, 131, 193.
        assert_eq!(effort_index_from_drag_x(-20.0, 200.0, 7.0, 4), 0);
        assert_eq!(effort_index_from_drag_x(7.0, 200.0, 7.0, 4), 0);
        assert_eq!(effort_index_from_drag_x(69.0, 200.0, 7.0, 4), 1);
        assert_eq!(effort_index_from_drag_x(131.0, 200.0, 7.0, 4), 2);
        assert_eq!(effort_index_from_drag_x(193.0, 200.0, 7.0, 4), 3);
        assert_eq!(effort_index_from_drag_x(260.0, 200.0, 7.0, 4), 3);
        assert_eq!(effort_index_from_drag_x(50.0, 200.0, 7.0, 1), 0);
        assert_eq!(effort_index_from_drag_x(50.0, 200.0, 7.0, 0), 0);
    }

    #[test]
    fn effort_slider_supports_accessible_keyboard_input_and_escape_restore() {
        use rune::{Cx, Env, Key, KeyEvent, Runtime};

        const KEY: &str = "test-effort";
        const TRACK_KEY: &str = "test-effort-track";

        fn view(s: &AppState, _cx: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let current = s
                .composer_drafts
                .get(KEY)
                .and_then(|d| d.reasoning_effort)
                .unwrap_or(ReasoningEffortValue::Low);
            build_effort_drag_bar(
                s,
                &k,
                &t,
                KEY,
                200.0,
                &["low", "medium", "high"],
                current,
                KEY.to_string(),
                None,
                "openai".to_string(),
                false,
            )
        }

        fn find_a11y<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
            if node["key"] == key {
                return Some(node);
            }
            node["children"]
                .as_array()?
                .iter()
                .find_map(|child| find_a11y(child, key))
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (240.0, 100.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);

        let a11y: serde_json::Value =
            serde_json::from_str(&rt.accessibility_json().to_string()).expect("valid a11y json");
        let slider = find_a11y(&a11y, TRACK_KEY).expect("slider a11y node");
        assert_eq!(slider["role"], "slider");
        assert_eq!(slider["name"], "Reasoning effort");
        assert_eq!(slider["value"], "Low");
        assert_eq!(slider["range"], serde_json::json!([0.0, 0.0, 2.0, 1.0]));

        rt.update(|_, tx| tx.focus(TRACK_KEY, true));
        rt.frame(0.0);
        rt.key(KeyEvent::from(Key::Right));
        rt.key(KeyEvent::from(Key::Right));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.composer_drafts[KEY].reasoning_effort,
            Some(ReasoningEffortValue::High),
            "multiple arrow steps before one frame must accumulate"
        );

        rt.key(KeyEvent::from(Key::Home));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.composer_drafts[KEY].reasoning_effort,
            Some(ReasoningEffortValue::Low)
        );

        let track = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(TRACK_KEY))
            .expect("slider track");
        let x = track.rect[0] + track.rect[2] - 7.0;
        let y = track.rect[1] + track.rect[3] * 0.5;
        rt.pointer_down(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.composer_drafts[KEY].reasoning_effort,
            Some(ReasoningEffortValue::High)
        );

        rt.key(KeyEvent::from(Key::Escape));
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.composer_drafts[KEY].reasoning_effort,
            Some(ReasoningEffortValue::Low),
            "Escape must restore the value from before the pointer drag"
        );
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.composer_drafts[KEY].reasoning_effort,
            Some(ReasoningEffortValue::Low)
        );
    }

    #[test]
    fn provider_rail_filters_and_search_matches_across_all_providers() {
        let providers = vec![
            sample_provider(),
            ProviderSummary {
                id: "anthropic".into(),
                name: "Anthropic".into(),
                configured: true,
                models: vec![ProviderModelSummary {
                    id: "claude-opus-4-8".into(),
                    name: "Claude Opus 4.8".into(),
                    enabled: true,
                    supports_reasoning: true,
                    reasoning_efforts: vec![
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "max".into(),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ];
        let groups = configured_provider_groups(&providers, &[], None, &[]);
        assert_eq!(groups.len(), 2);

        let only_anthropic = filter_provider_groups(&groups, Some("anthropic"), "");
        assert_eq!(only_anthropic.len(), 1);
        assert_eq!(only_anthropic[0].0.id, "anthropic");

        // Non-empty query searches globally even when a single provider filter is active.
        let global_search = filter_provider_groups(&groups, Some("anthropic"), "gpt");
        assert_eq!(global_search.len(), 1);
        assert_eq!(global_search[0].0.id, "openai");
    }

    #[test]
    fn configured_provider_groups_hides_lmstudio_when_workspace_disables_integration() {
        let providers = vec![
            sample_provider(),
            ProviderSummary {
                id: "lmstudio".into(),
                name: "LM Studio".into(),
                configured: true,
                models: vec![ProviderModelSummary {
                    id: "qwen2.5-coder".into(),
                    name: "Qwen 2.5 Coder".into(),
                    enabled: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        ];

        let mut ws_disabled = WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1);
        ws_disabled.defaults = serde_json::json!({ "lmStudioEnabled": false });
        let disabled_groups = configured_provider_groups(&providers, &[], Some(&ws_disabled), &[]);
        assert_eq!(disabled_groups.len(), 1);
        assert_eq!(disabled_groups[0].provider.id, "openai");

        let mut ws_enabled = WorkspaceRecord::new("ws-1", "Alpha", "/tmp/a", 1);
        ws_enabled.defaults = serde_json::json!({ "lmStudioEnabled": true });
        let enabled_groups = configured_provider_groups(&providers, &[], Some(&ws_enabled), &[]);
        assert_eq!(enabled_groups.len(), 2);
        assert!(enabled_groups.iter().any(|g| g.provider.id == "lmstudio"));
    }

    #[test]
    fn user_hidden_lmstudio_models_leave_the_picker_and_combobox_until_shown_again() {
        let lm_model = |id: &str| ProviderModelSummary {
            id: id.into(),
            name: id.into(),
            enabled: true,
            ..Default::default()
        };
        let providers = vec![
            sample_provider(),
            ProviderSummary {
                id: "lmstudio".into(),
                name: "LM Studio".into(),
                configured: true,
                models: vec![lm_model("qwen2.5-coder"), lm_model("llama-3.2-vision")],
                ..Default::default()
            },
        ];
        let lm_ids = |groups: &[ProviderModelGroup<'_>]| -> Vec<String> {
            groups
                .iter()
                .filter(|g| g.provider.id == "lmstudio")
                .flat_map(|g| g.models.iter().map(|m| m.id.clone()))
                .collect()
        };
        // The list only applies to LM Studio, so an equal id elsewhere is unaffected.
        let hidden = vec!["llama-3.2-vision".to_string(), "gpt-5".to_string()];

        let groups = configured_provider_groups(&providers, &[], None, &hidden);
        assert_eq!(lm_ids(&groups), vec!["qwen2.5-coder".to_string()]);
        assert!(groups.iter().any(|g| g.provider.id == "openai"));
        let opts = build_model_options(&providers, &hidden);
        let ids: Vec<&str> = opts.iter().map(|o| o.id.as_str()).collect();
        assert_eq!(ids, vec!["openai\x1fgpt-5", "lmstudio\x1fqwen2.5-coder"]);

        let groups = configured_provider_groups(&providers, &[], None, &[]);
        assert_eq!(
            lm_ids(&groups),
            vec!["qwen2.5-coder".to_string(), "llama-3.2-vision".to_string()]
        );
        assert_eq!(build_model_options(&providers, &[]).len(), 3);
    }

    #[test]
    fn compact_model_trigger_label_strips_confidential_prefix() {
        assert_eq!(
            compact_model_trigger_label("[Confidential] Gemini 4 Example B EAP"),
            ("Gemini 4 Example B EAP", true)
        );
        assert_eq!(
            compact_model_trigger_label("[confidential] · Claude Opus 4.8"),
            ("Claude Opus 4.8", true)
        );
        assert_eq!(
            compact_model_trigger_label("[Confidential]"),
            ("[Confidential]", true)
        );
        assert_eq!(compact_model_trigger_label("GPT-5"), ("GPT-5", false));
    }

    #[test]
    fn compact_model_trigger_label_handles_multibyte_utf8_boundaries() {
        assert_eq!(
            compact_model_trigger_label("Model · 日本語版"),
            ("Model · 日本語版", false)
        );
        assert_eq!(
            compact_model_trigger_label("  Model · 日本語版  "),
            ("Model · 日本語版", false)
        );
        assert_eq!(
            compact_model_trigger_label("[Confidential] · 日本語版"),
            ("日本語版", true)
        );
        assert_eq!(
            compact_model_trigger_label("日本語モデル"),
            ("日本語モデル", false)
        );
    }

    #[test]
    fn provider_monograms_distinguish_codex_claude_and_antigravity() {
        use crate::views::settings::primitives::name_initials;

        assert_eq!(name_initials("Codex"), "C");
        assert_eq!(name_initials("Claude SDK"), "CS");
        assert_eq!(name_initials("Antigravity ACP"), "AA");
        assert_eq!(name_initials("Anthropic"), "A");
        assert_eq!(name_initials("Google"), "G");
        assert_eq!(name_initials("OpenAI"), "O");
        assert_eq!(name_initials("OpenCode Go"), "OG");
        assert_eq!(name_initials("OpenCode Zen"), "OZ");
        assert_ne!(name_initials("Codex"), name_initials("Claude SDK"));
        assert_ne!(name_initials("Antigravity ACP"), name_initials("Anthropic"));
        assert_ne!(name_initials("OpenCode Go"), name_initials("OpenCode Zen"));
    }

    #[test]
    fn status_hint_ignores_initial_unstarted_turn_before_streaming() {
        let (_, t) = crate::theme::build_kit(false, false, false);
        let idle_sending = ThreadRuntime {
            streaming: false,
            pending_turn_count: 1,
            ..Default::default()
        };
        assert!(build_composer_status_hint(&t, Some(&idle_sending), false, false).is_none());

        let idle_with_followup = ThreadRuntime {
            streaming: false,
            pending_turn_count: 2,
            ..Default::default()
        };
        assert!(build_composer_status_hint(&t, Some(&idle_with_followup), false, false).is_some());

        let streaming_with_followup = ThreadRuntime {
            streaming: true,
            pending_turn_count: 1,
            ..Default::default()
        };
        assert!(
            build_composer_status_hint(&t, Some(&streaming_with_followup), false, false).is_some()
        );
    }

    #[test]
    fn effort_slider_tick_labels_space_evenly_across_track() {
        fn view(_s: &AppState, _cx: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            build_effort_drag_bar(
                _s,
                &k,
                &t,
                "align-effort",
                248.0,
                &["dynamic", "low", "medium", "high"],
                ReasoningEffortValue::Medium,
                "k".into(),
                None,
                "google".into(),
                false,
            )
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (300.0, 100.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let rects: Vec<[f32; 4]> = (0..4)
            .map(|idx| {
                rt.presented(&format!("align-effort-stop-{idx}"))
                    .unwrap_or_else(|| panic!("missing stop {idx}"))
                    .0
            })
            .collect();
        let track_w = 248.0_f32;
        let pad = 7.0_f32;
        let usable = track_w - 2.0 * pad;
        let stop_cx = |idx: usize| pad + usable * (idx as f32 / 3.0);
        for (idx, rect) in rects.iter().enumerate() {
            if idx == 0 {
                assert!(
                    rect[0].abs() < 1.0,
                    "first tick label should align flush-left: {rects:?}"
                );
            } else if idx == 3 {
                assert!(
                    (rect[0] + rect[2] - track_w).abs() < 1.0,
                    "last tick label should align flush-right: {rects:?}"
                );
            } else {
                let center = rect[0] + rect[2] * 0.5;
                assert!(
                    (center - stop_cx(idx)).abs() < 1.0,
                    "interior tick label {idx} center {center} must match stop_cx {} (rects={rects:?})",
                    stop_cx(idx)
                );
            }
        }
    }

    #[test]
    fn upward_popovers_clear_composer_card_and_align_reasoning_icons() {
        let mut s = AppState {
            scene_mode: true,
            active_workspace_id: Some("ws-1".into()),
            workspaces: vec![WorkspaceRecord::new("ws-1", "Work", "/tmp/work", 1)],
            provider_catalog: vec![ProviderSummary {
                id: "google".into(),
                name: "Google".into(),
                configured: true,
                models: vec![
                    ProviderModelSummary {
                        id: "gemini-4".into(),
                        name: "[Confidential] Gemini 4 Example B EAP".into(),
                        enabled: true,
                        supports_reasoning: true,
                        reasoning_efforts: vec![
                            "dynamic".into(),
                            "low".into(),
                            "medium".into(),
                            "high".into(),
                        ],
                        ..Default::default()
                    },
                    ProviderModelSummary {
                        id: "gemini-3".into(),
                        name: "Gemini 3 Pro".into(),
                        enabled: true,
                        supports_reasoning: true,
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            threads: vec![ThreadRecord {
                id: "th-1".into(),
                workspace_id: "ws-1".into(),
                session_id: Some("sess-1".into()),
                provider: Some("google".into()),
                model: Some("gemini-4".into()),
                reasoning_effort: Some("medium".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        s.onboarding.completed = true;
        let mut snap = s.nav.current().clone();
        snap.active_thread_id = Some("th-1".into());
        s.nav.replace_current(snap);
        s.workspace_socket_by_id
            .insert("ws-1".into(), WsConnectionState::Connected);
        s.thread_runtime_by_id.insert(
            "th-1".into(),
            ThreadRuntime {
                hydrating: false,
                ..Default::default()
            },
        );

        let mut rt = Runtime::new(s, crate::root_view, (1100.0, 820.0), Env::new(false, 1.0));
        rt.frame(0.0);
        let (card_rect, _) = rt.presented("chat-composer-card").expect("composer card");

        click(&mut rt, "composer-model-picker-button");
        let (picker_rect, _) = rt
            .presented("composer-model-picker-content")
            .expect("model picker popover");
        assert!(
            picker_rect[1] + picker_rect[3] <= card_rect[1] + 0.5,
            "model picker bottom {} must sit above composer card top {}",
            picker_rect[1] + picker_rect[3],
            card_rect[1]
        );

        let els = rt.elements();
        let reasoning_xs: Vec<f32> = els
            .iter()
            .filter(|e| e.key.as_deref() == Some("reasoning"))
            .map(|e| e.rect[0])
            .collect();
        assert_eq!(
            reasoning_xs.len(),
            2,
            "both model rows should show reasoning icon"
        );
        assert!(
            (reasoning_xs[0] - reasoning_xs[1]).abs() < 0.5,
            "selected and unselected rows must align reasoning icon column: {reasoning_xs:?}"
        );

        // Dismiss via outside press: popover plays its crisp fast close animation and unmounts
        // cleanly without lingering fade.
        rt.pointer_move(20.0, 20.0);
        rt.pointer_down(20.0, 20.0);
        rt.pointer_up(20.0, 20.0);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.chat_ui.model_combobox.is_open());
        let (_, exit_op) = rt
            .presented("composer-model-picker-content")
            .expect("dismissed popover should animate its fast close");
        assert!(
            exit_op > 0.0 && exit_op < 1.0,
            "dismissed popover should be fading out smoothly on frame 1 (op={exit_op})"
        );
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.presented("composer-model-picker-content").is_none(),
            "dismissed popover must finish closing quickly and unmount cleanly"
        );

        click(&mut rt, "composer-reasoning-select-trigger");
        let (effort_rect, _) = rt
            .presented("composer-reasoning-popover")
            .expect("reasoning popover");
        assert!(
            effort_rect[1] + effort_rect[3] <= card_rect[1] + 0.5,
            "reasoning popover bottom {} must sit above composer card top {}",
            effort_rect[1] + effort_rect[3],
            card_rect[1]
        );
    }

    #[test]
    fn effort_drag_bar_clamps_narrow_and_non_finite_track_widths() {
        let s = AppState::default();
        let (k, t) = crate::theme::build_kit(false, false, false);
        for track_w in [
            -100.0,
            -1.0,
            0.0,
            3.9,
            4.0,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let _ = build_effort_drag_bar(
                &s,
                &k,
                &t,
                "narrow-effort",
                track_w,
                &["low", "medium", "high"],
                ReasoningEffortValue::Medium,
                "k".into(),
                None,
                "openai".into(),
                false,
            );
        }
    }

    #[test]
    fn configured_provider_groups_includes_provider_connected_via_status() {
        let providers = vec![ProviderSummary {
            id: "antigravity-acp".into(),
            name: "Antigravity ACP".into(),
            configured: false,
            models: vec![ProviderModelSummary {
                id: "gemini-4".into(),
                name: "Gemini 4".into(),
                enabled: true,
                ..Default::default()
            }],
            ..Default::default()
        }];
        let statuses = vec![ProviderStatusSummary {
            provider: "antigravity-acp".into(),
            connected: true,
            healthy: true,
            auth_method: Some("oauth_client".into()),
            ..Default::default()
        }];
        assert!(configured_provider_groups(&providers, &[], None, &[]).is_empty());
        let groups = configured_provider_groups(&providers, &statuses, None, &[]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].provider.id, "antigravity-acp");
    }
}
