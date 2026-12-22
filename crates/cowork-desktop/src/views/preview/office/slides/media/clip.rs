//! One video or sound that plays, with the settings the presentation gives it.

use std::sync::Arc;

use cowork_office::slides::{Caption, Command, Media};
use rune::media::{MediaSource, Player, PlayerState};
use rune::{El, SurfaceFit, Waker, el};

use super::find::{Film, Problem};

/// How often the volume follows a fade, and the clock on screen the time.
const FADE_STEP: f64 = 1.0 / 30.0;
/// A clip is over this close to its end, since players stop a little before it.
const NEAR: f64 = 0.02;
/// How soon to look again for a bookmark or caption that is due.
const MARK_STEP: f64 = 0.01;
/// Captions that may be there at once. Of more, only the last ones are looked at.
const MAX_OVERLAP: usize = 8;

/// The piece of a file that plays, in seconds.
#[derive(Clone, Copy, Debug)]
struct Span {
    start: f64,
    end: Option<f64>,
    fade: (f64, f64),
}

impl Span {
    fn new(media: &Media, length: Option<f64>) -> Self {
        let start = f64::from(media.trim.0);
        let end = length.map(|length| (length - f64::from(media.trim.1)).max(start));
        let fade = (f64::from(media.fade.0), f64::from(media.fade.1));
        Self { start, end, fade }
    }

    /// The share of the volume at a time of the file.
    fn share(&self, at: f64) -> f64 {
        let part = |time: f64, whole: f64| {
            if whole > 0.0 {
                (time / whole).clamp(0.0, 1.0)
            } else {
                1.0
            }
        };
        let comes = part(at - self.start, self.fade.0);
        let goes = self.end.map_or(1.0, |end| part(end - at, self.fade.1));
        comes.min(goes)
    }

