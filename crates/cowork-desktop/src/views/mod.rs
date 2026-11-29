//! Feature view modules owned by individual swarm authors.
//!
//! Each submodule is owned exclusively by its assigned author:
//! - `chat`: `crates/cowork-desktop/src/views/chat/`
//! - `settings`: `crates/cowork-desktop/src/views/settings/`
//! - `shell`: `crates/cowork-desktop/src/views/shell/`

use rune::{El, Icon, MotionIntent, Spring, icon};

pub mod base;
pub mod chat;
pub mod preview;
pub mod settings;
pub mod shell;

/// Shared spring-rotated disclosure chevron (`0° -> 90°`) driven by `k.motion.disclosure`.
///
/// Marks [`MotionIntent::OVERSHOOT`] when the spring carries positive bounce so Expressive
/// disclosure bounce is recognized as intentional by Rune's motion gate.
pub fn disclosure_chevron(glyph: &'static Icon, open: bool, size: f32, motion: Spring) -> El {
    let mut el = icon(glyph, size)
        .rotate(if open {
            std::f32::consts::FRAC_PI_2
        } else {
            0.0
        })
        .rotate_motion(motion);
    if motion.bounce > 0.0 {
        el = el.motion_intent(MotionIntent::OVERSHOOT);
    }
    el
}

/// Output returned by child feature views (`chat` and `settings`) for composition
/// inside the `shell` frame and top-level overlay stack.
pub struct SubviewOutput {
    pub content: El,
    pub overlays: Vec<El>,
}
