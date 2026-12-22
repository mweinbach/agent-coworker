//! Functions that tell what a value is, choose between values, or talk to the person.

use std::rc::Rc;

use super::super::convert::{parse_number, to_bool, to_long, to_text};
use super::super::dates;
use super::super::eval::Args;
use super::super::fault::{Fault, Res, message};
use super::super::host::{Button, Message, MessageIcon, Question};
use super::super::lexer::Name;
use super::super::library;
use super::super::machine::Machine;
use super::super::objects::{Content, Object};
use super::super::value::{Array, Type, Value};
use super::{Function, function, long_or, text_or};

/// More text than fits in a message is not shown.
const MAX_MESSAGE: usize = 1024;

pub(super) const TABLE: &[Function] = &[
    function("array", "...", |m, a| {
        Ok(Value::Array(Rc::new(Array::list(
            m.first_index(),
            a.to_vec(),
        )?)))
    }),
    function("choose", "...", |m, a| {
        let index = m.plain(a.first().cloned().ok_or_else(|| Fault::new(450))?)?;
        let index = usize::try_from(super::super::convert::to_double(&index)?.floor() as i64);
        let value = index.ok().filter(|i| *i > 0).and_then(|i| a.get(i));
        Ok(value.cloned().unwrap_or(Value::Null))
    }),
    function("partition", "number,start,stop,interval", |_, a| {
        let mut parts = [0; 4];
        for (part, value) in parts.iter_mut().zip(a) {
            if matches!(value, Value::Null) {
                return Ok(Value::Null);
            }
            *part = i64::from(to_long(value)?);
        }
        let [number, start, stop, interval] = parts;
        if start < 0 || stop <= start || interval < 1 {
            return Err(Fault::new(5));
        }
        let (low, high) = if number < start {
            (None, Some(start - 1))
        } else if number > stop {
            (Some(stop + 1), None)
        } else {
            let low = start + (number - start) / interval * interval;
            (Some(low), Some((low + interval - 1).min(stop)))
        };
        let width = (stop + 1).to_string().len();
        let shown = |v: Option<i64>| v.map_or(String::new(), |v| v.to_string());
        Ok(Value::text(format!(
            "{:>width$}:{:>width$}",
            shown(low),
            shown(high)
        )))
    }),
    function("switch", "...", |m, a| {
        for pair in a.chunks(2) {
            let [test, value] = pair else {
                return Err(Fault::new(450));
            };
            if to_bool(&m.plain(test.clone())?)? {
                return Ok(value.clone());
            }
        }
        Ok(Value::Null)
    }),
    function("iif", "expression,truepart,falsepart", |m, a| {
        let test = m.plain(a[0].clone())?;
        let test = !matches!(test, Value::Null) && to_bool(&test)?;
        Ok(a[if test { 1 } else { 2 }].clone())
    }),
    function("isarray", "varname", |m, a| {
        // A range with many cells has an array as its value.
        let is_array = |v: &Value| matches!(v, Value::Array(_));
        Ok(Value::Bool(match &a[0] {
            Value::Object(object) if object.as_excel().is_some() => {
                is_array(&m.plain(a[0].clone()).unwrap_or(Value::Empty))
            }
            value => is_array(value),
        }))
    }),
    function("isdate", "expression", |_, a| {
        Ok(Value::Bool(match &a[0] {
            Value::Date(_) => true,
            Value::Text(text) => dates::parse(text).is_some(),
            _ => false,
        }))
    }),
    function("isempty", "expression", |_, a| {
        Ok(Value::Bool(matches!(a[0], Value::Empty)))
    }),
    function("iserror", "expression", |_, a| {
        Ok(Value::Bool(matches!(a[0], Value::Error(_))))
    }),
    function("ismissing", "argname?", |_, a| {
        Ok(Value::Bool(a[0].is_missing()))
    }),
    function("isnull", "expression", |_, a| {
        Ok(Value::Bool(matches!(a[0], Value::Null)))
    }),
    function("isnumeric", "expression", |_, a| {
        Ok(Value::Bool(match &a[0] {
            Value::Empty => true,
            Value::Date(_) => false,
            Value::Text(text) => parse_number(text).is_some(),
            value => value.is_number(),
        }))
    }),
    function("isobject", "expression", |_, a| {
        Ok(Value::Bool(matches!(
            a[0],
            Value::Object(_) | Value::Nothing
        )))
    }),
    function("typename", "varname", |m, a| Ok(m.type_name(&a[0]).into())),
    function("vartype", "varname", |_, a| {
        Ok(Value::Integer(var_type(&a[0])))
    }),
    function("lbound", "arrayname,dimension?", |_, a| {
        bound(a, |d| d.lower)
    }),
    function("ubound", "arrayname,dimension?", |_, a| {
        bound(a, |d| d.upper())
    }),
    function("rgb", "red,green,blue", |_, a| {
        let part = |v: &Value| {
            let v = to_long(v)?;
            if v < 0 {
                Err(Fault::new(5))
            } else {
                Ok(v.min(255))
            }
        };
        Ok(Value::Long(
            part(&a[0])? | part(&a[1])? << 8 | part(&a[2])? << 16,
        ))
    }),
    function("qbcolor", "color", |_, a| {
        const COLORS: [i32; 16] = [
            0x00_0000, 0x80_0000, 0x00_8000, 0x80_8000, 0x00_0080, 0x80_0080, 0x00_8080, 0xC0_C0C0,
            0x80_8080, 0xFF_0000, 0x00_FF00, 0xFF_FF00, 0x00_00FF, 0xFF_00FF, 0x00_FFFF, 0xFF_FFFF,
        ];
        let color = usize::try_from(to_long(&a[0])?)
            .ok()
            .and_then(|c| COLORS.get(c));
        color.map(|c| Value::Long(*c)).ok_or_else(|| Fault::new(5))
    }),
    function("callbyname", "...", |m, a| {
        let [object, name, kind, rest @ ..] = a else {
            return Err(Fault::new(450));
        };
        let Value::Object(object) = object else {
            return Err(Fault::new(424));
        };
        let name = Name::new(&to_text(&m.plain(name.clone())?)?);
        match to_long(&m.plain(kind.clone())?)? {
            1 | 2 => m.member(object, Some(&name), Args::new(rest.to_vec())),
            4 | 8 => {
                let Some((value, rest)) = rest.split_last() else {
                    return Err(Fault::new(450));
                };
                let is_set = matches!(value, Value::Object(_) | Value::Nothing);
                m.put_member(
                    object,
                    Some(&name),
                    &Args::new(rest.to_vec()),
                    value.clone(),
                    is_set,
                )?;
                Ok(Value::Empty)
            }
            _ => Err(Fault::new(5)),
        }
    }),
    function("doevents", "", |m, _| {
        m.check()?;
        m.let_forms_work()?;
        Ok(Value::Integer(0))
    }),
    function("load", "object", |m, a| m.load_or_unload(&a[0], true)),
    function("unload", "object", |m, a| m.load_or_unload(&a[0], false)),
    function("userforms", "", |_, _| {
        Ok(Value::Object(Object::new(Content::Forms)))
    }),
    function(
        "loadpicture",
        "filename?,size?,color?,desiredx?,desiredy?",
        |m, a| {
            // Without a file it gives no picture, which takes one away.
            if text_or(&a[0], "")?.is_empty() {
                Ok(Value::Nothing)
            } else {
                m.refuse("read files (LoadPicture)")
            }
        },
    ),
    function("beep", "", |_, _| Ok(Value::Empty)),
    function("command", "", |_, _| Ok("".into())),
    function("err", "", |_, _| {
        Ok(Value::Object(Object::new(Content::Error)))
    }),
    function("erl", "", |m, _| Ok(m.error.line.into())),
    function("debug", "", |_, _| {
        Ok(Value::Object(Object::new(Content::Debug)))
    }),
    function("error", "errornumber?", |m, a| match &a[0] {
        Value::Missing => Ok(m.error.text.clone().into()),
        number => Ok(message(to_long(number)?).into()),
    }),
    function("msgbox", "prompt,buttons?,title?,helpfile?,context?", show),
    function(
        "inputbox",
        "prompt,title?,default?,xpos?,ypos?,helpfile?,context?",
        |m, a| {
            let question = Question {
                text: short(&to_text(&a[0])?),
                title: short(&text_or(&a[1], &title(m))?),
                default: short(&text_or(&a[2], "")?),
            };
            // Cancel gives an empty text.
            let answer = m.wait(|host| host.ask(question))?;
            Ok(answer.unwrap_or_default().into())
        },
    ),
    function("createobject", "class,servername?", |m, a| {
        let class = to_text(&a[0])?.to_string();
        match &*class.to_lowercase() {
            "scripting.dictionary" => Ok(dictionary()),
            name if let Some(object) = library::create(name) => Ok(object),
            _ => m.refuse(&format!("create objects of the class {}", short(&class))),
        }
    }),
];

