//! Macros that stay in memory while their workbook is open, so that events, forms that stay open,
//! and variables of modules go on where they were.
//!
//! The app sends one task after the other, each with the file as it is then. What a task changed
//! comes back as operations, like after a single run.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use super::excel::events::{Event, heard};
use super::excel::schedule::Key;
use super::fault::{Fault, FaultKind};
use super::forms::Action;
use super::host::Host;
use super::machine::{Machine, Memory, STACK};
use super::objects;
use super::run::{Limits, Outcome, Program, broke, outcome};
use crate::sheets::model::Area;

/// Something to do for the macros of a workbook.
#[derive(Debug, Clone)]
pub struct Task {
    /// The file as it is now.
    pub bytes: Arc<[u8]>,
    /// The name that the file has now.
    pub file_name: String,
    /// The sheet that is shown, and the cells that are chosen on it.
    pub sheet: String,
    pub selection: Vec<Area>,
    pub what: What,
}

#[derive(Debug, Clone)]
pub enum What {
    /// Runs a macro by its name.
    Run(String),
    /// Runs what listens to an event.
    Event(Event),
    /// Runs the macros whose time has come.
    Timer,
    /// Runs the macro that took over a key.
    Key(Key),
    /// Runs what a person did in a form that stays open while no macro runs.
    Form(Action),
}

/// What became of a task.
#[derive(Debug)]
pub struct Reply {
    pub result: Result<Outcome, Fault>,
    /// Whether a procedure of an event said no, such as to closing the workbook.
    pub is_canceled: bool,
    /// The keys that macros took over.
    pub keys: Vec<Key>,
    /// When a macro wants to start by itself: send `What::Timer` then.
    pub next_timer: Option<Duration>,
}

impl From<Fault> for Reply {
    fn from(fault: Fault) -> Self {
        Self {
            result: Err(fault),
            is_canceled: false,
            keys: Vec::new(),
            next_timer: None,
        }
    }
}

/// The macros of an open workbook at work in their own thread, which ends when this is dropped.
#[derive(Debug)]
pub struct Session(Sender<Task>);

impl Session {
    /// `has_events` says whether a person turned macros on for the workbook. Without that only
    /// what a person starts runs.
    pub fn start(
        has_events: bool,
        limits: Limits,
        mut host: Box<dyn Host + Send>,
        mut done: Box<dyn FnMut(Reply) + Send>,
    ) -> Result<Self, String> {
        let (send, tasks) = mpsc::channel();
        std::thread::Builder::new()
            .name("macros".into())
            .stack_size(STACK)
            .spawn(move || {
                let work = std::panic::AssertUnwindSafe(|| {
                    serve(has_events, limits, &tasks, &mut *host, &mut *done);
                    objects::clear();
                });
                if std::panic::catch_unwind(work).is_err() {
                    done(broke().into());
                }
            })
            .map_err(|_| "There is not enough memory to run macros.".to_owned())?;
        Ok(Self(send))
    }

    /// Starts a task after those before it. False when the macros ended because of a mistake.
    pub fn send(&self, task: Task) -> bool {
        self.0.send(task).is_ok()
    }
}

fn serve(
    has_events: bool,
    limits: Limits,
    tasks: &Receiver<Task>,
    host: &mut dyn Host,
    done: &mut dyn FnMut(Reply),
) {
    let mut next = tasks.recv().ok();
    let mut program = loop {
        let Some(task) = &next else { return };
        match Program::read(&task.bytes, &task.file_name) {
            Ok(program) => break program,
            Err(fault) => done(fault.into()),
        }
        next = tasks.recv().ok();
    };
    let mut memory = Memory::default();
    let mut is_first = true;
    while let Some(task) = next.take() {
        let bytes = task.bytes.clone();
        if !program.is_in(&bytes) {
            let text = "The macros in this file changed. Turn them on again to use them.";
            let mut fault = broke();
            (fault.kind, fault.text) = (FaultKind::Changed, text.into());
            done(fault.into());
            return;
        }
        // Saving can give the file another name.
        program.file_name.clone_from(&task.file_name);
        let kept = std::mem::take(&mut memory);
        objects::opened_again();
        let mut machine = match program.start(&bytes, host, limits, kept) {
            Ok(machine) => machine,
            Err(fault) => {
                done(fault.into());
                next = tasks.recv().ok();
                continue;
            }
        };
        let is_start = std::mem::take(&mut is_first);
        if has_events && is_start {
            machine.excel.turn_on_events(heard(&program.modules));
        }
        let mut current = Some(task);
        while let Some(task) = current.take() {
            let mut reply = perform(&program, &mut machine, &task);
            if has_events
                && is_start
                && matches!(task.what, What::Event(Event::Open))
                && let Ok(outcome) = &mut reply.result
            {
                let broken = program.broken();
                outcome
                    .notes
                    .extend(broken.map(|b| format!("Code that cannot run here. {b}")));
            }
            let is_same = reply.result.is_ok() && !machine.excel.book.is_changed();
            done(reply);
            next = tasks.recv().ok();
            // The workbook in memory serves as long as the file is the same.
            current = next.take_if(|next| {
                is_same && Arc::ptr_eq(&next.bytes, &bytes) && next.file_name == program.file_name
            });
        }
        memory = machine.release();
    }
}

fn perform(program: &Program, machine: &mut Machine<'_>, task: &Task) -> Reply {
    machine.begin();
    machine.excel.look_at(&task.sheet, &task.selection);
    let result = match &task.what {
        What::Run(name) => program.run_macro(machine, name).map(|()| false),
        What::Event(event) => machine.happened(event),
        What::Timer => machine.run_timers().map(|()| false),
        What::Key(key) => machine.run_key(key).map(|()| false),
        What::Form(action) => machine.act(action).map(|()| false),
    };
    // What a form shows is part of what was done.
    let result = result.and_then(|answer| machine.publish_forms(true).map(|()| answer));
    let has_ended = matches!(&result, Err(fault) if fault.kind == FaultKind::End);
    let mut reply = match outcome(machine, result) {
        Ok((outcome, is_canceled)) => Reply {
            result: Ok(outcome),
            is_canceled,
            keys: Vec::new(),
            next_timer: None,
        },
        Err(fault) => fault.into(),
    };
    if has_ended && let Err(fault) = machine.forget() {
        reply = (*fault).into();
    }
    if reply.result.is_err() {
        machine.excel.forgive();
        // A form whose code failed or was stopped is closed. One that was open besides stays.
        if !matches!(task.what, What::Event(_)) {
            machine.forms.close_all();
            let _ = machine.publish_forms(true);
        }
    }
    reply.keys = machine.excel.keys();
    let next = machine.excel.next_timer();
    reply.next_timer = next.and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
    reply
}
