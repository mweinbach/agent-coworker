//! Top-level shell overlays: Toast stack (with OperationFeedback inline claim
//! suppression), Sidebar search overlay, Delete confirmation, Workflow run detail,
//! External URL modal, Confirm Dialog, LM Studio prompt, and Onboarding.

use std::collections::HashMap;

use cowork_protocol::CreationRepairAction;
use rune::{El, Icon, ScrollSpec, col, el, icon, row, spacer, text};
use rune_kit::{ControlSize, Dialog, Kit, TextInput, Toast, ToastRegion};

use crate::actions::{Action, ChatAction, NativeAction, NavAction, ShellAction};
use crate::router::SettingsPageId;
use crate::state::{
    AppState, ConfirmDialogRequest, NotificationTone, WindowMode, WorkflowRunView, dismiss_toast,
};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    EmptyState, FilledInput, MenuRow, Tone, Trailing, danger_button, ghost_button, hairline,
    menu_section_label, primary_button, secondary_button,
};
use crate::views::chat::components::{status_badge_for, status_presentation};

pub(crate) use super::onboarding::is_onboarding_visible;
use super::{helpers, icons, onboarding, palette};

pub(crate) struct SearchOverlayItem {
    pub(crate) key: String,
    pub(crate) section: &'static str,
    pub(crate) title: String,
    pub(crate) subtitle: String,
    pub(crate) icon_glyph: &'static Icon,
    pub(crate) status_tone: Option<Tone>,
    pub(crate) action: Action,
}

/// Which shell overlay a headless snapshot forces open: `COWORK_SCENE_SHELL_OVERLAY`
/// (`palette`, `search`, `thread-menu`, `confirm`, `delete`), read only in `scene_mode` so it
/// never affects a real window. Lets `--snap` render surfaces that otherwise need a pointer or
/// a shortcut.
pub(crate) fn scene_shell_overlay(s: &AppState) -> Option<String> {
    if !s.scene_mode {
        return None;
    }
    std::env::var("COWORK_SCENE_SHELL_OVERLAY")
        .ok()
        .map(|v| v.trim().to_ascii_lowercase())
}

/// Collect all shell-managed overlays plus subview overlays for `rune_kit::root`.
pub fn build_overlays(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    mut subview_overlays: Vec<El>,
) -> Vec<El> {
    let scene = scene_shell_overlay(s);
    let scene = scene.as_deref();
    crate::views::preview::sheet::push_menus(s, k, t, &mut subview_overlays);
    crate::views::preview::office::word::push_overlays(s, k, t, &mut subview_overlays);
    if s.window_mode == WindowMode::Main {
        crate::views::preview::office::push_overlays(s, k, t, &mut subview_overlays);
        palette::push_command_palette(s, k, t, scene == Some("palette"), &mut subview_overlays);
        push_sidebar_search_overlay(s, k, t, scene == Some("search"), &mut subview_overlays);
    }
    match scene {
        Some("confirm") => push_external_url_dialog(
            s.motion_tokens(),
            Some("https://example.com/docs?ref=cowork"),
            k,
            t,
            &mut subview_overlays,
        ),
        Some("delete") => push_scene_delete_dialog(k, t, &mut subview_overlays),
        _ => {}
    }

    if s.window_mode == WindowMode::Main {
        onboarding::push_onboarding_overlays(s, k, t, &mut subview_overlays);
    }

    push_lmstudio_start_modal(s, k, t, &mut subview_overlays);
    push_external_url_dialog(
        s.motion_tokens(),
        s.pending_external_url.as_deref(),
        k,
        t,
        &mut subview_overlays,
    );
    push_confirm_dialog(
        s.motion_tokens(),
        s.pending_confirm_dialog.as_ref(),
        k,
        t,
        &mut subview_overlays,
    );
    push_delete_thread_confirm_dialog(s, k, t, &mut subview_overlays);
    push_new_thread_section_dialog(s, k, t, &mut subview_overlays);
    push_trash_entry_confirm_dialog(s, k, t, &mut subview_overlays);
    push_workflow_run_detail_dialog(s, k, t, &mut subview_overlays);

    if let Some(toasts) = build_toast_region(s, k, t) {
        subview_overlays.push(toasts);
    }

    subview_overlays
}

fn is_toast_claimed_inline(s: &AppState, toast_key: &str) -> bool {
    let Some(op) = s.operations_by_key.get(toast_key) else {
        return false;
    };
    op.busy && op.error.is_none()
}

const MAX_VISIBLE_TOASTS: usize = 5;

