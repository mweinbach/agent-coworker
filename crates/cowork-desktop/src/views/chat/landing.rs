//! New-chat landing surface (`NewChatLanding`): workspace picker, hero composer, and starter prompts.

use rune::{Align, Cursor, El, ScrollSpec, Side, TextEdit, col, el, icon, row, text};
use rune_kit::Kit;

use crate::actions::{Action, ChatAction, NativeAction, ShellAction};
use crate::state::{AppState, WindowMode};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, MenuRow, TileCard};

use super::composer;
use super::icons;
use super::model::landing_starter_prompts;

const LANDING_MAX_WIDTH: f32 = 672.0;
/// Width of the workspace target menu (room for a folder path on the second line).
const LANDING_MENU_WIDTH: f32 = 400.0;
/// Below this width the landing uses its compact layout.
const LANDING_COMPACT_WIDTH: f32 = 520.0;
/// Side padding of the compact layout, so its starter chips can share the available width.
const COMPACT_SIDE_PAD: f32 = 18.0;
const COMPACT_CHIP_GAP: f32 = 8.0;

/// Whether the landing is shown in a narrow surface such as the Quick Chat window, where the
/// full-size greeting and starter cards would wrap and run off the bottom.
fn is_compact(s: &AppState) -> bool {
    s.window_mode == WindowMode::QuickChat || s.shell_ui.viewport_width < LANDING_COMPACT_WIDTH
}

/// Renders the new-chat landing experience when no active thread is open.
pub fn build_landing_view(s: &AppState, k: &Kit, t: &ThemeTokens, overlays: &mut Vec<El>) -> El {
    let selected_ws = composer::resolve_composer_workspace(s, None, true);
    let has_project_ws = selected_ws.is_some_and(|w| !w.one_off_chat);
    let has_draft_input = !s.composer_edit.text.trim().is_empty()
        || s.composer_drafts
            .get(&s.composer_key())
            .is_some_and(|d| !d.attachments.is_empty());
    let compact = is_compact(s);

    let greeting = build_greeting_header(s, k, t, selected_ws, compact);
    let target_picker = build_workspace_target_picker(s, k, t, overlays, selected_ws);
    let hero_composer = composer::build_composer(s, k, t, overlays, true);
    let starters = build_starter_prompts(k, t, has_project_ws, has_draft_input, compact);

    let center_col = col()
        .key("new-chat-landing")
        .w_full()
        .max_w(LANDING_MAX_WIDTH)
        .items_center()
        .gap(if compact { 14.0 } else { 20.0 })
        .child(greeting)
        .child(
            col()
                .w_full()
                .gap(if compact { 8.0 } else { 10.0 })
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_start()
                        .child(target_picker),
                )
                .child(hero_composer),
        )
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
    _s: &AppState,
    _k: &Kit,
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

    let subtitle = match selected_ws {
        Some(ws) if !ws.one_off_chat => format!("Working in {}", ws.name),
        _ => "Choose a workspace folder or start a quick chat.".to_string(),
    };

    col()
        .w_full()
        .items_center()
        .gap(6.0)
        .child(
            text(heading)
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
        .child(text(subtitle).font(t.body).color(t.text_muted))
}

fn build_workspace_target_picker(
    s: &AppState,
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
        .help("Select workspace target")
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
                .font(t.body)
                .color(t.text_base)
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
                Align::Start,
                6.0,
                rows,
                |s: &mut AppState| s.chat_ui.landing_target_open = false,
                k,
                t,
            )
            .label("Workspace target")
            .w(LANDING_MENU_WIDTH),
        );
        motion.polish_pushed_popover(overlays, false);
    }

    trigger
}

fn starter_icon(id: &str) -> &'static rune::Icon {
    match id {
        "summarize-repo" => &icons::BOOK_OPEN,
        "explain-folder" => &icons::COMPASS,
        "find-bugs" => &icons::SCAN_SEARCH,
        "write-tests" => &icons::CHECKLIST,
        "draft-plan" => &icons::CHECKLIST,
        "brainstorm" => &icons::LIGHTBULB,
        "polish-writing" => &icons::PENCIL,
        "explain-concept" => &icons::BOOK_OPEN,
        _ => &icons::MESSAGE_SQUARE,
    }
}

/// The starter prompts as a wrapping grid of cards or, when `compact`, as single-line chips two
/// to a row that share whatever width a narrow surface has.
fn build_starter_prompts(
    k: &Kit,
    t: &ThemeTokens,
    has_workspace: bool,
    hidden: bool,
    compact: bool,
) -> El {
    if hidden {
        return el()
            .key("landing-starters-hidden")
            .w_full()
            .h(136.0)
            .layer_opacity(0.0)
            .disabled(true);
    }
    let prompts = landing_starter_prompts(has_workspace);
    let mut cards: Vec<El> = Vec::with_capacity(prompts.len());

    for prompt in prompts {
        let prompt_text = prompt.prompt.to_string();
        let mut tile = TileCard::new(prompt.label)
            .icon(starter_icon(prompt.id))
            .trailing(
                icon(&icons::ARROW_UP, layout::ICON_SM)
                    .color(t.text_faint)
                    .a11y_hidden(),
            )
            .on_click(move |s: &mut AppState| {
                let key = s.composer_key();
                s.composer_edit = TextEdit::new(&prompt_text);
                s.composer_edit.focused = true;
                s.dispatch(Action::Chat(ChatAction::SetComposerDraftText {
                    key,
                    text: prompt_text.clone(),
                }));
            });
        if !compact {
            tile = tile.subtitle(prompt.detail);
        }
        let card = tile.build(k, t).key(format!("starter:{}", prompt.id));
        let card = if compact {
            card.grow(1.0).min_w(0.0)
        } else {
            card.grow(1.0).min_w(260.0).max_w(331.0)
        };
        let card = card
            .help("Insert starter prompt")
            .press_scale(0.98)
            .scale_motion(k.motion.control);

        cards.push(card);
    }

    if compact {
        // Two chips share each row, so they fit any narrow width without measuring it.
        let mut stack = col().w_full().gap(COMPACT_CHIP_GAP);
        let mut rest = cards;
        while !rest.is_empty() {
            let pair: Vec<El> = rest.drain(..rest.len().min(2)).collect();
            stack = stack.child(row().w_full().gap(COMPACT_CHIP_GAP).children(pair));
        }
        return stack;
    }

    row().w_full().flex_wrap().gap(10.0).children(cards)
}
