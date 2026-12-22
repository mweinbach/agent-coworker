//! What a form is made of: the form, its controls, and how they look.
//!
//! Sizes and places are in points. A new [`Control`] has the values that the file format gives to
//! everything that a file leaves out.

use std::sync::Arc;

use crate::render::image::picture_type;

/// A UserForm of a VBA project.
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    /// The name of the form and of the module with its code.
    pub name: String,
    pub caption: String,
    pub tag: String,
    /// The size inside the frame of the window.
    pub width: f32,
    pub height: f32,
    /// The place on the screen, for a form with [`StartUpPosition::Manual`].
    pub left: f32,
    pub top: f32,
    pub start_up_position: StartUpPosition,
    /// Whether the macro waits until the form is closed.
    pub is_modal: bool,
    pub is_enabled: bool,
    pub is_right_to_left: bool,
    pub look: Look,
    pub surface: Surface,
    /// From back to front.
    pub controls: Vec<Control>,
    /// Why the form could not be read. It has no controls then.
    pub error: Option<String>,
}

impl Form {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            caption: String::new(),
            tag: String::new(),
            width: DEFAULT_SURFACE_SIZE.0,
            height: DEFAULT_SURFACE_SIZE.1,
            left: 0.0,
            top: 0.0,
            start_up_position: StartUpPosition::CenterOwner,
            is_modal: true,
            is_enabled: true,
            is_right_to_left: false,
            look: Look::surface(),
            surface: Surface::default(),
            controls: Vec::new(),
            error: None,
        }
    }
}

/// 4000 by 3000 hundredths of a millimeter.
pub(super) const DEFAULT_SURFACE_SIZE: (f32, f32) =
    (4000.0 * 72.0 / 2540.0, 3000.0 * 72.0 / 2540.0);

/// A control on a form, a frame, or a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub name: String,
    pub tag: String,
    /// The place inside the form, frame, or page that the control is on.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// The place in the order of the Tab key, or -1.
    pub tab_index: i16,
    pub is_tab_stop: bool,
    pub is_visible: bool,
    pub is_enabled: bool,
    /// Whether the content can only be read.
    pub is_locked: bool,
    /// The text that shows when the pointer rests on the control.
    pub control_tip: String,
    /// The cell that holds the value, such as `Sheet1!A1`.
    pub control_source: String,
    /// The cells that fill a list, such as `Sheet1!A1:B9`.
    pub row_source: String,
    pub caption: String,
    /// The letter that goes to the control together with Alt.
    pub accelerator: Option<char>,
    /// The text of a text box, the chosen value of a list, or `1`, `0`, or nothing for a check
    /// box, an option button, and a toggle button.
    pub value: String,
    pub text_align: TextAlign,
    pub word_wrap: bool,
    pub auto_size: bool,
    pub look: Look,
    /// Where the picture is next to the caption.
    pub picture_position: PicturePosition,
    pub kind: ControlKind,
    /// The controls of a frame or a page, or the pages of a multipage, each of
    /// [`ControlKind::Page`].
    pub children: Vec<Control>,
}

impl Control {
    /// A control with the defaults of the file format for its kind.
    pub fn new(name: &str, kind: ControlKind) -> Self {
        let is_text = kind.is_text();
        let is_surface = kind.surface().is_some();
        let look = match &kind {
            _ if is_surface => Look::surface(),
            _ if is_text => Look {
                back_color: OleColor::WINDOW,
                fore_color: OleColor::WINDOW_TEXT,
                special_effect: SpecialEffect::Sunken,
                ..Look::plain()
            },
            ControlKind::Image(_) => Look {
                has_border: true,
                ..Look::plain()
            },
            _ => Look::plain(),
        };
        let (width, height) = if is_surface {
            DEFAULT_SURFACE_SIZE
        } else {
            (0.0, 0.0)
        };
        Self {
            name: name.to_owned(),
            tag: String::new(),
            left: 0.0,
            top: 0.0,
            width,
            height,
            tab_index: -1,
            is_tab_stop: true,
            is_visible: true,
            is_enabled: true,
            is_locked: false,
            control_tip: String::new(),
            control_source: String::new(),
            row_source: String::new(),
            caption: String::new(),
            accelerator: None,
            value: String::new(),
            text_align: TextAlign::Left,
            word_wrap: is_text || matches!(kind, ControlKind::Label),
            auto_size: false,
            look,
            picture_position: PicturePosition::AboveCenter,
            kind,
            children: Vec::new(),
        }
    }
}

