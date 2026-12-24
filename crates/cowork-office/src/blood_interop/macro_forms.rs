//! Fixtures for `blood/macro_forms`, see [`super`].
//!
//! Each case has the code of a project, and what a person does in its forms. The log has what the
//! code printed, the messages, how each task ended, and every line of the open forms that is new.
//! `view_text_tests.blood` writes the same lines.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::{expect, expect_json};
use crate::sheets::convert::edit_file;
use crate::sheets::edit::parse_ops;
use crate::sheets::vba::designer::*;
use crate::sheets::vba::sample::{project_bytes_and_forms, with_macros_and_forms};
use crate::sheets::vba::*;
use crate::sheets::write::blank_xlsx;

const AREA: &str = "macro_forms";

// Open forms as lines of text.

fn point(number: f32) -> String {
    let parts = number * 4.0;
    if parts > -1.0e6 && parts < 1.0e6 && parts.floor() == parts {
        format!("{}/4", parts as i64)
    } else {
        format!("{:08x}", (number + 0.0).to_bits())
    }
}

fn letter(letter: Option<char>) -> u32 {
    letter.map_or(0, |c| c as u32)
}

fn some(n: Option<usize>) -> String {
    n.map_or("-".to_owned(), |n| n.to_string())
}

fn look_text(look: &Look) -> String {
    let font = &look.font;
    let picture = look.picture.as_ref().map(|p| p.bytes.len());
    format!(
        "{:08x} {:08x} {:08x} {} {} {} {} {} [{}] {} {} {} {} {} {}",
        look.back_color.to_ole(),
        look.fore_color.to_ole(),
        look.border_color.to_ole(),
        look.has_border,
        look.special_effect.number(),
        look.is_opaque,
        look.mouse_pointer,
        some(picture),
        font.name,
        point(font.size),
        font.weight,
        font.is_italic,
        font.is_underlined,
        font.is_struck,
        font.char_set,
    )
}

fn fit_text(fit: &PictureFit) -> String {
    let (align, mode) = (fit.align.number(), fit.size_mode.number());
    format!("{align} {mode} {}", fit.is_tiled)
}

fn surface_text(s: &Surface) -> String {
    format!(
        "{} {} {} {} {} {} {} {} {} {}",
        s.scroll_bars.number(),
        s.keep_scroll_bars.number(),
        s.is_scroll_bar_left,
        point(s.scroll_width),
        point(s.scroll_height),
        point(s.scroll_left),
        point(s.scroll_top),
        s.zoom,
        s.is_tab_kept_inside,
        fit_text(&s.picture_fit),
    )
}

fn tabs_text(t: &TabLook) -> String {
    format!(
        "{} {} {} {} {} {} {}",
        some(t.selected),
        t.side.number(),
        t.style.number(),
        t.is_multi_row,
        point(t.tab_width),
        point(t.tab_height),
        t.shows_tips,
    )
}

fn list_text(l: &List) -> String {
    let widths: Vec<String> = l
        .column_widths
        .iter()
        .map(|w| w.map_or("-".to_owned(), point))
        .collect();
    format!(
        "{} {} {} {} {} {} {} [{}] {} {} {} {} {} {} {} {}",
        l.is_drop_down_list,
        l.match_required,
        l.recalls_selection,
        l.max_length,
        l.list_style.number(),
        l.match_entry.number(),
        l.column_count,
        widths.join(" "),
        l.bound_column,
        l.text_column,
        l.list_rows,
        point(l.list_width),
        l.column_heads,
        l.multi_select.number(),
        l.show_drop_button.number(),
        l.integral_height,
    )
}

fn kind_text(kind: &ControlKind) -> String {
    match kind {
        ControlKind::Label | ControlKind::Unknown(_) => String::new(),
        ControlKind::TextBox(t) => format!(
            "{} {} {} {} {} {} {} {} {} {}",
            t.is_multi_line,
            letter(t.password_char),
            t.max_length,
            t.scroll_bars.number(),
            t.enter_makes_line,
            t.recalls_selection,
            t.tab_types_tab,
            t.auto_tab,
            t.hide_selection,
            t.integral_height,
        ),
        ControlKind::ComboBox(list) | ControlKind::ListBox(list) => list_text(list),
        ControlKind::CheckBox(c) | ControlKind::OptionButton(c) | ControlKind::ToggleButton(c) => {
            format!(
                "[{}] {} {}",
                c.group_name, c.is_triple_state, c.is_caption_left
            )
        }
        ControlKind::CommandButton(b) => {
            format!("{} {} {}", b.is_default, b.is_cancel, b.take_focus_on_click)
        }
        ControlKind::Frame(surface) => surface_text(surface),
        ControlKind::MultiPage(m) => {
            format!("{} | {}", tabs_text(&m.tabs), surface_text(&m.surface))
        }
        ControlKind::Page(p) => format!(
            "{} {} | {}",
            p.transition_effect,
            p.transition_period,
            surface_text(&p.surface)
        ),
        ControlKind::TabStrip(strip) => {
            let mut out = tabs_text(&strip.look);
            for t in &strip.tabs {
                let _ = write!(
                    out,
                    " | [{}] [{}] [{}] [{}] {} {} {}",
                    t.name,
                    t.caption,
                    t.control_tip,
                    t.tag,
                    letter(t.accelerator),
                    t.is_visible,
                    t.is_enabled,
                );
            }
            out
        }
        ControlKind::ScrollBar(r) | ControlKind::SpinButton(r) => format!(
            "{} {} {} {} {} {} {} {}",
            r.min,
            r.max,
            r.value,
            r.small_change,
            r.large_change,
            r.orientation.number(),
            r.delay,
            r.is_thumb_proportional,
        ),
        ControlKind::Image(fit) => fit_text(fit),
    }
}

/// Lines with names that stay the same.
type Lines = Vec<(String, String)>;

fn part_lines(v: &FormView, p: &PartView, name: &str, out: &mut Lines) {
    let c = &p.control;
    let mut line = |what: &str, text: String| out.push((format!("{name}{what}"), text));
    line(
        "",
        format!(
            "{} on {} {} {} {} {} {} {} {} {} {} [{}] [{}] [{}] [{}]",
            c.kind.type_name(),
            name_of(v, p.parent),
            point(c.left),
            point(c.top),
            point(c.width),
            point(c.height),
            c.tab_index,
            c.is_tab_stop,
            c.is_visible,
            c.is_enabled,
            c.is_locked,
            c.tag,
            c.control_tip,
            c.control_source,
            c.row_source,
        ),
    );
    line(
        " text",
        format!(
            "[{}] {} {} {} {} {}",
            c.caption,
            letter(c.accelerator),
            c.text_align.number(),
            c.word_wrap,
            c.auto_size,
            c.picture_position.number(),
        ),
    );
    line(" look", look_text(&c.look));
    line(" kind", kind_text(&c.kind));
    let chosen: String = p
        .chosen
        .iter()
        .map(|c| if *c { '1' } else { '0' })
        .collect();
    line(
        " value",
        format!(
            "[{}] {} [{chosen}] {} {}+{} {} {} {}",
            c.value,
            some(p.row),
            p.top_row,
            p.selection.0,
            p.selection.1,
            p.wants_keys,
            p.wants_mouse,
            p.wants_moves,
        ),
    );
    let rows: Vec<String> = p.rows.iter().map(|row| row.join(",")).collect();
    line(
        " rows",
        format!("[{}] {}", p.heads.join(","), rows.join(";")),
    );
}

fn name_of(form: &FormView, id: Option<u32>) -> String {
    let Some(id) = id else { return "-".into() };
    form.part(id).map_or("?".into(), |p| p.control.name.clone())
}

fn view_lines(forms: &[FormView]) -> Lines {
    let mut out = Lines::new();
    for (n, v) in forms.iter().enumerate() {
        let f = &v.form;
        let text = format!(
            "[{}] [{}] [{}] {} {} {} {} {} {} {} {}",
            f.name,
            f.caption,
            f.tag,
            point(f.width),
            point(f.height),
            point(f.left),
            point(f.top),
            f.start_up_position.number(),
            v.is_modal,
            f.is_enabled,
            f.is_right_to_left,
        );
        out.push((n.to_string(), text));
        let look = format!("{} / {}", look_text(&f.look), surface_text(&f.surface));
        out.push((format!("{n} look"), look));
        let names: Vec<&str> = v.parts.iter().map(|p| p.control.name.as_str()).collect();
        out.push((format!("{n} order"), names.join(" ")));
        out.push((format!("{n} focus"), name_of(v, v.focus)));
        for p in &v.parts {
            part_lines(v, p, &format!("{n} {}", p.control.name), &mut out);
        }
    }
    out
}