fn build_toast_region(s: &AppState, k: &Kit, t: &ThemeTokens) -> Option<El> {
    let visible: Vec<_> = s
        .toasts
        .iter()
        .filter(|toast| !is_toast_claimed_inline(s, &toast.key))
        .collect();

    let opening = crate::views::preview::opening::notice(s, k, t);
    if visible.is_empty() && opening.is_none() {
        return None;
    }

    // The newest notices, oldest of them first. Dismissing one brings back an older one.
    let hidden = visible.len().saturating_sub(MAX_VISIBLE_TOASTS);
    let mut region = ToastRegion::new();
    for toast in visible.into_iter().skip(hidden) {
        let key_for_close = toast.key.clone();
        let (glyph, tint) = match toast.tone {
            NotificationTone::Success => (&icons::CHECK_CIRCLE, t.success),
            NotificationTone::Warning => (&icons::ALERT_TRIANGLE, t.warning),
            NotificationTone::Error => (&icons::ALERT_TRIANGLE, t.danger),
            NotificationTone::Info => (&icons::INFO, t.info),
        };
        // Tone shows in the glyph's ink; the card keeps the theme's floating look (no coloured
        // outline).
        let mut built = Toast::new(toast.key.clone(), toast.title.clone())
            .lead(icon(glyph, layout::ICON_SM).color(tint).a11y_hidden())
            .on_close(move |s: &mut AppState| {
                dismiss_toast(s, key_for_close.clone());
            });
        if matches!(
            toast.tone,
            NotificationTone::Error | NotificationTone::Warning
        ) {
            built = built.role("alert").wrap_title(true);
        }
        if let Some(desc) = toast.description.as_deref() {
            built = built.description(desc);
        }
        if let Some(thread_id) = toast.undo_archive_thread_id.clone() {
            built = built.action(k, "Undo", true, move |s: &mut AppState, _tx| {
                s.dispatch(Action::Chat(ChatAction::RestoreThread(thread_id.clone())));
            });
        }
        if let Some(link) = toast.link.as_deref() {
            // The link comes from a server event, so opening it goes through the same
            // destination-domain confirmation as links in chat.
            let (open_link, copy_link) = (link.to_owned(), link.to_owned());
            built = built
                .action(
                    k,
                    "Open sign-in page",
                    true,
                    move |s: &mut AppState, _tx| {
                        s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
                            open_link.clone(),
                        )));
                    },
                )
                .action(k, "Copy link", false, move |s: &mut AppState, _tx| {
                    s.dispatch(Action::Native(NativeAction::CopyText(copy_link.clone())));
                });
        }
        let el_toast = built.build(k);
        region = region.toast(el_toast);
    }
    if let Some(opening) = opening {
        region = region.toast(opening);
    }

    Some(region.build(k))
}

pub(crate) fn extract_external_url_domain(raw_url: &str) -> String {
    match url::Url::parse(raw_url) {
        Ok(parsed) => parsed
            .host_str()
            .filter(|host| !host.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| parsed.scheme().to_owned()),
        Err(_) => "unknown destination".to_owned(),
    }
}

/// Wraps modal content (and optional description) with padding matching `Dialog`'s header
/// so wrapped descriptions and footers never clip or sit flush against modal borders.
pub(crate) fn padded_dialog_body(desc: Option<&str>, content: El, t: &ThemeTokens) -> El {
    let mut wrap = col()
        .w_full()
        .px(layout::SPACE_LG)
        .pb(layout::SPACE_LG)
        .gap(layout::SPACE_MD);
    if let Some(text_str) = desc.filter(|d| !d.trim().is_empty()) {
        wrap = wrap.child(text(text_str).font(t.body).color(t.text_muted).wrap());
    }
    wrap.child(content)
}

/// A filled, borderless well for a path or URL a dialog asks about (the soft ink wash, as base
/// fields use).
fn code_well(t: &ThemeTokens, body: impl Into<String>) -> El {
    el().w_full()
        .px(layout::FIELD_PX)
        .py(layout::SPACE_SM)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .child(text(body.into()).font(t.code).color(t.text_base).wrap())
}

/// An inline error note: danger ink on the danger tone's soft wash, no outline.
fn error_note(k: &Kit, t: &ThemeTokens, body: impl Into<String>) -> El {
    el().w_full()
        .px(layout::FIELD_PX)
        .py(layout::SPACE_SM)
        .radius(layout::RADIUS_MD)
        .fill(Tone::Danger.fill(k, t))
        .child(
            text(body.into())
                .font(t.caption)
                .color(Tone::Danger.ink(t))
                .wrap(),
        )
}

/// The trailing button row of a dialog: actions pushed to the end.
pub(crate) fn dialog_footer(actions: impl IntoIterator<Item = El>) -> El {
    row()
        .w_full()
        .pt(layout::SPACE_XS)
        .gap(layout::SPACE_SM)
        .child(spacer())
        .children(actions)
}

fn push_external_url_dialog(
    motion: crate::motion::MotionTokens,
    url: Option<&str>,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) {
    let Some(url) = url else {
        return;
    };
    let domain = extract_external_url_domain(url);
    let desc = format!("Review the destination domain ({domain}) before opening in your browser.");

    let dialog = Dialog::new("confirm-external-url-dialog", "Open external link?")
        .open(true)
        .width(440.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.dispatch(Action::Shell(ShellAction::DismissExternalUrl));
        })
        .child(padded_dialog_body(
            Some(&desc),
            col()
                .w_full()
                .gap(layout::SPACE_MD)
                .child(code_well(t, url))
                .child(dialog_footer([
                    secondary_button("Cancel")
                        .on_press(|s: &mut AppState| {
                            s.dispatch(Action::Shell(ShellAction::DismissExternalUrl));
                        })
                        .build(k),
                    primary_button("Open link")
                        .icon(&icons::EXTERNAL_LINK)
                        .on_press(|s: &mut AppState| {
                            s.dispatch(Action::Shell(ShellAction::ConfirmExternalUrl));
                        })
                        .build(k),
                ])),
            t,
        ));
    motion.build_dialog(dialog, k, layer);
}

