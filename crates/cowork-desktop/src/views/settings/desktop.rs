//! Desktop settings page (`apps/desktop/src/ui/settings/pages/DesktopPage.tsx`).

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::str::FromStr;

use rune::{Shortcut, col, el, memo, row, text};
use rune_kit::{Kit, SegmentedControl, ShortcutRecorder, ShortcutRecorderState};

use crate::actions::{Action, SettingsAction, ShellAction};
use crate::motion::MotionStyle;
use crate::state::{AppState, desktop_feature_env_override};
use crate::theme::{self, AccentPalette, ThemePreference, ThemeTokens};
use crate::views::base::{
    Banner, SettingRow, Tone, ghost_button, secondary_button, segmented_control, settings_switch,
};
use crate::views::settings::experiments::is_flag_enabled;
use crate::views::settings::primitives::{
    Section, settings_page, theme_memo_sig, update_desktop_settings,
};
use crate::views::settings::shell::PageContent;

/// Canonical default Quick Chat global accelerator matching Electron `quickChatShortcut.ts`.
pub const DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR: &str = "CommandOrControl+Shift+Space";

/// Parses an Electron-style or canonical Rune accelerator string into `rune::Shortcut`.
pub fn parse_quick_chat_accelerator(raw: &str) -> Option<Shortcut> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let lower = part.to_ascii_lowercase();
            match lower.as_str() {
                "commandorcontrol" | "cmdorctrl" => "mod".to_string(),
                "command" | "cmd" => "super".to_string(),
                _ => lower,
            }
        })
        .collect::<Vec<_>>()
        .join("+");
    Shortcut::from_str(&normalized).ok()
}

/// Converts a recorded `rune::Shortcut` into a normalized accelerator string compatible
/// with both `parse_quick_chat_accelerator` and Electron's shortcut registry.
pub fn shortcut_to_accelerator(shortcut: &Shortcut) -> String {
    let mods = shortcut.modifiers();
    let mut parts: Vec<String> = Vec::new();
    if mods.cmd {
        parts.push("CommandOrControl".to_string());
    }
    if mods.ctrl && (!mods.cmd || cfg!(target_os = "macos")) {
        parts.push("Control".to_string());
    }
    if mods.logo && !cfg!(target_os = "macos") {
        parts.push("Super".to_string());
    }
    if mods.alt {
        parts.push("Option".to_string());
    }
    if mods.shift {
        parts.push("Shift".to_string());
    }
    let raw = shortcut.to_string();
    if let Some(key_part) = raw
        .rsplit('+')
        .next()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        let formatted_key = match key_part.to_ascii_lowercase().as_str() {
            "space" => "Space".to_string(),
            other if other.len() == 1 => other.to_ascii_uppercase(),
            other => other.to_string(),
        };
        parts.push(formatted_key);
    }
    parts.join("+")
}

/// Formats an Electron accelerator string into a human-friendly platform shortcut badge.
pub fn format_quick_chat_shortcut_label(accelerator: &str) -> String {
    let trimmed = accelerator.trim();
    if trimmed.is_empty() {
        return "Unset".to_string();
    }

    let mac = cfg!(target_os = "macos");
    let parts: Vec<String> = trimmed
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "commandorcontrol" | "cmdorctrl" | "command" | "cmd" | "super" | "meta" => {
                if mac { "⌘" } else { "Ctrl" }.to_string()
            }
            "control" | "ctrl" => if mac { "⌃" } else { "Ctrl" }.to_string(),
            "alt" | "option" => if mac { "⌥" } else { "Alt" }.to_string(),
            "shift" => if mac { "⇧" } else { "Shift" }.to_string(),
            "space" => "Space".to_string(),
            "arrowup" | "up" => "↑".to_string(),
            "arrowdown" | "down" => "↓".to_string(),
            "arrowleft" | "left" => "←".to_string(),
            "arrowright" | "right" => "→".to_string(),
            other if other.len() == 1 => other.to_ascii_uppercase(),
            _ => part.to_string(),
        })
        .collect();

    if mac {
        parts.join(" ")
    } else {
        parts.join("+")
    }
}

fn toggle_quick_chat_icon(s: &mut AppState) {
    update_desktop_settings(s, |next| {
        next.quick_chat_icon_enabled = !next.quick_chat_icon_enabled;
    });
}

