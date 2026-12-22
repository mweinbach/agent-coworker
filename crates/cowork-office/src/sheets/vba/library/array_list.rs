//! The ArrayList of .NET: a list that grows, and that can sort and turn itself.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use super::super::convert::{to_double, to_long};
use super::super::eval::Args;
use super::super::fault::{Fault, Res};
use super::super::machine::Machine;
use super::super::value::{Array, Charge, Value, check_memory};

const ITEM_BYTES: usize = size_of::<Value>();

#[derive(Debug, Default)]
pub struct ArrayList {
    values: Vec<Value>,
    charge: Charge,
}

impl ArrayList {
    fn new(values: Vec<Value>) -> Self {
        Self {
            charge: Charge::new(values.len() * ITEM_BYTES),
            values,
        }
    }

    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// Changes one value and gives the old one.
    pub fn put(&mut self, at: usize, value: Value) -> Value {
        std::mem::replace(&mut self.values[at], value)
    }

    fn insert(&mut self, at: usize, values: Vec<Value>) -> Res<()> {
        if at > self.values.len() {
            return Err(Fault::new(9));
        }
        check_memory(values.len() * ITEM_BYTES)?;
        self.values.splice(at..at, values);
        self.charge.change(self.values.len() * ITEM_BYTES);
        Ok(())
    }

    /// Takes values out and gives them.
    fn remove(&mut self, at: usize, count: usize) -> Res<Vec<Value>> {
        let end = at.saturating_add(count);
        if end > self.values.len() {
            return Err(Fault::new(9));
        }
        let old = self.values.drain(at..end).collect();
        self.charge.change(self.values.len() * ITEM_BYTES);
        Ok(old)
    }

    fn sort(&mut self) -> Res<()> {
        let first = self.values.first().map(kind);
        let is_same = |v: &Value| kind(v) != Kind::Other && Some(kind(v)) == first;
        if !self.values.iter().all(is_same) {
            return Err(Fault::with(
                5,
                "The list has values of different kinds, so it cannot be sorted.",
            ));
        }
        self.values.sort_by(order);
        Ok(())
    }
}

/// Values that can be compared with each other.
#[derive(Debug, PartialEq)]
enum Kind {
    Number,
    Date,
    Text,
    Other,
}

fn kind(value: &Value) -> Kind {
    match value {
        Value::Text(_) => Kind::Text,
        Value::Date(_) => Kind::Date,
        value if value.is_number() => Kind::Number,
        _ => Kind::Other,
    }
}

/// Text in the order of a dictionary, with small letters before capital ones.
fn order(a: &Value, b: &Value) -> Ordering {
    if let (Value::Text(a), Value::Text(b)) = (a, b) {
        let lower = a.to_lowercase().cmp(&b.to_lowercase());
        return lower.then_with(|| (**b).cmp(&**a));
    }
    let number = |v: &Value| to_double(v).unwrap_or(0.0);
    number(a).total_cmp(&number(b))
}

/// The values of another list, a collection, or an array.
fn all_of(m: &mut Machine<'_>, value: &Value) -> Res<Vec<Value>> {
    match value {
        Value::Array(array) => Ok(array.values().to_vec()),
        Value::Object(_) => m.values_of(value.clone()),
        _ => Err(Fault::new(13)),
    }
}

fn place(value: &Value) -> Res<usize> {
    usize::try_from(to_long(value)?).map_err(|_| Fault::new(9))
}

pub(super) fn get(m: &mut Machine<'_>, list: &RefCell<ArrayList>, name: &str, args: &Args) -> Res {
    let count = list.borrow().values.len();
    match name {
        "" | "item" => {
            let at = super::index(m, args, count)?;
            return Ok(list.borrow().values[at].clone());
        }
        "count" => return Ok(count.into()),
        "capacity" => return Ok(list.borrow().values.capacity().into()),
        "isfixedsize" | "isreadonly" | "issynchronized" => return Ok(Value::Bool(false)),
        "add" => {
            let [value] = args.bind(["value"])?;
            list.borrow_mut().insert(count, vec![value])?;
            return Ok(count.into());
        }
        "addrange" => {
            let [values] = args.bind(["c"])?;
            let values = all_of(m, &values)?;
            list.borrow_mut().insert(count, values)?;
        }
        "insert" => {
            let [at, value] = args.bind(["index", "value"])?;
            let at = place(&m.plain(at)?)?;
            list.borrow_mut().insert(at, vec![value])?;
        }
        "insertrange" => {
            let [at, values] = args.bind(["index", "c"])?;
            let at = place(&m.plain(at)?)?;
            let values = all_of(m, &values)?;
            list.borrow_mut().insert(at, values)?;
        }
        "remove" => {
            let [value] = args.bind(["obj"])?;
            let at = list.borrow().values.iter().position(|v| v.is_same(&value));
            if let Some(at) = at {
                let old = list.borrow_mut().remove(at, 1)?;
                drop(old);
            }
        }
        "removeat" => {
            let at = super::index(m, args, count)?;
            let old = list.borrow_mut().remove(at, 1)?;
            drop(old);
        }
        "removerange" => {
            let [at, number] = args.bind(["index", "count"])?;
            let (at, number) = (place(&m.plain(at)?)?, place(&m.plain(number)?)?);
            let old = list.borrow_mut().remove(at, number)?;
            drop(old);
        }
        "clear" => drop(list.take()),
        "contains" => {
            let [value] = args.bind(["item"])?;
            let has = list.borrow().values.iter().any(|v| v.is_same(&value));
            return Ok(Value::Bool(has));
        }
        "indexof" => {
            let [value, start, number] = args.bind(["value", "startindex", "count"])?;
            let or = |value: &Value, default| match value {
                Value::Missing => Ok(default),
                value => place(value),
            };
            let (start, number) = (or(&start, 0)?, or(&number, usize::MAX)?);
            let list = list.borrow();
            let mut hits = list.values.iter().skip(start).take(number);
            let hit = hits.position(|v| v.is_same(&value));
            return Ok(Value::Long(hit.map_or(-1, |at| (at + start) as i32)));
        }
        "lastindexof" => {
            let [value] = args.bind(["value"])?;
            let list = list.borrow();
            let hit = list.values.iter().rposition(|v| v.is_same(&value));
            return Ok(Value::Long(hit.map_or(-1, |at| at as i32)));
        }
        "sort" => {
            m.charge_steps(count)?;
            list.borrow_mut().sort()?;
        }
        "reverse" => list.borrow_mut().values.reverse(),
        "toarray" => {
            let values = list.borrow().values.clone();
            return Ok(Value::Array(Rc::new(Array::list(0, values)?)));
        }
        "clone" | "getrange" => {
            let (at, number) = if name == "clone" {
                (0, count)
            } else {
                let [at, number] = args.bind(["index", "count"])?;
                (place(&m.plain(at)?)?, place(&m.plain(number)?)?)
            };
            let end = at.checked_add(number).filter(|end| *end <= count);
            let end = end.ok_or_else(|| Fault::new(9))?;
            check_memory(number * ITEM_BYTES)?;
            let values = list.borrow().values[at..end].to_vec();
            let copy = RefCell::new(ArrayList::new(values));
            return Ok(super::object(super::Library::ArrayList(copy)));
        }
        "trimtosize" => list.borrow_mut().values.shrink_to_fit(),
        _ => return Err(Fault::new(438)),
    }
    Ok(Value::Empty)
}
