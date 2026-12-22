//! Saves a form in the way that [`super::read_forms`] reads it, for samples and tests.

use std::io::{Cursor, Error, Result, Write as _};
use std::path::Path;

use super::area::{
    AREA_ENABLED, CANCEL_BUTTON, DEFAULT_BUTTON, FIRST_CLASS, IN_STREAM, TAB_STOP, USUAL_SITE,
    VISIBLE,
};
use super::block::{CONTROL, FONT_ID, FORM, ONE_BYTE, PICTURE_ID, PICTURE_MARK, SITE};
use super::leaf::{PICTURE_POSITIONS, bits};
use super::model::{
    Control, ControlKind, DEFAULT_SURFACE_SIZE, Font, Form, List, Look, MultiPage, MultiSelect,
    Orientation, PictureAlign, PictureSizeMode, Range, SpecialEffect, Surface, Tab, TabLook,
    TabStrip, TextAlign,
};
use super::{FRAME_TEXT, frame_text};

type File = cfb::CompoundFile<Cursor<Vec<u8>>>;

/// The settings that a number for several of them always has.
const FIXED_BITS: u32 = 1 | 1 << 4;
/// These keep selections as they usually are.
const SELECTION_BITS: u32 = 1 << 26 | 1 << 27;
/// Pages and frames hand on the controls inside.
const HOLDS_CONTROLS: u32 = 1 << 18;

fn hundredths(points: f32) -> i32 {
    (f64::from(points) * 2540.0 / 72.0).round() as i32
}

/// The values of one block. They must be given in the order of the file, and those that are as
/// usual are left out.
#[derive(Default)]
struct Block {
    mask: u64,
    short: Vec<u8>,
    long: Vec<u8>,
}

impl Block {
    fn flag(&mut self, bit: u32, is_set: bool) {
        self.mask |= u64::from(is_set) << bit;
    }

    /// Adds a value of one, two, or four bytes.
    fn put<const N: usize>(&mut self, bit: u32, bytes: [u8; N]) {
        self.flag(bit, true);
        self.short.resize(self.short.len().next_multiple_of(N), 0);
        self.short.extend(bytes);
    }

    fn byte(&mut self, bit: u32, value: i32, usual: i32) {
        if value != usual {
            self.put(bit, [value as u8]);
        }
    }

    fn short(&mut self, bit: u32, value: u16, usual: u16) {
        if value != usual {
            self.put(bit, value.to_le_bytes());
        }
    }

    fn long(&mut self, bit: u32, value: u32, usual: u32) {
        if value != usual {
            self.put(bit, value.to_le_bytes());
        }
    }

    /// The mark for a picture or a font that follows the block.
    fn mark(&mut self, bit: u32, is_there: bool) {
        self.short(bit, if is_there { 0xFFFF } else { 0 }, 0);
    }

    /// The length of a text. The text itself comes later, with [`Self::text`].
    fn length(&mut self, bit: u32, text: &str) {
        let (bytes, is_one_byte) = encode(text);
        let flag = if is_one_byte { ONE_BYTE } else { 0 };
        self.long(bit, bytes.len() as u32 | flag, 0);
    }

    fn text(&mut self, text: &str) {
        self.long.extend(encode(text).0);
        self.pad();
    }

    fn pad(&mut self) {
        self.long.resize(self.long.len().next_multiple_of(4), 0);
    }

    fn pair(&mut self, bit: u32, (first, second): (f32, f32)) {
        self.flag(bit, true);
        self.long.extend(hundredths(first).to_le_bytes());
        self.long.extend(hundredths(second).to_le_bytes());
    }

