//! New-chat landing surface (`NewChatLanding`): workspace picker, hero composer, and starter prompts.

use std::path::{Path, PathBuf};

use rune::{Align, Cursor, Cx, El, ScrollSpec, Side, col, el, icon, row, text};
use rune_kit::Kit;

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::native::dialogs::{build_open_files_dialog, workspace_file_references};
use crate::state::{AppState, NotificationTone, WindowMode, WorkspaceRecord};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, MenuRow, TileCard};

use super::composer;
use super::icons;
use super::model::{StarterPrompt, landing_starter_prompts};

const LANDING_MAX_WIDTH: f32 = 696.0;
/// Width of the workspace target menu (room for a folder path on the second line).
const LANDING_MENU_WIDTH: f32 = 400.0;
/// Below this width the landing uses its compact layout.
const LANDING_COMPACT_WIDTH: f32 = 540.0;
/// Side padding of the compact layout, so its starter chips can share the available width.
const COMPACT_SIDE_PAD: f32 = 18.0;

/// Renders the new-chat landing experience when no active thread is open.
pub fn build_landing_view(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
) -> El {
    let selected_ws = composer::resolve_composer_workspace(s, None, true);
    let has_draft_input = !s.composer_edit.text.trim().is_empty()
        || s.composer_drafts
            .get(&s.composer_key())
            .is_some_and(|d| !d.attachments.is_empty());
    let compact = s.window_mode == WindowMode::QuickChat
        || cx
            .layout_size("chat-view")
            .map_or_else(|| cx.window_size().0, |v| v[0])
            < LANDING_COMPACT_WIDTH;
    let greeting = build_greeting_header(t, selected_ws, compact);
    let target_picker = build_workspace_target_picker(s, cx, k, t, overlays, selected_ws);
    let hero_composer = composer::build_composer(s, cx, k, t, overlays, true);
    // Retain the measured grid height while editing. A project with a file selection
    // can have a different number of rows, and the composer should stay under the caret.
    let key = if compact {
        "landing-chips"
    } else {
        "landing-starters"
    };
    let starters = if has_draft_input {
        let height = cx
            .layout_size(key)
            .map_or(if compact { 88.0 } else { 130.0 }, |v| v[1]);
        el().w_full().h(height).a11y_hidden()
    } else {
        build_starter_prompts(s, k, t, selected_ws, compact)
    }
    .key(key);

    let center_col = col()
        .key("new-chat-landing")
        .w_full()
        .max_w(LANDING_MAX_WIDTH)
        .items_center()
        .gap(if compact { 12.0 } else { 18.0 })
        .child(
            col()
                .w_full()
                .items_center()
                .gap(layout::SPACE_XS)
                .child(greeting)
                .child(target_picker),
        )
        .child(hero_composer)
        .child(starters);

    col()
        .key("landing-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .px(if compact { COMPACT_SIDE_PAD } else { 24.0 })
                .py(if compact { 18.0 } else { 24.0 })
                .child(rune::el().grow(1.0).min_h(0.0))
                .child(center_col)
                .child(rune::el().grow(1.0).min_h(0.0)),
        )
}

fn build_greeting_header(
    t: &ThemeTokens,
    selected_ws: Option<&crate::state::WorkspaceRecord>,
    compact: bool,
) -> El {
    let profile_name = selected_ws
        .and_then(|w| w.user_name.as_deref())
        .map(str::trim)
        .filter(|n| !n.is_empty());

    let heading = match profile_name {
        Some(name) => format!("How can I help, {name}?"),
        None => "What should we work on?".to_string(),
    };

    row()
        .w_full()
        .items_center()
        .justify_center()
        .gap(layout::SPACE_MD)
        .children((!compact).then(|| icon(&icons::COWORK, 34.0).color(t.accent).a11y_hidden()))
        .child(
            text(heading)
                .key("landing-greeting")
                .role("heading")
                .level(1)
                .min_w(0.0)
                .shrink()
                .align(Align::Center)
                .wrap_anywhere()
                .font(if compact {
                    rune::TextStyle {
                        size: 24.0,
                        line_height: 30.0,
                        ..t.display
                    }
                } else {
                    t.display
                })
                .color(t.text_base),
        )
}

