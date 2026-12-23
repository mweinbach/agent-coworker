//! Fixtures for `blood/vba_projects`, see [`super`].

use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use serde_json::{Value, json};

use super::{expect, expect_json};
use crate::sheets::vba::designer::*;
use crate::sheets::vba::sample::project_bytes_and_forms;
use crate::sheets::vba::{
    CodeChange, Lock, ModuleKind, Owner, change_code, new_project, parse_project, read_lock,
};
use crate::vba::pack::{pack, unpack};
use crate::vba::tests::{add_project, entries, signed_properties, with_form};
use crate::vba::{Storage, extract_project, has_project, is_signed};

const AREA: &str = "vba_projects";

fn hash(bytes: &[u8]) -> String {
    crate::sha256_hex(bytes)[..12].to_owned()
}

/// The value, or the error as `{"error": …}`.
fn outcome<T: Into<Value>>(made: Result<T, String>) -> Value {
    made.map_or_else(|e| json!({ "error": e }), Into::into)
}

/// The same numbers in each run, also in the Blood tests.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) & 0x7fff_ffff;
        self.0 >> 12
    }
}

/// Bytes that repeat themselves more or less, which is up to `letters`.
fn noise(seed: u64, count: usize, letters: u64) -> Vec<u8> {
    let mut numbers = Numbers(seed);
    let bytes = (0..count).map(|_| (numbers.next() % letters) as u8);
    bytes.collect()
}

fn unpacked(bytes: &[u8]) -> Value {
    outcome(unpack(bytes, &mut 100_000).map(|b| json!([b.len(), hash(&b)])))
}

/// `[count, value]` for values that repeat, each for one place in a file.
#[derive(Default)]
struct Runs(Vec<(usize, Value)>);

impl Runs {
    fn push(&mut self, value: Value) {
        match self.0.last_mut() {
            Some((count, last)) if *last == value => *count += 1,
            _ => self.0.push((1, value)),
        }
    }
}

#[test]
fn packed_containers() {
    let mut made = Vec::new();
    for (seed, count, letters) in [
        (1, 0, 1),
        (1, 1, 1),
        (1, 3, 1),
        (1, 4, 1),
        (1, 4095, 1),
        (1, 4096, 1),
        (1, 4097, 1),
        (1, 9000, 1),
        (2, 5000, 2),
        (3, 5000, 4),
        (4, 9000, 20),
        (5, 4096, 256),
        (6, 4095, 256),
        (7, 8200, 256),
        (8, 65_000, 3),
    ] {
        let packed = pack(&noise(seed, count, letters));
        made.push(json!([seed, count, letters, packed.len(), hash(&packed)]));
    }
    // A chunk with copies, one that holds its bytes as they are, and an end.
    let source = pack(&[noise(9, 4096, 256), noise(10, 300, 3)].concat());
    let start = source.len() - 200;
    let short = [&[1], &source[start..]].concat();
    let whole = pack(&noise(11, 500, 3));
    let mut damaged = Runs::default();
    for i in 0..whole.len() {
        for change in [0xff, 1, 0x80] {
            let mut bytes = whole.clone();
            bytes[i] ^= change;
            damaged.push(unpacked(&bytes));
        }
    }
    let mut cut = Runs::default();
    for end in 0..=source.len() {
        cut.push(unpacked(&source[..end]));
    }
    let made = json!({
        "packed": made, "damaged": damaged.0, "cut": cut.0, "short": unpacked(&short),
    });
    expect(AREA, "packs.json", made.to_string());
}

fn color(color: OleColor) -> String {
    format!("{:08x}", color.to_ole())
}

fn point(number: f32) -> String {
    format!("{:08x}", (number + 0.0).to_bits())
}

fn letter(letter: Option<char>) -> u32 {
    letter.map_or(0, |c| c as u32)
}