    fn finish(mut self, version: u16, mask_size: usize) -> Result<Vec<u8>> {
        self.short.resize(self.short.len().next_multiple_of(4), 0);
        let size = mask_size + self.short.len() + self.long.len();
        let size = u16::try_from(size).map_err(|_| Error::other("A control has too much text."))?;
        let mut out = Vec::new();
        out.extend(version.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(&self.mask.to_le_bytes()[..mask_size]);
        out.extend(self.short);
        out.extend(self.long);
        Ok(out)
    }
}

/// The bytes of a text, and whether each letter has only one.
fn encode(text: &str) -> (Vec<u8>, bool) {
    let letters: Vec<u16> = text.encode_utf16().collect();
    let bytes: Option<Vec<u8>> = letters.iter().map(|l| u8::try_from(*l).ok()).collect();
    match bytes {
        Some(bytes) if !bytes.is_empty() => (bytes, true),
        _ => (
            letters.iter().flat_map(|l| l.to_le_bytes()).collect(),
            false,
        ),
    }
}

/// Texts in a row, each with its own length.
fn encode_all<'t>(texts: impl Iterator<Item = &'t str>) -> Vec<u8> {
    let mut out = Vec::new();
    for text in texts {
        let (bytes, is_one_byte) = encode(text);
        let count = if is_one_byte {
            bytes.len()
        } else {
            bytes.len() / 2
        };
        let flag = if is_one_byte { ONE_BYTE } else { 0 };
        out.extend((count as u32 | flag).to_le_bytes());
        out.extend(bytes);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn letter(letter: Option<char>) -> u16 {
    letter.map_or(0, |letter| letter as u16)
}

fn picture(look: &Look) -> Vec<u8> {
    let Some(picture) = &look.picture else {
        return Vec::new();
    };
    let mut out = PICTURE_ID.to_vec();
    out.extend(PICTURE_MARK.to_le_bytes());
    out.extend((picture.bytes.len() as u32).to_le_bytes());
    out.extend(picture.bytes.iter());
    out
}

fn font_flags(font: &Font) -> u32 {
    u32::from(font.is_italic) << 1
        | u32::from(font.is_underlined) << 2
        | u32::from(font.is_struck) << 3
}

fn form_font(font: &Font) -> Vec<u8> {
    let mut out = FONT_ID.to_vec();
    out.push(1);
    out.extend(u16::from(font.char_set).to_le_bytes());
    out.push(font_flags(font) as u8);
    out.extend(font.weight.to_le_bytes());
    out.extend(((font.size * 10_000.0).round() as u32).to_le_bytes());
    // A name has no more letters than this in a file.
    let name: Vec<u8> = font.name.bytes().take(31).collect();
    out.push(name.len() as u8);
    out.extend(name);
    out
}

fn text_font(control: &Control) -> Result<Vec<u8>> {
    let (font, usual) = (&control.look.font, Font::default());
    let is_other_name = font.name != usual.name;
    let mut block = Block::default();
    if is_other_name {
        block.length(0, &font.name);
    }
    let bold = u32::from(font.is_bold());
    block.long(1, font_flags(font) | bold, 0);
    block.long(2, (font.size * 20.0).round() as u32, 160);
    block.byte(4, font.char_set.into(), usual.char_set.into());
    let align = match control.text_align {
        TextAlign::Left => 1,
        TextAlign::Right => 2,
        TextAlign::Center => 3,
    };
    block.byte(6, align, 1);
    block.short(7, font.weight, usual.weight);
    if is_other_name {
        block.text(&font.name);
    }
    block.finish(CONTROL, 4)
}

/// The settings that a control keeps in one number.
fn settings(control: &Control) -> u32 {
    let mut number = FIXED_BITS;
    let mut set = |bit: u32, is_set: bool| number |= if is_set { bit } else { 0 };
    set(bits::ENABLED, control.is_enabled);
    set(bits::LOCKED, control.is_locked);
    set(bits::OPAQUE, control.look.is_opaque);
    set(bits::WORD_WRAP, control.word_wrap);
    let is_image = matches!(control.kind, ControlKind::Image(_));
    set(bits::AUTO_SIZE, control.auto_size && !is_image);
    if control.kind.is_text() {
        set(SELECTION_BITS, true);
    }
    match &control.kind {
        ControlKind::TextBox(text) => {
            set(bits::EDITABLE, true);
            set(bits::MULTI_LINE, text.is_multi_line);
            set(bits::ENTER_MAKES_LINE, text.enter_makes_line);
            set(bits::RECALLS_SELECTION, text.recalls_selection);
            set(bits::TAB_TYPES_TAB, text.tab_types_tab);
            set(bits::AUTO_TAB, text.auto_tab);
            set(bits::HIDE_SELECTION, text.hide_selection);
            set(bits::INTEGRAL_HEIGHT, text.integral_height);
        }
        ControlKind::ComboBox(list) | ControlKind::ListBox(list) => {
            let is_combo = matches!(control.kind, ControlKind::ComboBox(_));
            set(bits::EDITABLE, is_combo && !list.is_drop_down_list);
            set(bits::COLUMN_HEADS, list.column_heads);
            set(bits::MATCH_REQUIRED, list.match_required);
            set(bits::RECALLS_SELECTION, list.recalls_selection);
            set(bits::HIDE_SELECTION, true);
            set(bits::INTEGRAL_HEIGHT, list.integral_height);
        }
        ControlKind::CheckBox(choice)
        | ControlKind::OptionButton(choice)
        | ControlKind::ToggleButton(choice) => {
            set(bits::CAPTION_LEFT, choice.is_caption_left);
            set(bits::HIDE_SELECTION | bits::INTEGRAL_HEIGHT, true);
        }
        _ => {}
    }
    number
}

/// The settings that a control of the same kind has when its file says nothing.
fn usual_settings(control: &Control) -> u32 {
    match control.kind {
        ControlKind::Label => 0x0080_001B,
        _ if control.kind.is_text() => 0x2C80_081B,
        _ => 0x0000_001B,
    }
}

fn position(control: &Control) -> u32 {
    PICTURE_POSITIONS[control.picture_position as usize]
}

const USUAL_POSITION: u32 = PICTURE_POSITIONS[7];

/// The bytes of a control that has no others inside.
fn leaf(control: &Control) -> Result<Vec<u8>> {
    match &control.kind {
        ControlKind::Label => label(control),
        ControlKind::CommandButton(button) => command_button(control, button.take_focus_on_click),
        ControlKind::Image(_) => image(control),
        ControlKind::ScrollBar(range) => scroll_bar(control, range),
        ControlKind::SpinButton(range) => spin_button(control, range),
        ControlKind::TabStrip(strip) => tab_strip(control, strip),
        _ => text_control(control),
    }
}

fn command_button(control: &Control, takes_focus: bool) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let mut block = Block::default();
    block.long(0, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, settings(control), usual_settings(control));
    block.length(3, &control.caption);
    block.long(4, position(control), USUAL_POSITION);
    block.byte(6, look.mouse_pointer.into(), 0);
    block.mark(7, look.picture.is_some());
    block.short(8, letter(control.accelerator), 0);
    block.flag(9, !takes_focus);
    block.text(&control.caption);
    block.pair(5, (control.width, control.height));
    let mut out = block.finish(CONTROL, 4)?;
    out.extend(picture(look));
    out.extend(text_font(control)?);
    Ok(out)
}

fn label(control: &Control) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let mut block = Block::default();
    block.long(0, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, settings(control), usual_settings(control));
    block.length(3, &control.caption);
    block.long(4, position(control), USUAL_POSITION);
    block.byte(6, look.mouse_pointer.into(), 0);
    block.long(7, look.border_color.to_ole(), usual.border_color.to_ole());
    block.short(8, look.has_border.into(), 0);
    block.short(9, look.special_effect as u16, 0);
    block.mark(10, look.picture.is_some());
    block.short(11, letter(control.accelerator), 0);
    block.text(&control.caption);
    block.pair(5, (control.width, control.height));
    let mut out = block.finish(CONTROL, 4)?;
    out.extend(picture(look));
    out.extend(text_font(control)?);
    Ok(out)
}

