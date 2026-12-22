//! The video and sound of a running show.

use std::borrow::Cow;

use cowork_office::slides::{Cause, Command, Sound};
use rune::Waker;

use super::super::media::{Clip, Problem};
use super::scene::Scene;
use super::speaker::Speaker;

/// Files that are opened before they are played.
const MAX_PREPARED: usize = 4;

/// Something to play or stop at a moment.
pub(in super::super) struct Cue {
    pub at: f64,
    pub work: Work,
}

pub(in super::super) enum Work {
    /// What the video or sound of a shape does.
    Media(String, Command),
    /// The sound of a transition or animation.
    Sound(Sound),
}

struct Own {
    slide: String,
    /// Slides it may still go on for.
    left: u32,
    clip: Clip,
}

/// How long a word about captions stays.
const SHORTLY: f64 = 2.0;

/// Which captions are shown, for the whole show.
#[derive(Clone, Copy, PartialEq)]
enum Captions {
    Track(usize),
    Off,
}

pub(in super::super) struct Reel {
    slide: String,
    clips: Vec<Own>,
    cues: Vec<Cue>,
    pub speaker: Speaker,
    waker: Option<Waker>,
    /// Why something does not play, or what was switched.
    pub notice: Option<Cow<'static, str>>,
    /// When the notice goes by itself.
    notice_ends: Option<f64>,
    captions: Captions,
    /// Bookmarks that video and sound came to.
    passed: Vec<Cause>,
}

impl Default for Reel {
    fn default() -> Self {
        Self {
            slide: String::new(),
            clips: Vec::new(),
            cues: Vec::new(),
            speaker: Speaker::default(),
            waker: None,
            notice: None,
            notice_ends: None,
            captions: Captions::Track(0),
            passed: Vec::new(),
        }
    }
}

impl Reel {
    /// Makes the video and sound of a new slide ready. What belongs to the slides before it ends,
    /// unless it goes on across slides.
    pub fn enter(&mut self, scene: &Scene, waker: Option<&Waker>) {
        self.slide.clone_from(&scene.want.slide);
        self.cues.clear();
        self.speaker.enter(scene);
        self.waker = waker.cloned();
        self.notice = None;
        self.clips.retain_mut(|own| {
            own.left = own.left.saturating_sub(1);
            own.left > 0 && own.clip.is_on() && own.slide != self.slide
        });
        for (i, film) in scene.media.iter().enumerate() {
            let mut clip = Clip::new(film.clone(), waker.cloned());
            if i < MAX_PREPARED {
                clip.prepare();
            }
            self.clips.push(Own {
                slide: self.slide.clone(),
                left: film.media.slides,
                clip,
            });
        }
    }

    /// The video or sound of a shape on the current slide.
    pub fn of(&self, slide: &str, shape: &str) -> Option<&Clip> {
        let mut own = self.clips.iter().filter(|own| own.slide == slide);
        let own = own.find(|own| own.clip.media.shape == shape)?;
        Some(&own.clip)
    }

