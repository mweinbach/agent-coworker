//! What runs: macros that a person started, and code that waits for something to happen. One thing
//! runs after the other, each on the workbook as the one before it left it.

use std::time::{Duration, Instant};

use cowork_office::sheets::model::Area;
use cowork_office::sheets::vba::{Button, Fault, FaultKind, Outcome, Place, Reply, Task, What};
use rune::Tx;

use super::engine::{Asked, Engine, News};
use super::{Shown, close, dialogs, forms, live};
use crate::state::{AppState, NotificationRecord, NotificationTone};
use crate::views::preview::sheet::{
    By, Change, INPUT, Menu, SheetView, change, make_change, view, view_mut, waker,
};

/// How many news are taken over between two frames.
const MAX_NEWS: usize = 20_000;
/// Code that is done sooner than this runs without a word.
const QUIET: Duration = Duration::from_millis(400);
/// Lines of output that are kept while nobody looks at them.
const MAX_LINES: usize = 1000;

/// Why something runs, which decides what becomes of what it changes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Kind {
    /// A person started this macro.
    Macro(String),
    /// Cells were edited. What the code changes joins that edit.
    Edit,
    /// Other cells or another sheet were chosen, in these words. What the code changes joins the
    /// last edit.
    Choice(&'static str),
    /// Something else that a person did, in these words.
    Other(&'static str),
    /// Everything was saved. This waits until that is so.
    Saved,
}

impl Kind {
    /// What runs, for the middle of a sentence.
    pub fn words(&self) -> String {
        let code = match self {
            Self::Macro(name) => return name.clone(),
            Self::Edit => "changed cells",
            Self::Choice(what) | Self::Other(what) => what,
            Self::Saved => "a saved workbook",
        };
        format!("the code for {code}")
    }

    /// The same for the start of a sentence.
    pub fn title(&self) -> String {
        match self {
            Self::Macro(name) => name.clone(),
            _ => self.words().replacen("the", "The", 1),
        }
    }
}

/// What to go on with after code ran that could have said no to it.
pub(super) enum Then {
    /// Types into the cell in use.
    Type,
    Show(Menu),
    Make(Box<Change>),
    /// Lets the workbook close.
    Leave,
}

/// Something to run.
pub(super) struct Due {
    pub what: What,
    pub kind: Kind,
    pub then: Option<Then>,
}

/// What runs now, or as soon as the changes from before are made.
pub(in crate::views::preview::sheet) struct Run {
    pub(super) kind: Kind,
    /// Nothing once it was started.
    what: Option<What>,
    then: Option<Then>,
    /// What was chosen when it started.
    place: Option<live::Place>,
    since: Instant,
    /// How long it runs before a person is told.
    quiet: Duration,
    pub output: Vec<String>,
    pub asked: Option<Asked>,
    /// Whether a form waits for a person.
    pub waits: bool,
    pub is_stopping: bool,
}

impl Run {
    fn new(due: Due) -> Self {
        let is_macro = matches!(due.kind, Kind::Macro(_));
        Self {
            quiet: if is_macro { Duration::ZERO } else { QUIET },
            kind: due.kind,
            what: Some(due.what),
            then: due.then,
            place: None,
            since: Instant::now(),
            output: Vec::new(),
            asked: None,
            waits: false,
            is_stopping: false,
        }
    }

    fn is_started(&self) -> bool {
        self.what.is_none()
    }

    /// Whether a person sees that it runs.
    pub fn is_shown(&self) -> bool {
        !self.waits && self.since.elapsed() >= self.quiet
    }

    /// It got what it waited for from a form. The person is busy with that form, so nothing
    /// covers it at once.
    pub fn goes_on(&mut self) {
        if std::mem::take(&mut self.waits) {
            self.since = Instant::now();
            self.quiet = QUIET;
        }
    }
}

/// How something ended.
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

    /// For a workbook whose macros do not run any more.
    fn ended(trouble: String) -> Self {
        Self {
            title: "Macros are off".into(),
            trouble: Some(trouble),
            ..Self::default()
        }
    }
}

