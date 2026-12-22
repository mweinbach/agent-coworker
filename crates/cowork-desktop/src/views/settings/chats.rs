//! Chats & Archived Conversations page + Conversation Import dialog
//! (`apps/desktop/src/ui/settings/pages/ArchivedChatsPage.tsx`, `import/ConversationImportDialog.tsx`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{El, ScrollSpec, col, el, row};
use rune_kit::{ControlSize, Kit, Select};

use crate::actions::{Action, ChatAction, SettingsAction};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{
    EmptyState, SettingRow, Tone, filled_select, search_field, secondary_button, status_badge,
};
use crate::views::settings::primitives::{
    ConfirmDialogSpec, Section, confirm_dialog, contains_ascii_ci, format_timestamp_friendly,
    settings_page, update_desktop_settings,
};
use crate::views::settings::shell::PageContent;
use crate::views::settings::{conversation_import, icons};

const RETENTION_OPTIONS: &[(u32, &str)] = &[
    (0, "Never auto-delete"),
    (7, "After 7 days"),
    (30, "After 30 days"),
    (90, "After 90 days"),
];

fn retention_label_for_days(days: u32) -> String {
    RETENTION_OPTIONS
        .iter()
        .find(|(d, _)| *d == days)
        .map(|(_, lbl)| (*lbl).to_string())
        .unwrap_or_else(|| format!("After {days} days"))
}

fn days_for_retention_label(label: &str) -> u32 {
    RETENTION_OPTIONS
        .iter()
        .find(|(_, lbl)| *lbl == label)
        .map(|(d, _)| *d)
        .unwrap_or(30)
}

fn set_retention_days(s: &mut AppState, days: u32) {
    update_desktop_settings(s, |next| {
        next.archived_chats_auto_delete_days = days;
    });
}

/// Applies an auto-delete period, asking first when it would delete chats right away.
pub(super) fn choose_retention_days(s: &mut AppState, days: u32) {
    if s.expired_archived_chat_count(days) > 0 {
        s.settings_ui.chats_confirm_retention_days = Some(days);
    } else {
        set_retention_days(s, days);
    }
}

fn chats_phrase(count: usize) -> String {
    if count == 1 {
        "1 chat".to_owned()
    } else {
        format!("{count} chats")
    }
}