fn optional_features(s: &AppState, k: &Kit, t: &ThemeTokens) -> rune::El {
    let features = [
        (
            "tasks",
            "Tasks (Deprecated)",
            "Deprecated: track work across conversations and review task results. Off by default and slated for removal or replacement. Restart Cowork to apply changes to open workspaces.",
        ),
        (
            "canvas",
            "Canvas",
            "Edit documents alongside your conversation.",
        ),
        (
            "remoteAccess",
            "Remote access",
            "Show the Remote access page in Settings. Start pairing there when you want to connect a phone.",
        ),
    ];
    Section::new()
        .title("Optional features")
        .children(features.into_iter().map(|(id, label, description)| {
            let enabled = is_flag_enabled(s, id);
            let blocked = if desktop_feature_env_override(id).is_some() {
                Some("Controlled by an environment variable.")
            } else if id == "remoteAccess" && s.remote_access.running {
                Some("Stop the current session in Remote access before hiding this page.")
            } else if id == "canvas" && s.has_unsaved_canvas_edits() {
                Some("Save or discard your Canvas changes before turning it off.")
            } else {
                None
            };
            let toggle = settings_switch(enabled, label)
                .disabled(blocked.is_some())
                .on_toggle(move |s: &mut AppState| {
                    s.dispatch(Action::Settings(SettingsAction::SetFeatureFlag {
                        flag_id: id.to_owned(),
                        enabled: !enabled,
                    }));
                })
                .build(k)
                .key(format!("desktop-feature-{id}"));
            let mut row = SettingRow::new(label)
                .description(description)
                .control(toggle);
            if let Some(reason) = blocked {
                row = row.meta(reason);
            }
            row.build(k, t)
        }))
        .build(k, t)
}

