//! The macros of the open workbook in a thread of their own: what they tell the window, and what
//! they wait for.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cowork_office::render::image::ImageData;
use cowork_office::sheets::vba::designer::Picture;
use cowork_office::sheets::vba::{
    Action, Button, FormView, Host, Limits, Message, Question, Reply, Session, Task,
};
use rune::TextEdit;

/// What the macro waits for.
pub enum Asked {
    Message(Message, Sender<Button>),
    Question(Question, Box<TextEdit>, Sender<Option<String>>),
}

pub enum News {
    Line(String),
    Asked(Asked),
    /// The open forms, the number of the last action that they know about, and the pictures that
    /// were not sent before.
    Forms(Vec<FormView>, u64, Vec<Decoded>),
    /// A form waits for a person.
    Waits,
    Done(Box<Reply>),
}

/// A picture of a form. Nothing when it cannot be shown.
pub struct Decoded {
    pub bytes: Arc<[u8]>,
    pub image: Option<ImageData>,
}

/// What both sides share.
#[derive(Default)]
struct Link {
    stop: AtomicBool,
    /// Whether the window was already told that there is something new.
    is_told: AtomicBool,
    /// What a person did in a form while a macro is at work.
    actions: Mutex<VecDeque<Action>>,
    has_action: Condvar,
}

impl Link {
    fn actions(&self) -> MutexGuard<'_, VecDeque<Action>> {
        self.actions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn stop(&self) {
        // The other side looks at this while it holds the lock, so it cannot miss it.
        let _actions = self.actions();
        self.stop.store(true, Ordering::Relaxed);
        self.has_action.notify_all();
    }
}

/// The side of the window.
pub struct Engine {
    session: Session,
    news: Receiver<News>,
    link: Arc<Link>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.link.stop();
    }
}

impl Engine {
    /// `has_events` says whether a person turned macros on.
    pub fn start(file: &str, has_events: bool, waker: Option<rune::Waker>) -> Result<Self, String> {
        let (send, news) = mpsc::channel();
        let link = Arc::<Link>::default();
        let remote = Remote {
            news: send,
            link: Arc::clone(&link),
            waker,
            pictures: Vec::new(),
        };
        let reply = remote.clone();
        let session = Session::start(
            file,
            has_events,
            Limits::PERSON,
            Box::new(remote),
            Box::new(move |done| reply.tell(News::Done(Box::new(done)))),
        )?;
        Ok(Self {
            session,
            news,
            link,
        })
    }

    /// Starts a task. False when the macros ended because of a mistake in the app.
    pub fn send(&self, task: Task) -> bool {
        self.link.stop.store(false, Ordering::Relaxed);
        self.session.send(task)
    }

    /// What is new. Nothing when there is no more for now.
    pub fn next(&self) -> Option<News> {
        self.link.is_told.store(false, Ordering::Release);
        // The thread tells about its own mistakes, so a closed channel says nothing new.
        self.news.try_recv().ok()
    }

    /// Asks what is at work to stop. It does so at its next statement.
    pub fn stop(&self) {
        self.link.stop();
    }

    #[cfg(test)]
    pub fn is_stopped(&self) -> impl Fn() -> bool + use<> {
        let link = Arc::clone(&self.link);
        move || link.stop.load(Ordering::Relaxed)
    }

    /// Passes on what a person did in a form while a macro is at work.
    pub fn act(&self, action: Action) {
        self.link.actions().push_back(action);
        self.link.has_action.notify_all();
    }

    /// The actions that no macro asked for before it ended.
    pub fn left_actions(&self) -> Vec<Action> {
        self.link.actions().drain(..).collect()
    }
}

/// The side of the macros. Their questions wait until they are answered or the editor is gone.
#[derive(Clone)]
struct Remote {
    news: Sender<News>,
    link: Arc<Link>,
    waker: Option<rune::Waker>,
    /// The pictures that the window has.
    pictures: Vec<Arc<[u8]>>,
}

impl Remote {
    fn tell(&self, news: News) {
        // The editor may have closed in the meantime.
        let _ = self.news.send(news);
        if !self.link.is_told.swap(true, Ordering::AcqRel)
            && let Some(wake) = &self.waker
        {
            wake();
        }
    }

    fn new_pictures(&mut self, forms: &[FormView]) -> Vec<Decoded> {
        let all = forms.iter().flat_map(|form| {
            let parts = form.parts.iter().map(|p| &p.control.look.picture);
            parts.chain([&form.form.look.picture])
        });
        let mut new = Vec::new();
        for Picture { bytes, .. } in all.flatten() {
            if self.pictures.iter().any(|p| Arc::ptr_eq(p, bytes)) {
                continue;
            }
            self.pictures.push(bytes.clone());
            new.push(Decoded {
                bytes: bytes.clone(),
                image: ImageData::decode(bytes).ok(),
            });
        }
        new
    }
}

impl Host for Remote {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        let (send, answer) = mpsc::channel();
        self.tell(News::Asked(Asked::Message(message, send)));
        answer.recv().ok()
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        let (send, answer) = mpsc::channel();
        let mut edit = TextEdit::new(question.default.clone());
        edit.set_selection(0, edit.text.len());
        self.tell(News::Asked(Asked::Question(question, Box::new(edit), send)));
        answer.recv().ok().flatten()
    }

    fn print(&mut self, line: &str) {
        self.tell(News::Line(line.to_owned()));
    }

    fn is_stopped(&self) -> bool {
        self.link.stop.load(Ordering::Relaxed)
    }

    fn has_forms(&self) -> bool {
        true
    }

    fn has_person(&self) -> bool {
        true
    }

    fn show_forms(&mut self, forms: &[FormView], seen: u64) {
        let pictures = self.new_pictures(forms);
        self.tell(News::Forms(forms.to_vec(), seen, pictures));
    }

    fn next_action(&mut self, waits: bool) -> Option<Action> {
        let link = Arc::clone(&self.link);
        let mut actions = link.actions();
        let mut is_told = false;
        loop {
            if self.is_stopped() {
                return None;
            }
            let action = actions.pop_front();
            if action.is_some() || !waits {
                return action;
            }
            if !std::mem::replace(&mut is_told, true) {
                self.tell(News::Waits);
            }
            let wait = link
                .has_action
                .wait_timeout(actions, Duration::from_secs(1));
            actions = wait.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}
