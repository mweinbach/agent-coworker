//! The panel: how the slide comes on screen, what moves on it, and how a video or sound plays.

use std::ops::RangeInclusive;

use cowork_office::slides::{
    Cause, Class, Media, MediaFile, Row, Sound, Step, Timeline, TransitionInfo,
};
use rune::{Color, Cursor, El, Icon, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{ControlSize, Kit, NumberField, NumberFieldState, Slider, glyphs};
use serde_json::{Value, json};

use super::menus::{self, Choice, open};
use super::{DeckEditor, Field, SoundOf, is_listed};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{
    self, PaneHeader, SelectTrigger, ToolbarButton, checkbox_label, secondary_button,
};
use crate::views::preview::office::slides::media::{choose_captions, clock};
use crate::views::preview::office::slides::show::Moves;
use crate::views::preview::office::slides::view::Menu;
use crate::views::preview::office::slides::{PLAY, SlideMotion, editor, keys, with};
use crate::views::preview::presentation::slide_color;

const WIDTH: f32 = 264.0;
/// Narrower than this, the panel goes below the slide.
const SIDE_BY_SIDE: f32 = 760.0;
const LOW: f32 = 240.0;
const LABEL: f32 = 78.0;

static UP: Icon = Icon {
    name: "slides-up",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M12 19V5M6 11l6-6 6 6"/>"#,
};
static DOWN: Icon = Icon {
    name: "slides-down",
    view: 24.0,
    body: r#"<path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d="M12 5v14M6 13l6 6 6-6"/>"#,
};
static STOP: Icon = Icon {
    name: "slides-stop",
    view: 24.0,
    body: r#"<rect fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" x="6" y="6" width="12" height="12" rx="1.5"/>"#,
};

/// The slide, with the panel next to it when that is open.
pub(in super::super) fn beside(body: El, e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let is_narrow = e.panel.is_narrow;
    let frame = if is_narrow {
        col()
    } else {
        row().items_stretch()
    };
    let frame = frame
        .key("slides-frame")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .on_layout_tx(|s: &mut AppState, [_, _, w, _], tx| {
            let is_narrow = w < SIDE_BY_SIDE;
            let changed = with(s, |e| {
                std::mem::replace(&mut e.panel.is_narrow, is_narrow) != is_narrow
            });
            if changed == Some(true) {
                tx.instant();
            } else {
                tx.live_only();
            }
        })
        .child(body);
    if !e.panel.is_open || e.part().is_none() {
        return frame;
    }
    let panel = col()
        .key("slides-motion")
        .min_h(0.0)
        .fill(t.panel_bg)
        .role("group")
        .label("Animations")
        .on_escape(|s: &mut AppState, tx| toggle(s, tx))
        .children([header(e, k, t), content(e, k, t)]);
    if is_narrow {
        frame
            .child(base::hairline(t))
            .child(panel.w_full().h(LOW).shrink())
    } else {
        frame
            .child(base::vertical_hairline(t).h_full())
            .child(panel.w(WIDTH).h_full().shrink())
    }
}

pub(in super::super) fn toggle(s: &mut AppState, tx: &mut Tx) {
    with(s, |e| {
        e.panel.is_open = !e.panel.is_open;
        e.menu = None;
        e.rehearsal = None;
    });
    keys::focus(false, tx);
}

/// Brings the settings of the chosen animation into view.
pub(super) fn reveal(s: &mut AppState, tx: &mut Tx) {
    if let Some(number) = with(s, |e| e.picked_animation()).flatten() {
        let settings = format!("slides-animation-{number}-settings");
        tx.scroll_into_view_in("slides-motion-body", settings);
    }
}

fn header(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let is_playing = e.rehearsal.is_some();
    let has_steps = |m: &SlideMotion| {
        let motion = &m.motion;
        !(motion.timeline.steps.is_empty() && motion.inherited.steps.is_empty())
    };
    let has_motion = e.transition().is_some() || e.motion.as_ref().is_some_and(has_steps);
    let (icon, name) = if is_playing {
        (&STOP, "Stop")
    } else {
        (&PLAY, "Play this slide")
    };
    let play = ToolbarButton::new(icon, name)
        .disabled(!has_motion && !is_playing)
        .on_click_tx(move |s, tx| {
            with(s, |e| {
                if is_playing {
                    e.rehearsal = None;
                } else if e.finish_editing() {
                    e.rehearse(Moves::All);
                }
            });
            tx.wake_at(tx.clock());
        })
        .build(k, t)
        .key("slides-motion-play");
    let close = ToolbarButton::new(&glyphs::CLOSE, "Close")
        .muted(true)
        .on_click_tx(toggle)
        .build(k, t)
        .key("slides-motion-close");
    PaneHeader::new("Animations")
        .action(play)
        .action(close)
        .build(k, t)
}

fn content(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let body = col()
        .key("slides-motion-body")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .px(layout::SPACE_MD)
        .py(layout::SPACE_MD)
        .gap(layout::SPACE_LG);
    let media = e.chosen_media().map(|media| playback(e, media, k, t));
    body.children(media)
        .child(animations(e, k, t))
        .child(transition(e, k, t))
}

fn hint(words: impl Into<String>, t: &ThemeTokens) -> El {
    let hint = text(words.into()).font(t.ui_small).color(t.text_muted);
    hint.wrap().w_full()
}

fn section(title: &str, k: &Kit, t: &ThemeTokens) -> El {
    let title_key = format!("section-{title}");
    let title = text(title.to_owned())
        .font(k.ty.ui_medium)
        .color(t.text_base)
        .role("heading");
    col()
        .key(title_key)
        .w_full()
        .gap(layout::SPACE_SM)
        .child(title)
}

/// A control with its name before it.
fn line(name: &str, control: El, t: &ThemeTokens) -> El {
    row()
        .key(format!("line-{name}"))
        .w_full()
        .center_y()
        .gap(layout::SPACE_SM)
        .child(
            text(name.to_owned())
                .font(t.ui_small)
                .color(t.text_muted)
                .truncate()
                .w(LABEL)
                .a11y_hidden(),
        )
        .child(el().grow(1.0).min_w(0.0).child(control.w_full()))
}

fn choice(e: &DeckEditor, name: &str, now: String, own: Choice, k: &Kit, t: &ThemeTokens) -> El {
    let control = SelectTrigger::new(Some(now))
        .label(name)
        .open(e.menu == Some(Menu::Motion(own)))
        .on_click(move |s| {
            with(s, |e| open(e, own));
        })
        .build(k, t)
        .key(own.anchor());
    line(name, control, t)
}

fn check(
    name: &str,
    is_on: bool,
    k: &Kit,
    t: &ThemeTokens,
    work: impl Fn(&mut DeckEditor) + 'static,
) -> El {
    let on_toggle = move |s: &mut AppState| {
        with(s, &work);
    };
    checkbox_label(is_on, name, false, on_toggle, k, t).key(format!("slides-motion-{name}"))
}

/// A number that can be typed.
struct Number {
    field: Field,
    name: &'static str,
    /// Says what it is when the visible name is short.
    label: &'static str,
    now: Option<f32>,
    range: RangeInclusive<f64>,
    step: f64,
    unit: &'static str,
}

impl Number {
    fn seconds(field: Field, name: &'static str, label: &'static str, now: Option<f32>) -> Self {
        Self {
            field,
            name,
            label,
            now,
            range: 0.0..=600.0,
            step: 0.25,
            unit: "s",
        }
    }

    /// `work` gets what was typed, once it is different.
    fn build(
        self,
        e: &DeckEditor,
        k: &Kit,
        t: &ThemeTokens,
        work: impl Fn(&mut DeckEditor, Option<f64>) + 'static,
    ) -> El {
        // It looks like the menus around it.
        let mut own = k.clone();
        own.c.bg_base = t.fill_soft;
        own.elevation = std::mem::take(&mut own.elevation).with_input(Vec::new());
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let now = self.now.map(|v| round(v.into()));
        let field = self.field;
        let control = NumberField::new(&e.panel.fields[field as usize])
            .label(self.label)
            .controlled_value(now)
            .allow_empty(field == Field::Advance)
            .placeholder("Never")
            .range(self.range)
            .step(self.step)
            .decimals(2)
            .suffix(self.unit)
            .width(None)
            .height(layout::FIELD_HEIGHT)
            .select_all_on_focus(true)
            .on_edit_opt(move |s: &mut AppState| field_of(s, field))
            .on_commit(move |s: &mut AppState, new| {
                if new != now {
                    with(s, |e| work(e, new));
                }
            })
            .build(&own)
            .key(format!("slides-motion-number-{field:?}"));
        line(self.name, control, t)
    }
}

fn field_of(s: &mut AppState, field: Field) -> Option<&mut NumberFieldState> {
    let deck = editor(s)?.deck.as_deref_mut()?;
    deck.panel.fields.get_mut(field as usize)
}

fn transition(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let own = e.transition();
    let mut out = section("Transition", k, t).child(choice(
        e,
        "Effect",
        menus::transition(own),
        Choice::Transition,
        k,
        t,
    ));
    if let Some(direction) = own.and_then(|own| own.direction)
        && menus::transition_directions(own).len() > 1
    {
        let now = menus::direction(direction);
        out = out.child(choice(
            e,
            "Direction",
            now,
            Choice::TransitionDirection,
            k,
            t,
        ));
    }
    if let Some(own) = own.filter(|own| own.duration > 0.0) {
        let number = Number::seconds(
            Field::Transition,
            "Duration",
            "Duration of the transition",
            Some(own.duration),
        );
        let number = Number {
            range: 0.01..=60.0,
            ..number
        };
        out = out.child(number.build(e, k, t, |e, seconds| {
            e.change_transition(json!({ "duration": seconds }), false);
        }));
    }
    let sound = own.and_then(|own| own.sound.as_ref());
    let now = menus::sound(sound);
    let menu = Choice::Sound(SoundOf::Transition);
    out = out.child(choice(e, "Sound", now, menu, k, t));
    if let Some(Sound::Play { loops, .. }) = sound {
        let loops = *loops;
        out = out.child(check("Loop until the next sound", loops, k, t, move |e| {
            e.change_transition(json!({ "loop_sound": !loops }), false);
        }));
    }
    let goes_on = own.is_none_or(|own| own.on_click);
    out = out.child(check("Next slide on click", goes_on, k, t, move |e| {
        e.change_transition(json!({ "advance_on_click": !goes_on }), false);
    }));
    let after = Number::seconds(
        Field::Advance,
        "Next after",
        "Seconds until the next slide",
        own.and_then(|own| own.after),
    );
    let after = Number {
        range: 0.0..=3600.0,
        step: 1.0,
        ..after
    };
    out = out.child(after.build(e, k, t, |e, seconds| {
        let op = match seconds {
            Some(seconds) => json!({ "advance_after_seconds": seconds }),
            None => json!({ "advance_by_itself": false }),
        };
        e.change_transition(op, false);
    }));
    // Another program's transition stays where it is, but it cannot be made again.
    let is_known = own.is_none_or(|own| TransitionInfo::of(&own.name).is_some());
    out.child(
        row().child(
            secondary_button("Use for all slides")
                .control_size(ControlSize::Small)
                .disabled(!is_known || e.count() < 2)
                .on_press(|s: &mut AppState| {
                    with(s, DeckEditor::spread_transition);
                })
                .build(k)
                .key("slides-motion-all"),
        ),
    )
}

/// Says at which click a line starts, when it is the first of that click.
fn click_of(timeline: &Timeline, own: &Row<'_>) -> Option<usize> {
    if own.trigger.is_some() {
        return None;
    }
    let starts = |step: &Step| {
        let first = step.effects.first();
        first.is_some_and(|first| std::ptr::eq(first, own.first()))
    };
    let at = timeline.steps.iter().position(starts)?;
    Some(at + usize::from(!timeline.starts_itself))
}

fn class_color(class: Class, t: &ThemeTokens) -> Color {
    match class {
        Class::Entrance => t.success,
        Class::Emphasis => t.warning,
        Class::Exit => t.danger,
        Class::Path => t.info,
        Class::Media => t.text_faint,
    }
}

/// What a line does, such as "Exit: Fly from left".
fn effect_words(own: &Row<'_>) -> String {
    let class = own.first().class;
    let Some((kind, direction)) = own.kind() else {
        return match class {
            Class::Media => "Play".into(),
            class => format!("{}: other effect", menus::class(class)),
        };
    };
    let mut out = format!("{}: {}", menus::class(class), kind.label);
    if direction.parse::<u32>().is_err() && !direction.is_empty() {
        out.push(' ');
        out.push_str(&menus::words(direction));
    }
    out
}

pub(super) fn shape_name(e: &DeckEditor, id: &str) -> String {
    let own = e.shape(id).map(|shape| shape.name.clone());
    own.unwrap_or_else(|| "Shape".into())
}

fn animations(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> El {
    let rows = e.animations();
    let picked = e.picked_animation();
    let has_shapes = !e.selected.is_empty();
    let mut out = section("Animations", k, t);
    if !has_shapes {
        out = out.child(hint("Select something on the slide to animate it.", t));
    }
    let add = secondary_button("Add animation")
        .control_size(ControlSize::Small)
        .disabled(!has_shapes)
        .expanded(matches!(
            e.menu,
            Some(Menu::Motion(Choice::Add | Choice::AddOf(_)))
        ))
        .on_press(|s: &mut AppState| {
            with(s, |e| open(e, Choice::Add));
        })
        .build(k)
        .key(Choice::Add.anchor());
    out = out.child(row().child(add));
    let Some(motion) = &e.motion else {
        return out;
    };
    if !motion.motion.inherited.is_empty() {
        let words = "The layout of this slide has animations too. They play before the ones here.";
        out = out.child(hint(words, t).key("slides-motion-inherited"));
    }
    let mut list = col().w_full().gap(2.0);
    let mut trigger = None;
    for (i, own) in rows.iter().enumerate().filter(|(_, own)| is_listed(own)) {
        let number = i + 1;
        if own.trigger != trigger
            && let Some(cause) = own.trigger
        {
            let name = shape_name(e, &cause.shape);
            let words = match &cause.bookmark {
                None => format!("On a click on {name}"),
                Some(bookmark) => format!("When {name} gets to {bookmark}"),
            };
            list = list.child(hint(words, t).font(t.caption).pt(layout::SPACE_XS));
        }
        trigger = own.trigger;
        let click = click_of(&motion.motion.timeline, own);
        let is_picked = picked == Some(number);
        list = list.child(animation(e, number, own, click, is_picked, t));
        if is_picked {
            list = list.child(settings(e, number, own, k, t));
        }
    }
    out.child(list)
}

fn animation(
    e: &DeckEditor,
    number: usize,
    own: &Row<'_>,
    click: Option<usize>,
    is_picked: bool,
    t: &ThemeTokens,
) -> El {
    let name = shape_name(e, &own.first().shape);
    let words = effect_words(own);
    let click = click.map(|n| n.to_string()).unwrap_or_default();
    let label = format!(
        "{number}. {name}, {words}, {}",
        menus::start(own.first().start).to_lowercase()
    );
    row()
        .key(format!("slides-animation-{number}"))
        .w_full()
        .center_y()
        .gap(layout::SPACE_SM)
        .px(6.0)
        .py(5.0)
        .radius(layout::RADIUS_SM)
        .fill(if is_picked {
            t.fill_soft
        } else {
            Color::TRANSPARENT
        })
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .checked(is_picked)
        .label(label)
        .on_press(move |s: &mut AppState| {
            with(s, |e| e.pick_animation(number));
        })
        .child(
            text(click)
                .font(t.caption)
                .color(t.text_muted)
                .w(14.0)
                .shrink(),
        )
        .child(
            el().size(8.0, 8.0)
                .shrink()
                .radius(4.0)
                .fill(class_color(own.first().class, t)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(text(name).font(t.ui_small).color(t.text_base).truncate())
                .child(text(words).font(t.caption).color(t.text_muted).truncate()),
        )
}

/// The settings of the chosen animation, and the buttons that move or remove it.
fn settings(e: &DeckEditor, number: usize, own: &Row<'_>, k: &Kit, t: &ThemeTokens) -> El {
    let first = own.first();
    let is_media = first.class == Class::Media;
    let change = move |e: &mut DeckEditor, fields: Value| {
        e.change_animation_at(number, fields, false);
    };
    let mut out = col()
        .key(format!("slides-animation-{number}-settings"))
        .w_full()
        .gap(6.0)
        .pt(layout::SPACE_XS)
        .pb(layout::SPACE_SM);
    let kind = own.kind();
    if !is_media {
        let now = kind.map_or("Other", |(kind, _)| kind.label);
        out = out.child(choice(e, "Effect", now.into(), Choice::Effect, k, t));
    }
    if let Some((kind, direction)) = kind
        && kind.directions.len() > 1
    {
        let now = menus::direction(direction);
        out = out.child(choice(e, "Direction", now, Choice::Direction, k, t));
    }
    if let Some((kind, _)) = kind
        && let Some((name, field, range, unit)) = amount(kind.name)
    {
        let amount = Number {
            field: Field::Amount,
            name,
            label: name,
            now: first.amount(),
            range,
            step: 10.0,
            unit,
        };
        out = out.child(amount.build(e, k, t, move |e, value| {
            e.change_animation_at(number, json!({ field: value }), true);
        }));
    }
    if kind.is_some_and(|(kind, _)| kind.needs_color) {
        out = out.child(color(e, first.color().map(slide_color), t));
    }
    let start = match own.trigger {
        Some(Cause {
            bookmark: Some(name),
            ..
        }) => format!("At {name}"),
        Some(cause) => format!("On {}", shape_name(e, &cause.shape)),
        None => menus::start(first.start).into(),
    };
    out = out.child(choice(e, "Start", start, Choice::Start, k, t));
    if !is_media {
        let duration = Number::seconds(
            Field::Duration,
            "Duration",
            "Duration of the animation",
            Some(first.pace.duration),
        );
        out = out.child(duration.build(e, k, t, move |e, seconds| {
            change(e, json!({ "duration": seconds }));
        }));
    }
    if kind.is_some_and(|(kind, _)| kind.can_bounce()) {
        let swing = Number::seconds(
            Field::Bounce,
            "Bounce end",
            "Seconds of bouncing at the end",
            Some(first.bounce * first.pace.duration),
        );
        let swing = Number {
            range: 0.0..=f64::from(first.pace.duration * 0.95),
            ..swing
        };
        out = out.child(swing.build(e, k, t, move |e, seconds| {
            change(e, json!({ "bounce_end": seconds }));
        }));
    }
    let delay = Number::seconds(
        Field::Delay,
        "Delay",
        "Delay of the animation",
        Some(first.delay),
    );
    out = out.child(delay.build(e, k, t, move |e, seconds| {
        change(e, json!({ "delay": seconds }));
    }));
    if !is_media {
        out = out.child(choice(
            e,
            "Repeat",
            menus::repeat(own),
            Choice::Repeat,
            k,
            t,
        ));
        let now = menus::sound(first.sound.as_ref());
        let menu = Choice::Sound(SoundOf::Animation);
        out = out.child(choice(e, "Sound", now, menu, k, t));
        let has_text = e
            .shape(&first.shape)
            .is_some_and(|s| matches!(s.kind, "shape" | "text"));
        let is_split = own.is_by_paragraph();
        if has_text && kind.is_some() {
            let spread = own.spread();
            let now = menus::text_by(spread.map(|spread| spread.unit));
            out = out.child(choice(e, "Text", now.into(), Choice::Text, k, t));
            if let Some(spread) = spread {
                let gap = Number {
                    field: Field::TextDelay,
                    name: "Each after",
                    label: "Delay between words or letters",
                    now: Some(spread.gap / first.pace.duration.max(0.001) * 100.0),
                    range: 0.0..=100.0,
                    step: 5.0,
                    unit: "%",
                };
                out = out.child(gap.build(e, k, t, move |e, share| {
                    change(e, json!({ "text_delay": share }));
                }));
            }
        }
        if kind.is_some() && (has_text || is_split) {
            out = out.child(check("By paragraph", is_split, k, t, move |e| {
                change(e, json!({ "by_paragraph": !is_split }));
            }));
        }
    }
    out.child(buttons(e, number, k, t))
}

fn buttons(e: &DeckEditor, number: usize, k: &Kit, t: &ThemeTokens) -> El {
    let shift = |icon: &'static Icon, name: &'static str, up: bool| {
        ToolbarButton::new(icon, name)
            .disabled(!e.can_shift(number, up))
            .on_click(move |s| {
                with(s, |e| e.shift_animation(number, up));
            })
            .build(k, t)
            .key(format!("slides-motion-{name}"))
    };
    let play = ToolbarButton::new(&PLAY, "Play this animation")
        .on_click_tx(move |s, tx| {
            with(s, |e| e.rehearse(Moves::Animation(number)));
            tx.wake_at(tx.clock());
        })
        .build(k, t)
        .key("slides-motion-play-one");
    let remove = ToolbarButton::new(&glyphs::CLOSE, "Remove animation")
        .on_click(move |s| {
            with(s, |e| e.remove_animation(number));
        })
        .build(k, t)
        .key("slides-motion-remove");
    row()
        .w_full()
        .center_y()
        .gap(2.0)
        .child(play)
        .child(shift(&UP, "Move earlier", true))
        .child(shift(&DOWN, "Move later", false))
        .child(el().grow(1.0))
        .child(remove)
}

/// How much an effect does: its name, its field in an operation, its range, and its unit.
fn amount(
    effect: &str,
) -> Option<(
    &'static str,
    &'static str,
    RangeInclusive<f64>,
    &'static str,
)> {
    match effect {
        "grow_shrink" => Some(("Size", "size", 0.0..=1000.0, "%")),
        "spin" => Some(("Turn", "degrees", 0.0..=3600.0, "°")),
        "transparency" => Some(("Clear", "transparency", 0.0..=100.0, "%")),
        _ => None,
    }
}

fn color(e: &DeckEditor, now: Option<Color>, t: &ThemeTokens) -> El {
    let own = Choice::Color;
    let swatch = el()
        .h(layout::FIELD_HEIGHT)
        .radius(layout::RADIUS_MD)
        .fill(now.unwrap_or(t.fill_soft))
        .border(1.0, t.border_strong)
        .cursor(Cursor::Pointer)
        .focusable(true)
        .role("button")
        .label("Color")
        .expanded(e.menu == Some(Menu::Motion(own)))
        .on_press(move |s: &mut AppState| {
            with(s, |e| open(e, own));
        })
        .key(own.anchor());
    line("Color", swatch, t)
}

/// How the chosen video or sound plays.
fn playback(e: &DeckEditor, media: &Media, k: &Kit, t: &ThemeTokens) -> El {
    let title = if media.is_video { "Video" } else { "Sound" };
    let now = menus::media_start(media.start).to_owned();
    let mut out = section(title, k, t).child(choice(e, "Start", now, Choice::MediaStart, k, t));
    let volume = e
        .panel
        .volume
        .unwrap_or_else(|| (media.volume * 100.0).round());
    let slider = Slider::new("slides-motion-volume", volume)
        .range(0.0..=100.0)
        .keyboard_step(5.0)
        .value_text(format!("{volume:.0}%"))
        .label("Volume")
        .hide_label()
        .control_size(ControlSize::Small)
        .fill()
        .on_change(|s: &mut AppState, to, is_final| {
            with(s, |e| {
                e.panel.volume = (!is_final).then_some(to);
                if is_final {
                    e.change_media(json!({ "volume": to.round() }));
                }
            });
        })
        .build(k);
    out = out.child(line("Volume", slider, t));
    let mut flags = vec![
        ("Mute", "muted", media.is_muted),
        ("Loop until stopped", "loop", media.loops),
        (
            "Hide while not playing",
            "hide_when_stopped",
            media.hides_when_stopped,
        ),
        ("Rewind after playing", "rewind", media.rewinds),
        (
            "Play across slides",
            "across_slides",
            media.plays_across_slides(),
        ),
    ];
    if media.is_video {
        flags.push(("Play full screen", "full_screen", media.full_screen));
    }
    for (name, field, is_on) in flags {
        out = out.child(check(name, is_on, k, t, move |e| {
            e.change_media(json!({ field: !is_on }));
        }));
    }
    // A file that is missing or online does not play here.
    if !matches!(media.file, MediaFile::Inside(_) | MediaFile::Linked(_)) {
        return out;
    }
    for (field, name, label, op, now) in [
        (
            Field::TrimStart,
            "Skip first",
            "Seconds to skip at the start",
            "trim_start",
            media.trim.0,
        ),
        (
            Field::TrimEnd,
            "Skip last",
            "Seconds to skip at the end",
            "trim_end",
            media.trim.1,
        ),
        (
            Field::FadeIn,
            "Fade in",
            "Seconds to fade in",
            "fade_in",
            media.fade.0,
        ),
        (
            Field::FadeOut,
            "Fade out",
            "Seconds to fade out",
            "fade_out",
            media.fade.1,
        ),
    ] {
        let number = Number {
            range: 0.0..=86_400.0,
            ..Number::seconds(field, name, label, Some(now))
        };
        out = out.child(number.build(e, k, t, move |e, seconds| {
            e.change_media(json!({ op: seconds }));
        }));
    }
    out.child(moments(e, media, k, t))
        .child(captions(media, k, t))
}

/// The languages of the captions, and the buttons that add or remove them.
fn captions(media: &Media, k: &Kit, t: &ThemeTokens) -> El {
    let names = media.captions.iter().map(|own| {
        let known = [&own.label, &own.language];
        let known = known.into_iter().find(|name| !name.is_empty());
        known.map_or("Captions", |name| name.as_str())
    });
    let names = names.collect::<Vec<_>>().join(", ");
    let add = secondary_button("Add captions")
        .control_size(ControlSize::Small)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            if let Some(op) = with(s, |e| e.media_op()).flatten() {
                choose_captions(op, tx);
            }
        })
        .build(k)
        .key("slides-motion-add-captions");
    let remove = ToolbarButton::new(&glyphs::CLOSE, "Remove captions")
        .muted(true)
        .on_click(|s| {
            with(s, |e| e.change_media(json!({ "captions": "none" })));
        })
        .build(k, t)
        .key("slides-motion-remove-captions");
    let has_captions = !names.is_empty();
    let list = has_captions.then(|| {
        let names = text(names).font(t.ui_small).color(t.text_base).truncate();
        row()
            .w_full()
            .center_y()
            .child(names.grow(1.0).min_w(0.0))
            .child(remove)
    });
    let title = has_captions.then(|| hint("Captions", t).font(t.caption));
    col()
        .key("slides-motion-captions")
        .w_full()
        .gap(layout::SPACE_SM)
        .children(title)
        .children(list)
        .child(row().child(add))
}

/// The bookmarks, and what can be done with the moment at which the editor plays the file.
fn moments(e: &DeckEditor, media: &Media, k: &Kit, t: &ThemeTokens) -> El {
    let title = (!media.bookmarks.is_empty()).then(|| hint("Bookmarks", t).font(t.caption));
    let own = col()
        .key("slides-motion-bookmarks")
        .w_full()
        .gap(layout::SPACE_SM)
        .children(title);
    let own = own.children(media.bookmarks.iter().map(|own| {
        let name = own.name.clone();
        let remove = ToolbarButton::new(&glyphs::CLOSE, format!("Remove {name}"))
            .muted(true)
            .on_click(move |s| {
                with(s, |e| e.remove_bookmark(&name));
            })
            .build(k, t)
            .key(format!("slides-motion-unmark-{}", own.name));
        let time = clock(f64::from(own.at - media.trim.0));
        row()
            .key(format!("slides-motion-bookmark-{}", own.name))
            .w_full()
            .center_y()
            .gap(layout::SPACE_SM)
            .child(text(time).font(t.ui_small).color(t.text_muted))
            .child(
                text(own.name.clone())
                    .font(t.ui_small)
                    .color(t.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(remove)
    }));
    let Some(at) = e.moment(media) else {
        let words = "Play it and pause to add a bookmark, where an animation can start.";
        return own.child(hint(words, t).key("slides-motion-how"));
    };
    let action = |words: String, key: &'static str, work: fn(&mut DeckEditor)| {
        let button = secondary_button(words)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                with(s, work);
            })
            .build(k)
            .key(key);
        row().key(format!("{key}-line")).child(button)
    };
    let mark = format!("Add a bookmark at {}", clock(at));
    let cover = media.is_video.then(|| {
        action(
            "Use this moment as the picture".into(),
            "slides-motion-cover",
            DeckEditor::choose_cover,
        )
    });
    own.child(action(mark, "slides-motion-mark", DeckEditor::add_bookmark))
        .children(cover)
}
