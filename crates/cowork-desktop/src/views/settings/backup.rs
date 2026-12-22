//! Backups & Checkpoints settings page (`apps/desktop/src/ui/settings/pages/BackupPage.tsx`).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use rune::{El, ScrollSpec, TextEdit, col, el, icon, row, text};
use rune_kit::Kit;
use serde_json::json;

use crate::actions::{Action, SettingsAction};
use crate::state::{AppState, BackupCheckpointSummary, BackupSummary};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    EmptyState, SettingRow, Tone, content_card, primary_button, search_field, secondary_button,
    settings_switch, status_badge,
};
use crate::views::settings::icons;
use crate::views::settings::primitives::{
    ConfirmDialogSpec, Section, confirm_dialog, contains_ascii_ci, find_management_target,
    format_byte_size, format_timestamp_friendly, management_targets, settings_page, stat_tile,
};
use crate::views::settings::shell::PageContent;

const MAX_ISO_TS_CACHE: usize = 512;

thread_local! {
    static ISO_TS_CACHE: RefCell<HashMap<String, Option<i64>>> = RefCell::new(HashMap::new());
}

#[derive(Clone, Debug)]
struct BackupRowItem {
    selection_id: String,
    session_id: String,
    checkpoint_id: Option<String>,
    checkpoint_index: usize,
    label: String,
    session_title: String,
    trigger: Option<String>,
    created_at: i64,
    size_bytes: u64,
}

fn split_backup_id(backup_id: &str) -> (&str, Option<&str>) {
    match backup_id.split_once("::") {
        Some((session_id, checkpoint_id)) => (session_id, Some(checkpoint_id)),
        None => (backup_id, None),
    }
}

fn parse_iso_timestamp_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    ISO_TS_CACHE.with(|slot| {
        let mut cache = slot.borrow_mut();
        if let Some(&cached) = cache.get(trimmed) {
            return cached;
        }
        let parsed = chrono::DateTime::parse_from_rfc3339(trimmed)
            .ok()
            .map(|dt| dt.timestamp_millis());
        if cache.len() >= MAX_ISO_TS_CACHE {
            cache.clear();
        }
        cache.insert(trimmed.to_string(), parsed);
        parsed
    })
}

fn checkpoint_row(
    session_id: &str,
    session_title: &str,
    fallback_created_at: i64,
    cp: &BackupCheckpointSummary,
) -> BackupRowItem {
    let cp_label = if cp.index > 0 {
        format!("{session_title} · Checkpoint #{}", cp.index)
    } else {
        format!("{session_title} · {}", cp.id)
    };
    let trigger = (!cp.trigger.trim().is_empty()).then(|| cp.trigger.trim().to_string());
    BackupRowItem {
        selection_id: format!("{session_id}::{}", cp.id),
        session_id: session_id.to_string(),
        checkpoint_id: Some(cp.id.clone()),
        checkpoint_index: cp.index,
        label: cp_label,
        session_title: session_title.to_string(),
        trigger,
        created_at: parse_iso_timestamp_ms(&cp.created_at).unwrap_or(fallback_created_at),
        size_bytes: cp.patch_bytes,
    }
}

