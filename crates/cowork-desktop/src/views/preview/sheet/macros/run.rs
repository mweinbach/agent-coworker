//! Runs a macro in another thread, and passes on what it asks and prints.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::time::Duration;

use cowork_office::sheets::model::Area;
use cowork_office::sheets::vba::{
    self, Button, Fault, FaultKind, Host, Limits, Message, Outcome, Place, Question,
};
use rune::{TextEdit, Tx};

use super::{Shown, close, dialogs, show};
use crate::state::{AppState, NotificationRecord, NotificationTone};
use crate::views::preview::sheet::{Change, INPUT, SheetView, change, view, view_mut};

/// How many lines of output are taken over between two frames.
const MAX_EVENTS: usize = 20_000;

/// A macro that was started.
pub(in crate::views::preview::sheet) struct Run {
    pub name: String,
    /// Nothing while changes from before are still being made.
    worker: Option<Worker>,
    pub output: Vec<String>,
    pub asked: Option<Asked>,
    pub is_stopping: bool,
}

impl Run {
    #[cfg(test)]
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        let worker = self.worker.as_ref();
        Arc::clone(&worker.expect("a macro at work").stop)
    }

    fn new(name: String) -> Self {
        Self {
            name,
            worker: None,
            output: Vec::new(),
            asked: None,
            is_stopping: false,
        }
    }
}

/// What the macro waits for.
pub enum Asked {
    Message(Message, Sender<Button>),
    Question(Question, Box<TextEdit>, Sender<Option<String>>),
}

enum Event {
    Line(String),
    Asked(Asked),
    Done(Result<Outcome, Fault>),
}

struct Worker {
    events: Receiver<Event>,
    stop: Arc<AtomicBool>,
    /// Whether the window was already told that there is something new.
    is_told: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The side of the macro. Its questions wait until they are answered or the editor is gone.
struct Remote {
    events: Sender<Event>,
    stop: Arc<AtomicBool>,
    is_told: Arc<AtomicBool>,
    waker: Option<rune::Waker>,
}

impl Remote {
    fn tell(&self, event: Event) {
        // The editor may have closed in the meantime.
        let _ = self.events.send(event);
        if !self.is_told.swap(true, Ordering::AcqRel)
            && let Some(wake) = &self.waker
        {
            wake();
        }
    }
}

impl Host for Remote {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        let (send, answer) = mpsc::channel();
        self.tell(Event::Asked(Asked::Message(message, send)));
        answer.recv().ok()
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        let (send, answer) = mpsc::channel();
        let mut edit = TextEdit::new(question.default.clone());
        edit.set_selection(0, edit.text.len());
        self.tell(Event::Asked(Asked::Question(
            question,
            Box::new(edit),
            send,
        )));
        answer.recv().ok().flatten()
    }