fn image(control: &Control) -> Result<Vec<u8>> {
    let ControlKind::Image(fit) = &control.kind else {
        return Ok(Vec::new());
    };
    let (look, usual) = (&control.look, usual_look(control));
    let mut block = Block::default();
    block.flag(2, control.auto_size);
    block.long(3, look.border_color.to_ole(), usual.border_color.to_ole());
    block.long(4, look.back_color.to_ole(), usual.back_color.to_ole());
    block.byte(5, look.has_border.into(), 1);
    block.byte(6, look.mouse_pointer.into(), 0);
    block.byte(7, fit.size_mode.number(), PictureSizeMode::Clip.number());
    block.byte(8, look.special_effect.number(), 0);
    block.mark(10, look.picture.is_some());
    block.byte(11, fit.align.number(), PictureAlign::Center.number());
    block.flag(12, fit.is_tiled);
    block.long(13, settings(control), usual_settings(control));
    block.pair(9, (control.width, control.height));
    let mut out = block.finish(CONTROL, 4)?;
    out.extend(picture(look));
    Ok(out)
}

fn scroll_bar(control: &Control, range: &Range) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let mut block = Block::default();
    block.long(0, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, settings(control), usual_settings(control));
    block.byte(4, look.mouse_pointer.into(), 0);
    block.long(5, range.min as u32, 0);
    block.long(6, range.max as u32, Range::scroll_bar().max as u32);
    block.long(7, range.value as u32, 0);
    block.long(9, control.is_enabled.into(), 1);
    block.long(10, control.is_enabled.into(), 1);
    block.long(11, range.small_change as u32, 1);
    block.long(12, range.large_change as u32, 1);
    let auto = Orientation::Auto.number() as u32;
    block.long(13, range.orientation.number() as u32, auto);
    let thumb = if range.is_thumb_proportional {
        0xFFFF
    } else {
        0
    };
    block.short(14, thumb, 0xFFFF);
    block.long(15, range.delay, 50);
    block.pair(3, (control.width, control.height));
    block.finish(CONTROL, 4)
}