fn collect_backup_rows(backups: &[BackupSummary]) -> Vec<BackupRowItem> {
    let mut rows = Vec::new();
    for entry in backups {
        let session_id = if entry.target_session_id.trim().is_empty() {
            split_backup_id(&entry.id).0
        } else {
            entry.target_session_id.as_str()
        };
        let session_title = entry
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let lbl = entry.label.trim();
                (!lbl.is_empty()).then_some(lbl)
            })
            .unwrap_or(session_id);

        if entry.checkpoints.is_empty() {
            let (_, cp_opt) = split_backup_id(&entry.id);
            rows.push(BackupRowItem {
                selection_id: entry.id.clone(),
                session_id: session_id.to_string(),
                checkpoint_id: cp_opt.map(str::to_string),
                checkpoint_index: 0,
                label: session_title.to_string(),
                session_title: session_title.to_string(),
                trigger: None,
                created_at: entry.created_at,
                size_bytes: entry.original_snapshot_bytes.unwrap_or(entry.size_bytes),
            });
        } else {
            for cp in &entry.checkpoints {
                rows.push(checkpoint_row(
                    session_id,
                    session_title,
                    entry.created_at,
                    cp,
                ));
            }
            rows.push(BackupRowItem {
                selection_id: session_id.to_string(),
                session_id: session_id.to_string(),
                checkpoint_id: None,
                checkpoint_index: 0,
                label: format!("{session_title} · Original snapshot"),
                session_title: session_title.to_string(),
                trigger: Some("original".to_string()),
                created_at: entry.created_at,
                size_bytes: entry.original_snapshot_bytes.unwrap_or(entry.size_bytes),
            });
        }
    }
    rows.sort_by_key(|row| {
        std::cmp::Reverse((
            row.created_at,
            row.checkpoint_id.is_some(),
            row.checkpoint_index,
        ))
    });
    rows
}

fn backup_list_item(
    entry: &BackupRowItem,
    entry_index: usize,
    selection_ids: &Rc<Vec<String>>,
    selected: bool,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let id_for_press = entry.selection_id.clone();
    let ids_for_keys = Rc::clone(selection_ids);
    let label = if entry.label.trim().is_empty() {
        entry.selection_id.as_str()
    } else {
        entry.label.trim()
    };

    let mut meta_row = row().w_full().justify_between().items_center().gap(6.0);
    meta_row = meta_row.child(
        text(format_timestamp_friendly(entry.created_at))
            .font(t.body)
            .color(t.text_muted),
    );
    if let Some(trigger) = &entry.trigger {
        meta_row = meta_row.child(status_badge(
            k,
            t,
            trigger.clone(),
            if entry.checkpoint_id.is_some() {
                Tone::Success
            } else {
                Tone::Neutral
            },
        ));
    }

    let item = col()
        .key(format!("backup-item-{}", entry.selection_id))
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(4.0)
        .radius(layout::RADIUS_MD)
        .fill(if selected {
            t.nav_selected
        } else {
            rune::Color::TRANSPARENT
        })
        .hover(if selected {
            t.nav_selected_hover
        } else {
            t.hover
        })
        .focusable(true)
        .press_on_return()
        .on_press(move |s: &mut AppState| {
            s.settings_ui.backup_selected_id = Some(id_for_press.clone());
        })
        .on_key(move |s: &mut AppState, ev, tx| {
            if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt || ev.mods.logo {
                return false;
            }
            let last_index = ids_for_keys.len().saturating_sub(1);
            let next_index = match &ev.key {
                rune::Key::Up => entry_index.saturating_sub(1),
                rune::Key::Down => (entry_index + 1).min(last_index),
                rune::Key::Home => 0,
                rune::Key::End => last_index,
                _ => return false,
            };
            if next_index == entry_index {
                return true;
            }
            let Some(next_id) = ids_for_keys.get(next_index).cloned() else {
                return false;
            };
            let next_key = format!("backup-item-{next_id}");
            s.settings_ui.backup_selected_id = Some(next_id);
            tx.focus(next_key.clone(), true);
            tx.scroll_into_view_in("backup-snapshots-scroll", next_key);
            true
        })
        .child(
            row()
                .w_full()
                .justify_between()
                .items_center()
                .gap(8.0)
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::ARCHIVE_RESTORE, 14.0).color(t.text_base))
                        .child(
                            text(label)
                                .font(t.body)
                                .color(t.text_base)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        ),
                )
                .child(
                    text(format_byte_size(entry.size_bytes))
                        .font(t.body)
                        .color(t.text_muted),
                ),
        )
        .child(meta_row);

    k.interactive_with(item, t.hover, t.pressed)
}

