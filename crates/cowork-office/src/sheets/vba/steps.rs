//! Runs single statements.

use std::rc::Rc;

use super::ast::{After, Binding, Case, Expr, OnError, ProcedureKind, Resume, Step};
use super::byte_text::{from_bytes, to_bytes};
use super::convert::{
    Mixed, Operator, calculate, coerce, compare, to_bool, to_double, to_long, to_text,
};
use super::eval::{Args, Target, change};
use super::fault::{Fault, Res};
use super::functions;
use super::machine::{ErrorState, Frame, Items, Machine, Slot};
use super::objects::{self, Content, Object};
use super::record_bytes::overlay;
use super::value::{Array, Type, Value, Variable, check_memory};

/// Text that Debug.Print may write in all.
const MAX_PRINTED: usize = 1 << 20;
/// The width of the columns that a comma in Debug.Print goes to.
const COLUMN: usize = 14;
const MAX_GOSUBS: usize = 10_000;

/// A procedure that listens to an event: its module, its place there, and the object it is of.
pub type Listener = (u32, u32, Option<Rc<Object>>);

/// Where to go on after a statement.
pub enum Next {
    Step,
    Jump(usize),
    Exit,
}

impl Machine<'_> {
    pub fn step(&mut self, f: &Frame, step: &Step, at: usize) -> Res<Next> {
        match step {
            Step::Let(target, value) => {
                let value = self.eval(f, value)?;
                let target = self.reach_to_write(f, target)?;
                self.write(f, target, value, false)?;
            }
            Step::Set(target, value) => {
                let value = self.eval(f, value)?;
                let target = self.reach_to_write(f, target)?;
                self.write(f, target, value, true)?;
            }
            Step::Call(call) => {
                let target = self.reach(f, call)?;
                self.read(target)?;
            }
            Step::Jump(to) => return Ok(Next::Jump(*to)),
            Step::JumpIf(test, to) => {
                if self.is_true(f, test)? {
                    return Ok(Next::Jump(*to));
                }
            }
            Step::JumpUnless(test, to) => {
                if !self.is_true(f, test)? {
                    return Ok(Next::Jump(*to));
                }
            }
            Step::For {
                counter,
                from,
                to,
                step,
                slot,
                end,
            } => {
                let from = self.value(f, from)?;
                let to = self.value(f, to)?;
                let step = match step {
                    Some(step) => self.value(f, step)?,
                    None => Value::Integer(1),
                };
                let target = self.reach_to_write(f, counter)?;
                // The counter decides how far and in which steps it can count.
                let (to, step) = match &target {
                    Target::Place { variable, path }
                        if path.is_empty() && is_number_type(&variable.kind) =>
                    {
                        (coerce(to, &variable.kind)?, coerce(step, &variable.kind)?)
                    }
                    _ => (to, step),
                };
                self.write(f, target.clone(), from, false)?;
                let current = self.read(target)?;
                let goes_on = has_next(&current, &to, &step)?;
                self.keep(f, *slot, Slot::Count { to, step });
                if !goes_on {
                    return Ok(Next::Jump(*end));
                }
            }
            Step::Next {
                counter,
                slot,
                start,
            } => {
                let (to, step) = match &f.slots.borrow()[*slot as usize] {
                    Slot::Count { to, step } => (to.clone(), step.clone()),
                    _ => return Err(Fault::new(92)),
                };
                let target = self.reach_to_write(f, counter)?;
                let current = self.read(target.clone())?;
                let next = calculate(Operator::Add, &current, &step, false, Mixed::ByKind)?;
                let goes_on = has_next(&next, &to, &step)?;
                self.write(f, target, next, false)?;
                if goes_on {
                    return Ok(Next::Jump(*start));
                }
            }
            Step::ForEach {
                item,
                group,
                slot,
                end,
            } => {
                let group = self.eval(f, group)?;
                let items = self.items(group)?;
                self.keep(f, *slot, Slot::Each { items, at: 0 });
                if !self.next_item(f, item, *slot)? {
                    return Ok(Next::Jump(*end));
                }
            }
            Step::NextEach { item, slot, start } => {
                if self.next_item(f, item, *slot)? {
                    return Ok(Next::Jump(*start));
                }
            }
            Step::With(object, slot) => {
                let mut target = self.reach(f, object)?;
                // A record is changed where it is. An object is asked for once.
                let is_record = match &target {
                    Target::Place { variable, path } => {
                        super::eval::with_place(variable, path, |v| matches!(v, Value::Record(_)))?
                    }
                    _ => false,
                };
                if !is_record {
                    target = match self.read(target)? {
                        value @ (Value::Object(_) | Value::Record(_)) => Target::Value(value),
                        Value::Nothing => return Err(Fault::new(91)),
                        _ => return Err(Fault::new(424)),
                    };
                }
                self.keep(f, *slot, Slot::With(target));
            }
            Step::EndWith(slot) => self.keep(f, *slot, Slot::Empty),
            Step::Select(value, slot) => {
                let value = self.value(f, value)?;
                self.keep(f, *slot, Slot::Select(value));
            }
            Step::Case(cases, slot, target) => {
                let value = match &f.slots.borrow()[*slot as usize] {
                    Slot::Select(value) => value.clone(),
                    _ => return Err(Fault::new(51)),
                };
                for case in cases {
                    if self.fits(f, case, &value)? {
                        return Ok(Next::Jump(*target));
                    }
                }
            }
            Step::OnError(OnError::Clear) => {
                f.handling.set(None);
                self.error = ErrorState::default();
            }
            Step::OnError(on_error) => {
                f.on_error.set(*on_error);
                self.error = ErrorState::default();
            }
            Step::Resume(resume) => {
                let Some(failed) = f.handling.take() else {
                    return Err(Fault::new(20));
                };
                self.error = ErrorState::default();
                return Ok(Next::Jump(match resume {
                    Resume::Same => failed,
                    Resume::Next => failed + 1,
                    Resume::GoTo(to) => *to,
                }));
            }
            Step::GoSub(to) => {
                go_sub(f, at)?;
                return Ok(Next::Jump(*to));
            }
            Step::Return => {
                let Some(from) = f.returns.borrow_mut().pop() else {
                    return Err(Fault::new(3));
                };
                return Ok(Next::Jump(from + 1));
            }
            Step::Choose {
                index,
                targets,
                returns,
            } => {
                let index = to_long(&self.value(f, index)?)?;
                if !(0..=255).contains(&index) {
                    return Err(Fault::new(5));
                }
                let target = (index as usize).checked_sub(1).and_then(|i| targets.get(i));
                if let Some(target) = target {
                    if *returns {
                        go_sub(f, at)?;
                    }
                    return Ok(Next::Jump(*target));
                }
            }
            Step::ReDim {
                target,
                bounds,
                kind,
                keeps,
            } => {
                let bounds = self.dimensions(f.module, Some(f), bounds)?;
                let place = self.reach_to_resize(f, target)?;
                self.resize(f, place, bounds, kind.as_ref(), *keeps)?;
            }
            Step::Erase(target) => {
                let place = self.reach(f, target)?;
                self.erase(f, &place)?;
            }
            Step::SetMid {
                target,
                start,
                length,
                value,
                in_bytes,
            } => {
                let place = self.reach_to_write(f, target)?;
                let old = self.read(place.clone())?;
                let start = to_long(&self.value(f, start)?)?;
                let new = self.value(f, value)?;
                let length = match length {
                    Some(length) => to_long(&self.value(f, length)?)?,
                    None => i32::MAX,
                };
                if *in_bytes {
                    let changed = with_bytes(&old, start, length, &new)?;
                    self.write(f, place, changed, false)?;
                    return Ok(Next::Step);
                }
                let (text, new) = (to_text(&old)?, to_text(&new)?);
                let count = text.count();
                if start < 1 || start as usize > count || length < 0 {
                    return Err(Fault::new(5));
                }
                // The text keeps its length.
                let start = start as usize - 1;
                let length = (length as usize).min(new.count()).min(count - start);
                let changed = format!(
                    "{}{}{}",
                    text.part(0, start),
                    new.part(0, length),
                    text.part(start + length, usize::MAX)
                );
                self.write(f, place, Value::text(changed), false)?;
            }
            Step::Align {
                target,
                value,
                right,
            } => {
                let value = self.eval(f, value)?;
                let place = self.reach_to_write(f, target)?;
                if let Value::Record(source) = &value {
                    let old = self.read(place.clone())?;
                    let value = match &old {
                        Value::Record(old) if !Rc::ptr_eq(&old.kind, &source.kind) => {
                            overlay(old, source)?
                        }
                        _ => value,
                    };
                    self.write(f, place, value, false)?;
                    return Ok(Next::Step);
                }
                let width = to_text(&self.read(place.clone())?)?.count();
                let value = self.plain(value)?;
                let text = to_text(&value)?;
                let part = text.part(0, width);
                let space = " ".repeat(width - part.chars().count());
                let aligned = if *right {
                    space + part
                } else {
                    part.to_owned() + &space
                };
                self.write(f, place, Value::text(aligned), false)?;
            }
            Step::Print(items) => self.print(f, items)?,
            Step::Raise(number) => {
                let number = to_long(&self.value(f, number)?)?;
                return Err(Fault::new(number));
            }
            Step::RaiseEvent(name, arguments) => {
                self.raise_event(f, name, arguments)?;
            }
            Step::Refused(what) => return self.refuse(what),
            Step::Pause => functions::pause(self, "The macro reached a Stop statement.")?,
            Step::Exit => {
                if f.handling.get().is_some() {
                    self.error = ErrorState::default();
                }
                return Ok(Next::Exit);
            }
            Step::End => return Err(Fault::end()),
        }
        Ok(Next::Step)
    }

    fn keep(&mut self, f: &Frame, slot: u32, value: Slot) {
        // What was there may end an object, which must not find the slots borrowed.
        let old = std::mem::replace(&mut f.slots.borrow_mut()[slot as usize], value);
        drop(old);
    }

    fn is_true(&mut self, f: &Frame, test: &Expr) -> Res<bool> {
        match self.value(f, test)? {
            // Null is not true, and not an error either.
            Value::Null => Ok(false),
            value => to_bool(&value),
        }
    }

    /// Finds what an assignment writes to. The name of a function is its result here.
    fn reach_to_write(&mut self, f: &Frame, target: &Expr) -> Res<Target> {
        let callee = match target {
            Expr::Call(callee, _) => callee,
            target => target,
        };
        // Most statements change a variable of their procedure.
        if let Expr::Name(_, binding) = callee
            && matches!(binding.get(), Binding::Local(_))
        {
            return self.reach(f, target);
        }
        if let Some(property) = self.reach_property(f, target)? {
            return Ok(property);
        }
        let found = self.reach(f, target)?;
        // In `names(1)(2) = 3`, the array can be a copy that only lives until the statement ends.
        if let (Target::Value(value), Expr::Call(callee, _)) = (&found, target)
            && !matches!(value, Value::Object(_))
            && matches!(&**callee, Expr::Call(..))
        {
            let variable = Variable::new(value.clone(), Type::Variant);
            let path = Vec::new();
            return Ok(Target::Place { variable, path });
        }
        Ok(found)
    }

    /// The same for ReDim, which also declares its array.
    fn reach_to_resize(&mut self, f: &Frame, target: &Expr) -> Res<Target> {
        if let Expr::Name(name, cell) = target
            && cell.get() == Binding::Unknown
            && self.module(f.module).has_explicit
        {
            let modules = self.modules.clone();
            let module = &modules[f.module as usize];
            let procedure = &module.procedures[f.procedure as usize];
            let is_known = procedure.names.borrow().contains_key(&name.lower)
                || super::machine::in_module(module, f.module, name, true).is_some()
                || matches!(
                    self.look_up_outside(name),
                    Some(Binding::Variable { .. })
                );
            if !is_known {
                self.add_local(module, procedure, name)?;
            }
        }
        self.reach(f, target)
    }

    fn fits(&mut self, f: &Frame, case: &Case, value: &Value) -> Res<bool> {
        let ignores_case = self.module(f.module).ignores_case;
        // A text with a number in it is compared with a number as one.
        let compares = |operator: Operator, a: &Value, b: &Value| {
            let result = calculate(operator, a, b, ignores_case, Mixed::AsNumbers);
            match result {
                Ok(result) => Ok(matches!(result, Value::Bool(true))),
                Err(fault) if fault.number == 13 => {
                    let result = calculate(operator, a, b, ignores_case, Mixed::ByKind)?;
                    Ok(matches!(result, Value::Bool(true)))
                }
                Err(fault) => Err(fault),
            }
        };
        match case {
            Case::Is(operator, other) => {
                let other = self.value(f, other)?;
                compares(*operator, value, &other)
            }
            Case::Range(first, last) => {
                let first = self.value(f, first)?;
                let last = self.value(f, last)?;
                Ok(compares(Operator::GreaterOrEqual, value, &first)?
                    && compares(Operator::LessOrEqual, value, &last)?)
            }
        }
    }

    /// Everything that For Each would find in a collection or list.
    pub fn values_of(&mut self, group: Value) -> Res<Vec<Value>> {
        match self.items(group)? {
            Items::List(values) => Ok(values),
            Items::Array(array) => Ok(array.values().to_vec()),
            Items::Range(..) => Err(Fault::new(13)),
        }
    }

    /// What For Each goes through.
    fn items(&mut self, group: Value) -> Res<Items> {
        let object = match group {
            Value::Array(array) => return Ok(Items::Array(array)),
            Value::Object(object) => object,
            Value::Nothing => return Err(Fault::new(91)),
            _ => return Err(Fault::new(13)),
        };
        match &object.content {
            Content::Collection(items) => Ok(Items::List(items.borrow().values())),
            Content::Dictionary(items) => Ok(Items::List(items.borrow().keys())),
            Content::Library(library) => library.items().map(Items::List),
            Content::Form(form, piece) => {
                let form = form.clone();
                self.piece_items(&form, piece).map(Items::List)
            }
            Content::Forms => {
                let forms = self.forms.owners().into_iter().map(Value::Object);
                Ok(Items::List(forms.collect()))
            }
            Content::Instance { module, .. } => {
                let Some(name) = self.module(*module).enumerator.clone() else {
                    return Err(Fault::new(438));
                };
                self.check_stack()?;
                let group = self.member(&object, Some(&name), Args::default())?;
                self.items(group)
            }
            Content::Excel(thing) => {
                if let Some(count) = self.excel_range_count(thing)? {
                    return Ok(Items::Range(object.clone(), count));
                }
                self.excel_items(thing).map(Items::List)
            }
            _ => Err(Fault::new(438)),
        }
    }

    /// Gives the variable of For Each the next item, if there is one.
    fn next_item(&mut self, f: &Frame, item: &Expr, slot: u32) -> Res<bool> {
        enum Found {
            Value(Value),
            Cell(Rc<Object>, usize),
            End { of_array: bool },
        }
        let found = match &mut f.slots.borrow_mut()[slot as usize] {
            Slot::Each { items, at } => {
                *at += 1;
                let place = *at - 1;
                let found = match items {
                    Items::List(values) => values.get(place).cloned().map(Found::Value),
                    Items::Array(array) => array.values().get(place).cloned().map(Found::Value),
                    Items::Range(range, count) => {
                        (place < *count).then(|| Found::Cell(range.clone(), place))
                    }
                };
                found.unwrap_or(Found::End {
                    of_array: matches!(items, Items::Array(_)),
                })
            }
            _ => return Err(Fault::new(92)),
        };
        let value = match found {
            Found::End { of_array } => {
                self.keep(f, slot, Slot::Empty);
                if !of_array {
                    // Macros ask with `Is Nothing` whether the loop came to its end.
                    let target = self.reach_to_write(f, item)?;
                    let is_variant = matches!(
                        &target,
                        Target::Place { variable, path }
                            if path.is_empty() && variable.kind == Type::Variant
                    );
                    let none = if is_variant {
                        Value::Empty
                    } else {
                        Value::Nothing
                    };
                    self.write(f, target, none, !is_variant)?;
                }
                return Ok(false);
            }
            Found::Value(value) => value,
            Found::Cell(range, place) => match range.as_excel() {
                Some(range) => self.excel_range_item(range, place)?,
                None => return Err(Fault::new(51)),
            },
        };
        let target = self.reach_to_write(f, item)?;
        let is_set = matches!(value, Value::Object(_) | Value::Nothing);
        self.write(f, target, value, is_set)?;
        Ok(true)
    }

    fn resize(
        &mut self,
        f: &Frame,
        place: Target,
        bounds: Vec<super::value::Dimension>,
        kind: Option<&Type>,
        keeps: bool,
    ) -> Res<()> {
        let Target::Place { variable, path } = place else {
            return Err(Fault::new(13));
        };
        let old = super::eval::with_place(&variable, &path, Value::clone)?;
        let element = match (&old, kind) {
            (Value::Array(array), _) if array.is_fixed => return Err(Fault::new(10)),
            (Value::Array(array), None) => array.element.clone(),
            (_, Some(kind)) => self.known_type(f.module, kind)?,
            _ => Type::Variant,
        };
        let fill = self.default_of(f.module, &element)?;
        let new = match &old {
            Value::Array(array) if keeps && !array.dimensions.is_empty() => {
                array.resized(bounds, &fill)?
            }
            _ => Array::new(bounds, element, &fill)?,
        };
        drop(old);
        self.charge_steps(new.values().len() / 64)?;
        let mut new = Some(Value::Array(Rc::new(new)));
        let mut value = variable.value.borrow_mut();
        change(&mut value, &path, &mut |item, _| {
            *item = new.take().unwrap_or(Value::Empty);
            Ok(())
        })
    }

    fn erase(&mut self, f: &Frame, place: &Target) -> Res<()> {
        let Target::Place { variable, path } = place else {
            return Err(Fault::new(13));
        };
        let element = super::eval::with_place(variable, path, |value| match value {
            Value::Array(array) => Some(array.element.clone()),
            _ => None,
        })?;
        let fill = self.default_of(f.module, &element.ok_or_else(|| Fault::new(13))?)?;
        change(&mut variable.value.borrow_mut(), path, &mut |value, _| {
            if let Value::Array(array) = value {
                let array = Rc::make_mut(array);
                if array.is_fixed {
                    array.fill(&fill);
                } else {
                    array.clear();
                }
            }
            Ok(())
        })
    }

    fn print(&mut self, f: &Frame, items: &[(Option<Expr>, After)]) -> Res<()> {
        for (value, after) in items {
            if let Some(expression) = value {
                match spacing(expression) {
                    Some((name, count)) => {
                        let count = match count {
                            Some(count) => to_long(&self.value(f, count)?)?.clamp(0, 1000) as usize,
                            None => COLUMN,
                        };
                        let width = self.printed.chars().count();
                        let count = if name == "tab" {
                            (count.max(1) - 1).saturating_sub(width)
                        } else {
                            count
                        };
                        self.printed.push_str(&" ".repeat(count));
                    }
                    None => {
                        let value = self.value(f, expression)?;
                        let text = printed(&value)?;
                        check_memory(text.len())?;
                        self.printed.push_str(&text);
                    }
                }
            }
            match after {
                After::Nothing => {}
                After::Column => {
                    let width = self.printed.chars().count();
                    self.printed.push_str(&" ".repeat(COLUMN - width % COLUMN));
                }
                After::Line => {
                    let line = std::mem::take(&mut self.printed);
                    self.print_line(&line)?;
                }
            }
        }
        if self.printed.len() > MAX_PRINTED {
            return Err(Fault::limit("The macro prints too much."));
        }
        Ok(())
    }

    pub fn print_line(&mut self, line: &str) -> Res<()> {
        self.printed_bytes += line.len() + 1;
        if self.printed_bytes > MAX_PRINTED {
            return Err(Fault::limit("The macro prints too much."));
        }
        self.host.print(line);
        Ok(())
    }

    /// Calls the procedures of all variables that listen to the object.
    fn raise_event(
        &mut self,
        f: &Frame,
        name: &super::lexer::Name,
        arguments: &[super::ast::Argument],
    ) -> Res<()> {
        let Some(me) = &f.me else {
            return Ok(());
        };
        for (module, procedure, owner) in self.listeners(&name.lower, &|o| Rc::ptr_eq(o, me))? {
            self.call(f, module, procedure, owner, arguments)?;
        }
        Ok(())
    }

    /// The procedures of variables declared WithEvents that listen to an event of an object: their
    /// module, their place in it, and the object that they belong to.
    pub fn listeners(
        &mut self,
        event: &str,
        is_source: &dyn Fn(&Rc<Object>) -> bool,
    ) -> Res<Vec<Listener>> {
        let modules = self.modules.clone();
        let mut calls = Vec::new();
        let instances = objects::instances();
        for (i, module) in modules.iter().enumerate() {
            for (at, _) in module
                .variables
                .iter()
                .enumerate()
                .filter(|(_, v)| v.has_events)
            {
                let handler = format!("{}_{event}", module.variables[at].name.lower);
                let Some(procedure) = module.procedure(&handler, &[ProcedureKind::Sub]) else {
                    continue;
                };
                let mut owners: Vec<Option<Rc<Object>>> = vec![None];
                if module.is_class() {
                    let own = |o: &&Rc<Object>| matches!(&o.content, Content::Instance { module, .. } if *module == i as u32);
                    owners = instances.iter().filter(own).cloned().map(Some).collect();
                }
                for owner in owners {
                    let variable = self.module_variable(i as u32, at as u32, owner.as_ref())?;
                    if matches!(&*variable.value.borrow(), Value::Object(o) if is_source(o)) {
                        calls.push((i as u32, procedure as u32, owner));
                    }
                }
            }
        }
        Ok(calls)
    }
}