    /// What is said now in the video or sound of a shape.
    pub fn caption<'a>(&self, clip: &'a Clip) -> Option<&'a str> {
        match self.captions {
            Captions::Track(track) => clip.caption(track),
            Captions::Off => None,
        }
    }

    /// The captions that belong below the slide: those of sounds, of a video that fills the screen,
    /// and those that ask for it.
    pub fn captions_below(&self) -> impl Iterator<Item = &str> {
        let own = self.clips.iter().map(|own| &own.clip);
        own.filter(|clip| !clip.has_captions_on_it())
            .filter_map(|clip| self.caption(clip))
    }

    /// Shows the captions of the next language, and after the last one none.
    pub fn switch_captions(&mut self, now: f64) {
        let tracks = self.clips.iter().map(|own| &own.clip.media.captions);
        let Some(tracks) = tracks.max_by_key(|own| own.len()).filter(|t| !t.is_empty()) else {
            self.tell("There are no captions on this slide.".into(), now);
            return;
        };
        let next = match self.captions {
            Captions::Track(track) => track + 1,
            Captions::Off => 0,
        };
        let (captions, words) = match tracks.get(next) {
            Some(track) => {
                let name = [&track.label, &track.language];
                let name = name.into_iter().find(|name| !name.is_empty());
                let name = name.map_or_else(|| (next + 1).to_string(), Clone::clone);
                (Captions::Track(next), format!("Captions: {name}").into())
            }
            None => (Captions::Off, "Captions are off.".into()),
        };
        self.captions = captions;
        self.tell(words, now);
    }

    fn tell(&mut self, words: Cow<'static, str>, now: f64) {
        self.notice = Some(words);
        self.notice_ends = Some(now + SHORTLY);
    }

    /// The bookmarks that were passed since they were last taken.
    pub fn passed(&mut self) -> Vec<Cause> {
        std::mem::take(&mut self.passed)
    }

    /// The one that fills the screen.
    pub fn full(&self) -> Option<&Clip> {
        let mut own = self.clips.iter().filter(|own| own.slide == self.slide);
        let is_full = |own: &&Own| own.clip.media.full_screen && own.clip.is_on();
        own.find(is_full).map(|own| &own.clip)
    }

    fn complain(&mut self, problem: Option<&'static str>) {
        if let Some(problem) = problem {
            (self.notice, self.notice_ends) = (Some(problem.into()), None);
        }
    }

    fn run(&mut self, shape: &str, command: Command) {
        let mut own = self.clips.iter_mut().filter(|own| own.slide == self.slide);
        let Some(own) = own.find(|own| own.clip.media.shape == shape) else {
            return;
        };
        own.clip.run(command);
        let problem = own.clip.problem().map(Problem::message);
        if command != Command::Stop {
            self.complain(problem);
        }
    }

    pub fn toggle(&mut self, shape: &str) {
        self.run(shape, Command::Toggle);
    }

    /// Does at once what was still to come, as a click does.
    pub fn hurry(&mut self) {
        for cue in &mut self.cues {
            cue.at = 0.0;
        }
    }

    pub fn add(&mut self, cues: impl IntoIterator<Item = Cue>) {
        self.cues.extend(cues);
    }

    /// Moves on to `now`. Returns whether the picture changed.
    pub fn tick(&mut self, now: f64) -> bool {
        let is_due = |cue: &mut Cue| cue.at <= now;
        let due: Vec<Cue> = self.cues.extract_if(.., is_due).collect();
        for cue in &due {
            match &cue.work {
                Work::Media(shape, command) => self.run(shape, *command),
                Work::Sound(sound) => {
                    let problem = self.speaker.play(sound, self.waker.as_ref());
                    self.complain(problem);
                }
            }
        }
        let mut changed = !due.is_empty();
        let problem = self.speaker.tick();
        changed |= problem.is_some();
        self.complain(problem);
        if self.notice_ends.is_some_and(|end| end <= now) {
            (self.notice, self.notice_ends) = (None, None);
            changed = true;
        }
        let mut problem = None;
        for own in &mut self.clips {
            let is_new = own.clip.tick();
            changed |= is_new;
            if is_new {
                problem = own.clip.problem().map(Problem::message).or(problem);
            }
            let bookmarks = own.clip.passed().into_iter();
            if own.slide == self.slide {
                self.passed.extend(bookmarks.map(|name| Cause {
                    shape: own.clip.media.shape.clone(),
                    bookmark: Some(name),
                }));
            }
        }
        self.complain(problem);
        changed
    }

    /// When the next [`Self::tick`] matters.
    pub fn next(&self, now: f64) -> Option<f64> {
        let cues = self.cues.iter().map(|cue| cue.at);
        let cues = cues.chain(self.notice_ends);
        let clips = self.clips.iter().filter_map(|own| own.clip.rest());
        let rests = clips.chain(self.speaker.rest());
        cues.chain(rests.map(|rest| now + rest)).reduce(f64::min)
    }
}