fn look_text(look: &Look) -> String {
    let (font, picture) = (&look.font, &look.picture);
    let picture = picture.as_ref().map_or("-".to_owned(), |p| {
        format!("{:?}:{}", p.format, hash(&p.bytes))
    });
    format!(
        "{} {} {} {} {} {} {} {picture} [{}] {} {} {} {} {} {}",
        color(look.back_color),
        color(look.fore_color),
        color(look.border_color),
        look.has_border,
        look.special_effect.number(),
        look.is_opaque,
        look.mouse_pointer,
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
        t.selected.map_or(-1, |n| n as i64),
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

fn control_lines(control: &Control, depth: usize, out: &mut Vec<String>) {
    let c = control;
    let head = format!(
        "{}{} [{}] [{}] {} {} {} {} {} {} {} {} {} [{}] [{}] [{}]",
        "  ".repeat(depth),
        c.kind.type_name(),
        c.name,
        c.tag,
        point(c.left),
        point(c.top),
        point(c.width),
        point(c.height),
        c.tab_index,
        c.is_tab_stop,
        c.is_visible,
        c.is_enabled,
        c.is_locked,
        c.control_tip,
        c.control_source,
        c.row_source,
    );
    let rest = format!(
        "[{}] {} [{}] {} {} {} {}",
        c.caption,
        letter(c.accelerator),
        c.value,
        c.text_align.number(),
        c.word_wrap,
        c.auto_size,
        c.picture_position.number(),
    );
    let (look, kind) = (look_text(&c.look), kind_text(&c.kind));
    out.push(format!("{head} / {rest} / {look} / {kind}"));
    for child in &c.children {
        control_lines(child, depth + 1, out);
    }
}

/// All that is known of a form. `interop_tests.blood` writes the same.
fn form_lines(form: &Form) -> Vec<String> {
    if let Some(error) = &form.error {
        return vec![format!("[{}] [{}] {error}", form.name, form.caption)];
    }
    let mut out = vec![format!(
        "[{}] [{}] [{}] {} {} {} {} {} {} {} {} / {} / {}",
        form.name,
        form.caption,
        form.tag,
        point(form.width),
        point(form.height),
        point(form.left),
        point(form.top),
        form.start_up_position.number(),
        form.is_modal,
        form.is_enabled,
        form.is_right_to_left,
        look_text(&form.look),
        surface_text(&form.surface),
    )];
    for control in &form.controls {
        control_lines(control, 1, &mut out);
    }
    out
}

/// A control with nothing as it usually is, as far as every kind has it.
fn filled(name: &str, kind: ControlKind) -> Control {
    let mut c = Control::new(name, kind);
    (c.left, c.top, c.width, c.height) = (18.0, 36.0, 180.0, 54.0);
    c.tag = "für später".into();
    c.tab_index = 3;
    (c.is_tab_stop, c.is_visible, c.is_enabled) = (false, false, false);
    c.control_tip = "Tipp: 地球".into();
    c.look.back_color = OleColor::Rgb([1, 2, 3]);
    c.look.mouse_pointer = 2;
    c
}

fn drawn(mut c: Control) -> Control {
    c.look.fore_color = OleColor::Rgb([250, 0, 128]);
    c.look.font = Font {
        name: "Segoe UI".into(),
        size: 11.25,
        weight: 700,
        is_italic: true,
        is_underlined: true,
        is_struck: true,
        char_set: 0,
    };
    c.text_align = TextAlign::Right;
    c.caption = "Straße & Ort".into();
    c.value = "Zeile 1\r\nZeile 2 – 地球 🌍".into();
    c.accelerator = Some('ß');
    c.look.has_border = true;
    c.look.border_color = OleColor::System(13);
    c.look.special_effect = SpecialEffect::Etched;
    c.look.picture = Some(Picture::new(b"\x89PNG and more"));
    c.picture_position = PicturePosition::RightBottom;
    c
}

fn surface() -> Surface {
    Surface {
        scroll_bars: ScrollBars::Vertical,
        keep_scroll_bars: ScrollBars::Horizontal,
        is_scroll_bar_left: true,
        scroll_width: 360.0,
        scroll_height: 720.0,
        scroll_left: 18.0,
        scroll_top: 90.0,
        zoom: 150,
        is_tab_kept_inside: true,
        picture_fit: PictureFit {
            align: PictureAlign::BottomRight,
            size_mode: PictureSizeMode::Zoom,
            is_tiled: true,
        },
    }
}

fn tab_look() -> TabLook {
    TabLook {
        selected: Some(1),
        side: TabSide::Left,
        style: TabStyle::Buttons,
        is_multi_row: true,
        tab_width: 54.0,
        tab_height: 18.0,
        shows_tips: false,
    }
}

/// One control of each kind that has no others inside.
fn leaves() -> Vec<Control> {
    let text = TextBox {
        is_multi_line: true,
        password_char: Some('*'),
        max_length: 70_000,
        scroll_bars: ScrollBars::Both,
        enter_makes_line: true,
        recalls_selection: true,
        tab_types_tab: true,
        auto_tab: true,
        hide_selection: false,
        integral_height: false,
    };
    let list = List {
        is_drop_down_list: false,
        match_required: true,
        recalls_selection: true,
        max_length: 12,
        list_style: ListStyle::Option,
        match_entry: MatchEntry::FirstLetter,
        column_count: -1,
        column_widths: vec![Some(36.0), None, Some(0.0)],
        bound_column: 2,
        text_column: 3,
        list_rows: 20,
        list_width: 270.0,
        column_heads: true,
        multi_select: MultiSelect::Extended,
        show_drop_button: ShowDropButton::Always,
        integral_height: false,
    };
    let drop_down = List {
        is_drop_down_list: true,
        ..List::default()
    };
    let choice = Choice {
        group_name: "Größe".into(),
        is_triple_state: true,
        is_caption_left: true,
    };
    let button = CommandButton {
        is_default: true,
        is_cancel: true,
        take_focus_on_click: false,
    };
    let bar = Range {
        min: 100,
        max: -5,
        value: 50,
        small_change: 2,
        large_change: 10,
        orientation: Orientation::Horizontal,
        delay: 75,
        is_thumb_proportional: false,
    };
    let mut tabs = vec![Tab::new("Tab1"), Tab::new("Tab2"), Tab::new("Tab3")];
    tabs[0].caption = "地球".into();
    tabs[1].control_tip = "Second".into();
    tabs[2].accelerator = Some('3');
    tabs[2].is_visible = false;
    let strip = TabStrip {
        tabs,
        look: tab_look(),
    };
    let class = "{8E27C92B-1264-101C-8A2F-040224009C02}";
    vec![
        drawn(filled("Label1", ControlKind::Label)),
        drawn(filled("TextBox1", ControlKind::TextBox(text))),
        drawn(filled("ComboBox1", ControlKind::ComboBox(list.clone()))),
        filled("ComboBox2", ControlKind::ComboBox(drop_down)),
        filled("ListBox1", ControlKind::ListBox(list)),
        drawn(filled("CheckBox1", ControlKind::CheckBox(choice.clone()))),
        Control::new("OptionButton1", ControlKind::OptionButton(choice.clone())),
        filled("ToggleButton1", ControlKind::ToggleButton(choice)),
        drawn(filled("Button1", ControlKind::CommandButton(button))),
        filled("ScrollBar1", ControlKind::ScrollBar(bar.clone())),
        filled("SpinButton1", ControlKind::SpinButton(bar)),
        drawn(filled("Image1", ControlKind::Image(surface().picture_fit))),
        drawn(filled("TabStrip1", ControlKind::TabStrip(strip))),
        filled("Calendar1", ControlKind::Unknown(class.into())),
        drawn(filled("RefEdit1", ControlKind::Unknown(REF_EDIT.into()))),
    ]
}

fn page(name: &str, children: Vec<Control>) -> Control {
    let kind = Page {
        surface: surface(),
        transition_effect: 4,
        transition_period: 250,
    };
    let mut page = drawn(filled(name, ControlKind::Page(kind)));
    page.children = children;
    page
}

fn forms() -> Vec<Form> {
    let mut frame = drawn(filled("Frame1", ControlKind::Frame(surface())));
    frame.children = leaves();
    let pages = MultiPage {
        tabs: tab_look(),
        surface: Surface::default(),
    };
    let mut pages = drawn(filled("MultiPage1", ControlKind::MultiPage(pages)));
    pages.children = vec![page("Page1", vec![frame]), page("Page2", Vec::new())];
    let mut full = Form::new("Entry");
    full.caption = "Eingabe \"Größe\"".into();
    full.tag = "It's 1 = 1".into();
    (full.width, full.height) = (360.0, 270.0);
    (full.left, full.top) = (-10.0, 12.5);
    full.start_up_position = StartUpPosition::Manual;
    (full.is_modal, full.is_enabled, full.is_right_to_left) = (false, false, true);
    full.look = drawn(filled("", ControlKind::Frame(surface()))).look;
    full.surface = surface();
    full.controls = leaves();
    full.controls.push(pages);

    let mut plain = Form::new("Plain");
    plain.controls = [
        ControlKind::Label,
        ControlKind::TextBox(TextBox::default()),
        ControlKind::ComboBox(List::default()),
        ControlKind::ListBox(List::default()),
        ControlKind::CheckBox(Choice::default()),
        ControlKind::OptionButton(Choice::default()),
        ControlKind::ToggleButton(Choice::default()),
        ControlKind::CommandButton(CommandButton::default()),
        ControlKind::ScrollBar(Range::scroll_bar()),
        ControlKind::SpinButton(Range::spin_button()),
        ControlKind::Image(PictureFit::default()),
        ControlKind::TabStrip(TabStrip::default()),
        ControlKind::Frame(Surface::default()),
        ControlKind::MultiPage(MultiPage::default()),
    ]
    .map(|kind| Control::new("A", kind))
    .to_vec();
    vec![full, plain]
}

const CODE: &str = "Option Explicit\nPrivate count As Long\n\nSub Hello()\nAttribute Hello.VB_ProcData.VB_Invoke_Func = \"q\\n14\"\n    MsgBox \"Größe\"\nEnd Sub\n";

fn with_forms() -> Vec<u8> {
    project_with(&forms())
}

/// The same after the forms were read and saved. A size is in the text next to a form too, where it is rounded.
fn forms_saved_again() -> Vec<u8> {
    project_with(&read_forms(&with_forms()).unwrap())
}

fn project_with(forms: &[Form]) -> Vec<u8> {
    let modules = [
        ("ThisWorkbook", ModuleKind::Document, "' opens"),
        ("Module1", ModuleKind::Standard, CODE),
        (
            "Class1",
            ModuleKind::Class,
            "Attribute VB_Exposed = False\nPublic Item As Long\nAttribute Item.VB_UserMemId = 0",
        ),
        ("Entry", ModuleKind::Form, "Sub A()\nEnd Sub"),
        ("Plain", ModuleKind::Form, ""),
    ];
    project_bytes_and_forms(&modules, forms).unwrap()
}

/// All that is in a file: paths, class ids, state bits, and hashes.
fn tree(bytes: &[u8]) -> Value {
    let lines = entries(bytes, "/")
        .into_iter()
        .map(|(path, id, bits, data)| {
            let data = data.map_or("storage".to_owned(), |data| {
                format!("{} {}", data.len(), hash(&data))
            });
            format!("{path} {id} {bits} {data}")
        });
    let mut lines: Vec<String> = lines.collect();
    lines.sort();
    json!(lines)
}

fn lock_word(lock: &Lock) -> &'static str {
    match lock {
        Lock::Open => "open",
        Lock::Password(_) => "password",
        Lock::Sealed => "sealed",
    }
}

fn project_of(bytes: &[u8]) -> Value {
    let read = || -> Result<Value, String> {
        let Some(project) = parse_project(bytes)? else {
            return Ok(Value::Null);
        };
        let modules: Vec<Value> = project
            .modules
            .iter()
            .map(|m| {
                json!([
                    m.name,
                    m.kind.label(),
                    m.source,
                    m.is_predeclared,
                    m.default_member,
                    m.enumerator
                ])
            })
            .collect();
        let lock = read_lock(bytes)?;
        Ok(json!([
            project.name,
            project.constants,
            lock_word(&lock),
            modules
        ]))
    };
    outcome(read())
}

fn fixture(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/");
    std::fs::read(format!("{folder}{name}")).unwrap()
}

/// A project as Office leaves it: a password, compiled code before the text, and leftovers.
fn office_project() -> Vec<u8> {
    let owners = [
        ("ThisWorkbook", Owner::Workbook),
        ("Größe", Owner::Worksheet),
    ];
    let new = new_project(&owners).unwrap();
    let mut storage = Storage::read(&new).unwrap().unwrap();
    let id = "{917DED54-440B-4FD1-A5C1-74ACF261E600}";
    let lock = crate::vba::lock::protection(id, 1, Some("Straße"), true);
    let list = format!(
        "ID=\"{id}\"\r\nDocument=ThisWorkbook/&H00000000\r\nDocument=Gr\u{f6}\u{df}e/&H00000000\r\nName=\"VBAProject\"\r\n{lock}\r\n[Host Extender Info]\r\n\r\n[Workspace]\r\nThisWorkbook=0, 0, 0, 0, C \r\nGr\u{f6}\u{df}e=1, 2, 3, 4, Z\r\n"
    );
    storage.set(
        "PROJECT",
        encoding_rs::WINDOWS_1252.encode(&list).0.to_vec(),
    );
    storage.set("VBA/__SRP_0", vec![1, 2, 3]);
    storage.set("other", b"kept".to_vec());
    storage.write().unwrap()
}

fn put(bytes: &[u8], path: &str, data: &[u8]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes.to_vec())).unwrap();
    file.create_stream(path).unwrap().write_all(data).unwrap();
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// Folders in a file have the time when they were made, so only the content has to be the same.
fn expect_file(name: &str, made: Vec<u8>) {
    let path = format!(
        "{}/tests/fixtures/interop/{AREA}/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    if std::fs::read(path).is_ok_and(|kept| tree(&kept) == tree(&made)) {
        return;
    }
    expect(AREA, name, made);
}