// The person.

/// What a person does: the name of a control, or nothing for the form, and what with it. `#7` and
/// `@7` are numbers of a control and of a form that may not be there.
#[derive(Clone)]
struct Deed(String, Option<Act>);

fn deed(name: &str, act: Act) -> Deed {
    Deed(name.to_owned(), Some(act))
}

/// The person looks elsewhere once, so that a macro that doesn't wait goes on.
fn pause() -> Deed {
    Deed(String::new(), None)
}

fn act_json(act: &Act) -> Value {
    match act {
        Act::Close => json!(["close"]),
        Act::Move { left, top } => json!(["move", left, top]),
        Act::Focus => json!(["focus"]),
        Act::Click => json!(["click"]),
        Act::DoubleClick => json!(["double"]),
        Act::Text {
            text,
            start,
            length,
        } => json!(["text", text, start, length]),
        Act::Select { start, length } => json!(["select", start, length]),
        Act::Choose(row) => json!(["choose", row]),
        Act::ChooseMany { rows, row } => json!(["many", rows, row]),
        Act::Open => json!(["open"]),
        Act::Slide { value, is_moving } => json!(["slide", value, is_moving]),
        Act::Step { is_up } => json!(["step", is_up]),
        Act::Tab(at) => json!(["tab", at]),
        Act::Key(p) => json!(["key", p.code, p.shift, letter(p.letter)]),
        Act::Letter(c) => json!(["letter", *c as u32]),
        Act::Mouse {
            what,
            button,
            shift,
            x,
            y,
        } => json!(["mouse", *what as u8, button, shift, x, y]),
    }
}

#[derive(Default)]
struct Person {
    deeds: VecDeque<Deed>,
    forms: Vec<FormView>,
    number: u64,
    log: Vec<String>,
    drawn: HashMap<String, String>,
    names: Vec<String>,
    /// Says only that the forms changed, with a number made of all their lines.
    is_short: bool,
}

#[derive(Clone, Default)]
struct Desk(Arc<Mutex<Person>>);

impl Person {
    /// Writes down what is new on the screen.
    fn draw(&mut self) {
        let lines = view_lines(&self.forms);
        let mut now = HashMap::new();
        let mut names = Vec::new();
        let mut news = Vec::new();
        for (name, line) in lines {
            if self.drawn.get(&name) != Some(&line) {
                news.push(format!("{name}: {line}"));
            }
            // Two controls can have one name. The last one counts.
            if now.insert(name.clone(), line).is_none() {
                names.push(name);
            }
        }
        let gone = self.names.iter().filter(|n| !now.contains_key(*n));
        news.extend(gone.map(|name| format!("{name} is gone")));
        if self.is_short && !news.is_empty() {
            let hash = crate::sha256_hex(news.join("\n").as_bytes());
            news = vec![format!("~{}", &hash[..8])];
        }
        self.log.append(&mut news);
        (self.drawn, self.names) = (now, names);
    }

    fn next(&mut self) -> Option<Action> {
        let form = self.forms.last()?;
        let Deed(name, act) = self.deeds.pop_front()?;
        let act = act?;
        let number = |name: &str| name[1..].parse().unwrap();
        let (mut id, mut control) = (form.id, None);
        if name.starts_with('@') {
            id = number(&name);
        } else if name.starts_with('#') {
            control = Some(number(&name));
        } else if !name.is_empty() {
            control = form.named(&name).map(|part| part.id);
            if control.is_none() {
                self.log.push(format!("no control {name}"));
                return None;
            }
        }
        self.number += 1;
        Some(Action {
            number: self.number,
            form: id,
            control,
            act,
        })
    }
}

impl Host for Desk {
    fn show_message(&mut self, message: Message) -> Option<Button> {
        let mut person = self.0.lock().unwrap();
        person.draw();
        person.log.push(format!("message {}", message.text));
        Some(message.buttons[message.default])
    }

    fn ask(&mut self, question: Question) -> Option<String> {
        let mut person = self.0.lock().unwrap();
        person.log.push(format!("ask {}", question.text));
        Some(question.default)
    }

    fn print(&mut self, line: &str) {
        self.0.lock().unwrap().log.push(format!("print {line}"));
    }

    fn is_stopped(&self) -> bool {
        false
    }

    fn has_forms(&self) -> bool {
        true
    }

    fn show_forms(&mut self, forms: &[FormView], seen: u64) {
        let mut person = self.0.lock().unwrap();
        assert!(seen <= person.number);
        person.forms = forms.to_vec();
    }

    fn next_action(&mut self, waits: bool) -> Option<Action> {
        let mut person = self.0.lock().unwrap();
        if waits {
            person.draw();
            while matches!(person.deeds.front(), Some(Deed(_, None))) {
                person.deeds.pop_front();
            }
        }
        person.next()
    }
}

/// A project and what a person does with it. The part of code between `<<` and `>>` is there once
/// for each of the words, which takes the place of `~`.
struct Case {
    name: String,
    words: Vec<&'static str>,
    code: Vec<(&'static str, ModuleKind, String)>,
    deeds: Vec<Deed>,
    is_short: bool,
}

fn kind_name(kind: ModuleKind) -> &'static str {
    match kind {
        ModuleKind::Standard => "standard",
        ModuleKind::Class => "class",
        ModuleKind::Form => "form",
        ModuleKind::Document => "document",
    }
}

impl Case {
    fn new(name: impl Into<String>, own: impl Into<String>, main: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            words: Vec::new(),
            code: vec![
                ("Entry", ModuleKind::Form, own.into()),
                ("Module1", ModuleKind::Standard, main.into()),
            ],
            deeds: Vec::new(),
            is_short: false,
        }
    }

    /// The whole text of a module.
    fn text(&self, code: &str) -> String {
        let mut out = String::new();
        for (i, part) in code.split("<<").enumerate() {
            let Some((each, rest)) = part.split_once(">>").filter(|_| i > 0) else {
                out.push_str(part);
                continue;
            };
            for word in &self.words {
                out.push_str(&each.replace('~', word));
            }
            out.push_str(rest);
        }
        out
    }
}

/// Runs the macro `Main`, and then what is left for the person to do in the forms that stay open.
fn run_case(case: &Case, forms: &[Form]) -> Vec<String> {
    let blank = blank_xlsx(&["Data".into()]).unwrap();
    let mut modules = vec![
        ("ThisWorkbook", ModuleKind::Document, ""),
        ("Sheet1", ModuleKind::Document, ""),
    ];
    let code: Vec<_> = case
        .code
        .iter()
        .map(|(n, k, t)| (*n, *k, case.text(t)))
        .collect();
    modules.extend(code.iter().map(|(n, k, t)| (*n, *k, t.as_str())));
    let bytes = with_macros_and_forms(&blank, &modules, forms).unwrap();
    let edited = |bytes: &[u8], ops: Value| {
        let ops = parse_ops(&ops).unwrap();
        let saved = edit_file(bytes, "a.xlsm", "a.xlsm", &ops, None).unwrap();
        Arc::<[u8]>::from(saved.bytes)
    };
    let table = json!([
        {"op": "set", "range": "Data!H1:I4", "values": [["Name", "Price"], ["Pears", 2], ["Apples", 3], ["Figs", 5]]}
    ]);
    let mut bytes = edited(&bytes, table);
    let desk = Desk::default();
    {
        let mut person = desk.0.lock().unwrap();
        person.deeds = case.deeds.clone().into();
        person.is_short = case.is_short;
    }
    let (send, replies) = channel();
    let limits = Limits::new(20_000_000, Duration::from_secs(60));
    let session = Session::start(
        false,
        limits,
        Box::new(desk.clone()),
        Box::new(move |reply| drop(send.send(reply))),
    )
    .unwrap();
    let mut what = What::Run("Main".into());
    loop {
        session.send(Task {
            bytes: bytes.clone(),
            file_name: "Test.xlsm".into(),
            sheet: "Data".into(),
            selection: Vec::new(),
            what,
        });
        let result = replies.recv().unwrap().result;
        let mut person = desk.0.lock().unwrap();
        person.draw();
        person.log.push(match &result {
            Ok(_) => "done".into(),
            Err(fault) => {
                let place = fault.place.as_ref();
                let place = place.map_or("-".into(), |p| format!("{} {}", p.module, p.line));
                format!(
                    "failed {} {:?} {place} {}",
                    fault.number, fault.kind, fault.text
                )
            }
        });
        if let Ok(outcome) = &result
            && !outcome.ops.is_empty()
        {
            bytes = edited(&bytes, serde_json::to_value(&outcome.ops).unwrap());
        }
        let action = loop {
            if person.deeds.is_empty() || person.forms.is_empty() {
                return std::mem::take(&mut person.log);
            }
            if let Some(action) = person.next() {
                break action;
            }
        };
        what = What::Form(action);
    }
}

