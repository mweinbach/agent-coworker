//! Left workspace, thread, task, and chat navigation sidebar.
//!
//! Ported from `apps/desktop/src/ui/Sidebar.tsx`, `src/ui/sidebar/`, and `sidebarHelpers.ts`.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use rune::{Align, El, Side, col, memo, row};
use rune_kit::shell::{RowStatus, Sidebar, SidebarRow};
use rune_kit::{ControlSize, IconButton, IconButtonVariant, Kit, Spinner};

use crate::actions::{Action, ChatAction, NativeAction, NavAction, ShellAction, SidebarSectionKey};
use crate::router::{SettingsPageId, ViewId};
use crate::state::{AppState, ThreadRecord, ThreadSection, WorkspaceRecord};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    MenuRow, NavHeader, NavRow, Trailing, anchored_menu, anchored_submenu, menu_separator,
    nav_empty_hint, nav_footer, nav_kit, push_context_menu_at,
};
use crate::views::shell::helpers::{
    contains_case_insensitive, filtered_threads, pending_input_count, split_workspaces,
    thread_row_status,
};
use crate::views::shell::icons;

const MAX_THREADS_PER_WORKSPACE: usize = 5;
/// Row height for every sidebar row: the shared navigation row metric.
const ROW_H: f32 = layout::NAV_ROW_HEIGHT;
/// Space between sections, so each reads as its own group without dividers.
const SECTION_GAP: f32 = 10.0;
const PROJECT_LABEL_X: f32 = layout::ROW_PX + layout::ROW_ICON + layout::ROW_GAP;
/// X-coordinate of a project folder icon's centre, where the nested tree guide sits.
const PROJECT_GUIDE_X: f32 = layout::ROW_PX + layout::ROW_ICON / 2.0;
/// Left edge of rows nested under a project, so their label lines up with [`PROJECT_LABEL_X`].
const PROJECT_CHILDREN_X: f32 = PROJECT_LABEL_X - layout::ROW_PX;
/// Left padding of a project's header row, so its 24 pt folder button centres its glyph where a
/// [`NavRow`] centres its 18 pt icon.
const PROJECT_HEADER_PL: f32 = layout::ROW_PX + (layout::ROW_ICON - 24.0) / 2.0;

/// Match the geometry and selected fill of [`NavRow`] on rows with drag reorder or inline rename.
fn finish_kit_row(row_el: El, selected: bool, t: &ThemeTokens) -> El {
    crate::views::base::nav_selected_fill(
        row_el
            .pl(layout::ROW_PX)
            .pr(layout::ROW_PX)
            .gap(layout::ROW_GAP),
        selected,
        t,
    )
}

/// Renders the left application sidebar with quick actions and ordered sections.
///
/// Deliberately quiet: rows are a single line of text, chat rows carry no icons, ages or
/// counts, and per-row actions only appear under the pointer. Live state (working, needs input,
/// unread) still shows as a small status mark at the row's end.
pub fn build_sidebar(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) -> El {
    build_sidebar_with_visibility(s, k, t, layer, true)
}

/// Renders the left application sidebar, optionally suppressing animated busy spinners when
/// the pane is collapsing or hidden, and memoizing the subtree against unrelated commits.
pub(crate) fn build_sidebar_with_visibility(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
    allow_spinners: bool,
) -> El {
    // Push any active thread context menu outside `memo` so menu popups stay live even when
    // the sidebar rows themselves are reused from cache.
    push_thread_context_menu(s, k, t, layer);

    if s.shell_ui.renaming_thread_id.is_some() {
        return build_sidebar_inner(s, k, t, allow_spinners).key("sidebar");
    }

    let version = sidebar_version(s, t, allow_spinners);
    memo("sidebar", version, || {
        build_sidebar_inner(s, k, t, allow_spinners)
    })
}

fn hash_string_set(set: &HashSet<String>, h: &mut DefaultHasher) {
    set.len().hash(h);
    if set.is_empty() {
        return;
    }
    let mut xor_acc: u64 = 0;
    let mut sum_acc: u64 = 0;
    for item in set {
        let mut item_h = DefaultHasher::new();
        item.hash(&mut item_h);
        let v = item_h.finish();
        xor_acc ^= v;
        sum_acc = sum_acc.wrapping_add(v);
    }
    (xor_acc, sum_acc).hash(h);
}

fn sidebar_version(s: &AppState, t: &ThemeTokens, allow_spinners: bool) -> u64 {
    let mut h = DefaultHasher::new();
    (
        t.dark,
        s.effective_reduced_transparency(),
        s.effective_high_contrast(),
        std::mem::discriminant(&s.desktop_settings.accent_palette),
        s.desktop_settings.motion_style,
        s.ui_scale.to_bits(),
        s.effective_reduce_motion(),
        allow_spinners,
    )
        .hash(&mut h);

    let route = s.route();
    (
        std::mem::discriminant(&route.view),
        &route.active_thread_id,
        &route.active_task_id,
        &s.active_workspace_id,
    )
        .hash(&mut h);

    (
        &s.sidebar_search,
        s.shell_ui.needs_input_only,
        s.shell_ui.chats_expanded,
        s.shell_ui.sidebar_reorder_rev,
    )
        .hash(&mut h);

    let tasks_enabled = super::helpers::tasks_feature_enabled(s);
    tasks_enabled.hash(&mut h);

    s.desktop_settings.sidebar_section_order.len().hash(&mut h);
    for section_key in &s.desktop_settings.sidebar_section_order {
        (
            section_key,
            s.collapsed_sidebar_sections.contains(section_key),
        )
            .hash(&mut h);
    }

    s.workspace_order.hash(&mut h);
    hash_string_set(&s.collapsed_workspace_ids, &mut h);
    hash_string_set(&s.shell_ui.expanded_thread_workspaces, &mut h);
    hash_string_set(&s.shell_ui.collapsed_thread_sections, &mut h);
    s.thread_sections.len().hash(&mut h);
    for section in &s.thread_sections {
        (&section.id, &section.name, section.position).hash(&mut h);
    }
    if s.workspaces_rev != 0 {
        (1u8, s.workspaces_rev, s.workspaces.len()).hash(&mut h);
    } else {
        (0u8, s.workspaces.len()).hash(&mut h);
        for ws in &s.workspaces {
            (&ws.id, &ws.name, ws.one_off_chat, ws.archived).hash(&mut h);
        }
    }

    if s.threads_rev != 0 {
        (1u8, s.threads_rev, s.threads.len()).hash(&mut h);
        let mut active_count: usize = 0;
        let mut xor_acc: u64 = 0;
        let mut sum_acc: u64 = 0;
        for (tid, rt) in &s.thread_runtime_by_id {
            let status_tag = if !rt.pending_interactions.is_empty() {
                3u8
            } else if rt.streaming || rt.pending_turn_count > 0 || rt.active_turn_id.is_some() {
                2u8
            } else if rt.unread {
                1u8
            } else {
                0u8
            };
            let pending_len = rt.pending_interactions.len();
            if status_tag == 0 && pending_len == 0 {
                continue;
            }
            active_count += 1;
            let mut entry_h = DefaultHasher::new();
            (tid.as_str(), status_tag, pending_len).hash(&mut entry_h);
            let v = entry_h.finish();
            xor_acc ^= v;
            sum_acc = sum_acc.wrapping_add(v);
        }
        (active_count, xor_acc, sum_acc).hash(&mut h);
    } else {
        0u8.hash(&mut h);
        let search_non_empty = !s.sidebar_search.trim().is_empty();
        for tr in &s.threads {
            if !tr.is_standard_chat() {
                continue;
            }
            let (status_tag, pending_len) = match s.thread_runtime_by_id.get(&tr.id) {
                Some(rt) => {
                    let tag = if !rt.pending_interactions.is_empty() {
                        3u8
                    } else if rt.streaming
                        || rt.pending_turn_count > 0
                        || rt.active_turn_id.is_some()
                    {
                        2u8
                    } else if rt.unread {
                        1u8
                    } else {
                        0u8
                    };
                    (tag, rt.pending_interactions.len())
                }
                None => (0u8, 0usize),
            };
            (
                &tr.id,
                &tr.workspace_id,
                &tr.title,
                tr.pinned,
                &tr.project_id,
                &tr.section_id,
                tr.unread,
                tr.updated_at,
                status_tag,
                pending_len,
            )
                .hash(&mut h);
            if search_non_empty {
                tr.preview.hash(&mut h);
            }
        }
    }

    if tasks_enabled {
        s.tasks.len().hash(&mut h);
        for task in &s.tasks {
            (&task.id, &task.title, &task.status).hash(&mut h);
        }
    }

    h.finish()
}

