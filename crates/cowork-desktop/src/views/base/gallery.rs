//! The `primitives` headless scene: every base primitive in its states, laid out like the
//! surfaces of the Claude reference screenshots (sidebar, menus, settings sheet, controls).
//! Reachable only through `--scene primitives`; nothing in product navigation opens it.
//!
//! ```bash
//! cargo run -p cowork-desktop --bin cowork-desktop -- --scene primitives --theme light \
//!     --size 1680x1240 --snap /tmp/primitives-light.png
//! ```

use std::sync::atomic::{AtomicBool, Ordering};

use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{ControlSize, Kit, SegmentedControl};

use super::*;
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::{chat::icons as chat_icons, settings::icons as settings_icons, shell::icons};

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Routes the root view to the gallery for the rest of this process (scene setup only).
pub(crate) fn activate() {
    ACTIVE.store(true, Ordering::Relaxed);
}

/// Whether the `primitives` scene is showing.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

fn noop(_: &mut AppState) {}

fn edit_access(s: &mut AppState) -> &mut TextEdit {
    &mut s.sidebar_search_edit
}

/// A faint caption naming the specimen below it.
fn caption(k: &Kit, t: &ThemeTokens, label: &str) -> El {
    text(label.to_string())
        .font(k.ty.small_medium)
        .color(t.text_faint)
        .wrap()
        .w_full()
        .pt(layout::SPACE_SM)
}

/// Builds the gallery page.
pub(crate) fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> El {
    row()
        .key("primitives-gallery")
        .w_full()
        .h_full()
        .fill(t.app_bg)
        .child(sidebar_column(k, t))
        .child(vertical_hairline(t))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .padding(layout::SPACE_XL)
                .gap(layout::SPACE_XL)
                .child(menu_column(k, t))
                .child(settings_column(k, t))
                .child(controls_column(s, k, t)),
        )
}

fn sidebar_column(k: &Kit, t: &ThemeTokens) -> El {
    let plus = ToolbarButton::new(&icons::PLUS, "New project")
        .muted(true)
        .build(k, t);
    let rows = vec![
        NavRow::new("New")
            .icon(&icons::PLUS)
            .selected(true)
            .trailing(Trailing::Shortcut("Cmd+N".into()))
            .on_click(noop)
            .build(k, t),
        NavRow::new("Search")
            .icon(&icons::SEARCH)
            .on_click(noop)
            .build(k, t),
        NavRow::new("Projects")
            .icon(&icons::FOLDER)
            .badge("Beta")
            .on_click(noop)
            .build(k, t),
        NavRow::new("Needs input")
            .icon(&icons::ALERT_TRIANGLE)
            .trailing(Trailing::Detail("2".into()))
            .trailing(Trailing::Dot(t.warning))
            .on_click(noop)
            .build(k, t),
        NavRow::new("More")
            .icon(&icons::MORE_HORIZONTAL)
            .open(true)
            .on_click(noop)
            .build(k, t),
        el().h(layout::SPACE_MD),
        NavHeader::new("Pinned")
            .collapsed(false)
            .action(plus)
            .on_toggle(noop)
            .build(k, t),
        NavRow::new("Apple Silicon Game Porting")
            .icon(&chat_icons::MESSAGE_SQUARE)
            .on_click(noop)
            .build(k, t),
        NavRow::new("Workouts")
            .icon(&chat_icons::MESSAGE_SQUARE)
            .selected(true)
            .on_click(noop)
            .build(k, t),
        NavRow::new("Atlas Management")
            .icon(&icons::FOLDER)
            .trailing(Trailing::Dot(t.accent))
            .on_click(noop)
            .build(k, t),
        NavRow::new("Nested thread")
            .depth(1)
            .trailing(Trailing::Detail("2m".into()))
            .on_click(noop)
            .build(k, t),
        NavRow::new("Archived thread")
            .icon(&chat_icons::MESSAGE_SQUARE)
            .disabled(true)
            .build(k, t),
        el().h(layout::SPACE_MD),
        NavHeader::new("Chats")
            .collapsed(false)
            .on_toggle(noop)
            .build(k, t),
        nav_empty_hint(t, "No chats yet"),
        NavHeader::new("Older")
            .collapsed(true)
            .on_toggle(noop)
            .build(k, t),
        NavRow::new("View all")
            .muted(true)
            .on_click(noop)
            .build(k, t),
    ];
    let account = row()
        .w_full()
        .gap(layout::SPACE_XS)
        .center_y()
        .child(
            el().grow(1.0).min_w(0.0).child(
                NavRow::new("Max · Ultra")
                    .leading(avatar(k, t, "M"))
                    .trailing(Trailing::El(
                        rune::icon(&super::icons::CHEVRON_DOWN, layout::ICON_SM)
                            .color(t.text_muted)
                            .a11y_hidden(),
                    ))
                    .on_click(noop)
                    .build(k, t),
            ),
        )
        .child(ToolbarButton::new(&settings_icons::MONITOR, "Get apps").build(k, t));
    col()
        .key("gallery-sidebar")
        .w(layout::SIDEBAR_DEFAULT_WIDTH)
        .h_full()
        .fill(t.sidebar_bg)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .px(layout::SPACE_SM)
                .pt(layout::SPACE_LG)
                .gap(1.0)
                .children(rows),
        )
        .child(
            col()
                .key("gallery-sidebar-specimens")
                .w_full()
                .px(layout::SPACE_SM)
                .pb(layout::SPACE_LG)
                .gap(layout::SPACE_SM)
                .child(caption(k, t, "Pane header · empty state"))
                .child(pane_specimen(k, t))
                .child(caption(k, t, "Stacked callout (tone glyph, actions)"))
                .child(stacked_callout(k, t)),
        )
        .child(nav_footer(t, account))
}