fn build_workspace_target_picker(
    s: &AppState,
    cx: &Cx<AppState>,
    k: &Kit,
    t: &ThemeTokens,
    overlays: &mut Vec<El>,
    selected_ws: Option<&crate::state::WorkspaceRecord>,
) -> El {
    let display_label = match selected_ws {
        Some(ws) if !ws.one_off_chat => ws.name.clone(),
        _ => "Quick chat".to_string(),
    };
    let leading_glyph = if selected_ws.is_some_and(|w| !w.one_off_chat) {
        &icons::FOLDER
    } else {
        &icons::MESSAGE_SQUARE
    };

    let motion = s.motion_tokens();
    let is_open = s.chat_ui.landing_target_open;
    // A ghost select trigger ("Project or folder ⌄"): clear at rest, the pressed wash while open.
    let trigger = row()
        .key("landing-target-trigger")
        .role("button")
        .label(display_label.clone())
        .items_center()
        .gap(6.0)
        .h(layout::BUTTON_HEIGHT)
        .px(layout::SPACE_SM)
        .radius(layout::RADIUS_MD)
        .fill(base::ghost_trigger_fill(t, is_open))
        .motion(motion.effects.fast)
        .frame_motion(rune::Anim::INSTANT)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .expanded(is_open)
        .help("Choose a project folder or start a quick chat")
        .on_press(|s: &mut AppState| {
            s.chat_ui.landing_target_open = !s.chat_ui.landing_target_open;
        })
        .child(
            icon(leading_glyph, layout::ICON_SM)
                .key("landing-target-icon")
                .color(t.text_muted),
        )
        .child(
            text(display_label)
                .key("landing-target-label")
                .font(t.ui_small)
                .color(t.text_muted)
                .max_w(220.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            icon(&base::icons::CHEVRON_DOWN, layout::ICON_SM)
                .key("landing-target-chevron")
                .color(t.text_muted)
                .rotate(if is_open { std::f32::consts::PI } else { 0.0 })
                .rotate_motion(k.motion.disclosure)
                .motion_intent(motion.overshoot_intent()),
        );
    let trigger = motion.apply_tactile_press(k.interactive_with(trigger, t.hover, t.pressed));

    if is_open {
        let option_key = |id: &str| format!("landing-target-menu-option-{id}");
        let mut rows: Vec<El> = Vec::new();
        for ws in s
            .resolve_workspace_display_targets()
            .into_iter()
            .filter(|w| !w.one_off_chat)
        {
            let selected = selected_ws.is_some_and(|sel| sel.id == ws.id);
            let ws_id = ws.id.clone();
            rows.push(
                MenuRow::new(ws.name.clone())
                    .icon(&icons::FOLDER)
                    .sublabel(ws.path.clone())
                    .selected(selected)
                    .on_click(move |s: &mut AppState| {
                        s.chat_ui.landing_target_open = false;
                        s.dispatch(Action::Shell(ShellAction::SetLandingWorkspace(Some(
                            ws_id.clone(),
                        ))));
                    })
                    .build(k, t)
                    .key(option_key(&format!("ws:{}", ws.id))),
            );
        }

        let quick_selected = selected_ws.is_none_or(|w| w.one_off_chat);
        rows.push(
            MenuRow::new("Quick chat")
                .icon(&icons::MESSAGE_SQUARE)
                .sublabel("Start without a folder")
                .selected(quick_selected)
                .on_click(|s: &mut AppState| {
                    s.chat_ui.landing_target_open = false;
                    s.dispatch(Action::Shell(ShellAction::SelectLandingQuickChat));
                })
                .build(k, t)
                .key(option_key("quick")),
        );
        rows.push(base::menu_separator(t));
        rows.push(
            MenuRow::new("Add workspace folder...")
                .icon(&crate::views::shell::icons::FOLDER_PLUS)
                .sublabel("Browse local directory")
                .on_click(|s: &mut AppState| {
                    s.chat_ui.landing_target_open = false;
                    s.dispatch(Action::Native(NativeAction::PickWorkspaceFolder));
                })
                .build(k, t)
                .key(option_key("pick")),
        );

        overlays.push(
            base::anchored_menu(
                "landing-target-menu",
                "landing-target-trigger",
                Side::Bottom,
                Align::Center,
                6.0,
                rows,
                |s: &mut AppState| s.chat_ui.landing_target_open = false,
                k,
                t,
            )
            .label("Workspace target")
            .w(LANDING_MENU_WIDTH.min(cx.window_size().0 - 2.0 * layout::SPACE_MD)),
        );
        motion.polish_pushed_popover(overlays, false);
    }

    trigger
}

fn selected_files<'a>(s: &'a AppState, ws: Option<&WorkspaceRecord>) -> &'a [String] {
    s.chat_ui
        .landing_starter_files
        .as_ref()
        .filter(|(id, _)| ws.is_some_and(|ws| !ws.one_off_chat && ws.id == *id))
        .map_or(&[], |(_, paths)| paths.as_slice())
}