fn deeds_json(deeds: &[Deed]) -> Value {
    let deeds = deeds.iter().map(|Deed(name, act)| match act {
        Some(act) => json!([name, act_json(act)]),
        None => json!([]),
    });
    deeds.collect::<Vec<_>>().into()
}

fn head_json(case: &Case) -> Value {
    let code: Vec<Value> = case
        .code
        .iter()
        .map(|(name, kind, text)| json!([name, kind_name(*kind), text]))
        .collect();
    json!({
        "name": case.name, "words": case.words, "is_short": case.is_short, "code": code,
        "deeds": deeds_json(&case.deeds),
    })
}

fn case_json(case: &Case, forms: &[Form]) -> Value {
    let mut made = head_json(case);
    made["log"] = run_case(case, forms).into();
    made
}

/// Compares `name.json` with the cases.
fn expect_cases(name: &str, cases: &[Case], forms: &[Form]) {
    let made: Vec<Value> = cases.iter().map(|c| case_json(c, forms)).collect();
    expect_json(AREA, &format!("{name}.json"), &made);
}

/// Whether the project in `name.bin` has the forms. Its bytes are not always the same, as they have
/// the time in them.
fn expect_forms(name: &str, forms: &[Form]) {
    let modules: Vec<_> = forms
        .iter()
        .map(|f| (f.name.as_str(), ModuleKind::Form, ""))
        .collect();
    let project = project_bytes_and_forms(&modules, forms).unwrap();
    let read = read_forms(&project).unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/interop");
    if let Ok(kept) = std::fs::read(folder.join(AREA).join(format!("{name}.bin")))
        && read_forms(&kept).is_ok_and(|kept| kept == read)
    {
        return;
    }
    expect(AREA, &format!("{name}.bin"), project);
}

/// Compares `name.json` with many runs of one case. `@1`, `@2`, and so on in its code are the words
/// of a run.
fn expect_table(name: &str, case: &Case, rows: Vec<(Vec<String>, Vec<Deed>)>, forms: &[Form]) {
    let made: Vec<Value> = rows
        .into_iter()
        .map(|(words, deeds)| {
            let mut own = Case {
                name: words.join(" "),
                words: case.words.clone(),
                code: case.code.clone(),
                deeds: [&case.deeds[..], &deeds].concat(),
                is_short: case.is_short,
            };
            for (_, _, text) in &mut own.code {
                for (i, word) in words.iter().enumerate() {
                    *text = text.replace(&format!("@{}", i + 1), word);
                }
            }
            json!([words, deeds_json(&deeds), run_case(&own, forms).join("\n")])
        })
        .collect();
    let mut all = head_json(case);
    all["rows"] = made.into();
    let mut text = all.to_string();
    // One row in each line.
    text = text.replace("],[[\"", "],\n[[\"");
    text.push('\n');
    expect(AREA, &format!("{name}.json"), text);
}

// Forms.

fn control(name: &str, kind: ControlKind, tab_index: i16) -> Control {
    let mut control = Control::new(name, kind);
    (control.width, control.height) = (72.0, 18.0);
    control.tab_index = tab_index;
    control
}

fn text_box(name: &str, tab_index: i16) -> Control {
    control(name, ControlKind::TextBox(TextBox::default()), tab_index)
}

fn button(name: &str, tab_index: i16) -> Control {
    let kind = ControlKind::CommandButton(CommandButton::default());
    let mut button = control(name, kind, tab_index);
    button.caption = name.to_owned();
    button
}

fn choice(name: &str, make: fn(Choice) -> ControlKind, tab_index: i16) -> Control {
    let mut made = control(name, make(Choice::default()), tab_index);
    made.value = "0".into();
    made
}

fn list(name: &str, make: fn(List) -> ControlKind, tab_index: i16) -> Control {
    control(name, make(List::default()), tab_index)
}

fn form(name: &str, controls: Vec<Control>) -> Form {
    let mut form = Form::new(name);
    form.caption = name.into();
    (form.width, form.height) = (200.0, 150.0);
    form.controls = controls;
    form
}

/// One control of every kind, some of them in others.
fn every_kind() -> Form {
    let mut frame = control("Frame", ControlKind::Frame(Surface::default()), 10);
    frame.children = vec![
        text_box("Inner", 0),
        choice("InA", ControlKind::OptionButton, 1),
        choice("InB", ControlKind::OptionButton, 2),
    ];
    let mut pages = control("Pages", ControlKind::MultiPage(MultiPage::default()), 11);
    if let ControlKind::MultiPage(own) = &mut pages.kind {
        own.tabs.selected = Some(0);
    }
    pages.children = ["P1", "P2", "P3"]
        .map(|name| {
            let mut page = Control::new(name, ControlKind::Page(Page::default()));
            page.caption = format!("Page {name}");
            page.accelerator = name.chars().last();
            page.children = vec![text_box(&format!("On{name}"), 0)];
            page
        })
        .into();
    let strip = TabStrip {
        tabs: vec![Tab::new("T1"), Tab::new("T2"), Tab::new("T3")],
        ..TabStrip::default()
    };
    let mut picture = control("Img", ControlKind::Image(PictureFit::default()), 14);
    picture.look.picture = Some(Picture::new(b"\x89PNG123"));
    let mut label = control("Lbl", ControlKind::Label, 0);
    label.accelerator = Some('T');
    label.caption = "The Text".into();
    let mut ok = button("Btn", 9);
    ok.accelerator = Some('B');
    if let ControlKind::CommandButton(own) = &mut ok.kind {
        own.is_default = true;
    }
    let calendar = ControlKind::Unknown("{8E27C92E-1264-101C-8A2F-040224009C02}".into());
    let mut made = form(
        "Entry",
        vec![
            label,
            text_box("Txt", 1),
            list("Cbo", ControlKind::ComboBox, 2),
            list("Lst", ControlKind::ListBox, 3),
            choice("Chk", ControlKind::CheckBox, 4),
            choice("OpA", ControlKind::OptionButton, 5),
            choice("OpB", ControlKind::OptionButton, 6),
            choice("Tgl", ControlKind::ToggleButton, 7),
            control("Rng", ControlKind::Unknown(REF_EDIT.into()), 8),
            ok,
            frame,
            pages,
            control("Strip", ControlKind::TabStrip(strip), 12),
            control("Bar", ControlKind::ScrollBar(Range::scroll_bar()), 13),
            control("Spin", ControlKind::SpinButton(Range::spin_button()), 14),
            picture,
            control("Cal", calendar, 16),
        ],
    );
    made.look.picture = Some(Picture::new(b"GIF89a123"));
    made
}

const KINDS: [&str; 21] = [
    "Lbl", "Txt", "Cbo", "Lst", "Chk", "OpA", "OpB", "Tgl", "Rng", "Btn", "Frame", "Inner", "InA",
    "InB", "Pages", "OnP1", "Strip", "Bar", "Spin", "Img", "Cal",
];