/// A side pane: header band with toolbar buttons over a centred empty state.
fn pane_specimen(k: &Kit, t: &ThemeTokens) -> El {
    content_card(
        t,
        col()
            .w_full()
            .child(
                PaneHeader::new("Files")
                    .action(ToolbarButton::new(&chat_icons::MAXIMIZE_2, "Expand").build(k, t))
                    .action(ToolbarButton::new(k.glyph.close, "Close").build(k, t))
                    .build(k, t),
            )
            .child(
                EmptyState::new("Open files appear here")
                    .icon(&icons::FOLDER)
                    .subtitle("Pick a file in the tree.")
                    .action(secondary_button("Open folder").on_press(noop).build(k))
                    .build(k, t),
            ),
    )
}

fn menu_column(k: &Kit, t: &ThemeTokens) -> El {
    let account_menu = menu_card(
        k,
        t,
        [
            menu_header(k, t, "max@example.com"),
            MenuRow::new("Settings")
                .icon(&icons::SETTINGS)
                .trailing(Trailing::Shortcut("Cmd+,".into()))
                .on_click(noop)
                .build(k, t),
            MenuRow::new("Usage")
                .icon(&settings_icons::BAR_CHART_3)
                .active(true)
                .on_click(noop)
                .build(k, t),
            MenuRow::new("Send feedback")
                .icon(&chat_icons::MESSAGE_SQUARE)
                .disabled(true)
                .build(k, t),
            MenuRow::new("Learn more")
                .icon(&icons::INFO)
                .trailing(Trailing::Chevron)
                .on_click(noop)
                .build(k, t),
            menu_separator(t),
            MenuRow::new("Get API keys")
                .icon(&settings_icons::KEY)
                .trailing(Trailing::External)
                .on_click(noop)
                .build(k, t),
            MenuRow::new("Edit sidebar…")
                .inset()
                .on_click(noop)
                .build(k, t),
            menu_separator(t),
            MenuRow::new("Delete chat")
                .icon(&settings_icons::TRASH)
                .danger(true)
                .on_click(noop)
                .build(k, t),
        ],
    )
    .w(280.0);

    let environment_menu = menu_card(
        k,
        t,
        [
            MenuRow::new("Agent Coworker")
                .icon(&settings_icons::MONITOR)
                .selected(true)
                .on_click(noop)
                .build(k, t),
            MenuRow::new("CS Atlas")
                .icon(&settings_icons::MONITOR)
                .selected(false)
                .on_click(noop)
                .build(k, t),
            menu_separator(t),
            menu_disclosure_row("Choose environment", true, noop, k, t),
        ],
    )
    .w(280.0);

    let search_edit = TextEdit::new("");
    let nested_menu = surfaces::menu_card_with_header(
        k,
        t,
        menu_search(&search_edit, "Search environments", edit_access, k, t),
        [
            menu_section_label(k, t, "Local"),
            MenuRow::new("This computer").on_click(noop).build(k, t),
            MenuRow::new("Agent Coworker")
                .selected(true)
                .on_click(noop)
                .build(k, t),
            MenuRow::new("More")
                .trailing(Trailing::Count("4".into()))
                .on_click(noop)
                .build(k, t),
            menu_separator(t),
            menu_section_label(k, t, "Cloud"),
            MenuRow::new("Auto")
                .sublabel("Chooses based on repository")
                .on_click(noop)
                .build(k, t),
            MenuRow::new("Default").on_click(noop).build(k, t),
        ],
    )
    .w(280.0);

    col()
        .key("gallery-menus")
        .w(280.0)
        .shrink()
        .gap(layout::SPACE_SM)
        .child(caption(
            k,
            t,
            "Menu card · header, shortcut, active, disabled, chevron, external, inset, danger",
        ))
        .child(account_menu)
        .child(caption(k, t, "Selected check · disclosure row (open)"))
        .child(environment_menu)
        .child(caption(
            k,
            t,
            "Search line · section labels · two-line · count",
        ))
        .child(nested_menu)
        .child(caption(
            k,
            t,
            "Trace · summary · card: note, open command, failed step, diffstat · live",
        ))
        .child(trace_specimen(k, t))
}