fn show_file_selection_error(s: &mut AppState, message: &str) {
    s.dispatch(Action::Shell(ShellAction::PushToast {
        key: "landing-starter-files-error".into(),
        title: "Could not select workspace files".into(),
        description: Some(message.into()),
        tone: NotificationTone::Error,
    }));
}

fn build_file_selection(ws: &WorkspaceRecord, files: &[String], k: &Kit, t: &ThemeTokens) -> El {
    let choose = base::quiet_button(if files.is_empty() {
        "Choose files for starters"
    } else {
        "Change files"
    })
    .icon(&icons::FILE_TEXT)
    .help("Suggest starters using workspace filenames only. Nothing is read or uploaded.")
    .on_press(|s: &mut AppState, tx: &mut rune::Tx| {
        let Some(ws) = composer::resolve_composer_workspace(s, None, true) else {
            return;
        };
        let root = PathBuf::from(&ws.path);
        let key = s.composer_key();
        let id = ws.id.clone();
        let mut options = build_open_files_dialog(Some("Choose files in this workspace"), true);
        options.directory = Some(root.clone());
        tx.open_files(options, move |s: &mut AppState, result, _| {
            // A dialog returning after navigation must not target another composer.
            if s.composer_key() != key {
                return;
            }
            match result {
                Ok(Some(paths)) if !paths.is_empty() => {
                    match workspace_file_references(&root, paths) {
                        Ok(files) => s.chat_ui.landing_starter_files = Some((id, files)),
                        Err(message) => show_file_selection_error(s, message),
                    }
                }
                Err(_) => show_file_selection_error(s, "The file picker is unavailable."),
                _ => {}
            }
        });
    })
    .build(k)
    .key("landing-choose-starter-files");
    let mut controls = row().w_full().items_center().gap(layout::SPACE_XS);
    if !files.is_empty() {
        let name = |i: usize| {
            Path::new(&files[i])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&files[i])
        };
        let summary = match files.len() {
            1 => name(0).to_owned(),
            2 => format!("{} · {}", name(0), name(1)),
            n => format!("{} + {} more", name(0), n - 1),
        };
        controls = controls.child(
            text(summary)
                .key("landing-selected-filenames")
                .font(t.body)
                .color(t.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    }
    controls = controls.child(choose);
    if !files.is_empty() {
        controls = controls.child(
            base::ToolbarButton::new(&icons::X_CIRCLE, "Clear file selection")
                .muted(true)
                .on_click(|s| s.chat_ui.landing_starter_files = None)
                .build(k, t)
                .key("landing-clear-starter-files"),
        );
    }
    controls.label(format!("File starters for {}", ws.name))
}

fn apply_starter(s: &mut AppState, prompt: &StarterPrompt) {
    let ws = composer::resolve_composer_workspace(s, None, true);
    let text = prompt.draft_text(selected_files(s, ws));
    let key = s.composer_key();
    s.dispatch(Action::Chat(ChatAction::SetComposerDraftText { key, text }));
    s.composer_edit.focused = true;
    s.chat_ui.landing_starter_files = None;
}

fn starter_icon(id: &str) -> &'static rune::Icon {
    match id {
        "summarize-repo" => &icons::BOOK_OPEN,
        "explain-folder" => &icons::COMPASS,
        "find-bugs" => &icons::SCAN_SEARCH,
        "write-tests" | "draft-plan" | "extract-decisions" => &icons::CHECKLIST,
        "compare-files" => &icons::GRID_2X2,
        "summarize-files" => &icons::FILE_TEXT,
        "brainstorm" => &icons::LIGHTBULB,
        "polish-writing" => &icons::PENCIL,
        "explain-concept" => &icons::BOOK_OPEN,
        _ => &icons::MESSAGE_SQUARE,
    }
}

