//! Optional activity indicators, adapted from Jakub Antalik's MIT-licensed
//! Libraries.dev `thinking-orbs` (a1b5bde). See LICENSE.

mod orb;

pub use orb::{OrbSize, ThinkingOrb};

use rune::{El, ScrollSpec, col, row, text};

use super::{hairline, trace, working_dots};
use crate::{state::AppState, theme::ThemeTokens};

/// `--scene activity`: compare all presets in isolation without starting a
/// thread or persisting a preference.
pub(crate) fn gallery(state: &AppState, t: &ThemeTokens) -> El {
    let reduced = state.effective_reduce_motion();
    let elapsed = (!reduced).then_some(state.app_elapsed_secs);
    let title = |s| text(s).font(t.title).color(t.text_base);
    let caption = |s| text(s).font(t.ui_small).color(t.text_muted);
    let working = |indicator| {
        row()
            .center_y()
            .child(row().w(trace::WORKING_SLOT).child(indicator))
            .child(
                text("Working")
                    .font(trace::trace_font(t))
                    .color(t.text_muted),
            )
    };
    let center = |child| row().center_y().justify_center().child(child);
    let mut orbs = col()
        .w_full()
        .max_w(560.0)
        .gap(4.0)
        .child(
            row()
                .center_y()
                .h(40.0)
                .child(title("Thinking orbs").grow(1.0))
                .child(caption("Original"))
                .child(row().w(118.0).px(12.0).child(working(working_dots(t)))),
        )
        .child(
            row()
                .equal_columns(4)
                .h(28.0)
                .center_y()
                .child(caption("Variant"))
                .child(center(caption("64 pt")))
                .child(center(caption("32 pt")))
                .child(caption("In chat · 20 pt")),
        );
    for orb in ThinkingOrb::ALL {
        let build = |size| orb.build(size, t, elapsed);
        orbs = orbs.child(hairline(t)).child(
            row()
                .key(orb.label())
                .equal_columns(4)
                .center_y()
                .h(64.0)
                .child(text(orb.label()).font(t.body).color(t.text_base))
                .child(center(build(OrbSize::Large)))
                .child(center(build(OrbSize::Medium)))
                .child(working(build(OrbSize::Inline))),
        );
    }

    col()
        .w_full()
        .h_full()
        .fill(t.app_bg)
        .child(
            row()
                .h(crate::theme::layout::SHELL_TOOLBAR_HEIGHT)
                .window_drag(),
        )
        .child(
            col()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    row()
                        .w_full()
                        .justify_center()
                        .px(32.0)
                        .py(16.0)
                        .child(orbs),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn gallery_renders_orbs_and_reduced_motion_rests() {
        let mut state = AppState::default();
        crate::scene_activity(&mut state);
        assert!(state.activity_preview);
        state.desktop_settings.reduce_motion = true;
        let mut rt = Runtime::new(
            state,
            crate::root_view,
            (1200.0, 840.0),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        for mode in ThinkingOrb::ALL {
            assert!(rt.presented(mode.label()).is_some());
        }
        assert!(!rt.update_if(|state, tx| crate::poll_app(state, 1.0 / 60.0, tx)));
        assert!(!rt.frame(1.0 / 60.0));
        assert!(rt.wake_deadline().is_none());
    }
}