/// Starts a macro that the person said yes to.
pub(super) fn start(s: &mut AppState, name: String, tx: &mut Tx) {
    if let Some(v) = view_mut(s) {
        v.menu = None;
        v.shown_macros = None;
        v.live.next.push_back(Due {
            what: What::Run(name.clone()),
            kind: Kind::Macro(name),
            then: None,
        });
    }
    tx.focus_when_shown(dialogs::STOP, false);
    tx.settle();
    go_on(s);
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

    /// Whether new changes have to wait, because code runs on the workbook as it is now or has to
    /// run before them.
    pub(in crate::views::preview::sheet) fn holds_changes(&self) -> bool {
        let run = self.live.run.as_ref();
        run.is_some_and(|r| r.is_started() || r.kind == Kind::Edit) || self.live.has_edit()
    }

    fn can_start(&self, kind: &Kind) -> bool {
        let is_saved = self.is_refused || (self.pending.is_none() && self.unsent.is_empty());
        !self.is_busy()
            && (*kind == Kind::Edit || self.live.has_edit() || !self.is_changing())
            && (*kind != Kind::Saved || is_saved)
    }

    /// Starts what is due, once the workbook is as it has to be for that.
    fn start_next(&mut self, waker: Option<rune::Waker>) -> Result<(), String> {
        if self.live.run.is_none()
            && let Some(due) = self.live.next.pop_front()
        {
            self.live.run = Some(Run::new(due));
        }
        let kind = self.live.run.as_ref().filter(|r| !r.is_started());
        let Some(kind) = kind.map(|r| r.kind.clone()) else {
            return Ok(());
        };
        if !self.can_start(&kind) {
            return Ok(());
        }
        if self.live.engine.is_none() {
            let engine = Engine::start(self.live.is_on, waker)?;
            self.live.engine = Some(engine);
            self.live.code.clone_from(&self.macros);
        }
        let place = self.place();
        let (bytes, sheet) = (self.file.bytes().clone(), place.0.clone());
        let selection = vec![place.1];
        let (Some(run), Some(engine)) = (&mut self.live.run, &self.live.engine) else {
            return Ok(());
        };
        let Some(what) = run.what.take() else {
            return Ok(());
        };
        run.since = Instant::now();
        run.place = Some(place);
        let task = Task {
            bytes,
            file_name: self.name.clone(),
            sheet,
            selection,
            what,
        };
        if engine.send(task) {
            Ok(())
        } else {
            Err(
                "The macros ended because of a mistake in this app. You can turn them on again."
                    .into(),
            )
        }
    }
}

/// Starts what is due, and makes the changes that had to wait.
pub(in crate::views::preview::sheet) fn go_on(s: &mut AppState) {
    let waker = waker(s);
    loop {
        let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
            return;
        };
        if let Err(trouble) = v.start_next(waker.clone()) {
            v.turn_off_macros();
            v.shown_macros = Some(Shown::Report(Report::ended(trouble)));
            v.revision += 1;
        }
        if v.is_busy() || v.holds_changes() {
            return;
        }
        let Some(next) = v.waiting.pop_front() else {
            return;
        };
        make_change(s, next);
    }
}

/// Asks what runs to stop. It does so at its next statement.
pub(super) fn stop(s: &mut AppState, tx: &mut Tx) {
    let Some(v) = view_mut(s) else { return };
    let Some(run) = &mut v.live.run else {
        // Only a form is left, which goes with the macros behind it.
        v.turn_off_macros();
        tx.focus(INPUT, false);
        return;
    };
    let Some(engine) = v.live.engine.as_ref().filter(|_| run.is_started()) else {
        v.live.run = None;
        close(s, tx);
        return;
    };
    engine.stop();
    run.is_stopping = true;
    // Without an answer it goes on, and finds that it has to stop.
    run.asked = None;
}

fn asked(s: &mut AppState) -> Option<&mut Option<Asked>> {
    let run = view_mut(s)?.live.run.as_mut()?;
    Some(&mut run.asked)
}

pub(super) fn answer_message(s: &mut AppState, button: Button, tx: &mut Tx) {
    if let Some(Asked::Message(_, send)) = asked(s).and_then(Option::take) {
        let _ = send.send(button);
        answered(s, tx);
    }
}

/// Answers a question with what was typed, or cancels it.
pub(super) fn answer_question(s: &mut AppState, is_canceled: bool, tx: &mut Tx) {
    if let Some(Asked::Question(_, edit, send)) = asked(s).and_then(Option::take) {
        let _ = send.send((!is_canceled).then(|| edit.text.clone()));
        answered(s, tx);
    }
}

