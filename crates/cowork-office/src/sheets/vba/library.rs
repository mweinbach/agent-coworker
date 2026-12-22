//! Objects of other libraries that many macros use, and that need nothing outside of the workbook:
//! RegExp of VBScript and ArrayList of .NET.

mod array_list;
mod pattern;

use std::cell::RefCell;
use std::rc::Rc;

use super::eval::Args;
use super::fault::{Fault, Res};
use super::machine::Machine;
use super::objects::{Content, Object};
use super::value::Value;
use array_list::ArrayList;
use pattern::{Found, Pattern};

#[derive(Debug)]
pub enum Library {
    ArrayList(RefCell<ArrayList>),
    Pattern(RefCell<Pattern>),
    /// All places where a pattern fits.
    Matches(Rc<Vec<Found>>),
    /// One of them.
    Match(Rc<Vec<Found>>, usize),
    /// What the parentheses of a pattern found there.
    Parts(Rc<Vec<Found>>, usize),
}

/// Makes an object by the name of its class in lower case, as CreateObject and New take it.
pub fn create(class: &str) -> Option<Value> {
    let library = match class {
        "system.collections.arraylist" | "arraylist" => Library::ArrayList(RefCell::default()),
        "vbscript.regexp" | "regexp" => Library::Pattern(RefCell::default()),
        _ => return None,
    };
    Some(object(library))
}

fn object(library: Library) -> Value {
    Value::Object(Object::new(Content::Library(library)))
}

/// Whether a variable can be declared with this type.
pub fn is_class(name: &str) -> bool {
    matches!(
        name,
        "arraylist" | "regexp" | "match" | "matchcollection" | "submatches"
    )
}

impl Library {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::ArrayList(_) => "ArrayList",
            Self::Pattern(_) => "RegExp",
            Self::Matches(_) => "MatchCollection",
            Self::Match(..) => "Match",
            Self::Parts(..) => "SubMatches",
        }
    }

    pub fn is_a(&self, name: &str) -> bool {
        name == "object" || self.type_name().eq_ignore_ascii_case(name)
    }

    /// What For Each goes through.
    pub fn items(&self) -> Res<Vec<Value>> {
        match self {
            Self::ArrayList(list) => Ok(list.borrow().values().to_vec()),
            Self::Matches(all) => {
                super::value::check_memory(all.len() * size_of::<Object>())?;
                let places = 0..all.len();
                Ok(places
                    .map(|at| object(Self::Match(all.clone(), at)))
                    .collect())
            }
            Self::Parts(all, at) => Ok(all[*at].parts.clone()),
            _ => Err(Fault::new(438)),
        }
    }

    /// Lets go of all objects in it, so that circles of them end.
    pub fn clear(&self) {
        if let Self::ArrayList(list) = self {
            drop(list.take());
        }
    }

    pub fn get(&self, m: &mut Machine<'_>, name: &str, args: &Args) -> Res {
        match self {
            Self::ArrayList(list) => array_list::get(m, list, name, args),
            Self::Pattern(pattern) => pattern::get(m, pattern, name, args),
            Self::Matches(all) => match name {
                "count" => Ok(all.len().into()),
                "" | "item" => {
                    let at = index(m, args, all.len())?;
                    Ok(object(Self::Match(all.clone(), at)))
                }
                _ => Err(Fault::new(438)),
            },
            Self::Match(all, at) => {
                let found = &all[*at];
                match name {
                    "" | "value" => Ok(found.text.clone()),
                    "firstindex" => Ok(found.start.into()),
                    "length" => Ok(found.length.into()),
                    "submatches" => Ok(object(Self::Parts(all.clone(), *at))),
                    _ => Err(Fault::new(438)),
                }
            }
            Self::Parts(all, at) => {
                let parts = &all[*at].parts;
                match name {
                    "count" => Ok(parts.len().into()),
                    "" | "item" => Ok(parts[index(m, args, parts.len())?].clone()),
                    _ => Err(Fault::new(438)),
                }
            }
        }
    }

    pub fn put(&self, m: &mut Machine<'_>, name: &str, args: &Args, value: Value) -> Res<()> {
        match self {
            Self::ArrayList(list) if matches!(name, "" | "item") => {
                let count = list.borrow().values().len();
                let at = index(m, args, count)?;
                // The old value may end an object, which must not find the list borrowed.
                let old = list.borrow_mut().put(at, value);
                drop(old);
                Ok(())
            }
            Self::Pattern(pattern) => {
                let value = m.plain(value)?;
                pattern.borrow_mut().put(name, &value)
            }
            _ => Err(Fault::new(438)),
        }
    }
}

/// The place that the only argument gives, counted from zero.
fn index(m: &mut Machine<'_>, args: &Args, count: usize) -> Res<usize> {
    let [index] = args.bind(["index"])?;
    if index.is_missing() {
        return Err(Fault::new(449));
    }
    let index = super::convert::to_long(&m.plain(index)?)?;
    let index = usize::try_from(index).ok().filter(|at| *at < count);
    index.ok_or_else(|| Fault::new(9))
}
