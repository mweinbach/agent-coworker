//! Reads the controls that have no others inside.

use super::block::{
    Block, Bytes, CONTROL, Result, letter, picture, points, set, set_color, size, text_font,
};
use super::model::{
    Choice, Control, ControlKind, List, MatchEntry, MultiSelect, Orientation, PictureAlign,
    PicturePosition, PictureSizeMode, ScrollBars, ShowDropButton, SpecialEffect, Tab, TabSide,
    TabStyle, TextBox,
};

/// The bits of the settings that many controls keep in one number.
pub(super) mod bits {
    pub const ENABLED: u32 = 1 << 1;
    pub const LOCKED: u32 = 1 << 2;
    pub const OPAQUE: u32 = 1 << 3;
    pub const COLUMN_HEADS: u32 = 1 << 10;
    pub const INTEGRAL_HEIGHT: u32 = 1 << 11;
    pub const MATCH_REQUIRED: u32 = 1 << 12;
    pub const CAPTION_LEFT: u32 = 1 << 13;
    pub const EDITABLE: u32 = 1 << 14;
    pub const ENTER_MAKES_LINE: u32 = 1 << 20;
    pub const RECALLS_SELECTION: u32 = 1 << 21;
    pub const TAB_TYPES_TAB: u32 = 1 << 22;
    pub const WORD_WRAP: u32 = 1 << 23;
    pub const AUTO_SIZE: u32 = 1 << 28;
    pub const HIDE_SELECTION: u32 = 1 << 29;
    pub const AUTO_TAB: u32 = 1 << 30;
    pub const MULTI_LINE: u32 = 1 << 31;
}

/// How the pictures next to a caption are saved, in the order of [`PicturePosition`].
pub(super) const PICTURE_POSITIONS: [u32; 13] = [
    0x0002_0000,
    0x0005_0003,
    0x0008_0006,
    0x0000_0002,
    0x0003_0005,
    0x0006_0008,
    0x0006_0000,
    0x0007_0001,
    0x0008_0002,
    0x0000_0006,
    0x0001_0007,
    0x0002_0008,
    0x0004_0004,
];

/// Fills in a control from its part of the "o" stream. The kind of the control is known, except
/// that `is_any_text` leaves it to the bytes which of the text controls it is.
pub(super) fn read(control: &mut Control, bytes: &[u8], is_any_text: bool) -> Result<()> {
    let from = &mut Bytes(bytes);
    match &control.kind {
        ControlKind::Label => label(control, from),
        ControlKind::CommandButton(_) => command_button(control, from),
        ControlKind::Image(_) => image(control, from),
        ControlKind::ScrollBar(_) => range(control, from, true),
        ControlKind::SpinButton(_) => range(control, from, false),
        ControlKind::TabStrip(_) => tab_strip(control, from),
        _ => text_control(control, from, is_any_text),
    }
}

fn set_bits(control: &mut Control, number: Option<u32>) {
    let Some(number) = number else { return };
    let has = |bit| number & bit != 0;
    control.is_enabled = has(bits::ENABLED);
    control.is_locked = has(bits::LOCKED);
    control.look.is_opaque = has(bits::OPAQUE);
    control.word_wrap = has(bits::WORD_WRAP);
    control.auto_size = has(bits::AUTO_SIZE);
    match &mut control.kind {
        ControlKind::TextBox(text) => {
            text.is_multi_line = has(bits::MULTI_LINE);
            text.enter_makes_line = has(bits::ENTER_MAKES_LINE);
            text.recalls_selection = has(bits::RECALLS_SELECTION);
            text.tab_types_tab = has(bits::TAB_TYPES_TAB);
            text.auto_tab = has(bits::AUTO_TAB);
            text.hide_selection = has(bits::HIDE_SELECTION);
            text.integral_height = has(bits::INTEGRAL_HEIGHT);
        }
        ControlKind::ComboBox(list) | ControlKind::ListBox(list) => {
            list.column_heads = has(bits::COLUMN_HEADS);
            list.match_required = has(bits::MATCH_REQUIRED);
            list.recalls_selection = has(bits::RECALLS_SELECTION);
            list.integral_height = has(bits::INTEGRAL_HEIGHT);
        }
        ControlKind::CheckBox(choice)
        | ControlKind::OptionButton(choice)
        | ControlKind::ToggleButton(choice) => choice.is_caption_left = has(bits::CAPTION_LEFT),
        _ => {}
    }
}