fn build_sidebar_inner(s: &AppState, k: &Kit, t: &ThemeTokens, allow_spinners: bool) -> El {
    let mut sb = Sidebar::new()
        .label("Workspace navigation")
        .inset(4.0)
        .header_gap(1.0)
        .header_padding(0.0, SECTION_GAP)
        .row_gap(1.0);

    // Kit rows (reorder, rename) take base ink at rest, like `NavRow`. Built once
    // per (memoised) sidebar build, not per row.
    let nk = nav_kit(k, t);
    let nk = &nk;

    let pending_count = pending_input_count(s);
    for item in build_header_items(s, k, t, pending_count) {
        sb = sb.header(item);
    }

    let query = s.sidebar_search.as_str();
    let pending_filter = s.shell_ui.needs_input_only && pending_count > 0;
    let threads = filtered_threads(s, query, pending_filter);
    let (projects, one_off_ids, primary_one_off) = split_workspaces(s);
    let active_thread_id = s.route().active_thread_id.as_deref();
    let active_task_id = s.route().active_task_id.as_deref();

    let motion = s.motion_tokens();
    let mut sections_stack = col()
        .key("sidebar-sections-stack")
        .w_full()
        .gap(SECTION_GAP)
        .growth(motion.fold_growth_spec());

    let has_project_chats = threads
        .iter()
        .any(|tr| projects.iter().any(|ws| ws.id == tr.effective_project_id()));

    for &section_key in &s.desktop_settings.sidebar_section_order {
        match section_key {
            SidebarSectionKey::Pinned => {
                if let Some(sec) =
                    build_pinned_section(s, k, nk, t, &threads, active_thread_id, allow_spinners)
                {
                    sections_stack = sections_stack.child(sec);
                }
            }
            SidebarSectionKey::Tasks => {
                if let Some(sec) =
                    build_tasks_section(s, k, nk, t, query, active_task_id, allow_spinners)
                {
                    sections_stack = sections_stack.child(sec);
                }
            }
            SidebarSectionKey::Chats => {
                if let Some(sec) = build_chats_section(
                    s,
                    k,
                    nk,
                    t,
                    &threads,
                    &one_off_ids,
                    primary_one_off,
                    has_project_chats,
                    pending_filter,
                    active_thread_id,
                    allow_spinners,
                ) {
                    sections_stack = sections_stack.child(sec);
                }
            }
            SidebarSectionKey::Workspaces => {
                sections_stack = sections_stack.child(build_workspaces_section(
                    s,
                    k,
                    nk,
                    t,
                    &projects,
                    &threads,
                    active_thread_id,
                    allow_spinners,
                ));
            }
        }
    }
    sb = sb.child(sections_stack);

    let settings_selected = s.route().view == ViewId::Settings;
    let settings_row = NavRow::new("Settings")
        .icon(&icons::SETTINGS)
        .selected(settings_selected)
        .on_click_tx(|s: &mut AppState, tx| {
            s.dispatch_tx(Action::Navigate(NavAction::OpenSettings(None)), tx);
        })
        .build(k, t)
        .key("sidebar-settings");
    // The footer bar's hairline runs the sidebar's width; its row lines up with the rows above
    // (the sidebar already insets its footer).
    let footer = nav_footer(t, settings_row)
        .key("sidebar-footer-actions")
        .px(0.0)
        .pt(layout::SPACE_XS)
        .pb(0.0);

    sb.footer(footer)
        .build(k)
        .transition(rune::Transition::none())
}

fn build_header_items(s: &AppState, k: &Kit, t: &ThemeTokens, pending: usize) -> Vec<El> {
    let new_chat = NavRow::new("New chat")
        .icon(&icons::PLUS)
        .selected(
            s.route().active_thread_id.is_none()
                && s.active_workspace().is_none_or(|ws| ws.one_off_chat),
        )
        .trailing(Trailing::Shortcut("Cmd+N".into()))
        .on_click_tx(|s: &mut AppState, tx| {
            let ws = s.active_workspace_id.clone();
            s.dispatch_tx(
                Action::Navigate(NavAction::OpenNewChat { workspace_id: ws }),
                tx,
            );
        })
        .build(k, t)
        .key("sidebar-new-chat");

    let search = NavRow::new("Search")
        .icon(&icons::SEARCH)
        .on_click_tx(|s: &mut AppState, tx| {
            super::palette::open_command_palette(s);
            tx.settle();
        })
        .build(k, t)
        .key("sidebar-command-palette");

    let mut items = vec![new_chat, search];

    if pending > 0 {
        let filtering = s.shell_ui.needs_input_only;
        items.push(
            NavRow::new(if filtering {
                "Showing needs input"
            } else {
                "Needs input"
            })
            .icon(&icons::ALERT_TRIANGLE)
            .selected(filtering)
            .trailing(Trailing::Detail(pending.to_string()))
            .trailing(Trailing::Dot(t.warning))
            .help("Needs attention")
            .on_click(|s: &mut AppState| {
                s.shell_ui.needs_input_only = !s.shell_ui.needs_input_only;
            })
            .build(k, t)
            .key("sidebar-needs-input"),
        );
    }

    if super::helpers::tasks_feature_enabled(s) {
        let tasks_selected = s.route().view == ViewId::Task;
        items.push(
            NavRow::new("Tasks")
                .icon(&icons::CHECK_SQUARE)
                .selected(tasks_selected)
                .on_click_tx(|s: &mut AppState, tx| {
                    s.dispatch_tx(Action::Navigate(NavAction::OpenView(ViewId::Task)), tx);
                })
                .build(k, t)
                .key("sidebar-tasks-link"),
        );
    }

    items.push(
        NavRow::new("Plugins & tools")
            .icon(&icons::PLUGINS)
            .on_click_tx(|s: &mut AppState, tx| {
                s.dispatch_tx(
                    Action::Navigate(NavAction::OpenSettings(Some(SettingsPageId::ToolAccess))),
                    tx,
                );
            })
            .build(k, t)
            .key("sidebar-plugins-link"),
    );

    items
}

