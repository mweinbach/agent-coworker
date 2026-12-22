//! The video and sound of a running show.

use cowork_office::slides::{Command, Sound};
use rune::Waker;

use super::super::media::Clip;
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

#[derive(Default)]
pub(in super::super) struct Reel {
    slide: String,
    clips: Vec<Own>,
    cues: Vec<Cue>,
    pub speaker: Speaker,
    waker: Option<Waker>,
    /// Why something does not play.
    pub notice: Option<&'static str>,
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
        for (i, (media, source)) in scene.media.iter().enumerate() {
            let mut clip = Clip::new(media.clone(), source.clone(), waker.cloned());
            if i < MAX_PREPARED {
                clip.prepare();
            }
            self.clips.push(Own {
                slide: self.slide.clone(),
                left: media.slides,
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

    /// The one that fills the screen.
    pub fn full(&self) -> Option<&Clip> {
        let mut own = self.clips.iter().filter(|own| own.slide == self.slide);
        let is_full = |own: &&Own| own.clip.media.full_screen && own.clip.is_on();
        own.find(is_full).map(|own| &own.clip)
    }

    fn run(&mut self, shape: &str, command: Command) {
        let mut own = self.clips.iter_mut().filter(|own| own.slide == self.slide);
        let Some(own) = own.find(|own| own.clip.media.shape == shape) else {
            return;
        };
        own.clip.run(command);
        if command != Command::Stop
            && let Some(problem) = own.clip.problem()
        {
            self.notice = Some(problem.message());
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
                    self.notice = problem.or(self.notice);
                }
            }
        }
        let mut changed = !due.is_empty();
        if let Some(problem) = self.speaker.tick() {
            self.notice = Some(problem);
            changed = true;
        }
        for own in &mut self.clips {
            let is_new = own.clip.tick();
            changed |= is_new;
            if is_new && let Some(problem) = own.clip.problem() {
                self.notice = Some(problem.message());
            }
        }
        changed
    }

    /// When the next [`Self::tick`] matters.
    pub fn next(&self, now: f64) -> Option<f64> {
        let cues = self.cues.iter().map(|cue| cue.at);
        let clips = self.clips.iter().filter_map(|own| own.clip.rest());
        let rests = clips.chain(self.speaker.rest());
        cues.chain(rests.map(|rest| now + rest)).reduce(f64::min)
    }
}
