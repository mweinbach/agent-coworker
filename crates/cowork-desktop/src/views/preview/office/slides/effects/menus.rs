//! The menus of the panel.

use cowork_office::slides::{
    Cause, Class, EFFECTS, EffectKind, MediaStart, Row, Sound, Start, Transition, TransitionGroup,
    TransitionInfo, Unit, transitions,
};
use rune::{El, text};
use rune_kit::Kit;
use serde_json::json;

use super::{DeckEditor, SoundOf};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{MenuRow, menu_separator};
use crate::views::preview::office::slides::media::choose_sound;
use crate::views::preview::office::slides::view::{Menu, run};
use crate::views::preview::office::slides::with;

/// Shapes that are offered as something to click on.
const MAX_TRIGGERS: usize = 40;
const REPEATS: [(&str, &str); 7] = [
    ("Once", "1"),
    ("2 times", "2"),
    ("3 times", "3"),
    ("5 times", "5"),
    ("10 times", "10"),
    ("Until the next click", "until_click"),
    ("Until the slide ends", "until_end"),
];

/// What a menu of the panel chooses.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in super::super) enum Choice {
    Transition,
    TransitionDirection,
    /// The kind of a new animation, then the effect.
    Add,
    AddOf(Class),
    Effect,
    Direction,
    Color,
    Start,
    Repeat,
    /// Whether the text moves as one, by word, or by letter.
    Text,
    MediaStart,
    Sound(SoundOf),
}

impl Choice {
    /// The key of the control that opens the menu.
    pub fn anchor(self) -> String {
        match self {
            // The second menu opens where the first one was.
            Self::AddOf(_) => Self::Add.anchor(),
            Self::Sound(of) => format!("slides-motion-sound-{of:?}"),
            own => format!("slides-motion-{own:?}"),
        }
    }
}

/// A direction as it is said after the name of an effect.
pub(super) fn words(name: &str) -> String {
    name.replace('_', " ")
}

fn title(words: &str) -> String {
    let mut letters = words.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

/// A direction by itself.
pub(super) fn direction(name: &str) -> String {
    match name {
        // The spokes of a wheel.
        "1" => "1 spoke".into(),
        n if n.parse::<u32>().is_ok() => format!("{n} spokes"),
        name => title(&words(name)),
    }
}

pub(super) fn class(class: Class) -> &'static str {
    match class {
        Class::Entrance => "Entrance",
        Class::Emphasis => "Emphasis",
        Class::Exit => "Exit",
        Class::Path => "Movement",
        Class::Media => "Playback",
    }
}

pub(super) fn start(start: Start) -> &'static str {
    match start {
        Start::Click => "On click",
        Start::With => "With previous",
        Start::After => "After previous",
    }
}

pub(super) fn media_start(start: MediaStart) -> &'static str {
    match start {
        MediaStart::Automatic => "With the slide",
        MediaStart::OnClick => "When clicked",
        MediaStart::InSequence => "In click order",
    }
}

/// How an effect goes through the text of its shape.
pub(super) fn text_by(unit: Option<Unit>) -> &'static str {
    match unit {
        None => "All at once",
        Some(Unit::Word) => "By word",
        Some(Unit::Letter) => "By letter",
    }
}

pub(super) fn repeat(row: &Row<'_>) -> String {
    let own = row.first();
    if own.is_endless() {
        let name = if own.until_click {
            "until_click"
        } else {
            "until_end"
        };
        let known = REPEATS.iter().find(|(_, own)| *own == name);
        return known
            .map(|(label, _)| (*label).to_owned())
            .unwrap_or_default();
    }
    let times = own.pace.repeat;
    if times == 1.0 {
        "Once".into()
    } else {
        format!("{times} times")
    }
}

/// The name of a transition, also of one that only PowerPoint has.
pub(super) fn transition(own: Option<&Transition>) -> String {
    let Some(own) = own else {
        return "None".into();
    };
    let known = TransitionInfo::of(&own.name);
    known.map_or_else(|| title(&words(&own.name)), |known| known.label.to_owned())
}

const NO_SOUND: &str = "No sound";
const STOP_SOUND: &str = "Stop the previous sound";

pub(super) fn sound(own: Option<&Sound>) -> String {
    match own {
        None => NO_SOUND.into(),
        Some(Sound::Stop) => STOP_SOUND.into(),
        Some(Sound::Play { name, .. }) if name.is_empty() => "Unnamed sound".into(),
        Some(Sound::Play { name, .. }) => name.clone(),
    }
}