/// The keyboard goes back to where it was before the question.
fn answered(s: &mut AppState, tx: &mut Tx) {
    let form = view(s).and_then(|v| v.live.forms.focus());
    tx.focus_when_shown(form.unwrap_or_else(|| dialogs::STOP.into()), false);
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
    forms::step_held(s, tx);
    let mut is_new = live::notice(s, tx);
    go_on(s);
    let step = take_news(s);
    is_new |= step.is_new;
    if let Some(focus) = step.focus {
        tx.focus_when_shown(focus, false);
        tx.settle();
    }
    if step.is_new
        && let Some(v) = view_mut(s)
    {
        for (list, row) in v.live.forms.take_reveals() {
            tx.scroll_into_view_in(list, row);
        }
    }
    if step.has_more {
        tx.wake_after(Duration::ZERO);
    }
    if step.is_new {
        go_on(s);
    }
    let run = view(s).and_then(|v| v.live.run.as_ref());
    let left = run.map(|r| r.quiet.saturating_sub(r.since.elapsed()));
    if let Some(left) = left.filter(|left| !left.is_zero()) {
        // The dialog shows then that something runs.
        tx.wake_after(left);
    }
    let is_shown = run.is_some_and(Run::is_shown);
    if view(s).is_some_and(|v| v.live.shows_run != is_shown)
        && let Some(v) = view_mut(s)
    {
        v.live.shows_run = is_shown;
        is_new = true;
    }
    is_new
}

/// Takes over what the macros did since the last time.
fn take_news(s: &mut AppState) -> Step {
    let mut step = Step::default();
    for _ in 0..MAX_NEWS {
        // Looking for news does not change what is shown, so this is not `view_mut`.
        let Some(v) = s.preview_ui.sheet.as_deref_mut() else {
            return step;
        };
        let Some(news) = v.live.engine.as_ref().and_then(Engine::next) else {
            return step;
        };
        v.revision += 1;
        step.is_new = true;
        let live = &mut v.live;
        match news {
            News::Line(line) => {
                if let Some(run) = &mut live.run {
                    run.output.push(line);
                }
            }
            News::Forms(forms, seen, pictures) => {
                if let Some(focus) = live.forms.update(forms, seen, pictures) {
                    step.focus = Some(focus);
                }
            }
            News::Waits => {
                if let Some(run) = &mut live.run {
                    run.waits = true;
                }
            }
            News::Asked(asked) => {
                let Some(run) = &mut live.run else { continue };
                // It was asked to stop, so it gets no answer.
                if run.is_stopping {
                    continue;
                }
                step.focus = Some(match &asked {
                    Asked::Message(message, _) => dialogs::button_key(message.default),
                    Asked::Question(..) => dialogs::ANSWER.to_owned(),
                });
                run.asked = Some(asked);
                return step;
            }
            News::Done(reply) => {
                if let Some(focus) = finish(s, *reply) {
                    step.focus = Some(focus);
                }
                return Step {
                    has_more: true,
                    ..step
                };
            }
        }
    }
    step.has_more = true;
    step
}

/// Puts what was changed into the file, or says why it does not. Returns the key of what gets the
/// keyboard.
fn finish(s: &mut AppState, reply: Reply) -> Option<String> {
    let v = view_mut(s)?;
    let live = &mut v.live;
    let run = live.run.take()?;
    live.shows_run = false;
    live.keys = reply.keys;
    live.timer = reply.next_timer.map(|wait| Instant::now() + wait);
    // What was done in forms after the code last looked runs next.
    let left = live.engine.as_ref().map(Engine::left_actions);
    for action in left.into_iter().flatten().rev() {
        live.next.push_front(live::form_due(action));
    }
    if live.forms.is_empty() && !live.is_on {
        live.engine = None;
    }
    let is_macro = matches!(run.kind, Kind::Macro(_));
    if !is_macro {
        live.keep_output(&run.output, MAX_LINES);
    }
    let report = match reply.result {
        Err(fault) => failed(v, &run, fault),
        Ok(outcome) => {
            if reply.is_canceled {
                v.canceled(run.then.as_ref());
            }
            done(s, &run, outcome)
        }
    };
    let has_failed = report.as_ref().is_some_and(|r| r.trouble.is_some());
    if let Some(then) = run.then.filter(|_| !reply.is_canceled) {
        // A mistake in the code that asks whether to close must not keep the workbook open, but
        // the person sees it first.
        if !has_failed || matches!(then, Then::Leave) {
            go_on_with(s, then);
        }
    }
    let v = view_mut(s)?;
    match report {
        Some(report) => {
            v.shown_macros = Some(Shown::Report(report));
            v.next = None;
            Some(dialogs::CLOSE.into())
        }
        None if is_macro => v.live.forms.focus().or(Some(INPUT.into())),
        // The person goes on typing where they are.
        None => None,
    }
}