/// A small "+" that only shows while the pointer is on its row or section header.
fn hover_add_button(
    k: &Kit,
    help: &'static str,
    key: impl rune::IntoMemoKey,
    on_press: impl Fn(&mut AppState, &mut rune::Tx) + 'static,
) -> El {
    IconButton::new(&icons::PLUS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .help(help)
        .on_press(move |s: &mut AppState, tx: &mut rune::Tx| on_press(s, tx))
        .build(k)
        .key(key)
        .group_opacity(0.0, 1.0)
}

/// A quiet "Show N more" / "Show less" row under a list.
fn show_more_row(
    k: &Kit,
    t: &ThemeTokens,
    label: String,
    key: String,
    on_select: impl Fn(&mut AppState) + 'static,
) -> El {
    NavRow::new(label)
        .muted(true)
        .on_click(on_select)
        .build(k, t)
        .key(key)
}

/// Collapsible sidebar section with a spring-rotated disclosure chevron and physical height-folding
/// (`fold_glide` + `fold_feather` inside `sidebar-sections-stack`'s `fold_growth_spec()`) so
/// opening and closing physically fold the container height at full opacity without fading.
#[allow(clippy::too_many_arguments)]
fn build_collapsible_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    section_key: &'static str,
    title: &'static str,
    toggle_key: SidebarSectionKey,
    action: Option<El>,
    rows: Vec<El>,
) -> El {
    let collapsed = s.collapsed_sidebar_sections.contains(&toggle_key);
    let motion = s.motion_tokens();
    let mut header =
        NavHeader::new(title)
            .collapsed(collapsed)
            .on_toggle(move |s: &mut AppState| {
                s.dispatch(Action::Shell(ShellAction::ToggleSidebarSectionCollapsed(
                    toggle_key,
                )));
            });
    if let Some(act) = action {
        header = header.action(act);
    }

    let mut sec = col()
        .key(section_key)
        .role("group")
        .label(title)
        .w_full()
        .gap(1.0)
        .fold_glide(motion.fold_spring())
        .fold_feather(14.0)
        .child(header.build(k, t));
    if !collapsed && !rows.is_empty() {
        let mut body = col()
            .key(format!("{section_key}-body"))
            .w_full()
            .gap(1.0)
            .transition(motion.fold_body_transition())
            .children(rows);
        if toggle_key == SidebarSectionKey::Chats {
            body = body.growth(motion.fold_growth_spec());
        }
        sec = sec.child(body);
    }
    sec
}

fn build_pinned_section(
    s: &AppState,
    k: &Kit,
    nk: &Kit,
    t: &ThemeTokens,
    threads: &[&ThreadRecord],
    active_thread_id: Option<&str>,
    allow_spinners: bool,
) -> Option<El> {
    let pinned: Vec<&ThreadRecord> = threads.iter().copied().filter(|tr| tr.pinned).collect();
    if pinned.is_empty() {
        return None;
    }
    let collapsed = s
        .collapsed_sidebar_sections
        .contains(&SidebarSectionKey::Pinned);
    let rows = if collapsed {
        Vec::new()
    } else {
        pinned
            .into_iter()
            .map(|tr| {
                build_thread_row(
                    s,
                    nk,
                    t,
                    tr,
                    active_thread_id == Some(tr.id.as_str()),
                    allow_spinners,
                    "pinned-",
                )
            })
            .collect()
    };
    Some(build_collapsible_section(
        s,
        k,
        t,
        "section-pinned",
        "Pinned",
        SidebarSectionKey::Pinned,
        None,
        rows,
    ))
}