#[test]
fn projects() {
    let forms = with_forms();
    expect_file("forms.bin", forms.clone());
    expect_json(AREA, "forms-again.json", &tree(&forms_saved_again()));
    expect_file("form-in-folder.bin", with_form());
    let empty = put(&forms, "/VBA/dir", b"");
    let mut deep = cfb::CompoundFile::open(Cursor::new(with_form())).unwrap();
    let mut path = String::new();
    for _ in 0..40 {
        path.push_str("/deeper");
        deep.create_storage(&path).unwrap();
    }
    deep.flush().unwrap();
    expect_file("deep.bin", deep.into_inner().into_inner());
    expect_file("no-directory.bin", empty);
    let mut signed = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    signed
        .create_stream("/\u{5}DocumentSummaryInformation")
        .unwrap()
        .write_all(&signed_properties())
        .unwrap();
    let signed = add_project(&signed.into_inner().into_inner(), "/Macros", &with_form());
    expect_file("signed.bin", signed);

    let own = [
        "forms",
        "form-in-folder",
        "deep",
        "no-directory",
        "signed",
        "office",
    ];
    let own = own.map(|name| format!("interop/{AREA}/{name}.bin"));
    let real = [
        "macros.doc",
        "macros.xls",
        "workbook.xls",
        "deck.ppt",
        "macros.xlsb",
    ];
    let names = own.into_iter().chain(real.map(String::from));
    let made: Vec<Value> = names
        .map(|name| {
            let bytes = fixture(&name);
            let part = extract_project(&bytes);
            let part = part.map(|p| p.map_or(Value::Null, |p| tree(&p)));
            let forms = read_forms(&bytes);
            let forms = forms.map(|f| f.iter().flat_map(form_lines).collect::<Vec<_>>());
            json!([
                name,
                has_project(&bytes),
                is_signed(&bytes),
                outcome(part),
                project_of(&bytes),
                outcome(forms)
            ])
        })
        .collect();
    expect_json(AREA, "projects.json", &made);
}