fn set_size(control: &mut Control, found: Option<(i32, i32)>) {
    if let Some(found) = found {
        (control.width, control.height) = size(found);
    }
}

fn set_font(control: &mut Control, from: &mut Bytes) -> Result<()> {
    (control.look.font, control.text_align) = text_font(from)?;
    Ok(())
}

fn picture_position(number: u32) -> Option<PicturePosition> {
    let place = PICTURE_POSITIONS.iter().position(|p| *p == number)?;
    PicturePosition::from_number(place as i32)
}

fn command_button(control: &mut Control, from: &mut Bytes) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 4)?;
    set_color(&mut control.look.fore_color, block.long(0)?);
    set_color(&mut control.look.back_color, block.long(1)?);
    set_bits(control, block.long(2)?);
    let caption = block.long(3)?;
    if let Some(position) = block.long(4)?.and_then(picture_position) {
        control.picture_position = position;
    }
    control.look.mouse_pointer = block.byte(6)?.unwrap_or(0);
    block.short(7)?;
    control.accelerator = letter(block.short(8)?);
    if let ControlKind::CommandButton(button) = &mut control.kind {
        // The bit alone says that it is not as usual.
        button.take_focus_on_click = !block.has(9);
    }
    block.short(10)?;
    control.caption = block.text(caption)?;
    set_size(control, block.pair(5)?);
    if block.has(7) {
        control.look.picture = picture(from)?;
    }
    if block.has(10) {
        picture(from)?;
    }
    set_font(control, from)
}

fn label(control: &mut Control, from: &mut Bytes) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 4)?;
    set_color(&mut control.look.fore_color, block.long(0)?);
    set_color(&mut control.look.back_color, block.long(1)?);
    set_bits(control, block.long(2)?);
    let caption = block.long(3)?;
    if let Some(position) = block.long(4)?.and_then(picture_position) {
        control.picture_position = position;
    }
    control.look.mouse_pointer = block.byte(6)?.unwrap_or(0);
    set_color(&mut control.look.border_color, block.long(7)?);
    if let Some(border) = block.short(8)? {
        control.look.has_border = border != 0;
    }
    let effect = block.short(9)?;
    set(
        &mut control.look.special_effect,
        effect,
        SpecialEffect::from_number,
    );
    block.short(10)?;
    control.accelerator = letter(block.short(11)?);
    block.short(12)?;
    control.caption = block.text(caption)?;
    set_size(control, block.pair(5)?);
    if block.has(10) {
        control.look.picture = picture(from)?;
    }
    if block.has(12) {
        picture(from)?;
    }
    set_font(control, from)
}

fn image(control: &mut Control, from: &mut Bytes) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 4)?;
    set_color(&mut control.look.border_color, block.long(3)?);
    set_color(&mut control.look.back_color, block.long(4)?);
    if let Some(border) = block.byte(5)? {
        control.look.has_border = border != 0;
    }
    control.look.mouse_pointer = block.byte(6)?.unwrap_or(0);
    let size_mode = block.byte(7)?;
    let effect = block.byte(8)?;
    set(
        &mut control.look.special_effect,
        effect,
        SpecialEffect::from_number,
    );
    block.short(10)?;
    let align = block.byte(11)?;
    set_bits(control, block.long(13)?);
    // An image keeps this apart from the other settings.
    control.auto_size = block.has(2);
    block.short(14)?;
    set_size(control, block.pair(9)?);
    if let ControlKind::Image(fit) = &mut control.kind {
        set(&mut fit.size_mode, size_mode, PictureSizeMode::from_number);
        set(&mut fit.align, align, PictureAlign::from_number);
        fit.is_tiled = block.has(12);
    }
    if block.has(10) {
        control.look.picture = picture(from)?;
    }
    if block.has(14) {
        picture(from)?;
    }
    Ok(())
}