fn push_confirm_dialog(
    motion: crate::motion::MotionTokens,
    pending: Option<&ConfirmDialogRequest>,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
) {
    let Some(pending) = pending else {
        return;
    };
    let confirm_label = if pending.confirm_label.is_empty() {
        "Confirm".to_owned()
    } else {
        pending.confirm_label.clone()
    };
    let cancel_label = if pending.cancel_label.is_empty() {
        "Cancel".to_owned()
    } else {
        pending.cancel_label.clone()
    };

    let id_close = pending.id.clone();
    let id_cancel = pending.id.clone();
    let id_confirm = pending.id.clone();
    let msg = (!pending.message.trim().is_empty()).then_some(pending.message.as_str());

    let dialog = Dialog::new("shell-confirm-dialog", pending.title.clone())
        .open(true)
        .width(420.0)
        .fit()
        .click_outside(true)
        .on_close(move |s: &mut AppState| {
            s.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
                id: id_close.clone(),
                confirmed: false,
            }));
        })
        .child(padded_dialog_body(
            msg,
            dialog_footer([
                secondary_button(cancel_label)
                    .on_press(move |s: &mut AppState| {
                        s.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
                            id: id_cancel.clone(),
                            confirmed: false,
                        }));
                    })
                    .build(k),
                if pending.destructive {
                    danger_button(confirm_label)
                } else {
                    primary_button(confirm_label)
                }
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Shell(ShellAction::ResolveConfirmDialog {
                        id: id_confirm.clone(),
                        confirmed: true,
                    }));
                })
                .build(k),
            ]),
            t,
        ));
    motion.build_dialog(dialog, k, layer);
}

fn push_lmstudio_start_modal(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(modal) = s.lmstudio_start_modal.as_ref() else {
        return;
    };
    let address = modal.base_url.as_deref().filter(|url| !url.is_empty());
    let at = address.map(|url| format!(" at {url}")).unwrap_or_default();
    let desc = if modal.can_auto_start {
        format!("LM Studio is set up, but its server{at} is not running.")
    } else {
        format!(
            "LM Studio’s server{at} is not running, and Cowork can’t start it from here. Open LM Studio, start its server from the Developer tab, then check again."
        )
    };

    let mut body = col().gap(layout::SPACE_MD);
    if let Some(err) = modal.error.as_deref() {
        body = body.child(error_note(k, t, err));
    }

    let ws_for_start = Some(modal.workspace_id.clone());
    let base_url = modal
        .base_url
        .clone()
        .unwrap_or_else(|| "http://127.0.0.1:1234/v1".to_owned());

    body = body.child(
        row()
            .w_full()
            .gap(layout::SPACE_SM)
            .child(
                ghost_button("Provider settings")
                    .control_size(ControlSize::Small)
                    .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                        s.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
                        s.dispatch_tx(
                            Action::Navigate(NavAction::OpenSettingsIntent {
                                page: SettingsPageId::Models,
                                tab: None,
                                section: None,
                                new_provider: false,
                            }),
                            tx,
                        );
                    })
                    .build(k),
            )
            .child(spacer())
            .child(
                secondary_button("Cancel")
                    .on_press(|s: &mut AppState| {
                        s.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
                    })
                    .build(k),
            )
            .child(if !modal.can_auto_start {
                primary_button("Check again")
                    .on_press(|s: &mut AppState| {
                        s.dispatch(Action::Shell(ShellAction::RecheckCreationReadiness));
                    })
                    .build(k)
                    .key("lmstudio-check-again")
            } else {
                primary_button(if modal.starting {
                    "Starting..."
                } else {
                    "Start LM Studio"
                })
                .disabled(modal.starting)
                .on_press(move |s: &mut AppState| {
                    s.dispatch(Action::Shell(ShellAction::RepairCreationReadiness {
                        action: CreationRepairAction::StartLmStudio {
                            base_url: base_url.clone(),
                            can_auto_start: true,
                        },
                        workspace_id: ws_for_start.clone(),
                    }));
                    s.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
                })
                .build(k)
            }),
    );

    let title = if modal.can_auto_start {
        "Start LM Studio server?"
    } else {
        "LM Studio isn’t running"
    };
    let dialog = Dialog::new("lmstudio-start-dialog", title)
        .open(true)
        .width(440.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.dispatch(Action::Shell(ShellAction::DismissLmStudioStartModal));
        })
        .child(padded_dialog_body(Some(&desc), body, t));
    s.motion_tokens().build_dialog(dialog, k, layer);
}