    fn print(&mut self, line: &str) {
        self.tell(Event::Line(line.to_owned()));
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// How a macro ended.
#[derive(Default)]
pub(in crate::views::preview::sheet) struct Report {
    pub title: String,
    pub text: String,
    /// What went wrong.
    pub trouble: Option<String>,
    pub place: Option<Place>,
    pub notes: Vec<String>,
    pub output: Vec<String>,
}

const UNCHANGED: &str = "Nothing in the workbook was changed.";

impl Report {
    /// For a button whose macro is gone.
    pub fn missing(name: &str) -> Self {
        Self {
            title: "This macro cannot be started".into(),
            trouble: Some(format!(
                "There is no macro {name:?} in this file that can be started."
            )),
            ..Self::default()
        }
    }
}

/// Starts a macro that the person said yes to.
pub(super) fn start(s: &mut AppState, name: String, tx: &mut Tx) {
    show(s, Shown::Run(Run::new(name)), dialogs::STOP, tx);
    let waker = waker(s);
    if let Some(v) = view_mut(s) {
        v.start_worker(waker);
    }
}

fn waker(s: &AppState) -> Option<rune::Waker> {
    let services = &s.services;
    (services.poll_waker.clone()).or_else(|| services.waker.clone())
}

fn running(v: &mut SheetView) -> Option<&mut Run> {
    match v.shown_macros.as_mut() {
        Some(Shown::Run(run)) => Some(run),
        _ => None,
    }
}

impl SheetView {
    /// Shows what the macro chose.
    fn go_to(&mut self, sheet: &str, selection: Option<Area>) {
        let index = self.book.sheet_index(sheet).unwrap_or(self.index());
        if index != self.index() {
            self.show_sheet(index);
        }
        if let Some(area) = selection {
            self.choose((area.top, area.left), (area.bottom, area.right));
            self.reveal((area.top, area.left));
        }
    }

    /// Starts the macro once no change is being made, since it works on what they lead to.
    fn start_worker(&mut self, waker: Option<rune::Waker>) {
        if self.is_changing() {
            return;
        }
        let (bytes, file) = (self.bytes.clone(), self.name.clone());
        let Some(run) = running(self).filter(|r| r.worker.is_none()) else {
            return;
        };
        let (send, events) = mpsc::channel();
        let (stop, is_told) = (Arc::default(), Arc::default());
        run.worker = Some(Worker {
            events,
            stop: Arc::clone(&stop),
            is_told: Arc::clone(&is_told),
        });
        let name = run.name.clone();
        let mut host = Remote {
            events: send,
            stop,
            is_told,
            waker,
        };
        std::thread::spawn(move || {
            let result = vba::run_macro(&bytes, &file, &name, &mut host, Limits::PERSON);
            host.tell(Event::Done(result));
        });
    }
}

/// Asks the macro to stop. It does so at its next statement.
pub(super) fn stop(s: &mut AppState, tx: &mut Tx) {
    let Some(run) = view_mut(s).and_then(running) else {
        return;
    };
    let Some(worker) = &run.worker else {
        close(s, tx);
        return;
    };
    worker.stop.store(true, Ordering::Relaxed);
    run.is_stopping = true;
    // Without an answer it goes on, and finds that it has to stop.
    run.asked = None;
}

pub(super) fn answer_message(s: &mut AppState, button: Button, tx: &mut Tx) {
    if let Some(run) = view_mut(s).and_then(running)
        && let Some(Asked::Message(_, send)) = run.asked.take()
    {
        let _ = send.send(button);
        tx.focus_when_shown(dialogs::STOP, false);
    }
}

/// Answers a question with what was typed, or cancels it.
pub(super) fn answer_question(s: &mut AppState, is_canceled: bool, tx: &mut Tx) {
    if let Some(run) = view_mut(s).and_then(running)
        && let Some(Asked::Question(_, edit, send)) = run.asked.take()
    {
        let _ = send.send((!is_canceled).then(|| edit.text.clone()));
        tx.focus_when_shown(dialogs::STOP, false);
    }
}

/// What happened between two frames.
#[derive(Default)]
struct Step {
    is_new: bool,
    has_more: bool,
    /// The key of what gets the keyboard now.
    focus: Option<String>,
}

pub(in crate::views::preview::sheet) fn poll(s: &mut AppState, tx: &mut Tx) -> bool {
    if !view(s).is_some_and(SheetView::runs_macro) {
        return false;
    }
    let step = take_events(s);
    if let Some(focus) = step.focus {
        tx.focus_when_shown(focus, false);
        tx.settle();
    }
    if step.has_more {
        tx.wake_after(Duration::ZERO);
    }
    step.is_new
}

/// Takes over what the macro did since the last time.
fn take_events(s: &mut AppState) -> Step {
    let mut step = Step::default();
    let waker = waker(s);
    // Looking for news does not change what is shown, so this is not `view_mut`.
    let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
        return step;
    };
    v.start_worker(waker);
    let Some(run) = running(v) else { return step };
    let Some(worker) = &run.worker else {
        return step;
    };
    worker.is_told.store(false, Ordering::Release);
    for _ in 0..MAX_EVENTS {
        let event = match worker.events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return step,
            Err(TryRecvError::Disconnected) => Event::Done(Err(Fault {
                number: 0,
                text: "The macro ended unexpectedly.".into(),
                kind: FaultKind::Invalid,
                source: None,
                place: None,
            })),
        };
        step.is_new = true;
        match event {
            Event::Line(line) => run.output.push(line),
            // It was asked to stop, so it gets no answer.
            Event::Asked(_) if run.is_stopping => {}
            Event::Asked(asked) => {
                step.focus = Some(match &asked {
                    Asked::Message(message, _) => dialogs::button_key(message.default),
                    Asked::Question(..) => dialogs::ANSWER.to_owned(),
                });
                run.asked = Some(asked);
                return step;
            }
            Event::Done(result) => {
                step.focus = Some(finish(s, result).to_owned());
                return step;
            }
        }
    }
    step.has_more = true;
    step
}

/// Puts what the macro changed into the file as one step, or says why it does not. Returns the key
/// of what gets the keyboard.
fn finish(s: &mut AppState, result: Result<Outcome, Fault>) -> &'static str {
    let Some(v) = view_mut(s) else { return INPUT };
    let Some(Shown::Run(run)) = v.shown_macros.take() else {
        return INPUT;
    };
    let mut report = Report {
        output: run.output,
        ..Report::default()
    };
    let name = run.name;
    match result {
        Err(fault) => {
            report.text = UNCHANGED.into();
            if fault.kind == FaultKind::Stopped {
                report.title = format!("You stopped {name}");
            } else {
                report.title = format!("{name} did not finish");
                report.trouble = Some(fault.to_string());
            }
            report.place = fault.place;
        }
        Ok(outcome) if v.has_missed_change() && !outcome.ops.is_empty() => {
            report.title = format!("The changes of {name} were not used");
            report.text = UNCHANGED.into();
            report.trouble = Some(
                "This file changed somewhere else while the macro ran. Run it again to use it on the new version."
                    .into(),
            );
        }
        Ok(outcome) => {
            report.title = format!("{name} is done");
            report.notes = outcome.notes;
            report.notes.extend(outcome.refused);
            if outcome.ops.is_empty() {
                report.text = "It changed nothing in this workbook.".into();
                v.go_to(&outcome.sheet, outcome.selection);
            } else {
                let mut edit = Change::edit(outcome.ops).showing(outcome.sheet);
                if let Some(area) = outcome.selection {
                    edit = edit.choosing(area);
                }
                if !change(s, edit) {
                    // The notice above the cells says why.
                    return INPUT;
                }
                report.text = "It changed this workbook. You can undo all of it at once.".into();
            }
            if report.output.is_empty() && report.notes.is_empty() {
                s.push_toast(NotificationRecord {
                    key: "sheet-macro".into(),
                    title: report.title,
                    description: Some(report.text),
                    tone: NotificationTone::Success,
                    ..Default::default()
                });
                return INPUT;
            }
        }
    }
    if let Some(v) = view_mut(s) {
        v.shown_macros = Some(Shown::Report(report));
    }
    dialogs::CLOSE
}

/// Runs a macro until it asks something or ends, for a picture of that moment.
pub(super) fn start_and_wait(s: &mut AppState, name: &str) {
    let run = Run::new(name.to_owned());
    if let Some(v) = view_mut(s) {
        v.shown_macros = Some(Shown::Run(run));
    }
    while view_mut(s)
        .and_then(running)
        .is_some_and(|run| run.asked.is_none())
    {
        take_events(s);
        std::thread::sleep(Duration::from_millis(1));
    }
}
