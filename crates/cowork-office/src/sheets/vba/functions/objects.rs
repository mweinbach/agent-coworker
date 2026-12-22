//! The objects of the language: Collection, Dictionary, Err, and Debug.

use std::cell::RefCell;
use std::rc::Rc;

use super::super::convert::{to_bool, to_long, to_text};
use super::super::eval::Args;
use super::super::fault::{Fault, Res, message};
use super::super::machine::{ErrorState, Machine};
use super::super::objects::{Content, Dictionary, Object};
use super::super::value::{Array, Value};
use super::{long_or, text_or};

pub fn dictionary() -> Value {
    Value::Object(Object::new(Content::Dictionary(
        RefCell::<Dictionary>::default(),
    )))
}

fn list(values: Vec<Value>) -> Res {
    Ok(Value::Array(Rc::new(Array::list(0, values)?)))
}

pub fn get(m: &mut Machine<'_>, object: &Rc<Object>, name: &str, args: &Args) -> Res {
    match &object.content {
        Content::Collection(items) => match name {
            "" | "item" => {
                let [index] = args.bind(["index"])?;
                let index = m.plain(index)?;
                items.borrow().get(&index)
            }
            "count" => Ok(items.borrow().count().into()),
            "add" => {
                let [item, key, before, after] = args.bind(["item", "key", "before", "after"])?;
                let key = m.plain(key)?;
                items.borrow_mut().add(item, &key, &before, &after)?;
                Ok(Value::Empty)
            }
            "remove" => {
                let [index] = args.bind(["index"])?;
                let index = m.plain(index)?;
                items.borrow_mut().remove(&index)?;
                Ok(Value::Empty)
            }
            "_newenum" => Ok(Value::Object(object.clone())),
            _ => Err(Fault::new(438)),
        },
        Content::Dictionary(items) => {
            // A cell as a key means its value.
            let mut key = |args: &Args| -> Res {
                let [key] = args.bind(["key"])?;
                m.plain(key)
            };
            match name {
                "" | "item" => {
                    let key = key(args)?;
                    if let Some(value) = items.borrow().get(&key)? {
                        return Ok(value);
                    }
                    // Asking for a key adds it.
                    items.borrow_mut().put(&key, Value::Empty)?;
                    Ok(Value::Empty)
                }
                "exists" => Ok(items.borrow().has(&key(args)?)?.into()),
                "count" => Ok(items.borrow().count().into()),
                "keys" => list(items.borrow().keys()),
                "items" => list(items.borrow().values()),
                "comparemode" => Ok(Value::Long(items.borrow().ignores_case.into())),
                "add" => {
                    let [key, item] = args.bind(["key", "item"])?;
                    let key = m.plain(key)?;
                    items.borrow_mut().add(&key, item)?;
                    Ok(Value::Empty)
                }
                "remove" => {
                    let key = key(args)?;
                    items.borrow_mut().remove(&key)?;
                    Ok(Value::Empty)
                }
                "removeall" => {
                    let old = std::mem::take(&mut *items.borrow_mut());
                    items.borrow_mut().ignores_case = old.ignores_case;
                    Ok(Value::Empty)
                }
                _ => Err(Fault::new(438)),
            }
        }
        Content::Error => error(m, name, args),
        Content::Debug => match name {
            "assert" => {
                let [test] = args.bind(["test"])?;
                if !to_bool(&m.plain(test)?)? {
                    super::pause(m, "Debug.Assert found a condition that is false.")?;
                }
                Ok(Value::Empty)
            }
            _ => Err(Fault::new(438)),
        },
        Content::Library(library) => library.get(m, name, args),
        Content::Instance {
            form: Some(form), ..
        } => m.form_get(form, name, args),
        Content::Form(form, piece) => m.piece_get(form, piece, name, args),
        Content::Returned(value) => match name {
            "" | "value" => Ok(value.get()),
            _ => Err(Fault::new(438)),
        },
        Content::Forms => m.forms_get(name, args),
        _ => Err(Fault::new(438)),
    }
}

fn error(m: &mut Machine<'_>, name: &str, args: &Args) -> Res {
    Ok(match name {
        "" | "number" => Value::Long(m.error.number),
        "description" => m.error.text.clone().into(),
        "source" => m.error.source.clone().into(),
        "helpfile" => "".into(),
        "helpcontext" | "lastdllerror" => Value::Long(0),
        "clear" => {
            m.error = ErrorState::default();
            Value::Empty
        }
        "raise" => {
            let [number, source, text, _, _] =
                args.bind(["number", "source", "description", "helpfile", "helpcontext"])?;
            let number = to_long(&m.plain(number)?)?;
            let text = m.plain(text)?;
            let source = m.plain(source)?;
            let mut fault = Fault::with(number, text_or(&text, message(number))?);
            if !source.is_missing() {
                fault.source = Some(to_text(&source)?.to_string());
            }
            return Err(fault);
        }
        _ => return Err(Fault::new(438)),
    })
}

pub fn put(m: &mut Machine<'_>, object: &Object, name: &str, args: &Args, value: Value) -> Res<()> {
    match (&object.content, name) {
        (Content::Dictionary(items), "" | "item") => {
            let [key] = args.bind(["key"])?;
            let key = m.plain(key)?;
            items.borrow_mut().put(&key, value)
        }
        (Content::Dictionary(items), "key") => {
            let [key] = args.bind(["key"])?;
            let (key, value) = (m.plain(key)?, m.plain(value)?);
            items.borrow_mut().rename(&key, &value)
        }
        (Content::Dictionary(items), "comparemode") => {
            if items.borrow().count() > 0 {
                return Err(Fault::new(5));
            }
            items.borrow_mut().ignores_case = long_or(&value, 0)? == 1;
            Ok(())
        }
        (Content::Library(library), name) => library.put(m, name, args, value),
        (
            Content::Instance {
                form: Some(form), ..
            },
            name,
        ) => m.form_put(form, name, value),
        (Content::Form(form, piece), name) => m.piece_put(form, piece, name, args, value),
        (Content::Returned(own), "" | "value") => {
            let value = m.plain(value)?;
            own.put(&value)
        }
        // There is no help to show.
        (Content::Error, "helpfile" | "helpcontext") => Ok(()),
        (Content::Error, "" | "number") => {
            m.error.number = to_long(&value)?;
            Ok(())
        }
        (Content::Error, "description") => {
            m.error.text = to_text(&value)?.to_string();
            Ok(())
        }
        (Content::Error, "source") => {
            m.error.source = to_text(&value)?.to_string();
            Ok(())
        }
        _ => Err(Fault::new(438)),
    }
}