/// Scroll bars and spin buttons, which have the same values under different bits.
fn range(control: &mut Control, from: &mut Bytes, is_scroll_bar: bool) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 4)?;
    set_color(&mut control.look.fore_color, block.long(0)?);
    set_color(&mut control.look.back_color, block.long(1)?);
    set_bits(control, block.long(2)?);
    if is_scroll_bar {
        control.look.mouse_pointer = block.byte(4)?.unwrap_or(0);
    }
    let [min, max, value] = [block.long(5)?, block.long(6)?, block.long(7)?];
    // Whether each of the two buttons is on, which the settings above say already.
    let first = if is_scroll_bar { 9 } else { 8 };
    block.long(first)?;
    block.long(first + 1)?;
    let small = block.long(first + 2)?;
    let large = if is_scroll_bar { block.long(12)? } else { None };
    let orientation = block.long(if is_scroll_bar { 13 } else { 11 })?;
    let thumb = if is_scroll_bar {
        block.short(14)?
    } else {
        None
    };
    let delay = block.long(if is_scroll_bar { 15 } else { 12 })?;
    let icon = if is_scroll_bar { 16 } else { 13 };
    block.short(icon)?;
    if !is_scroll_bar {
        control.look.mouse_pointer = block.byte(14)?.unwrap_or(0);
    }
    set_size(control, block.pair(3)?);
    if let ControlKind::ScrollBar(range) | ControlKind::SpinButton(range) = &mut control.kind {
        let numbers = [
            (&mut range.min, min),
            (&mut range.max, max),
            (&mut range.value, value),
            (&mut range.small_change, small),
            (&mut range.large_change, large),
        ];
        for (target, number) in numbers {
            if let Some(number) = number {
                *target = number as i32;
            }
        }
        // Less than the least is more than the most in a range that is turned around.
        let (low, high) = (range.min.min(range.max), range.min.max(range.max));
        range.value = range.value.clamp(low, high);
        let orientation = orientation.map(|n| n as i32);
        set(
            &mut range.orientation,
            orientation,
            Orientation::from_number,
        );
        range.delay = delay.unwrap_or(range.delay);
        range.is_thumb_proportional = thumb != Some(0);
    }
    if block.has(icon) {
        picture(from)?;
    }
    Ok(())
}

fn tab_strip(control: &mut Control, from: &mut Bytes) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 4)?;
    let selected = block.long(0)?;
    set_color(&mut control.look.back_color, block.long(1)?);
    set_color(&mut control.look.fore_color, block.long(2)?);
    let captions = block.long(5)?;
    control.look.mouse_pointer = block.byte(6)?.unwrap_or(0);
    let side = block.long(8)?;
    let style = block.long(9)?;
    let tab_width = block.long(11)?;
    let tab_height = block.long(12)?;
    let tips = block.long(15)?;
    let names = block.long(17)?;
    set_bits(control, block.long(18)?);
    block.long(20)?;
    let tags = block.long(21)?;
    let flag_count = block.long(22)?.unwrap_or(0) as usize;
    let accelerators = block.long(23)?;
    block.short(24)?;
    set_size(control, block.pair(4)?);
    let captions = block.texts(captions)?;
    let tips = block.texts(tips)?;
    let names = block.texts(names)?;
    let tags = block.texts(tags)?;
    let accelerators = block.texts(accelerators)?;
    if block.has(24) {
        picture(from)?;
    }
    if block.has(19) {
        set_font(control, from)?;
    }

    let count = captions.len().max(names.len());
    let text = |texts: &[String], i: usize| texts.get(i).cloned().unwrap_or_default();
    let mut tabs: Vec<Tab> = (0..count)
        .map(|i| Tab {
            caption: text(&captions, i),
            control_tip: text(&tips, i),
            tag: text(&tags, i),
            accelerator: accelerators.get(i).and_then(|a| a.chars().next()),
            ..Tab::new(&text(&names, i))
        })
        .collect();
    for tab in tabs.iter_mut().take(flag_count) {
        let flags = from.long()?;
        tab.is_visible = flags & 1 != 0;
        tab.is_enabled = flags & 2 != 0;
    }
    if let ControlKind::TabStrip(strip) = &mut control.kind {
        let length =
            |number: Option<u32>| number.map_or(0.0, |n| points(i32::try_from(n).unwrap_or(0)));
        strip.look.selected = selected
            .map(|n| n as usize)
            .filter(|place| *place < tabs.len());
        set(&mut strip.look.side, side, TabSide::from_number);
        set(&mut strip.look.style, style, TabStyle::from_number);
        strip.look.is_multi_row = block.has(10);
        strip.look.tab_width = length(tab_width);
        strip.look.tab_height = length(tab_height);
        strip.look.shows_tips = !block.has(13);
        strip.tabs = tabs;
    }
    Ok(())
}

