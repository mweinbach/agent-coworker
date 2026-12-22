//! Evaluates expressions, and finds the places that assignments write to.

use std::cell::Cell;
use std::rc::Rc;

use super::ast::{Argument, Binding, Expr, Procedure, ProcedureKind};
use super::byte_text::{to_array, to_bytes};
use super::constants;
use super::convert::{self, Mixed, Operator, calculate, coerce, to_long};
use super::excel;
use super::fault::{Fault, Res};
use super::functions;
use super::interfaces::declared_class;
use super::lexer::Name;
use super::library;
use super::machine::{Frame, Machine, Slot};
use super::objects::{Content, Object};
use super::project::ModuleKind;
use super::value::{Array, Type, Value, Variable, check_memory};

/// Arguments of a function of the language or of a member of an object.
#[derive(Debug, Clone, Default)]
pub struct Args {
    values: Vec<Value>,
    names: Vec<(Rc<str>, Value)>,
    /// Whether the member looked at them. Otherwise they belong to what it gives back.
    is_used: Cell<bool>,
}

impl Args {
    pub fn new(values: Vec<Value>) -> Self {
        Self {
            values,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.names.is_empty()
    }

    pub fn is_used(&self) -> bool {
        self.is_used.get()
    }

    /// All values in their order, for members that take any number of them.
    pub fn all(&self) -> &[Value] {
        self.is_used.set(true);
        &self.values
    }

    /// One value for each parameter, by its place or by its name in lower case.
    pub fn bind<const N: usize>(&self, parameters: [&str; N]) -> Res<[Value; N]> {
        self.is_used.set(true);
        if self.values.len() > N {
            return Err(Fault::new(450));
        }
        let mut out =
            std::array::from_fn(|i| self.values.get(i).cloned().unwrap_or(Value::Missing));
        for (name, value) in &self.names {
            let Some(at) = parameters.iter().position(|p| *p == &**name) else {
                return Err(Fault::with(
                    448,
                    format!("There is no argument \"{name}\"."),
                ));
            };
            out[at] = value.clone();
        }
        Ok(out)
    }

    /// The same for a list of parameters that is not known when this is compiled.
    pub fn bind_list(&self, parameters: &[&str]) -> Res<Vec<Value>> {
        self.is_used.set(true);
        if self.values.len() > parameters.len() {
            return Err(Fault::new(450));
        }
        let mut out = self.values.clone();
        out.resize(parameters.len(), Value::Missing);
        for (name, value) in &self.names {
            let Some(at) = parameters.iter().position(|p| *p == &**name) else {
                return Err(Fault::with(
                    448,
                    format!("There is no argument \"{name}\"."),
                ));
            };
            out[at] = value.clone();
        }
        Ok(out)
    }
}

/// One step into an array or a record.
#[derive(Debug, Clone)]
pub enum Key {
    Index(Vec<i32>),
    Field(Name),
}

/// What an expression points at.
#[derive(Debug, Clone)]
pub enum Target {
    /// A variable or a part of what it holds.
    Place {
        variable: Rc<Variable>,
        path: Vec<Key>,
    },
    /// A member of an object that has not been asked for yet.
    Member {
        object: Rc<Object>,
        name: Name,
        args: Args,
    },
    /// A property of a module that has no objects.
    Property {
        module: u32,
        name: Name,
        args: Args,
    },
    Value(Value),
}

impl Target {
    fn variable(variable: Rc<Variable>) -> Self {
        Self::Place {
            variable,
            path: Vec::new(),
        }
    }
}

const NO_ARGUMENTS: &[Argument] = &[];

impl Machine<'_> {
    pub fn eval(&mut self, f: &Frame, expression: &Expr) -> Res {
        self.check_stack()?;
        match expression {
            Expr::Constant(value) => Ok(value.clone()),
            Expr::Group(inner) => {
                // What is in parentheses is a value, except for an object without one.
                self.eval(f, inner)
            }
            Expr::Not(inner) => convert::not(&self.value(f, inner)?),
            Expr::Negate(inner) => convert::negate(&self.value(f, inner)?),
            Expr::Binary(Operator::Is, a, b) => {
                let (a, b) = (self.eval(f, a)?, self.eval(f, b)?);
                Ok(Value::Bool(match (&a, &b) {
                    (Value::Nothing, Value::Nothing) => true,
                    (Value::Object(a), Value::Object(b)) => is_same(a, b),
                    (Value::Object(_), Value::Nothing) | (Value::Nothing, Value::Object(_)) => {
                        false
                    }
                    _ => return Err(Fault::new(424)),
                }))
            }
            Expr::Binary(operator, a, b) => {
                let (x, y) = (self.value(f, a)?, self.value(f, b)?);
                let mixed = match (&x, &y) {
                    (Value::Text(_), Value::Text(_)) => Mixed::ByKind,
                    (Value::Text(_), _) | (_, Value::Text(_)) => self.mixed(f, a, b),
                    _ => Mixed::ByKind,
                };
                let ignores_case = self.module(f.module).ignores_case;
                calculate(*operator, &x, &y, ignores_case, mixed)
            }
            Expr::Me => match &f.me {
                Some(me) => Ok(Value::Object(me.clone())),
                None => Err(Fault::new(424)),
            },
            Expr::New(name) => self.new_object(name),
            Expr::TypeOf(value, name) => match self.eval(f, value)? {
                Value::Object(object) => Ok(Value::Bool(self.is_a(&object, name))),
                Value::Nothing => Ok(Value::Bool(false)),
                _ => Err(Fault::new(424)),
            },
            Expr::Evaluate(text) => self.excel_evaluate(text),
            Expr::Name(name, binding) => {
                if let Binding::Local(at) = self.bind(f, name, binding)? {
                    let variable = self.local(f, at)?;
                    self.make_object(&variable, f.module)?;
                    return Ok(variable.get());
                }
                let target = self.reach(f, expression)?;
                self.read(target)
            }
            _ => {
                let target = self.reach(f, expression)?;
                self.read(target)
            }
        }
    }

