//! Draws slides and reads pictures away from the UI thread.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use cowork_office::render::{RasterOptions, rasterize};
use cowork_office::slides::{Deck, DrawOptions, Files, ShapeBox, Words, WordsOf};
use rune::{Pixels, Waker, media::MediaSource};
use serde_json::Value;

use super::media::{self, Added, Finding, Place, Problem};
use super::show::{Scene, SceneWant};

const MAX_PICTURE_BYTES: u64 = 50 * 1024 * 1024;

/// Which picture of a slide is wanted. Two equal wants look the same.
#[derive(Clone, PartialEq)]
pub(super) struct Want {
    pub slide: String,
    pub part: String,
    /// Changes whenever the slide does.
    pub stamp: u64,
    pub number: usize,
    pub width: u32,
    /// Shows empty placeholders with their prompts.
    pub prompts: bool,
    pub words: Option<WordsOf>,
    /// Changes that a drag has not made yet.
    pub moves: Vec<Value>,
}

pub(super) struct Picture {
    pub want: Want,
    pub pixels: Pixels,
    pub shapes: Vec<ShapeBox>,
    pub words: Option<Words>,
}

impl Want {
    pub fn draw(self, deck: &Deck) -> Picture {
        let moved = (!self.moves.is_empty()).then(|| {
            let mut deck = deck.clone();
            // A position that cannot be set shows the shape where it was.
            let _ = deck.edit(&self.moves, &Files::new());
            deck
        });
        let options = DrawOptions {
            prompts: self.prompts,
            words: self.words.clone(),
        };
        let drawn = moved
            .as_ref()
            .unwrap_or(deck)
            .draw(&self.part, self.number, options);
        let Ok(drawn) = drawn else {
            return Picture {
                want: self,
                pixels: Pixels::new(),
                shapes: Vec::new(),
                words: None,
            };
        };
        let options = RasterOptions {
            scale: self.width as f32 / drawn.page.width.max(1.0),
            max_side: self.width.max(1),
        };
        Picture {
            want: self,
            pixels: rasterize(&drawn.page, options).map_or_else(
                |_| Pixels::new(),
                |page| Pixels::from_rgba(page.width, page.height, page.rgba),
            ),
            shapes: drawn.shapes,
            words: drawn.words,
        }
    }
}

/// A file the user chose, with what it holds.
pub(super) enum Loaded {
    Picture(PathBuf, Result<Vec<u8>, String>),
    Media(PathBuf, Result<Added, String>),
    /// The sound of a transition or animation, with the operation that asks for it.
    Sound(PathBuf, Value, Result<Vec<u8>, String>),
    /// Captions, with the operation that adds them.
    Captions(PathBuf, Value, Result<Vec<u8>, String>),
    /// The picture that stands for a video, with the operation that sets it.
    Cover(Value, Option<Vec<u8>>),
}

/// A moment of a video that becomes its picture.
pub(super) struct Cover {
    pub source: MediaSource,
    pub at: f64,
    pub op: Value,
}

/// A file to read. A video or sound needs to know where the presentation is and how many bytes
/// it has room for.
pub(super) struct Load {
    pub path: PathBuf,
    pub place: Place,
    pub room: u64,
    pub goal: Goal,
}

/// What a file is chosen for. The operations are those that use it.
pub(super) enum Goal {
    /// To go on the slide.
    Slide,
    Sound(Value),
    Captions(Value),
}

impl Load {
    fn run(self) -> Loaded {
        match self.goal {
            Goal::Slide => {}
            Goal::Sound(op) => {
                let bytes = media::read_sound(&self.path, self.room);
                return Loaded::Sound(self.path, op, bytes);
            }
            Goal::Captions(op) => {
                let bytes = media::read_captions(&self.path);
                return Loaded::Captions(self.path, op, bytes);
            }
        }
        if media::is_media(&self.path) {
            let added = media::read(&self.path, &self.place, self.room);
            Loaded::Media(self.path, added)
        } else {
            let bytes = load(&self.path);
            Loaded::Picture(self.path, bytes)
        }
    }
}