    /// Seconds until the volume or the end needs attention again.
    fn rest(&self, at: f64) -> Option<f64> {
        let to_end = self.end? - at;
        let fades = at - self.start < self.fade.0 || to_end < self.fade.1;
        Some(if fades {
            FADE_STEP
        } else {
            (to_end - self.fade.1).max(FADE_STEP)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Before it was started, or after it was stopped.
    Stopped,
    Playing,
    Paused,
    /// It played to its end.
    Over,
}

pub(in super::super) struct Clip {
    pub media: Media,
    source: Result<MediaSource, Problem>,
    player: Option<Player>,
    state: State,
    waker: Option<Waker>,
    captions: Arc<[Vec<Caption>]>,
    /// The captions on screen, by track.
    shown: Vec<Option<usize>>,
    /// Bookmarks before this time of the file were passed.
    seen: f64,
    passed: Vec<String>,
}

/// The caption for a moment. The last one that started counts.
fn caption_at(list: &[Caption], at: f64) -> Option<usize> {
    let at = at as f32;
    let next = list.partition_point(|own| own.from <= at);
    let near = next.saturating_sub(MAX_OVERLAP)..next;
    near.rev().find(|i| list[*i].to > at)
}

impl Clip {
    pub fn new(film: Film, waker: Option<Waker>) -> Self {
        Self {
            media: film.media,
            source: film.source,
            player: None,
            state: State::Stopped,
            waker,
            shown: vec![None; film.captions.len()],
            captions: film.captions,
            seen: 0.0,
            passed: Vec::new(),
        }
    }

    /// Whether its captions go over its own picture.
    pub fn has_captions_on_it(&self) -> bool {
        self.media.is_video && !self.media.captions_on_slide && !self.media.full_screen
    }

    /// The words to show now, when there is this track.
    pub fn caption(&self, track: usize) -> Option<&str> {
        let own = (*self.shown.get(track)?)?;
        let own = self.captions.get(track)?.get(own)?;
        self.is_on().then_some(own.text.as_str())
    }

    /// The names of the bookmarks it came to since they were last taken.
    pub fn passed(&mut self) -> Vec<String> {
        std::mem::take(&mut self.passed)
    }

    /// The source, once more, for a picture of it.
    pub fn source(&self) -> Option<&MediaSource> {
        self.source.as_ref().ok()
    }

    /// Notes the bookmarks up to a time of the file.
    fn pass(&mut self, to: f64) {
        let own = self.media.bookmarks.iter();
        let own = own.filter(|b| (self.seen..to).contains(&f64::from(b.at)));
        self.passed.extend(own.map(|b| b.name.clone()));
        self.seen = self.seen.max(to);
    }

    /// Finds the captions of a time of the file. Returns whether they changed.
    fn follow_captions(&mut self, at: f64) -> bool {
        let mut changed = false;
        for (list, shown) in self.captions.iter().zip(&mut self.shown) {
            let now = caption_at(list, at);
            changed |= std::mem::replace(shown, now) != now;
        }
        changed
    }

    /// When the next bookmark or caption comes, as a time of the file.
    fn next_mark(&self, at: f64) -> Option<f64> {
        let marks = self.media.bookmarks.iter().map(|b| f64::from(b.at));
        // A bookmark counts just after its time.
        let marks = marks.filter(|b| *b >= self.seen).map(|b| b + 0.001);
        let captions = self.captions.iter().zip(&self.shown);
        let captions = captions.flat_map(|(list, shown)| {
            let next = list.partition_point(|own| f64::from(own.from) <= at);
            let next = list.get(next).map(|own| f64::from(own.from));
            let end = shown.and_then(|i| list.get(i)).map(|own| f64::from(own.to));
            [next, end].into_iter().flatten()
        });
        marks.chain(captions).reduce(f64::min)
    }

    /// Opens the file, so that it starts without a wait.
    pub fn prepare(&mut self) {
        let Ok(source) = &self.source else { return };
        if self.player.is_some() {
            return;
        }
        let own = if self.media.is_video {
            Player::new(source.clone())
        } else {
            Player::audio(source.clone())
        };
        own.set_muted(self.media.is_muted);
        own.set_volume(self.media.volume);
        if let Some(waker) = &self.waker {
            own.set_waker(waker.clone());
        }
        if self.media.trim.0 > 0.0 {
            own.seek(self.media.trim.0.into());
        }
        own.preload();
        self.player = Some(own);
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.source.as_ref().err()
    }

    pub fn is_playing(&self) -> bool {
        self.state == State::Playing
    }

    /// Whether it was started and has not come to its end.
    pub fn is_on(&self) -> bool {
        matches!(self.state, State::Playing | State::Paused)
    }

    fn span(&self) -> Span {
        Span::new(&self.media, self.length())
    }

    /// Seconds of the whole file, once they are known.
    fn length(&self) -> Option<f64> {
        self.player.as_ref()?.duration()
    }

    /// The time in the piece that plays, and how long that piece is.
    pub fn progress(&self) -> (f64, Option<f64>) {
        let span = self.span();
        let at = self.player.as_ref().map_or(span.start, Player::time);
        let length = span.end.map(|end| end - span.start);
        ((at - span.start).max(0.0), length)
    }

    pub fn play(&mut self, from: f64) {
        self.prepare();
        let start = f64::from(self.media.trim.0);
        let Some(player) = &self.player else { return };
        let at = start + from.max(0.0);
        player.seek(at);
        player.play();
        self.state = State::Playing;
        self.seen = at;
        self.adjust();
    }

    pub fn pause(&mut self) {
        if let Some(player) = self
            .player
            .as_ref()
            .filter(|_| self.state == State::Playing)
        {
            player.pause();
            self.state = State::Paused;
        }
    }

    fn resume(&mut self) {
        if let Some(player) = self.player.as_ref().filter(|_| self.state == State::Paused) {
            player.play();
            self.state = State::Playing;
        }
    }

    pub fn toggle(&mut self) {
        match self.state {
            State::Playing => self.pause(),
            State::Paused => self.resume(),
            State::Stopped | State::Over => self.play(0.0),
        }
    }

    pub fn stop(&mut self) {
        if let Some(player) = &self.player {
            player.pause();
        }
        self.state = State::Stopped;
    }

    pub fn seek(&mut self, to: f64, is_final: bool) {
        self.prepare();
        let span = self.span();
        let Some(player) = &self.player else { return };
        let to = span.start + to.max(0.0);
        if is_final {
            player.seek(to);
        } else {
            player.seek_fast(to);
        }
        self.seen = to;
        self.follow_captions(to);
        if !self.is_on() {
            self.state = State::Paused;
        }
    }

    pub fn run(&mut self, command: Command) {
        match command {
            Command::Play { from } => self.play(from.into()),
            Command::Toggle => self.toggle(),
            Command::Pause => self.pause(),
            Command::Resume => self.resume(),
            Command::Stop => self.stop(),
        }
    }

    /// Sets the volume for this moment.
    fn adjust(&self) {
        let Some(player) = &self.player else { return };
        let share = self.span().share(player.time());
        let volume = self.media.volume * share as f32;
        if (player.volume() - volume).abs() > 0.004 {
            player.set_volume(volume);
        }
    }

    /// Follows the player. Returns whether what the slide shows of it changed.
    pub fn tick(&mut self) -> bool {
        let Some(player) = &self.player else {
            return false;
        };
        let state = player.state();
        if let PlayerState::Failed(message) = &state {
            let was_on = self.is_on();
            self.source = Err(Problem::of_failure(message));
            self.player = None;
            self.state = State::Stopped;
            return was_on;
        }
        if self.state != State::Playing || state == PlayerState::Loading {
            return false;
        }
        let end = self.span().end;
        let at = player.time();
        let is_over = end.is_some_and(|end| at >= end - NEAR);
        if !is_over && state != PlayerState::Ended {
            self.adjust();
            self.pass(at);
            return self.follow_captions(at);
        }
        if !self.media.loops {
            player.pause();
            self.state = State::Over;
        }
        self.pass(end.unwrap_or(at).max(at));
        if self.media.loops {
            self.play(0.0);
            return self.follow_captions(self.media.trim.0.into());
        }
        true
    }

    /// Seconds until the next [`Self::tick`] that matters. The player itself tells when it has
    /// loaded or ended.
    pub fn rest(&self) -> Option<f64> {
        let player = self.player.as_ref().filter(|_| self.is_playing())?;
        let at = player.time();
        let mark = self.next_mark(at).map(|next| (next - at).max(MARK_STEP));
        let rest = self.span().rest(at);
        rest.into_iter().chain(mark).reduce(f64::min)
    }

    /// Whether the slide shows it at all now.
    pub fn is_seen(&self) -> bool {
        self.is_on() || !self.media.hides_when_stopped
    }

    /// The moving picture, or `None` while the picture on the slide stands for it.
    pub fn picture(&self, fit: SurfaceFit) -> Option<El> {
        let stays = self.state == State::Over && !self.media.rewinds;
        let player = self.player.as_ref().filter(|_| self.media.is_video)?;
        // It is clear until its first frame is there, so the picture on the slide shows through.
        (self.is_on() || stays).then(|| el().video(player, fit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_caption_that_started_last_is_shown() {
        let own = |from: f32, to: f32| Caption {
            from,
            to,
            text: "Hi".into(),
        };
        let list = [own(1.0, 5.0), own(2.0, 3.0), own(6.0, 7.0)];
        for (at, found) in [
            (0.5, None),
            (1.0, Some(0)),
            (2.5, Some(1)),
            (3.0, Some(0)),
            (5.5, None),
            (6.9, Some(2)),
        ] {
            assert_eq!(caption_at(&list, at), found, "{at}");
        }
    }

    #[test]
    fn sound_comes_and_goes_within_the_piece_that_plays() {
        let mut media = super::super::tests::media(cowork_office::slides::MediaFile::Missing);
        media.trim = (2.0, 3.0);
        media.fade = (1.0, 2.0);
        let span = Span::new(&media, Some(15.0));
        assert_eq!((span.start, span.end), (2.0, Some(12.0)));
        for (at, share) in [
            (2.0, 0.0),
            (2.5, 0.5),
            (3.0, 1.0),
            (9.0, 1.0),
            (11.0, 0.5),
            (12.0, 0.0),
        ] {
            assert!((span.share(at) - share).abs() < 1e-9, "{at}");
        }
        // Between the fades nothing happens until the second one starts.
        assert_eq!(span.rest(4.0), Some(6.0));
        assert_eq!(span.rest(11.0), Some(FADE_STEP));
        // More can be cut off than there is.
        let span = Span::new(&media, Some(1.0));
        assert_eq!(span.end, Some(2.0));
        assert!(span.share(2.0).is_finite());
    }
}
