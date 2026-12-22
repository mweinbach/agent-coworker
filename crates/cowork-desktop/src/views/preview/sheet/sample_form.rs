//! The form of the "sheet-editor" scene, with a control of each kind.

use cowork_office::sheets::vba::designer::{
    Choice, CommandButton, Control, ControlKind, Form, List, MultiPage, OleColor, Page, Picture,
    PictureFit, PictureSizeMode, Range, ShowDropButton, Surface, Tab, TabLook, TabStrip, TextAlign,
    TextBox,
};

pub(super) const CODE: &str = r#"Option Explicit

Private Sub UserForm_Initialize()
    Dim cell As Range
    For Each cell In Sheets("Budget").Range("A2:A7")
        MonthBox.AddItem cell.Value
    Next cell
    MonthBox.ListIndex = 0
    ItemList.ColumnCount = 2
    ItemList.ColumnWidths = "70;40"
    ItemList.AddItem "Rent"
    ItemList.List(0, 1) = "1,450"
    ItemList.AddItem "Power"
    ItemList.List(1, 1) = "92"
    ItemList.AddItem "Internet"
    ItemList.List(2, 1) = "45"
    ItemList.ListIndex = 1
    AmountBox.Text = "92.00"
    NoteBox.Text = "Paid on the 3rd." & vbCrLf & "The next bill comes in May."
    PaidCheck.Value = True
    MonthlyOption.Value = True
    CountBox.Text = "1"
    CountSpin.Min = 1
    CountSpin.Value = 1
End Sub

Private Sub CountSpin_Change()
    CountBox.Text = CountSpin.Value
End Sub

Private Sub ShareBar_Scroll()
    ShareLabel.Caption = "Share: " & ShareBar.Value & "%"
End Sub

Private Sub ShareBar_Change()
    ShareLabel.Caption = "Share: " & ShareBar.Value & "%"
End Sub

Private Sub AmountBox_Change()
    AddButton.Enabled = IsNumeric(AmountBox.Text)
End Sub

Private Sub AddButton_Click()
    Dim row As Long
    row = MonthBox.ListIndex + 2
    Sheets("Budget").Cells(row, 6).Value = CDbl(AmountBox.Text) * CLng(CountBox.Text)
    Unload Me
End Sub

Private Sub CloseButton_Click()
    Unload Me
End Sub
"#;

pub(super) fn control(
    name: &str,
    kind: ControlKind,
    [left, top, width, height]: [f32; 4],
) -> Control {
    let mut control = Control::new(name, kind);
    (control.left, control.top) = (left, top);
    (control.width, control.height) = (width, height);
    if matches!(
        control.kind,
        ControlKind::CommandButton(_) | ControlKind::ToggleButton(_)
    ) {
        control.text_align = TextAlign::Center;
    }
    control
}

fn said(caption: &str, mut control: Control) -> Control {
    control.caption = caption.to_owned();
    control
}

fn label(caption: &str, at: [f32; 4]) -> Control {
    said(
        caption,
        control(&format!("{caption}Label"), ControlKind::Label, at),
    )
}

fn choice(caption: &str, name: &str, kind: fn(Choice) -> ControlKind, at: [f32; 4]) -> Control {
    let mut control = said(caption, control(name, kind(Choice::default()), at));
    control.value = "0".into();
    control.look.back_color = OleColor::System(15);
    control
}

/// A small picture with bars, as the bytes of a .bmp file.
fn bars() -> Vec<u8> {
    const SIDE: usize = 48;
    let mut dots = Vec::with_capacity(SIDE * SIDE * 3);
    // The lowest line comes first.
    for y in 0..SIDE {
        for x in 0..SIDE {
            let is_bar = x % 12 >= 3 && y < 10 + (x / 12) * 10;
            dots.extend(if is_bar {
                [196, 114, 68]
            } else {
                [255, 246, 238]
            });
        }
    }
    let mut file = b"BM".to_vec();
    for number in [54 + dots.len(), 0, 54, 40, SIDE, SIDE] {
        file.extend((number as u32).to_le_bytes());
    }
    file.extend([1, 0, 24, 0]);
    for number in [0, dots.len(), 2835, 2835, 0, 0] {
        file.extend((number as u32).to_le_bytes());
    }
    file.extend(dots);
    file
}

