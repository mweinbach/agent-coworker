//! One working indicator per feed, shared by its placeholder and live trace.
//! A new appearance gets a fresh random choice, not a new choice per frame.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use rand::seq::IteratorRandom;
use rune::{El, Pixels, Tx, el};

use crate::views::base::{OrbSize, ThinkingOrb};

const OPTIONS: [ThinkingOrb; 5] = [
    ThinkingOrb::Working,
    ThinkingOrb::Searching,
    ThinkingOrb::Solving,
    ThinkingOrb::Connecting,
    ThinkingOrb::Weaving,
];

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
                let interval = 1.0 / 30.0;
                if now >= orb.last_frame.get() + interval {
                    orb.draw(now);
                }
                tx.wake_at(orb.last_frame.get() + interval);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Slot {
    previous: Cell<Option<ThinkingOrb>>,
    // Only the rendered element owns the animation. Dropping a feed (navigation,
    // closing the agent drawer) stops its clock even without a visibility event.
    active: RefCell<Weak<Appearance>>,
}

struct Appearance {
    thread_id: String,
    mode: ThinkingOrb,
    pixels: Pixels,
    visible: Cell<bool>,
    reduced: Cell<bool>,
    dark: Cell<bool>,
    last_frame: Cell<f64>,
}

impl Appearance {
    fn draw(&self, now: f64) {
        self.mode.paint_inline(
            &self.pixels,
            self.dark.get(),
            (!self.reduced.get()).then_some(now),
        );
        self.last_frame.set(now);
    }
}

impl Slot {
    pub(super) fn hide(&self) {
        *self.active.borrow_mut() = Weak::new();
    }

    pub(super) fn show(&self, thread_id: &str, dark: bool, reduced: bool, now: f64) -> El {
        let active = self.active.borrow().upgrade();
        let orb = if let Some(orb) = active.filter(|orb| orb.thread_id == thread_id) {
            if orb.dark.get() != dark || orb.reduced.get() != reduced {
                orb.dark.set(dark);
                orb.reduced.set(reduced);
                orb.draw(now);
            }
            orb
        } else {
            let mode = OPTIONS
                .into_iter()
                .filter(|&mode| Some(mode) != self.previous.get())
                .choose(&mut rand::rng())
                .expect("at least two working orb variants");
            self.previous.set(Some(mode));
            let orb = Rc::new(Appearance {
                thread_id: thread_id.to_owned(),
                mode,
                pixels: Pixels::new(),
                visible: Cell::new(false),
                reduced: Cell::new(reduced),
                dark: Cell::new(dark),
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

    fn active(rt: &Runtime<AppState>) -> Option<ThinkingOrb> {
        rt.state
            .chat_ui
            .working_orbs
            .main
            .active
            .borrow()
            .upgrade()
            .map(|orb| orb.mode)
    }

    #[test]
    fn one_orb_per_uninterrupted_appearance() {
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
        assert!(OPTIONS.contains(&first));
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
        assert_eq!(active(&rt), Some(first), "placeholder to trace");
        push(&mut rt, crate::demo_reasoning("r2", "Still thinking", 3));
        assert_eq!(active(&rt), Some(first), "trace update");
        let pixels = rt
            .state
            .chat_ui
            .working_orbs
            .main
            .active
            .borrow()
            .upgrade()
            .unwrap()
            .pixels
            .clone();
        let before = pixels.to_rgba().unwrap();
        for i in 1..=10 {
            rt.update_if(|s, tx| crate::poll_app(s, f64::from(i) / 60.0, tx));
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(active(&rt), Some(first));
        assert!(
            pixels.to_rgba().unwrap() != before,
            "the live orb must animate"
        );
        rt.update(|s, _| s.desktop_settings.reduce_motion = true);
        rt.frame(1.0 / 60.0);
        let frozen = pixels.to_rgba().unwrap();
        rt.update_if(|s, tx| crate::poll_app(s, 0.5, tx));
        rt.frame(1.0 / 60.0);
        assert!(pixels.to_rgba().unwrap() == frozen);
        assert_eq!(active(&rt), Some(first));
        let mut reply = crate::demo_text("a", FeedMessageRole::Assistant, "Here's an update", 4);
        if let FeedItem::Message { streaming, .. } = &mut reply {
            *streaming = true;
        }
        push(&mut rt, reply);
        assert_eq!(active(&rt), None);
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
        assert_ne!(first, second);
        assert!(OPTIONS.contains(&second));
        rt.update(|s, _| s.thread_runtime_by_id.get_mut("th-demo").unwrap().streaming = false);
        rt.frame(1.0 / 60.0);
        assert_eq!(active(&rt), None);
    }
}
