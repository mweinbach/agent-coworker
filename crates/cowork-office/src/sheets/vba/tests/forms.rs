//! Forms are written and read again, and read from the bytes that the format's description shows.

use std::io::{Cursor, Write as _};

use crate::sheets::vba::ModuleKind;
use crate::sheets::vba::designer::*;
use crate::sheets::vba::sample::{project_bytes, project_bytes_and_forms, with_macros_and_forms};

const MODULES: [(&str, ModuleKind, &str); 1] = [("Entry", ModuleKind::Form, "Sub A()\nEnd Sub")];

/// Writes a form and reads it again.
fn round_trip(form: &Form) -> Form {
    let bytes = project_bytes_and_forms(&MODULES, std::slice::from_ref(form)).unwrap();
    let mut forms = read_forms(&bytes).unwrap();
    assert_eq!(forms.len(), 1);
    forms.remove(0)
}

fn form_with(controls: Vec<Control>) -> Form {
    let mut form = Form::new("Entry");
    (form.width, form.height) = (270.0, 180.0);
    form.controls = controls;
    form
}

/// A place and a size that the file can hold exactly, and the usual fields filled in.
fn filled(name: &str, kind: ControlKind) -> Control {
    let mut control = Control::new(name, kind);
    (control.left, control.top) = (18.0, 36.0);
    (control.width, control.height) = (180.0, 54.0);
    control.tag = "für später".into();
    control.tab_index = 3;
    control.is_tab_stop = false;
    control.is_visible = false;
    control.is_enabled = false;
    control.control_tip = "Tipp: 地球".into();
    control.look.back_color = OleColor::Rgb([1, 2, 3]);
    control.look.mouse_pointer = 2;
    control
}

fn font() -> Font {
    Font {
        name: "Segoe UI".into(),
        size: 11.25,
        weight: 700,
        is_italic: true,
        is_underlined: true,
        is_struck: true,
        char_set: 0,
    }
}

fn with_text(mut control: Control) -> Control {
    control.look.fore_color = OleColor::Rgb([250, 0, 128]);
    control.look.font = font();
    control.text_align = TextAlign::Right;
    control
}

fn filled_list() -> List {
    List {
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
    }
}

fn filled_choice() -> Choice {
    Choice {
        group_name: "Größe".into(),
        is_triple_state: true,
        is_caption_left: true,
    }
}