/// The class id of the box for a cell range, which Excel adds to the controls. It is saved like a
/// text box, so its size, look, and text are known.
pub const REF_EDIT: &str = "{00024512-0000-0000-C000-000000000046}";

/// What a control is, with the settings that only its kind has.
#[derive(Debug, Clone, PartialEq)]
pub enum ControlKind {
    Label,
    TextBox(TextBox),
    ComboBox(List),
    ListBox(List),
    CheckBox(Choice),
    OptionButton(Choice),
    ToggleButton(Choice),
    CommandButton(CommandButton),
    Frame(Surface),
    MultiPage(MultiPage),
    /// A page of a multipage, which is never anywhere else.
    Page(Page),
    TabStrip(TabStrip),
    ScrollBar(Range),
    SpinButton(Range),
    Image(PictureFit),
    /// A control from another maker, with its class id, such as [`REF_EDIT`].
    Unknown(String),
}

impl ControlKind {
    /// The name that VBA has for the type, as TypeName gives it.
    pub fn type_name(&self) -> &str {
        match self {
            Self::Label => "Label",
            Self::TextBox(_) => "TextBox",
            Self::ComboBox(_) => "ComboBox",
            Self::ListBox(_) => "ListBox",
            Self::CheckBox(_) => "CheckBox",
            Self::OptionButton(_) => "OptionButton",
            Self::ToggleButton(_) => "ToggleButton",
            Self::CommandButton(_) => "CommandButton",
            Self::Frame(_) => "Frame",
            Self::MultiPage(_) => "MultiPage",
            Self::Page(_) => "Page",
            Self::TabStrip(_) => "TabStrip",
            Self::ScrollBar(_) => "ScrollBar",
            Self::SpinButton(_) => "SpinButton",
            Self::Image(_) => "Image",
            Self::Unknown(class) => class,
        }
    }

    /// The area of a control that has others inside.
    pub fn surface(&self) -> Option<&Surface> {
        match self {
            Self::Frame(surface) => Some(surface),
            Self::MultiPage(pages) => Some(&pages.surface),
            Self::Page(page) => Some(&page.surface),
            _ => None,
        }
    }