fn failed(v: &mut SheetView, run: &Run, fault: Fault) -> Option<Report> {
    if fault.kind == FaultKind::Changed {
        v.turn_off_macros();
        return Some(Report::ended(fault.text));
    }
    let mut report = Report {
        text: if run.kind == Kind::Edit {
            "Your own change stays in the workbook. What the code did with it was left out.".into()
        } else {
            UNCHANGED.into()
        },
        ..Report::default()
    };
    if fault.kind == FaultKind::Stopped {
        report.title = format!("You stopped {}", run.kind.words());
    } else {
        report.title = format!("{} did not finish", run.kind.title());
        report.trouble = Some(fault.to_string());
    }
    report.place = fault.place;
    if matches!(run.kind, Kind::Macro(_)) {
        report.output.clone_from(&run.output);
    }
    Some(report)
}

/// Uses what the code changed. The report is for what a person has to know about that.
fn done(s: &mut AppState, run: &Run, outcome: Outcome) -> Option<Report> {
    let v = view_mut(s)?;
    let has_changes = !outcome.ops.is_empty();
    let mut notes = outcome.notes;
    notes.extend(outcome.refused);
    if has_changes && v.has_missed_change() {
        if matches!(run.kind, Kind::Choice(_)) {
            return None;
        }
        return Some(Report {
            title: format!("The changes of {} were not used", run.kind.words()),
            text: if run.kind == Kind::Edit { "" } else { UNCHANGED }.into(),
            trouble: Some(
                "This file changed somewhere else while the macro ran. Run it again to use it on the new version."
                    .into(),
            ),
            ..Report::default()
        });
    }
    // The person can have gone on since then, and stays there unless the code chose something.
    let has_chosen = run.place.as_ref().is_none_or(|(sheet, cells)| {
        *sheet != outcome.sheet || outcome.selection.is_some_and(|area| area != *cells)
    });
    if has_changes {
        let mut edit = Change {
            by: match run.kind {
                Kind::Edit | Kind::Choice(_) => By::Event,
                _ => By::Macro,
            },
            ..Change::edit(outcome.ops)
        };
        if has_chosen {
            edit = edit.showing(outcome.sheet);
            edit.choose = (outcome.selection).map(|a| ((a.top, a.left), (a.bottom, a.right)));
        }
        if !make_change(s, edit) {
            // The notice above the cells says why.
            return None;
        }
    } else if has_chosen {
        v.go_to(&outcome.sheet, outcome.selection);
        v.live.known = None;
    }
    let v = view_mut(s)?;
    let Kind::Macro(name) = &run.kind else {
        // Code that runs all the time says each thing once.
        notes.retain(|note| v.live.told.insert(note.clone()));
        return (!notes.is_empty()).then(|| Report {
            title: format!("About {}", run.kind.words()),
            notes,
            ..Report::default()
        });
    };
    let report = Report {
        title: format!("{name} is done"),
        text: if has_changes {
            "It changed this workbook. You can undo all of it at once.".into()
        } else {
            "It changed nothing in this workbook.".into()
        },
        notes,
        output: run.output.clone(),
        ..Report::default()
    };
    if !report.output.is_empty() || !report.notes.is_empty() {
        return Some(report);
    }
    // A form that is still open shows that the macro did something.
    if v.live.forms.is_empty() {
        s.push_toast(NotificationRecord {
            key: "sheet-macro".into(),
            title: report.title,
            description: Some(report.text),
            tone: NotificationTone::Success,
            ..Default::default()
        });
    }
    None
}

fn go_on_with(s: &mut AppState, then: Then) {
    let Some(v) = view_mut(s) else { return };
    match then {
        Then::Type => v.start_editing(),
        Then::Show(menu) => v.menu = Some(menu),
        Then::Leave => v.live.is_leaving = true,
        Then::Make(made) => {
            change(s, *made);
        }
    }
}

/// Runs a macro until it waits for a person or ends, for a picture of that moment.
pub(super) fn start_and_wait(s: &mut AppState, name: &str) {
    if let Some(v) = view_mut(s) {
        v.live.next.push_back(Due {
            what: What::Run(name.to_owned()),
            kind: Kind::Macro(name.to_owned()),
            then: None,
        });
    }
    go_on(s);
    wait(s);
}

pub(super) fn wait(s: &mut AppState) {
    while let Some(run) = view(s).and_then(|v| v.live.run.as_ref())
        && run.asked.is_none()
        && !run.waits
    {
        take_news(s);
        std::thread::sleep(Duration::from_millis(1));
    }
}