fn load(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_PICTURE_BYTES {
        return Err("The picture is larger than 50 MB.".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

#[derive(Default)]
struct Queue {
    main: Option<(Want, Arc<Deck>)>,
    scenes: VecDeque<(SceneWant, Arc<Deck>)>,
    thumbs: VecDeque<(Want, Arc<Deck>)>,
    files: VecDeque<Load>,
    cover: Option<Cover>,
    media: Option<(Finding, Place, Arc<Deck>)>,
    is_closed: bool,
    waker: Option<Waker>,
    done: Done,
}

#[derive(Default)]
pub(super) struct Done {
    pub main: Option<Picture>,
    pub scenes: Vec<Scene>,
    pub thumbs: HashMap<String, Picture>,
    pub files: Vec<Loaded>,
    pub media: Option<(Finding, Result<MediaSource, Problem>)>,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One thread per open deck. A newer request for the main slide replaces an older one.
#[derive(Default)]
pub(super) struct Worker {
    shared: Arc<Shared>,
    is_started: bool,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.lock().is_closed = true;
        self.shared.ready.notify_one();
    }
}

impl Worker {
    fn queue(&mut self, waker: Option<Waker>, add: impl FnOnce(&mut Queue)) {
        {
            let mut queue = self.shared.lock();
            queue.waker = waker.or(queue.waker.take());
            add(&mut queue);
        }
        self.shared.ready.notify_one();
        if !self.is_started {
            self.is_started = true;
            let shared = self.shared.clone();
            std::thread::spawn(move || run(&shared));
        }
    }

    pub fn draw(&mut self, want: Want, deck: &Arc<Deck>, waker: Option<Waker>) {
        self.queue(waker, |q| q.main = Some((want, deck.clone())));
    }

    /// Replaces the slides of a show still waiting to be drawn.
    pub fn draw_scenes(&mut self, wants: Vec<SceneWant>, deck: &Arc<Deck>, waker: Option<Waker>) {
        self.queue(waker, |q| {
            q.scenes = wants.into_iter().map(|w| (w, deck.clone())).collect();
        });
    }

    /// Replaces the thumbnails still waiting to be drawn.
    pub fn draw_thumbs(&mut self, wants: Vec<Want>, deck: &Arc<Deck>, waker: Option<Waker>) {
        self.queue(waker, |q| {
            q.thumbs = wants.into_iter().map(|w| (w, deck.clone())).collect();
        });
    }

    pub fn load(&mut self, file: Load, waker: Option<Waker>) {
        self.queue(waker, |q| q.files.push_back(file));
    }

    /// Makes the picture of a video. A newer request replaces an older one.
    pub fn make_cover(&mut self, cover: Cover) {
        self.queue(None, |q| q.cover = Some(cover));
    }

    /// Finds the file of a video or sound. A newer request replaces an older one.
    pub fn find(&mut self, of: Finding, place: Place, deck: &Arc<Deck>, waker: Option<Waker>) {
        self.queue(waker, |q| q.media = Some((of, place, deck.clone())));
    }

    pub fn take(&self) -> Done {
        std::mem::take(&mut self.shared.lock().done)
    }
}

fn run(shared: &Shared) {
    enum Job {
        Main(Want, Arc<Deck>),
        Scene(SceneWant, Arc<Deck>),
        Thumb(Want, Arc<Deck>),
        File(Load),
        Cover(Cover),
        Media(Finding, Place, Arc<Deck>),
    }
    loop {
        let job = {
            let mut queue = shared.lock();
            loop {
                if queue.is_closed {
                    return;
                }
                let next = queue
                    .main
                    .take()
                    .map(|(want, deck)| Job::Main(want, deck))
                    .or_else(|| queue.files.pop_front().map(Job::File))
                    .or_else(|| queue.cover.take().map(Job::Cover))
                    .or_else(|| {
                        let own = queue.media.take();
                        own.map(|(of, place, deck)| Job::Media(of, place, deck))
                    })
                    .or_else(|| {
                        queue
                            .scenes
                            .pop_front()
                            .map(|(want, deck)| Job::Scene(want, deck))
                    })
                    .or_else(|| {
                        queue
                            .thumbs
                            .pop_front()
                            .map(|(w, deck)| Job::Thumb(w, deck))
                    });
                match next {
                    Some(job) => break job,
                    None => {
                        queue = shared.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
                    }
                }
            }
        };
        let store: Box<dyn FnOnce(&mut Done)> = match job {
            Job::Main(want, deck) => {
                let picture = want.draw(&deck);
                Box::new(|done| done.main = Some(picture))
            }
            Job::Scene(want, deck) => {
                let scene = want.draw(&deck);
                Box::new(|done| done.scenes.push(scene))
            }
            Job::Thumb(want, deck) => {
                let picture = want.draw(&deck);
                Box::new(|done| {
                    done.thumbs.insert(picture.want.slide.clone(), picture);
                })
            }
            Job::File(file) => {
                let file = file.run();
                Box::new(|done| done.files.push(file))
            }
            Job::Cover(cover) => {
                let picture = media::poster(cover.source, cover.at);
                Box::new(|done| done.files.push(Loaded::Cover(cover.op, picture)))
            }
            Job::Media(of, place, deck) => {
                let source = place.find(&deck, &of.media);
                Box::new(|done| done.media = Some((of, source)))
            }
        };
        let waker = {
            let mut queue = shared.lock();
            store(&mut queue.done);
            queue.waker.clone()
        };
        if let Some(wake) = waker {
            wake();
        }
    }
}