fn filled_tabs() -> TabLook {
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

fn filled_surface() -> Surface {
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

fn filled_page(name: &str, children: Vec<Control>) -> Control {
    let page = Page {
        surface: filled_surface(),
        transition_effect: 4,
        transition_period: 250,
    };
    let mut control = filled(name, ControlKind::Page(page));
    control.caption = format!("Seite {name}");
    control.accelerator = Some('S');
    control.look.font = font();
    control.look.picture = Some(Picture::new(b"BM and more"));
    control.children = children;
    control
}

/// One control of each kind, with nothing left as it usually is.
fn all_kinds() -> Vec<Control> {
    let mut label = with_text(filled("Label1", ControlKind::Label));
    label.caption = "Straße & Ort".into();
    label.accelerator = Some('ß');
    label.word_wrap = false;
    label.auto_size = true;
    label.look.is_opaque = false;
    label.look.has_border = true;
    label.look.border_color = OleColor::System(13);
    label.look.special_effect = SpecialEffect::Etched;
    label.look.picture = Some(Picture::new(b"\x89PNG and more"));
    label.picture_position = PicturePosition::RightBottom;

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
    let mut text = with_text(filled("TextBox1", ControlKind::TextBox(text)));
    text.value = "Zeile 1\r\nZeile 2 – 地球 🌍".into();
    text.control_source = "Sheet1!A1".into();
    text.is_locked = true;
    text.word_wrap = false;
    text.look.has_border = true;
    text.look.special_effect = SpecialEffect::Flat;
    text.look.border_color = OleColor::Rgb([9, 9, 9]);

    let mut combo = with_text(filled("ComboBox1", ControlKind::ComboBox(filled_list())));
    combo.value = "Two".into();
    combo.row_source = "Sheet1!A1:C9".into();
    let list = List {
        is_drop_down_list: true,
        ..List::default()
    };
    let drop_down = filled("ComboBox2", ControlKind::ComboBox(list));
    let list_box = filled("ListBox1", ControlKind::ListBox(filled_list()));

    let choice = |name: &str, kind: fn(Choice) -> ControlKind, value: &str| {
        let mut control = with_text(filled(name, kind(filled_choice())));
        control.caption = "Ja".into();
        control.value = value.into();
        control.accelerator = Some('J');
        control.look.picture = Some(Picture::new(b"GIF89a and more"));
        control.picture_position = PicturePosition::Center;
        control
    };
    let button = CommandButton {
        is_default: true,
        is_cancel: true,
        take_focus_on_click: false,
    };
    let mut button = with_text(filled("CommandButton1", ControlKind::CommandButton(button)));
    button.caption = "OK".into();
    button.accelerator = Some('O');
    button.is_locked = true;
    button.look.picture = Some(Picture::new(b"\xff\xd8 and more"));
    button.picture_position = PicturePosition::LeftTop;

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
    let spin = Range {
        large_change: 1,
        is_thumb_proportional: true,
        ..bar.clone()
    };
    let mut bar = filled("ScrollBar1", ControlKind::ScrollBar(bar));
    bar.look.fore_color = OleColor::System(0);
    let spin = filled("SpinButton1", ControlKind::SpinButton(spin));

    let mut image = filled("Image1", ControlKind::Image(filled_surface().picture_fit));
    image.auto_size = true;
    image.look.has_border = false;
    image.look.special_effect = SpecialEffect::Bump;
    image.look.border_color = OleColor::System(1);
    image.look.picture = Some(Picture::new(b"\xd7\xcd\xc6\x9a and more"));

    let mut tabs = vec![Tab::new("Tab1"), Tab::new("Tab2"), Tab::new("Tab3")];
    tabs[0].caption = "地球".into();
    tabs[1].control_tip = "Second".into();
    tabs[1].tag = "2".into();
    tabs[2].accelerator = Some('3');
    tabs[2].is_visible = false;
    tabs[2].is_enabled = false;
    let strip = TabStrip {
        tabs,
        look: filled_tabs(),
    };
    let strip = with_text(filled("TabStrip1", ControlKind::TabStrip(strip)));
    let class = "{8E27C92B-1264-101C-8A2F-040224009C02}";
    let mut unknown = Control::new("Calendar1", ControlKind::Unknown(class.into()));
    unknown.left = 72.0;
    unknown.control_source = "A1".into();
    let mut range = with_text(filled("RefEdit1", ControlKind::Unknown(REF_EDIT.into())));
    range.value = "Sheet1!$A$1".into();

    vec![
        label,
        text,
        combo,
        drop_down,
        list_box,
        choice("CheckBox1", ControlKind::CheckBox, "1"),
        choice("OptionButton1", ControlKind::OptionButton, "0"),
        choice("ToggleButton1", ControlKind::ToggleButton, ""),
        button,
        bar,
        spin,
        image,
        strip,
        unknown,
        range,
    ]
}

fn frame(name: &str, children: Vec<Control>) -> Control {
    let mut control = filled(name, ControlKind::Frame(filled_surface()));
    control.caption = "Rahmen".into();
    control.look.font = font();
    control.look.fore_color = OleColor::System(9);
    control.look.has_border = true;
    control.look.border_color = OleColor::System(10);
    control.look.special_effect = SpecialEffect::Raised;
    control.look.picture = Some(Picture::new(b"GIF87a and more"));
    control.children = children;
    control
}

fn multi_page(name: &str, pages: Vec<Control>) -> Control {
    let kind = MultiPage {
        tabs: TabLook {
            selected: pages.len().checked_sub(1),
            ..filled_tabs()
        },
        surface: Surface::default(),
    };
    let mut control = filled(name, ControlKind::MultiPage(kind));
    control.look.font = font();
    control.look.fore_color = OleColor::Rgb([5, 6, 7]);
    control.children = pages;
    control
}

/// A form with each kind of control, on itself, in a frame, and on a page.
fn full_form() -> Form {
    let inner = multi_page("MultiPage2", vec![filled_page("Page4", all_kinds())]);
    let pages = vec![
        filled_page("Page1", vec![frame("Frame2", all_kinds())]),
        filled_page("Page2", Vec::new()),
        filled_page("Page3", vec![inner]),
    ];
    let mut controls = all_kinds();
    controls.push(frame("Frame1", vec![frame("Frame3", all_kinds())]));
    controls.push(multi_page("MultiPage1", pages));
    let mut form = form_with(controls);
    form.caption = "Eingabe \"Größe\"".into();
    form.tag = "It's 1 = 1".into();
    (form.width, form.height) = (360.0, 270.0);
    (form.left, form.top) = (-10.0, 12.5);
    form.start_up_position = StartUpPosition::Manual;
    form.is_modal = false;
    form.is_enabled = false;
    form.is_right_to_left = true;
    form.look = frame("", Vec::new()).look;
    form.surface = filled_surface();
    form
}

#[test]
fn each_kind_of_control_keeps_all_its_properties() {
    for control in all_kinds() {
        let form = form_with(vec![control.clone()]);
        assert_eq!(round_trip(&form).controls, [control]);
    }
}

#[test]
fn controls_without_settings_have_the_usual_ones() {
    let plain = [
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
    ];
    let controls = plain.map(|kind| Control::new("A", kind)).to_vec();
    let form = form_with(controls);
    assert_eq!(round_trip(&form), form);
}

#[test]
fn frames_and_pages_keep_what_is_inside() {
    let form = full_form();
    assert_eq!(round_trip(&form), form);
}

#[test]
fn a_workbook_keeps_its_forms_next_to_the_code() {
    let xlsx = crate::sheets::write::blank_xlsx(&["Data".into()]).unwrap();
    let xlsm = with_macros_and_forms(&xlsx, &MODULES, &[full_form()]).unwrap();
    let project = crate::sheets::vba::read_project(&xlsm).unwrap().unwrap();
    assert_eq!(project.modules[0].kind, ModuleKind::Form);
    assert!(project.modules[0].is_predeclared);
    let project = crate::sheets::vba::extract_project(&xlsm).unwrap().unwrap();
    assert_eq!(read_forms(&project).unwrap(), [full_form()]);
    assert_eq!(read_forms(&project_bytes(&[]).unwrap()).unwrap(), []);
    assert!(read_forms(b"no project").is_err());
}

#[test]
fn colors_have_the_numbers_of_vba() {
    let red = OleColor::Rgb([255, 0, 0]);
    assert_eq!(OleColor::from_ole(0x0000_00FF), Some(red));
    assert_eq!(OleColor::from_ole(0x0200_00FF), Some(red));
    assert_eq!(OleColor::from_ole(0x8000_000F), Some(OleColor::BUTTON_FACE));
    assert_eq!(OleColor::BUTTON_FACE.to_ole(), 0x8000_000F);
    // A place in a palette that nobody has any more.
    assert_eq!(OleColor::from_ole(0x0100_0003), None);
    assert_eq!(OleColor::from_ole(0x8000_00FF), None);
}

/// A project with the streams of one form given as they are.
fn project_with(streams: &[(&str, &[u8])]) -> Vec<u8> {
    let bytes = project_bytes(&MODULES).unwrap();
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
    for (path, bytes) in streams {
        let path = std::path::Path::new("/Entry").join(path);
        file.create_storage_all(path.parent().unwrap()).unwrap();
        file.create_stream(path).unwrap().write_all(bytes).unwrap();
    }
    file.into_inner().into_inner()
}

fn bytes_of(hex: &str) -> Vec<u8> {
    hex.split_whitespace()
        .map(|b| u8::from_str_radix(b, 16).unwrap())
        .collect()
}

/// An "f" stream with nothing but controls: number, kind, and bytes in the "o" stream. A control
/// without bytes has a storage.
fn plain_area(sites: &[(u32, u16, u32)]) -> Vec<u8> {
    let mut out = bytes_of("00 04 08 00 00 00 00 08 00 7D 00 00 00 00");
    let mut list = Vec::new();
    for _ in sites {
        list.extend([0, 1]);
    }
    list.resize(list.len().next_multiple_of(4), 0x9D);
    for (id, class, size) in sites {
        list.extend(bytes_of("00 00 14 00 B4 00 00 00"));
        list.extend(id.to_le_bytes());
        let flags: u32 = if *size == 0 { 0x0004_0023 } else { 0x33 };
        list.extend(flags.to_le_bytes());
        list.extend(size.to_le_bytes());
        list.extend(class.to_le_bytes());
        list.extend([0, 0]);
    }
    out.extend((sites.len() as u32).to_le_bytes());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(list);
    out
}

/// "Tahoma" with 8.25 points.
const TAHOMA: &str = "00 02 18 00 35 00 00 00 06 00 00 80 A5 00 00 00 00 02 00 00 \
                      54 61 68 6F 6D 61 00 00";

fn only_control(streams: &[(&str, &[u8])]) -> Control {
    let mut forms = read_forms(&project_with(streams)).unwrap();
    assert_eq!((forms.len(), forms[0].error.take()), (1, None));
    assert_eq!(forms[0].controls.len(), 1);
    forms[0].controls.remove(0)
}

/// The example of section 3.2 of [MS-OFORMS].
#[test]
fn the_button_of_the_specification_is_read() {
    let mut button = bytes_of(
        "00 02 24 00 68 04 00 00 0E 00 00 80 63 00 FF FF \
         43 6F 6D 6D 61 6E 64 42 75 74 74 6F 6E 31 00 00 5D 11 00 00 F6 04 00 00 \
         04 52 E3 0B 91 8F CE 11 9D E3 00 AA 00 4B B8 51 6C 74 00 00 FE 02 00 00",
    );
    button.extend(bytes_of("00 00 02 00 01 00 20 20"));
    button.resize(0x33E, 0);
    button.extend(bytes_of(TAHOMA));
    let area = plain_area(&[(1, 17, button.len() as u32)]);
    let button = only_control(&[("f", &area), ("o", &button)]);
    assert_eq!(button.caption, "CommandButton1");
    assert!((button.width - 126.0).abs() < 0.01 && (button.height - 36.0).abs() < 0.01);
    assert_eq!(button.look.mouse_pointer, 99);
    assert_eq!(button.look.picture, None);
    assert_eq!(
        (button.look.font.name.as_str(), button.look.font.size),
        ("Tahoma", 8.25)
    );
    let kind = ControlKind::CommandButton(CommandButton::default());
    assert_eq!(button.kind, kind);
}

/// The example of section 3.3: a multipage whose two pages have the numbers 3 and 4.
#[test]
fn the_pages_of_the_specification_are_read() {
    let order = bytes_of(
        "00 02 04 00 00 00 00 00 \
         00 02 0C 00 06 00 00 00 01 00 00 00 0A 00 00 00 \
         00 02 04 00 00 00 00 00 \
         00 02 0C 00 06 00 00 00 02 00 00 00 02 00 00 00 03 00 00 00 04 00 00 00",
    );
    let mut strip = bytes_of(
        "00 02 24 00 30 00 08 00 14 00 00 00 00 00 00 00 00 00 00 00 \
         05 00 00 80 46 69 72 73 74 00 00 00 03 00 00 80 45 6E 64 00",
    );
    strip.extend(bytes_of(TAHOMA));
    let outer = plain_area(&[(2, 57, 0)]);
    // The pages are listed the other way around.
    let inner = plain_area(&[(4, 7, 0), (1, 18, strip.len() as u32), (3, 7, 0)]);
    let empty = plain_area(&[]);
    let control = only_control(&[
        ("f", &outer),
        ("o", &[]),
        ("i02/f", &inner),
        ("i02/o", &strip),
        ("i02/x", &order),
        ("i02/i03/f", &empty),
        ("i02/i03/o", &[]),
        ("i02/i04/f", &empty),
        ("i02/i04/o", &[]),
    ]);
    let pages: Vec<_> = control
        .children
        .iter()
        .map(|page| match &page.kind {
            ControlKind::Page(kind) => (
                page.caption.as_str(),
                kind.transition_effect,
                kind.transition_period,
            ),
            kind => panic!("{kind:?} is not a page"),
        })
        .collect();
    assert_eq!(pages, [("First", 1, 10), ("End", 0, 0)]);
}

/// The example of section 3.4: a form with a box for a range, which is from the table of classes.
/// The example names the top of the box first. This has the left side first, which is what the
/// definition of a place says.
#[test]
fn the_form_of_the_specification_is_read() {
    let area = bytes_of(
        "00 04 24 00 08 0C 10 0C 01 00 00 00 FF FF 00 00 01 00 00 00 00 7D 00 00 \
         F2 16 00 00 31 12 00 00 9C 13 01 00 CE 89 00 00 \
         03 52 E3 0B 91 8F CE 11 9D E3 00 AA 00 4B B8 51 \
         01 00 00 00 90 01 44 42 01 00 07 56 65 72 64 61 6E 61 \
         01 00 00 00 38 00 4B 00 00 00 00 00 00 00 \
         12 45 02 00 00 00 00 00 C0 00 00 00 00 00 00 46 \
         12 1D D2 8B 42 EC CE 11 9E 0D 00 AA 00 60 02 F3 \
         18 45 02 00 00 00 00 00 C0 00 00 00 00 00 00 46 \
         01 00 00 00 2C 00 00 00 00 01 9D 9D \
         00 00 24 00 E5 01 00 00 08 00 00 80 01 00 00 00 38 00 00 00 00 00 00 80 \
         52 65 66 45 64 69 74 31 9D 06 00 00 45 08 00 00",
    );
    assert_eq!(area.len(), 0xBC);
    let mut object = bytes_of(
        "00 02 18 00 41 01 04 80 00 00 00 00 1B 48 80 2C 03 02 00 00 38 18 00 00 7B 02 00 00",
    );
    object.extend(bytes_of(TAHOMA));
    assert_eq!(object.len(), 0x38);
    // The text next to the form is from section 3.1.7 of [MS-OVBA].
    let text = b"VERSION 5.00\r\nBegin {C62A69F0-16DC-11CE-9E98-00AA00574A4F} UserForm1 \r\n   \
        Caption         =   \"UserForm1\"\r\n   ClientHeight    =   3210\r\n   \
        ClientLeft      =   45\r\n   ClientTop       =   345\r\n   \
        ClientWidth     =   4710\r\n   StartUpPosition =   1  'CenterOwner\r\n   \
        TypeInfoVer     =   1\r\nEnd\r\n";
    let streams: [(&str, &[u8]); 3] = [("f", &area), ("o", &object), ("\u{3}VBFrame", text)];
    let forms = read_forms(&project_with(&streams)).unwrap();
    let form = &forms[0];
    assert_eq!(form.error, None);
    assert_eq!(
        (form.name.as_str(), form.caption.as_str()),
        ("UserForm1", "UserForm1")
    );
    assert_eq!((form.width, form.height), (235.5, 160.5));
    assert_eq!((form.left, form.top), (2.25, 17.25));
    assert_eq!(form.start_up_position, StartUpPosition::CenterOwner);
    assert!(form.is_modal && form.is_enabled);
    assert_eq!(
        (form.look.font.name.as_str(), form.look.font.size),
        ("Verdana", 8.25)
    );
    assert_eq!(form.surface.scroll_width.round(), 2000.0);
    assert_eq!(form.surface.scroll_height.round(), 1000.0);
    let control = &form.controls[0];
    assert_eq!(control.name, "RefEdit1");
    assert_eq!(control.kind, ControlKind::Unknown(REF_EDIT.into()));
    assert_eq!((control.left.round(), control.top.round()), (48.0, 60.0));
    assert_eq!(
        (control.width.round(), control.height.round()),
        (176.0, 18.0)
    );
    assert_eq!(control.tab_index, 0);
}

/// The example of section 3.5.
#[test]
fn the_tabs_of_the_specification_are_read() {
    let mut strip = bytes_of("00 02 B0 00 31 80 FA 00");
    let numbers = [0u32, 0x18, 0x30, 0x18, 3, 0x0C, 3, 0x18, 0x1727, 0x0FB5];
    strip.extend(numbers.iter().flat_map(|n| n.to_le_bytes()));
    let mut add = |texts: [&str; 3]| {
        for text in texts {
            let flag = if text.is_empty() { 0 } else { 0x8000_0000 };
            strip.extend((text.len() as u32 | flag).to_le_bytes());
            strip.extend(text.as_bytes());
            strip.resize(strip.len().next_multiple_of(4), 0xBD);
        }
    };
    add(["Tab1", "Tab2", "Tab3"]);
    add(["Select Tab1", "Select Tab2", "Select Tab3"]);
    add(["Tab1", "Tab2", "Tab3"]);
    add(["", "", ""]);
    add(["1", "2", "3"]);
    assert_eq!(strip.len(), 0xB4);
    strip.extend(bytes_of(TAHOMA));
    strip.extend(bytes_of("03 00 00 00 03 00 00 00 03 00 00 00"));
    assert_eq!(strip.len(), 0xDC);
    let area = plain_area(&[(1, 18, 0xDC)]);
    let control = only_control(&[("f", &area), ("o", &strip)]);
    assert_eq!(
        (control.width.round(), control.height.round()),
        (168.0, 114.0)
    );
    let ControlKind::TabStrip(strip) = control.kind else {
        panic!("{:?} is not a tab strip", control.kind);
    };
    let tab = |number: char| Tab {
        control_tip: format!("Select Tab{number}"),
        accelerator: Some(number),
        ..Tab::new(&format!("Tab{number}"))
    };
    assert_eq!(strip.tabs, [tab('1'), tab('2'), tab('3')]);
    assert_eq!(strip.look.selected, Some(0));
}

#[test]
fn a_damaged_form_leaves_the_others_as_they_are() {
    let mut second = form_with(all_kinds());
    second.name = "Second".into();
    second.caption = "Still here".into();
    let bytes = project_bytes_and_forms(&MODULES, &[full_form(), second.clone()]).unwrap();
    let mut file = cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
    file.create_stream("/Entry/i16/f").unwrap();
    let forms = read_forms(&file.into_inner().into_inner()).unwrap();
    let damaged = forms.iter().find(|form| form.name == "Entry").unwrap();
    let error = damaged.error.as_deref();
    assert_eq!(error, Some("The form is damaged and cannot be read."));
    assert_eq!(
        (damaged.caption.as_str(), damaged.controls.len()),
        ("Eingabe \"Größe\"", 0)
    );
    assert!(forms.contains(&second));
}

#[test]
fn too_many_controls_and_too_deep_frames_are_refused() {
    let many = |count| form_with(vec![Control::new("A", ControlKind::Label); count]);
    assert_eq!(round_trip(&many(2_000)).controls.len(), 2_000);
    let error = round_trip(&many(2_001)).error.unwrap();
    assert!(error.contains("too many controls"), "{error}");

    let deep = |depth| {
        let inside = |inner, _| {
            let mut frame = Control::new("F", ControlKind::Frame(Surface::default()));
            frame.children = vec![inner];
            frame
        };
        form_with(vec![
            (0..depth).fold(Control::new("A", ControlKind::Label), inside),
        ])
    };
    assert_eq!(round_trip(&deep(16)), deep(16));
    let error = round_trip(&deep(17)).error.unwrap();
    assert!(error.contains("too many frames"), "{error}");
}

/// Many controls that all name the same storage would be read again and again.
#[test]
fn a_storage_that_is_used_again_counts_each_time() {
    let same = plain_area(&[(1, 14, 0); 40]);
    let empty = plain_area(&[]);
    let streams: Vec<(String, &[u8])> = (0..4)
        .flat_map(|depth| {
            let path = "i01/".repeat(depth);
            let area = if depth < 3 { &same } else { &empty };
            [
                (format!("{path}f"), area.as_slice()),
                (format!("{path}o"), &[]),
            ]
        })
        .collect();
    let streams: Vec<_> = streams.iter().map(|(p, b)| (p.as_str(), *b)).collect();
    let error = read_forms(&project_with(&streams)).unwrap().remove(0).error;
    assert!(error.unwrap().contains("too many controls"));
}

/// A generator with the same numbers in each run.
struct Random(u64);

impl Random {
    fn next(&mut self) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize
    }
}

#[test]
fn damaged_and_cut_projects_never_panic() {
    let good = project_bytes_and_forms(&MODULES, &[full_form()]).unwrap();
    let mut random = Random(7);
    for round in 0..3000 {
        let mut bad = good.clone();
        for _ in 0..=round % 8 {
            let at = random.next() % bad.len();
            bad[at] = random.next() as u8;
        }
        if round % 5 == 0 {
            bad.truncate(random.next() % good.len());
        }
        let _ = read_forms(&bad);
    }
}

/// Damage inside the streams gets further than damage to the file around them.
#[test]
fn damaged_and_cut_streams_never_panic() {
    let good = project_bytes_and_forms(&MODULES, &[full_form()]).unwrap();
    let file = cfb::CompoundFile::open(Cursor::new(good.as_slice())).unwrap();
    let paths: Vec<_> = file
        .walk_storage("/Entry")
        .unwrap()
        .filter(|entry| entry.is_stream() && !entry.is_empty())
        .map(|entry| entry.path().to_path_buf())
        .collect();
    let mut random = Random(11);
    let mut damaged = 0;
    for round in 0..4000 {
        let mut file = cfb::CompoundFile::open(Cursor::new(good.clone())).unwrap();
        let path = &paths[random.next() % paths.len()];
        let mut bytes = Vec::new();
        let mut stream = file.open_stream(path).unwrap();
        std::io::Read::read_to_end(&mut stream, &mut bytes).unwrap();
        drop(stream);
        for _ in 0..=round % 4 {
            let at = random.next() % bytes.len();
            // Large and small numbers find more than any others.
            bytes[at] = [0, 1, 0x7F, 0x80, 0xFF, random.next() as u8][random.next() % 6];
        }
        if round % 5 == 0 {
            bytes.truncate(random.next() % bytes.len());
        }
        let mut stream = file.create_stream(path).unwrap();
        stream.write_all(&bytes).unwrap();
        drop(stream);
        let forms = read_forms(&file.into_inner().into_inner()).unwrap();
        damaged += usize::from(forms[0].error.is_some());
    }
    assert!((500..4000).contains(&damaged), "{damaged} were damaged");
}
