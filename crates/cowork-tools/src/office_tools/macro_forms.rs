//! Fills in the forms of a macro for the AI agent, with what it gave for them before the run.

use std::collections::VecDeque;
use std::fmt::Write as _;

use cowork_office::sheets::vba::designer::{Control, ControlKind, Form, MultiSelect};
use cowork_office::sheets::vba::{Act, Action, FormView, PartView};
use serde_json::{Value, json};

const MAX_CONTROLS: usize = 100;
/// Rows of a list that are told about.
const MAX_ROWS: usize = 20;
const MAX_TEXT: usize = 200;
/// A check box that knows a third state is clicked at most this often.
const MAX_CLICKS: u8 = 2;

/// What to do in a form the next time that one waits.
struct Step {
    form: String,
    /// Each control with what it gets.
    set: Vec<(String, Value)>,
    /// The control to click after that.
    click: Option<String>,
    closes: bool,
}

/// One thing that is still to do in the form in front.
enum Deed {
    Set {
        control: String,
        value: Value,
        clicks: u8,
    },
    Click(String),
    Close,
}

#[derive(Default)]
pub(super) struct Filler {
    steps: VecDeque<Step>,
    deeds: VecDeque<Deed>,
    forms: Vec<FormView>,
    number: u64,
}

pub(super) fn schema() -> Value {
    json!({
        "type": "array",
        "description": "What to do in the forms that the macro shows, in order. Each entry is used the next time a form waits. Without a fitting entry the macro ends, nothing is saved, and the answer lists the controls of the form.",
        "items": {
            "type": "object",
            "properties": {
                "form": { "type": "string", "description": "Name of the form, such as 'UserForm1'." },
                "set": {
                    "type": "array",
                    "description": "Controls to fill in, in this order.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "control": { "type": "string" },
                            "value": { "type": ["string", "number", "boolean", "array", "null"], "items": { "type": "string" }, "description": "A text for a text box or combo box, the text of a row for a list (an array for a list with several choices), true or false for a check box or toggle button, true for an option button, a number for a scroll bar or spin button, or the caption of a tab for pages." }
                        },
                        "required": ["control", "value"],
                        "additionalProperties": false
                    }
                },
                "click": { "type": "string", "description": "Control to click after that, such as 'OKButton'." },
                "close": { "type": "boolean", "description": "Close the form with its close button instead." }
            },
            "required": ["form"],
            "additionalProperties": false
        }
    })
}

fn steps(value: &Value) -> Option<VecDeque<Step>> {
    let text = |entry: &Value, name: &str| Some(entry.get(name)?.as_str()?.to_owned());
    let step = |entry: &Value| {
        let set = entry.get("set").and_then(Value::as_array);
        let set = set.into_iter().flatten();
        let set = set.map(|s| Some((text(s, "control")?, s.get("value")?.clone())));
        Some(Step {
            form: text(entry, "form")?,
            set: set.collect::<Option<_>>()?,
            click: text(entry, "click"),
            closes: entry.get("close").and_then(Value::as_bool) == Some(true),
        })
    };
    value.as_array()?.iter().map(step).collect()
}