/// The id of a new project is another one each time, so this is only written when it is missing.
fn office_file() -> Vec<u8> {
    let name = "interop/vba_projects/office.bin";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() && !path.join(name).exists() {
        expect(AREA, "office.bin", office_project());
    }
    fixture(name)
}

#[test]
fn the_project_of_office() {
    let modules = parse_project(&office_file()).unwrap().unwrap().modules;
    assert_eq!(modules.len(), 2);
}

fn changes() -> Vec<(&'static str, Option<&'static str>, Value)> {
    let set = |code: &str| json!([{"action": "set", "module": "Module1", "code": code}]);
    let on = "forms";
    let mut all = vec![
        (
            on,
            None,
            set(CODE
                .replace(
                    "Attribute Hello.VB_ProcData.VB_Invoke_Func = \"q\\n14\"\n",
                    "",
                )
                .as_str()),
        ),
        (
            on,
            None,
            set("Sub Hello()\nEnd Sub\n\nSub Other()\nEnd Sub"),
        ),
        (on, None, set("Sub hello()\r\nEnd Sub\r\n")),
        (on, None, set("")),
        (on, None, set("Attribute VB_Name = \"X\"\nSub A()\nEnd Sub")),
        (on, None, set("' 地球")),
        (on, None, set(&"x".repeat(1024))),
        (on, None, set(&"x".repeat(1023))),
        (on, None, set(&"\n".repeat(65_534))),
        (on, None, set("a\0b")),
        (on, None, set("\u{feff}Sub A()\nEnd Sub")),
        (on, None, json!([])),
        (
            on,
            None,
            json!([{"action": "set", "module": "None", "code": ""}]),
        ),
        (
            on,
            None,
            json!([{"action": "replace", "module": "module1", "find": "Größe", "replace": "Klein"}]),
        ),
        (
            on,
            None,
            json!([{"action": "replace", "module": "Module1", "find": "Sub", "replace": "x"}]),
        ),
        (
            on,
            None,
            json!([{"action": "replace", "module": "Module1", "find": "gone", "replace": "x"}]),
        ),
        (
            on,
            None,
            json!([{"action": "replace", "module": "Module1", "find": "", "replace": "x"}]),
        ),
        (
            on,
            None,
            json!([{"action": "replace", "module": "Module1", "find": "Long\n\nSub", "replace": "Long\nSub"}]),
        ),
        (
            on,
            None,
            json!([{"action": "rename", "module": "Class1", "name": "Straße"}]),
        ),
        (
            on,
            None,
            json!([{"action": "rename", "module": "Class1", "name": "module1"}]),
        ),
        (
            on,
            None,
            json!([{"action": "rename", "module": "Class1", "name": "class1"}]),
        ),
        (
            on,
            None,
            json!([{"action": "rename", "module": "Entry", "name": "Other"}]),
        ),
        (
            on,
            None,
            json!([{"action": "rename", "module": "ThisWorkbook", "name": "Other"}]),
        ),
        (on, None, json!([{"action": "remove", "module": "Entry"}])),
        (
            on,
            None,
            json!([{"action": "remove", "module": "Class1"}, {"action": "add", "name": "Class1", "kind": "class", "code": "Public A"}]),
        ),
        (
            on,
            None,
            json!([{"action": "remove", "module": "ThisWorkbook"}]),
        ),
        (
            on,
            None,
            json!([{"action": "add", "name": "A", "code": "Sub A()\nEnd Sub"}, {"action": "set", "module": "A", "code": "Sub B()\nEnd Sub"}]),
        ),
        (
            on,
            None,
            json!([{"action": "add", "name": "B", "kind": "form"}]),
        ),
        (
            on,
            None,
            json!([{"action": "add", "name": "B", "kind": "document"}]),
        ),
        ("office", None, json!([{"action": "add", "name": "A"}])),
        (
            "office",
            Some("strasse"),
            json!([{"action": "add", "name": "A"}]),
        ),
        (
            "office",
            Some("Straße"),
            json!([{"action": "add", "name": "A", "code": "Sub A()\nEnd Sub"}]),
        ),
        (
            "office",
            Some("Straße"),
            json!([{"action": "set", "module": "Größe", "code": "Sub A()\nEnd Sub"}]),
        ),
        (
            "form-in-folder",
            None,
            json!([{"action": "set", "module": "UserForm1", "code": "' new"}]),
        ),
        (
            "form-in-folder",
            None,
            json!([{"action": "remove", "module": "UserForm1"}]),
        ),
        (
            "no-directory",
            None,
            json!([{"action": "remove", "module": "UserForm1"}]),
        ),
    ];
    for name in [
        "",
        "1a",
        "a b",
        "a-b",
        "_a",
        "Sub",
        "sub",
        "Me",
        "VBA",
        "dir",
        "Straße",
        "地球",
        "ａ",
        "a.b",
        "a/b",
        "abcdefghijklmnopqrstuvwxyzabcde",
        "abcdefghijklmnopqrstuvwxyzabcdef",
        "Entry",
        "VBAProject",
        "Con",
    ] {
        all.push((on, None, json!([{"action": "add", "name": name}])));
    }
    all
}