    /// The kinds that the file keeps as one control with many styles.
    pub(super) fn is_text(&self) -> bool {
        match self {
            Self::TextBox(_)
            | Self::ComboBox(_)
            | Self::ListBox(_)
            | Self::CheckBox(_)
            | Self::OptionButton(_)
            | Self::ToggleButton(_) => true,
            Self::Unknown(class) => class == REF_EDIT,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextBox {
    pub is_multi_line: bool,
    /// What shows in place of each letter.
    pub password_char: Option<char>,
    /// 0 for no limit.
    pub max_length: u32,
    pub scroll_bars: ScrollBars,
    /// Whether Return makes a new line instead of going to the next control.
    pub enter_makes_line: bool,
    /// Whether going to the box with the keyboard keeps what was selected in it, instead of
    /// selecting all of its text.
    pub recalls_selection: bool,
    /// Whether Tab types a tab instead of going to the next control.
    pub tab_types_tab: bool,
    /// Whether a full box goes on to the next control.
    pub auto_tab: bool,
    /// Whether the selection is hidden while another control has the focus.
    pub hide_selection: bool,
    /// Whether only whole lines are shown.
    pub integral_height: bool,
}

impl Default for TextBox {
    fn default() -> Self {
        Self {
            is_multi_line: false,
            password_char: None,
            max_length: 0,
            scroll_bars: ScrollBars::None,
            enter_makes_line: false,
            recalls_selection: false,
            tab_types_tab: false,
            auto_tab: false,
            hide_selection: true,
            integral_height: true,
        }
    }
}

/// The settings of a list box or a combo box.
#[derive(Debug, Clone, PartialEq)]
pub struct List {
    /// Whether a combo box only takes what is in its list.
    pub is_drop_down_list: bool,
    /// Whether text that is typed into a combo box must be in its list to be kept.
    pub match_required: bool,
    /// The same as for text boxes.
    pub recalls_selection: bool,
    /// The longest text for a combo box, 0 for no limit.
    pub max_length: u32,
    pub list_style: ListStyle,
    pub match_entry: MatchEntry,
    /// -1 for all columns of the source.
    pub column_count: i16,
    /// In points, for the first columns. A column without a width gets one that fits.
    pub column_widths: Vec<Option<f32>>,
    /// The column of the value, from 1 on. 0 stands for the number of the row.
    pub bound_column: u16,
    /// The column of the text, from 1 on. 0 stands for the number of the row, and -1 for the
    /// first column that is not hidden.
    pub text_column: i16,
    /// How many rows the open list of a combo box shows.
    pub list_rows: u16,
    /// The width of the open list of a combo box, or 0 for the width of the box.
    pub list_width: f32,
    pub column_heads: bool,
    pub multi_select: MultiSelect,
    pub show_drop_button: ShowDropButton,
    pub integral_height: bool,
}

impl Default for List {
    fn default() -> Self {
        Self {
            is_drop_down_list: false,
            match_required: false,
            recalls_selection: false,
            max_length: 0,
            list_style: ListStyle::Plain,
            match_entry: MatchEntry::None,
            column_count: 1,
            column_widths: Vec::new(),
            bound_column: 1,
            text_column: -1,
            list_rows: 8,
            list_width: 0.0,
            column_heads: false,
            multi_select: MultiSelect::Single,
            show_drop_button: ShowDropButton::Never,
            integral_height: true,
        }
    }
}

/// The settings of a check box, an option button, or a toggle button.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Choice {
    /// Option buttons with the same name turn each other off, on top of those that share a frame.
    pub group_name: String,
    /// Whether a click also reaches the state that is neither on nor off.
    pub is_triple_state: bool,
    /// Whether the caption is before the box instead of after it.
    pub is_caption_left: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandButton {
    /// Whether Return presses it.
    pub is_default: bool,
    /// Whether Escape presses it.
    pub is_cancel: bool,
    pub take_focus_on_click: bool,
}

impl Default for CommandButton {
    fn default() -> Self {
        Self {
            is_default: false,
            is_cancel: false,
            take_focus_on_click: true,
        }
    }
}

/// The settings of a scroll bar or a spin button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Range {
    pub min: i32,
    /// Can be less than `min`, which turns the control around.
    pub max: i32,
    pub value: i32,
    pub small_change: i32,
    /// For a click beside the thumb of a scroll bar.
    pub large_change: i32,
    pub orientation: Orientation,
    /// Milliseconds between two steps while a button is held.
    pub delay: u32,
    /// Whether the thumb of a scroll bar shows how much is in view.
    pub is_thumb_proportional: bool,
}

impl Range {
    pub fn scroll_bar() -> Self {
        Self {
            min: 0,
            max: 32_767,
            value: 0,
            small_change: 1,
            large_change: 1,
            orientation: Orientation::Auto,
            delay: 50,
            is_thumb_proportional: true,
        }
    }

    pub fn spin_button() -> Self {
        Self {
            max: 100,
            ..Self::scroll_bar()
        }
    }
}

/// The tabs of a multipage. The pages are the children of the control.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MultiPage {
    pub tabs: TabLook,
    pub surface: Surface,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub surface: Surface,
    /// How the page appears: 0 for at once, or 1 to 12 for a direction.
    pub transition_effect: u32,
    /// In milliseconds.
    pub transition_period: u32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TabStrip {
    pub tabs: Vec<Tab>,
    pub look: TabLook,
}

/// A tab of a tab strip, which has no controls of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    pub name: String,
    pub caption: String,
    pub control_tip: String,
    pub tag: String,
    pub accelerator: Option<char>,
    pub is_visible: bool,
    pub is_enabled: bool,
}

impl Tab {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            caption: name.to_owned(),
            control_tip: String::new(),
            tag: String::new(),
            accelerator: None,
            is_visible: true,
            is_enabled: true,
        }
    }
}

/// How the tabs of a tab strip or a multipage look.
#[derive(Debug, Clone, PartialEq)]
pub struct TabLook {
    /// The place of the open tab, from 0 on.
    pub selected: Option<usize>,
    pub side: TabSide,
    pub style: TabStyle,
    /// Whether tabs that do not fit go to another row.
    pub is_multi_row: bool,
    /// In points, or 0 for as much as the caption needs.
    pub tab_width: f32,
    pub tab_height: f32,
    pub shows_tips: bool,
}