fn spin_button(control: &Control, range: &Range) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let mut block = Block::default();
    block.long(0, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, settings(control), usual_settings(control));
    block.long(5, range.min as u32, 0);
    block.long(6, range.max as u32, Range::spin_button().max as u32);
    block.long(7, range.value as u32, 0);
    block.long(8, control.is_enabled.into(), 1);
    block.long(9, control.is_enabled.into(), 1);
    block.long(10, range.small_change as u32, 1);
    let auto = Orientation::Auto.number() as u32;
    block.long(11, range.orientation.number() as u32, auto);
    block.long(12, range.delay, 50);
    block.byte(14, look.mouse_pointer.into(), 0);
    block.pair(3, (control.width, control.height));
    block.finish(CONTROL, 4)
}

fn tab_strip(control: &Control, strip: &TabStrip) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let (tabs, count) = (&strip.tabs, strip.tabs.len() as u32);
    // A list that is empty for all tabs is left out.
    let list = |text: fn(&Tab) -> &str| {
        if tabs.iter().all(|tab| text(tab).is_empty()) {
            return Vec::new();
        }
        encode_all(tabs.iter().map(text))
    };
    let captions = encode_all(tabs.iter().map(|tab| tab.caption.as_str()));
    let tips = list(|tab| &tab.control_tip);
    let names = list(|tab| &tab.name);
    let tags = list(|tab| &tab.tag);
    let letters: Vec<String> = tabs
        .iter()
        .map(|tab| tab.accelerator.map(String::from).unwrap_or_default())
        .collect();
    let mut accelerators = encode_all(letters.iter().map(String::as_str));
    if letters.iter().all(String::is_empty) {
        accelerators.clear();
    }

    let mut block = Block::default();
    let selected = strip.look.selected.map_or(u32::MAX, |place| place as u32);
    block.long(0, selected, u32::MAX);
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(5, captions.len() as u32, 0);
    block.byte(6, look.mouse_pointer.into(), 0);
    block.long(8, strip.look.side.number() as u32, 0);
    block.long(9, strip.look.style.number() as u32, 0);
    block.flag(10, strip.look.is_multi_row);
    block.long(11, hundredths(strip.look.tab_width) as u32, 0);
    block.long(12, hundredths(strip.look.tab_height) as u32, 0);
    block.flag(13, !strip.look.shows_tips);
    block.long(15, tips.len() as u32, 0);
    block.long(17, names.len() as u32, 0);
    block.long(18, settings(control), usual_settings(control));
    // The font is saved with the control.
    block.flag(19, true);
    block.long(20, count, 0);
    block.long(21, tags.len() as u32, 0);
    block.long(22, count, 0);
    block.long(23, accelerators.len() as u32, 0);
    block.pair(4, (control.width, control.height));
    for list in [captions, tips, names, tags, accelerators] {
        block.long.extend(list);
    }
    let mut out = block.finish(CONTROL, 4)?;
    out.extend(text_font(control)?);
    for tab in tabs {
        let flags = u32::from(tab.is_visible) | u32::from(tab.is_enabled) << 1;
        out.extend(flags.to_le_bytes());
    }
    Ok(out)
}