fn transition_group(group: TransitionGroup) -> &'static str {
    match group {
        TransitionGroup::Subtle => "Subtle",
        TransitionGroup::Exciting => "Exciting",
        TransitionGroup::Content => "Moves only the content",
    }
}

/// The directions of the transition of the slide.
pub(super) fn transition_directions(own: Option<&Transition>) -> &'static [&'static str] {
    let known = own.and_then(|own| TransitionInfo::of(&own.name));
    known.map_or(&[], |known| known.directions)
}

/// The effects of a kind that need nothing drawn first.
fn effects(class: Class) -> impl Iterator<Item = &'static EffectKind> {
    EFFECTS.iter().filter(move |kind| {
        let fits = match class {
            Class::Exit => kind.leaves,
            class => kind.class == class,
        };
        fits && kind.name != "custom_path"
    })
}

pub(super) fn open(e: &mut DeckEditor, choice: Choice) {
    let menu = Menu::Motion(choice);
    e.menu = (e.menu != Some(menu)).then_some(menu);
}

fn heading(words: &str, t: &ThemeTokens) -> El {
    let out = text(words.to_owned()).font(t.caption).color(t.text_muted);
    out.px(8.0).py(3.0)
}

pub(in super::super) fn rows(e: &DeckEditor, choice: Choice, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    fn item<R>(
        label: impl Into<String>,
        is_own: bool,
        k: &Kit,
        t: &ThemeTokens,
        work: impl Fn(&mut DeckEditor) -> R + 'static,
    ) -> El {
        let label = label.into();
        let key = format!("slides-motion-choose-{label}");
        let row = MenuRow::new(label).selected(is_own);
        row.on_click_tx(run(work)).build(k, t).key(key)
    }
    let animations = e.animations();
    let picked = e.picked_animation();
    let own = picked.and_then(|n| animations.get(n - 1));
    let kind = own.and_then(Row::kind);
    match choice {
        Choice::Transition => {
            let own = e.transition().map_or("none", |own| own.name.as_str());
            let mut out = Vec::new();
            for group in TransitionGroup::ALL {
                if !out.is_empty() {
                    out.push(menu_separator(t));
                }
                out.push(heading(transition_group(group), t));
                let rows = transitions().filter(|own| own.group == group);
                out.extend(rows.map(|new| {
                    item(new.label, new.name == own, k, t, move |e| {
                        e.change_transition(json!({ "type": new.name }), new.name != "none");
                    })
                }));
            }
            out
        }
        Choice::TransitionDirection => {
            let own = e.transition();
            let now = own.and_then(|own| own.direction);
            let name = own.map(|own| own.name.clone()).unwrap_or_default();
            let rows = transition_directions(own).iter().map(|direction_name| {
                let name = name.clone();
                let label = direction(direction_name);
                item(label, now == Some(*direction_name), k, t, move |e| {
                    let op = json!({ "type": name, "direction": direction_name });
                    e.change_transition(op, true);
                })
            });
            rows.collect()
        }
        Choice::Add => {
            let rows = Class::CHOICES.into_iter().map(|own| {
                MenuRow::new(class(own))
                    .on_click(move |s: &mut AppState| {
                        with(s, |e| e.menu = Some(Menu::Motion(Choice::AddOf(own))));
                    })
                    .build(k, t)
                    .key(format!("slides-motion-kind-{}", own.name()))
            });
            rows.collect()
        }
        Choice::AddOf(class) => {
            let rows = effects(class).map(|kind| {
                let add = run(move |e| {
                    e.add_animation(kind.name, class.name(), kind.needs_color);
                });
                MenuRow::new(kind.label)
                    .on_click_tx(move |s, tx| {
                        add(s, tx);
                        super::panel::reveal(s, tx);
                    })
                    .build(k, t)
                    .key(format!("slides-motion-add-{}", kind.name))
            });
            rows.collect()
        }
        Choice::Effect => {
            let Some(class) = own.map(|row| row.first().class) else {
                return Vec::new();
            };
            let rows = effects(class).map(|new| {
                let is_own = kind.is_some_and(|(own, _)| own.name == new.name);
                item(new.label, is_own, k, t, move |e| {
                    let mut op = json!({ "effect": new.name, "kind": class.name() });
                    if new.needs_color && e.effect_color().is_none() {
                        op["color"] = "accent2".into();
                    }
                    e.change_animation(op, true);
                })
            });
            rows.collect()
        }
        Choice::Direction => {
            let Some((kind, now)) = kind else {
                return Vec::new();
            };
            let rows = kind.directions.iter().map(|(name, _)| {
                item(direction(name), *name == now, k, t, move |e| {
                    e.change_animation(json!({ "direction": name }), true);
                })
            });
            rows.collect()
        }
        Choice::Start => {
            let trigger = own.and_then(|row| row.trigger);
            let now = own.map(|row| row.first().start);
            let mut out: Vec<El> = Start::ALL
                .into_iter()
                .map(|own| {
                    let is_own = trigger.is_none() && now == Some(own);
                    item(start(own), is_own, k, t, move |e| {
                        let op = json!({ "start": own.name(), "trigger": "none" });
                        e.change_animation(op, false);
                    })
                })
                .collect();
            let shapes = e.shapes().iter().filter(|s| s.parent.is_none());
            let shapes: Vec<_> = shapes.take(MAX_TRIGGERS).collect();
            if !shapes.is_empty() {
                out.push(menu_separator(t));
                out.push(heading("On a click on", t));
            }
            out.extend(shapes.into_iter().map(|shape| {
                let id = shape.id.clone();
                item(
                    &shape.name,
                    trigger.is_some_and(|t| t.is_click_on(&id)),
                    k,
                    t,
                    move |e| {
                        let op = json!({ "start": "on_click", "trigger": id });
                        e.change_animation(op, false);
                    },
                )
                .key(format!("slides-motion-click-{}", shape.id))
            }));
            let media = e.motion.iter().flat_map(|m| &m.motion.media);
            for own in media.filter(|own| !own.bookmarks.is_empty()) {
                let name = super::panel::shape_name(e, &own.shape);
                out.push(menu_separator(t));
                out.push(heading(&format!("When {name} gets to"), t));
                out.extend(own.bookmarks.iter().map(|mark| {
                    let cause = Cause {
                        shape: own.shape.clone(),
                        bookmark: Some(mark.name.clone()),
                    };
                    let is_own = trigger == Some(&cause);
                    let key = format!("slides-motion-mark-{}-{}", own.shape, mark.name);
                    item(&mark.name, is_own, k, t, move |e| {
                        let op = json!({ "start": "on_click", "trigger": cause.shape, "bookmark": cause.bookmark });
                        e.change_animation(op, false);
                    })
                    .key(key)
                }));
            }
            out
        }
        Choice::Repeat => {
            let now = own.map(repeat);
            let rows = REPEATS.into_iter().map(|(label, name)| {
                item(label, now.as_deref() == Some(label), k, t, move |e| {
                    let times = name.parse::<u32>();
                    let times = times.map_or_else(|_| json!(name), |n| json!(n));
                    e.change_animation(json!({ "repeat": times }), false);
                })
            });
            rows.collect()
        }
        Choice::Text => {
            let now = own.and_then(Row::spread).map(|spread| spread.unit);
            let all = [None].into_iter().chain(Unit::ALL.map(Some));
            let rows = all.map(|unit| {
                item(text_by(unit), now == unit, k, t, move |e| {
                    let name = unit.map_or("whole", Unit::name);
                    e.change_animation(json!({ "text_by": name }), false);
                })
            });
            rows.collect()
        }
        Choice::MediaStart => {
            let now = e.chosen_media().map(|media| media.start);
            let rows = MediaStart::ALL.into_iter().map(|own| {
                item(media_start(own), now == Some(own), k, t, move |e| {
                    e.change_media(json!({ "start": own.name() }));
                })
            });
            rows.collect()
        }
        Choice::Sound(of) => {
            let own = match of {
                SoundOf::Transition => e.transition().and_then(|t| t.sound.as_ref()),
                SoundOf::Animation => own.and_then(|row| row.first().sound.as_ref()),
            };
            let is_none = own.is_none();
            let stops = own == Some(&Sound::Stop);
            let mut out = vec![
                item(NO_SOUND, is_none, k, t, move |e| {
                    e.change_sound(of, "none");
                }),
                item(STOP_SOUND, stops, k, t, move |e| {
                    e.change_sound(of, "stop_previous");
                }),
            ];
            // The one it has. Choosing it again changes nothing.
            if !is_none && !stops {
                out.push(item(sound(own), true, k, t, |_| {}));
            }
            out.push(menu_separator(t));
            let choose = MenuRow::new("Choose a WAV file…").on_click_tx(move |s, tx| {
                let op = with(s, |e| {
                    e.menu = None;
                    e.sound_op(of)
                });
                if let Some(op) = op.flatten() {
                    choose_sound(op, tx);
                }
            });
            out.push(choose.build(k, t).key("slides-motion-choose-sound"));
            out
        }
        // Colors are swatches, which the other color menus share.
        Choice::Color => Vec::new(),
    }
}