/// Renders the Backups settings page.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    let targets = management_targets(s);
    let active_target = find_management_target(s, &targets, s.resolve_management_workspace_id());

    let compact = s.shell_ui.layout_width() < crate::views::shell::helpers::COMPACT_BREAKPOINT;
    let backups_enabled = active_target.is_some_and(|target| {
        s.workspaces
            .iter()
            .any(|w| w.id == target.id && w.default_backups_enabled)
    });
    let mut header_actions: Vec<El> = Vec::new();
    if let Some(target) = active_target.filter(|_| backups_enabled) {
        let ws_refresh = target.id.clone();
        header_actions.push(
            secondary_button("Refresh backups")
                .icon(&icons::REFRESH_CCW)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::ListBackups {
                        workspace_id: ws_refresh.clone(),
                    }));
                })
                .build(k),
        );
    }

    let mut blocks: Vec<El> = Vec::new();

    if let Some(target) = active_target {
        let ws_toggle = target.id.clone();
        blocks.push(
            Section::new()
                .title("Workspace backup defaults")
                .description(
                    "Save recovery points before edits and enable manual checkpoints, inspection, and restore.",
                )
                .child(
                    SettingRow::new(format!("Automatic backups for {}", target.label))
                        .description(target.path.clone())
                        .control(
                            settings_switch(backups_enabled, "Enable automatic backups")
                                .on_toggle(move |s: &mut AppState| {
                                    s.dispatch(Action::Settings(
                                        SettingsAction::UpdateWorkspaceDefaults {
                                            workspace_id: ws_toggle.clone(),
                                            defaults: json!({
                                                "defaultBackupsEnabled": !backups_enabled
                                            }),
                                        },
                                    ));
                                })
                                .build(k),
                        )
                        .build(k, t),
                )
                .build(k, t),
        );
    }

    let filter = s
        .settings_ui
        .backup_file_query_edit
        .text
        .trim()
        .to_ascii_lowercase();
    let target_backups = active_target
        .filter(|_| backups_enabled)
        .map(|target| s.backups_for_workspace(&target.id))
        .unwrap_or(&[]);
    let visible_backups: Vec<BackupRowItem> = collect_backup_rows(target_backups)
        .into_iter()
        .filter(|b| {
            filter.is_empty()
                || contains_ascii_ci(&b.label, &filter)
                || contains_ascii_ci(&b.selection_id, &filter)
                || contains_ascii_ci(&b.session_id, &filter)
                || contains_ascii_ci(&b.session_title, &filter)
                || b.checkpoint_id
                    .as_deref()
                    .is_some_and(|cp| contains_ascii_ci(cp, &filter))
                || b.trigger
                    .as_deref()
                    .is_some_and(|tr| contains_ascii_ci(tr, &filter))
        })
        .collect();

    let selected_backup_id = s
        .settings_ui
        .backup_selected_id
        .as_deref()
        .and_then(|sel| {
            visible_backups
                .iter()
                .find(|b| b.selection_id == sel)
                .map(|b| b.selection_id.clone())
        })
        .or_else(|| visible_backups.first().map(|b| b.selection_id.clone()));
    let selected_backup = selected_backup_id
        .as_deref()
        .and_then(|sel| visible_backups.iter().find(|b| b.selection_id == sel))
        .cloned();

    if let Some(target) = active_target {
        // A checkpoint belongs to the session on display. The active thread is
        // only a fallback for a workspace that has no saved history yet.
        let session_id = selected_backup
            .as_ref()
            .map(|snapshot| snapshot.session_id.clone())
            .or_else(|| {
                if !target_backups.is_empty() || !backups_enabled {
                    return None;
                }
                s.active_thread()
                    .into_iter()
                    .chain(s.threads.iter())
                    .find(|thread| thread.workspace_id == target.id && !thread.archived)
                    .map(|thread| thread.session_id.as_ref().unwrap_or(&thread.id).clone())
            });
        if let Some(session_id) = session_id {
            let ws_create = target.id.clone();
            header_actions.push(
                primary_button("Create checkpoint")
                    .icon(&icons::SAVE)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Settings(SettingsAction::CreateBackup {
                            workspace_id: ws_create.clone(),
                            target_session_id: session_id.clone(),
                        }));
                    })
                    .build(k)
                    .key("backup-create-btn"),
            );
        }
    }
    let mut rail = if compact {
        col().w_full()
    } else {
        col().w(290.0).min_w(260.0)
    }
    .gap(10.0)
    .px(12.0)
    .py(12.0)
    .border_sides([0.0, 1.0, 0.0, 0.0], t.border_muted)
    .child(
        row()
            .w_full()
            .justify_between()
            .items_center()
            .child(text("Snapshots").font(t.ui_small).color(t.text_muted))
            .child(status_badge(
                k,
                t,
                format!("{}", visible_backups.len()),
                Tone::Neutral,
            )),
    )
    .child(
        search_field(&s.settings_ui.backup_file_query_edit, "Search snapshots...")
            .label("Filter snapshots")
            .on_edit(|s: &mut AppState| &mut s.settings_ui.backup_file_query_edit)
            .on_clear(|s: &mut AppState, _tx| {
                s.settings_ui.backup_file_query_edit = TextEdit::new("");
            })
            .build(k, t),
    );

    if visible_backups.is_empty() {
        rail = rail.child(
            text("No snapshots loaded.")
                .font(t.body)
                .color(t.text_muted)
                .wrap(),
        );
    } else {
        let count = visible_backups.len();
        let list_h = ((count as f32) * 74.0).clamp(160.0, 460.0);
        let rows_rc = Rc::new(visible_backups);
        let keys_rc = Rc::clone(&rows_rc);
        let selection_ids = Rc::new(
            rows_rc
                .iter()
                .map(|entry| entry.selection_id.clone())
                .collect::<Vec<_>>(),
        );
        let selected_for_rows = selected_backup_id.clone();
        let kit_clone = k.clone();
        let tokens = *t;
        let list_stack = col()
            .key("backup-snapshots-rows")
            .w_full()
            .gap(8.0)
            .growth(s.motion_tokens().growth_spec())
            .virtual_rows(
                count,
                68.0,
                move |_: &AppState, i| {
                    Cow::Owned(
                        keys_rc
                            .get(i)
                            .map(|item| format!("backup-item-{}", item.selection_id))
                            .unwrap_or_else(|| format!("backup-item-{i}")),
                    )
                },
                move |_: &AppState, i| {
                    let Some(entry) = rows_rc.get(i) else {
                        return el().key(format!("backup-item-{i}"));
                    };
                    let is_selected =
                        selected_for_rows.as_deref() == Some(entry.selection_id.as_str());
                    backup_list_item(entry, i, &selection_ids, is_selected, &kit_clone, &tokens)
                },
            );
        rail = rail.child(
            k.scroll_bar(
                col()
                    .key("backup-snapshots-scroll")
                    .w_full()
                    .h(list_h)
                    .min_h(0.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .child(list_stack),
            )
            .w_full(),
        );
    }

    let detail_pane = match (active_target, selected_backup.as_ref()) {
        (_, None) => col().grow(1.0).px(20.0).py(20.0).child(
            EmptyState::new("No backups available")
                .icon(&icons::ARCHIVE_RESTORE)
                .subtitle(if !filter.is_empty() {
                    "No snapshots match this search."
                } else if !backups_enabled {
                    "Enable workspace backups to start saving recovery points."
                } else {
                    "Your first checkpoint will appear here."
                })
                .build(k, t),
        ),
        (target_opt, Some(snapshot)) => {
            let title = if snapshot.label.trim().is_empty() {
                snapshot.selection_id.as_str()
            } else {
                snapshot.label.trim()
            };
            let session_id = snapshot.session_id.as_str();
            let checkpoint_opt = snapshot.checkpoint_id.as_deref();
            let backup_id_for_delete = snapshot.selection_id.clone();

            let mut actions = row().w_full().min_w(0.0).gap(8.0).flex_wrap();
            if let Some(target) = target_opt {
                if let Some(cp_id) = checkpoint_opt {
                    let ws_inspect = target.id.clone();
                    let sid = session_id.to_string();
                    let cp = cp_id.to_string();
                    actions = actions.child(
                        secondary_button("Inspect delta")
                            .on_press(move |s: &mut AppState| {
                                s.dispatch(Action::Settings(SettingsAction::InspectBackup {
                                    workspace_id: ws_inspect.clone(),
                                    target_session_id: sid.clone(),
                                    checkpoint_id: cp.clone(),
                                }));
                            })
                            .build(k)
                            .key("backup-inspect-btn"),
                    );
                }

                let ws_restore_btn = target.id.clone();
                let backup_id_for_restore = snapshot.selection_id.clone();
                actions = actions.child(
                    secondary_button(if checkpoint_opt.is_some() {
                        "Restore checkpoint"
                    } else {
                        "Restore backup"
                    })
                    .icon(&icons::REFRESH_CCW)
                    .on_press(move |s: &mut AppState| {
                        s.settings_ui.backup_restore_confirm_id =
                            Some((ws_restore_btn.clone(), backup_id_for_restore.clone()));
                    })
                    .build(k)
                    .key("backup-restore-btn"),
                );

                actions = actions.child(
                    secondary_button(if checkpoint_opt.is_some() {
                        "Delete snapshot"
                    } else {
                        "Delete backup"
                    })
                    .icon(&icons::TRASH)
                    .on_press(move |s: &mut AppState| {
                        s.settings_ui.backup_delete_confirm_id = Some(backup_id_for_delete.clone());
                    })
                    .build(k)
                    .key("backup-delete-btn"),
                );
            }

            let mut detail_col = col()
                .grow(1.0)
                .min_w(0.0)
                .px(20.0)
                .py(20.0)
                .gap(16.0)
                .child(
                    col()
                        .w_full()
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            text(if checkpoint_opt.is_some() {
                                "Selected checkpoint"
                            } else {
                                "Selected backup"
                            })
                            .font(t.ui_small)
                            .color(t.text_muted),
                        )
                        .child(
                            text(title)
                                .font(t.title)
                                .color(t.text_base)
                                .w_full()
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(
                            text(format!("Snapshot ID: {}", snapshot.selection_id))
                                .font(t.code)
                                .color(t.text_muted)
                                .w_full()
                                .min_w(0.0)
                                .wrap(),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .child(stat_tile(
                            "Created",
                            format_timestamp_friendly(snapshot.created_at),
                            None,
                            k,
                            t,
                        ))
                        .child(stat_tile(
                            "Storage",
                            format_byte_size(snapshot.size_bytes),
                            None,
                            k,
                            t,
                        )),
                )
                .child(actions);

            if let Some(cp_id) = checkpoint_opt
                && let Some(delta) =
                    active_target.and_then(|target| s.backup_delta_for_workspace(&target.id))
                && delta.target_session_id == session_id
                && delta.checkpoint_id == cp_id
            {
                let mut delta_box = col()
                    .key("backup-delta-summary")
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .gap(6.0)
                    .radius(layout::RADIUS_MD)
                    .fill(t.fill_soft)
                    .child(
                        text(format!(
                            "Delta: +{} added · ~{} modified · -{} deleted",
                            delta.added, delta.modified, delta.deleted
                        ))
                        .font(t.ui_small)
                        .color(t.text_base),
                    );
                let mut files = col()
                    .w_full()
                    .min_w(0.)
                    .gap(6.)
                    .max_h(240.)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    });
                for file in &delta.files {
                    files = files.child(
                        text(format!("{}  {}", file.change, file.path))
                            .font(t.code)
                            .color(t.text_muted)
                            .w_full()
                            .min_w(0.0)
                            .wrap_anywhere(),
                    );
                }
                if !delta.files.is_empty() {
                    delta_box = delta_box.child(k.scroll_bar(files));
                }
                if delta.truncated {
                    delta_box = delta_box.child(
                        text("Showing the first changes returned by the workspace.")
                            .font(t.ui_small)
                            .color(t.text_muted)
                            .wrap(),
                    );
                }
                detail_col = detail_col.child(delta_box);
            }

            detail_col.child(
                text("Restoring overwrites modified workspace files with this snapshot while recording a safety checkpoint.")
                    .font(t.body)
                    .color(t.text_muted)
                    .wrap(),
            )
        }
    };

    let split = if compact { col() } else { row() };
    let split_card = content_card(
        t,
        split
            .w_full()
            .items_stretch()
            .child(rail)
            .child(detail_pane),
    );
    blocks.push(split_card);

    let mut overlays = Vec::new();
    if let Some(target) = active_target
        && let Some((pinned_ws, pinned_id)) = s.settings_ui.backup_restore_confirm_id.as_ref()
        && pinned_ws == &target.id
    {
        let ws_restore = pinned_ws.clone();
        let backup_id_restore = pinned_id.clone();
        confirm_dialog(
            ConfirmDialogSpec {
                key: "backup-restore-confirm",
                open: true,
                title: "Restore workspace from backup?",
                description: format!(
                    "Overwrites modified files in {} using snapshot {}. A safety checkpoint is created first.",
                    target.label, pinned_id
                ),
                confirm_label: "Restore backup",
                danger: true,
            },
            |s| {
                s.settings_ui.backup_restore_confirm_id = None;
            },
            move |s| {
                let matches_active = {
                    let targets = management_targets(s);
                    find_management_target(s, &targets, s.resolve_management_workspace_id())
                        .is_some_and(|t| t.id == ws_restore)
                };
                if !matches_active {
                    return;
                }
                let Some((ws_id, backup_id)) = s
                    .settings_ui
                    .backup_restore_confirm_id
                    .take_if(|(w, b)| w == &ws_restore && b == &backup_id_restore)
                else {
                    return;
                };
                let (session_id, cp_opt) = split_backup_id(&backup_id);
                if let Some(cp_id) = cp_opt {
                    s.dispatch(Action::Settings(SettingsAction::RestoreBackupCheckpoint {
                        workspace_id: ws_id,
                        target_session_id: session_id.to_string(),
                        checkpoint_id: Some(cp_id.to_string()),
                    }));
                } else {
                    s.dispatch(Action::Settings(SettingsAction::RestoreBackup {
                        workspace_id: ws_id,
                        backup_id,
                    }));
                }
            },
            k,
            &mut overlays,
        );
    }

    if let Some(target) = active_target
        && selected_backup.is_some()
        && let Some(del_id) = s.settings_ui.backup_delete_confirm_id.as_deref()
    {
        let ws_del = target.id.clone();
        let is_cp_delete = split_backup_id(del_id).1.is_some();
        confirm_dialog(
            ConfirmDialogSpec {
                key: "backup-delete-confirm",
                open: true,
                title: if is_cp_delete {
                    "Delete backup checkpoint?"
                } else {
                    "Delete backup entry?"
                },
                description: if is_cp_delete {
                    format!("Permanently removes checkpoint {del_id} from backup storage.")
                } else {
                    format!(
                        "Permanently removes backup {del_id} and its checkpoints from backup storage."
                    )
                },
                confirm_label: if is_cp_delete {
                    "Delete checkpoint"
                } else {
                    "Delete backup"
                },
                danger: true,
            },
            |s| {
                s.settings_ui.backup_delete_confirm_id = None;
            },
            move |s| {
                if let Some(id) = s.settings_ui.backup_delete_confirm_id.take() {
                    let (session_id, cp_opt) = split_backup_id(&id);
                    if let Some(cp_id) = cp_opt {
                        s.dispatch(Action::Settings(SettingsAction::DeleteBackup {
                            workspace_id: ws_del.clone(),
                            target_session_id: session_id.to_string(),
                            checkpoint_id: cp_id.to_string(),
                        }));
                    } else {
                        s.dispatch(Action::Settings(SettingsAction::DeleteBackupEntry {
                            workspace_id: ws_del.clone(),
                            target_session_id: session_id.to_string(),
                        }));
                    }
                }
            },
            k,
            &mut overlays,
        );
    }

    let body = k.scroll_bar(
        col()
            .key("backup-settings-scroll")
            .grow(1.0)
            .min_h(0.0)
            .min_w(0.0)
            .w_full()
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .scroll_edge_fade(12.0)
            .child(settings_page(blocks)),
    );

    PageContent::simple(body)
        .with_header_actions(header_actions)
        .with_overlays(overlays)
}