pub(super) fn form() -> Form {
    let list = List {
        show_drop_button: ShowDropButton::Always,
        ..List::default()
    };
    let mut month = control(
        "MonthBox",
        ControlKind::ComboBox(List {
            is_drop_down_list: true,
            ..list.clone()
        }),
        [66.0, 10.0, 90.0, 18.0],
    );
    month.control_tip = "The month that the cost belongs to".into();
    let mut amount = control(
        "AmountBox",
        ControlKind::TextBox(TextBox::default()),
        [66.0, 34.0, 90.0, 18.0],
    );
    amount.text_align = TextAlign::Right;
    let note = control(
        "NoteBox",
        ControlKind::TextBox(TextBox {
            is_multi_line: true,
            enter_makes_line: true,
            ..TextBox::default()
        }),
        [66.0, 82.0, 90.0, 44.0],
    );
    let mut how = said(
        "How often",
        control(
            "OftenFrame",
            ControlKind::Frame(Surface::default()),
            [168.0, 4.0, 118.0, 48.0],
        ),
    );
    how.children = vec![
        choice(
            "Every month",
            "MonthlyOption",
            ControlKind::OptionButton,
            [8.0, 8.0, 100.0, 16.0],
        ),
        choice(
            "Once",
            "OnceOption",
            ControlKind::OptionButton,
            [8.0, 24.0, 100.0, 16.0],
        ),
    ];
    let mut first = said(
        "Cost",
        Control::new("CostPage", ControlKind::Page(Page::default())),
    );
    first.children = vec![
        label("Month", [6.0, 13.0, 56.0, 14.0]),
        month,
        label("Amount", [6.0, 37.0, 56.0, 14.0]),
        amount,
        label("Count", [6.0, 61.0, 56.0, 14.0]),
        control(
            "CountBox",
            ControlKind::TextBox(TextBox::default()),
            [66.0, 58.0, 40.0, 18.0],
        ),
        control(
            "CountSpin",
            ControlKind::SpinButton(Range::spin_button()),
            [107.0, 58.0, 14.0, 18.0],
        ),
        label("Note", [6.0, 85.0, 56.0, 14.0]),
        note,
        how,
        control(
            "ItemList",
            ControlKind::ListBox(List::default()),
            [168.0, 58.0, 118.0, 50.0],
        ),
        choice(
            "Paid",
            "PaidCheck",
            ControlKind::CheckBox,
            [168.0, 112.0, 60.0, 16.0],
        ),
    ];
    let mut picture = control(
        "Chart",
        ControlKind::Image(PictureFit {
            size_mode: PictureSizeMode::Zoom,
            ..PictureFit::default()
        }),
        [206.0, 10.0, 80.0, 60.0],
    );
    picture.look.picture = Some(Picture::new(&bars()));
    let mut share = said(
        "Share: 40%",
        control("ShareLabel", ControlKind::Label, [6.0, 12.0, 90.0, 14.0]),
    );
    share.look.fore_color = OleColor::System(8);
    let share_bar = control(
        "ShareBar",
        ControlKind::ScrollBar(Range {
            max: 100,
            value: 40,
            large_change: 10,
            ..Range::scroll_bar()
        }),
        [6.0, 28.0, 180.0, 13.0],
    );
    let tabs = TabStrip {
        tabs: vec![Tab::new("Plan"), Tab::new("Actual")],
        look: TabLook {
            selected: Some(0),
            ..TabLook::default()
        },
    };
    let mut second = said(
        "More",
        Control::new("MorePage", ControlKind::Page(Page::default())),
    );
    second.children = vec![
        share,
        share_bar,
        choice(
            "Compare",
            "CompareToggle",
            ControlKind::ToggleButton,
            [6.0, 50.0, 70.0, 20.0],
        ),
        control(
            "TypeBox",
            ControlKind::ComboBox(list),
            [84.0, 51.0, 90.0, 18.0],
        ),
        picture,
        control(
            "Kinds",
            ControlKind::TabStrip(tabs),
            [6.0, 78.0, 150.0, 44.0],
        ),
        control(
            "Calendar1",
            ControlKind::Unknown("{8E27C92B-1264-101C-8A2F-040224009C02}".into()),
            [168.0, 90.0, 118.0, 30.0],
        ),
    ];
    let mut pages = control(
        "Pages",
        ControlKind::MultiPage(MultiPage {
            tabs: TabLook {
                selected: Some(0),
                ..TabLook::default()
            },
            ..MultiPage::default()
        }),
        [6.0, 6.0, 298.0, 152.0],
    );
    pages.children = vec![first, second];
    let add = CommandButton {
        is_default: true,
        ..CommandButton::default()
    };
    let close = CommandButton {
        is_cancel: true,
        ..CommandButton::default()
    };
    let mut form = Form::new("EntryForm");
    form.caption = "Add a cost".into();
    (form.width, form.height) = (310.0, 190.0);
    form.controls = vec![
        pages,
        said(
            "Add",
            control(
                "AddButton",
                ControlKind::CommandButton(add),
                [172.0, 164.0, 62.0, 20.0],
            ),
        ),
        said(
            "Close",
            control(
                "CloseButton",
                ControlKind::CommandButton(close),
                [240.0, 164.0, 62.0, 20.0],
            ),
        ),
    ];
    number_all(&mut form.controls);
    form
}

/// The Tab key goes through the controls in their order.
fn number_all(controls: &mut [Control]) {
    for (at, control) in controls.iter_mut().enumerate() {
        control.tab_index = at as i16;
        number_all(&mut control.children);
    }
}
