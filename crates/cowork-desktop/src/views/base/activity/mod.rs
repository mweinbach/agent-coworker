//! Optional activity indicators, adapted from Jakub Antalik's MIT-licensed
//! Libraries.dev `thinking-orbs` and `border-beam` (a1b5bde). See LICENSE.

mod beam;
mod orb;

pub use beam::{BeamLook, BeamPalette, BeamStyle, BorderBeam};
pub use orb::{OrbSize, ThinkingOrb};

use rune::{El, ScrollSpec, col, row, text};
use rune_kit::Kit;

use super::{ghost_button, hairline, secondary_button, trace, working_dots};
use crate::{state::AppState, theme::ThemeTokens};

/// `--scene activity`: compare all presets in isolation without starting a
/// thread or persisting a preference.
pub(crate) fn gallery(state: &AppState, kit: &Kit, t: &ThemeTokens, palette: BeamPalette) -> El {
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

    let beam_header = col()
        .gap(4.0)
        .child(row().center_y().h(40.0).child(title("Border beams")))
        .child(
            row()
                .equal_columns(2)
                .gap(32.0)
                .h(28.0)
                .child(center(caption("Glow")))
                .child(center(caption("Dither"))),
        );
    let mut beams = col().gap(16.0).child(beam_header);
    for (style, label) in [
        (BeamStyle::Small, "Small"),
        (BeamStyle::Medium, "Medium"),
        (BeamStyle::Line, "Line"),
        (BeamStyle::PulseInner, "Pulse inside"),
        (BeamStyle::PulseOutside, "Pulse outside"),
    ] {
        let sample = |look| {
            let beam = BorderBeam {
                look,
                palette,
                ..BorderBeam::new(style)
            };
            let card = center(text(label).font(t.body).color(t.text_base))
                .fill(t.panel_bg)
                .radius(beam.radius)
                .border(1.0, t.border);
            let card = if style == BeamStyle::Small {
                card.size(100.0, 36.0)
            } else {
                card.w_full().h(62.0)
            };
            center(beam.apply(card, t, reduced))
        };
        beams = beams.child(
            row()
                .equal_columns(2)
                .gap(32.0)
                .h(74.0)
                .child(sample(BeamLook::Glow))
                .child(sample(BeamLook::Dither)),
        );
    }
    let mut colors = row().equal_columns(4).gap(4.0);
    for choice in BeamPalette::ALL {
        let name = format!("{choice:?}");
        let button = if choice == palette {
            secondary_button(&name)
        } else {
            ghost_button(&name)
        };
        colors = colors.child(
            button
                .on_press(move |s: &mut AppState| s.activity_preview = Some(choice))
                .build(kit)
                .key(name),
        );
    }
    beams = beams
        .child(hairline(t))
        .child(caption("Palette"))
        .child(colors);
    let columns = row()
        .w_full()
        .max_w(1160.0)
        .auto_fit_columns(404.0)
        .gap(56.0)
        .child(orbs)
        .child(beams);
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
                        .child(columns),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    #[test]
    fn gallery_palette_is_interactive_and_reduced_motion_rests() {
        let mut state = AppState::default();
        crate::scene_activity(&mut state);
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
        let ([left, top, w, h], _) = rt.presented("Ocean").unwrap();
        let (x, y) = (left + w / 2.0, top + h / 2.0);
        rt.pointer_move(x, y);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.activity_preview, Some(BeamPalette::Ocean));
        // Let the palette button's press feedback settle before checking for
        // a stray shader clock, loop or scheduled orb tick.
        rt.pointer_move(0.0, 0.0);
        for i in 1..=60 {
            rt.update_if(|state, tx| crate::poll_app(state, f64::from(i) / 60.0, tx));
            rt.frame(1.0 / 60.0);
        }
        assert!(!rt.frame(1.0 / 60.0));
        assert!(rt.wake_deadline().is_none());
    }
}