#[test]
fn changed_projects() {
    let made: Vec<Value> = changes()
        .into_iter()
        .map(|(name, password, changes)| {
            let bytes = fixture(&format!("interop/{AREA}/{name}.bin"));
            let list: Vec<CodeChange> = serde_json::from_value(changes.clone()).unwrap();
            let done: Vec<String> = list.iter().map(CodeChange::done).collect();
            let after = change_code(&bytes, &list, password);
            let after = after
                .map(|new| new.map_or(Value::Null, |new| json!([tree(&new), project_of(&new)])));
            json!([name, password, changes, done, outcome(after)])
        })
        .collect();
    expect(AREA, "changes.json", json!(made).to_string());
}

#[test]
fn changes_as_json() {
    let texts = [
        r#"{"action":"set","module":"A","code":"B"}"#,
        r#"{"module":"A","code":"B","action":"set"}"#,
        r#"{"action":"replace","module":"A","find":"B","replace":"C"}"#,
        r#"{"action":"add","name":"A"}"#,
        r#"{"action":"add","name":"A","kind":"class","code":"C"}"#,
        r#"{"action":"add","name":"A","kind":"form"}"#,
        r#"{"action":"add","name":"A","kind":"document"}"#,
        r#"{"action":"add","name":"A","kind":"standard"}"#,
        r#"{"action":"rename","module":"A","name":"B"}"#,
        r#"{"action":"remove","module":"A"}"#,
        r#"{}"#,
        r#"[]"#,
        r#"["remove","A"]"#,
        r#""remove""#,
        r#"null"#,
        r#"{"action":"run"}"#,
        r#"{"action":1}"#,
        r#"{"action":null}"#,
        r#"{"action":"Set","module":"A","code":"B"}"#,
        r#"{"action":"set","module":"A"}"#,
        r#"{"action":"set","code":"A"}"#,
        r#"{"action":"set","module":1,"code":"B"}"#,
        r#"{"action":"set","module":null,"code":"B"}"#,
        r#"{"action":"set","module":"A","code":["B"]}"#,
        r#"{"action":"remove","module":"A","code":"B"}"#,
        r#"{"action":"remove","module":"A","module":"B"}"#,
        r#"{"action":"add","name":"A","kind":"Class"}"#,
        r#"{"action":"add","name":"A","kind":null}"#,
        r#"{"action":"add","name":"A","code":null}"#,
        r#"{"action":"add","kind":"class"}"#,
        r#"{"action":"remove","module":"A","action":"remove"}"#,
        r#"{"action":"remove","module":{}}"#,
        r#"{"action":"remove","module":true}"#,
        r#"{"action":"remove","module":1.5}"#,
        r#"{"action":"remove","module":-1}"#,
    ];
    let made: Vec<Value> = texts
        .iter()
        .map(|text| {
            let read = serde_json::from_str::<CodeChange>(text);
            let read = read.map(|c| format!("{c:?}")).map_err(|e| e.to_string());
            json!([text, outcome(read)])
        })
        .collect();
    expect_json(AREA, "change-json.json", &made);
}

