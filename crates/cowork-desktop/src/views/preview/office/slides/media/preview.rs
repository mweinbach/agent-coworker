//! Playing one video or sound in the editor: a play button at each, and a bar while it plays.

use cowork_office::render::Rect;
use cowork_office::slides::{Media, ShapeBox};
use rune::media::MediaSource;
use rune::{Cursor, El, Icon, SurfaceFit, Tx, Waker, el, row, text};
use rune_kit::{ControlSize, Kit, Slider, glyphs};

use super::{Clip, Film, Problem};
use crate::actions::{Action, ShellAction};
use crate::state::AppState;
use crate::theme::ThemeTokens;
use crate::views::base::{ToolbarButton, ghost_button};
use crate::views::preview::office::slides::{DeckEditor, PLAY, with};

/// How often the time on screen moves on.
const CLOCK: f64 = 0.2;
const BAR_HEIGHT: f32 = 34.0;
const BAR_WIDTH: f32 = 280.0;

static PAUSE: Icon = Icon {
    name: "slides-pause",
    view: 24.0,
    body: r#"<g fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M8 5v14M16 5v14"/></g>"#,
};

/// The video or sound that was asked for, until its file is found.
#[derive(Clone, PartialEq)]
pub(in super::super) struct Finding {
    pub slide: String,
    pub media: Media,
}

/// The one that is open in the editor.
pub(in super::super) struct Preview {
    pub of: Finding,
    clip: Clip,
}

impl Preview {
    /// Plays a file that was found.
    pub fn new(of: Finding, source: Result<MediaSource, Problem>, waker: Option<Waker>) -> Self {
        let mut clip = Clip::new(Film::new(of.media.clone(), source), waker);
        clip.play(0.0);
        Self { of, clip }
    }

    /// Takes over the bookmarks, when nothing else is new.
    pub fn mark(&mut self, new: &Media) {
        let old = &mut self.of.media;
        let bookmarks = std::mem::replace(&mut old.bookmarks, new.bookmarks.clone());
        if old == new {
            self.clip.media.bookmarks.clone_from(&new.bookmarks);
        } else {
            old.bookmarks = bookmarks;
        }
    }

    /// How far it is, once it can play.
    pub fn moment(&self) -> Option<f64> {
        let can_play = self.clip.source().is_some();
        can_play.then(|| self.clip.progress().0)
    }

    pub fn source(&self) -> Option<&MediaSource> {
        self.clip.source()
    }

    fn is_of(&self, slide: &str, shape: &str) -> bool {
        self.of.slide == slide && self.of.media.shape == shape
    }

    #[cfg(all(test, any(target_os = "macos", target_os = "windows")))]
    pub fn clip(&self) -> &Clip {
        &self.clip
    }
}

impl DeckEditor {
    pub(in super::super) fn play_media(&mut self, shape: &str) {
        if let Some(open) = self
            .preview
            .as_mut()
            .filter(|p| p.is_of(&self.slide, shape))
        {
            open.clip.toggle();
            return;
        }
        self.preview = None;
        let motion = self.motion.as_ref();
        let media = motion.and_then(|m| m.motion.media.iter().find(|m| m.shape == shape));
        self.finding = media.map(|media| Finding {
            slide: self.slide.clone(),
            media: media.clone(),
        });
    }

    fn with_clip(&mut self, work: impl FnOnce(&mut Clip)) {
        if let Some(open) = &mut self.preview {
            work(&mut open.clip);
        }
    }
}

/// Moves the open video or sound on to this moment. Returns whether the picture changed.
pub(in super::super) fn tick(s: &mut AppState, tx: &mut Tx) -> bool {
    let own = with(s, |e| {
        let clip = &mut e.preview.as_mut()?.clip;
        let changed = clip.tick();
        clip.is_playing()
            .then(|| clip.rest().map_or(CLOCK, |rest| rest.min(CLOCK)))
            .map_or(Some((changed, None)), |rest| Some((true, Some(rest))))
    });
    let Some((changed, rest)) = own.flatten() else {
        return false;
    };
    if let Some(rest) = rest {
        tx.wake_at(tx.clock() + rest);
    }
    changed
}

pub(in super::super) fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

fn button(shape: &ShapeBox, is_playing: bool, t: &ThemeTokens, k: &Kit) -> El {
    let (icon, verb) = if is_playing {
        (&PAUSE, "Pause")
    } else {
        (&PLAY, "Play")
    };
    let id = shape.id.clone();
    ToolbarButton::new(icon, format!("{verb} {}", shape.name))
        .on_click_tx(move |s, tx| {
            with(s, |e| e.play_media(&id));
            tx.wake_at(tx.clock());
        })
        .build(k, t)
        .key(format!("slides-media-{}", shape.id))
}