/// Text boxes, lists, check boxes, option buttons, and toggle buttons.
fn text_control(control: &mut Control, from: &mut Bytes, is_any_text: bool) -> Result<()> {
    let mut block = Block::open(from, CONTROL, 8)?;
    let settings = block.long(0)?;
    let back_color = block.long(1)?;
    let fore_color = block.long(2)?;
    let max_length = block.long(3)?.unwrap_or(0);
    let border = block.byte(4)?;
    let bars = block.byte(5)?;
    let style = block.byte(6)?;
    let pointer = block.byte(7)?;
    let password = block.short(9)?;
    let list_width = block.long(10)?;
    let bound_column = block.short(11)?;
    let text_column = block.short(12)?;
    let column_count = block.short(13)?;
    let list_rows = block.short(14)?;
    let width_count = block.short(15)?.unwrap_or(0);
    let match_entry = block.byte(16)?;
    let list_style = block.byte(17)?;
    let show_button = block.byte(18)?;
    block.byte(20)?;
    let multi_select = block.byte(21)?;
    let value = block.long(22)?;
    let caption = block.long(23)?;
    let position = block.long(24)?;
    let border_color = block.long(25)?;
    let effect = block.long(26)?;
    block.short(27)?;
    block.short(28)?;
    let accelerator = block.short(29)?;
    let group = block.long(32)?;
    let found_size = block.pair(8)?;

    if is_any_text {
        control.kind = match style {
            Some(2) => ControlKind::ListBox(List::default()),
            Some(3 | 7) => ControlKind::ComboBox(List::default()),
            Some(4) => ControlKind::CheckBox(Choice::default()),
            Some(5) => ControlKind::OptionButton(Choice::default()),
            Some(6) => ControlKind::ToggleButton(Choice::default()),
            _ => ControlKind::TextBox(TextBox::default()),
        };
    }
    set_bits(control, settings);
    set_size(control, found_size);
    control.value = block.text(value)?;
    control.caption = block.text(caption)?;
    let group_name = block.text(group)?;
    control.accelerator = letter(accelerator);
    if let Some(position) = position.and_then(picture_position) {
        control.picture_position = position;
    }
    let look = &mut control.look;
    set_color(&mut look.back_color, back_color);
    set_color(&mut look.fore_color, fore_color);
    set_color(&mut look.border_color, border_color);
    set(&mut look.special_effect, effect, SpecialEffect::from_number);
    look.mouse_pointer = pointer.unwrap_or(0);
    if let Some(border) = border {
        look.has_border = border != 0;
    }
    if block.has(27) {
        picture(from)?;
    }
    if block.has(28) {
        look.picture = picture(from)?;
    }
    set_font(control, from)?;

    match &mut control.kind {
        ControlKind::TextBox(text) => {
            text.max_length = max_length;
            text.password_char = letter(password);
            set(&mut text.scroll_bars, bars, ScrollBars::from_number);
        }
        ControlKind::ComboBox(list) | ControlKind::ListBox(list) => {
            list.is_drop_down_list = style == Some(7);
            list.max_length = max_length;
            list.list_width = points(i32::try_from(list_width.unwrap_or(0)).unwrap_or(0));
            list.bound_column = bound_column.unwrap_or(list.bound_column);
            list.text_column = text_column.map_or(-1, |n| (n as i16).max(-1));
            list.column_count = column_count.map_or(1, |n| (n as i16).max(-1));
            list.list_rows = list_rows.unwrap_or(list.list_rows);
            set(&mut list.match_entry, match_entry, MatchEntry::from_number);
            set(
                &mut list.list_style,
                list_style,
                super::ListStyle::from_number,
            );
            set(
                &mut list.show_drop_button,
                show_button,
                ShowDropButton::from_number,
            );
            set(
                &mut list.multi_select,
                multi_select,
                MultiSelect::from_number,
            );
            for _ in 0..width_count {
                let width = Block::open(from, CONTROL, 4)?.long(0)?;
                let width = width.map(|w| w as i32).filter(|w| *w >= 0);
                list.column_widths.push(width.map(points));
            }
        }
        ControlKind::CheckBox(choice)
        | ControlKind::OptionButton(choice)
        | ControlKind::ToggleButton(choice) => {
            choice.group_name = group_name;
            // The number for lists has this meaning here.
            choice.is_triple_state = multi_select == Some(MultiSelect::Multi as u8);
        }
        _ => {}
    }
    Ok(())
}
