//! Inline dot-wave working indicator shared by a feed's placeholder and live trace.
//! Draws a crisp 3-dot harmonic wave into a 2x straight-alpha RGBA pixel buffer so animating it
//! never invalidates the virtual transcript layout.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use rune::{Color, El, Pixels, Tx, el};

use crate::views::base::OrbSize;

/// Angular speed halfway between gallery Normal (1.0x = 4.2 rad/s) and Fast (1.45x = 6.09 rad/s).
const DOT_WAVE_SPEED: f64 = 4.2 * 1.225;
const DOT_WAVE_PHASE_STEP: f64 = 0.68;
const FRAME_INTERVAL_SECS: f64 = 1.0 / 60.0;

#[derive(Default)]
pub(crate) struct WorkingOrbs {
    main: Slot,
    agent: Slot,
}

impl WorkingOrbs {
    pub(super) fn slot(&self, agent: bool) -> &Slot {
        if agent { &self.agent } else { &self.main }
    }

    pub(crate) fn poll(&self, now: f64, tx: &mut Tx) {
        for slot in [&self.main, &self.agent] {
            if let Some(orb) = slot.active.borrow().upgrade()
                && orb.visible.get()
                && !orb.reduced.get()
            {
                if now >= orb.last_frame.get() + FRAME_INTERVAL_SECS {
                    orb.draw(now);
                }
                tx.wake_at(orb.last_frame.get() + FRAME_INTERVAL_SECS);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Slot {
    // Only the rendered element owns the animation. Dropping a feed (navigation,
    // closing the agent drawer) stops its clock even without a visibility event.
    active: RefCell<Weak<Appearance>>,
}

struct Appearance {
    thread_id: String,
    pixels: Pixels,
    visible: Cell<bool>,
    reduced: Cell<bool>,
    accent: Cell<[u8; 3]>,
    last_frame: Cell<f64>,
}

fn color_to_srgb8(color: Color) -> [u8; 3] {
    let encode = |c: f32| (rune::color::srgb_encode(c.clamp(0.0, 1.0)) * 255.0).round() as u8;
    [encode(color.r), encode(color.g), encode(color.b)]
}

fn paint_dot_wave(target: &Pixels, rgb: [u8; 3], elapsed: Option<f64>) {
    let side = OrbSize::Inline.points() as u32 * 2;
    let s = side as f64;
    let cy = s * 0.5;
    let gap = s * 0.27;
    let base_r = s * 0.095;
    let side_usize = side as usize;
    let max_coord = s - 1.0;
    let mut rgba = vec![0u8; side_usize * side_usize * 4];

    for i in -1..=1 {
        let (lift, scale, alpha) = match elapsed {
            Some(t) => {
                let ph = t * DOT_WAVE_SPEED - f64::from(i) * DOT_WAVE_PHASE_STEP;
                let s_ph = ph.sin();
                (
                    s_ph * s * 0.11,
                    0.85 + 0.20 * s_ph.max(0.0),
                    0.40 + 0.58 * (0.5 + 0.5 * s_ph),
                )
            }
            // Reduced-motion resting pose: balanced center-weighted dots.
            None => (
                0.0,
                if i == 0 { 1.0 } else { 0.88 },
                if i == 0 { 0.92 } else { 0.48 },
            ),
        };
        let cx = s * 0.5 + f64::from(i) * gap;
        let cy_dot = cy - lift;
        let r = base_r * scale;

        // The 3 dots stay separated (gap = 0.27s > 2 * max_r ≈ 0.20s), so taking max alpha
        // on the shared RGB writes straight-alpha RGBA directly with no demultiply pass.
        let min_x = (cx - r - 1.0).floor().clamp(0.0, max_coord) as usize;
        let max_x = (cx + r + 1.0).ceil().clamp(0.0, max_coord) as usize;
        let min_y = (cy_dot - r - 1.0).floor().clamp(0.0, max_coord) as usize;
        let max_y = (cy_dot + r + 1.0).ceil().clamp(0.0, max_coord) as usize;
        for y in min_y..=max_y {
            let dy = (y as f64 + 0.5) - cy_dot;
            for x in min_x..=max_x {
                let dx = (x as f64 + 0.5) - cx;
                let cov = (r + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (cov * alpha * 255.0).round().clamp(0.0, 255.0) as u8;
                    let idx = (y * side_usize + x) * 4;
                    if a > rgba[idx + 3] {
                        rgba[idx..idx + 3].copy_from_slice(&rgb);
                        rgba[idx + 3] = a;
                    }
                }
            }
        }
    }
    target.set(side, side, rgba);
}

impl Appearance {
    fn draw(&self, now: f64) {
        paint_dot_wave(
            &self.pixels,
            self.accent.get(),
            (!self.reduced.get()).then_some(now),
        );
        self.last_frame.set(now);
    }
}

impl Slot {
    pub(super) fn hide(&self) {
        *self.active.borrow_mut() = Weak::new();
    }

    pub(super) fn show(&self, thread_id: &str, accent: Color, reduced: bool, now: f64) -> El {
        let rgb = color_to_srgb8(accent);
        let active = self.active.borrow().upgrade();
        let orb = if let Some(orb) = active.filter(|orb| orb.thread_id == thread_id) {
            if orb.accent.get() != rgb || orb.reduced.get() != reduced {
                orb.accent.set(rgb);
                orb.reduced.set(reduced);
                orb.draw(now);
            }
            orb
        } else {
            let orb = Rc::new(Appearance {
                thread_id: thread_id.to_owned(),
                pixels: Pixels::new(),
                visible: Cell::new(false),
                reduced: Cell::new(reduced),
                accent: Cell::new(rgb),
                last_frame: Cell::new(now),
            });
            orb.draw(now);
            *self.active.borrow_mut() = Rc::downgrade(&orb);
            orb
        };
        let size = OrbSize::Inline.points();
        // Switching directly between two busy threads needs a new visibility
        // observation even when their placeholder rows have the same key.
        el().key(format!("working-orb:{thread_id}"))
            .size(size, size)
            .pixels(&orb.pixels)
            .role("progressbar")
            .label("Working")
            .on_visible_any(move |visible, tx| {
                orb.visible.set(visible);
                if visible && !orb.reduced.get() {
                    tx.wake_after(std::time::Duration::ZERO);
                }
                tx.live_only();
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppState, FeedItem, FeedMessageRole};
    use rune::{Env, Runtime};

    fn active(rt: &Runtime<AppState>) -> Option<Rc<Appearance>> {
        rt.state.chat_ui.working_orbs.main.active.borrow().upgrade()
    }

    #[test]
    fn one_dot_wave_per_uninterrupted_appearance_and_animates_smoothly() {
        let mut s = AppState::default();
        crate::scene_chat_demo(&mut s);
        s.desktop_settings.reduce_motion = false;
        let thread = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
        thread.pending_interactions.clear();
        thread.streaming = true;
        thread.replace_feed(vec![crate::demo_text("q", FeedMessageRole::User, "Go", 1)]);
        let mut rt = Runtime::new(s, crate::root_view, (1100.0, 760.0), Env::new(false, 2.0));
        rt.frame(0.0);
        let first = active(&rt).unwrap();
        assert!(rt.presented("working-orb:th-demo").is_some());
        let push = |rt: &mut Runtime<AppState>, item| {
            rt.update(|s, tx| {
                tx.settle();
                s.thread_runtime_by_id
                    .get_mut("th-demo")
                    .unwrap()
                    .push_feed_item(item);
            });
            rt.frame(1.0 / 60.0);
        };
        push(&mut rt, crate::demo_reasoning("r1", "Thinking", 2));
        assert!(
            Rc::ptr_eq(&active(&rt).unwrap(), &first),
            "placeholder to trace"
        );
        push(&mut rt, crate::demo_reasoning("r2", "Still thinking", 3));
        assert!(Rc::ptr_eq(&active(&rt).unwrap(), &first), "trace update");
        let pixels = first.pixels.clone();
        let before = pixels.to_rgba().unwrap();
        for i in 1..=10 {
            rt.update_if(|s, tx| crate::poll_app(s, f64::from(i) / 60.0, tx));
            rt.frame(1.0 / 60.0);
        }
        assert!(Rc::ptr_eq(&active(&rt).unwrap(), &first));
        assert!(
            pixels.to_rgba().unwrap() != before,
            "the live dot wave must animate"
        );
        rt.update(|s, _| s.desktop_settings.reduce_motion = true);
        rt.frame(1.0 / 60.0);
        let frozen = pixels.to_rgba().unwrap();
        rt.update_if(|s, tx| crate::poll_app(s, 0.5, tx));
        rt.frame(1.0 / 60.0);
        assert!(pixels.to_rgba().unwrap() == frozen);
        assert!(Rc::ptr_eq(&active(&rt).unwrap(), &first));
        let mut reply = crate::demo_text("a", FeedMessageRole::Assistant, "Here's an update", 4);
        if let FeedItem::Message { streaming, .. } = &mut reply {
            *streaming = true;
        }
        push(&mut rt, reply);
        assert!(active(&rt).is_none());
        assert!(rt.presented("working-orb:th-demo").is_none());
        rt.update(|s, _| {
            let thread = s.thread_runtime_by_id.get_mut("th-demo").unwrap();
            if let FeedItem::Message { streaming, .. } = &mut thread.feed[3] {
                *streaming = false;
            }
            thread.bump_feed_item(3);
        });
        rt.frame(1.0 / 60.0);
        let second = active(&rt).unwrap();
        assert!(!Rc::ptr_eq(&first, &second));
        rt.update(|s, _| {
            s.thread_runtime_by_id.get_mut("th-demo").unwrap().streaming = false;
        });
        rt.frame(1.0 / 60.0);
        assert!(active(&rt).is_none());
    }
}
