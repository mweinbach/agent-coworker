//! Classes that stand in for others: `Implements Shape` and procedures such as `Shape_Draw`.

use std::rc::Rc;

use super::ast::ProcedureKind;
use super::eval::{Key, Target, with_place};
use super::lexer::Name;
use super::machine::Machine;
use super::value::{Type, Value};

const KINDS: [ProcedureKind; 5] = [
    ProcedureKind::Sub,
    ProcedureKind::Function,
    ProcedureKind::Get,
    ProcedureKind::Let,
    ProcedureKind::Set,
];

/// The class that a variable, or an item of an array, is declared with.
pub fn declared_class(target: &Target) -> Option<Rc<str>> {
    let Target::Place { variable, path } = target else {
        return None;
    };
    let kind = match path.split_last() {
        None => variable.kind.clone(),
        Some((Key::Index(_), outer)) => with_place(variable, outer, |v| match v {
            Value::Array(array) => array.element.clone(),
            _ => Type::Variant,
        })
        .ok()?,
        Some((Key::Field(name), outer)) => with_place(variable, outer, |v| match v {
            Value::Record(record) => {
                let at = record.field(name).ok();
                at.map_or(Type::Variant, |at| record.kind.fields[at].1.clone())
            }
            _ => Type::Variant,
        })
        .ok()?,
    };
    match kind {
        Type::Named(name) => Some(name),
        _ => None,
    }
}

impl Machine<'_> {
    /// The procedure of a class that stands for a member of a class it implements. That of
    /// `declared`, which is how the macro sees the object, comes before the members of its own.
    pub fn implemented(&self, module: u32, name: &Name, declared: Option<&str>) -> Option<Name> {
        let module = self.module(module);
        let named = |interface: &Name| {
            let name = Name::new(&format!("{}_{}", interface.shown, name.shown));
            module.procedure(&name, &KINDS).map(|_| name)
        };
        let seen = module
            .implements
            .iter()
            .find(|i| Some(&*i.lower) == declared);
        if let Some(interface) = seen {
            return named(interface);
        }
        let has_own = module.variables.iter().any(|v| v.name.lower == name.lower)
            || module.procedure(name, &KINDS).is_some();
        if has_own {
            return None;
        }
        module.implements.iter().find_map(named)
    }
}