use super::objects::dictionary;

/// A text for a message, without what is too long to show.
pub fn short(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    text.chars().take(MAX_MESSAGE).collect()
}

/// The heading of a message that has none of its own.
fn title(m: &Machine<'_>) -> String {
    match &*m.excel.file_name {
        "" => "Message".into(),
        name => name.to_owned(),
    }
}

/// Waits where the macro says that a person should look at it, as Stop and Debug.Assert do.
pub fn pause(m: &mut Machine<'_>, why: &str) -> Res<()> {
    let message = Message {
        title: title(m),
        text: format!("{why} The macro goes on after this message."),
        icon: MessageIcon::Information,
        buttons: vec![Button::Ok],
        default: 0,
    };
    match m.wait(|host| host.show_message(message))? {
        Some(_) => Ok(()),
        None => Err(Fault::stopped()),
    }
}

fn show(m: &mut Machine<'_>, a: &[Value]) -> Res {
    use Button as B;
    let style = long_or(&a[1], 0)?;
    let buttons: &[Button] = match style & 0xF {
        1 => &[B::Ok, B::Cancel],
        2 => &[B::Abort, B::Retry, B::Ignore],
        3 => &[B::Yes, B::No, B::Cancel],
        4 => &[B::Yes, B::No],
        5 => &[B::Retry, B::Cancel],
        _ => &[B::Ok],
    };
    let icon = match style >> 4 & 0xF {
        1 => MessageIcon::Error,
        2 => MessageIcon::Question,
        3 => MessageIcon::Warning,
        4 => MessageIcon::Information,
        _ => MessageIcon::None,
    };
    let message = Message {
        title: short(&text_or(&a[2], &title(m))?),
        text: short(&to_text(&a[0])?),
        icon,
        buttons: buttons.to_vec(),
        default: ((style >> 8 & 0xF) as usize).min(buttons.len() - 1),
    };
    match m.wait(|host| host.show_message(message))? {
        Some(button) => Ok(Value::Long(button as i32)),
        None => Err(Fault::stopped()),
    }
}