impl Default for TabLook {
    fn default() -> Self {
        Self {
            selected: None,
            side: TabSide::Top,
            style: TabStyle::Tabs,
            is_multi_row: false,
            tab_width: 0.0,
            tab_height: 0.0,
            shows_tips: true,
        }
    }
}

/// The area of a form, a frame, or a page that the controls are on.
#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    pub scroll_bars: ScrollBars,
    /// The bars that show even when there is nothing to scroll.
    pub keep_scroll_bars: ScrollBars,
    pub is_scroll_bar_left: bool,
    /// The size of what can be scrolled to, or 0 for the size of the area.
    pub scroll_width: f32,
    pub scroll_height: f32,
    pub scroll_left: f32,
    pub scroll_top: f32,
    /// In percent, from 10 to 400.
    pub zoom: u16,
    /// Whether Tab stays inside after the last control, instead of going on to the next one
    /// outside.
    pub is_tab_kept_inside: bool,
    pub picture_fit: PictureFit,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            scroll_bars: ScrollBars::None,
            keep_scroll_bars: ScrollBars::Both,
            is_scroll_bar_left: false,
            scroll_width: DEFAULT_SURFACE_SIZE.0,
            scroll_height: DEFAULT_SURFACE_SIZE.1,
            scroll_left: 0.0,
            scroll_top: 0.0,
            zoom: 100,
            is_tab_kept_inside: false,
            picture_fit: PictureFit::default(),
        }
    }
}

/// How a picture fills an image control or the area of a form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureFit {
    pub align: PictureAlign,
    pub size_mode: PictureSizeMode,
    pub is_tiled: bool,
}

impl Default for PictureFit {
    fn default() -> Self {
        Self {
            align: PictureAlign::Center,
            size_mode: PictureSizeMode::Clip,
            is_tiled: false,
        }
    }
}

/// What forms and controls have in common to be drawn with.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub back_color: OleColor,
    pub fore_color: OleColor,
    pub border_color: OleColor,
    pub has_border: bool,
    pub special_effect: SpecialEffect,
    /// Whether the back color is drawn. What is behind shows through otherwise.
    pub is_opaque: bool,
    pub font: Font,
    pub picture: Option<Picture>,
    /// The number that VBA has for the pointer over the control, 0 for the usual one.
    pub mouse_pointer: u8,
}

impl Look {
    fn plain() -> Self {
        Self {
            back_color: OleColor::BUTTON_FACE,
            fore_color: OleColor::BUTTON_TEXT,
            border_color: OleColor::WINDOW_FRAME,
            has_border: false,
            special_effect: SpecialEffect::Flat,
            is_opaque: true,
            font: Font::default(),
            picture: None,
            mouse_pointer: 0,
        }
    }

    fn surface() -> Self {
        Self {
            border_color: OleColor::BUTTON_TEXT,
            ..Self::plain()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    pub name: String,
    /// In points.
    pub size: f32,
    /// 400 for normal and 700 for bold.
    pub weight: u16,
    pub is_italic: bool,
    pub is_underlined: bool,
    pub is_struck: bool,
    /// The number that Windows has for the character set.
    pub char_set: u8,
}

impl Font {
    pub fn is_bold(&self) -> bool {
        self.weight > 550
    }
}

impl Default for Font {
    fn default() -> Self {
        Self {
            name: "MS Sans Serif".into(),
            size: 8.0,
            weight: 400,
            is_italic: false,
            is_underlined: false,
            is_struck: false,
            char_set: 1,
        }
    }
}

/// A color as the forms have it: fixed, or one that the person chose for their computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OleColor {
    /// Red, green, and blue.
    Rgb([u8; 3]),
    /// The number that Windows has for a color of its windows, such as 15 for the face of a
    /// button.
    System(u8),
}

impl OleColor {
    pub const WINDOW: Self = Self::System(5);
    pub const WINDOW_FRAME: Self = Self::System(6);
    pub const WINDOW_TEXT: Self = Self::System(8);
    pub const BUTTON_FACE: Self = Self::System(15);
    pub const BUTTON_TEXT: Self = Self::System(18);