pub(crate) fn collect_search_overlay_items(s: &AppState) -> Vec<SearchOverlayItem> {
    let trimmed = s.shell_ui.search_edit.text.trim();
    let query = if trimmed.is_empty() {
        String::new()
    } else if trimmed.is_ascii() {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_lowercase()
    };
    let ws_filter = s.shell_ui.search_workspace_filter.as_deref();
    let mut items = Vec::new();

    // Index user-visible project names once (O(W)); one-off chat workspaces label as "Chat".
    let ws_names: HashMap<&str, &str> = s
        .workspaces
        .iter()
        .filter(|w| !w.one_off_chat)
        .map(|w| (w.id.as_str(), w.name.as_str()))
        .collect();

    // Filter matching threads BEFORE partial-sorting the top 15 by `updated_at` descending.
    let mut matching_threads: Vec<&crate::state::ThreadRecord> = s
        .threads
        .iter()
        .filter(|th| th.is_standard_chat())
        .filter(|th| ws_filter.is_none_or(|wid| th.effective_project_id() == wid))
        .filter(|th| {
            if query.is_empty() {
                return true;
            }
            let ws_name = ws_names
                .get(th.effective_project_id())
                .copied()
                .unwrap_or("Chat");
            let title = if th.title.trim().is_empty() {
                "New chat"
            } else {
                th.title.as_str()
            };
            helpers::contains_case_insensitive(title, &query)
                || helpers::contains_case_insensitive(ws_name, &query)
                || th
                    .preview
                    .as_deref()
                    .is_some_and(|p| helpers::contains_case_insensitive(p, &query))
        })
        .collect();

    if matching_threads.len() > 15 {
        matching_threads.select_nth_unstable_by(15, |a, b| b.updated_at.cmp(&a.updated_at));
        matching_threads.truncate(15);
    }
    matching_threads.sort_by_key(|b| std::cmp::Reverse(b.updated_at));

    for th in matching_threads {
        let ws_name = ws_names
            .get(th.effective_project_id())
            .copied()
            .unwrap_or("Chat");
        let title = if th.title.trim().is_empty() {
            "New chat".to_owned()
        } else {
            th.title.clone()
        };
        let age = helpers::format_relative_age(th.updated_at, s.now_secs);
        let subtitle = if age.is_empty() {
            ws_name.to_owned()
        } else {
            format!("{ws_name} · {age}")
        };
        items.push(SearchOverlayItem {
            key: format!("sr-th-{}", th.id),
            section: "Chats",
            title,
            subtitle,
            icon_glyph: &icons::MESSAGE,
            status_tone: None,
            action: Action::Navigate(NavAction::OpenThread(th.id.clone())),
        });
    }

    for ws in s
        .workspaces
        .iter()
        .filter(|w| !w.one_off_chat)
        .filter(|w| ws_filter.is_none_or(|wid| wid == w.id))
        .filter(|w| {
            query.is_empty()
                || helpers::contains_case_insensitive(&w.name, &query)
                || helpers::contains_case_insensitive(&w.path, &query)
        })
        .take(8)
    {
        items.push(SearchOverlayItem {
            key: format!("sr-ws-{}", ws.id),
            section: "Projects",
            title: ws.name.clone(),
            subtitle: ws.path.clone(),
            icon_glyph: &icons::FOLDER,
            status_tone: None,
            action: Action::Navigate(NavAction::SelectWorkspace(ws.id.clone())),
        });
    }

    if helpers::tasks_feature_enabled(s) {
        let mut task_count = 0usize;
        for sum in &s.tasks {
            if let Some(wid) = ws_filter
                && sum.workspace_id != wid
            {
                continue;
            }
            let matches = query.is_empty()
                || helpers::contains_case_insensitive(&sum.title, &query)
                || helpers::contains_case_insensitive(&sum.objective, &query)
                || helpers::contains_case_insensitive(&sum.status, &query);
            if !matches {
                continue;
            }
            let ws_name = ws_names
                .get(sum.workspace_id.as_str())
                .copied()
                .unwrap_or("Workspace");
            let status = status_presentation(&sum.status);
            items.push(SearchOverlayItem {
                key: format!("sr-task-{}", sum.id),
                section: "Tasks",
                title: sum.title.clone(),
                subtitle: format!("{ws_name} · {}", status.label),
                icon_glyph: status.icon,
                status_tone: Some(status.tone),
                action: Action::Navigate(NavAction::OpenTask(sum.id.clone())),
            });
            task_count += 1;
            if task_count >= 10 {
                break;
            }
        }
    }

    items.truncate(32);
    items
}