/// Text boxes, lists, check boxes, option buttons, and toggle buttons.
fn text_control(control: &Control) -> Result<Vec<u8>> {
    let (look, usual) = (&control.look, usual_look(control));
    let usual_list = List::default();
    let (style, list) = match &control.kind {
        ControlKind::ListBox(list) => (2, list),
        ControlKind::ComboBox(list) if list.is_drop_down_list => (7, list),
        ControlKind::ComboBox(list) => (3, list),
        ControlKind::CheckBox(_) => (4, &usual_list),
        ControlKind::OptionButton(_) => (5, &usual_list),
        ControlKind::ToggleButton(_) => (6, &usual_list),
        _ => (1, &usual_list),
    };
    let text = match &control.kind {
        ControlKind::TextBox(text) => Some(text),
        _ => None,
    };
    let choice = match &control.kind {
        ControlKind::CheckBox(choice)
        | ControlKind::OptionButton(choice)
        | ControlKind::ToggleButton(choice) => Some(choice),
        _ => None,
    };
    let group = choice.map_or("", |choice| choice.group_name.as_str());
    let multi_select = match choice {
        Some(choice) if choice.is_triple_state => MultiSelect::Multi,
        _ => list.multi_select,
    };
    let max_length = text.map_or(list.max_length, |text| text.max_length);

    let mut block = Block::default();
    block.long(0, settings(control), usual_settings(control));
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(3, max_length, 0);
    block.byte(4, look.has_border.into(), 0);
    block.byte(5, text.map_or(0, |text| text.scroll_bars.number()), 0);
    block.byte(6, style, 1);
    block.byte(7, look.mouse_pointer.into(), 0);
    block.short(9, letter(text.and_then(|text| text.password_char)), 0);
    block.long(10, hundredths(list.list_width) as u32, 0);
    block.short(11, list.bound_column, 1);
    block.short(12, list.text_column as u16, u16::MAX);
    block.short(13, list.column_count as u16, 1);
    block.short(14, list.list_rows, 8);
    block.short(15, list.column_widths.len() as u16, 0);
    block.byte(16, list.match_entry.number(), 2);
    block.byte(17, list.list_style.number(), 0);
    block.byte(18, list.show_drop_button.number(), 0);
    block.byte(21, multi_select.number(), 0);
    block.length(22, &control.value);
    block.length(23, &control.caption);
    block.long(24, position(control), USUAL_POSITION);
    block.long(25, look.border_color.to_ole(), usual.border_color.to_ole());
    let sunken = SpecialEffect::Sunken.number() as u32;
    block.long(26, look.special_effect.number() as u32, sunken);
    block.mark(28, look.picture.is_some());
    block.short(29, letter(control.accelerator), 0);
    // Always there, and without a meaning.
    block.flag(31, true);
    block.length(32, group);
    block.pair(8, (control.width, control.height));
    block.text(&control.value);
    block.text(&control.caption);
    block.text(group);
    let mut out = block.finish(CONTROL, 8)?;
    out.extend(picture(look));
    out.extend(text_font(control)?);
    for width in &list.column_widths {
        let mut column = Block::default();
        let width = width.map_or(-1, hundredths);
        column.long(0, width as u32, u32::MAX);
        out.extend(column.finish(CONTROL, 4)?);
    }
    Ok(out)
}