/// A small form with all kinds of parts, to be damaged at each byte.
fn small_forms() -> Vec<u8> {
    let mut all = forms();
    all.truncate(1);
    let modules = [("Entry", ModuleKind::Form, "Sub A()\nEnd Sub")];
    project_bytes_and_forms(&modules, &all).unwrap()
}

const CHANGES: [u8; 3] = [0xff, 1, 0x80];

/// What is left of a project after one byte of a stream changed. Several of them make one hash.
fn damaged(bytes: &[u8], paths: &[&str], is_packed: bool, read: impl Fn(&[u8]) -> String) -> Value {
    let whole = Storage::read(bytes).unwrap().unwrap();
    let mut made = Vec::new();
    for path in paths {
        let stored = whole.stream(path).unwrap();
        let source = if is_packed {
            unpack(stored, &mut 100_000).unwrap()
        } else {
            stored.to_vec()
        };
        let mut hashes = String::new();
        for (part, start) in (0..source.len()).step_by(4).enumerate() {
            let mut all = String::new();
            for i in start..source.len().min(start + 4) {
                for change in CHANGES {
                    let mut data = source.clone();
                    data[i] ^= change;
                    let data = if is_packed { pack(&data) } else { data };
                    let mut storage = whole.clone();
                    storage.set(path, data);
                    all.push_str(&read(&storage.write().unwrap()));
                    all.push('\n');
                }
            }
            let _ = write!(
                hashes,
                "{}{}",
                if part > 0 { " " } else { "" },
                &hash(all.as_bytes())[..6]
            );
        }
        made.push(json!([path, hashes]));
    }
    json!(made)
}