/// The starter prompts as a wrapping grid of cards or, when `compact`, as single-line chips two
/// to a row that share whatever width a narrow surface has.
fn build_starter_prompts(
    s: &AppState,
    k: &Kit,
    t: &ThemeTokens,
    workspace: Option<&WorkspaceRecord>,
    compact: bool,
) -> El {
    let project = workspace.filter(|ws| !ws.one_off_chat);
    let files = selected_files(s, project);
    let root = project
        .and_then(|ws| s.explorer_entries(&ws.id, "."))
        .unwrap_or_default();
    let prompts = landing_starter_prompts(files, root);
    let mut cards = Vec::with_capacity(4);

    for prompt in prompts {
        let label = if compact {
            match prompt.id {
                "brainstorm" => "Brainstorm",
                "explain-concept" => "Explain a topic",
                "summarize-repo" => "Repo overview",
                "explain-folder" => "Explain folder",
                "find-bugs" => "Review code",
                "summarize-files" => "Summarize",
                "extract-decisions" => "Find decisions",
                _ => prompt.label,
            }
        } else {
            prompt.label
        };
        let mut tile = TileCard::new(label)
            .icon(starter_icon(prompt.id))
            .on_click_tx(move |s, tx| {
                apply_starter(s, prompt);
                tx.focus("composer-input", false);
            });
        if !compact {
            tile = tile.subtitle(prompt.detail);
        }
        let card = tile.build(k, t).key(format!("starter:{}", prompt.id));
        let card = card
            .w(0.0)
            .grow(1.0)
            .min_w(0.0)
            .help(prompt.detail)
            .press_scale(0.98)
            .scale_motion(k.motion.control);

        cards.push(card);
    }

    // Equal columns even when a long title would otherwise steal width from its neighbour.
    let gap = if compact { 8.0 } else { 10.0 };
    let mut grid = col().w_full().gap(gap);
    let mut cards = cards.into_iter();
    while let Some(left) = cards.next() {
        grid = grid.child(row().w_full().gap(gap).child(left).children(cards.next()));
    }
    match project {
        Some(ws) => col()
            .w_full()
            .gap(layout::SPACE_XS)
            .child(build_file_selection(ws, files, k, t))
            .child(grid),
        None => grid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    #[test]
    fn comparison_starter_click_inserts_both_paths_without_sending_or_ingesting() {
        let mut state = AppState::default();
        state
            .workspaces
            .push(WorkspaceRecord::new("ws", "Quotes", "/quotes", 1));
        state.landing_workspace_id = Some("ws".into());
        let files = vec!["alder/Quote.txt".to_owned(), "finch/Quote.txt".to_owned()];
        state.chat_ui.landing_starter_files = Some(("ws".into(), files.clone()));
        let mut rt = Runtime::new(
            state,
            |s, cx: &mut Cx<AppState>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                build_landing_view(s, cx, &k, &t, &mut Vec::new())
            },
            (950.0, 760.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let (x, y) = rt
            .find("starter:compare-files")
            .expect("comparison starter");
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        let draft = &rt.state.composer_drafts[&rt.state.composer_key()];
        for path in files {
            assert!(draft.text.contains(&path));
        }
        assert_eq!(draft.text, rt.state.composer_edit.text);
        assert!(draft.attachments.is_empty());
        assert!(rt.state.threads.is_empty());
        assert!(rt.state.services.emitted_ws_commands.is_empty());
        assert!(rt.state.services.emitted_native_commands.is_empty());
    }

    #[test]
    fn decisions_only_reference_selected_notes_from_the_current_workspace() {
        let mut state = AppState::default();
        let ws = WorkspaceRecord::new("ws", "Project", "/project", 1);
        let other = WorkspaceRecord::new("other", "Other", "/other", 2);
        state.chat_ui.landing_starter_files = Some((
            ws.id.clone(),
            vec!["Team Sync.MD".into(), "sync-engine.rs".into()],
        ));
        let files = selected_files(&state, Some(&ws));
        let decisions = landing_starter_prompts(files, &[])
            .find(|p| p.id == "extract-decisions")
            .unwrap()
            .draft_text(files);
        assert!(decisions.contains("Team Sync.MD"));
        assert!(!decisions.contains("sync-engine.rs"));
        let other_files = selected_files(&state, Some(&other));
        assert!(other_files.is_empty());
        let names: Vec<_> = landing_starter_prompts(other_files, &[])
            .map(|p| p.id)
            .collect();
        assert!(!names.contains(&"extract-decisions"));
        assert!(!names.contains(&"summarize-repo"));
    }
}