const MEMBERS: &str = "BackColor ForeColor BorderColor BorderStyle SpecialEffect BackStyle MousePointer MouseIcon
    FontName FontSize FontBold FontItalic FontUnderline FontStrikethru ScrollBars KeepScrollBarsVisible ScrollWidth
    ScrollHeight ScrollLeft ScrollTop Zoom Cycle PictureAlignment PictureSizeMode PictureTiling TabOrientation Style
    MultiRow TabFixedWidth TabFixedHeight MultiLine PasswordChar MaxLength EnterKeyBehavior EnterFieldBehavior
    TabKeyBehavior AutoTab HideSelection IntegralHeight LineCount CurLine MatchRequired ListStyle MatchEntry
    ColumnCount ColumnWidths BoundColumn TextColumn ListRows ListWidth ColumnHeads MultiSelect ShowDropButtonWhen
    ListCount ListIndex TopIndex MatchFound GroupName TripleState Alignment Default Cancel TakeFocusOnClick Min Max
    SmallChange LargeChange Orientation Delay ProportionalThumb TransitionEffect TransitionPeriod Tag Left Top Width
    Height TabIndex TabStop Visible Enabled Locked ControlTipText ControlSource RowSource Caption Accelerator
    TextAlign WordWrap AutoSize PicturePosition HelpContextID InsideWidth InsideHeight RightToLeft ShowModal
    StartUpPosition DrawBuffer Font Picture Controls ActiveControl Repaint Move Scroll UndoAction RedoAction Copy
    Cut Paste Object Parent SetFocus ZOrder SelectedItem List Column Selected AddItem RemoveItem Clear DropDown
    Value Text TextLength SelStart SelLength SelText CanPaste CurTargetX CurX LayoutEffect OldLeft Pages Tabs Item
    Count Index Add Remove Bold Italic Underline Strikethrough Weight Charset Size Handle Type PrintForm
    WhatsThisHelp Name Nothing_like_it";

