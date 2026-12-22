//! The members of forms and controls that macros read, change, and call.

use std::rc::Rc;

use super::super::convert::{to_bool, to_double, to_long, to_text};
use super::super::designer::{
    Control, ControlKind, ListStyle, Look, MatchEntry, MultiSelect, OleColor, Orientation,
    PictureAlign, PicturePosition, PictureSizeMode, ScrollBars, ShowDropButton, SpecialEffect,
    StartUpPosition, Surface, TabLook, TabSide, TabStyle, TextAlign,
};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::objects::{Content, Object};
use super::super::value::Value;
use super::{FormState, Part, Piece, takes_focus};

/// Places and sizes above this are not taken.
const MAX_SIZE: f64 = 32_767.0;
/// The title bar and the border around a form, in points, as macros count them in its size.
const FRAME: (f32, f32) = (12.0, 29.25);

const OTHER_MAKERS: &str = "use controls of other makers in forms";

/// What a form has besides its controls and the names in its module.
const FORM_MEMBERS: &[&str] = &[
    "activecontrol",
    "backcolor",
    "bordercolor",
    "borderstyle",
    "caption",
    "controls",
    "cycle",
    "drawbuffer",
    "enabled",
    "font",
    "forecolor",
    "height",
    "hide",
    "insideheight",
    "insidewidth",
    "keepscrollbarsvisible",
    "left",
    "mousepointer",
    "move",
    "name",
    "picture",
    "picturealignment",
    "picturesizemode",
    "picturetiling",
    "printform",
    "repaint",
    "righttoleft",
    "scroll",
    "scrollbars",
    "scrollheight",
    "scrollleft",
    "scrolltop",
    "scrollwidth",
    "show",
    "showmodal",
    "specialeffect",
    "startupposition",
    "tag",
    "top",
    "visible",
    "width",
    "zoom",
];

pub fn is_form_member(name: &str) -> bool {
    FORM_MEMBERS.binary_search(&name).is_ok()
}

fn missing<T>() -> Res<T> {
    Err(Fault::new(438))
}

fn wrong(name: &str) -> Box<Fault> {
    Fault::with(380, format!("\"{name}\" cannot have this value."))
}

/// One of the numbers that a member can have.
fn choice<T>(name: &str, value: &Value, from: impl Fn(i32) -> Option<T>) -> Res<T> {
    from(to_long(value)?).ok_or_else(|| wrong(name))
}

fn size(name: &str, value: &Value) -> Res<f32> {
    let size = to_double(value)?;
    if size.abs() <= MAX_SIZE {
        Ok(size as f32)
    } else {
        Err(wrong(name))
    }
}

fn text(value: &Value) -> Res<String> {
    match value {
        Value::Null => Ok(String::new()),
        value => Ok(to_text(value)?.to_string()),
    }
}

fn count(name: &str, value: &Value) -> Res<u32> {
    u32::try_from(to_long(value)?).map_err(|_| wrong(name))
}

fn letter(value: &Value) -> Res<Option<char>> {
    Ok(to_text(value)?.chars().next())
}

pub fn color(name: &str, value: &Value) -> Res<OleColor> {
    OleColor::from_ole(to_long(value)? as u32).ok_or_else(|| wrong(name))
}

fn single(value: f32) -> Res {
    Ok(Value::Single(value))
}

/// Joins the widths of columns as macros write them.
fn widths_text(widths: &[Option<f32>]) -> String {
    let one = |w: &Option<f32>| w.map_or(String::new(), |w| format!("{w} pt"));
    widths.iter().map(one).collect::<Vec<_>>().join(";")
}