/// Renders the Chats (Archived Conversations & Import) settings page.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    let active_ws_id = s.resolve_management_workspace_id();

    let mut overlays = Vec::new();
    let mut blocks: Vec<El> = Vec::new();

    // 1. Conversation import section
    let import_section = Section::new()
        .title("Import conversations")
        .description("Import transcripts from Codex, Claude Code, or Cowork backups.")
        .child(
            SettingRow::new("Conversation importer")
                .description("Scan local archives, review matching conversations, and skip already-imported threads.")
                .control(
                    secondary_button("Import conversations…")
                        .disabled(active_ws_id.is_none())
                        .on_press(conversation_import::open)
                        .build(k),
                )
                .build(k, t),
        )
        .build(k, t);
    blocks.push(import_section);

    // 2. Retention policy section
    let retention_days = s.desktop_settings.archived_chats_auto_delete_days;
    let retention_labels: Vec<&str> = RETENTION_OPTIONS.iter().map(|(_, lbl)| *lbl).collect();
    let current_retention = retention_label_for_days(retention_days);
    let select_open = s.settings_ui.open_select_key.as_deref() == Some("chats-retention-select");

    let retention_select = filled_select(
        s,
        Select::new("chats-retention-select", &retention_labels)
            .label("Auto-delete archived chats")
            .width(210.0)
            .current(Some(current_retention.as_str()))
            .open(select_open)
            .on_toggle(|s: &mut AppState| {
                let open =
                    s.settings_ui.open_select_key.as_deref() == Some("chats-retention-select");
                s.settings_ui.open_select_key = if open {
                    None
                } else {
                    Some("chats-retention-select".to_string())
                };
            })
            .on_close(|s: &mut AppState| {
                if s.settings_ui.open_select_key.as_deref() == Some("chats-retention-select") {
                    s.settings_ui.open_select_key = None;
                }
            })
            .on_choose(|s: &mut AppState, chosen, _tx| {
                s.settings_ui.open_select_key = None;
                choose_retention_days(s, days_for_retention_label(chosen));
            }),
        k,
        t,
        &mut overlays,
    );

    let retention_section = Section::new()
        .title("Retention")
        .description("Delete archived chats for good after a chosen period.")
        .child(
            SettingRow::new("Auto-delete archived chats")
                .description(
                    "Permanently deletes archived chats and their transcripts in every workspace once they have been archived this long.",
                )
                .control(retention_select)
                .build(k, t),
        )
        .build(k, t);
    blocks.push(retention_section);

    // 3. Archived chats list section
    let query = s
        .settings_ui
        .chats_search_edit
        .text
        .trim()
        .to_ascii_lowercase();
    let ws_filter = s.settings_ui.chats_workspace_filter.as_deref();

    let mut filtered: Vec<_> = s
        .archived_threads
        .iter()
        .filter(|thread| {
            if let Some(ws) = ws_filter
                && thread.workspace_id != ws
            {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            contains_ascii_ci(&thread.title, &query) || contains_ascii_ci(&thread.id, &query)
        })
        .collect();
    filtered.sort_by_key(|b| std::cmp::Reverse(b.archived_at));

    let refresh_ws = active_ws_id.map(str::to_owned);
    let mut header_actions = Vec::new();
    if let Some(ws_id) = refresh_ws {
        header_actions.push(
            secondary_button("Refresh archived")
                .icon(&icons::REFRESH_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::ListArchivedThreads {
                        workspace_id: ws_id.clone(),
                    }));
                })
                .build(k),
        );
    }

    let search_bar = row()
        .w_full()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(10.0)
        .py(12.0)
        .child(
            el().grow(1.0).min_w(160.0).max_w(320.0).child(
                search_field(
                    &s.settings_ui.chats_search_edit,
                    "Search archived titles...",
                )
                .label("Filter archived chats")
                .on_edit(|s: &mut AppState| &mut s.settings_ui.chats_search_edit)
                .on_clear(|s: &mut AppState, _tx| {
                    s.settings_ui.chats_search_edit = rune::TextEdit::new("");
                })
                .build(k, t),
            ),
        )
        .child(status_badge(
            k,
            t,
            format!("{} archived", filtered.len()),
            Tone::Neutral,
        ));

    let mut archived_section = Section::new()
        .title("Archived chats")
        .description("Restore conversations back to the sidebar or permanently remove them.")
        .child(search_bar);

    if filtered.is_empty() {
        archived_section = archived_section.child(
            EmptyState::new(if query.is_empty() {
                "No archived chats"
            } else {
                "No matching archived chats"
            })
            .icon(&icons::ARCHIVE_RESTORE)
            .subtitle(if query.is_empty() {
                "Archive threads from the chat list to store them cleanly here."
            } else {
                "Try a different search query or clear the workspace filter."
            })
            .build(k, t),
        );
    } else {
        let ws_name_by_id: HashMap<&str, &str> = s
            .workspaces
            .iter()
            .map(|w| {
                let label = if w.one_off_chat {
                    "Chats"
                } else if w.name.trim().is_empty() {
                    w.path.as_str()
                } else {
                    w.name.as_str()
                };
                (w.id.as_str(), label)
            })
            .collect();

        let items: Vec<(String, String, String)> = filtered
            .iter()
            .map(|thread| {
                let ws_name = ws_name_by_id
                    .get(thread.workspace_id.as_str())
                    .copied()
                    .unwrap_or(thread.workspace_id.as_str());
                let title = if thread.title.trim().is_empty() {
                    "Untitled chat".to_string()
                } else {
                    thread.title.trim().to_string()
                };
                let desc = format!(
                    "{ws_name} · Archived {}",
                    format_timestamp_friendly(thread.archived_at)
                );
                (thread.id.clone(), title, desc)
            })
            .collect();

        let count = items.len();
        let list_h = ((count as f32) * 68.0).clamp(96.0, 480.0);
        let rows_rc = Rc::new(items);
        let keys_rc = Rc::clone(&rows_rc);
        let kit_clone = k.clone();
        let tokens = *t;
        let rows_stack = col()
            .key("chats-archived-rows")
            .w_full()
            .growth(s.motion_tokens().growth_spec())
            .virtual_rows(
                count,
                68.0,
                move |_: &AppState, i| {
                    Cow::Owned(
                        keys_rc
                            .get(i)
                            .map(|(id, _, _)| format!("archived-chat-row-{id}"))
                            .unwrap_or_else(|| format!("archived-chat-row-{i}")),
                    )
                },
                move |_: &AppState, i| {
                    let Some((thread_id, title, desc)) = rows_rc.get(i) else {
                        return el().key(format!("archived-chat-row-{i}"));
                    };
                    let restore_id = thread_id.clone();
                    let delete_id = thread_id.clone();
                    let row_el = SettingRow::new(title.as_str())
                        .description(desc.as_str())
                        .control(
                            row()
                                .items_center()
                                .gap(8.0)
                                .child(
                                    secondary_button("Restore")
                                        .icon(&icons::REFRESH_CCW)
                                        .control_size(ControlSize::Small)
                                        .on_press(move |s: &mut AppState| {
                                            s.dispatch(Action::Chat(ChatAction::RestoreThread(
                                                restore_id.clone(),
                                            )));
                                        })
                                        .build(&kit_clone),
                                )
                                .child(
                                    secondary_button("Delete")
                                        .icon(&icons::TRASH)
                                        .control_size(ControlSize::Small)
                                        .on_press(move |s: &mut AppState| {
                                            s.settings_ui.chats_confirm_delete_id =
                                                Some(delete_id.clone());
                                        })
                                        .build(&kit_clone),
                                ),
                        )
                        .build(&kit_clone, &tokens)
                        .key(format!("archived-chat-row-{thread_id}"));
                    if i > 0 {
                        row_el.border_sides([1.0, 0.0, 0.0, 0.0], tokens.border_muted)
                    } else {
                        row_el
                    }
                },
            );
        archived_section = archived_section.child(
            k.scroll_bar(
                col()
                    .key("chats-archived-scroll")
                    .w_full()
                    .h(list_h)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .child(rows_stack),
            )
            .w_full(),
        );
    }
    blocks.push(archived_section.build(k, t));

    conversation_import::render(s, k, t, &mut overlays);

    if let Some(confirm_delete_id) = s.settings_ui.chats_confirm_delete_id.as_deref() {
        let delete_title = s
            .archived_threads
            .iter()
            .find(|t| t.id == confirm_delete_id)
            .map(|t| t.title.as_str())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or("this archived chat");

        confirm_dialog(
            ConfirmDialogSpec {
                key: "chats-confirm-delete-dialog",
                open: true,
                title: "Delete archived chat permanently?",
                description: format!(
                    "Permanently deletes \"{delete_title}\" and its transcript from this workspace. This cannot be undone."
                ),
                confirm_label: "Delete chat",
                danger: true,
            },
            |s| {
                s.settings_ui.chats_confirm_delete_id = None;
            },
            |s| {
                if let Some(thread_id) = s.settings_ui.chats_confirm_delete_id.take() {
                    s.dispatch(Action::Chat(ChatAction::DeleteThread(thread_id)));
                }
            },
            k,
            &mut overlays,
        );
    }

    if let Some(days) = s.settings_ui.chats_confirm_retention_days {
        let count = s.expired_archived_chat_count(days);
        let chats = chats_phrase(count);
        let were = if count == 1 { "was" } else { "were" };
        confirm_dialog(
            ConfirmDialogSpec {
                key: "chats-confirm-retention-dialog",
                open: true,
                title: "Delete older archived chats?",
                description: format!(
                    "{chats} {were} archived more than {days} days ago and will be permanently deleted with their transcripts. Chats you archive later are deleted {days} days after that. This cannot be undone."
                ),
                confirm_label: "Delete and turn on",
                danger: true,
            },
            |s| {
                s.settings_ui.chats_confirm_retention_days = None;
            },
            |s| {
                if let Some(days) = s.settings_ui.chats_confirm_retention_days.take() {
                    set_retention_days(s, days);
                }
            },
            k,
            &mut overlays,
        );
    }

    PageContent::simple(settings_page(blocks))
        .with_header_actions(header_actions)
        .with_overlays(overlays)
}