fn short(text: &str) -> String {
    let mut out: String = text.chars().take(MAX_TEXT).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

/// A row of a list, with the texts of its columns.
fn row_text(row: &[String]) -> String {
    row.join(" | ")
}

fn row_of(part: &PartView, wanted: &str) -> Option<usize> {
    let is_text = |row: &Vec<String>| row_text(row) == wanted;
    let has = |row: &Vec<String>| row.iter().any(|t| t.eq_ignore_ascii_case(wanted));
    let rows = &part.rows;
    (rows.iter().position(is_text)).or_else(|| rows.iter().position(has))
}

/// Whether a person could use the control now.
fn is_usable(form: &FormView, part: &PartView) -> bool {
    let mut next = Some(part);
    let mut left = form.parts.len();
    while let Some(part) = next.filter(|_| left > 0) {
        if !(part.control.is_visible && part.control.is_enabled) {
            return false;
        }
        next = part.parent.and_then(|id| form.part(id));
        left -= 1;
    }
    form.form.is_enabled
}

fn captions<'a>(form: &'a FormView, part: &'a PartView) -> Vec<&'a str> {
    match &part.control.kind {
        ControlKind::TabStrip(strip) => strip.tabs.iter().map(|t| t.caption.as_str()).collect(),
        _ => {
            let pages = form.children(Some(part.id));
            pages.map(|p| p.control.caption.as_str()).collect()
        }
    }
}

/// What a person would do to give a control this value. Nothing when it has it already.
fn act_for(form: &FormView, part: &PartView, value: &Value) -> Result<Option<Act>, String> {
    let name = &part.control.name;
    let no_row = |wanted: &str| format!("The list {name} has no row {wanted:?}");
    let written = match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    };
    let is_on = part.control.value == "1";
    let typed = |text: String| Act::Text {
        start: text.chars().count(),
        length: 0,
        text,
    };
    match (&part.control.kind, value) {
        (ControlKind::TextBox(_), _) if let Some(text) = written => {
            let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
            Ok((text != part.control.value).then(|| typed(text)))
        }
        (ControlKind::ListBox(list), Value::Array(wanted))
            if list.multi_select != MultiSelect::Single =>
        {
            let mut rows = Vec::new();
            for text in wanted.iter().filter_map(Value::as_str) {
                rows.push(row_of(part, text).ok_or_else(|| no_row(text))?);
            }
            let row = rows.last().copied().unwrap_or(0);
            Ok(Some(Act::ChooseMany { rows, row }))
        }
        (ControlKind::ListBox(_) | ControlKind::ComboBox(_), Value::Null) => {
            Ok(part.row.map(|_| Act::Choose(None)))
        }
        (kind @ (ControlKind::ListBox(_) | ControlKind::ComboBox(_)), _)
            if let Some(text) = written =>
        {
            match (row_of(part, &text), kind) {
                (Some(row), _) => Ok((part.row != Some(row)).then_some(Act::Choose(Some(row)))),
                (None, ControlKind::ComboBox(list)) if !list.is_drop_down_list => {
                    Ok(Some(typed(text)))
                }
                _ => Err(no_row(&text)),
            }
        }
        (ControlKind::CheckBox(_) | ControlKind::ToggleButton(_), Value::Bool(wanted)) => {
            let is_there = is_on == *wanted && !part.control.value.is_empty();
            Ok((!is_there).then_some(Act::Click))
        }
        (ControlKind::OptionButton(_), Value::Bool(true)) => Ok((!is_on).then_some(Act::Click)),
        (ControlKind::OptionButton(_), Value::Bool(false)) => Err(format!(
            "{name} is turned off by turning on another option button"
        )),
        (ControlKind::ScrollBar(range) | ControlKind::SpinButton(range), Value::Number(number)) => {
            let limits = range.min.min(range.max)..=range.min.max(range.max);
            let wanted = number.as_i64().and_then(|n| i32::try_from(n).ok());
            let value = wanted.filter(|n| limits.contains(n)).ok_or_else(|| {
                format!(
                    "{name} takes whole numbers from {} to {}",
                    limits.start(),
                    limits.end()
                )
            })?;
            Ok((value != range.value).then_some(Act::Slide {
                value,
                is_moving: false,
            }))
        }
        (ControlKind::MultiPage(_) | ControlKind::TabStrip(_), Value::String(wanted)) => {
            let all = captions(form, part);
            let at = all.iter().position(|c| c.eq_ignore_ascii_case(wanted));
            at.map(|at| Some(Act::Tab(at)))
                .ok_or_else(|| format!("{name} has only the tabs {}", all.join(", ")))
        }
        (kind, _) => Err(format!(
            "{name} is a {} and cannot get the value {value}",
            kind.type_name()
        )),
    }
}

fn describe(form: &FormView, part: &PartView) -> String {
    let control = &part.control;
    let mut out = format!("- {} ({})", control.name, control.kind.type_name());
    if !control.caption.is_empty() {
        let _ = write!(out, " {:?}", short(&control.caption));
    }
    match &control.kind {
        ControlKind::TextBox(_) | ControlKind::ComboBox(_) => {
            let _ = write!(out, " = {:?}", short(&control.value));
        }
        ControlKind::CheckBox(_) | ControlKind::OptionButton(_) | ControlKind::ToggleButton(_) => {
            out.push_str(match control.value.as_str() {
                "1" => " = true",
                "0" => " = false",
                _ => " = neither",
            });
        }
        ControlKind::ScrollBar(range) | ControlKind::SpinButton(range) => {
            let _ = write!(
                out,
                " = {}, from {} to {}",
                range.value, range.min, range.max
            );
        }
        ControlKind::MultiPage(_) | ControlKind::TabStrip(_) => {
            let _ = write!(out, " with the tabs {}", captions(form, part).join(", "));
        }
        _ => {}
    }
    if matches!(
        control.kind,
        ControlKind::ListBox(_) | ControlKind::ComboBox(_)
    ) {
        let rows = part.rows.iter().take(MAX_ROWS);
        let rows: Vec<String> = rows.map(|r| format!("{:?}", short(&row_text(r)))).collect();
        let more = part.rows.len().saturating_sub(MAX_ROWS);
        let _ = write!(out, " with the rows {}", rows.join(", "));
        if more > 0 {
            let _ = write!(out, ", and {more} more");
        }
        if let Some(row) = part.row {
            let _ = write!(out, "; row {} is chosen", row + 1);
        }
    }
    if !is_usable(form, part) {
        out.push_str(", cannot be used now");
    }
    out
}