    /// The color for a number of VBA, such as `&H8000000F`, or nothing when it means none.
    /// Red is in the lowest byte, as everywhere in Windows. The description of the format has it
    /// the other way around in one place.
    pub fn from_ole(number: u32) -> Option<Self> {
        let [red, green, blue, kind] = number.to_le_bytes();
        match kind {
            0x00 | 0x02 => Some(Self::Rgb([red, green, blue])),
            // Windows has 31 of them.
            0x80 if number & 0x00FF_FFFF <= 30 => Some(Self::System(red)),
            _ => None,
        }
    }

    pub fn to_ole(self) -> u32 {
        match self {
            Self::Rgb([red, green, blue]) => u32::from_le_bytes([red, green, blue, 0]),
            Self::System(index) => 0x8000_0000 | u32::from(index),
        }
    }
}

/// A picture as it is in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub format: PictureFormat,
    pub bytes: Arc<[u8]>,
}

impl Picture {
    pub fn new(bytes: &[u8]) -> Self {
        let format = match picture_type(bytes).map(|(extension, _)| extension) {
            Some("bmp") => PictureFormat::Bmp,
            Some("jpeg") => PictureFormat::Jpeg,
            Some("gif") => PictureFormat::Gif,
            Some("png") => PictureFormat::Png,
            _ => PictureFormat::Unknown,
        };
        Self {
            format,
            bytes: bytes.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureFormat {
    Bmp,
    Jpeg,
    Gif,
    Png,
    /// Drawings (.wmf and .emf), icons, and what is none of these.
    Unknown,
}

/// Makes an enum that the file and VBA have the same numbers for.
macro_rules! numbered {
    ($($(#[$doc:meta])* $name:ident { $($(#[$note:meta])* $case:ident = $number:literal),+ $(,)? })+) => {$(
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[$note])* $case = $number),+
        }

        impl $name {
            /// The number that VBA has for it.
            pub fn number(self) -> i32 {
                self as i32
            }

            pub fn from_number(number: i32) -> Option<Self> {
                match number {
                    $($number => Some(Self::$case),)+
                    _ => None,
                }
            }
        }
    )+};
}

numbered! {
    /// Where the window of a form opens.
    StartUpPosition {
        /// At the place that the form names.
        Manual = 0,
        CenterOwner = 1,
        CenterScreen = 2,
        WindowsDefault = 3,
    }
    TextAlign { Left = 1, Center = 2, Right = 3 }
    SpecialEffect { Flat = 0, Raised = 1, Sunken = 2, Etched = 3, Bump = 6 }
    ScrollBars { None = 0, Horizontal = 1, Vertical = 2, Both = 3 }
    ListStyle {
        Plain = 0,
        /// Each row has an option button or a check box.
        Option = 1,
    }
    /// How typing finds a row.
    MatchEntry { FirstLetter = 0, Complete = 1, None = 2 }
    MultiSelect {
        Single = 0,
        /// A click or Space turns a row on or off.
        Multi = 1,
        /// With Shift and Control, as in a list of files.
        Extended = 2,
    }
    ShowDropButton { Never = 0, Focus = 1, Always = 2 }
    Orientation {
        /// Along the longer side.
        Auto = -1,
        Vertical = 0,
        Horizontal = 1,
    }
    /// The side that the tabs are on.
    TabSide { Top = 0, Bottom = 1, Left = 2, Right = 3 }
    TabStyle { Tabs = 0, Buttons = 1, None = 2 }
    PictureAlign { TopLeft = 0, TopRight = 1, Center = 2, BottomLeft = 3, BottomRight = 4 }
    PictureSizeMode {
        /// In its own size, cut off at the edges.
        Clip = 0,
        Stretch = 1,
        /// As large as fits without changing its shape.
        Zoom = 3,
    }
    /// The side of the caption that the picture is on, and how the two line up.
    PicturePosition {
        LeftTop = 0,
        LeftCenter = 1,
        LeftBottom = 2,
        RightTop = 3,
        RightCenter = 4,
        RightBottom = 5,
        AboveLeft = 6,
        AboveCenter = 7,
        AboveRight = 8,
        BelowLeft = 9,
        BelowCenter = 10,
        BelowRight = 11,
        Center = 12,
    }
}
