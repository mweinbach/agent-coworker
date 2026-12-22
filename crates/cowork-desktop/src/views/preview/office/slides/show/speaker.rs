//! The sounds of transitions and animations. Only one of them plays at a time.

use cowork_office::slides::Sound;
use rune::Waker;
use rune::media::MediaSource;

use super::super::media::{Clip, Film, Problem};
use super::scene::Scene;

#[derive(Default)]
pub(in super::super) struct Speaker {
    /// The sounds of the slide, with their files.
    ready: Vec<(Sound, Result<MediaSource, Problem>)>,
    /// The last one goes on when the next slide comes.
    clip: Option<Clip>,
}

impl Speaker {
    pub fn enter(&mut self, scene: &Scene) {
        self.ready.clone_from(&scene.sounds);
    }

    /// Ends the sound before and plays this one. Returns why it does not play.
    pub fn play(&mut self, sound: &Sound, waker: Option<&Waker>) -> Option<&'static str> {
        self.clip = None;
        let media = sound.media()?;
        let (_, source) = self.ready.iter().find(|(own, _)| own == sound)?;
        let mut clip = Clip::new(Film::new(media, source.clone()), waker.cloned());
        clip.play(0.0);
        let problem = clip.problem().map(Problem::message);
        self.clip = Some(clip);
        problem
    }

    /// Follows the sound. Returns why it does not play, once.
    pub fn tick(&mut self) -> Option<&'static str> {
        let clip = self.clip.as_mut()?;
        let has_ended = clip.tick();
        let problem = clip.problem().map(Problem::message);
        problem.filter(|_| has_ended)
    }

    /// Seconds until the next [`Self::tick`] matters.
    pub fn rest(&self) -> Option<f64> {
        self.clip.as_ref()?.rest()
    }

    pub fn is_playing(&self) -> bool {
        self.clip.as_ref().is_some_and(Clip::is_playing)
    }
}