fn widths(name: &str, text: &str) -> Res<Vec<Option<f32>>> {
    let one = |part: &str| {
        let part = part.trim().to_lowercase();
        let split = part.find(|c: char| !matches!(c, '0'..='9' | '.' | '-'));
        let (number, unit) = part.split_at(split.unwrap_or(part.len()));
        if number.is_empty() {
            return Ok(None);
        }
        let factor = match unit.trim() {
            "" | "pt" => 1.0,
            "in" | "\"" => 72.0,
            "cm" => 72.0 / 2.54,
            _ => return Err(wrong(name)),
        };
        let width: f32 = number.parse().map_err(|_| wrong(name))?;
        // Minus one stands for a width that fits.
        Ok((width >= 0.0).then_some((width * factor).min(MAX_SIZE as f32)))
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    text.split([';', ',']).take(256).map(one).collect()
}

fn look_get(look: &Look, name: &str) -> Option<Value> {
    Some(match name {
        "backcolor" => Value::Long(look.back_color.to_ole() as i32),
        "forecolor" => Value::Long(look.fore_color.to_ole() as i32),
        "bordercolor" => Value::Long(look.border_color.to_ole() as i32),
        "borderstyle" => Value::Long(look.has_border.into()),
        "specialeffect" => Value::Long(look.special_effect.number()),
        "backstyle" => Value::Long(look.is_opaque.into()),
        "mousepointer" => Value::Long(look.mouse_pointer.into()),
        "fontname" => look.font.name.as_str().into(),
        "fontsize" => Value::Single(look.font.size),
        "fontbold" => look.font.is_bold().into(),
        "fontitalic" => look.font.is_italic.into(),
        "fontunderline" => look.font.is_underlined.into(),
        "fontstrikethru" => look.font.is_struck.into(),
        _ => return None,
    })
}

/// False when a look has no such member.
fn look_put(look: &mut Look, name: &str, value: &Value) -> Res<bool> {
    match name {
        "backcolor" => look.back_color = color(name, value)?,
        "forecolor" => look.fore_color = color(name, value)?,
        "bordercolor" => look.border_color = color(name, value)?,
        "borderstyle" => look.has_border = to_long(value)? != 0,
        "specialeffect" => look.special_effect = choice(name, value, SpecialEffect::from_number)?,
        "backstyle" => look.is_opaque = to_long(value)? != 0,
        "mousepointer" => look.mouse_pointer = choice(name, value, |v| u8::try_from(v).ok())?,
        "fontname" | "fontsize" | "fontbold" | "fontitalic" | "fontunderline"
        | "fontstrikethru" => return font_put(look, &name[4..], value),
        _ => return Ok(false),
    }
    Ok(true)
}

pub fn font_put(look: &mut Look, name: &str, value: &Value) -> Res<bool> {
    let font = &mut look.font;
    match name {
        "name" => font.name = text(value)?.chars().take(100).collect(),
        "size" => {
            font.size = Some(size(name, value)?)
                .filter(|s| (1.0..=1_000.0).contains(s))
                .ok_or_else(|| wrong(name))?;
        }
        "bold" => font.weight = if to_bool(value)? { 700 } else { 400 },
        "italic" => font.is_italic = to_bool(value)?,
        "underline" => font.is_underlined = to_bool(value)?,
        "strikethrough" | "strikethru" => font.is_struck = to_bool(value)?,
        "weight" => font.weight = choice(name, value, |v| u16::try_from(v).ok())?,
        "charset" => font.char_set = choice(name, value, |v| u8::try_from(v).ok())?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn surface_get(surface: &Surface, name: &str) -> Option<Value> {
    Some(match name {
        "scrollbars" => Value::Long(surface.scroll_bars.number()),
        "keepscrollbarsvisible" => Value::Long(surface.keep_scroll_bars.number()),
        "scrollwidth" => Value::Single(surface.scroll_width),
        "scrollheight" => Value::Single(surface.scroll_height),
        "scrollleft" => Value::Single(surface.scroll_left),
        "scrolltop" => Value::Single(surface.scroll_top),
        "zoom" => Value::Integer(surface.zoom as i16),
        "cycle" => Value::Long(if surface.is_tab_kept_inside { 2 } else { 0 }),
        "picturealignment" => Value::Long(surface.picture_fit.align.number()),
        "picturesizemode" => Value::Long(surface.picture_fit.size_mode.number()),
        "picturetiling" => surface.picture_fit.is_tiled.into(),
        _ => return None,
    })
}

fn surface_put(surface: &mut Surface, name: &str, value: &Value) -> Res<bool> {
    let fit = &mut surface.picture_fit;
    match name {
        "scrollbars" => surface.scroll_bars = choice(name, value, ScrollBars::from_number)?,
        "keepscrollbarsvisible" => {
            surface.keep_scroll_bars = choice(name, value, ScrollBars::from_number)?;
        }
        "scrollwidth" => surface.scroll_width = size(name, value)?.max(0.0),
        "scrollheight" => surface.scroll_height = size(name, value)?.max(0.0),
        "scrollleft" => surface.scroll_left = size(name, value)?.max(0.0),
        "scrolltop" => surface.scroll_top = size(name, value)?.max(0.0),
        "zoom" => {
            let zoom = |v: i32| u16::try_from(v).ok().filter(|v| (10..=400).contains(v));
            surface.zoom = choice(name, value, zoom)?;
        }
        "cycle" => surface.is_tab_kept_inside = to_long(value)? == 2,
        "picturealignment" => fit.align = choice(name, value, PictureAlign::from_number)?,
        "picturesizemode" => fit.size_mode = choice(name, value, PictureSizeMode::from_number)?,
        "picturetiling" => fit.is_tiled = to_bool(value)?,
        _ => return Ok(false),
    }
    Ok(true)
}

fn tabs_get(tabs: &TabLook, name: &str) -> Option<Value> {
    Some(match name {
        "taborientation" => Value::Long(tabs.side.number()),
        "style" => Value::Long(tabs.style.number()),
        "multirow" => tabs.is_multi_row.into(),
        "tabfixedwidth" => Value::Single(tabs.tab_width),
        "tabfixedheight" => Value::Single(tabs.tab_height),
        _ => return None,
    })
}

fn tabs_put(tabs: &mut TabLook, name: &str, value: &Value) -> Res<bool> {
    match name {
        "taborientation" => tabs.side = choice(name, value, TabSide::from_number)?,
        "style" => tabs.style = choice(name, value, TabStyle::from_number)?,
        "multirow" => tabs.is_multi_row = to_bool(value)?,
        "tabfixedwidth" => tabs.tab_width = size(name, value)?.max(0.0),
        "tabfixedheight" => tabs.tab_height = size(name, value)?.max(0.0),
        _ => return Ok(false),
    }
    Ok(true)
}

/// The members that only some kinds of controls have.
fn kind_get(part: &Part, name: &str) -> Option<Value> {
    let long = |v: i32| Some(Value::Long(v));
    let truth = |v: bool| Some(Value::Bool(v));
    match &part.control.kind {
        ControlKind::TextBox(own) => match name {
            "multiline" => truth(own.is_multi_line),
            "passwordchar" => Some(own.password_char.map_or(String::new(), String::from).into()),
            "maxlength" => long(own.max_length as i32),
            "scrollbars" => long(own.scroll_bars.number()),
            "enterkeybehavior" => truth(own.enter_makes_line),
            "enterfieldbehavior" => long(own.recalls_selection.into()),
            "tabkeybehavior" => truth(own.tab_types_tab),
            "autotab" => truth(own.auto_tab),
            "hideselection" => truth(own.hide_selection),
            "integralheight" => truth(own.integral_height),
            "linecount" => long(lines(&part.control.value).count() as i32),
            "curline" => {
                let before: String = part.control.value.chars().take(part.selection.0).collect();
                long(lines(&before).count() as i32 - 1)
            }
            _ => None,
        },
        ControlKind::ComboBox(own) | ControlKind::ListBox(own) => match name {
            // 0 for a box to type into, 2 for one with only the list.
            "style" => long(if own.is_drop_down_list { 2 } else { 0 }),
            "matchrequired" => truth(own.match_required),
            "enterfieldbehavior" => long(own.recalls_selection.into()),
            "maxlength" => long(own.max_length as i32),
            "liststyle" => long(own.list_style.number()),
            "matchentry" => long(own.match_entry.number()),
            "columncount" => long(own.column_count.into()),
            "columnwidths" => Some(widths_text(&own.column_widths).into()),
            "boundcolumn" => Some(Value::Integer(own.bound_column as i16)),
            "textcolumn" => Some(Value::Integer(own.text_column)),
            "listrows" => long(own.list_rows.into()),
            "listwidth" => Some(Value::Single(own.list_width)),
            "columnheads" => truth(own.column_heads),
            "multiselect" => long(own.multi_select.number()),
            "showdropbuttonwhen" => long(own.show_drop_button.number()),
            "integralheight" => truth(own.integral_height),
            "listcount" => long(part.rows.cells.len() as i32),
            "listindex" => long(part.row.map_or(-1, |r| r as i32)),
            "topindex" => long(if part.rows.cells.is_empty() {
                -1
            } else {
                part.top_row as i32
            }),
            "matchfound" => truth(part.row.is_some()),
            _ => None,
        },
        ControlKind::CheckBox(own)
        | ControlKind::OptionButton(own)
        | ControlKind::ToggleButton(own) => match name {
            "groupname" => Some(own.group_name.as_str().into()),
            "triplestate" => truth(own.is_triple_state),
            "alignment" => long((!own.is_caption_left).into()),
            _ => None,
        },
        ControlKind::CommandButton(own) => match name {
            "default" => truth(own.is_default),
            "cancel" => truth(own.is_cancel),
            "takefocusonclick" => truth(own.take_focus_on_click),
            _ => None,
        },
        ControlKind::ScrollBar(own) | ControlKind::SpinButton(own) => match name {
            "min" => long(own.min),
            "max" => long(own.max),
            "smallchange" => long(own.small_change),
            "largechange" => long(own.large_change),
            "orientation" => long(own.orientation.number()),
            "delay" => long(own.delay as i32),
            "proportionalthumb" => truth(own.is_thumb_proportional),
            _ => None,
        },
        ControlKind::MultiPage(own) => tabs_get(&own.tabs, name),
        ControlKind::TabStrip(own) => tabs_get(&own.look, name),
        ControlKind::Image(own) => match name {
            "picturealignment" => long(own.align.number()),
            "picturesizemode" => long(own.size_mode.number()),
            "picturetiling" => truth(own.is_tiled),
            _ => None,
        },
        ControlKind::Page(own) => match name {
            "transitioneffect" => long(own.transition_effect as i32),
            "transitionperiod" => long(own.transition_period as i32),
            _ => surface_get(&own.surface, name),
        },
        ControlKind::Frame(own) => surface_get(own, name),
        ControlKind::Label | ControlKind::Unknown(_) => None,
    }
}

fn kind_put(kind: &mut ControlKind, name: &str, value: &Value) -> Res<bool> {
    match kind {
        ControlKind::TextBox(own) => match name {
            "multiline" => own.is_multi_line = to_bool(value)?,
            "passwordchar" => own.password_char = letter(value)?,
            "maxlength" => own.max_length = count(name, value)?,
            "scrollbars" => own.scroll_bars = choice(name, value, ScrollBars::from_number)?,
            "enterkeybehavior" => own.enter_makes_line = to_bool(value)?,
            "enterfieldbehavior" => own.recalls_selection = to_long(value)? == 1,
            "tabkeybehavior" => own.tab_types_tab = to_bool(value)?,
            "autotab" => own.auto_tab = to_bool(value)?,
            "hideselection" => own.hide_selection = to_bool(value)?,
            "integralheight" => own.integral_height = to_bool(value)?,
            _ => return Ok(false),
        },
        ControlKind::ComboBox(own) | ControlKind::ListBox(own) => match name {
            "style" => own.is_drop_down_list = to_long(value)? == 2,
            "matchrequired" => own.match_required = to_bool(value)?,
            "enterfieldbehavior" => own.recalls_selection = to_long(value)? == 1,
            "maxlength" => own.max_length = count(name, value)?,
            "liststyle" => own.list_style = choice(name, value, ListStyle::from_number)?,
            "matchentry" => own.match_entry = choice(name, value, MatchEntry::from_number)?,
            "columncount" => {
                let columns = |v: i32| i16::try_from(v).ok().filter(|v| (-1..=256).contains(v));
                own.column_count = choice(name, value, columns)?;
            }
            "columnwidths" => own.column_widths = widths(name, &text(value)?)?,
            "boundcolumn" => own.bound_column = choice(name, value, |v| u16::try_from(v).ok())?,
            "textcolumn" => {
                let column = |v: i32| i16::try_from(v).ok().filter(|v| *v >= -1);
                own.text_column = choice(name, value, column)?;
            }
            "listrows" => own.list_rows = choice(name, value, |v| u16::try_from(v).ok())?,
            "listwidth" => own.list_width = size(name, value)?.max(0.0),
            "columnheads" => own.column_heads = to_bool(value)?,
            "multiselect" => own.multi_select = choice(name, value, MultiSelect::from_number)?,
            "showdropbuttonwhen" => {
                own.show_drop_button = choice(name, value, ShowDropButton::from_number)?;
            }
            "integralheight" => own.integral_height = to_bool(value)?,
            _ => return Ok(false),
        },
        ControlKind::CheckBox(own)
        | ControlKind::OptionButton(own)
        | ControlKind::ToggleButton(own) => match name {
            "groupname" => own.group_name = text(value)?,
            "triplestate" => own.is_triple_state = to_bool(value)?,
            "alignment" => own.is_caption_left = to_long(value)? == 0,
            _ => return Ok(false),
        },
        ControlKind::CommandButton(own) => match name {
            "default" => own.is_default = to_bool(value)?,
            "cancel" => own.is_cancel = to_bool(value)?,
            "takefocusonclick" => own.take_focus_on_click = to_bool(value)?,
            _ => return Ok(false),
        },
        ControlKind::ScrollBar(own) | ControlKind::SpinButton(own) => {
            match name {
                "min" => own.min = to_long(value)?,
                "max" => own.max = to_long(value)?,
                "smallchange" => own.small_change = to_long(value)?,
                "largechange" => own.large_change = to_long(value)?,
                "orientation" => own.orientation = choice(name, value, Orientation::from_number)?,
                "delay" => own.delay = count(name, value)?,
                "proportionalthumb" => own.is_thumb_proportional = to_bool(value)?,
                _ => return Ok(false),
            }
            own.value = own.value.clamp(own.min.min(own.max), own.min.max(own.max));
        }
        ControlKind::MultiPage(own) => return tabs_put(&mut own.tabs, name, value),
        ControlKind::TabStrip(own) => return tabs_put(&mut own.look, name, value),
        ControlKind::Image(own) => match name {
            "picturealignment" => own.align = choice(name, value, PictureAlign::from_number)?,
            "picturesizemode" => {
                own.size_mode = choice(name, value, PictureSizeMode::from_number)?;
            }
            "picturetiling" => own.is_tiled = to_bool(value)?,
            _ => return Ok(false),
        },
        ControlKind::Page(own) => match name {
            "transitioneffect" => own.transition_effect = count(name, value)?,
            "transitionperiod" => own.transition_period = count(name, value)?,
            _ => return surface_put(&mut own.surface, name, value),
        },
        ControlKind::Frame(own) => return surface_put(own, name, value),
        ControlKind::Label | ControlKind::Unknown(_) => return Ok(false),
    }
    Ok(true)
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
}

fn control_get(control: &Control, name: &str) -> Option<Value> {
    Some(match name {
        "name" => control.name.as_str().into(),
        "tag" => control.tag.as_str().into(),
        "left" => Value::Single(control.left),
        "top" => Value::Single(control.top),
        "width" => Value::Single(control.width),
        "height" => Value::Single(control.height),
        "tabindex" => Value::Integer(control.tab_index),
        "tabstop" => control.is_tab_stop.into(),
        "visible" => control.is_visible.into(),
        "enabled" => control.is_enabled.into(),
        "locked" => control.is_locked.into(),
        "controltiptext" => control.control_tip.as_str().into(),
        "controlsource" => control.control_source.as_str().into(),
        "rowsource" => control.row_source.as_str().into(),
        "caption" => control.caption.as_str().into(),
        "accelerator" => control
            .accelerator
            .map_or(String::new(), String::from)
            .into(),
        "textalign" => Value::Long(control.text_align.number()),
        "wordwrap" => control.word_wrap.into(),
        "autosize" => control.auto_size.into(),
        "pictureposition" => Value::Long(control.picture_position.number()),
        "helpcontextid" => Value::Long(0),
        _ => return look_get(&control.look, name),
    })
}

fn control_put(control: &mut Control, name: &str, value: &Value) -> Res<bool> {
    match name {
        "tag" => control.tag = text(value)?,
        "left" => control.left = size(name, value)?,
        "top" => control.top = size(name, value)?,
        "width" => control.width = size(name, value)?.max(0.0),
        "height" => control.height = size(name, value)?.max(0.0),
        "tabindex" => control.tab_index = choice(name, value, |v| i16::try_from(v).ok())?,
        "tabstop" => control.is_tab_stop = to_bool(value)?,
        "visible" => control.is_visible = to_bool(value)?,
        "enabled" => control.is_enabled = to_bool(value)?,
        "locked" => control.is_locked = to_bool(value)?,
        "controltiptext" => control.control_tip = text(value)?,
        "caption" => control.caption = text(value)?,
        "accelerator" => control.accelerator = letter(value)?,
        "textalign" => control.text_align = choice(name, value, TextAlign::from_number)?,
        "wordwrap" => control.word_wrap = to_bool(value)?,
        "autosize" => {
            control.auto_size = to_bool(value)?;
        }
        "pictureposition" => {
            control.picture_position = choice(name, value, PicturePosition::from_number)?;
        }
        _ => return look_put(&mut control.look, name, value),
    }
    if control.auto_size {
        fit(control);
    }
    Ok(true)
}

/// Gives a control about the size of its text. The app draws the text with its own fonts, so this
/// is an estimate that leaves some room.
fn fit(control: &mut Control) {
    if !matches!(
        control.kind,
        ControlKind::Label
            | ControlKind::CommandButton(_)
            | ControlKind::CheckBox(_)
            | ControlKind::OptionButton(_)
            | ControlKind::ToggleButton(_)
    ) || control.caption.is_empty()
    {
        return;
    }
    let size = control.look.font.size;
    let letter = size
        * if control.look.font.is_bold() {
            0.6
        } else {
            0.54
        };
    let width = |line: &str| line.trim_end().chars().count() as f32 * letter;
    let (extra, border) = match control.kind {
        ControlKind::CheckBox(_) | ControlKind::OptionButton(_) => (15.0, 6.0),
        ControlKind::CommandButton(_) | ControlKind::ToggleButton(_) => (10.0, 10.0),
        _ => (2.0, 0.0),
    };
    let rows = if control.word_wrap && control.width > extra {
        // The width stays, and the text goes on in the next line.
        let room = (control.width - extra).max(letter);
        lines(&control.caption)
            .map(|l| (width(l) / room).ceil().max(1.0))
            .sum()
    } else {
        control.width = lines(&control.caption).map(width).fold(0.0, f32::max) + extra;
        lines(&control.caption).count() as f32
    };
    control.height = rows * size * 1.22 + border;
}

impl Part {
    /// What the default member of a control gives.
    pub fn value(&self) -> Value {
        let tab = |selected: Option<usize>| Value::Long(selected.map_or(-1, |i| i as i32));
        match &self.control.kind {
            ControlKind::CheckBox(_)
            | ControlKind::OptionButton(_)
            | ControlKind::ToggleButton(_) => match self.control.value.as_str() {
                "1" => Value::Bool(true),
                "0" => Value::Bool(false),
                _ => Value::Null,
            },
            ControlKind::ComboBox(_) | ControlKind::ListBox(_) => self.list_value(),
            ControlKind::ScrollBar(range) | ControlKind::SpinButton(range) => {
                Value::Long(range.value)
            }
            ControlKind::MultiPage(pages) => tab(pages.tabs.selected),
            ControlKind::TabStrip(strip) => tab(strip.look.selected),
            ControlKind::CommandButton(_) => Value::Bool(false),
            ControlKind::TextBox(_) => self.control.value.as_str().into(),
            _ => self.control.caption.as_str().into(),
        }
    }

    /// Takes a value. True when it is another one than before.
    pub fn put_value(&mut self, value: &Value) -> Res<bool> {
        let refused = || wrong("Value");
        let replace = |old: &mut String, new: String| {
            *old != new && {
                *old = new;
                true
            }
        };
        let tab = |selected: &mut Option<usize>| -> Res<bool> {
            let new = usize::try_from(to_long(value)?).ok();
            Ok(std::mem::replace(selected, new) != new)
        };
        match &mut self.control.kind {
            ControlKind::CheckBox(_)
            | ControlKind::OptionButton(_)
            | ControlKind::ToggleButton(_) => {
                let new = match value {
                    Value::Null => "",
                    value if to_bool(value)? => "1",
                    _ => "0",
                };
                Ok(replace(&mut self.control.value, new.into()))
            }
            ControlKind::ScrollBar(range) | ControlKind::SpinButton(range) => {
                let new = to_long(value)?;
                if new < range.min.min(range.max) || new > range.min.max(range.max) {
                    return Err(refused());
                }
                Ok(std::mem::replace(&mut range.value, new) != new)
            }
            ControlKind::MultiPage(pages) => tab(&mut pages.tabs.selected),
            ControlKind::TabStrip(strip) => tab(&mut strip.look.selected),
            ControlKind::TextBox(_) => {
                let new = text(value)?;
                let is_new = replace(&mut self.control.value, new);
                if is_new {
                    self.selection = (self.control.value.chars().count(), 0);
                }
                Ok(is_new)
            }
            ControlKind::ListBox(_) | ControlKind::ComboBox(_) => {
                self.put_list_text(&text(value)?, false)
            }
            ControlKind::Label => Ok(replace(&mut self.control.caption, text(value)?)),
            _ => Err(Fault::new(438)),
        }
    }

    /// Chooses the row with a value or a text. A box to type into also takes other texts.
    pub fn put_list_text(&mut self, new: &str, is_text: bool) -> Res<bool> {
        let row = self
            .row_of(new, is_text)
            .filter(|_| !new.is_empty() || self.row.is_some());
        let is_combo = matches!(&self.control.kind, ControlKind::ComboBox(_));
        let only_rows = !is_combo || self.list().is_some_and(|l| l.is_drop_down_list);
        if row.is_none() && only_rows && !new.is_empty() {
            return Err(wrong("Value"));
        }
        let before = (self.row, self.control.value.clone());
        self.choose(row);
        if row.is_none() && is_combo {
            self.control.value = new.to_owned();
        }
        self.selection = (self.control.value.chars().count(), 0);
        Ok(before != (self.row, self.control.value.clone()))
    }

    /// The text of the box, where something new replaces the selection, and the place after it.
    pub fn typed(&self, new: &str) -> (String, usize) {
        self.replaced(self.selection, new)
    }

    /// The text without the selection, or without the letter before or after the cursor.
    pub fn erased(&self, is_back: bool) -> (String, usize) {
        let (start, length) = self.selection;
        let selection = match (length, is_back) {
            (0, true) => (start.saturating_sub(1), start.min(1)),
            (0, false) => (start, 1),
            _ => self.selection,
        };
        self.replaced(selection, "")
    }

    fn replaced(&self, (start, length): (usize, usize), new: &str) -> (String, usize) {
        let old = &self.control.value;
        let mut text: String = old.chars().take(start).collect();
        text.push_str(new);
        let cursor = text.chars().count();
        text.extend(old.chars().skip(start + length));
        (text, cursor)
    }

    fn selected_text(&self) -> String {
        let (start, length) = self.selection;
        self.control
            .value
            .chars()
            .skip(start)
            .take(length)
            .collect()
    }
}

fn piece(state: &Rc<FormState>, piece: Piece) -> Res {
    Ok(Value::Object(Object::new(Content::Form(
        state.clone(),
        piece,
    ))))
}

impl Machine<'_> {
    /// Asks a form for something that its module does not have.
    pub fn form_get(&mut self, state: &Rc<FormState>, name: &str, args: &Args) -> Res {
        if let Some(at) = state.named(name) {
            return piece(state, Piece::Control(at));
        }
        let form = state.form.borrow();
        let value = match name {
            "name" => form.name.as_str().into(),
            "caption" => form.caption.as_str().into(),
            "tag" => form.tag.as_str().into(),
            "left" => Value::Single(form.left),
            "top" => Value::Single(form.top),
            "width" => Value::Single(form.width + FRAME.0),
            "height" => Value::Single(form.height + FRAME.1),
            "insidewidth" => Value::Single(form.width),
            "insideheight" => Value::Single(form.height),
            "enabled" => form.is_enabled.into(),
            "righttoleft" => form.is_right_to_left.into(),
            "showmodal" => form.is_modal.into(),
            "startupposition" => Value::Long(form.start_up_position.number()),
            "visible" => state.is_shown().into(),
            "drawbuffer" => Value::Long(32_000),
            "font" => return piece(state, Piece::Font(None)),
            "picture" if form.look.picture.is_none() => Value::Nothing,
            "picture" => return piece(state, Piece::Picture(None)),
            "controls" => return piece(state, Piece::Controls(None)),
            // The default member is the list of controls.
            "" => {
                drop(form);
                return self.piece_get(state, &Piece::Controls(None), "item", args);
            }
            "activecontrol" => match state.focus.get() {
                Some(at) => return piece(state, Piece::Control(at)),
                None => Value::Nothing,
            },
            _ => {
                let found = look_get(&form.look, name).or_else(|| surface_get(&form.surface, name));
                match found {
                    Some(value) => value,
                    None => {
                        drop(form);
                        return self.form_call(state, name, args);
                    }
                }
            }
        };
        Ok(value)
    }

    fn form_call(&mut self, state: &Rc<FormState>, name: &str, args: &Args) -> Res {
        match name {
            "show" => {
                let [modal] = args.bind(["modal"])?;
                let is_modal = match self.plain(modal)? {
                    Value::Missing => None,
                    modal => Some(to_long(&modal)? != 0),
                };
                self.show_form(state, is_modal)?;
            }
            "hide" => self.hide_form(state)?,
            "repaint" => self.publish_forms(true)?,
            "move" => {
                let [left, top, width, height, _] =
                    args.bind(["left", "top", "width", "height", "layout"])?;
                for (name, value) in [
                    ("left", left),
                    ("top", top),
                    ("width", width),
                    ("height", height),
                ] {
                    if !value.is_missing() {
                        self.form_put(state, name, value)?;
                    }
                }
            }
            "scroll" => drop(args.all()),
            "printform" => return self.refuse("print forms (PrintForm)"),
            "undoaction" | "redoaction" | "copy" | "cut" | "paste" => {
                return self.refuse(&format!("use the clipboard in forms ({name})"));
            }
            _ => return missing(),
        }
        Ok(Value::Empty)
    }

    pub fn form_put(&mut self, state: &Rc<FormState>, name: &str, value: Value) -> Res<()> {
        if let Some(at) = state.named(name) {
            return self.control_put(state, at, "", &Args::default(), value);
        }
        if matches!(name, "font" | "picture") {
            return self.put_piece(state, None, name, &value);
        }
        let value = self.plain(value)?;
        let mut form = state.form.borrow_mut();
        match name {
            "caption" => form.caption = text(&value)?,
            "tag" => form.tag = text(&value)?,
            "left" => form.left = size(name, &value)?,
            "top" => form.top = size(name, &value)?,
            "width" | "height" => {
                let size = size(name, &value)?;
                if name == "width" {
                    form.width = (size - FRAME.0).max(0.0);
                } else {
                    form.height = (size - FRAME.1).max(0.0);
                }
                drop(form);
                return self.form_event(state, None, "resize", &[]);
            }
            "enabled" => form.is_enabled = to_bool(&value)?,
            "righttoleft" => form.is_right_to_left = to_bool(&value)?,
            "startupposition" => {
                form.start_up_position = choice(name, &value, StartUpPosition::from_number)?;
            }
            "drawbuffer" => {}
            _ => {
                if !look_put(&mut form.look, name, &value)?
                    && !surface_put(&mut form.surface, name, &value)?
                {
                    return missing();
                }
            }
        }
        Ok(())
    }

    pub(super) fn control_get(
        &mut self,
        state: &Rc<FormState>,
        at: u32,
        name: &str,
        args: &Args,
    ) -> Res {
        {
            let parts = state.parts.borrow();
            let part = &parts[at as usize];
            let kind = &part.control.kind;
            let is_box = matches!(kind, ControlKind::TextBox(_) | ControlKind::ComboBox(_));
            match name {
                "" | "value" if !matches!(kind, ControlKind::Frame(_) | ControlKind::Page(_)) => {
                    return Ok(part.value());
                }
                "text" if is_box => return Ok(part.control.value.as_str().into()),
                "text" if part.list().is_some() => {
                    return Ok(part
                        .row
                        .map_or(Value::Null, |row| part.row_text(row).into()));
                }
                "selstart" if is_box => return Ok(part.selection.0.into()),
                "sellength" if is_box => return Ok(part.selection.1.into()),
                "seltext" if is_box => return Ok(part.selected_text().into()),
                "textlength" if is_box => {
                    return Ok(part.control.value.chars().count().into());
                }
                "object" => return piece(state, Piece::Control(at)),
                "parent" => {
                    return match part.parent {
                        Some(parent) => piece(state, Piece::Control(parent)),
                        None => Ok(state.owner().map_or(Value::Nothing, Value::Object)),
                    };
                }
                "font" => return piece(state, Piece::Font(Some(at))),
                "picture" if part.control.look.picture.is_some() => {
                    return piece(state, Piece::Picture(Some(at)));
                }
                "picture" => return Ok(Value::Nothing),
                "insidewidth" => return single(part.control.width),
                "insideheight" => return single(part.control.height),
                "controls" | "" if kind.surface().is_some() => {
                    let controls = Piece::Controls(Some(at));
                    if name == "controls" {
                        return piece(state, controls);
                    }
                    drop(parts);
                    return self.piece_get(state, &controls, "item", args);
                }
                "activecontrol" if kind.surface().is_some() => {
                    let inside = state
                        .focus
                        .get()
                        .filter(|f| *f != at && state.chain(Some(*f)).contains(&at));
                    return match inside {
                        Some(focus) => piece(state, Piece::Control(focus)),
                        None => Ok(Value::Nothing),
                    };
                }
                "pages" if matches!(kind, ControlKind::MultiPage(_)) => {
                    return piece(state, Piece::Pages(at));
                }
                "tabs" if matches!(kind, ControlKind::TabStrip(_)) => {
                    return piece(state, Piece::Tabs(at));
                }
                "index" if matches!(kind, ControlKind::Page(_)) => {
                    let own = state.children(part.parent).iter().position(|p| *p == at);
                    return Ok(own.unwrap_or(0).into());
                }
                _ => {}
            }
            if let Some(value) = kind_get(part, name).or_else(|| control_get(&part.control, name)) {
                return Ok(value);
            }
        }
        self.control_call(state, at, name, args)
    }

    fn control_call(&mut self, state: &Rc<FormState>, at: u32, name: &str, args: &Args) -> Res {
        let has_list = state.parts.borrow()[at as usize].list().is_some();
        match name {
            "setfocus" => {
                let takes = takes_focus(&state.parts.borrow()[at as usize].control.kind);
                if !takes || state.is_shown() && !state.can_use(at) {
                    return Err(Fault::with(
                        2110,
                        "The focus cannot go to a control that is hidden, turned off, or takes no focus.",
                    ));
                }
                self.move_focus(state, at)?;
            }
            "move" => {
                let [left, top, width, height, _] =
                    args.bind(["left", "top", "width", "height", "layout"])?;
                for (name, value) in [
                    ("left", left),
                    ("top", top),
                    ("width", width),
                    ("height", height),
                ] {
                    if !value.is_missing() {
                        self.control_put(state, at, name, &Args::default(), value)?;
                    }
                }
            }
            "zorder" => {
                let [place] = args.bind(["zposition"])?;
                let is_back = !place.is_missing() && to_long(&self.plain(place)?)? == 1;
                let mut parts = state.parts.borrow_mut();
                let orders = parts.iter().map(|p| p.order);
                let order = if is_back {
                    orders.min().unwrap_or(0) - 1
                } else {
                    orders.max().unwrap_or(0) + 1
                };
                parts[at as usize].order = order;
            }
            "selecteditem" => {
                let selected = {
                    let parts = state.parts.borrow();
                    match &parts[at as usize].control.kind {
                        ControlKind::MultiPage(pages) => pages.tabs.selected,
                        ControlKind::TabStrip(strip) => strip.look.selected,
                        _ => return missing(),
                    }
                };
                let list = match &state.parts.borrow()[at as usize].control.kind {
                    ControlKind::MultiPage(_) => Piece::Pages(at),
                    _ => Piece::Tabs(at),
                };
                let Some(selected) = selected else {
                    return Ok(Value::Nothing);
                };
                let index = Args::new(vec![selected.into()]);
                return self.piece_get(state, &list, "item", &index);
            }
            "additem" if has_list => {
                let [item, index] = args.bind(["pvargitem", "pvargindex"])?;
                let item = match self.plain(item)? {
                    Value::Missing => "".into(),
                    item => Value::text(&*to_text(&item)?),
                };
                let index = self.row_at(index)?;
                let mut parts = state.parts.borrow_mut();
                let part = &mut parts[at as usize];
                let place = index.unwrap_or(part.rows.cells.len());
                part.rows.insert(index, item)?;
                if part.has_many() && place <= part.chosen.len() {
                    part.chosen.insert(place, false);
                }
                part.row = part.row.map(|row| row + usize::from(row >= place));
                part.rows_changed();
            }
            "removeitem" if has_list => {
                let [index] = args.bind(["pvargindex"])?;
                let index = self.row_at(index)?.ok_or_else(|| Fault::new(449))?;
                let was_chosen = {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    part.rows.remove(index)?;
                    if index < part.chosen.len() {
                        part.chosen.remove(index);
                    }
                    let old = part.row;
                    part.row = match old {
                        Some(row) if row > index => Some(row - 1),
                        Some(row) if row == index => None,
                        row => row,
                    };
                    part.rows_changed();
                    old == Some(index)
                };
                if was_chosen {
                    self.form_event(state, Some(at), "change", &[])?;
                }
            }
            "clear" if has_list => {
                let had_value = {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    part.rows.clear()?;
                    let had_value = part.row.is_some() || !part.control.value.is_empty();
                    part.choose(None);
                    part.chosen.clear();
                    part.rows_changed();
                    had_value
                };
                if had_value {
                    self.form_event(state, Some(at), "change", &[])?;
                }
            }
            "list" | "column" if has_list => {
                let is_turned = name == "column";
                let [first, second] = args.bind(["first", "second"])?;
                let (first, second) = (self.plain(first)?, self.plain(second)?);
                let parts = state.parts.borrow();
                let part = &parts[at as usize];
                if first.is_missing() {
                    return part.rows.all(is_turned);
                }
                let first = to_long(&first)?;
                let (row, column) = if is_turned {
                    let row = match second {
                        // Without a row it is the chosen one.
                        Value::Missing => match part.row {
                            Some(row) => row as i32,
                            None => return Ok(Value::Null),
                        },
                        row => to_long(&row)?,
                    };
                    (row, first)
                } else {
                    (
                        first,
                        if second.is_missing() {
                            0
                        } else {
                            to_long(&second)?
                        },
                    )
                };
                return part.rows.get(row, column);
            }
            "selected" if has_list => {
                let [index] = args.bind(["pvargindex"])?;
                let index = self.row_at(index)?.ok_or_else(|| Fault::new(449))?;
                let parts = state.parts.borrow();
                let part = &parts[at as usize];
                if index >= part.rows.cells.len() {
                    return Err(Fault::with(381, "The list has no such row."));
                }
                return Ok(Value::Bool(if part.has_many() {
                    part.chosen.get(index).copied().unwrap_or(false)
                } else {
                    part.row == Some(index)
                }));
            }
            "dropdown" if has_list => {}
            "scroll" | "repaint" => drop(args.all()),
            "copy" | "cut" | "paste" => {
                return self.refuse(&format!("use the clipboard in forms ({name})"));
            }
            _ => {
                if matches!(
                    state.parts.borrow()[at as usize].control.kind,
                    ControlKind::Unknown(_)
                ) {
                    return self.refuse(OTHER_MAKERS);
                }
                // `Frame1.Label1` is not a member, but `MultiPage1.Page1` is one.
                let inside = state.named(name);
                let is_inside = inside.is_some_and(|i| state.chain(Some(i)).contains(&at));
                return match inside.filter(|_| is_inside) {
                    Some(inside) => piece(state, Piece::Control(inside)),
                    None => missing(),
                };
            }
        }
        Ok(Value::Empty)
    }

    /// The number of a row that a macro gives, from 0 on.
    fn row_at(&mut self, value: Value) -> Res<Option<usize>> {
        match self.plain(value)? {
            Value::Missing => Ok(None),
            value => match usize::try_from(to_long(&value)?) {
                Ok(row) => Ok(Some(row)),
                Err(_) => Err(Fault::with(381, "The list has no such row.")),
            },
        }
    }

    pub(super) fn control_put(
        &mut self,
        state: &Rc<FormState>,
        at: u32,
        name: &str,
        args: &Args,
        value: Value,
    ) -> Res<()> {
        if matches!(name, "font" | "picture") {
            return self.put_piece(state, Some(at), name, &value);
        }
        let value = self.plain(value)?;
        let has_list = state.parts.borrow()[at as usize].list().is_some();
        let is_box = matches!(
            state.parts.borrow()[at as usize].control.kind,
            ControlKind::TextBox(_) | ControlKind::ComboBox(_)
        );
        match name {
            "" | "value" => return self.put_by_code(state, at, &value),
            "text" if has_list => {
                let new = text(&value)?;
                let is_new = state.parts.borrow_mut()[at as usize].put_list_text(&new, true)?;
                return self.list_changed(state, at, is_new);
            }
            "text" if is_box => return self.put_by_code(state, at, &value),
            "selstart" | "sellength" if is_box => {
                let new = count(name, &value)? as usize;
                let mut parts = state.parts.borrow_mut();
                let part = &mut parts[at as usize];
                let length = part.control.value.chars().count();
                if name == "selstart" {
                    part.selection = (new.min(length), 0);
                } else {
                    part.selection.1 = new.min(length - part.selection.0.min(length));
                }
                return Ok(());
            }
            "seltext" if is_box => {
                let (new, cursor) = state.parts.borrow()[at as usize].typed(&text(&value)?);
                self.put_by_code(state, at, &new.into())?;
                state.parts.borrow_mut()[at as usize].selection = (cursor, 0);
                return Ok(());
            }
            "listindex" if has_list => {
                let row = to_long(&value)?;
                let is_new = {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    if row < -1 || row >= part.rows.cells.len() as i32 {
                        return Err(wrong("ListIndex"));
                    }
                    let row = usize::try_from(row).ok();
                    let is_new = part.row != row;
                    part.choose(row);
                    is_new
                };
                return self.list_changed(state, at, is_new);
            }
            "topindex" if has_list => {
                let mut parts = state.parts.borrow_mut();
                let part = &mut parts[at as usize];
                part.top_row = to_long(&value)?.max(0) as usize;
                part.rows_changed();
                return Ok(());
            }
            "selected" if has_list => {
                let [index] = args.bind(["pvargindex"])?;
                let index = self.row_at(index)?.ok_or_else(|| Fault::new(449))?;
                let is_on = to_bool(&value)?;
                let has_many = {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    part.rows_changed();
                    if index >= part.rows.cells.len() {
                        return Err(Fault::with(381, "The list has no such row."));
                    }
                    if part.has_many() && std::mem::replace(&mut part.chosen[index], is_on) == is_on
                    {
                        return Ok(());
                    }
                    part.has_many()
                };
                if has_many {
                    return self.form_event(state, Some(at), "change", &[]);
                }
                let row = if is_on { index as i32 } else { -1 };
                return self.control_put(state, at, "listindex", &Args::default(), row.into());
            }
            "list" | "column" if has_list => {
                let is_turned = name == "column";
                let [first, second] = args.bind(["first", "second"])?;
                let (first, second) = (self.plain(first)?, self.plain(second)?);
                let mut parts = state.parts.borrow_mut();
                let part = &mut parts[at as usize];
                match (&value, first) {
                    (Value::Array(array), Value::Missing) => {
                        part.rows.fill(array, is_turned)?;
                        part.row = None;
                        part.chosen.clear();
                    }
                    (_, Value::Missing) => return Err(wrong("List")),
                    (_, first) => {
                        let first = to_long(&first)?;
                        let second = if second.is_missing() {
                            0
                        } else {
                            to_long(&second)?
                        };
                        let (row, column) = if is_turned {
                            (second, first)
                        } else {
                            (first, second)
                        };
                        part.rows.put(row, column, value)?;
                    }
                }
                part.rows_changed();
                return Ok(());
            }
            "rowsource" if has_list => {
                {
                    let mut parts = state.parts.borrow_mut();
                    let part = &mut parts[at as usize];
                    part.control.row_source = text(&value)?;
                    part.rows = Default::default();
                    part.choose(None);
                }
                self.take_rows(state)?;
                state.parts.borrow_mut()[at as usize].rows_changed();
                return Ok(());
            }
            "controlsource" => {
                let source = text(&value)?;
                state.parts.borrow_mut()[at as usize].control.control_source = source.clone();
                if !source.is_empty() {
                    let cell = self.linked_cell(&source)?;
                    let value = self.plain(cell)?;
                    self.put_by_code(state, at, &value)?;
                }
                return Ok(());
            }
            "name" => {
                let new = text(&value)?;
                let lower = new.to_lowercase();
                let mut parts = state.parts.borrow_mut();
                let part = &mut parts[at as usize];
                if !part.is_added || new.is_empty() || state.named(&lower).is_some() {
                    return Err(wrong("Name"));
                }
                let mut names = state.names.borrow_mut();
                names.remove(&part.control.name.to_lowercase());
                names.insert(lower, at);
                part.control.name = new;
                return Ok(());
            }
            "index" => {
                let mut parts = state.parts.borrow_mut();
                let parent = parts[at as usize].parent;
                let to = usize::try_from(to_long(&value)?).map_err(|_| wrong("Index"))?;
                if !matches!(parts[at as usize].control.kind, ControlKind::Page(_)) {
                    return missing();
                }
                let mut pages: Vec<(i64, usize)> = (parts.iter().enumerate())
                    .filter(|(_, p)| p.parent == parent && !p.is_removed)
                    .map(|(i, p)| (p.order, i))
                    .collect();
                pages.sort_unstable();
                let orders: Vec<i64> = pages.iter().map(|p| p.0).collect();
                let mut pages: Vec<usize> = pages.into_iter().map(|p| p.1).collect();
                pages.retain(|p| *p != at as usize);
                pages.insert(to.min(pages.len()), at as usize);
                for (page, order) in pages.into_iter().zip(orders) {
                    parts[page].order = order;
                }
                return Ok(());
            }
            _ => {}
        }
        let mut parts = state.parts.borrow_mut();
        let part = &mut parts[at as usize];
        if kind_put(&mut part.control.kind, name, &value)? {
            part.rows_changed();
            return Ok(());
        }
        if control_put(&mut part.control, name, &value)? {
            return Ok(());
        }
        let is_unknown = matches!(part.control.kind, ControlKind::Unknown(_));
        drop(parts);
        if is_unknown {
            return self.refuse(OTHER_MAKERS);
        }
        missing()
    }

    /// Gives a control a value like a macro does, with the events that belong to it.
    fn put_by_code(&mut self, state: &Rc<FormState>, at: u32, value: &Value) -> Res<()> {
        let kind = state.parts.borrow()[at as usize].control.kind.clone();
        if let ControlKind::CommandButton(_) = kind {
            // A button that gets True is pressed.
            return if to_bool(value)? {
                self.form_event(state, Some(at), "click", &[])
            } else {
                Ok(())
            };
        }
        if !self.change_value(state, at, value)? {
            return Ok(());
        }
        self.write_linked(state, at)?;
        let has_click = match kind {
            ControlKind::CheckBox(_) | ControlKind::ToggleButton(_) => true,
            ControlKind::OptionButton(_) => state.parts.borrow()[at as usize].control.value == "1",
            ControlKind::ListBox(_) | ControlKind::ComboBox(_) => {
                state.parts.borrow()[at as usize].row.is_some()
            }
            _ => false,
        };
        if has_click {
            self.form_event(state, Some(at), "click", &[])?;
        }
        Ok(())
    }

    fn list_changed(&mut self, state: &Rc<FormState>, at: u32, is_new: bool) -> Res<()> {
        if !is_new {
            return Ok(());
        }
        self.form_event(state, Some(at), "change", &[])?;
        self.write_linked(state, at)?;
        if state.parts.borrow()[at as usize].row.is_some() {
            self.form_event(state, Some(at), "click", &[])?;
        }
        Ok(())
    }

    /// Gives a form or control the font or the picture of another one.
    fn put_piece(
        &mut self,
        state: &Rc<FormState>,
        at: Option<u32>,
        name: &str,
        value: &Value,
    ) -> Res<()> {
        let source = match value {
            Value::Nothing if name == "picture" => None,
            Value::Object(object) => match &object.content {
                Content::Form(other, Piece::Font(from)) if name == "font" => {
                    Some((other.clone(), *from))
                }
                Content::Form(other, Piece::Picture(from)) if name == "picture" => {
                    Some((other.clone(), *from))
                }
                _ => return Err(Fault::new(13)),
            },
            _ => return Err(Fault::new(424)),
        };
        let source = source.map(|(other, from)| other.look(from, |look| look.clone()));
        state.look(at, |look| match source {
            Some(source) if name == "font" => look.font = source.font,
            source => look.picture = source.and_then(|s| s.picture),
        });
        Ok(())
    }
}

impl FormState {
    /// Works on the looks of the form or of a control.
    pub(super) fn look<R>(&self, at: Option<u32>, work: impl FnOnce(&mut Look) -> R) -> R {
        match at {
            Some(at) => work(&mut self.parts.borrow_mut()[at as usize].control.look),
            None => work(&mut self.form.borrow_mut().look),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_are_in_order() {
        assert!(FORM_MEMBERS.is_sorted());
        assert!(is_form_member("caption") && !is_form_member("range"));
    }

    #[test]
    fn widths_of_columns_are_read() {
        let read = |text: &str| widths("ColumnWidths", text).map_err(|_| ());
        assert_eq!(
            read("50;0;1 in"),
            Ok(vec![Some(50.0), Some(0.0), Some(72.0)])
        );
        assert_eq!(read("20 pt;;-1"), Ok(vec![Some(20.0), None, None]));
        assert_eq!(read(""), Ok(vec![]));
        assert!(read("5 miles").is_err());
        assert_eq!(widths_text(&[Some(20.0), None]), "20 pt;");
    }
}