/// The activity trace: a collapsed summary, an open group's card, and a live line.
fn trace_specimen(k: &Kit, t: &ThemeTokens) -> El {
    let card = trace_card(
        t,
        [
            TraceNote::new(
                text("I'm going to read the spec first.")
                    .font(trace::trace_font(t))
                    .color(t.text_muted),
            )
            .open(true)
            .on_toggle(noop)
            .build(k, t),
            TraceStep::new("Ran")
                .object("ls…")
                .open(true)
                .on_toggle(noop)
                .body(command_block(k, t, "ls -R ref | head -5"))
                .build(k, t),
            TraceStep::new("Updating plan")
                .status("Failed", Tone::Danger)
                .open(false)
                .on_toggle(noop)
                .build(k, t),
            TraceStep::new("Created")
                .object("toggles.rs")
                .diff_stat(61, 0)
                .open(false)
                .on_toggle(noop)
                .build(k, t),
        ],
    );
    col()
        .key("gallery-trace")
        .w_full()
        .gap(layout::SPACE_SM)
        .child(
            TraceSummary::new("Edited theme.rs, ran 3 commands")
                .diff_stat(38, 13)
                .on_toggle(noop)
                .build(k, t),
        )
        .child(
            TraceSummary::new("Read 8 files, ran a command, updating plan, 1 failed")
                .open(true)
                .on_toggle(noop)
                .build(k, t),
        )
        .child(card)
        .child(
            TraceSummary::new("Running subagent")
                .working(true)
                .meta("33s")
                .open(true)
                .on_toggle(noop)
                .build(k, t),
        )
}