/// What is wrong, with the link to a file that is online.
fn trouble(problem: &Problem, k: &Kit, t: &ThemeTokens) -> El {
    let link = match problem {
        Problem::Online(address) => Some(address.clone()),
        _ => None,
    };
    let link = link.map(|address| {
        ghost_button("Open link")
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut AppState| {
                let ask = ShellAction::RequestExternalUrl(address.clone());
                s.dispatch(Action::Shell(ask));
            })
            .build(k)
            .key("slides-media-link")
    });
    row()
        .items_center()
        .gap(4.0)
        .pl(6.0)
        .min_w(0.0)
        .grow(1.0)
        .child(
            text(problem.message())
                .font(t.caption)
                .color(t.text_base)
                .wrap()
                .min_w(0.0)
                .grow(1.0),
        )
        .children(link)
}

fn controls(clip: &Clip, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let close = ToolbarButton::new(&glyphs::CLOSE, "Stop")
        .muted(true)
        .on_click(|s| {
            with(s, |e| e.preview = None);
        })
        .build(k, t)
        .key("slides-media-stop");
    if let Some(problem) = clip.problem() {
        return vec![trouble(problem, k, t), close];
    }
    let (at, length) = clip.progress();
    let most = length.unwrap_or(0.0).max(at);
    let shown = length.map_or_else(
        || clock(at),
        |length| format!("{} / {}", clock(at), clock(length)),
    );
    vec![
        Slider::new("slides-media-time", at as f32)
            .range(0.0..=most.max(0.1) as f32)
            .keyboard_step(5.0)
            .value_text(shown.clone())
            .label("Time")
            .hide_label()
            .control_size(ControlSize::Small)
            .fill()
            .on_change(|s: &mut AppState, to, is_final| {
                with(s, |e| e.with_clip(|clip| clip.seek(to.into(), is_final)));
            })
            .build(k),
        text(shown).font(t.caption).color(t.text_muted).nowrap(),
        close,
    ]
}

/// The bar of a video or sound, below it where there is room.
fn bar(
    shape: &ShapeBox,
    clip: Option<&Clip>,
    page: (f32, f32),
    zoom: f32,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    let Rect { x, y, w, h } = shape.bounds();
    let is_playing = clip.is_some_and(Clip::is_playing);
    let has_trouble = clip.is_some_and(|clip| clip.problem().is_some());
    let width = match clip {
        Some(_) => BAR_WIDTH.max(w * zoom).min(page.0 * zoom),
        None => BAR_HEIGHT,
    };
    // A message can take a few lines.
    let room = if has_trouble {
        BAR_HEIGHT * 2.0
    } else {
        BAR_HEIGHT
    };
    let middle = (x + w / 2.0) * zoom;
    let left = (middle - width / 2.0).clamp(0.0, (page.0 * zoom - width).max(0.0));
    let below = (y + h) * zoom + 4.0;
    let top = below.min(page.1 * zoom - room - 4.0).max(0.0);
    let content = match clip {
        Some(clip) => controls(clip, k, t),
        None => Vec::new(),
    };
    row()
        .absolute(left, top)
        .w(width)
        .min_h(BAR_HEIGHT)
        .py(if has_trouble { 6.0 } else { 0.0 })
        .items_center()
        .justify_center()
        .gap(6.0)
        .px(if clip.is_some() { 6.0 } else { 0.0 })
        .radius(9.0)
        .fill(t.panel_bg)
        .border(1.0, t.border_muted)
        .shadow(1.0, 6.0, t.scrim.alpha(0.2))
        .cursor(Cursor::Default)
        // A press beside a button must not reach the slide.
        .on_press(|_: &mut AppState| {})
        .role("group")
        .label(format!("Playback of {}", shape.name))
        .children((!has_trouble).then(|| button(shape, is_playing, t, k)))
        .children(content)
}

/// Everything about video and sound that lies over the slide in the editor.
pub(in super::super) fn layer(e: &DeckEditor, k: &Kit, t: &ThemeTokens) -> Vec<El> {
    let page = e.now.deck.size();
    let zoom = e.view_width / page.0.max(1.0);
    let media = e.motion.iter().flat_map(|m| &m.motion.media);
    let mut out = Vec::new();
    for media in media {
        let Some(shape) = e.shape(&media.shape) else {
            continue;
        };
        let open = e.preview.as_ref().filter(|p| p.is_of(&e.slide, &shape.id));
        let clip = open.map(|p| &p.clip);
        if let Some(picture) = clip.and_then(|clip| clip.picture(SurfaceFit::Stretch)) {
            let Rect { x, y, w, h } = shape.rect;
            out.push(
                el().absolute(x * zoom, y * zoom)
                    .size(w * zoom, h * zoom)
                    .rotate(shape.rotation.to_radians())
                    .inert()
                    .child(picture.w_full().h_full()),
            );
        }
        out.push(bar(shape, clip, page, zoom, k, t));
    }
    out
}