fn push_sidebar_search_overlay(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    force_open: bool,
    overlays: &mut Vec<El>,
) {
    if !s.shell_ui.search_overlay_open && !force_open {
        return;
    }

    let items = collect_search_overlay_items(s);
    let selected_idx = s
        .shell_ui
        .search_selected
        .min(items.len().saturating_sub(1));

    let search_input = TextInput::new(&s.shell_ui.search_edit)
        .placeholder("Search chats, projects, tasks…")
        .label("Search conversations and workspaces")
        .leading_icon(&icons::SEARCH)
        .active_descendant(items.get(selected_idx).map(|item| item.key.clone()))
        .on_edit(|s: &mut AppState| &mut s.shell_ui.search_edit)
        .on_change(|s: &mut AppState, tx| {
            s.shell_ui.search_selected = 0;
            tx.scroll_to_instant("search-overlay-results-scroll", 0.0, 0.0);
        })
        .on_key(|s: &mut AppState, ev, tx| {
            let quick_slot = if !ev.mods.alt && !ev.mods.shift {
                ['1', '2', '3', '4', '5', '6', '7', '8', '9']
                    .into_iter()
                    .position(|digit| ev.is_command(digit))
            } else {
                None
            };
            if let Some(slot) = quick_slot {
                let items = collect_search_overlay_items(s);
                if let Some(item) = items.get(slot) {
                    super::state::close_search(s);
                    s.dispatch_tx(item.action.clone(), tx);
                    return true;
                }
            }
            match ev.key {
                rune::Key::Up | rune::Key::Down => {
                    palette::move_highlight(s, matches!(ev.key, rune::Key::Down), tx);
                    true
                }
                rune::Key::Escape => {
                    super::state::close_search(s);
                    true
                }
                _ => false,
            }
        })
        .on_submit(palette::submit_highlight);
    let search_input = if s.shell_ui.search_edit.text.is_empty() {
        search_input
    } else {
        search_input
            .clear_button()
            .clear_button_label("Clear conversation search")
            .on_action(|s: &mut AppState, tx| {
                s.shell_ui.search_edit = rune::TextEdit::new("");
                s.shell_ui.search_edit.focused = true;
                s.shell_ui.search_selected = 0;
                tx.scroll_to_instant("search-overlay-results-scroll", 0.0, 0.0);
                tx.focus("input", false);
            })
    };
    let search_input = FilledInput::new(search_input, &s.shell_ui.search_edit).build(k, t);

    // Project filters: the active one takes the soft filled look, the rest stay ghost (a
    // neutral selection, never the accent).
    let filter_chip = |label: String, active: bool| {
        if active {
            secondary_button(label)
        } else {
            ghost_button(label)
        }
        .control_size(ControlSize::Small)
    };
    let mut chips = row()
        .key("search-overlay-workspace-filters")
        .w_full()
        .min_w(0.0)
        .scroll_x()
        .px(layout::SPACE_MD)
        .py(layout::SPACE_SM - 2.0)
        .gap(layout::SPACE_XS)
        .center_y()
        .child(
            filter_chip(
                "All projects".to_owned(),
                s.shell_ui.search_workspace_filter.is_none(),
            )
            .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
                s.shell_ui.search_workspace_filter = None;
                s.shell_ui.search_selected = 0;
                tx.scroll_to_instant("search-overlay-results-scroll", 0.0, 0.0);
            })
            .build(k),
        );

    for ws in s.workspaces.iter().filter(|w| !w.one_off_chat).take(5) {
        let wid = ws.id.clone();
        let active = s.shell_ui.search_workspace_filter.as_deref() == Some(ws.id.as_str());
        chips = chips.child(
            filter_chip(ws.name.clone(), active)
                .on_press(move |s: &mut AppState, tx: &mut rune::Tx| {
                    if s.shell_ui.search_workspace_filter.as_deref() == Some(wid.as_str()) {
                        s.shell_ui.search_workspace_filter = None;
                    } else {
                        s.shell_ui.search_workspace_filter = Some(wid.clone());
                    }
                    s.shell_ui.search_selected = 0;
                    tx.scroll_to_instant("search-overlay-results-scroll", 0.0, 0.0);
                })
                .build(k),
        );
    }

    let mut list_children: Vec<El> = Vec::new();
    if items.is_empty() {
        list_children.push(
            EmptyState::new("No chats, projects, or tasks match your search.")
                .icon(&icons::SEARCH)
                .build(k, t),
        );
    } else {
        let mut last_section: Option<&'static str> = None;
        for (idx, item) in items.into_iter().enumerate() {
            if last_section != Some(item.section) {
                last_section = Some(item.section);
                list_children.push(
                    menu_section_label(k, t, item.section).key(format!("sr-sec-{}", item.section)),
                );
            }
            let selected = idx == selected_idx;
            let action = item.action;
            // Task rows keep their status tone on the glyph; the rest use the row's ink.
            let lead = icon(item.icon_glyph, layout::ROW_ICON)
                .color(item.status_tone.map_or(t.text_base, |tone| tone.ink(t)));
            let mut menu_row = MenuRow::new(item.title)
                .leading(lead)
                .sublabel(item.subtitle)
                // The keyboard selection holds the pressed wash, as an open submenu row does.
                .active(selected)
                .on_click_tx(move |s: &mut AppState, tx| {
                    super::state::close_search(s);
                    s.dispatch_tx(action.clone(), tx);
                });
            if idx < 9 {
                menu_row = menu_row.trailing(Trailing::Shortcut(format!("Cmd+{}", idx + 1)));
            }
            list_children.push(menu_row.build(k, t).key(item.key));
        }
    }

    let inner = col()
        .w_full()
        .min_h(0.0)
        .shrink()
        .max_h(518.0)
        .child(el().w_full().padding(layout::SPACE_MD).child(search_input))
        .child(hairline(t))
        .child(chips)
        .child(hairline(t))
        .child(
            k.scroll_bar(
                col()
                    .key("search-overlay-results-scroll")
                    .w_full()
                    .min_h(0.0)
                    .shrink()
                    .max_h(330.0)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .scroll_edge_fade(12.0)
                    .padding(layout::MENU_PADDING)
                    .gap(1.0)
                    .children(list_children),
            ),
        )
        .child(hairline(t))
        .child(
            row()
                .key("search-overlay-footer")
                .w_full()
                .h(layout::PANE_HEADER_HEIGHT)
                .pl(layout::SPACE_LG)
                .pr(layout::SPACE_SM)
                .gap(layout::SPACE_MD)
                .center_y()
                .child(
                    text(if s.shell_ui.layout_width() < helpers::NARROW_BREAKPOINT {
                        "↑↓ navigate · Enter open".into()
                    } else {
                        format!(
                            "↑↓ navigate · Enter open · {} quick jump · Esc close",
                            crate::shortcut_label("Cmd+1-9")
                        )
                    })
                    .shrink()
                    .truncate()
                    .font(t.caption)
                    .color(t.text_faint),
                )
                .child(spacer())
                .child(
                    ghost_button("Close")
                        .control_size(ControlSize::Small)
                        .on_press(|s: &mut AppState| {
                            super::state::close_search(s);
                        })
                        .build(k),
                ),
        );

    palette::push_search_sheet(
        k,
        t,
        s.motion_tokens(),
        "sidebar-search-overlay-backdrop",
        |s: &mut AppState| {
            super::state::close_search(s);
        },
        col()
            .key("sidebar-search-overlay-card")
            .role("dialog")
            .label("Search")
            .max_w(600.0)
            .child(inner),
        overlays,
    );
}