fn usual_look(control: &Control) -> Look {
    Control::new("", control.kind.clone()).look
}

/// What a form, a frame, a page, and a multipage have in common.
struct Area<'c> {
    caption: &'c str,
    size: (f32, f32),
    is_enabled: bool,
    look: &'c Look,
    surface: &'c Surface,
    controls: &'c [Control],
}

fn area_bytes(area: &Area, sites: &[Vec<u8>], classes: &[&str]) -> Result<Vec<u8>> {
    let (look, surface) = (area.look, area.surface);
    let usual = Control::new("", ControlKind::Frame(Surface::default())).look;
    let mut block = Block::default();
    block.long(1, look.back_color.to_ole(), usual.back_color.to_ole());
    block.long(2, look.fore_color.to_ole(), usual.fore_color.to_ole());
    block.long(3, sites.len() as u32, 0);
    let enabled = if area.is_enabled { AREA_ENABLED } else { 0 };
    block.long(6, enabled, AREA_ENABLED);
    block.byte(7, look.has_border.into(), 0);
    block.byte(8, look.mouse_pointer.into(), 0);
    let bars = surface.scroll_bars.number()
        | surface.keep_scroll_bars.number() << 2
        | i32::from(surface.is_scroll_bar_left) << 4;
    block.byte(9, bars, 12);
    block.byte(16, if surface.is_tab_kept_inside { 2 } else { 0 }, 0);
    block.byte(17, look.special_effect.number(), 0);
    block.long(18, look.border_color.to_ole(), usual.border_color.to_ole());
    block.length(19, area.caption);
    let has_font = look.font != usual.font;
    block.mark(20, has_font);
    block.mark(21, look.picture.is_some());
    block.long(22, surface.zoom.into(), 100);
    let fit = surface.picture_fit;
    block.byte(23, fit.align.number(), PictureAlign::Center.number());
    block.flag(24, fit.is_tiled);
    block.byte(25, fit.size_mode.number(), PictureSizeMode::Clip.number());
    // The space for drawing, which every form names.
    block.long(27, 32_000, 0);
    if area.size != DEFAULT_SURFACE_SIZE {
        block.pair(10, area.size);
    }
    let scroll_size = (surface.scroll_width, surface.scroll_height);
    if scroll_size != DEFAULT_SURFACE_SIZE {
        block.pair(11, scroll_size);
    }
    let scrolled = (surface.scroll_left, surface.scroll_top);
    if scrolled != (0.0, 0.0) {
        block.pair(12, scrolled);
    }
    block.text(area.caption);
    let mut out = block.finish(FORM, 4)?;
    if has_font {
        out.extend(form_font(&look.font));
    }
    out.extend(picture(look));

    out.extend((classes.len() as u16).to_le_bytes());
    for class in classes {
        out.extend(class_bytes(class)?);
    }
    // All of them are controls right on this area. One entry counts up to 127.
    let mut list = Vec::new();
    for group in sites.chunks(127) {
        list.extend([0, 0x80 | group.len() as u8, 1]);
    }
    list.resize(list.len().next_multiple_of(4), 0);
    list.extend(sites.iter().flatten());
    out.extend((sites.len() as u32).to_le_bytes());
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(list);
    Ok(out)
}