fn go_sub(f: &Frame, at: usize) -> Res<()> {
    let mut returns = f.returns.borrow_mut();
    if returns.len() >= MAX_GOSUBS {
        return Err(Fault::new(28));
    }
    returns.push(at);
    Ok(())
}

fn is_number_type(kind: &Type) -> bool {
    matches!(
        kind,
        Type::Byte
            | Type::Integer
            | Type::Long
            | Type::LongLong
            | Type::Single
            | Type::Double
            | Type::Currency
            | Type::Decimal
            | Type::Date
    )
}

/// A text with some of its bytes replaced, which keeps its length.
fn with_bytes(text: &Value, start: i32, length: i32, new: &Value) -> Res {
    let (mut bytes, new) = (to_bytes(text)?, to_bytes(new)?);
    let start = usize::try_from(start).ok().and_then(|at| at.checked_sub(1));
    let start = start.filter(|at| *at < bytes.len());
    let (Some(start), Ok(length)) = (start, usize::try_from(length)) else {
        return Err(Fault::new(5));
    };
    let count = length.min(new.len()).min(bytes.len() - start);
    bytes[start..start + count].copy_from_slice(&new[..count]);
    from_bytes(bytes)
}

/// Whether a loop has not reached its end.
fn has_next(current: &Value, to: &Value, step: &Value) -> Res<bool> {
    let long = |v: &Value| match v {
        Value::Integer(v) => Some(i32::from(*v)),
        Value::Long(v) => Some(*v),
        _ => None,
    };
    if let (Some(current), Some(to), Some(step)) = (long(current), long(to), long(step)) {
        return Ok(if step >= 0 {
            current <= to
        } else {
            current >= to
        });
    }
    let order = compare(current, to, false, Mixed::AsNumbers)?;
    let order = order.ok_or_else(|| Fault::new(94))?;
    Ok(if to_double(step)? >= 0.0 {
        order.is_le()
    } else {
        order.is_ge()
    })
}

/// `Spc(3)` and `Tab(10)` in Debug.Print.
fn spacing(expression: &Expr) -> Option<(&str, Option<&Expr>)> {
    let (callee, arguments) = match expression {
        Expr::Call(callee, arguments) => (&**callee, arguments.as_slice()),
        other => (other, [].as_slice()),
    };
    match callee {
        Expr::Name(name, _) if matches!(&*name.lower, "spc" | "tab") => Some((
            &name.lower,
            arguments.first().and_then(|a| a.value.as_ref()),
        )),
        _ => None,
    }
}

/// A value as Debug.Print shows it: numbers have room for a sign and a space after them.
fn printed(value: &Value) -> Res<String> {
    Ok(match value {
        Value::Null => "Null".into(),
        Value::Missing => "Error 448".into(),
        Value::Bool(_) | Value::Date(_) => to_text(value)?.to_string(),
        value if value.is_number() => {
            let text = to_text(value)?;
            let space = if text.starts_with('-') { "" } else { " " };
            format!("{space}{} ", &*text)
        }
        value => to_text(&coerce(value.clone(), &Type::Variant)?)?.to_string(),
    })
}