/// Headless snapshots only: the delete-chat confirmation for a sample title, so the dialog
/// footer (secondary + danger buttons) can be rendered.
fn push_scene_delete_dialog(k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let footer = dialog_footer([
        secondary_button("Cancel").build(k),
        danger_button("Delete").build(k),
    ]);
    Dialog::new("delete-thread-dialog", "Delete chat permanently?")
        .open(true)
        .width(420.0)
        .fit()
        .child(padded_dialog_body(
            Some("Delete \"Rune UI parity audit\"? All messages and artifacts in this chat will be removed."),
            footer,
            t,
        ))
        .build(k, layer);
}

fn push_delete_thread_confirm_dialog(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(thread_id) = s.shell_ui.pending_delete_thread_id.as_deref() else {
        return;
    };
    let title = s
        .threads
        .iter()
        .find(|th| th.id == thread_id)
        .map(|th| th.title.as_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or("this conversation");
    let tid_for_confirm = thread_id.to_owned();
    let desc =
        format!("Delete \"{title}\"? All messages and artifacts in this chat will be removed.");

    let footer = dialog_footer([
        secondary_button("Cancel")
            .on_press(|s: &mut AppState| {
                s.shell_ui.pending_delete_thread_id = None;
            })
            .build(k),
        danger_button("Delete")
            .on_press(move |s: &mut AppState| {
                s.shell_ui.pending_delete_thread_id = None;
                s.dispatch(Action::Chat(ChatAction::DeleteThread(
                    tid_for_confirm.clone(),
                )));
            })
            .build(k),
    ]);

    let dialog = Dialog::new("delete-thread-dialog", "Delete chat permanently?")
        .open(true)
        .width(420.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.shell_ui.pending_delete_thread_id = None;
        })
        .child(padded_dialog_body(Some(&desc), footer, t));
    s.motion_tokens().build_dialog(dialog, k, layer);
}

fn push_new_thread_section_dialog(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(thread_id) = s.shell_ui.new_thread_section_thread_id.clone() else {
        return;
    };
    let tid_input = thread_id.clone();
    let tid_create = thread_id.clone();
    let input = FilledInput::new(
        TextInput::new(&s.shell_ui.new_thread_section_edit)
            .placeholder("Section name")
            .label("Section name")
            .on_edit(|s: &mut AppState| &mut s.shell_ui.new_thread_section_edit)
            .on_submit(move |s: &mut AppState, _| {
                let name = s.shell_ui.new_thread_section_edit.text.trim().to_string();
                if name.is_empty() {
                    return;
                }
                s.shell_ui.new_thread_section_thread_id = None;
                s.dispatch(Action::Chat(ChatAction::CreateThreadSection {
                    thread_id: tid_input.clone(),
                    name,
                }));
            }),
        &s.shell_ui.new_thread_section_edit,
    )
    .build(k, t);
    let footer = dialog_footer([
        secondary_button("Cancel")
            .on_press(|s: &mut AppState| {
                s.shell_ui.new_thread_section_thread_id = None;
            })
            .build(k),
        primary_button("Create section")
            .on_press(move |s: &mut AppState| {
                let name = s.shell_ui.new_thread_section_edit.text.trim().to_string();
                if name.is_empty() {
                    return;
                }
                s.shell_ui.new_thread_section_thread_id = None;
                s.dispatch(Action::Chat(ChatAction::CreateThreadSection {
                    thread_id: tid_create.clone(),
                    name,
                }));
            })
            .build(k),
    ]);
    let dialog = Dialog::new("new-thread-section-dialog", "New section")
        .open(true)
        .width(420.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.shell_ui.new_thread_section_thread_id = None;
        })
        .child(padded_dialog_body(
            Some("Group related chats under a section in the sidebar."),
            col()
                .w_full()
                .gap(layout::SPACE_MD)
                .child(input)
                .child(footer),
            t,
        ));
    s.motion_tokens().build_dialog(dialog, k, layer);
}

fn push_trash_entry_confirm_dialog(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(entry) = s.shell_ui.pending_trash_entry.as_ref() else {
        return;
    };
    let Some(full_path) = super::context_sidebar::resolve_explorer_fs_path_checked(
        s,
        &entry.workspace_id,
        &entry.path,
    ) else {
        return;
    };
    let parent_dir =
        super::context_sidebar::explorer_parent_dir(s, &entry.workspace_id, &entry.path);
    let ws_confirm = entry.workspace_id.clone();
    let raw_confirm = entry.path.clone();
    let kind_label = if entry.is_dir { "directory" } else { "file" };
    let desc = format!("Are you sure you want to move this {kind_label} to the trash?");

    let body = col()
        .w_full()
        .gap(layout::SPACE_MD)
        .child(code_well(t, full_path))
        .child(dialog_footer([
            secondary_button("Cancel")
                .on_press(|s: &mut AppState| {
                    s.shell_ui.pending_trash_entry = None;
                })
                .build(k),
            danger_button("Move to Trash")
                .on_press(move |s: &mut AppState| {
                    s.shell_ui.pending_trash_entry = None;
                    let Some(verified_path) =
                        super::context_sidebar::resolve_explorer_fs_path_checked(
                            s,
                            &ws_confirm,
                            &raw_confirm,
                        )
                    else {
                        return;
                    };
                    s.dispatch(Action::Native(NativeAction::TrashPath(verified_path)));
                    s.dispatch(Action::Native(NativeAction::ListWorkspaceFiles {
                        workspace_id: ws_confirm.clone(),
                        dir: parent_dir.clone(),
                    }));
                })
                .build(k)
                .key("trash-entry-confirm-btn"),
        ]));

    let dialog = Dialog::new("trash-entry-dialog", "Move to Trash")
        .open(true)
        .width(440.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.shell_ui.pending_trash_entry = None;
        })
        .child(padded_dialog_body(Some(&desc), body, t));
    s.motion_tokens().build_dialog(dialog, k, layer);
}

