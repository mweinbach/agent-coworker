//! Toggles: the settings switch, the grooved segmented control, and a checkbox with a label.

use rune::{Color, El, Spring, row, text};
use rune_kit::{Checkbox, ControlSize, Kit, SegmentedControl, Switch};

use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// The settings switch at Claude's size (a ~36 × 20 capsule with a round knob; accent when on,
/// a soft neutral track when off). Returns the kit's `Switch`, labelled for assistive
/// technology with the label hidden, so chain `.on_toggle(..)`, `.disabled(..)` and `.build(k)`.
pub fn settings_switch(checked: bool, label: impl Into<String>) -> Switch {
    Switch::new(checked)
        .label(label)
        .hide_label()
        .control_size(ControlSize::Mini)
}

/// Builds a `SegmentedControl` with the soft groove ([`segmented_groove`]), shrink-wrapped so
/// column stretch cannot distort it. Runs the sliding indicator on a critically damped spring and
/// clips the groove so the active pill can never overshoot past the track into adjacent controls.
pub fn segmented_control(control: SegmentedControl, k: &Kit) -> El {
    let built = if k.motion.control == Spring::NONE || k.motion.control.bounce == 0.0 {
        control.build(k)
    } else {
        let mut calm = k.clone();
        calm.motion.control = Spring::new(k.motion.control.duration, 0.0);
        control.build(&calm)
    };
    row()
        .shrink()
        .max_w_full()
        .min_w(0.0)
        .child(segmented_groove(k, built).max_w_full().min_w(0.0))
}

/// Re-fills a built `rune_kit::SegmentedControl` with a soft groove so the selected pill (the
/// kit's `bg_base` fill) reads as a raised white (or charcoal) tab, as Claude's toggles do, and
/// clips the groove corners so the indicator stays strictly inside.
pub fn segmented_groove(k: &Kit, built: El) -> El {
    built
        .clip_rounded(layout::RADIUS_SEGMENTED)
        .fill(if k.dark {
            Color::BLACK.alpha(0.24)
        } else {
            k.alpha(k.c.text_base, 0.05)
        })
}

/// A checkbox followed by its label in muted ink (the composer's "Worktree"); the whole line
/// toggles. Checked boxes take the accent.
pub fn checkbox_label(
    checked: bool,
    label: impl Into<String>,
    disabled: bool,
    on_toggle: impl Fn(&mut AppState) + 'static,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let label = label.into();
    Checkbox::new(checked)
        .label(label.clone())
        .hide_label()
        .disabled(disabled)
        .on_toggle(on_toggle)
        .build(k)
        .gap(8.0)
        .child(
            text(label)
                .key("label")
                .font(t.body)
                .color(t.text_muted)
                .a11y_hidden(),
        )
}