/// What the form in front looks like, for the agent.
fn waiting(form: &FormView) -> String {
    let mut out = format!(
        "it shows the form {} ({:?}), which waits for a person. Its controls are:",
        form.form.name,
        short(&form.form.caption)
    );
    let shown = |p: &&PartView| !matches!(p.control.kind, ControlKind::Page(_));
    for part in form.parts.iter().filter(shown).take(MAX_CONTROLS) {
        let _ = write!(out, "\n{}", describe(form, part));
    }
    if form.parts.len() > MAX_CONTROLS {
        out.push_str("\n- and more");
    }
    out.push_str("\nPass what to do in it with 'forms'. Ask the user when you do not know that, or tell them to run this macro in the app and fill in the form there");
    out
}

impl Filler {
    pub fn new(value: Option<&Value>) -> Option<Self> {
        Some(Self {
            steps: value.map_or(Some(VecDeque::new()), steps)?,
            ..Self::default()
        })
    }

    pub fn show(&mut self, forms: &[FormView]) {
        self.forms = forms.to_vec();
    }

    /// The next thing to do in the form in front. An error says why nothing can be done.
    pub fn next(&mut self) -> Result<Option<Action>, String> {
        let Some(form) = self.forms.last() else {
            return Ok(None);
        };
        loop {
            let Some(deed) = self.deeds.pop_front() else {
                let is_it = |step: &Step| step.form.eq_ignore_ascii_case(&form.form.name);
                if !self.steps.front().is_some_and(is_it) {
                    return Err(waiting(form));
                }
                let step = self.steps.pop_front();
                self.deeds = step.map(deeds).unwrap_or_default();
                continue;
            };
            let (control, act) = match &deed {
                Deed::Close => (None, Act::Close),
                Deed::Click(name) => (Some(find(form, name)?), Act::Click),
                Deed::Set { control, value, .. } => {
                    let part = find(form, control)?;
                    let act = act_for(form, part, value);
                    let act = act.map_err(|why| format!("{why}. Now {}", waiting(form)))?;
                    let Some(act) = act else { continue };
                    (Some(part), act)
                }
            };
            let control = control.map(|part| part.id);
            if let (
                Deed::Set {
                    control,
                    value: value @ Value::Bool(_),
                    clicks,
                },
                Act::Click,
            ) = (&deed, &act)
                && *clicks < MAX_CLICKS
            {
                // It can need another click, so this looks again.
                self.deeds.push_front(Deed::Set {
                    control: control.clone(),
                    value: value.clone(),
                    clicks: clicks + 1,
                });
            }
            self.number += 1;
            return Ok(Some(Action {
                number: self.number,
                form: form.id,
                control,
                act,
            }));
        }
    }

    /// Whether there is something to do in the form in front, which does not wait for it.
    pub fn has_more(&self) -> bool {
        let front = self.forms.last();
        let is_next =
            |step: &Step| front.is_some_and(|f| step.form.eq_ignore_ascii_case(&f.form.name));
        front.is_some() && (!self.deeds.is_empty() || self.steps.front().is_some_and(is_next))
    }
}

fn deeds(step: Step) -> VecDeque<Deed> {
    let set = step.set.into_iter().map(|(control, value)| Deed::Set {
        control,
        value,
        clicks: 0,
    });
    set.chain(step.click.map(Deed::Click))
        .chain(step.closes.then_some(Deed::Close))
        .collect()
}

fn find<'a>(form: &'a FormView, name: &str) -> Result<&'a PartView, String> {
    let part = form.named(name);
    let part =
        part.ok_or_else(|| format!("There is no control {name:?}. Now {}", waiting(form)))?;
    if !is_usable(form, part) {
        return Err(format!("{name} cannot be used. Now {}", waiting(form)));
    }
    Ok(part)
}