/// Renders the Desktop settings page.
pub fn view(s: &AppState, k: &Kit, t: &ThemeTokens) -> PageContent {
    let ds = &s.desktop_settings;
    let menu_bar_available = is_flag_enabled(s, "menuBar");
    let shortcut_label = format_quick_chat_shortcut_label(&ds.quick_chat_shortcut);
    let is_default_shortcut =
        ds.quick_chat_shortcut.trim() == DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR;

    let open_quick_chat_btn = secondary_button("Open quick chat")
        .on_press(|s: &mut AppState| {
            s.dispatch(Action::Shell(ShellAction::OpenQuickChatWindow));
        })
        .build(k);

    let mut quick_chat_section = Section::new()
        .title("Quick chat")
        .description("Open the lighter-weight floating chat surface without bringing the full app window forward.")
        .action(open_quick_chat_btn);

    let icon_row = SettingRow::new("Show quick chat icon")
        .description(
            "Keep the compact popup available from the macOS menu bar or Windows/Linux system tray.",
        )
        .control(settings_switch(ds.quick_chat_icon_enabled, "Show quick chat icon")
            .disabled(!menu_bar_available)
            .on_toggle(toggle_quick_chat_icon)
            .build(k));
    let icon_row = if !menu_bar_available {
        icon_row.meta(if s.is_packaged {
            "Quick chat icon support is unavailable in this build."
        } else {
            "Enable the Menu bar / tray feature flag to show the icon."
        })
    } else {
        icon_row
    };
    quick_chat_section = quick_chat_section.child(icon_row.build(k, t));

    if menu_bar_available {
        quick_chat_section = quick_chat_section.child(
            SettingRow::new("Enable global shortcut")
                .description(format!("Shortcut: {shortcut_label}"))
                .control(
                    settings_switch(ds.quick_chat_shortcut_enabled, "Enable quick chat shortcut")
                        .on_toggle(|s: &mut AppState| {
                            update_desktop_settings(s, |next| {
                                next.quick_chat_shortcut_enabled =
                                    !next.quick_chat_shortcut_enabled;
                            });
                        })
                        .build(k),
                )
                .build(k, t),
        );

        let recorder_view = if s.settings_ui.quick_chat_recorder.is_recording()
            || s.settings_ui.quick_chat_recorder.error().is_some()
            || s.settings_ui.quick_chat_synced_accel.as_deref()
                == Some(ds.quick_chat_shortcut.as_str())
        {
            s.settings_ui.quick_chat_recorder.clone()
        } else {
            ShortcutRecorderState::new(parse_quick_chat_accelerator(&ds.quick_chat_shortcut))
        };

        let recorder = ShortcutRecorder::new(
            "quick-chat-shortcut-recorder",
            &recorder_view,
            |s: &mut AppState| &mut s.settings_ui.quick_chat_recorder,
        )
        .label("Quick chat global shortcut")
        .width(260.0)
        .on_change(|s: &mut AppState, next: Option<&Shortcut>, _tx| {
            let accel = next.map(shortcut_to_accelerator).unwrap_or_default();
            s.settings_ui.quick_chat_synced_accel = Some(accel.clone());
            s.settings_ui.quick_chat_shortcut_error = None;
            update_desktop_settings(s, |settings| {
                settings.quick_chat_shortcut = accel.clone();
            });
            Ok(())
        })
        .build(k);

        let reset_btn = secondary_button("Use default")
            .disabled(is_default_shortcut)
            .on_press(|s: &mut AppState| {
                let default_accel = DEFAULT_QUICK_CHAT_SHORTCUT_ACCELERATOR.to_string();
                s.settings_ui.quick_chat_recorder =
                    ShortcutRecorderState::new(parse_quick_chat_accelerator(&default_accel));
                s.settings_ui.quick_chat_synced_accel = Some(default_accel.clone());
                s.settings_ui.quick_chat_shortcut_error = None;
                update_desktop_settings(s, |next| {
                    next.quick_chat_shortcut = default_accel;
                });
            })
            .build(k);

        let clear_btn = ghost_button("Clear")
            .disabled(ds.quick_chat_shortcut.trim().is_empty())
            .on_press(|s: &mut AppState| {
                s.settings_ui.quick_chat_recorder = ShortcutRecorderState::new(None);
                s.settings_ui.quick_chat_synced_accel = Some(String::new());
                s.settings_ui.quick_chat_shortcut_error = None;
                update_desktop_settings(s, |next| {
                    next.quick_chat_shortcut.clear();
                });
            })
            .build(k);

        let mut shortcut_body = col()
            .w_full()
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .flex_wrap()
                    .child(recorder)
                    .child(reset_btn)
                    .child(clear_btn),
            )
            .child(
                text(
                    "Click the recorder and press a modifier combination. Press Escape to cancel or Backspace to clear.",
                )
                .font(t.body)
                .color(t.text_muted)
                .wrap(),
            );

        if let Some(err) = s
            .quick_chat_shortcut_error
            .as_deref()
            .or(s.settings_ui.quick_chat_shortcut_error.as_deref())
            .filter(|msg| !msg.trim().is_empty())
        {
            shortcut_body = shortcut_body.child(Banner::new(Tone::Danger, err).build(k, t));
        }

        quick_chat_section = quick_chat_section.child(
            SettingRow::new("Change shortcut")
                .description("Global accelerator registered for summoning the Quick Chat window.")
                .body(shortcut_body)
                .build(k, t),
        );
    }

    let theme_idx = match ds.theme {
        ThemePreference::System => 0,
        ThemePreference::Light => 1,
        ThemePreference::Dark => 2,
    };
    let accent_idx = AccentPalette::ALL
        .iter()
        .position(|p| *p == ds.accent_palette)
        .unwrap_or(2);
    let motion_idx = MotionStyle::ALL
        .iter()
        .position(|style| *style == ds.motion_style)
        .unwrap_or(0);
    let os_rt = s.shell_ui.os_accessibility.reduced_transparency.get();
    let os_hc = s.shell_ui.os_accessibility.high_contrast.get();
    let os_rm = s.shell_ui.os_accessibility.reduced_motion.get();
    let platform = s.effective_desktop_platform();
    let show_menu_bar_row = platform.is_linux();

    let mut app_h = DefaultHasher::new();
    (
        theme_memo_sig(s, t),
        theme_idx,
        accent_idx,
        motion_idx,
        show_menu_bar_row,
        ds.show_menu_bar,
        ds.reduced_transparency,
        ds.high_contrast,
        ds.reduce_motion,
        os_rt,
        os_hc,
        os_rm,
    )
        .hash(&mut app_h);

    let appearance_el = memo("settings-desktop-appearance", app_h.finish(), || {
        let theme_picker = segmented_control(
            SegmentedControl::new(&["System", "Light", "Dark"], Some(theme_idx))
                .label("Theme")
                .fit()
                .on_pick(|s: &mut AppState, idx, tx| {
                    let next = match idx {
                        1 => ThemePreference::Light,
                        2 => ThemePreference::Dark,
                        _ => ThemePreference::System,
                    };
                    s.dispatch_tx(Action::Shell(ShellAction::SetTheme(next)), tx);
                }),
            k,
        );

        let accent_labels: Vec<&'static str> =
            AccentPalette::ALL.iter().map(|p| p.label()).collect();
        let accent_swatches =
            row()
                .items_center()
                .gap(4.0)
                .a11y_hidden()
                .children(AccentPalette::ALL.iter().map(|&palette| {
                    let swatch =
                        theme::accent_tokens(palette, t.dark, s.effective_high_contrast()).accent;
                    let active = palette == ds.accent_palette;
                    let dot_size = if active { 12.0 } else { 10.0 };
                    el().size(12.0, 12.0).center().child(
                        el().size(dot_size, dot_size)
                            .radius(theme::layout::RADIUS_PILL)
                            .fill(swatch)
                            .border(1.0, if active { t.text_base } else { t.border_muted }),
                    )
                }));
        let accent_picker =
            row()
                .items_center()
                .gap(10.0)
                .child(accent_swatches)
                .child(segmented_control(
                    SegmentedControl::new(&accent_labels, Some(accent_idx))
                        .label("Accent color")
                        .fit()
                        .on_pick(|s: &mut AppState, idx, tx| {
                            if let Some(&palette) = AccentPalette::ALL.get(idx) {
                                s.dispatch_tx(
                                    Action::Settings(SettingsAction::SetAccentPalette(palette)),
                                    tx,
                                );
                            }
                        }),
                    k,
                ));

        let motion_labels: Vec<&'static str> = MotionStyle::ALL.iter().map(|m| m.label()).collect();
        let motion_picker = segmented_control(
            SegmentedControl::new(&motion_labels, Some(motion_idx))
                .label("Motion style")
                .fit()
                .on_pick(|s: &mut AppState, idx, tx| {
                    if let Some(&style) = MotionStyle::ALL.get(idx) {
                        s.dispatch_tx(Action::Settings(SettingsAction::SetMotionStyle(style)), tx);
                    }
                }),
            k,
        );

        let mut appearance_section = Section::new()
            .title("Appearance & motion")
            .description("Customize window appearance, accent palette, contrast, and motion across desktop surfaces.")
            .child(
                SettingRow::new("Theme")
                    .description("Follow your OS color scheme or force light or dark appearance.")
                    .control(theme_picker)
                    .build(k, t),
            )
            .child(
                SettingRow::new("Accent color")
                    .description(ds.accent_palette.description())
                    .control(accent_picker)
                    .build(k, t),
            )
            .child(
                SettingRow::new("Motion style")
                    .description(ds.motion_style.description())
                    .control(motion_picker)
                    .build(k, t),
            );

        if show_menu_bar_row {
            appearance_section = appearance_section.child(
                SettingRow::new("Show menu bar")
                    .description("When off, press Alt or F10 to show it.")
                    .control(
                        settings_switch(ds.show_menu_bar, "Show menu bar")
                            .on_toggle(|s: &mut AppState| {
                                let next = !s.desktop_settings.show_menu_bar;
                                s.dispatch(Action::Shell(ShellAction::SetShowMenuBar(next)));
                            })
                            .build(k),
                    )
                    .build(k, t),
            );
        }

        let mut rt_row = SettingRow::new("Reduce transparency")
            .description(
                "Use solid opaque sidebar and overlay fills in place of translucent glass.",
            )
            .control(
                settings_switch(ds.reduced_transparency, "Reduce transparency")
                    .on_toggle(|s: &mut AppState| {
                        update_desktop_settings(s, |next| {
                            next.reduced_transparency = !next.reduced_transparency;
                        });
                    })
                    .build(k),
            );
        if os_rt && !ds.reduced_transparency {
            rt_row = rt_row.meta("Active via system accessibility settings.");
        }

        let mut hc_row = SettingRow::new("High contrast")
            .description("Increase borders and surface separation for stronger visual contrast.")
            .control(
                settings_switch(ds.high_contrast, "High contrast")
                    .on_toggle(|s: &mut AppState| {
                        update_desktop_settings(s, |next| {
                            next.high_contrast = !next.high_contrast;
                        });
                    })
                    .build(k),
            );
        if os_hc && !ds.high_contrast {
            hc_row = hc_row.meta("Active via system accessibility settings.");
        }

        let mut rm_row = SettingRow::new("Reduce motion")
            .description("Minimize spring and layout transitions throughout the desktop interface.")
            .control(
                settings_switch(ds.reduce_motion, "Reduce motion")
                    .on_toggle(|s: &mut AppState| {
                        update_desktop_settings(s, |next| {
                            next.reduce_motion = !next.reduce_motion;
                        });
                    })
                    .build(k),
            );
        if os_rm && !ds.reduce_motion {
            rm_row = rm_row.meta("Active via system accessibility settings.");
        }

        appearance_section
            .child(rt_row.build(k, t))
            .child(hc_row.build(k, t))
            .child(rm_row.build(k, t))
            .build(k, t)
    });

    PageContent::simple(settings_page(vec![
        quick_chat_section.build(k, t),
        appearance_el,
        optional_features(s, k, t),
    ]))
}