#[test]
fn damaged_projects() {
    let forms = small_forms();
    expect_file("small-forms.bin", forms.clone());
    let read = |bytes: &[u8]| project_of(bytes).to_string();
    let office = office_file();
    let left = |bytes: &[u8]| match read_forms(bytes) {
        Ok(forms) => forms
            .iter()
            .flat_map(form_lines)
            .collect::<Vec<_>>()
            .join("\n"),
        Err(e) => e,
    };
    let paths = [
        "Entry/f",
        "Entry/o",
        "Entry/i16/f",
        "Entry/i16/o",
        "Entry/i16/x",
        "Entry/i16/i02/f",
        "Entry/\u{3}VBFrame",
    ];
    let made = json!({
        "directory": damaged(&office, &["VBA/dir"], true, read),
        "listing": damaged(&office, &["PROJECT", "VBA/ThisWorkbook"], false, read),
        "forms": damaged(&forms, &paths, false, left),
    });
    expect_json(AREA, "damaged.json", &made);
}

fn made_by_blood(name: &str) -> Vec<u8> {
    fixture(&format!("interop/{AREA}/made-by-blood/{name}"))
}

/// `interop_tests.blood` makes these files.
#[test]
fn projects_made_by_blood() {
    // It read the forms and saved them again.
    let bytes = made_by_blood("forms.bin");
    assert_eq!(
        read_forms(&bytes).unwrap(),
        read_forms(&with_forms()).unwrap()
    );
    assert_eq!(tree(&bytes), tree(&forms_saved_again()));

    // A new project is the same but for its id, and what is scrambled with it.
    let owners = [
        ("ThisWorkbook", Owner::Workbook),
        ("Größe", Owner::Worksheet),
        ("Chart1", Owner::Chart),
    ];
    let own = Storage::read(&new_project(&owners).unwrap())
        .unwrap()
        .unwrap();
    let new = made_by_blood("new.bin");
    assert_eq!(project_of(&new), project_of(&own.write().unwrap()));
    let storage = Storage::read(&new).unwrap().unwrap();
    for path in [
        "VBA/dir",
        "VBA/ThisWorkbook",
        "VBA/Größe",
        "VBA/_VBA_PROJECT",
        "PROJECTwm",
    ] {
        assert_eq!(storage.stream(path), own.stream(path), "{path}");
    }
    let lines = |storage: &Storage| -> Vec<String> {
        let list = String::from_utf8_lossy(storage.stream("PROJECT").unwrap()).into_owned();
        let changes = ["ID=", "CMG=", "DPB=", "GC="];
        let same = list.lines().map(|line| {
            let known = changes.iter().find(|key| line.starts_with(*key));
            known.map_or(line, |key| key).to_owned()
        });
        same.collect()
    };
    assert_eq!(lines(&storage), lines(&own));

    // The code can be changed here again.
    let changed = made_by_blood("changed.bin");
    let list = [CodeChange::Add {
        name: "Again".into(),
        kind: ModuleKind::Class,
        code: "Public A".into(),
    }];
    let after = change_code(&changed, &list, Some("Straße"))
        .unwrap()
        .unwrap();
    let modules = parse_project(&after).unwrap().unwrap().modules;
    let names: Vec<&str> = modules.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["ThisWorkbook", "Größe", "Extra", "Again"]);
}
