//! Shared motion tokens for the desktop app.
//!
//! Every open/close, pane, and panel animation in the app uses these springs so motion feels
//! consistent everywhere. Values are Rune `Spring`s parameterised exactly like SwiftUI
//! (`duration`, `bounce`); bounce `0.0` is critically damped — a smooth s-curve with no
//! overshoot — and small positive bounce gives a lively settle for user-initiated chrome.

use rune::Spring;

/// Standard pane/sidebar open-close spring: a smooth s-curve settle with no overshoot.
/// Used for the app sidebar, inspector, settings nav pane, and split-layout width changes.
pub const PANE: Spring = Spring::new(0.35, 0.0);

/// Slightly quicker spring for small chrome (popovers, banners, disclosure) so the UI
/// feels responsive without snapping instantly.
pub const CHROME: Spring = Spring::new(0.25, 0.0);

/// Lively variant for elements the user directly manipulates (drag release, panel toggles)
/// where a hint of springiness communicates physicality.
pub const LIVELY: Spring = Spring::new(0.35, 0.12);