/// An entry of the table of classes with nothing but the class id.
fn class_bytes(class: &str) -> Result<Vec<u8>> {
    let id = uuid::Uuid::parse_str(class)
        .map_err(|_| Error::other(format!("{class} is not the class id of a control.")))?;
    let mut block = Block::default();
    block.flag(0, true);
    block.long.extend(id.to_bytes_le());
    block.finish(SITE, 4)
}

/// The number that the file has for the kind of a control, unless it is in the table of classes.
fn number_of(kind: &ControlKind) -> Option<u16> {
    Some(match kind {
        ControlKind::Page(_) => 7,
        ControlKind::Image(_) => 12,
        ControlKind::Frame(_) => 14,
        ControlKind::SpinButton(_) => 16,
        ControlKind::CommandButton(_) => 17,
        ControlKind::TabStrip(_) => 18,
        ControlKind::Label => 21,
        ControlKind::TextBox(_) => 23,
        ControlKind::ListBox(_) => 24,
        ControlKind::ComboBox(_) => 25,
        ControlKind::CheckBox(_) => 26,
        ControlKind::OptionButton(_) => 27,
        ControlKind::ToggleButton(_) => 28,
        ControlKind::ScrollBar(_) => 47,
        ControlKind::MultiPage(_) => 57,
        ControlKind::Unknown(_) => return None,
    })
}

fn site(control: &Control, id: u32, class: u16, stream_size: usize) -> Result<Vec<u8>> {
    let is_area = control.kind.surface().is_some();
    let mut flags = USUAL_SITE & !(TAB_STOP | VISIBLE | IN_STREAM);
    let mut set = |bit: u32, is_set: bool| flags |= if is_set { bit } else { 0 };
    set(TAB_STOP, control.is_tab_stop);
    set(VISIBLE, control.is_visible);
    set(IN_STREAM, !is_area);
    set(HOLDS_CONTROLS, is_area);
    if let ControlKind::CommandButton(button) = &control.kind {
        set(DEFAULT_BUTTON, button.is_default);
        set(CANCEL_BUTTON, button.is_cancel);
    }
    let mut block = Block::default();
    block.length(0, &control.name);
    block.length(1, &control.tag);
    block.long(2, id, 0);
    block.long(4, flags, USUAL_SITE);
    block.long(5, stream_size as u32, 0);
    block.short(6, control.tab_index as u16, u16::MAX);
    block.short(7, class, FIRST_CLASS - 1);
    block.length(11, &control.control_tip);
    block.length(13, &control.control_source);
    block.length(14, &control.row_source);
    block.text(&control.name);
    block.text(&control.tag);
    if (control.left, control.top) != (0.0, 0.0) {
        block.pair(8, (control.left, control.top));
    }
    block.text(&control.control_tip);
    block.text(&control.control_source);
    block.text(&control.row_source);
    block.finish(SITE, 4)
}

fn put(file: &mut File, path: &Path, bytes: &[u8]) -> Result<()> {
    file.create_stream(path)?.write_all(bytes)
}

/// Saves an area and all that is inside. Its storage is there already.
fn write_area(file: &mut File, storage: &Path, area: &Area) -> Result<()> {
    let mut sites = Vec::new();
    let mut classes = Vec::new();
    let mut objects = Vec::new();
    for (id, control) in (1..).zip(area.controls) {
        let class = match (&control.kind, number_of(&control.kind)) {
            (_, Some(number)) => number,
            (ControlKind::Unknown(class), None) => {
                classes.push(class.as_str());
                FIRST_CLASS + (classes.len() - 1) as u16
            }
            _ => FIRST_CLASS - 1,
        };
        let is_unreadable = matches!(control.kind, ControlKind::Unknown(_));
        let own = if let Some(surface) = control.kind.surface() {
            write_inner(file, &storage.join(format!("i{id:02}")), control, surface)?;
            Vec::new()
        } else if is_unreadable && !control.kind.is_text() {
            Vec::new()
        } else {
            leaf(control)?
        };
        sites.push(site(control, id, class, own.len())?);
        objects.extend(own);
    }
    put(
        file,
        &storage.join("f"),
        &area_bytes(area, &sites, &classes)?,
    )?;
    put(file, &storage.join("o"), &objects)
}