fn settings_column(k: &Kit, t: &ThemeTokens) -> El {
    let field_edit = TextEdit::new("claude");
    let rows = vec![
        SettingRow::new("Branch prefix")
            .description("Added to the start of every branch name Claude creates.")
            .control(
                FilledField::new(&field_edit)
                    .label("Branch prefix")
                    .width(200.0)
                    .on_edit(edit_access)
                    .build(k, t),
            )
            .build(k, t),
        SettingRow::new("Label sessions by status")
            .description("Claude marks each new session as blocked, ready for review, or done.")
            .control(
                settings_switch(true, "Label sessions")
                    .on_toggle(noop)
                    .build(k),
            )
            .build(k, t),
        SettingRow::new("Default transcript view")
            .description("How much detail new sessions show.")
            .control(segmented_control(
                SegmentedControl::new(&["Normal", "Thinking", "Verbose"], Some(1))
                    .label("Transcript view")
                    .fit(),
                k,
            ))
            .build(k, t),
        SettingRow::new("Code theme and font")
            .description("Change how code looks in files, diffs, and the terminal.")
            .control(secondary_button("Open Appearance").on_press(noop).build(k))
            .build(k, t),
        SettingRow::new("Dynamic workflows")
            .leading(monogram_tile(
                t,
                layout::ROW_ICON,
                text("A").font(k.ty.text_xsmall).color(t.text_muted),
            ))
            .badge("Local only")
            .description("Let Claude run several agents at once on complex tasks.")
            .control(
                settings_switch(false, "Dynamic workflows")
                    .on_toggle(noop)
                    .build(k),
            )
            .build(k, t),
        SettingRow::new("When you ask for an unrelated task")
            .badge("Local only")
            .description("What happens when you ask for something the session isn't working on.")
            .control(
                SelectTrigger::new(Some("Always do it here"))
                    .label("Unrelated task")
                    .width(200.0)
                    .on_click(noop)
                    .build(k, t),
            )
            .build(k, t),
        SettingRow::new("Locked setting")
            .meta("Managed by your organization (faint meta line).")
            .control(
                settings_switch(true, "Locked setting")
                    .disabled(true)
                    .build(k),
            )
            .build(k, t),
        SettingRow::new("Delete all chats")
            .danger(true)
            .description("Removes every local transcript. This cannot be undone.")
            .control(danger_button("Delete…").on_press(noop).build(k))
            .build(k, t),
    ];

    let tile = |label: &str| {
        monogram_tile(
            t,
            layout::LIST_TILE,
            text(label.to_string())
                .font(k.ty.small_medium)
                .color(t.text_muted),
        )
    };
    let providers = vec![
        ListRow::new("Google")
            .leading(tile("G"))
            .subtitle("Click to configure credentials or sign in")
            .trailing(Trailing::Badge("Not configured".into()))
            .trailing(Trailing::Chevron)
            .on_click(noop)
            .build(k, t),
        ListRow::new("Anthropic")
            .leading(tile("A"))
            .subtitle("Signed in as max@example.com")
            .trailing(Trailing::El(status_badge(k, t, "Connected", Tone::Success)))
            .trailing(Trailing::Chevron)
            .selected(true)
            .on_click(noop)
            .build(k, t),
        ListRow::new("Local runtime")
            .leading(tile("LR"))
            .subtitle("Unavailable on this machine")
            .trailing(Trailing::El(status_badge(k, t, "Failed", Tone::Danger)))
            .disabled(true)
            .build(k, t),
    ];

    let header = PaneHeader::new("Settings")
        .action(ToolbarButton::new(k.glyph.close, "Close settings").build(k, t))
        .build(k, t);
    let body = col()
        .w_full()
        .px(layout::SPACE_XL)
        .pt(layout::SPACE_LG)
        .pb(layout::SPACE_LG)
        .gap(layout::SPACE_XS)
        .child(page_title(t, "Claude Code"))
        .child(setting_group(t, rows))
        .child(el().h(layout::SPACE_LG))
        .child(
            SectionHeader::new("Available providers")
                .description("Expand any provider to enter an API key or sign in.")
                .action(count_badge(k, t, "3"))
                .build(k, t),
        )
        .child(el().h(layout::SPACE_SM))
        .child(setting_group(t, providers));

    col()
        .key("gallery-settings")
        .w(600.0)
        .shrink()
        .gap(layout::SPACE_SM)
        .child(caption(
            k,
            t,
            "Dialog sheet · pane header · page title · setting rows · list rows",
        ))
        .child(dialog_sheet(k, t, col().w_full().child(header).child(body)))
        .child(caption(
            k,
            t,
            "Tone banners · one line · detail and trailing control",
        ))
        .child(Banner::new(Tone::Danger, "Couldn't save the API key.").build(k, t))
        .child(
            Banner::new(Tone::Warning, "Reconnecting to workspace (attempt 2/5)…")
                .detail("Live turns resume once connected.")
                .trailing(
                    secondary_button("Restart server")
                        .control_size(ControlSize::Small)
                        .on_press(noop)
                        .build(k),
                )
                .build(k, t),
        )
}

fn stacked_callout(k: &Kit, t: &ThemeTokens) -> El {
    Callout::new("Server unavailable")
        .icon(&icons::ALERT_TRIANGLE)
        .tone(Tone::Danger)
        .description("The workspace server stopped responding.")
        .action(
            primary_button("Retry")
                .control_size(ControlSize::Small)
                .on_press(noop)
                .build(k),
        )
        .action(
            ghost_button("Open Settings")
                .control_size(ControlSize::Small)
                .on_press(noop)
                .build(k),
        )
        .build(k, t)
}