fn build_tasks_section(
    s: &AppState,
    k: &Kit,
    nk: &Kit,
    t: &ThemeTokens,
    query: &str,
    active_task_id: Option<&str>,
    allow_spinners: bool,
) -> Option<El> {
    if !super::helpers::tasks_feature_enabled(s) {
        return None;
    }
    let trimmed = query.trim();
    let q = if trimmed.is_empty() {
        String::new()
    } else if trimmed.is_ascii() {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_lowercase()
    };
    let visible: Vec<_> = s
        .tasks
        .iter()
        .filter(|task| q.is_empty() || contains_case_insensitive(&task.title, &q))
        .collect();
    if visible.is_empty() {
        return None;
    }
    let collapsed = s
        .collapsed_sidebar_sections
        .contains(&SidebarSectionKey::Tasks);
    let reduce_motion = s.effective_reduce_motion();
    let mut rows = Vec::new();
    if !collapsed {
        for task in visible {
            let task_id = task.id.clone();
            let status = match task.status.as_str() {
                "running" | "in_progress" => Some(RowStatus::Busy),
                "needs_input" | "waiting" | "blocked" => Some(RowStatus::Attention),
                _ => None,
            };
            let selected =
                s.route().view == ViewId::Task && active_task_id == Some(task.id.as_str());
            let mut r = SidebarRow::new(task.title.clone())
                .height(ROW_H)
                .selected(selected)
                .on_select(move |s: &mut AppState, tx| {
                    s.dispatch_tx(Action::Navigate(NavAction::OpenTask(task_id.clone())), tx);
                });
            match status {
                Some(RowStatus::Busy) => {
                    if !allow_spinners {
                        // Collapsed/closing pane: omit animated busy spinners.
                    } else if reduce_motion {
                        r = r.trailing(crate::views::base::status_dot(t.accent));
                    } else {
                        r = r.status(RowStatus::Busy);
                    }
                }
                Some(other) => {
                    r = r.status(other);
                }
                None => {}
            }
            rows.push(finish_kit_row(r.build(nk), selected, t).key(format!("task-{}", task.id)));
        }
    }
    Some(build_collapsible_section(
        s,
        k,
        t,
        "section-tasks",
        "Tasks",
        SidebarSectionKey::Tasks,
        None,
        rows,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_chats_section(
    s: &AppState,
    k: &Kit,
    nk: &Kit,
    t: &ThemeTokens,
    threads: &[&ThreadRecord],
    one_off_ids: &HashSet<&str>,
    primary_one_off: Option<&str>,
    has_project_chats: bool,
    pending_filter: bool,
    active_thread_id: Option<&str>,
    allow_spinners: bool,
) -> Option<El> {
    let chat_threads: Vec<&ThreadRecord> = threads
        .iter()
        .copied()
        .filter(|tr| one_off_ids.contains(tr.effective_project_id()))
        .collect();

    let collapsed = s
        .collapsed_sidebar_sections
        .contains(&SidebarSectionKey::Chats);
    let one_off_ws = primary_one_off.map(str::to_string);
    let add_btn = hover_add_button(k, "New chat", "new-oneoff-chat", move |s, tx| {
        s.dispatch_tx(
            Action::Navigate(NavAction::OpenNewChat {
                workspace_id: one_off_ws.clone(),
            }),
            tx,
        );
    });

    let search_active = !s.sidebar_search.trim().is_empty();
    let filter_active = search_active || pending_filter;
    let mut sections: Vec<&ThreadSection> = primary_one_off
        .map(|project_id| {
            s.thread_sections
                .iter()
                .filter(|section| section.project_id == project_id)
                .collect()
        })
        .unwrap_or_default();
    sections.sort_by_key(|section| section.position);

    if chat_threads.is_empty() && sections.is_empty() {
        let has_any_chats =
            !threads.is_empty() || s.threads.iter().any(ThreadRecord::is_standard_chat);
        if filter_active {
            if has_any_chats {
                return None;
            }
        } else if has_project_chats {
            // Keep the section header (with its hover `+` button) so standalone chats stay
            // reachable, without a contradictory "No chats yet" row or an empty toggle chevron.
            return Some(
                col()
                    .key("section-chats")
                    .role("group")
                    .label("Chats")
                    .w_full()
                    .gap(1.0)
                    .fold_glide(s.motion_tokens().fold_spring())
                    .fold_feather(14.0)
                    .child(NavHeader::new("Chats").action(add_btn).build(k, t)),
            );
        }
    }

    let unsectioned: Vec<&ThreadRecord> = chat_threads
        .iter()
        .copied()
        .filter(|thread| thread.section_id.is_none())
        .collect();
    let mut rows = Vec::new();
    if !collapsed {
        if chat_threads.is_empty() && sections.is_empty() {
            rows.push(nav_empty_hint(t, "No chats yet").key("chats-empty"));
        } else {
            for section in sections {
                let section_threads: Vec<&ThreadRecord> = chat_threads
                    .iter()
                    .copied()
                    .filter(|thread| thread.section_id.as_deref() == Some(section.id.as_str()))
                    .collect();
                rows.push(build_thread_section(
                    s,
                    nk,
                    t,
                    section,
                    &section_threads,
                    active_thread_id,
                    search_active,
                    allow_spinners,
                ));
            }
            let show_count = if search_active || s.shell_ui.chats_expanded {
                unsectioned.len()
            } else {
                MAX_THREADS_PER_WORKSPACE
            };

            for tr in unsectioned.iter().take(show_count) {
                rows.push(build_thread_row(
                    s,
                    nk,
                    t,
                    tr,
                    active_thread_id == Some(tr.id.as_str()),
                    allow_spinners,
                    "",
                ));
            }

            if !search_active && unsectioned.len() > MAX_THREADS_PER_WORKSPACE {
                let label = if s.shell_ui.chats_expanded {
                    "Show less".to_string()
                } else {
                    format!(
                        "Show {} more",
                        unsectioned.len() - MAX_THREADS_PER_WORKSPACE
                    )
                };
                rows.push(show_more_row(
                    k,
                    t,
                    label,
                    "chats-show-more".into(),
                    |s: &mut AppState| {
                        s.shell_ui.chats_expanded = !s.shell_ui.chats_expanded;
                    },
                ));
            }
        }
    }

    Some(build_collapsible_section(
        s,
        k,
        t,
        "section-chats",
        "Chats",
        SidebarSectionKey::Chats,
        Some(add_btn),
        rows,
    ))
}

#[allow(clippy::too_many_arguments)]
fn build_workspaces_section(
    s: &AppState,
    k: &Kit,
    nk: &Kit,
    t: &ThemeTokens,
    projects: &[&WorkspaceRecord],
    threads: &[&ThreadRecord],
    active_thread_id: Option<&str>,
    allow_spinners: bool,
) -> El {
    let section_collapsed = s
        .collapsed_sidebar_sections
        .contains(&SidebarSectionKey::Workspaces);
    let add_btn = hover_add_button(k, "Add project folder", "projects-add-btn", |s, _| {
        s.dispatch(Action::Native(NativeAction::PickWorkspaceFolder));
    });

    if section_collapsed {
        return build_collapsible_section(
            s,
            k,
            t,
            "section-projects",
            "Projects",
            SidebarSectionKey::Workspaces,
            Some(add_btn),
            Vec::new(),
        );
    }

    if projects.is_empty() {
        let empty_row = NavRow::new("Add a project folder…")
            .icon(&icons::FOLDER_PLUS)
            .muted(true)
            .on_click(|s: &mut AppState| {
                s.dispatch(Action::Native(NativeAction::PickWorkspaceFolder));
            })
            .build(k, t)
            .key("projects-empty-add");
        return build_collapsible_section(
            s,
            k,
            t,
            "section-projects",
            "Projects",
            SidebarSectionKey::Workspaces,
            Some(add_btn),
            vec![empty_row],
        );
    }

    // Group threads by sidebar project membership without changing their execution workspace.
    let mut threads_by_ws: HashMap<&str, Vec<&ThreadRecord>> =
        HashMap::with_capacity(projects.len());
    for tr in threads {
        threads_by_ws
            .entry(tr.effective_project_id())
            .or_default()
            .push(tr);
    }

    let motion = s.motion_tokens();
    let search_active = !s.sidebar_search.trim().is_empty();
    let project_count = projects.len();
    let mut projects_stack = col()
        .key("projects-fold-stack")
        .w_full()
        .gap(1.0)
        .growth(motion.fold_growth_spec());
    for (idx, ws) in projects.iter().enumerate() {
        let ws_id = ws.id.clone();
        let ws_id_new = ws.id.clone();
        let collapsed = !search_active && s.collapsed_workspace_ids.contains(&ws.id);
        let is_active_ws = s.active_workspace_id.as_deref() == Some(ws.id.as_str());
        let ws_threads: &[&ThreadRecord] = threads_by_ws
            .get(ws.id.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let ws_id_toggle = ws.id.clone();
        let disclosure = IconButton::new(if collapsed {
            &rune_kit::glyphs::FOLDER
        } else {
            &rune_kit::glyphs::FOLDER_OPEN
        })
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Regular)
        .disabled(search_active)
        .help(format!(
            "{} {}",
            if collapsed { "Expand" } else { "Collapse" },
            ws.name
        ))
        .on_press(move |s: &mut AppState| {
            s.dispatch(Action::Shell(ShellAction::ToggleWorkspaceCollapsed(
                ws_id_toggle.clone(),
            )));
        })
        .build(k)
        .expanded(!collapsed)
        .key(format!("ws-toggle-{}", ws.id));

        let ws_selected = is_active_ws && active_thread_id.is_none();
        let ws_row = finish_kit_row(
            SidebarRow::new(ws.name.clone())
                .height(ROW_H)
                .selected(ws_selected)
                .trailing(hover_add_button(
                    k,
                    "New chat in project",
                    format!("ws-new-chat-{}", ws.id),
                    move |s, tx| {
                        s.dispatch_tx(
                            Action::Navigate(NavAction::OpenNewChat {
                                workspace_id: Some(ws_id_new.clone()),
                            }),
                            tx,
                        );
                    },
                ))
                .reorder(
                    &s.shell_ui.sidebar_reorder,
                    idx,
                    project_count,
                    |s: &mut AppState| {
                        s.shell_ui.sidebar_reorder_rev =
                            s.shell_ui.sidebar_reorder_rev.wrapping_add(1);
                        &mut s.shell_ui.sidebar_reorder
                    },
                    |s: &mut AppState, from, to| {
                        let order = reorder_project_workspaces(s, from, to);
                        if !order.is_empty() {
                            s.dispatch(Action::Shell(ShellAction::ReorderWorkspaces(order)));
                        }
                    },
                )
                .on_select(move |s: &mut AppState, tx| {
                    s.dispatch_tx(
                        Action::Navigate(NavAction::SelectWorkspace(ws_id.clone())),
                        tx,
                    );
                })
                .build(nk),
            ws_selected,
            t,
        )
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        // The folder button stands in for the icon slot; this lands the name where a nav row's
        // label starts.
        .pl(PROJECT_LABEL_X - PROJECT_HEADER_PL - 24.0)
        .key(format!("ws-{}", ws.id));

        let mut ws_group = col()
            .key(format!("ws-group-{}", ws.id))
            .w_full()
            .gap(1.0)
            .fold_glide(motion.fold_spring())
            .fold_feather(12.0)
            .child(
                row()
                    .key(format!("ws-header-{}", ws.id))
                    .w_full()
                    .pl(PROJECT_HEADER_PL)
                    .center_y()
                    .child(disclosure)
                    .child(ws_row),
            );

        if !collapsed {
            let mut ws_children = Vec::new();
            let mut sections: Vec<&ThreadSection> = s
                .thread_sections
                .iter()
                .filter(|section| section.project_id == ws.id)
                .collect();
            sections.sort_by_key(|section| section.position);
            let has_sections = !sections.is_empty();
            for section in sections {
                let section_threads: Vec<&ThreadRecord> = ws_threads
                    .iter()
                    .copied()
                    .filter(|thread| thread.section_id.as_deref() == Some(section.id.as_str()))
                    .collect();
                ws_children.push(build_thread_section(
                    s,
                    nk,
                    t,
                    section,
                    &section_threads,
                    active_thread_id,
                    search_active,
                    allow_spinners,
                ));
            }

            let unsectioned: Vec<&ThreadRecord> = ws_threads
                .iter()
                .copied()
                .filter(|thread| thread.section_id.is_none())
                .collect();
            let expanded = s.shell_ui.expanded_thread_workspaces.contains(&ws.id);
            let show_count = if search_active || expanded {
                unsectioned.len()
            } else {
                MAX_THREADS_PER_WORKSPACE
            };
            let mut ws_rows = Vec::new();
            for tr in unsectioned.iter().take(show_count) {
                ws_rows.push(build_thread_row(
                    s,
                    nk,
                    t,
                    tr,
                    active_thread_id == Some(tr.id.as_str()),
                    allow_spinners,
                    "",
                ));
            }
            if !search_active && unsectioned.len() > MAX_THREADS_PER_WORKSPACE {
                let ws_toggle = ws.id.clone();
                let label = if expanded {
                    "Show less".to_string()
                } else {
                    format!(
                        "Show {} more",
                        unsectioned.len() - MAX_THREADS_PER_WORKSPACE
                    )
                };
                ws_rows.push(show_more_row(
                    k,
                    t,
                    label,
                    format!("ws-more-{}", ws.id),
                    move |s: &mut AppState| {
                        if !s.shell_ui.expanded_thread_workspaces.remove(&ws_toggle) {
                            s.shell_ui
                                .expanded_thread_workspaces
                                .insert(ws_toggle.clone());
                        }
                    },
                ));
            }
            if !ws_rows.is_empty() {
                ws_children.push(
                    col()
                        .key(format!("ws-threads-{}", ws.id))
                        .w_full()
                        .gap(1.0)
                        .transition(rune::Transition::none())
                        .children(ws_rows),
                );
            }
            if !ws_children.is_empty() {
                let mut inner = col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    // `border_sides` paints inside the box and takes no layout space.
                    .pl(PROJECT_CHILDREN_X - (PROJECT_GUIDE_X - 0.5))
                    .border_sides([0.0, 0.0, 0.0, 1.0], t.border_muted)
                    .children(ws_children);
                if has_sections {
                    inner = inner.growth(motion.fold_growth_spec());
                }
                ws_group = ws_group.child(
                    row()
                        .key(format!("ws-children-{}", ws.id))
                        .w_full()
                        .pl(PROJECT_GUIDE_X - 0.5)
                        .transition(motion.fold_body_transition())
                        .child(inner),
                );
            }
        }
        projects_stack = projects_stack.child(ws_group);
    }

    build_collapsible_section(
        s,
        k,
        t,
        "section-projects",
        "Projects",
        SidebarSectionKey::Workspaces,
        Some(add_btn),
        vec![projects_stack],
    )
}

#[allow(clippy::too_many_arguments)]
fn build_thread_section(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    section: &ThreadSection,
    threads: &[&ThreadRecord],
    active_thread_id: Option<&str>,
    search_active: bool,
    allow_spinners: bool,
) -> El {
    let section_id = section.id.clone();
    let collapsed = !search_active && s.shell_ui.collapsed_thread_sections.contains(&section.id);
    let header = NavHeader::new(section.name.clone())
        .collapsed(collapsed)
        .on_toggle(move |s: &mut AppState| {
            if !s.shell_ui.collapsed_thread_sections.remove(&section_id) {
                s.shell_ui
                    .collapsed_thread_sections
                    .insert(section_id.clone());
            }
        })
        .build(k, t);
    let mut group = col()
        .key(format!("thread-section-{}", section.id))
        .role("group")
        .label(section.name.clone())
        .w_full()
        .gap(1.0)
        .fold_glide(s.motion_tokens().fold_spring())
        .fold_feather(12.0)
        .child(header);
    if !collapsed {
        let rows: Vec<El> = threads
            .iter()
            .map(|thread| {
                build_thread_row(
                    s,
                    k,
                    t,
                    thread,
                    active_thread_id == Some(thread.id.as_str()),
                    allow_spinners,
                    "",
                )
            })
            .collect();
        group = group.child(
            col()
                .key(format!("thread-section-body-{}", section.id))
                .w_full()
                .gap(1.0)
                .transition(s.motion_tokens().fold_body_transition())
                .children(rows),
        );
    }
    group
}

pub(crate) fn reorder_project_workspaces(s: &AppState, from: usize, to: usize) -> Vec<String> {
    let ordered = s.resolve_workspace_display_targets();
    let mut project_ids: Vec<String> = ordered
        .iter()
        .filter(|w| !w.one_off_chat)
        .map(|w| w.id.clone())
        .collect();
    if from >= project_ids.len() || to >= project_ids.len() || from == to {
        return Vec::new();
    }
    let moved = project_ids.remove(from);
    project_ids.insert(to, moved);
    for ws in ordered.iter().filter(|w| w.one_off_chat) {
        project_ids.push(ws.id.clone());
    }
    project_ids
}

fn push_thread_context_menu(s: &AppState, k: &Kit, t: &ThemeTokens, layer: &mut Vec<El>) {
    if let Some((tr, x, y)) = scene_thread_menu(s) {
        push_thread_context_menu_at(s, k, t, layer, tr, x, y);
        return;
    }
    let Some(tid) = s.shell_ui.context_menu_thread_id.as_deref() else {
        return;
    };
    let Some(tr) = s.threads.iter().find(|tr| tr.id == tid) else {
        return;
    };
    match s.shell_ui.context_menu_point {
        Some(pt) => push_thread_context_menu_at(s, k, t, layer, tr, pt.x, pt.y),
        None => push_thread_menu(s, k, t, layer, tr, None),
    }
}

/// Headless snapshots only (`scene_mode`): `COWORK_SCENE_SHELL_OVERLAY=thread-menu` opens the
/// first chat's context menu beside the sidebar so the menu can be rendered without a pointer.
fn scene_thread_menu(s: &AppState) -> Option<(&ThreadRecord, f32, f32)> {
    if super::overlays::scene_shell_overlay(s).as_deref() != Some("thread-menu") {
        return None;
    }
    let tr = s.threads.iter().find(|tr| tr.is_standard_chat())?;
    Some((tr, 200.0, 330.0))
}

fn push_thread_context_menu_at(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
    tr: &ThreadRecord,
    x: f32,
    y: f32,
) {
    push_thread_menu(s, k, t, layer, tr, Some((x, y)));
}

/// Mounts Claude's chat management menu and either of its submenus.
fn push_thread_menu(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    layer: &mut Vec<El>,
    tr: &ThreadRecord,
    point: Option<(f32, f32)>,
) {
    let tid_window = tr.id.clone();
    let tid_unread = tr.id.clone();
    let tid_pin = tr.id.clone();
    let next_pin = !tr.pinned;
    let tid_rename = tr.id.clone();
    let tid_project = tr.id.clone();
    let tid_section = tr.id.clone();
    let tid_new_section = tr.id.clone();
    let tid_memory = tr.id.clone();
    let memory_pending = s.pending_memory_generation.get(&tr.workspace_id);
    let tid_arch = tr.id.clone();
    let tid_del = tr.id.clone();
    let panel = if s.scene_mode {
        match std::env::var("COWORK_SCENE_THREAD_MENU_PANEL")
            .ok()
            .map(|value| value.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("projects") | Some("project") => super::state::ThreadMenuPanel::Projects,
            Some("sections") | Some("section") => super::state::ThreadMenuPanel::Sections,
            _ => s.shell_ui.thread_menu_panel,
        }
    } else {
        s.shell_ui.thread_menu_panel
    };

    let close = |s: &mut AppState| {
        s.shell_ui.context_menu_thread_id = None;
        s.shell_ui.context_menu_anchor_key = None;
        s.shell_ui.context_menu_point = None;
        s.shell_ui.thread_menu_panel = super::state::ThreadMenuPanel::Main;
    };
    let rows = vec![
        MenuRow::new("Open in new window")
            .on_click(move |s: &mut AppState| {
                close(s);
                s.dispatch(Action::Chat(ChatAction::OpenThreadWindow {
                    thread_id: tid_window.clone(),
                }));
            })
            .build(k, t),
        MenuRow::new("Mark as unread")
            .trailing(Trailing::Shortcut("U".into()))
            .on_click(move |s: &mut AppState| {
                close(s);
                s.dispatch(Action::Chat(ChatAction::SetThreadUnread {
                    thread_id: tid_unread.clone(),
                    unread: true,
                }));
            })
            .build(k, t),
        menu_separator(t),
        MenuRow::new(if tr.pinned { "Unpin" } else { "Pin" })
            .trailing(Trailing::Shortcut("P".into()))
            .on_click(move |s: &mut AppState| {
                close(s);
                s.dispatch(Action::Chat(ChatAction::SetThreadPinned {
                    thread_id: tid_pin.clone(),
                    pinned: next_pin,
                }));
            })
            .build(k, t),
        MenuRow::new("Rename")
            .trailing(Trailing::Shortcut("R".into()))
            .on_click(move |s: &mut AppState| {
                close(s);
                super::state::begin_thread_rename(s, tid_rename.clone());
            })
            .build(k, t),
        MenuRow::new("Add to project")
            .trailing(Trailing::Chevron)
            .active(panel == super::state::ThreadMenuPanel::Projects)
            .on_click(move |s: &mut AppState| {
                s.shell_ui.thread_menu_panel = super::state::ThreadMenuPanel::Projects;
            })
            .build(k, t)
            .key(format!("thread-project-menu-{}", tr.id)),
        MenuRow::new("Move to section")
            .trailing(Trailing::Chevron)
            .active(panel == super::state::ThreadMenuPanel::Sections)
            .on_click(move |s: &mut AppState| {
                s.shell_ui.thread_menu_panel = super::state::ThreadMenuPanel::Sections;
            })
            .build(k, t)
            .key(format!("thread-section-menu-{}", tr.id)),
        menu_separator(t),
        MenuRow::new(if memory_pending.is_some_and(|(id, _)| id == &tr.id) {
            "Generating memory…"
        } else {
            "Generate memory from conversation"
        })
        .disabled(!s.can_generate_memory_for_thread(tr) || memory_pending.is_some())
        .on_click(move |s: &mut AppState| {
            close(s);
            s.generate_memory_for_thread(&tid_memory);
        })
        .build(k, t)
        .key(format!("thread-generate-memory-{}", tr.id)),
        MenuRow::new("Archive")
            .trailing(Trailing::Shortcut("A".into()))
            .on_click(move |s: &mut AppState| {
                close(s);
                s.dispatch(Action::Chat(ChatAction::ArchiveThread(tid_arch.clone())));
            })
            .build(k, t),
        MenuRow::new("Delete")
            .trailing(Trailing::Shortcut("D".into()))
            .danger(true)
            .on_click(move |s: &mut AppState| {
                close(s);
                s.shell_ui.pending_delete_thread_id = Some(tid_del.clone());
            })
            .build(k, t),
    ];
    let key = format!("thread-ctx-{}", tr.id);
    let anchor_key = s
        .shell_ui
        .context_menu_anchor_key
        .clone()
        .unwrap_or_else(|| format!("thread-actions-{}", tr.id));
    let motion = s.motion_tokens();
    match point {
        Some((x, y)) => push_context_menu_at(key, x, y, rows, close, motion, k, t, layer),
        None => {
            layer.push(anchored_menu(
                key,
                anchor_key,
                Side::Bottom,
                Align::End,
                layout::SPACE_XS,
                rows,
                close,
                k,
                t,
            ));
            motion.polish_pushed_popover(layer, false);
        }
    }

    match panel {
        super::state::ThreadMenuPanel::Main => {}
        super::state::ThreadMenuPanel::Projects => {
            let projects: Vec<&WorkspaceRecord> = s
                .resolve_workspace_display_targets()
                .into_iter()
                .filter(|workspace| !workspace.archived && !workspace.one_off_chat)
                .collect();
            let mut project_rows = Vec::new();
            for workspace in projects {
                let selected = workspace.id == tr.effective_project_id();
                let tid_move = tid_project.clone();
                let project_id = workspace.id.clone();
                let label = workspace.name.clone();
                project_rows.push(
                    MenuRow::new(label)
                        .selected(selected)
                        .on_click(move |s: &mut AppState| {
                            close(s);
                            if !selected {
                                s.dispatch(Action::Chat(ChatAction::MoveThreadToProject {
                                    thread_id: tid_move.clone(),
                                    project_id: project_id.clone(),
                                }));
                            }
                        })
                        .build(k, t),
                );
            }
            if project_rows.is_empty() {
                project_rows.push(MenuRow::new("No projects yet").disabled(true).build(k, t));
            }
            layer.push(
                anchored_submenu(
                    format!("thread-project-submenu-{}", tr.id),
                    format!("thread-project-menu-{}", tr.id),
                    project_rows,
                    k,
                    t,
                )
                .transition(motion.popover_submenu_transition())
                .motion_intent(motion.overshoot_intent()),
            );
        }
        super::state::ThreadMenuPanel::Sections => {
            let project_id = tr.effective_project_id();
            let mut sections: Vec<ThreadSection> = s
                .thread_sections
                .iter()
                .filter(|section| section.project_id == project_id)
                .cloned()
                .collect();
            sections.sort_by_key(|section| section.position);
            let had_section = tr.section_id.is_some();
            let tid_clear_section = tid_section.clone();
            let mut section_rows = vec![
                MenuRow::new("No section")
                    .selected(!had_section)
                    .on_click(move |s: &mut AppState| {
                        close(s);
                        if had_section {
                            s.dispatch(Action::Chat(ChatAction::SetThreadSection {
                                thread_id: tid_clear_section.clone(),
                                section_id: None,
                            }));
                        }
                    })
                    .build(k, t),
            ];
            for section in sections {
                let selected = tr.section_id.as_deref() == Some(section.id.as_str());
                let tid_move = tid_section.clone();
                let section_id = section.id.clone();
                section_rows.push(
                    MenuRow::new(section.name)
                        .selected(selected)
                        .on_click(move |s: &mut AppState| {
                            close(s);
                            if !selected {
                                s.dispatch(Action::Chat(ChatAction::SetThreadSection {
                                    thread_id: tid_move.clone(),
                                    section_id: Some(section_id.clone()),
                                }));
                            }
                        })
                        .build(k, t),
                );
            }
            section_rows.push(menu_separator(t));
            section_rows.push(
                MenuRow::new("New section...")
                    .icon(&icons::FOLDER_PLUS)
                    .on_click(move |s: &mut AppState| {
                        close(s);
                        s.shell_ui.new_thread_section_thread_id = Some(tid_new_section.clone());
                        s.shell_ui.new_thread_section_edit.replace_text("");
                        s.shell_ui.new_thread_section_edit.focused = true;
                    })
                    .build(k, t),
            );
            layer.push(
                anchored_submenu(
                    format!("thread-section-submenu-{}", tr.id),
                    format!("thread-section-menu-{}", tr.id),
                    section_rows,
                    k,
                    t,
                )
                .transition(motion.popover_submenu_transition())
                .motion_intent(motion.overshoot_intent()),
            );
        }
    }
}

/// Reserve the action slot so the title stays put. Only live status shows at rest.
/// Hovering the row or focusing the menu button reveals the ellipsis.
fn build_thread_row(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    tr: &ThreadRecord,
    selected: bool,
    allow_spinners: bool,
    key_prefix: &str,
) -> El {
    let title = if tr.title.trim().is_empty() {
        "Untitled chat".to_string()
    } else {
        tr.title.clone()
    };
    let row_key = format!("{key_prefix}thread-{}", tr.id);
    let actions_key = format!("{key_prefix}thread-actions-{}", tr.id);
    let tid_select = tr.id.clone();
    let tid_ctx = tr.id.clone();
    let tid_menu = tr.id.clone();
    let actions_key_press = actions_key.clone();

    let mut r = SidebarRow::new(title)
        .height(ROW_H)
        .selected(selected)
        .on_select(move |s: &mut AppState, tx| {
            s.dispatch_tx(
                Action::Navigate(NavAction::OpenThread(tid_select.clone())),
                tx,
            );
        });

    if s.shell_ui.renaming_thread_id.as_deref() == Some(tr.id.as_str()) {
        let tid_commit = tr.id.clone();
        r = r.renaming(
            &s.shell_ui.rename_edit,
            |s: &mut AppState| &mut s.shell_ui.rename_edit,
            move |s: &mut AppState, _| {
                let next_title = s.shell_ui.rename_edit.text.trim().to_string();
                s.shell_ui.renaming_thread_id = None;
                if !next_title.is_empty() {
                    s.dispatch(Action::Chat(ChatAction::RenameThread {
                        thread_id: tid_commit.clone(),
                        title: next_title,
                    }));
                }
            },
            |s: &mut AppState, _| {
                s.shell_ui.renaming_thread_id = None;
            },
        );
    }

    let menu_button = IconButton::new(&icons::MORE_HORIZONTAL)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Chat actions")
        .help("Chat actions")
        .on_press(move |s: &mut AppState| {
            s.shell_ui.context_menu_thread_id = Some(tid_menu.clone());
            s.shell_ui.context_menu_anchor_key = Some(actions_key_press.clone());
            s.shell_ui.context_menu_point = None;
            s.shell_ui.thread_menu_panel = super::state::ThreadMenuPanel::Main;
        })
        .build(k)
        .key(actions_key)
        .absolute(0.0, 0.0)
        .group_opacity(0.0, 1.0);
    let mut trailing = row()
        .key("thread-trailing")
        .size(20.0, 20.0)
        .center()
        .shrink_by(0.0);
    if let Some(status) = thread_row_status(s, tr) {
        let mark = match status {
            RowStatus::Busy if allow_spinners && !s.effective_reduce_motion() => {
                Spinner::new().size(12.0).color(t.text_muted).build(k)
            }
            RowStatus::Busy | RowStatus::Unread => crate::views::base::status_dot(t.accent),
            RowStatus::Attention => crate::views::base::status_dot(t.warning),
            RowStatus::Other(mark) => mark,
        };
        trailing = trailing.child(
            mark.key("thread-status-mark")
                .transition(rune::Transition::none())
                .group_opacity(1.0, 0.0)
                .group_focus_within("thread-trailing"),
        );
    }
    r = r.trailing(trailing.child(menu_button));

    finish_kit_row(r.build(k), selected, t)
        .key(row_key)
        .hover_group_pointer()
        .on_secondary_press(move |s: &mut AppState, pt, _| {
            s.shell_ui.context_menu_thread_id = Some(tid_ctx.clone());
            s.shell_ui.context_menu_anchor_key = None;
            s.shell_ui.context_menu_point = Some(pt);
            s.shell_ui.thread_menu_panel = super::state::ThreadMenuPanel::Main;
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_chat_reveals_aligned_actions_only_on_hover() {
        let mut state = AppState::default();
        state
            .workspaces
            .push(WorkspaceRecord::new("ws", "Cowork", "/tmp/cowork", 1));
        state.threads.push(ThreadRecord {
            id: "chosen".into(),
            workspace_id: "ws".into(),
            title: "Research the latest graphics hardware announcements".into(),
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            state,
            |s, _: &mut rune::Cx<AppState>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                col()
                    .w_full()
                    .h_full()
                    .padding(7.0)
                    .fill(t.sidebar_bg)
                    .child(build_workspaces_section(
                        s,
                        &k,
                        &nav_kit(&k, &t),
                        &t,
                        &[&s.workspaces[0]],
                        &[&s.threads[0]],
                        Some("chosen"),
                        false,
                    ))
            },
            (266.0, 114.0),
            rune::Env::new(false, 2.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        let (row, _) = rt.presented("thread-chosen").unwrap();
        let (action, opacity) = rt.presented("thread-actions-chosen").unwrap();
        assert_eq!(opacity, 0.0);
        assert!(rt.presented("thread-close-chosen").is_none());
        assert!(rt.presented("thread-status-mark").is_none());
        let title = rt.presented("thread-chosen/label").unwrap().0;
        let section_x = rt.presented("section-projects").unwrap().0[0];
        assert_eq!(title[0] - row[0], layout::ROW_PX);
        assert_eq!(row[0], section_x + PROJECT_CHILDREN_X);
        assert_eq!(title[0], rt.presented("ws-ws/label").unwrap().0[0]);
        assert!(row[0] > section_x);
        assert!(rt.presented("ws-children-ws").is_some());
        let x = action[0] + action[2] / 2.0;
        let y = action[1] + action[3] / 2.0;
        assert_eq!(y, row[1] + row[3] / 2.0);
        for key in ["projects-add-btn", "ws-new-chat-ws"] {
            let (add, _) = rt.presented(key).unwrap();
            assert_eq!(x, add[0] + add[2] / 2.0);
        }

        let hover = |rt: &mut rune::Runtime<AppState>, x, y| {
            rt.pointer_move(x, y);
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.0);
        };
        hover(&mut rt, title[0] + 4.0, y);
        assert_eq!(
            rt.presented("thread-actions-chosen").unwrap(),
            (action, 1.0)
        );
        assert_eq!(rt.presented("thread-chosen/label").unwrap().0, title);
        hover(&mut rt, 50.0, 20.0);
        assert_eq!(rt.presented("thread-actions-chosen").unwrap().1, 0.0);
        assert_eq!(rt.presented("projects-add-btn").unwrap().1, 1.0);

        rt.update(|s, _| {
            s.apply_store_event(crate::actions::StoreEvent::WsNotification {
                workspace_id: "ws".into(),
                method: "cowork/session/info".into(),
                params: serde_json::json!({
                    "type": "session_info", "sessionId": "chosen",
                    "title": "NVIDIA news roundup", "titleSource": "model"
                }),
            });
        });
        hover(&mut rt, 1.0, 1.0);
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("NVIDIA news roundup"))
        );
        assert_eq!(rt.presented("thread-chosen/label").unwrap().0[0], title[0]);

        rt.update(|s, _| s.threads[0].unread = true);
        rt.frame(0.0);
        assert_eq!(rt.presented("thread-status-mark").unwrap().1, 1.0);
        hover(&mut rt, x, y);
        assert_eq!(rt.presented("thread-status-mark").unwrap().1, 0.0);
        assert_eq!(rt.presented("thread-actions-chosen").unwrap().1, 1.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(
            rt.state.shell_ui.context_menu_thread_id.as_deref(),
            Some("chosen")
        );
        assert_eq!(
            rt.state.shell_ui.context_menu_anchor_key.as_deref(),
            Some("thread-actions-chosen")
        );
    }

    #[test]
    fn reorder_project_workspaces_preserves_one_off_chats() {
        let mut s = AppState::default();
        s.workspaces.push(WorkspaceRecord {
            id: "ws-a".into(),
            name: "Alpha".into(),
            path: "/tmp/a".into(),
            ..Default::default()
        });
        s.workspaces.push(WorkspaceRecord {
            id: "oneoff".into(),
            name: "Chats".into(),
            path: "/tmp/chats".into(),
            one_off_chat: true,
            ..Default::default()
        });
        s.workspaces.push(WorkspaceRecord {
            id: "ws-b".into(),
            name: "Beta".into(),
            path: "/tmp/b".into(),
            ..Default::default()
        });
        s.workspace_order = vec!["ws-a".into(), "oneoff".into(), "ws-b".into()];

        let next = reorder_project_workspaces(&s, 0, 1);
        assert_eq!(next, vec!["ws-b", "ws-a", "oneoff"]);
    }

    #[test]
    fn pinned_and_standard_thread_rows_use_distinct_rune_keys() {
        let mut s = AppState {
            scene_mode: true,
            ..Default::default()
        };
        s.workspaces.push(WorkspaceRecord {
            id: "ws-a".into(),
            name: "Alpha".into(),
            path: "/tmp/a".into(),
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "th-42".into(),
            workspace_id: "ws-a".into(),
            title: "Pinned chat".into(),
            pinned: true,
            ..Default::default()
        });
        let mut rt = rune::Runtime::new(
            s,
            |state: &AppState, _cx: &mut rune::Cx<AppState>| {
                let (kit, tokens) = crate::theme::build_kit(false, false, false);
                let tr = &state.threads[0];
                col()
                    .w_full()
                    .h_full()
                    .child(build_thread_row(
                        state, &kit, &tokens, tr, true, false, "pinned-",
                    ))
                    .child(build_thread_row(state, &kit, &tokens, tr, true, false, ""))
            },
            (320.0, 240.0),
            rune::Env::new(false, 1.0),
        );
        rt.frame(0.0);
        assert!(rt.presented("pinned-thread-th-42").is_some());
        assert!(rt.presented("pinned-thread-actions-th-42").is_some());
        assert!(rt.presented("thread-th-42").is_some());
        assert!(rt.presented("thread-actions-th-42").is_some());
    }

    fn render_chats_section(state: AppState) -> rune::Runtime<AppState> {
        let mut rt = rune::Runtime::new(
            state,
            |s, _: &mut rune::Cx<AppState>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                let pending_filter = s.shell_ui.needs_input_only && pending_input_count(s) > 0;
                let threads = filtered_threads(s, s.sidebar_search.as_str(), pending_filter);
                let (projects, one_off_ids, primary_one_off) = split_workspaces(s);
                let has_project_chats = threads
                    .iter()
                    .any(|tr| projects.iter().any(|ws| ws.id == tr.effective_project_id()));
                let section = build_chats_section(
                    s,
                    &k,
                    &nav_kit(&k, &t),
                    &t,
                    &threads,
                    &one_off_ids,
                    primary_one_off,
                    has_project_chats,
                    pending_filter,
                    s.route().active_thread_id.as_deref(),
                    false,
                );
                col()
                    .w_full()
                    .h_full()
                    .padding(7.0)
                    .fill(t.sidebar_bg)
                    .children(section)
            },
            (266.0, 140.0),
            rune::Env::new(false, 2.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }

    #[test]
    fn chats_section_shows_empty_hint_only_when_workspace_has_no_chats() {
        let rt = render_chats_section(AppState::default());
        assert!(rt.presented("section-chats").is_some());
        assert!(rt.presented("chats-empty").is_some());
        assert!(
            rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("No chats yet"))
        );
    }

    #[test]
    fn chats_section_omits_empty_hint_when_project_chat_exists() {
        let mut s = AppState::default();
        s.workspaces
            .push(WorkspaceRecord::new("ws", "Cowork", "/tmp/cowork", 1));
        s.threads.push(ThreadRecord {
            id: "proj-chat".into(),
            workspace_id: "ws".into(),
            title: "Research cowork UX".into(),
            ..Default::default()
        });
        let rt = render_chats_section(s);
        assert!(rt.presented("section-chats").is_some());
        assert!(rt.presented("new-oneoff-chat").is_some());
        assert!(rt.presented("chats-empty").is_none());
        assert!(rt.presented("section-chats-body").is_none());
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.text.as_deref() == Some("No chats yet"))
        );
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.key.as_deref() == Some("disclosure"))
        );
    }

    #[test]
    fn chats_section_hides_when_filter_excludes_all_standalone_chats() {
        let mut s = AppState::default();
        s.workspaces.push(WorkspaceRecord {
            id: "oneoff".into(),
            name: "Chats".into(),
            path: "/tmp/chats".into(),
            one_off_chat: true,
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "solo".into(),
            workspace_id: "oneoff".into(),
            title: "Grocery list".into(),
            ..Default::default()
        });
        s.sidebar_search = "nonexistent".into();
        let rt = render_chats_section(s);
        assert!(rt.presented("section-chats").is_none());
        assert!(rt.presented("chats-empty").is_none());
    }

    #[test]
    fn chats_section_renders_standalone_chats_normally() {
        let mut s = AppState::default();
        s.workspaces.push(WorkspaceRecord {
            id: "oneoff".into(),
            name: "Chats".into(),
            path: "/tmp/chats".into(),
            one_off_chat: true,
            ..Default::default()
        });
        s.threads.push(ThreadRecord {
            id: "solo".into(),
            workspace_id: "oneoff".into(),
            title: "Quick question".into(),
            ..Default::default()
        });
        let rt = render_chats_section(s);
        assert!(rt.presented("section-chats").is_some());
        assert!(rt.presented("thread-solo").is_some());
        assert!(rt.presented("chats-empty").is_none());
    }
}