    /// The value of an expression, where an object gives its default member.
    pub fn value(&mut self, f: &Frame, expression: &Expr) -> Res {
        let value = self.eval(f, expression)?;
        self.plain(value)
    }

    /// The value itself, or that of the default member of an object.
    pub fn plain(&mut self, value: Value) -> Res {
        let mut value = value;
        // An object may give an object again, but not without an end.
        for _ in 0..8 {
            let Value::Object(object) = &value else {
                return Ok(value);
            };
            let object = object.clone();
            value = self.member(&object, None, Args::default())?;
        }
        Err(Fault::new(13))
    }

    /// How declarations say that a number and a text are compared.
    fn mixed(&mut self, f: &Frame, a: &Expr, b: &Expr) -> Mixed {
        match (self.is_declared_text(f, a), self.is_declared_text(f, b)) {
            (Some(false), _) | (_, Some(false)) => Mixed::AsNumbers,
            (Some(true), _) | (_, Some(true)) => Mixed::AsText,
            _ => Mixed::ByKind,
        }
    }

    /// Whether an expression is always a text, always a number, or not known before.
    fn is_declared_text(&mut self, f: &Frame, expression: &Expr) -> Option<bool> {
        let of_type = |kind: &Type| match kind {
            Type::Variant | Type::Object | Type::Named(_) => None,
            Type::String | Type::FixedString(_) => Some(true),
            _ => Some(false),
        };
        match expression {
            Expr::Constant(Value::Text(_)) => Some(true),
            Expr::Constant(value) if value.is_number() => Some(false),
            Expr::Group(inner) => self.is_declared_text(f, inner),
            Expr::Binary(Operator::Join, ..) => Some(true),
            Expr::Name(name, binding) => match self.bind(f, name, binding).ok()? {
                Binding::Local(at) => of_type(&self.local(f, at).ok()?.kind),
                Binding::Variable { module, at } => {
                    of_type(&self.module_variable(module, at, f.me.as_ref()).ok()?.kind)
                }
                Binding::Constant { module, at } => {
                    let value = self.constant(module, at).ok()?;
                    Some(matches!(value, Value::Text(_)))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub fn new_object(&mut self, name: &Name) -> Res {
        if let Some(module) = self.class(name) {
            return self.instance(module).map(Value::Object);
        }
        match &*name.lower {
            "collection" => Ok(Object::collection()),
            "dictionary" => Ok(functions::dictionary()),
            class if let Some(object) = library::create(class) => Ok(object),
            _ => self.refuse(&format!("create objects of the class {}", name.shown)),
        }
    }

    /// Makes the object of a variable that was declared with As New.
    fn make_object(&mut self, variable: &Variable, module: u32) -> Res<()> {
        if !variable.makes_object || !matches!(*variable.value.borrow(), Value::Nothing) {
            return Ok(());
        }
        let Type::Named(name) = &variable.kind else {
            return Ok(());
        };
        let _ = module;
        let object = self.new_object(&Name::new(name))?;
        variable.value.replace(object);
        Ok(())
    }

    fn args(&mut self, f: &Frame, arguments: &[Argument]) -> Res<Args> {
        let mut args = Args::default();
        for argument in arguments {
            let value = match &argument.value {
                Some(value) => self.eval(f, value)?,
                None => Value::Missing,
            };
            match &argument.name {
                Some(name) => args.names.push((name.lower.clone(), value)),
                None => args.values.push(value),
            }
        }
        Ok(args)
    }

    /// Finds what an expression points at, without reading it yet.
    pub fn reach(&mut self, f: &Frame, expression: &Expr) -> Res<Target> {
        self.check_stack()?;
        match expression {
            Expr::Name(name, binding) => self.reach_name(f, name, binding, None),
            Expr::Member(base, name) => self.reach_member(f, base, name, None),
            Expr::With(slot) => match f.slots.borrow().get(*slot as usize) {
                Some(Slot::With(target)) => Ok(target.clone()),
                _ => Err(Fault::new(91)),
            },
            Expr::Item(base, name) => {
                let target = self.reach(f, base)?;
                let object = self.read(target)?;
                self.index(
                    Target::Value(object),
                    Args::new(vec![Value::text(&*name.shown)]),
                )
            }
            Expr::Call(callee, arguments) => match &**callee {
                Expr::Name(name, binding) => self.reach_name(f, name, binding, Some(arguments)),
                Expr::Member(base, name) => self.reach_member(f, base, name, Some(arguments)),
                callee => {
                    let target = self.reach(f, callee)?;
                    let args = self.args(f, arguments)?;
                    self.index(target, args)
                }
            },
            other => self.eval(f, other).map(Target::Value),
        }
    }

    fn reach_name(
        &mut self,
        f: &Frame,
        name: &Name,
        binding: &Cell<Binding>,
        arguments: Option<&[Argument]>,
    ) -> Res<Target> {
        let found = self.bind(f, name, binding)?;
        if let (Binding::Local(Procedure::RESULT), Some(arguments)) = (found, arguments) {
            // With arguments, the name of a function calls it again.
            let procedure =
                &self.modules.clone()[f.module as usize].procedures[f.procedure as usize];
            if procedure.has_result() && (arguments.is_empty() || !procedure.parameters.is_empty())
            {
                let me = f.me.clone();
                return self
                    .call(f, f.module, f.procedure, me, arguments)
                    .map(Target::Value);
            }
        }
        self.reach_binding(f, name, found, arguments)
    }

    fn reach_binding(
        &mut self,
        f: &Frame,
        name: &Name,
        found: Binding,
        arguments: Option<&[Argument]>,
    ) -> Res<Target> {
        let written = arguments.unwrap_or(NO_ARGUMENTS);
        let variable = match found {
            Binding::Local(at) => {
                let variable = self.local(f, at)?;
                // A name that nothing declares or sets, and that is called, is a missing procedure.
                let is_called = arguments.is_some() && !self.is_declared(f, at);
                if is_called && matches!(*variable.value.borrow(), Value::Empty) {
                    return self.invalid(format!(
                        "There is no Sub or Function with the name \"{}\".",
                        name.shown
                    ));
                }
                variable
            }
            Binding::Variable { module, at } => self.module_variable(module, at, f.me.as_ref())?,
            Binding::Procedure { module, at } => {
                let is_property = !matches!(
                    self.module(module).procedures[at as usize].kind,
                    ProcedureKind::Sub | ProcedureKind::Function
                );
                let me = if self.module(module).is_class() {
                    f.me.clone()
                } else {
                    None
                };
                if !is_property {
                    return self.call(f, module, at, me, written).map(Target::Value);
                }
                if let Some(me) = me {
                    let args = self.args(f, written)?;
                    return Ok(Target::Member {
                        object: me,
                        name: name.clone(),
                        args,
                    });
                }
                // A property of a module, which is read here. Writing one goes another way.
                let Some(at) = self.module(module).procedure(name, &[ProcedureKind::Get]) else {
                    return Err(Fault::new(451));
                };
                return self
                    .call(f, module, at as u32, None, written)
                    .map(Target::Value);
            }
            Binding::Constant { module, at } => {
                let value = self.constant(module, at)?;
                return self.index_written(f, Target::Value(value), written);
            }
            Binding::Known(at) => return Ok(Target::Value(constants::value(at))),
            Binding::Module(at) => {
                let object = self.module_object(at)?;
                return self.index_written(f, Target::Value(Value::Object(object)), written);
            }
            Binding::Function(at) => {
                let args = self.args(f, written)?;
                return functions::call(self, at, &args).map(Target::Value);
            }
            Binding::Global | Binding::Own => {
                let own = match self.module(f.module).kind {
                    ModuleKind::Form => f.me.clone(),
                    _ => self.document(f.module),
                };
                let object = match (found, own) {
                    (Binding::Own, Some(object)) => object,
                    _ => self.excel.application(),
                };
                let args = self.args(f, written)?;
                return Ok(Target::Member {
                    object,
                    name: name.clone(),
                    args,
                });
            }
            Binding::Prefix | Binding::Unknown => {
                return Err(Fault::with(
                    424,
                    format!("\"{}\" is not a value.", name.shown),
                ));
            }
        };
        self.make_object(&variable, f.module)?;
        self.index_written(f, Target::variable(variable), written)
    }

    fn index_written(&mut self, f: &Frame, target: Target, written: &[Argument]) -> Res<Target> {
        if written.is_empty() {
            return Ok(target);
        }
        let args = self.args(f, written)?;
        self.index(target, args)
    }

    fn reach_member(
        &mut self,
        f: &Frame,
        base: &Expr,
        name: &Name,
        arguments: Option<&[Argument]>,
    ) -> Res<Target> {
        let written = arguments.unwrap_or(NO_ARGUMENTS);
        // The name of a module, a library, or an enumeration only says where to look.
        if let Some(found) = self.reach_through_prefix(f, base, name)? {
            return self.reach_binding(f, name, found, arguments);
        }
        let mut target = self.reach(f, base)?;
        if let Target::Place { variable, path } = &mut target {
            let is_record = with_place(variable, path, |v| matches!(v, Value::Record(_)))?;
            if is_record {
                path.push(Key::Field(name.clone()));
                return self.index_written(f, target, written);
            }
        }
        let declared = if self.has_interfaces {
            declared_class(&target)
        } else {
            None
        };
        let object = match self.read(target)? {
            Value::Object(object) => object,
            Value::Nothing => return Err(Fault::new(91)),
            Value::Record(record) => {
                let value = record.get(record.field(name)?).clone();
                return self.index_written(f, Target::Value(value), written);
            }
            _ => return Err(Fault::new(424)),
        };
        if let Content::Instance { module, .. } = &object.content {
            let module = *module;
            let implemented = if self.has_interfaces {
                self.implemented(module, name, declared.as_deref())
            } else {
                None
            };
            // Such a procedure is private in its class.
            let own = f.module == module || implemented.is_some();
            let name = implemented.as_ref().unwrap_or(name);
            let kinds = [ProcedureKind::Sub, ProcedureKind::Function];
            if let Some(at) = self.find_procedure(module, name, &kinds, own)? {
                return self
                    .call(f, module, at, Some(object), written)
                    .map(Target::Value);
            }
            let variables = &self.module(module).variables;
            let variable = variables
                .iter()
                .position(|v| v.name.lower == name.lower && (v.is_public || own));
            if let Some(at) = variable {
                let variable = self.module_variable(module, at as u32, Some(&object))?;
                self.make_object(&variable, module)?;
                return self.index_written(f, Target::variable(variable), written);
            }
            let args = self.args(f, written)?;
            let name = name.clone();
            return Ok(Target::Member { object, name, args });
        }
        if let Some(target) = self.reach_document_member(f, &object, name, written)? {
            return Ok(target);
        }
        let args = self.args(f, written)?;
        Ok(Target::Member {
            object,
            name: name.clone(),
            args,
        })
    }

    /// What code in the module of a sheet or workbook adds to it, as in `Sheet1.Refresh`.
    fn reach_document_member(
        &mut self,
        f: &Frame,
        object: &Rc<Object>,
        name: &Name,
        written: &[Argument],
    ) -> Res<Option<Target>> {
        let Some(code_name) = object.as_excel().and_then(|t| self.excel.code_name(t)) else {
            return Ok(None);
        };
        let modules = self.modules.clone();
        let is_it =
            |m: &super::ast::Module| m.kind == ModuleKind::Document && *m.name.lower == *code_name;
        let Some(at) = modules.iter().position(is_it) else {
            return Ok(None);
        };
        match super::machine::in_module(&modules[at], at as u32, name, f.module == at as u32) {
            Some(found) => self.reach_binding(f, name, found, Some(written)).map(Some),
            None => Ok(None),
        }
    }

    /// Finds a member of a module, a library, or an enumeration that is named before the dot.
    fn reach_through_prefix(
        &mut self,
        f: &Frame,
        base: &Expr,
        name: &Name,
    ) -> Res<Option<Binding>> {
        let base_name = match base {
            Expr::Name(base, binding) => {
                let found = self.bind(f, base, binding)?;
                match found {
                    Binding::Prefix => base,
                    Binding::Module(at) if self.module(at).kind == ModuleKind::Standard => {
                        let own = f.module == at;
                        let found = super::machine::in_module(self.module(at), at, name, own);
                        return match found {
                            Some(found) => Ok(Some(found)),
                            None => self.invalid(format!(
                                "The module \"{}\" has no \"{}\".",
                                base.shown, name.shown
                            )),
                        };
                    }
                    _ => return Ok(None),
                }
            }
            // `VBA.Strings.Left` or `Excel.XlDirection.xlUp`
            Expr::Member(outer, base) => match &**outer {
                Expr::Name(outer, binding) if self.bind(f, outer, binding)? == Binding::Prefix => {
                    let is_part = matches!(
                        &*base.lower,
                        "strings"
                            | "math"
                            | "datetime"
                            | "interaction"
                            | "information"
                            | "conversion"
                            | "constants"
                            | "filesystem"
                    );
                    if !is_part && !constants::is_enumeration(base) {
                        return Ok(None);
                    }
                    base
                }
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        // An enumeration can be for its own module only.
        let own = self.module(f.module);
        let is_own = own.enumerations.iter().any(|e| e.lower == base_name.lower);
        let found = is_own
            .then(|| super::machine::in_module(own, f.module, name, true))
            .flatten();
        match found.or_else(|| self.look_up_outside(name)) {
            Some(found) => Ok(Some(found)),
            None => self.invalid(format!(
                "\"{}.{}\" is not known.",
                base_name.shown, name.shown
            )),
        }
    }

    fn find_procedure(
        &self,
        module: u32,
        name: &Name,
        kinds: &[ProcedureKind],
        own: bool,
    ) -> Res<Option<u32>> {
        let declaration = self.module(module);
        let Some(at) = declaration.procedure(name, kinds) else {
            return Ok(None);
        };
        if !declaration.procedures[at].is_public && !own {
            return Err(Fault::with(438, format!("\"{}\" is private.", name.shown)));
        }
        Ok(Some(at as u32))
    }

    /// An item of an array, or of an object through its default member.
    fn index(&mut self, target: Target, args: Args) -> Res<Target> {
        if args.is_empty() {
            return Ok(target);
        }
        let mut target = target;
        if let Target::Place { variable, path } = &mut target
            && with_place(variable, path, |v| matches!(v, Value::Array(_)))?
        {
            path.push(Key::Index(self.indexes(&args)?));
            return Ok(target);
        }
        match self.read(target)? {
            Value::Array(array) => {
                let place = array.place(&self.indexes(&args)?)?;
                Ok(Target::Value(array.get(place).clone()))
            }
            Value::Object(object) => {
                let name = Name::new("");
                Ok(Target::Member { object, name, args })
            }
            Value::Nothing => Err(Fault::new(91)),
            _ => Err(Fault::new(13)),
        }
    }

    fn indexes(&mut self, args: &Args) -> Res<Vec<i32>> {
        let mut out = Vec::with_capacity(args.values.len());
        for value in args.all() {
            let value = self.plain(value.clone())?;
            out.push(to_long(&value)?);
        }
        Ok(out)
    }

    /// Reads what an expression points at.
    pub fn read(&mut self, target: Target) -> Res {
        match target {
            Target::Value(value) => Ok(value),
            Target::Place { variable, path } => with_place(&variable, &path, Value::clone),
            Target::Member { object, name, args } => {
                let name = (!name.is_empty()).then_some(&name);
                self.member(&object, name, args)
            }
            Target::Property { module, name, args } => {
                let get = self.module(module).procedure(&name, &[ProcedureKind::Get]);
                let get = get.ok_or_else(|| Fault::new(451))?;
                let passed = self.passed(module, get, &args, None)?;
                self.invoke(module, get as u32, None, passed)
            }
        }
    }

    /// Asks an object for a member, or for its default member.
    pub fn member(&mut self, object: &Rc<Object>, name: Option<&Name>, args: Args) -> Res {
        self.check_stack()?;
        let value = match &object.content {
            Content::Instance { module, form, .. } if form.is_none() || self.has(*module, name) => {
                let module = *module;
                let default = self.module(module).default_member.clone();
                let Some(name) = name.or(default.as_ref()) else {
                    return Err(Fault::new(438));
                };
                let kinds = [
                    ProcedureKind::Get,
                    ProcedureKind::Function,
                    ProcedureKind::Sub,
                ];
                if let Some(at) = self.module(module).procedure(name, &kinds) {
                    let passed = self.passed(module, at, &args, None)?;
                    return self.invoke(module, at as u32, Some(object.clone()), passed);
                }
                let variable = self.public_variable(module, object, name)?;
                variable.value.borrow().clone()
            }
            Content::Excel(_) => {
                let name = name.map_or("", |n| &n.lower);
                self.excel_get(object.known()?, name, &args)
                    .map_err(|fault| named(fault, name))?
            }
            _ => {
                let name = name.map_or("", |n| &n.lower);
                functions::object_get(self, object, name, &args)
                    .map_err(|fault| named(fault, name))?
            }
        };
        if args.is_empty() || args.is_used() {
            return Ok(value);
        }
        // The arguments are for what came back, as in `sheet.UsedRange(1, 1)`.
        match value {
            Value::Array(array) => {
                let place = array.place(&self.indexes(&args)?)?;
                Ok(array.get(place).clone())
            }
            Value::Object(object) => self.member(&object, None, args),
            _ => Err(Fault::new(450)),
        }
    }

    /// A variable of a class that other modules can use as a member of its objects.
    fn public_variable(
        &mut self,
        module: u32,
        object: &Rc<Object>,
        name: &Name,
    ) -> Res<Rc<Variable>> {
        let mut variables = self.module(module).variables.iter();
        let at = variables.position(|v| v.is_public && v.name.lower == name.lower);
        let at = at.ok_or_else(|| unknown_member(name))?;
        self.module_variable(module, at as u32, Some(object))
    }

    /// Whether the module of a form has a member itself. The form has the others.
    fn has(&self, module: u32, name: Option<&Name>) -> bool {
        let module = self.module(module);
        name.is_some_and(|name| {
            module.variables.iter().any(|v| v.name.lower == name.lower)
                || module.procedures.iter().any(|p| p.name.lower == name.lower)
        })
    }

    /// Puts arguments in the order of the parameters of a procedure.
    fn passed(
        &mut self,
        module: u32,
        at: usize,
        args: &Args,
        value: Option<Value>,
    ) -> Res<Vec<super::machine::Passed>> {
        use super::machine::Passed;
        let modules = self.modules.clone();
        let procedure = &modules[module as usize].procedures[at];
        let locals = procedure.locals.borrow();
        let names = locals.iter().skip(1).take(procedure.parameters.len());
        let mut names: Vec<&str> = names.map(|l| &*l.name.lower).collect();
        // The new value of a property is the last parameter.
        if value.is_some() {
            names.pop();
        }
        let is_list = procedure.parameters.last().is_some_and(|p| p.is_list) && value.is_none();
        if is_list {
            let first = names.len() - 1;
            let mut values = args.all().to_vec();
            let rest = values.split_off(first.min(values.len()));
            values.resize(first, Value::Missing);
            let mut passed: Vec<Passed> = values.into_iter().map(Passed::Value).collect();
            passed.push(Passed::Value(Value::Array(Rc::new(Array::list(0, rest)?))));
            return Ok(passed);
        }
        let values = args.bind_list(&names)?.into_iter().chain(value);
        let passed = values.map(|v| {
            if v.is_missing() {
                Passed::Missing
            } else {
                Passed::Value(v)
            }
        });
        Ok(passed.collect())
    }

    /// Writes to what an expression points at.
    pub fn write(&mut self, f: &Frame, target: Target, value: Value, is_set: bool) -> Res<()> {
        if is_set && !matches!(value, Value::Object(_) | Value::Nothing) {
            return Err(Fault::new(424));
        }
        match target {
            Target::Value(Value::Object(object)) if !is_set => {
                self.put_member(&object, None, &Args::default(), value, false)
            }
            Target::Value(_) => Err(Fault::with(450, "This cannot be given a value.")),
            Target::Member { object, name, args } => {
                let name = (!name.is_empty()).then_some(&name);
                let result = self.put_member(&object, name, &args, value.clone(), is_set);
                // `Range("A1") = 5` gives the value to what the member holds.
                let is_missing = result.as_ref().is_err_and(|f| f.number == 438);
                if is_missing
                    && !is_set
                    && name.is_some()
                    && let Ok(Value::Object(inner)) = self.member(&object, name, args)
                {
                    return self.put_member(&inner, None, &Args::default(), value, false);
                }
                result
            }
            Target::Place { variable, path } => {
                self.assign(f.module, &variable, &path, value, is_set)
            }
            Target::Property { module, name, args } => {
                let put = self.module(module).procedure(&name, putting(is_set));
                let Some(put) = put else {
                    return self.invalid(format!("\"{}\" cannot be given a value.", name.shown));
                };
                let passed = self.passed(module, put, &args, Some(value))?;
                self.invoke(module, put as u32, None, passed).map(|_| ())
            }
        }
    }

    /// Finds the property that a statement gives a value to, when its module has no objects.
    pub fn reach_property(&mut self, f: &Frame, target: &Expr) -> Res<Option<Target>> {
        let (callee, written) = match target {
            Expr::Call(callee, written) => (&**callee, &**written),
            _ => (target, &[][..]),
        };
        let (name, binding) = match callee {
            Expr::Name(name, cell) => (name, Some(self.bind(f, name, cell)?)),
            Expr::Member(base, name) => (name, self.reach_through_prefix(f, base, name)?),
            _ => return Ok(None),
        };
        let Some(Binding::Procedure { module, .. }) = binding else {
            return Ok(None);
        };
        let puts = [ProcedureKind::Let, ProcedureKind::Set];
        let is_property = self.module(module).procedure(name, &puts).is_some();
        // A function can still give an object that takes the value.
        if self.module(module).is_class() || !is_property && !written.is_empty() {
            return Ok(None);
        }
        Ok(Some(Target::Property {
            module,
            name: name.clone(),
            args: self.args(f, written)?,
        }))
    }

    pub fn put_member(
        &mut self,
        object: &Rc<Object>,
        name: Option<&Name>,
        args: &Args,
        value: Value,
        is_set: bool,
    ) -> Res<()> {
        match &object.content {
            Content::Instance { module, form, .. } if form.is_none() || self.has(*module, name) => {
                let module = *module;
                let default = self.module(module).default_member.clone();
                let Some(name) = name.or(default.as_ref()) else {
                    return Err(Fault::new(438));
                };
                if let Some(at) = self.module(module).procedure(name, putting(is_set)) {
                    let passed = self.passed(module, at, args, Some(value))?;
                    self.invoke(module, at as u32, Some(object.clone()), passed)?;
                    return Ok(());
                }
                let variable = self.public_variable(module, object, name)?;
                self.assign(module, &variable, &[], value, is_set)
            }
            Content::Excel(_) => {
                let name = name.map_or("", |n| &n.lower);
                self.excel_put(object.known()?, name, args, value)
                    .map_err(|fault| named(fault, name))
            }
            _ => {
                let name = name.map_or("", |n| &n.lower);
                functions::object_put(self, object, name, args, value)
                    .map_err(|fault| named(fault, name))
            }
        }
    }

    /// Gives a variable, or a part of what it holds, a new value.
    pub fn assign(
        &mut self,
        module: u32,
        variable: &Variable,
        path: &[Key],
        value: Value,
        is_set: bool,
    ) -> Res<()> {
        if variable.is_constant {
            return Err(Fault::with(450, "A constant cannot be changed."));
        }
        let mut value = value;
        if path.is_empty() {
            if variable.is_array {
                let is_fixed = matches!(&*variable.value.borrow(), Value::Array(a) if a.is_fixed);
                return match &value {
                    _ if is_fixed => Err(Fault::with(
                        10,
                        "An array with a fixed size cannot be replaced.",
                    )),
                    Value::Array(_) => {
                        variable.value.replace(loose(value));
                        Ok(())
                    }
                    // An array of bytes takes a text apart.
                    Value::Text(_) | Value::Bytes(_) if holds_bytes(variable) => {
                        variable.value.replace(to_array(&to_bytes(&value)?)?);
                        Ok(())
                    }
                    _ => Err(Fault::new(13)),
                };
            }
            let value = self.assigned(module, variable, &variable.kind, value, is_set)?;
            if let Some(value) = value {
                // The old value may end objects, which must not find the variable borrowed.
                let old = variable.value.replace(loose(value));
                drop(old);
            }
            return Ok(());
        }
        if !is_set {
            value = self.plain(value)?;
        }
        check_shared(variable)?;
        let mut new = Some(loose(value));
        let mut place = variable.value.borrow_mut();
        change(&mut place, path, &mut |old, kind| {
            let value = new.take().unwrap_or(Value::Empty);
            let value = match (kind, &value) {
                (
                    Type::Named(_) | Type::Object,
                    Value::Object(_) | Value::Nothing | Value::Record(_),
                ) => value,
                (Type::Named(_) | Type::Object, _) => return Err(Fault::new(13)),
                (kind, _) => coerce(value, kind)?,
            };
            *old = value;
            Ok(())
        })
    }

    /// The value as the variable takes it, or nothing when its object took it.
    fn assigned(
        &mut self,
        module: u32,
        variable: &Variable,
        kind: &Type,
        value: Value,
        is_set: bool,
    ) -> Res<Option<Value>> {
        if is_set {
            if !matches!(kind, Type::Variant | Type::Object | Type::Named(_)) {
                return Err(Fault::new(424));
            }
            return self.fit(module, value, kind).map(Some);
        }
        if let Type::Object | Type::Named(_) = kind {
            let current = variable.value.borrow().clone();
            match current {
                // Without Set, the default member of the object gets the value.
                Value::Object(object) => {
                    self.put_member(&object, None, &Args::default(), value, false)?;
                    return Ok(None);
                }
                Value::Record(_) => return self.fit(module, value, kind).map(Some),
                _ => {
                    return Err(Fault::with(
                        91,
                        "Object variable not set. Objects need Set.",
                    ));
                }
            }
        }
        let value = self.plain(value)?;
        self.fit(module, value, kind).map(Some)
    }
}

/// An array in a variable is a copy of its own, whose size can change.
fn loose(value: Value) -> Value {
    match value {
        Value::Array(array) if array.is_fixed => {
            let mut array = (*array).clone();
            array.is_fixed = false;
            Value::Array(Rc::new(array))
        }
        value => value,
    }
}

/// The kinds of procedures that take the new value of a property.
fn putting(is_set: bool) -> &'static [ProcedureKind] {
    if is_set {
        &[ProcedureKind::Set, ProcedureKind::Let]
    } else {
        &[ProcedureKind::Let]
    }
}

fn holds_bytes(variable: &Variable) -> bool {
    matches!(&*variable.value.borrow(), Value::Array(a) if a.element == Type::Byte)
}

/// Copying an array that is shared needs memory, so there must be enough.
fn check_shared(variable: &Variable) -> Res<()> {
    match &*variable.value.borrow() {
        Value::Array(array) if Rc::strong_count(array) > 1 => {
            check_memory(std::mem::size_of_val(array.values()))
        }
        _ => Ok(()),
    }
}

fn unknown_member(name: &Name) -> Box<Fault> {
    Fault::with(438, format!("The object has no \"{}\".", name.shown))
}

/// Says which member an object does not have.
fn named(fault: Box<Fault>, name: &str) -> Box<Fault> {
    if fault.number == 438 && fault.text == super::fault::message(438) && !name.is_empty() {
        return Fault::with(
            438,
            format!("\"{name}\" does not work on this object here."),
        );
    }
    fault
}

/// Looks at a part of what a variable holds.
pub fn with_place<R>(variable: &Variable, path: &[Key], look: impl FnOnce(&Value) -> R) -> Res<R> {
    let value = variable.value.borrow();
    let mut at = &*value;
    for key in path {
        at = match (at, key) {
            (Value::Array(array), Key::Index(indexes)) => array.get(array.place(indexes)?),
            (Value::Record(record), Key::Field(name)) => record.get(record.field(name)?),
            _ => return Err(Fault::new(13)),
        };
    }
    Ok(look(at))
}

/// Changes a part of a value, which gets a copy of its own when others share it.
pub fn change(
    value: &mut Value,
    path: &[Key],
    apply: &mut dyn FnMut(&mut Value, &Type) -> Res<()>,
) -> Res<()> {
    let Some((key, rest)) = path.split_first() else {
        return apply(value, &Type::Variant);
    };
    match (value, key) {
        (Value::Array(array), Key::Index(indexes)) => {
            let place = array.place(indexes)?;
            let array = Rc::make_mut(array);
            let kind = array.element.clone();
            array.change(place, |item| {
                if rest.is_empty() {
                    apply(item, &kind)
                } else {
                    change(item, rest, apply)
                }
            })
        }
        (Value::Record(record), Key::Field(name)) => {
            let at = record.field(name)?;
            let record = Rc::make_mut(record);
            let kind = record.kind.fields[at].1.clone();
            record.change(at, |item| {
                if rest.is_empty() {
                    apply(item, &kind)
                } else {
                    change(item, rest, apply)
                }
            })
        }
        _ => Err(Fault::new(13)),
    }
}

/// Whether two objects are the same one.
fn is_same(a: &Rc<Object>, b: &Rc<Object>) -> bool {
    match (a.as_excel(), b.as_excel()) {
        (Some(a), Some(b)) => excel::is_same(a, b),
        _ => match (&a.content, &b.content) {
            (Content::Form(form, a), Content::Form(other, b)) => form.id == other.id && a == b,
            _ => Rc::ptr_eq(a, b),
        },
    }
}
