//! Inline dot-wave working indicator shared by a feed's placeholder and live trace.
//! Draws a crisp 3-dot harmonic wave into a 2x `tiny_skia` pixel buffer so animating it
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
    use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Transform};

    let side = OrbSize::Inline.points() as u32 * 2;
    let s = side as f64;
    let mut image = Pixmap::new(side, side).unwrap();
    let cy = s * 0.5;
    let gap = s * 0.27;
    let base_r = s * 0.095;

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

        let mut paint = Paint::default();
        paint.set_color_rgba8(rgb[0], rgb[1], rgb[2], (alpha * 255.0).round() as u8);
        paint.anti_alias = true;
        if let Some(circle) = PathBuilder::from_circle(cx as f32, cy_dot as f32, r as f32) {
            image.fill_path(
                &circle,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // tiny-skia writes premultiplied RGBA; Rune Pixels expects straight alpha.
    let mut rgba = image.take();
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(pixel[3]);
        if a != 0 && a != 255 {
            for ch in &mut pixel[..3] {
                *ch = ((u32::from(*ch) * 255 + a / 2) / a).min(255) as u8;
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