fn controls_column(s: &AppState, k: &Kit, t: &ThemeTokens) -> El {
    let sizes = [
        ("Small", ControlSize::Small),
        ("Regular", ControlSize::Regular),
        ("Large", ControlSize::Large),
    ];
    let mut button_rows = Vec::new();
    for (name, size) in sizes {
        button_rows.push(
            row()
                .gap(layout::SPACE_SM)
                .center_y()
                .child(
                    primary_button("Primary")
                        .control_size(size)
                        .on_press(noop)
                        .build(k),
                )
                .child(
                    secondary_button(name)
                        .control_size(size)
                        .on_press(noop)
                        .build(k),
                )
                .child(
                    ghost_button("Ghost")
                        .control_size(size)
                        .on_press(noop)
                        .build(k),
                )
                .child(
                    danger_button("Delete")
                        .control_size(size)
                        .on_press(noop)
                        .build(k),
                ),
        );
    }
    button_rows.push(
        row()
            .gap(layout::SPACE_SM)
            .center_y()
            .child(primary_button("Primary").disabled(true).build(k))
            .child(secondary_button("Disabled").disabled(true).build(k))
            .child(quiet_button("Quiet").on_press(noop).build(k))
            .child(LinkButton::new("What's new").on_click(noop).build(k, t)),
    );
    button_rows.push(
        row()
            .gap(layout::SPACE_XS)
            .center_y()
            .child(ToolbarButton::new(&icons::TERMINAL, "Terminal").build(k, t))
            .child(ToolbarButton::new(&chat_icons::GLOBE, "Browser").build(k, t))
            .child(
                ToolbarButton::new(&icons::FOLDER, "Files")
                    .toggled(true)
                    .build(k, t),
            )
            .child(
                ToolbarButton::new(&icons::MORE_HORIZONTAL, "More")
                    .open(false)
                    .build(k, t),
            )
            .child(
                ToolbarButton::new(&icons::CLOCK, "History")
                    .muted(true)
                    .build(k, t),
            )
            .child(
                ToolbarButton::new(&icons::PIN, "Pin")
                    .disabled(true)
                    .build(k, t),
            ),
    );

    let value = TextEdit::new("claude");
    let notes = TextEdit::new("");
    let mut focused = TextEdit::new("");
    focused.focused = true;
    let query = TextEdit::new("anthropic");
    let fields = col()
        .w_full()
        .gap(layout::SPACE_SM)
        .child(
            FilledField::new(&value)
                .label("Branch prefix")
                .on_edit(edit_access)
                .build(k, t),
        )
        .child(
            search_field(&focused, "Filter, or ? to search in files")
                .on_edit(edit_access)
                .build(k, t),
        )
        .child(
            search_field(&query, "Search providers")
                .on_edit(edit_access)
                .on_clear(|_, _| {})
                .build(k, t),
        )
        .child(
            FilledInput::new(
                rune_kit::TextInput::new(&value)
                    .label("API key")
                    .secure()
                    .on_edit(edit_access),
                &value,
            )
            .invalid(true)
            .build(k, t),
        )
        .child(filled_text_area(
            rune_kit::TextArea::new(&notes)
                .label("Instructions")
                .placeholder("Multi-line filled field")
                .auto_grow(1, 3)
                .on_edit(edit_access),
            &notes,
            k,
            t,
        ))
        .child(
            row()
                .gap(layout::SPACE_SM)
                .child(
                    SelectTrigger::new(Some("Default"))
                        .label("Output style")
                        .width(150.0)
                        .on_click(noop)
                        .build(k, t),
                )
                .child(
                    SelectTrigger::new(Some("Open"))
                        .label("Open select")
                        .open(true)
                        .on_click(noop)
                        .build(k, t),
                )
                .child(
                    SelectTrigger::new(None::<String>)
                        .placeholder("Choose…")
                        .on_click(noop)
                        .build(k, t),
                ),
        );

    let mut layer = Vec::new();
    let kit_select = filled_select(
        s,
        rune_kit::Select::new("gallery-kit-select", &["Kit select", "Other"])
            .label("Kit select")
            .width(150.0)
            .current(Some("Kit select")),
        k,
        t,
        &mut layer,
    );
    let fields = fields.child(
        row()
            .gap(layout::SPACE_SM)
            .center_y()
            .child(kit_select)
            .child(
                disclosure_button("Show", true, false, k)
                    .on_press(noop)
                    .build(k),
            ),
    );

    let toggles = row()
        .gap(layout::SPACE_LG)
        .center_y()
        .child(settings_switch(true, "On").on_toggle(noop).build(k))
        .child(settings_switch(false, "Off").on_toggle(noop).build(k))
        .child(checkbox_label(true, "Worktree", false, noop, k, t))
        .child(checkbox_label(false, "Worktree", false, noop, k, t));

    let badges = row()
        .gap(layout::SPACE_SM)
        .center_y()
        .child(soft_badge(k, t, "Beta"))
        .child(status_badge(k, t, "New", Tone::Accent))
        .child(status_badge(k, t, "Connected", Tone::Success))
        .child(status_badge(k, t, "Expiring", Tone::Warning))
        .child(status_badge(k, t, "Failed", Tone::Danger))
        .child(count_badge(k, t, "4"))
        .child(status_dot(t.accent))
        .child(status_dot(t.warning))
        .child(shortcut_hint(k, t, "Cmd+,"));
    let status_badges = row()
        .gap(layout::SPACE_SM)
        .center_y()
        .child(status_badge_with_icon(
            k,
            t,
            "Running",
            Tone::Accent,
            &chat_icons::CIRCLE_DASHED,
        ))
        .child(status_badge_with_icon(
            k,
            t,
            "Completed",
            Tone::Success,
            &chat_icons::CHECK_CIRCLE,
        ))
        .child(monogram_tile(
            t,
            layout::ROW_ICON,
            text("G").font(k.ty.text_xsmall).color(t.text_muted),
        ));

    let preview = col()
        .w_full()
        .h_full()
        .px(layout::SPACE_LG)
        .pt(layout::SPACE_LG)
        .gap(6.0)
        .child(preview_line(t, 0.7))
        .child(preview_line(t, 0.9))
        .child(preview_line(t, 0.6));
    let tiles = row()
        .w_full()
        .gap(layout::SPACE_MD)
        .child(
            el().grow(1.0).min_w(0.0).child(
                TileCard::new("Daily todo")
                    .meta("11h ago")
                    .preview(preview)
                    .on_click(noop)
                    .build(k, t),
            ),
        )
        .child(
            el().grow(1.0).min_w(0.0).child(
                TileCard::new("Draft a plan")
                    .icon(&chat_icons::CHECKLIST)
                    .subtitle("Turn an idea into next steps")
                    .on_click(noop)
                    .build(k, t),
            ),
        );

    col()
        .key("gallery-controls")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .gap(layout::SPACE_SM)
        .child(caption(
            k,
            t,
            "Buttons · Small / Regular / Large · disabled · quiet · link",
        ))
        .children(button_rows)
        .child(caption(
            k,
            t,
            "Fields · value · focused search · clear · configured input (secure, invalid) · text area · select triggers · kit select · disclosure",
        ))
        .child(fields)
        .child(caption(k, t, "Switches · checkboxes"))
        .child(toggles)
        .child(caption(
            k,
            t,
            "Badges · dots · shortcut hint · glyph status · monogram tile",
        ))
        .child(badges)
        .child(status_badges)
        .child(caption(k, t, "Tile cards"))
        .child(tiles)
        .child(caption(
            k,
            t,
            "Card heading · inset hairlines · soft well · inline soft callout",
        ))
        .child(card_internals(k, t))
        .child(
            Callout::new("This chat is locked while its task is active.")
                .icon(&chat_icons::LOCK)
                .description("Audit dependency updates")
                .action(
                    primary_button("Open task")
                        .control_size(ControlSize::Small)
                        .on_press(noop)
                        .build(k),
                )
                .inline()
                .soft()
                .build(k, t),
        )
}

/// A content card assembled from the card internals: heading line with a count, rows with
/// inset hairlines between them, a soft well.
fn card_internals(k: &Kit, t: &ThemeTokens) -> El {
    let file_row = |name: &str| {
        row()
            .w_full()
            .px(layout::SPACE_SM)
            .py(6.0)
            .child(text(name.to_string()).font(t.body).color(t.text_base))
    };
    content_card(
        t,
        col()
            .w_full()
            .padding(layout::SPACE_MD)
            .gap(layout::SPACE_XS)
            .child(
                card_heading(k, t, Some(&chat_icons::FILE_TEXT), "Artifacts")
                    .child(count_badge(k, t, "2")),
            )
            .children(hairline_separated(
                t,
                [file_row("plan.md"), file_row("notes.md")],
            ))
            .child(soft_well(
                t,
                el().w_full().h(28.0).px(layout::SPACE_SM).center_y().child(
                    text("Preview in a soft well")
                        .font(t.body)
                        .color(t.text_muted),
                ),
            )),
    )
}

fn preview_line(t: &ThemeTokens, frac: f32) -> El {
    el().w(120.0 * frac).h(6.0).radius(3.0).fill(t.border)
}