/// A macro that reads and writes each member of each object with many values and arguments.
fn members_code(objects: &[(&str, String)]) -> String {
    let mut code = String::from(
        "Dim Known As Object, Seen As Object, Said As String
Function T(v)
    On Error Resume Next
    T = \"?\"
    T = TypeName(v)
    If VarType(v) = vbSingle Or VarType(v) = vbDouble Then
        T = T & \":\" & Format(v, \"0.0000\")
    Else
        T = T & \":\" & CStr(v)
    End If
End Function
Sub Note(who, what)
    Dim n, d
    n = Err.Number: d = Err.Description
    If n <> 0 Then
        Said = Said & \"!\" & n
        d = Replace(d, LCase(Split(what, \" \")(0)), \"#\")
        If Not Known.Exists(d) Then Known.Add d, who & \".\" & what
    End If
    Err.Clear
End Sub
' When a member can be neither written nor read, it is up to the language which error it says.
Sub NotePut(who, what, got)
    If Err.Number <> 0 And got <> 0 And got <> 438 Then
        Said = Said & \"!e\"
        Err.Clear
    Else
        Note who, what
    End If
End Sub
' Rust mixes up two tabs with the same name.
Sub One_Of_A_Name()
    On Error Resume Next
    Entry.Strip.Tabs.Remove \"0\"
    Entry.Strip.Tabs.Remove \"1\"
End Sub
Sub Finish(who, what, was)
    Dim s
    s = Said: Said = was
    If Replace(s, \"|!438\", \"\") = \"\" Then
        Said = Said & \" \" & what
    ElseIf Seen.Exists(what & s) Then
        Debug.Print who; \".\"; what; \" like \"; Seen(what & s)
    Else
        Seen.Add what & s, who
        Debug.Print who; \".\"; what; \" \"; Mid(s, 2)
    End If
End Sub
",
    );
    code.push_str(
        "<<Sub T_~(who, o, values)
    On Error Resume Next
    Dim v, x, w, was, got
    was = Said: Said = \"|\"
    v = \"-\": v = o.~: If Err.Number = 0 Then Said = Said & T(v)
    got = Err.Number
    Note who, \"~\"
    Said = Said & \"|\"
    v = \"-\": Set v = o.~: If Err.Number = 0 Then Said = Said & TypeName(v)
    Note who, \"~\"
    For Each x In values
        Said = Said & \"|\"
        w = \"~ = \" & T(x)
        o.~ = x
        If Err.Number = 0 Then Said = Said & T(o.~)
        NotePut who, w, got
    Next
    Said = Said & \"|\"
    v = \"-\": v = o.~(0): If Err.Number = 0 Then Said = Said & T(v)
    got = Err.Number
    Note who, \"~(0)\"
    Said = Said & \"|\"
    One_Of_A_Name
    o.~(0) = \"zero\"
    NotePut who, \"~(0) = zero\", got
    Said = Said & \"|\"
    v = \"-\": v = o.~(1, 0): If Err.Number = 0 Then Said = Said & T(v)
    got = Err.Number
    Note who, \"~(1, 0)\"
    Said = Said & \"|\"
    One_Of_A_Name
    o.~(1, 0) = \"both\"
    NotePut who, \"~(1, 0) = both\", got
    Said = Said & \"|\"
    o.~ 1
    Note who, \"~ 1\"
    Said = Said & \"|\"
    o.~ \"a\", 0
    Note who, \"~ a, 0\"
    Said = Said & \"|\"
    Set o.~ = Nothing
    Note who, \"Set ~\"
    Finish who, \"~\", was
End Sub
>>",
    );
    code.push_str("Sub All(who, o)\n    Dim values\n    values = Array(\"x\", 2, -3, True, 70000, 0.5, \"20 pt;;5 in\", Null, Empty)\n    Said = \"\"\n");
    code.push_str("<<    T_~ who, o, values\n>>");
    code.push_str("    Debug.Print who; \" \"; TypeName(o); \" knows not\"; Said\nEnd Sub\n");
    code.push_str(
        "Sub Main()
    Dim k, o, f
    Set Known = CreateObject(\"Scripting.Dictionary\")
    Set Seen = CreateObject(\"Scripting.Dictionary\")
    Set f = Entry
    f.Show vbModeless
    f.Cbo.List = Array(\"a\", \"b\", \"c\")
    f.Lst.List = Array(\"a\", \"b\", \"c\")
",
    );
    for (name, object) in objects {
        let _ = writeln!(code, "    Set o = {object}\n    All \"{name}\", o");
    }
    code.push_str("    For Each k In Known.Keys: Debug.Print Known(k); \": \"; k: Next\nEnd Sub\n");
    code
}

#[test]
fn members_of_everything() {
    let forms = [every_kind()];
    let mut objects: Vec<(&str, String)> = KINDS.map(|name| (name, format!("f.{name}"))).into();
    let others = [
        ("form", "f"),
        ("font", "f.Txt.Font"),
        ("formfont", "f.Font"),
        ("picture", "f.Img.Picture"),
        ("formpicture", "f.Picture"),
        ("controls", "f.Controls"),
        ("inside", "f.Frame.Controls"),
        ("pages", "f.Pages.Pages"),
        ("page", "f.Pages.Pages(1)"),
        ("tabs", "f.Strip.Tabs"),
        ("tab", "f.Strip.Tabs(1)"),
        ("userforms", "UserForms"),
    ];
    objects.extend(others.map(|(name, object)| (name, object.to_owned())));
    let mut case = Case::new("members", "", members_code(&objects));
    case.words = MEMBERS.split_whitespace().collect();
    expect_cases("members", &[case], &forms);
    expect_forms("kinds", &forms);
}

const EVENTS: &str = "Private Sub E(what)
    Debug.Print what
End Sub
<<Private Sub ~_Change(): E \"~ change\": End Sub
Private Sub ~_Enter(): E \"~ enter\": End Sub
Private Sub ~_Exit(ByVal Cancel As MSForms.ReturnBoolean): E \"~ exit\": End Sub
Private Sub ~_BeforeUpdate(ByVal Cancel As MSForms.ReturnBoolean): E \"~ before\": End Sub
Private Sub ~_AfterUpdate(): E \"~ after\": End Sub
Private Sub ~_KeyDown(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer): E \"~ down\" & KeyCode & Shift: End Sub
Private Sub ~_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger): E \"~ press\" & KeyAscii: End Sub
Private Sub ~_KeyUp(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer): E \"~ up\" & KeyCode & Shift: End Sub
Private Sub ~_DropButtonClick(): E \"~ drop\": End Sub
Private Sub ~_Scroll(): E \"~ scroll\": End Sub
Private Sub ~_SpinUp(): E \"~ spinup\": End Sub
Private Sub ~_SpinDown(): E \"~ spindown\": End Sub
Private Sub ~_AddControl(ByVal c As Control): E \"~ add\" & c.Name: End Sub
#If ~Tabs Then
Private Sub ~_Click(ByVal Index As Long): E \"~ click\" & Index: End Sub
Private Sub ~_DblClick(ByVal Index As Long, ByVal Cancel As MSForms.ReturnBoolean): E \"~ double\" & Index: End Sub
Private Sub ~_MouseDown(ByVal Index As Long, ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mousedown\" & Index & Button & Shift & X & Y: End Sub
Private Sub ~_MouseUp(ByVal Index As Long, ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mouseup\" & Index & Button & Shift & X & Y: End Sub
Private Sub ~_MouseMove(ByVal Index As Long, ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mousemove\" & Index & Button & Shift & X & Y: End Sub
#Else
Private Sub ~_Click(): E \"~ click\": End Sub
Private Sub ~_DblClick(ByVal Cancel As MSForms.ReturnBoolean): E \"~ double\": End Sub
Private Sub ~_MouseDown(ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mousedown\" & Button & Shift & X & Y: End Sub
Private Sub ~_MouseUp(ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mouseup\" & Button & Shift & X & Y: End Sub
Private Sub ~_MouseMove(ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"~ mousemove\" & Button & Shift & X & Y: End Sub
#End If
>>Private Sub UserForm_Initialize(): E \"init\": End Sub
Private Sub UserForm_Activate(): E \"activate\": End Sub
Private Sub UserForm_Deactivate(): E \"deactivate\": End Sub
Private Sub UserForm_Terminate(): E \"terminate\": End Sub
Private Sub UserForm_Click(): E \"form click\": End Sub
Private Sub UserForm_DblClick(ByVal Cancel As MSForms.ReturnBoolean): E \"form double\": End Sub
Private Sub UserForm_KeyDown(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer): E \"form down\" & KeyCode: End Sub
Private Sub UserForm_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger): E \"form press\" & KeyAscii: End Sub
Private Sub UserForm_MouseMove(ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"form mousemove\" & X: End Sub
Private Sub UserForm_Resize(): E \"resize\": End Sub
Private Sub UserForm_AddControl(ByVal c As Control): E \"add\" & c.Name: End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer): E \"queryclose\" & CloseMode: End Sub
";

fn typed(text: &str) -> Act {
    let start = text.chars().count();
    Act::Text {
        text: text.into(),
        start,
        length: 0,
    }
}

fn key(code: i32, shift: i16, letter: Option<char>) -> Act {
    Act::Key(Press {
        code,
        shift,
        letter,
    })
}

/// Everything that a person can do with a control.
fn all_acts() -> Vec<Act> {
    let mouse = |what, button| Act::Mouse {
        what,
        button,
        shift: 1,
        x: 2.5,
        y: 3.0,
    };
    let slide = |value, is_moving| Act::Slide { value, is_moving };
    let mut acts = vec![
        Act::Focus,
        Act::Click,
        Act::Click,
        Act::DoubleClick,
        typed("ab"),
        typed("b"),
        Act::Select {
            start: 0,
            length: 1,
        },
        Act::Choose(Some(1)),
        Act::Choose(Some(1)),
        Act::Choose(Some(99)),
        Act::Choose(None),
        Act::ChooseMany {
            rows: vec![0, 2],
            row: 2,
        },
        Act::ChooseMany {
            rows: vec![7, 1],
            row: 9,
        },
        Act::Open,
        slide(40, true),
        slide(40, false),
        slide(-5, false),
        slide(i32::MAX, false),
        Act::Step { is_up: true },
        Act::Step { is_up: false },
        Act::Tab(1),
        Act::Tab(9),
        mouse(Mouse::Down, 1),
        mouse(Mouse::Up, 2),
        mouse(Mouse::Move, 0),
        Act::Letter('b'),
        Act::Letter('T'),
        Act::Letter('2'),
        Act::Letter('q'),
        typed(""),
    ];
    for (code, letter) in [
        (66, 'b'),
        (65, 'A'),
        (32, ' '),
        (50, '\u{e9}'),
        (51, '\u{1f600}'),
    ] {
        acts.push(key(code, 0, Some(letter)));
    }
    // Backspace, Enter, Escape, Page Up to Delete, F4, and Tab in both directions.
    for code in [8, 13, 27, 33, 34, 35, 36, 37, 38, 39, 40, 46, 115, 9] {
        acts.push(key(code, 0, None));
    }
    acts.push(key(9, 1, None));
    acts.push(key(40, 4, None));
    acts
}

/// Fills the lists of the form with every kind.
const FILL: &str = "Cbo.List = Array(\"abc\", \"bcd\", \"bde\")
    Lst.List = Array(\"abc\", \"bcd\", \"bde\")
    Txt = \"one two\"
";

fn acts_code(names: &[&str]) -> (String, String) {
    let mut own = EVENTS.replace("E \"init\"", &format!("E \"init\": {}", FILL.trim()));
    for name in names {
        let has_tabs = matches!(*name, "Pages" | "Strip");
        own = own.replacen("<<", &format!("#Const {name}Tabs = {has_tabs}\n<<"), 1);
    }
    // Constants come first.
    let (consts, rest): (Vec<&str>, Vec<&str>) =
        own.split('\n').partition(|l| l.starts_with("#Const"));
    let own = format!("{}\n{}", consts.join("\n"), rest.join("\n"));
    (own, "Sub Main()\nEntry.Show\nEnd Sub".into())
}

#[test]
fn every_act_on_every_control() {
    let forms = [every_kind()];
    let names = [&KINDS[..], &["OnP2", "P1", "P2"]].concat();
    let (own, main) = acts_code(&names);
    let mut case = Case::new("acts", own, main);
    case.words = names.clone();
    case.is_short = true;
    let mut rows = Vec::new();
    for name in names {
        let mut acts = all_acts();
        if !["Txt", "Cbo", "Rng", "Inner", "OnP1"].contains(&name) {
            // Rust takes any selection, and Blood only one that is in the text.
            acts.retain(|act| !matches!(act, Act::Select { .. }));
        }
        let mut deeds: Vec<Deed> = acts.into_iter().map(|act| deed(name, act)).collect();
        deeds.push(deed("", Act::Close));
        rows.push((vec![name.to_owned()], deeds));
    }
    let mut deeds: Vec<Deed> = all_acts().into_iter().map(|act| deed("", act)).collect();
    // Controls and forms that are not there.
    for name in ["#99", "#4000000000", "@77"] {
        deeds.extend(all_acts().into_iter().map(|act| deed(name, act)));
    }
    let place = Act::Move {
        left: 12.5,
        top: -4.0,
    };
    deeds.extend([
        deed("", place),
        deed("@77", Act::Close),
        deed("#1", Act::Close),
    ]);
    rows.push((vec!["form".into()], deeds));
    expect_table("acts", &case, rows, &forms);
}

/// Two small forms, for code that does something unexpected in an event.
fn small_forms() -> [Form; 2] {
    let strip = TabStrip {
        tabs: vec![Tab::new("T1"), Tab::new("T2")],
        ..TabStrip::default()
    };
    let entry = form(
        "Entry",
        vec![
            text_box("Txt", 0),
            list("Cbo", ControlKind::ComboBox, 1),
            choice("Chk", ControlKind::CheckBox, 2),
            button("Btn", 3),
            control("Strip", ControlKind::TabStrip(strip), 4),
        ],
    );
    let mut other = form("Other", vec![text_box("Box", 0), button("Ok", 1)]);
    other.is_modal = false;
    [entry, other]
}

/// Does `@2` in the first two procedures for `@1`, and says each time what runs.
const TROUBLE: &str = "Dim Count As Long
Private Sub E(what, Optional Cancel)
    If Is_Quiet And what = \"terminate\" Then Exit Sub
    Debug.Print what;
    If what <> \"@1\" Then Exit Sub
    Count = Count + 1
    If Count > 2 Then Exit Sub
    @2
End Sub
<<Private Sub ~_Change(): E \"~change\": End Sub
Private Sub ~_Enter(): E \"~enter\": End Sub
Private Sub ~_Exit(ByVal Cancel As MSForms.ReturnBoolean): E \"~exit\", Cancel: End Sub
Private Sub ~_BeforeUpdate(ByVal Cancel As MSForms.ReturnBoolean): E \"~before\", Cancel: End Sub
Private Sub ~_AfterUpdate(): E \"~after\": End Sub
Private Sub ~_KeyDown(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer): E \"~down\", KeyCode: End Sub
Private Sub ~_KeyPress(ByVal KeyAscii As MSForms.ReturnInteger): E \"~press\", KeyAscii: End Sub
Private Sub ~_KeyUp(ByVal KeyCode As MSForms.ReturnInteger, ByVal Shift As Integer): E \"~up\", KeyCode: End Sub
Private Sub ~_DropButtonClick(): E \"~drop\": End Sub
>>Private Sub Txt_DblClick(ByVal Cancel As MSForms.ReturnBoolean): E \"Txtdouble\", Cancel: End Sub
Private Sub Btn_Click(): E \"Btnclick\": End Sub
Private Sub Chk_Click(): E \"Chkclick\": End Sub
Private Sub Strip_Click(ByVal Index As Long): E \"Stripclick\": End Sub
Private Sub Strip_Change(): E \"Stripchange\": End Sub
Private Sub Txt_MouseDown(ByVal Button As Integer, ByVal Shift As Integer, ByVal X As Single, ByVal Y As Single): E \"Txtmousedown\": End Sub
Private Sub UserForm_Initialize(): Cbo.List = Array(\"abc\", \"bcd\"): Controls.Add \"Forms.Label.1\", \"Dyn\": E \"init\": End Sub
Private Sub UserForm_Activate(): E \"activate\": End Sub
Private Sub UserForm_Deactivate(): E \"deactivate\": End Sub
Private Sub UserForm_Terminate(): E \"terminate\": End Sub
Private Sub UserForm_AddControl(ByVal c As Control): E \"add\": End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer): E \"queryclose\", Cancel: End Sub
";

#[test]
fn code_that_makes_trouble_in_events() {
    let mut case = Case::new(
        "trouble",
        TROUBLE,
        // Rust runs the Terminate of a form that a person closes after the macro only later.
        "Public Is_Quiet
Sub Main()
    Entry.Show
    Debug.Print \"after\"; UserForms.Count
    Is_Quiet = True
    Entry.Show 0
    Debug.Print \"end\"; UserForms.Count
End Sub",
    );
    case.words = vec!["Txt", "Cbo", "Btn"];
    let other = "Private Sub UserForm_Activate(): Debug.Print \"oactivate\";: End Sub
Private Sub UserForm_Deactivate(): Debug.Print \"odeactivate\";: End Sub
Private Sub UserForm_Terminate(): If Not Is_Quiet Then Debug.Print \"oterminate\";
End Sub
Private Sub Ok_Click(): Debug.Print \"okclick\";: Unload Me: End Sub";
    case.code
        .push(("Other", ModuleKind::Form, other.to_owned()));
    case.is_short = true;
    case.deeds = vec![
        deed("Txt", typed("abc")),
        deed("Txt", key(68, 0, Some('d'))),
        deed("Txt", Act::DoubleClick),
        deed(
            "Txt",
            Act::Mouse {
                what: Mouse::Down,
                button: 1,
                shift: 0,
                x: 1.0,
                y: 1.0,
            },
        ),
        deed("Cbo", Act::Open),
        deed("Cbo", Act::Choose(Some(1))),
        deed("Btn", Act::Click),
        deed("Strip", Act::Tab(1)),
        deed("Chk", Act::Click),
        deed("Txt", key(9, 0, None)),
        deed("", Act::Close),
        deed("", Act::Close),
        deed("Txt", typed("x")),
        deed("Btn", Act::Click),
        deed("", Act::Close),
        deed("", Act::Close),
    ];
    let events = "Txtchange Txtenter Txtexit Txtbefore Txtdown Txtpress Txtdouble Txtmousedown
        Cbochange Cboexit Btnclick Chkclick Stripclick Stripchange init activate deactivate
        terminate add queryclose";
    let bodies = [
        "Unload Me",
        "Me.Hide",
        "Other.Show",
        "Other.Show 1",
        "Err.Raise 5",
        "End",
        "Controls.Remove \"Dyn\"",
        "Txt.SetFocus",
        "Btn.SetFocus: Txt.Enabled = False",
        "Txt.Visible = False",
        "Txt = Txt & \"x\"",
        "MsgBox \"hi\"",
        "DoEvents",
        "Cancel = 1",
        "Cancel = 65",
        "Set x = New Entry: x.Show 0",
    ];
    let mut rows = Vec::new();
    for event in events.split_whitespace() {
        for body in bodies {
            // In Rust a form that unloads itself while it loads is shown without being seen, and
            // one that is not modal is gone in the middle of its events.
            let is_loading = ["init", "add"].contains(&event);
            if body == "Unload Me" && (is_loading || event == "Txtexit") {
                continue;
            }
            // The languages do not end calls without an end at the same depth.
            if is_loading && body.starts_with("Set x") {
                continue;
            }
            rows.push((vec![event.to_owned(), body.to_owned()], Vec::new()));
        }
    }
    let forms = small_forms();
    expect_table("trouble", &case, rows, &forms);
    expect_forms("small", &forms);
}

/// The same numbers in each run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self, end: usize) -> usize {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0x7fff_ffff;
        (self.0 >> 12) as usize % end
    }
}

/// A function of VBA that gives such numbers too.
const RANDOM: &str = "Dim Seed As Long
Function R(n)
    Seed = (Seed * 1103 + 12345) Mod 65536
    R = (Seed \\ 7) Mod n
End Function
Function T(v)
    On Error Resume Next
    T = \"?\"
    T = TypeName(v) & \":\" & v
End Function
";

const LIST_WORK: &str = "Dim Last As Long
Function Some_Text()
    Some_Text = Array(\"a\", \"ab\", \"abc\", \"b\", \"BC\", \"2\", 2, 3.5, \"\", True, Null, \"x;y\")(R(12))
End Function
Function Table(rows, columns)
    Dim i, j
    ReDim v(rows - 1, columns - 1)
    For i = 0 To rows - 1: For j = 0 To columns - 1: v(i, j) = Some_Text(): Next: Next
    Table = v
End Function
Sub Work(c, ByRef what)
    Dim n
    n = R(40): what = n
    Select Case n
        Case 0, 1, 2: c.AddItem Some_Text()
        Case 3: c.AddItem Some_Text(), R(4)
        Case 4: c.RemoveItem R(4)
        Case 5: c.Clear
        Case 6: c.List = Array(\"abc\", \"abd\", \"b\", Some_Text())
        Case 7: c.List = Table(R(4) + 1, R(3) + 1)
        Case 8: c.Column = Table(R(3) + 1, R(4) + 1)
        Case 9: c.List(R(4)) = Some_Text()
        Case 10: c.List(R(4), R(3)) = Some_Text()
        Case 11: c.Column(R(3), R(4)) = Some_Text()
        Case 12, 13: c.ListIndex = R(6) - 1
        Case 14, 15: c.Value = Some_Text()
        Case 16, 17: c.Text = Some_Text()
        Case 18, 19: c.Selected(R(4)) = R(2) = 1
        Case 20: c.TopIndex = R(5) - 1
        Case 21: c.MultiSelect = R(4)
        Case 22: c.ColumnCount = R(5) - 1
        Case 23: c.BoundColumn = R(4)
        Case 24: c.TextColumn = R(5) - 1
        Case 25: c.MatchRequired = R(2) = 1
        Case 26: c.MatchEntry = R(3)
        Case 27: c.Style = R(2) * 2
        Case 28: c.RowSource = Array(\"\", \"Data!H2:I4\", \"Data!H1:H2\", \"=Data!I3\")(R(4))
        Case 29: c.ColumnHeads = R(2) = 1
        Case 30: c.SelStart = R(4)
        Case 31: c.SelLength = R(4)
        Case 32: c.SelText = \"b\" & Some_Text()
        Case 33: c.MaxLength = R(4)
        Case 34: c.ColumnWidths = Array(\"1;2\", \";;0.25 in\", \"1 cm;0\", \"x\", \"0.00001;1e3\")(R(5))
        Case 35: c.List = Some_Text()
        Case 36: c.List = Range(\"H1:I4\").Value
        Case 37: c.ControlSource = Array(\"\", \"Data!F1\", \"Data!H2\")(R(3))
        Case 38: Range(\"F1\") = Some_Text()
        Case 39: c.ListRows = R(4): c.Locked = R(2) = 1
    End Select
End Sub
Sub Show_State(c, what)
    On Error Resume Next
    Dim s, i
    s = what & \"!\" & Err.Number & \" \" & c.ListCount & \" \" & c.ListIndex & \" \" & T(c.Value) & \" \" & T(c.Text) & \" \" & c.TopIndex & \" \" & c.ColumnCount
    s = s & \" \" & c.SelStart & \"+\" & c.SelLength & \" \" & c.SelText & \" \" & c.ColumnWidths & \" \" & c.MatchFound & \" \" & T(c.List(0)) & T(c.List(1, 1)) & T(c.Column(1)) & T(c.Column(1, 0)) & \" \"
    For i = 0 To c.ListCount - 1: s = s & IIf(c.Selected(i), 1, 0): Next
    Debug.Print s
End Sub
Sub Steps(count)
    Dim i, c, what
    On Error Resume Next
    For i = 1 To count
        Err.Clear
        Set c = Entry.Controls(Array(\"Cbo\", \"Lst\")(R(2)))
        Work c, what
        Show_State c, what
    Next
End Sub
Sub Main()
    Seed = @1
    Entry.Show 0
    Steps 30
End Sub
";

#[test]
fn random_work_with_lists() {
    let own = "Private Sub Cbo_Change(): Debug.Print \"change\"; T(Cbo.Value): End Sub
Private Sub Cbo_Click(): Debug.Print \"click\"; Cbo.ListIndex: End Sub
Private Sub Cbo_BeforeUpdate(ByVal Cancel As MSForms.ReturnBoolean): Debug.Print \"before\": End Sub
Private Sub Cbo_AfterUpdate(): Debug.Print \"after\": End Sub
Private Sub Lst_Change(): Debug.Print \"lchange\"; T(Lst.Value): End Sub
Private Sub Lst_Click(): Debug.Print \"lclick\"; Lst.ListIndex: End Sub
Private Sub Btn_Click(): Steps 3: End Sub";
    let mut case = Case::new("lists", own, format!("{RANDOM}{LIST_WORK}"));
    case.is_short = true;
    let forms = [form(
        "Entry",
        vec![
            list("Cbo", ControlKind::ComboBox, 0),
            list("Lst", ControlKind::ListBox, 1),
            button("Btn", 2),
        ],
    )];
    let mut rows = Vec::new();
    for seed in 1..=25 {
        let mut numbers = Numbers(seed);
        let mut deeds = Vec::new();
        for _ in 0..24 {
            let name = ["Cbo", "Lst"][numbers.next(2)];
            let row = numbers.next(5);
            let act = match numbers.next(12) {
                0 => Act::Focus,
                1 => Act::Choose(Some(row)),
                2 => Act::Choose(None),
                3 => Act::ChooseMany {
                    rows: (0..row).step_by(2).collect(),
                    row,
                },
                4 => typed(["", "a", "ab", "bc", "zz"][row]),
                5 | 6 => {
                    let letter = [Some('a'), Some('b'), Some('c'), Some('2'), None][row];
                    key(if letter.is_some() { 65 } else { 8 }, 0, letter)
                }
                7 => key([38, 40, 33, 34, 36][row], [0, 0, 1][numbers.next(3)], None),
                8 => key([9, 13, 46, 37, 35][row], 0, None),
                9 => Act::Open,
                _ => {
                    deeds.push(deed("Btn", Act::Click));
                    continue;
                }
            };
            deeds.push(deed(name, act));
        }
        rows.push((vec![(seed * 1_371).to_string()], deeds));
    }
    expect_table("lists", &case, rows, &forms);
    expect_forms("lists", &forms);
}

/// Without two tabs of one name, and without a MultiPage that is removed. Rust mixes up the first,
/// and leaves the pages of the second one on the form.
const PIECE_WORK: &str = "Dim Entries As Collection
Function A_Name()
    A_Name = Array(\"One\", \"Two\", \"Three\", \"Page1\", \"Tab2\", \"\", \"Bad Name\", \"Txt\")(R(8))
End Function
Function An_Index()
    If R(3) = 0 Then An_Index = A_Name() Else An_Index = R(6) - 1
End Function
Function A_Class()
    A_Class = \"Forms.\" & Array(\"Label\", \"TextBox\", \"ComboBox\", \"ListBox\", \"CheckBox\", \"OptionButton\", \"ToggleButton\", \"CommandButton\", \"Frame\", \"MultiPage\", \"TabStrip\", \"ScrollBar\", \"SpinButton\", \"Image\", \"Nothing\")(R(15)) & \".1\"
End Function
Function A_Simple()
    Do: A_Simple = A_Class(): Loop While InStr(A_Simple, \"Multi\")
End Function
Sub Work(ByRef what)
    Dim n, f, o, all, x
    Set f = Entry
    n = R(26): what = n
    Select Case n
        Case 0, 1, 2, 3: Set o = f.Controls.Add(A_Class()): what = what & o.Name
        Case 4, 5, 6: Set o = f.Controls.Add(A_Class(), A_Name(), R(2) = 1): what = what & o.Name & o.Visible
        Case 7: Set o = f.Frame.Controls.Add(A_Simple()): what = what & o.Parent.Name
        Case 8: Set o = f.Pages.Pages(An_Index()).Controls.Add(A_Simple()): what = what & o.Parent.Name
        Case 9: x = An_Index(): If TypeName(f.Controls(x)) <> \"MultiPage\" Then f.Controls.Remove x
        Case 10: f.Frame.Controls.Clear
        Case 11: Set o = f.Pages.Pages.Add(): what = what & o.Name & o.Index
        Case 12: Set o = f.Pages.Pages.Add(A_Name(), \"Caption\", R(4)): what = what & o.Name & o.Index
        Case 13: f.Pages.Pages.Remove An_Index()
        Case 14: f.Pages.Pages(An_Index()).Index = R(4)
        Case 15: f.Pages.Value = R(4)
        Case 16: Set o = f.Strip.Tabs.Add(\"M\" & Seed): what = what & o.Name & o.Index
        Case 17: Set o = f.Strip.Tabs.Add(\"N\" & Seed, \"Caption\", R(4)): what = what & o.Name & o.Index
        Case 18: f.Strip.Tabs.Remove An_Index()
        Case 19: f.Strip.Value = R(4)
        Case 20: If R(4) = 0 Then f.Strip.Tabs.Clear
        Case 21: Entries.Add f.Strip.Tabs(An_Index())
        Case 22: Entries.Add f.Controls(An_Index())
        Case 23: x = Entries.Count: what = what & Entries(R(x) + 1).Name & Entries(R(x) + 1).Index
        Case 24: x = Entries.Count: Entries(R(x) + 1).Name = A_Name()
        Case 25: Entries(R(Entries.Count) + 1).ZOrder R(3)
    End Select
End Sub
Sub Show_State(what)
    On Error Resume Next
    Dim s, c
    s = what & \"!\" & Err.Number & Err.Description & \" \" & Entry.Controls.Count & Entry.Frame.Controls.Count & Entry.Pages.Pages.Count & Entry.Strip.Tabs.Count
    s = s & \" \" & Entry.Pages.SelectedItem.Name & Entry.Strip.SelectedItem.Name & T(Entry.Pages.Value) & T(Entry.Strip.Value)
    For Each c In Entry.Pages.Pages: s = s & \" \" & c.Name & c.Index: Next
    For Each c In Entry.Strip.Tabs: s = s & \" \" & c.Name & c.Index: Next
    For Each c In Entry.Pages.Controls: s = s & \" \" & c.Name: Next
    For Each c In Entry.Controls: s = s & \" \" & c.Name & c.TabIndex: Next
    Debug.Print s
End Sub
Sub Main()
    Dim i, what
    Set Entries = New Collection
    Seed = @1
    Entry.Show 0
    On Error Resume Next
    For i = 1 To 40
        Err.Clear
        Work what
        Show_State what
    Next
End Sub
";

#[test]
fn random_work_with_controls() {
    let own =
        "Private Sub UserForm_AddControl(ByVal c As Control): Debug.Print \"add\"; c.Name: End Sub
Private Sub Frame_AddControl(ByVal c As Control): Debug.Print \"fadd\"; c.Name: End Sub
Private Sub Pages_Change(): Debug.Print \"pages\"; Pages.Value: End Sub
Private Sub Strip_Change(): Debug.Print \"strip\"; Strip.Value: End Sub
Private Sub Strip_Click(ByVal Index As Long): Debug.Print \"click\"; Index: End Sub";
    let mut case = Case::new("controls", own, format!("{RANDOM}{PIECE_WORK}"));
    case.is_short = true;
    let rows = (1..=7).map(|seed| {
        let deeds = vec![
            deed("Pages", Act::Tab(1)),
            deed("Strip", Act::Tab(1)),
            deed("Pages", Act::Tab(0)),
            deed("Strip", key(39, 0, None)),
            deed("Pages", key(39, 0, None)),
            deed("Strip", Act::Tab(3)),
        ];
        (vec![(seed * 977).to_string()], deeds)
    });
    expect_table("controls", &case, rows.collect(), &[every_kind()]);
}

/// Everything that a form tells, for work with several forms at once.
const FLOW_EVENTS: &str = "Private Sub E(what): Debug.Print Me.Caption & what: End Sub
Private Sub UserForm_Initialize(): E \" init\": End Sub
Private Sub UserForm_Activate(): E \" activate\": End Sub
Private Sub UserForm_Deactivate(): E \" deactivate\": End Sub
Private Sub UserForm_QueryClose(Cancel As Integer, CloseMode As Integer): E \" queryclose\" & CloseMode: End Sub
Private Sub UserForm_Terminate(): If Not Is_Quiet Then Debug.Print \"terminate\"
End Sub
";

#[test]
fn several_forms_at_once() {
    let entry = format!(
        "{FLOW_EVENTS}Private Sub Txt_Change(): E \" text \" & Txt: End Sub
Private Sub Txt_Exit(ByVal Cancel As MSForms.ReturnBoolean): E \" exit\": End Sub
Private Sub Btn_Click(): E \" button\": @2: E \" done\": End Sub"
    );
    let other = format!(
        "{FLOW_EVENTS}Private Sub Box_Change(): E \" box \" & Box: End Sub
Private Sub Ok_Click(): E \" ok\": Unload Me: End Sub"
    );
    let ear = "Public WithEvents Box As MSForms.TextBox
Private Sub Box_Change(): Debug.Print \"ear \" & Box.Text: End Sub
Private Sub Class_Terminate(): Debug.Print \"ear ends\": End Sub";
    let main = "Public Is_Quiet
Public Kept
Sub P(what): Debug.Print what: End Sub
Sub Main()
    Dim f, g, i, a As Ear, v(1 To 3)
    @1
    P \"main ends\" & UserForms.Count
    Is_Quiet = True
End Sub";
    let mut case = Case::new("flows", entry, main);
    case.code.push(("Other", ModuleKind::Form, other));
    case.code.push(("Ear", ModuleKind::Class, ear.to_owned()));
    case.is_short = true;
    case.deeds = vec![
        deed("Txt", typed("abc")),
        pause(),
        deed("Btn", Act::Click),
        pause(),
        deed("Cbo", Act::Choose(Some(1))),
        deed("Btn", Act::Click),
        deed("Ok", Act::Click),
        deed("@1", Act::Close),
        pause(),
        deed("@2", Act::Click),
        deed("#77", Act::Click),
        deed("Txt", typed("d")),
        deed("", Act::Close),
        deed("Btn", Act::Click),
        deed("", Act::Close),
        deed("", Act::Close),
    ];
    let mains = [
        "Load Entry: P UserForms.Count: Entry.Show: P Entry.Txt: Unload Entry: P UserForms.Count",
        "Set f = New Entry: f.Caption = \"mine\": f.Show: P f.Txt: Entry.Show: P UserForms.Count: Set f = Nothing: P UserForms.Count",
        "Set f = UserForms.Add(\"Entry\"): P f.Name: f.Show 0: P UserForms.Item(0).Caption: P UserForms.Count: Unload f: P UserForms.Count",
        "UserForms.Add \"Nope\"",
        "P UserForms.Item(3).Name",
        "Other.Show: Entry.Show 0: For i = 1 To 8: DoEvents: Next: P Entry.Txt: P Entry.Visible & Other.Visible",
        "Entry.Show 0: Other.Show 1: P \"between\"",
        "Entry.Show 1: Other.Show 0: Entry.Show 1",
        "Entry.Show: Entry.Show: P Entry.Txt: Entry.Show",
        "Entry.Show 0: Entry.Show 0: Entry.Show 1",
        "Entry.Show 0: End",
        "Load Other: Load Other: Unload Other: Unload Other: Unload Nothing",
        "Unload 5",
        "Load Range(\"H1\")",
        "Set a = New Ear: Load Entry: Set a.Box = Entry.Txt: Entry.Txt = \"q\": Entry.Show: Set a = Nothing: Entry.Txt = \"r\"",
        "Set a = New Ear: Set a.Box = Entry.Txt: Set Kept = a: Entry.Show 0",
        "Entry.Cbo.RowSource = \"Data!H2:I4\": Entry.Show 0: Range(\"H2\") = \"Plums\": Other.Show 0: P Entry.Cbo.List(0)",
        "Entry.Txt.ControlSource = \"Data!F1\": Range(\"F1\") = 5: P Entry.Txt: Entry.Txt = \"12\": P Range(\"F1\").Value: Entry.Show: P Range(\"F1\").Value",
        "Entry.Cbo.ControlSource = \"Data!H1:Z\": P Entry.Cbo.ControlSource: Entry.Show",
        "P TypeName(Entry) & TypeName(Entry.Txt) & (TypeOf Entry Is Entry) & (TypeOf Entry.Txt Is MSForms.TextBox) & (TypeOf Entry.Txt Is MSForms.Label) & (TypeOf Entry Is Object) & (Entry Is Entry) & (Entry.Txt Is Entry.Controls(0)) & (Entry.Txt Is Entry.Btn) & (Entry Is Other)",
        "Load Other: Load Entry: For Each f In UserForms: P f.Name: For Each g In f.Controls: P g.Name & TypeName(g): Next: Next",
        "Set f = New Entry: f.Show 0: Set f = Nothing: P UserForms.Count: Unload UserForms.Item(0): P UserForms.Count",
        "For i = 1 To 3: Set v(i) = New Entry: v(i).Caption = i: v(i).Show 0: Next: Unload v(2): P UserForms.Count: For Each f In UserForms: P f.Caption: Next",
        "On Error Resume Next: Entry.Show 0: Other.Show 1: P Err.Number: Err.Clear: Entry.Show 1: P Err.Number",
        "Set Kept = Entry: Entry.Show: P Kept.Txt & Kept.Visible: Kept.Txt = \"new\": Kept.Show: P (Kept Is Entry)",
        "Set f = Entry.Txt: Unload Entry: P f.Text: f.Text = \"late\": P f.Text: P f.Parent.Name",
        "With Entry: .Caption = \"with\": .Txt = \"w\": .Show: P .Txt: End With: Unload Entry",
    ];
    let bodies = [
        "Me.Hide",
        "Unload Me",
        "Other.Show",
        "Other.Show 1",
        "Err.Raise 5",
        "End",
        "DoEvents: Me.Hide",
        "Range(\"H2\") = Txt: Me.Hide",
    ];
    let mut rows = Vec::new();
    for main in mains {
        for body in bodies {
            let is_used = main.contains("Show");
            if is_used || body == "Me.Hide" {
                rows.push((vec![main.to_owned(), body.to_owned()], Vec::new()));
            }
        }
    }
    let forms = small_forms();
    expect_table("flows", &case, rows, &forms);
}