fn find_workflow_run<'a>(s: &'a AppState, run_id: &str) -> Option<&'a WorkflowRunView> {
    s.active_task
        .as_ref()
        .and_then(|task| task.runs.iter().find(|r| r.id == run_id))
        .or_else(|| {
            s.thread_runtime_by_id
                .values()
                .flat_map(|rt| rt.workflow_runs.iter())
                .find(|r| r.id == run_id)
        })
        .or_else(|| s.workflow_runs.iter().find(|r| r.id == run_id))
}

fn format_run_duration(started_at_ms: i64, finished_at_ms: Option<i64>) -> Option<String> {
    let fin = finished_at_ms?;
    if fin < started_at_ms || started_at_ms <= 0 {
        return None;
    }
    let secs = (fin - started_at_ms) / 1000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        Some(format!("{}m {}s", secs / 60, secs % 60))
    } else {
        Some(format!("{}h {}m", secs / 3600, (secs % 3600) / 60))
    }
}

fn push_workflow_run_detail_dialog(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    let Some(run_id) = s.shell_ui.selected_workflow_run_id.as_deref() else {
        return;
    };
    let Some(run) = find_workflow_run(s, run_id) else {
        return;
    };
    let started_rel = helpers::format_relative_age(run.started_at, s.now_secs);
    let duration = format_run_duration(run.started_at, run.finished_at);

    let mut meta = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(status_badge_for(k, t, &run.status));
    if !started_rel.is_empty() {
        meta = meta.child(
            text(format!("Started {started_rel} ago"))
                .font(t.caption)
                .color(t.text_muted),
        );
    }
    if let Some(dur) = duration {
        meta = meta.child(text(format!("· {dur}")).font(t.caption).color(t.text_muted));
    }

    let summary_text = run
        .summary
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("No output summary recorded for this workflow run.")
        .to_owned();

    let body = col()
        .w_full()
        .gap(layout::SPACE_MD)
        .child(meta)
        .child(
            text(format!("Run ID: {}", run.id))
                .font(t.code)
                .color(t.text_faint),
        )
        .child(
            col()
                .w_full()
                .max_h(260.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .scroll_edge_fade(12.0)
                .padding(layout::FIELD_PX)
                .radius(layout::RADIUS_MD)
                .fill(t.fill_soft)
                .child(text(summary_text).font(t.body).color(t.text_base).wrap()),
        )
        .child(dialog_footer([secondary_button("Close")
            .on_press(|s: &mut AppState| {
                s.shell_ui.selected_workflow_run_id = None;
            })
            .build(k)]));

    let dialog = Dialog::new("workflow-run-detail-dialog", run.workflow_name.as_str())
        .open(true)
        .width(500.0)
        .fit()
        .click_outside(true)
        .on_close(|s: &mut AppState| {
            s.shell_ui.selected_workflow_run_id = None;
        })
        .child(padded_dialog_body(
            Some("Workflow execution summary and runtime metadata."),
            body,
            t,
        ));
    s.motion_tokens().build_dialog(dialog, k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{Action, NavAction};

    #[test]
    fn onboarding_hidden_in_scene_mode_and_settings() {
        let mut s = AppState::default();
        assert!(is_onboarding_visible(&s));

        s.scene_mode = true;
        assert!(!is_onboarding_visible(&s));
        s.scene_mode = false;

        s.window_mode = crate::state::WindowMode::QuickChat;
        assert!(!is_onboarding_visible(&s));
        s.window_mode = crate::state::WindowMode::Main;

        s.dispatch(Action::Navigate(NavAction::OpenSettings(Some(
            SettingsPageId::Models,
        ))));
        assert!(!is_onboarding_visible(&s));

        s.dispatch(Action::Navigate(NavAction::GoBack));
        assert!(is_onboarding_visible(&s));

        s.onboarding.dismissed = true;
        assert!(!is_onboarding_visible(&s));
    }

    #[test]
    fn external_url_domain_strips_userinfo_query_and_fragment() {
        assert_eq!(
            extract_external_url_domain("https://trusted.com@evil.com/path"),
            "evil.com"
        );
        assert_eq!(
            extract_external_url_domain("https://user:pass@evil.com:8443?next=trusted.com#frag"),
            "evil.com"
        );
        assert_eq!(
            extract_external_url_domain("https://example.org?redirect=evil.com"),
            "example.org"
        );
        assert_eq!(
            extract_external_url_domain("https://example.org#trusted.com"),
            "example.org"
        );
        assert_eq!(
            extract_external_url_domain("mailto:user@example.com"),
            "mailto"
        );
        assert_eq!(
            extract_external_url_domain("not a url"),
            "unknown destination"
        );
    }

    #[test]
    fn search_overlay_collects_and_filters_items() {
        use crate::state::{TaskSummaryView, ThreadRecord, WorkspaceRecord};

        let mut s = AppState::default();
        s.workspaces.push(WorkspaceRecord {
            id: "ws-a".into(),
            name: "Alpha".into(),
            path: "/tmp/alpha".into(),
            ..Default::default()
        });
        s.workspaces.push(WorkspaceRecord {
            id: "ws-b".into(),
            name: "Beta".into(),
            path: "/tmp/beta".into(),
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "th-1".into(),
            workspace_id: "ws-a".into(),
            title: "Fix compiler error".into(),
            updated_at: 200,
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "th-2".into(),
            workspace_id: "ws-b".into(),
            title: "Design landing page".into(),
            updated_at: 100,
            ..Default::default()
        });
        s.tasks.push(TaskSummaryView {
            id: "task-1".into(),
            workspace_id: "ws-a".into(),
            title: "Refactor auth".into(),
            status: "running".into(),
            ..Default::default()
        });

        let initial = collect_search_overlay_items(&s);
        assert!(initial.iter().any(|i| i.key == "sr-th-th-1"));
        assert!(initial.iter().any(|i| i.key == "sr-th-th-2"));
        assert!(!initial.iter().any(|i| i.section == "Tasks"));

        s.feature_flags.insert("tasks".into(), true);
        s.shell_ui.search_workspace_filter = Some("ws-a".into());
        let scoped = collect_search_overlay_items(&s);
        assert!(scoped.iter().any(|i| i.key == "sr-th-th-1"));
        assert!(!scoped.iter().any(|i| i.key == "sr-th-th-2"));
        assert!(scoped.iter().any(|i| i.key == "sr-task-task-1"));

        s.shell_ui.search_edit.text = "auth".into();
        let queried = collect_search_overlay_items(&s);
        assert_eq!(queried.len(), 1);
        assert_eq!(queried[0].key, "sr-task-task-1");
    }

    #[test]
    fn finish_setup_completes_onboarding_and_records_final_step() {
        use rune::{Env, Runtime};

        let mut s = AppState::default();
        s.shell_ui.onboarding_step = 4;
        assert!(is_onboarding_visible(&s));

        let mut rt = Runtime::new(
            s,
            |state: &AppState, cx: &mut rune::Cx<AppState>| {
                let (k, t) = crate::theme::build_kit_with_accent(
                    state.effective_dark(cx.system_dark()),
                    state.desktop_settings.reduced_transparency,
                    state.desktop_settings.high_contrast,
                    state.desktop_settings.accent_palette,
                );
                crate::views::shell::view(state, cx, &k, &t)
            },
            (1280.0, 820.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let (fx, fy) = rt
            .find("onboarding-finish-setup")
            .expect("Finish setup button must render on final onboarding step");
        rt.pointer_move(fx, fy);
        rt.pointer_down(fx, fy);
        rt.pointer_up(fx, fy);
        rt.frame(0.0);

        assert!(rt.state.onboarding.completed);
        assert!(!rt.state.onboarding.dismissed);
        assert!(rt.state.onboarding.completed_steps.contains("step-5"));
        assert!(!is_onboarding_visible(&rt.state));
    }

    #[test]
    fn onboarding_step2_provider_badge_stays_pill_sized() {
        use rune::{Env, Runtime};

        let mut s = AppState::default();
        s.shell_ui.onboarding_step = 2;

        let mut rt = Runtime::new(
            s,
            |state: &AppState, cx: &mut rune::Cx<AppState>| {
                let (k, t) = crate::theme::build_kit_with_accent(
                    state.effective_dark(cx.system_dark()),
                    state.desktop_settings.reduced_transparency,
                    state.desktop_settings.high_contrast,
                    state.desktop_settings.accent_palette,
                );
                crate::views::shell::view(state, cx, &k, &t)
            },
            (1280.0, 820.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let (badge_rect, _) = rt
            .presented("onboarding-provider-badge")
            .expect("provider badge should render on onboarding step 2");
        assert!(
            badge_rect[2] > 0.0 && badge_rect[2] < 280.0,
            "onboarding step 2 provider badge must stay pill-sized rather than stretching full modal width, got w={}",
            badge_rect[2]
        );
    }

    #[test]
    fn trash_confirm_dialog_skips_unresolvable_workspace_or_traversal() {
        let root = std::env::temp_dir().join("cowork-trash-dialog-ws");
        let (k, t) = crate::theme::build_kit_with_accent(
            false,
            false,
            false,
            crate::theme::AccentPalette::default(),
        );
        let mut s = AppState::default();
        s.workspaces.push(crate::state::WorkspaceRecord {
            id: "ws-1".into(),
            name: "Demo".into(),
            path: root.to_string_lossy().into_owned(),
            ..Default::default()
        });

        s.shell_ui.pending_trash_entry = Some(super::super::state::PendingTrashEntry {
            workspace_id: "ws-missing".into(),
            path: "notes.md".into(),
            name: "notes.md".into(),
            is_dir: false,
        });
        let mut layer = Vec::new();
        push_trash_entry_confirm_dialog(&s, &k, &t, &mut layer);
        assert!(layer.is_empty());

        s.shell_ui.pending_trash_entry = Some(super::super::state::PendingTrashEntry {
            workspace_id: "ws-1".into(),
            path: "../outside.md".into(),
            name: "outside.md".into(),
            is_dir: false,
        });
        push_trash_entry_confirm_dialog(&s, &k, &t, &mut layer);
        assert!(layer.is_empty());
    }
}