/// The forms of a file with their controls, for the list of its macros.
pub(super) fn listing(forms: &[Form]) -> String {
    let mut out = String::new();
    for form in forms {
        let mut names = Vec::new();
        let mut left: Vec<&Control> = form.controls.iter().rev().collect();
        while let Some(control) = left.pop() {
            if names.len() == MAX_CONTROLS {
                names.push("and more".to_owned());
                break;
            }
            names.push(format!("{} ({})", control.name, control.kind.type_name()));
            left.extend(control.children.iter().rev());
        }
        let caption = short(&form.caption);
        let _ = writeln!(
            out,
            "Form {} {caption:?} has {}.",
            form.name,
            names.join(", ")
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use std::fs;

    use cowork_office::sheets::vba::ModuleKind;
    use cowork_office::sheets::vba::designer::{
        Choice, CommandButton, List, MultiPage, Page, Range, TextBox,
    };
    use cowork_office::sheets::vba::sample::with_macros_and_forms;

    use super::super::macros::tests::{bench, person};
    use super::super::sheets::tests::{Bench, has};
    use super::*;

    const RUN: &str = "sheet_run_macro";

    const SHOW: &str = "Sub Order()
    OrderForm.Show
    Range(\"C1\").Value = \"after\"
End Sub

Sub Beside()
    OrderForm.Show vbModeless
End Sub

Private Sub Workbook_Open()
    Range(\"D1\").Value = \"opened\"
End Sub
";

    const FORM: &str = "Private Sub UserForm_Initialize()
    TownBox.List = Array(\"Oslo\", \"Rome\")
    KindList.List = Array(\"Tea\", \"Cocoa\", \"Coffee\")
    KindList.MultiSelect = fmMultiSelectMulti
End Sub

Private Sub OkButton_Click()
    Dim at As Long, kinds As String
    If NameBox.Text = \"\" Then
        MsgBox \"Type a name.\"
        Exit Sub
    End If
    For at = 0 To KindList.ListCount - 1
        If KindList.Selected(at) Then kinds = kinds & KindList.List(at) & \" \"
    Next at
    Range(\"A1\").Value = NameBox.Text & \", \" & TownBox.Text & \", \" & kinds
    Range(\"B1\").Value = RushCheck.Value & \", \" & BigOption.Value & \", \" & CountSpin.Value & \", \" & Pages.Value
    Unload Me
End Sub
";

    fn form() -> Form {
        let named = |name: &str, kind| {
            let mut control = Control::new(name, kind);
            (control.width, control.height) = (60.0, 18.0);
            control
        };
        let off = |name: &str, kind| {
            let mut control = named(name, kind);
            control.value = "0".into();
            control
        };
        let mut pages = named("Pages", ControlKind::MultiPage(MultiPage::default()));
        for (name, caption) in [("FirstPage", "First"), ("SecondPage", "Second")] {
            let mut page = Control::new(name, ControlKind::Page(Page::default()));
            page.caption = caption.into();
            pages.children.push(page);
        }
        let mut hidden = named("HiddenBox", ControlKind::TextBox(TextBox::default()));
        hidden.is_visible = false;
        let mut form = Form::new("OrderForm");
        form.caption = "New order".into();
        (form.width, form.height) = (200.0, 200.0);
        form.controls = vec![
            named("NameBox", ControlKind::TextBox(TextBox::default())),
            named("TownBox", ControlKind::ComboBox(List::default())),
            named("KindList", ControlKind::ListBox(List::default())),
            off("RushCheck", ControlKind::CheckBox(Choice::default())),
            off("BigOption", ControlKind::OptionButton(Choice::default())),
            named("CountSpin", ControlKind::SpinButton(Range::spin_button())),
            pages,
            hidden,
            named(
                "OkButton",
                ControlKind::CommandButton(CommandButton::default()),
            ),
        ];
        form
    }

    async fn form_bench() -> Bench {
        let mut bench = bench().await;
        let plain = fs::read(bench.path("plain.xlsx")).unwrap();
        let modules = [
            ("Module1", ModuleKind::Standard, SHOW),
            ("OrderForm", ModuleKind::Form, FORM),
        ];
        let bytes = with_macros_and_forms(&plain, &modules, &[form()]).unwrap();
        fs::write(bench.path("book.xlsm"), bytes).unwrap();
        person(&mut bench, true, || ());
        bench
    }

    fn run(name: &str, forms: Value) -> Value {
        json!({ "file": "book.xlsm", "macro": name, "forms": forms, "in_place": true })
    }

    async fn cells(bench: &Bench) -> String {
        let args = json!({ "file": "book.xlsm", "range": "Data!A1:D1" });
        bench.call("sheet_read", args).await
    }

    #[tokio::test]
    async fn the_forms_of_a_file_are_listed() {
        let bench = form_bench().await;
        let args = json!({ "file": "book.xlsm" });
        let list = bench.call("sheet_macros", args).await;
        has(
            &list,
            &[
                "Form OrderForm \"New order\" has NameBox (TextBox), TownBox (ComboBox)",
                "SecondPage (Page), HiddenBox (TextBox), OkButton (CommandButton).",
            ],
        );
    }

    #[tokio::test]
    async fn a_form_without_an_entry_is_described_and_nothing_is_saved() {
        let bench = form_bench().await;
        let before = fs::read(bench.path("book.xlsm")).unwrap();
        let answer = bench.call(RUN, run("Order", json!([]))).await;
        has(
            &answer,
            &[
                "Nothing was saved",
                "it shows the form OrderForm (\"New order\"), which waits for a person",
                "- TownBox (ComboBox) = \"\" with the rows \"Oslo\", \"Rome\"",
                "- RushCheck (CheckBox) = false",
                "- CountSpin (SpinButton) = 0, from 0 to 100",
                "- Pages (MultiPage) with the tabs First, Second",
                "- HiddenBox (TextBox) = \"\", cannot be used now",
                "tell them to run this macro in the app",
            ],
        );
        for (set, why) in [
            (
                json!([{ "control": "Nope", "value": 1 }]),
                "There is no control \"Nope\"",
            ),
            (
                json!([{ "control": "HiddenBox", "value": "x" }]),
                "HiddenBox cannot be used",
            ),
            (
                json!([{ "control": "KindList", "value": ["Milk"] }]),
                "has no row \"Milk\"",
            ),
            (
                json!([{ "control": "CountSpin", "value": 101 }]),
                "whole numbers from 0 to 100",
            ),
            (
                json!([{ "control": "OkButton", "value": true }]),
                "OkButton is a CommandButton",
            ),
        ] {
            let forms = json!([{ "form": "OrderForm", "set": set }]);
            has(
                &bench.call(RUN, run("Order", forms)).await,
                &["Nothing was saved", why],
            );
        }
        let other = json!([{ "form": "OtherForm", "click": "OkButton" }]);
        has(
            &bench.call(RUN, run("Order", other)).await,
            &["Nothing was saved"],
        );
        assert!(fs::read(bench.path("book.xlsm")).unwrap() == before);
    }

    #[tokio::test]
    async fn a_form_is_filled_in_and_answered_again_when_it_stays_open() {
        let bench = form_bench().await;
        let forms = json!([
            { "form": "OrderForm", "set": [
                { "control": "TownBox", "value": "rome" },
                { "control": "KindList", "value": ["Tea", "Coffee"] },
                { "control": "RushCheck", "value": true },
                { "control": "BigOption", "value": true },
                { "control": "CountSpin", "value": 3 },
                { "control": "Pages", "value": "Second" },
            ], "click": "OkButton" },
            { "form": "orderform", "set": [{ "control": "namebox", "value": "Ada" }], "click": "OkButton" },
        ]);
        let answer = bench.call(RUN, run("Order", forms)).await;
        has(&answer, &["Ran Module1.Order", "- Type a name."]);
        let cells = cells(&bench).await;
        has(
            &cells,
            &["Ada, Rome, Tea Coffee", "True, True, 3, 1", "after"],
        );
        // The agent never causes events.
        assert!(!cells.contains("opened"), "{cells}");
    }

    #[tokio::test]
    async fn a_form_can_be_closed_and_can_stand_beside_the_macro() {
        let bench = form_bench().await;
        let close = json!([{ "form": "OrderForm", "close": true }]);
        has(
            &bench.call(RUN, run("Order", close)).await,
            &["Ran Module1.Order"],
        );
        let fill = json!([{
            "form": "OrderForm",
            "set": [{ "control": "NameBox", "value": "Bo" }],
            "click": "OkButton",
        }]);
        has(
            &bench.call(RUN, run("Beside", fill)).await,
            &["Ran Module1.Beside"],
        );
        has(&cells(&bench).await, &["Bo, "]);
        // Nobody uses this one, so the macro ends with it open.
        has(
            &bench.call(RUN, run("Beside", json!([]))).await,
            &["Module1.Beside ran and changed nothing"],
        );
    }
}