/// Saves a frame, a page, or a multipage.
fn write_inner(
    file: &mut File,
    storage: &Path,
    control: &Control,
    surface: &Surface,
) -> Result<()> {
    file.create_storage(storage)?;
    let mut area = Area {
        caption: &control.caption,
        size: (control.width, control.height),
        is_enabled: control.is_enabled,
        look: &control.look,
        surface,
        controls: &control.children,
    };
    let ControlKind::MultiPage(pages) = &control.kind else {
        return write_area(file, storage, &area);
    };
    let mut controls = vec![strip_of(control, &pages.tabs)];
    controls.extend(control.children.iter().cloned());
    area.controls = &controls;
    write_area(file, storage, &area)?;
    put(file, &storage.join("x"), &page_order(control, pages)?)
}

/// The tab strip of a multipage.
fn strip_of(control: &Control, look: &TabLook) -> Control {
    let tabs = control.children.iter().map(|page| Tab {
        name: page.name.clone(),
        caption: page.caption.clone(),
        control_tip: page.control_tip.clone(),
        tag: page.tag.clone(),
        accelerator: page.accelerator,
        is_visible: page.is_visible,
        is_enabled: page.is_enabled,
    });
    let strip = TabStrip {
        tabs: tabs.collect(),
        look: look.clone(),
    };
    let mut strip = Control::new("TabStrip", ControlKind::TabStrip(strip));
    strip.width = control.width;
    strip.height = control.height;
    strip.look.font = control.look.font.clone();
    strip.look.back_color = control.look.back_color;
    strip.look.fore_color = control.look.fore_color;
    strip
}

/// The stream with the order of the pages. The tab strip is number 1, and the pages follow.
fn page_order(control: &Control, pages: &MultiPage) -> Result<Vec<u8>> {
    let mut out = Block::default().finish(CONTROL, 4)?;
    for page in &control.children {
        let mut block = Block::default();
        if let ControlKind::Page(page) = &page.kind {
            block.long(1, page.transition_effect, 0);
            block.long(2, page.transition_period, 0);
        }
        out.extend(block.finish(CONTROL, 4)?);
    }
    let count = control.children.len() as u32;
    let mut block = Block::default();
    block.put(1, count.to_le_bytes());
    block.long(
        2,
        pages.tabs.selected.map_or(0, |place| place as u32 + 2),
        0,
    );
    block.flag(3, !control.is_enabled);
    out.extend(block.finish(CONTROL, 4)?);
    for id in 2..count + 2 {
        out.extend(id.to_le_bytes());
    }
    Ok(out)
}

/// Adds the storage of a form to a project. `root` is what the storage with the code is in.
pub(in crate::sheets::vba) fn write_form(file: &mut File, root: &Path, form: &Form) -> Result<()> {
    let storage = root.join(&form.name);
    file.create_storage(&storage)?;
    let area = Area {
        caption: &form.caption,
        size: (form.width, form.height),
        is_enabled: form.is_enabled,
        look: &form.look,
        surface: &form.surface,
        controls: &form.controls,
    };
    write_area(file, &storage, &area)?;
    let text = frame_text::write(form);
    let (bytes, _, is_lossy) = encoding_rs::WINDOWS_1252.encode(&text);
    if is_lossy {
        return Err(Error::other(
            "The caption of a form has letters that a sample cannot hold.",
        ));
    }
    put(file, &storage.join(FRAME_TEXT), &bytes)
}