fn bound(a: &[Value], read: impl FnOnce(super::super::value::Dimension) -> i32) -> Res {
    let Value::Array(array) = &a[0] else {
        return Err(Fault::new(13));
    };
    let at = usize::try_from(long_or(&a[1], 1)? - 1).map_err(|_| Fault::new(9))?;
    let dimension = array.dimensions.get(at).ok_or_else(|| Fault::new(9))?;
    Ok(Value::Long(read(*dimension)))
}

fn var_type(value: &Value) -> i16 {
    match value {
        Value::Empty => 0,
        Value::Null => 1,
        Value::Integer(_) => 2,
        Value::Long(_) => 3,
        Value::Single(_) => 4,
        Value::Double(_) => 5,
        Value::Currency(_) => 6,
        Value::Date(_) => 7,
        Value::Text(_) | Value::Bytes(_) => 8,
        Value::Decimal(_) => 14,
        Value::Nothing | Value::Object(_) => 9,
        Value::Error(_) | Value::Missing => 10,
        Value::Bool(_) => 11,
        Value::Byte(_) => 17,
        Value::LongLong(_) => 20,
        Value::Record(_) => 36,
        Value::Array(array) => {
            8192 + match array.element {
                Type::Integer => 2,
                Type::Long => 3,
                Type::Single => 4,
                Type::Double => 5,
                Type::Currency => 6,
                Type::Date => 7,
                Type::Decimal => 14,
                Type::String | Type::FixedString(_) | Type::SizedString(_) => 8,
                Type::Object => 9,
                Type::Boolean => 11,
                Type::Byte => 17,
                Type::LongLong => 20,
                Type::Variant | Type::Named(_) => 12,
            }
        }
    }
}

impl Machine<'_> {
    /// The name of the type of a value.
    pub fn type_name(&self, value: &Value) -> String {
        let name = match value {
            Value::Empty => "Empty",
            Value::Null => "Null",
            Value::Bool(_) => "Boolean",
            Value::Byte(_) => "Byte",
            Value::Integer(_) => "Integer",
            Value::Long(_) => "Long",
            Value::LongLong(_) => "LongLong",
            Value::Single(_) => "Single",
            Value::Double(_) => "Double",
            Value::Currency(_) => "Currency",
            Value::Date(_) => "Date",
            Value::Text(_) | Value::Bytes(_) => "String",
            Value::Decimal(_) => "Decimal",
            Value::Error(_) | Value::Missing => "Error",
            Value::Nothing => "Nothing",
            Value::Record(record) => return record.kind.name.to_string(),
            Value::Array(array) => match array.element {
                Type::Boolean => "Boolean()",
                Type::Byte => "Byte()",
                Type::Integer => "Integer()",
                Type::Long => "Long()",
                Type::LongLong => "LongLong()",
                Type::Single => "Single()",
                Type::Double => "Double()",
                Type::Currency => "Currency()",
                Type::Date => "Date()",
                Type::Decimal => "Decimal()",
                Type::String | Type::FixedString(_) | Type::SizedString(_) => "String()",
                Type::Object => "Object()",
                Type::Variant | Type::Named(_) => "Variant()",
            },
            Value::Object(object) => match &object.content {
                Content::Instance { module, .. } => {
                    return self.module(*module).name.shown.to_string();
                }
                Content::Collection(_) => "Collection",
                Content::Dictionary(_) => "Dictionary",
                Content::Library(library) => library.type_name(),
                Content::Form(form, piece) => return piece.type_name(form),
                Content::Returned(value) => value.type_name(),
                Content::Forms => "UserForms",
                Content::Error => "ErrObject",
                Content::Debug | Content::Gone => "Object",
                Content::Excel(thing) => super::super::excel::type_name(thing),
            },
        };
        name.to_owned()
    }
}
