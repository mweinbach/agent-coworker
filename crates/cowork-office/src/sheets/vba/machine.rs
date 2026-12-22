//! Runs procedures: their variables, their calls, and their errors.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::ast::{
    Argument, Binding, Bounds, Constant, Declaration, Expr, Module, OnError, Parameter, Procedure,
    ProcedureKind, TypeDeclaration,
};
use super::convert::{coerce, to_long, to_whole, whole};
use super::eval::Target;
use super::excel::{self, Excel};
use super::fault::{Fault, FaultKind, Place, Res};
use super::forms::{self, Forms};
use super::host::Host;
use super::lexer::Name;
use super::objects::{self, Content, Object, Storage};
use super::project::ModuleKind;
use super::value::{Array, Dimension, Record, RecordType, Type, Value, Variable, check_memory};
use super::{constants, functions, library};

/// The stack of the thread that a macro runs on, and the part of it that a macro may use.
pub const STACK: usize = 256 << 20;
const USABLE_STACK: usize = STACK - (32 << 20);
/// Steps between two looks at the clock and at the Stop button.
const STEPS_BETWEEN_CHECKS: u64 = 256;

/// How long a macro may run.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub steps: u64,
    /// Without the time that messages wait for an answer.
    pub time: Duration,
}

/// The state of the Err object.
#[derive(Debug, Default, Clone)]
pub struct ErrorState {
    pub number: i32,
    pub text: String,
    pub source: String,
    /// The number of the line, when the text of the macro has numbers.
    pub line: i32,
}

/// What a loop or a block keeps while it runs.
#[derive(Debug)]
pub enum Slot {
    Empty,
    Count { to: Value, step: Value },
    Each { items: Items, at: usize },
    With(Target),
    Select(Value),
}

/// What For Each goes through.
#[derive(Debug)]
pub enum Items {
    List(Vec<Value>),
    Array(Rc<Array>),
    /// Cells, rows, or columns, which are made one by one since there can be very many.
    Range(Rc<Object>, usize),
}

/// A procedure that is running.
#[derive(Debug)]
pub struct Frame {
    pub module: u32,
    pub procedure: u32,
    /// The object whose procedure it is.
    pub me: Option<Rc<Object>>,
    pub variables: RefCell<Vec<Option<Rc<Variable>>>>,
    pub slots: RefCell<Vec<Slot>>,
    pub returns: RefCell<Vec<usize>>,
    pub on_error: Cell<OnError>,
    /// The step whose error is being handled.
    pub handling: Cell<Option<usize>>,
}

/// An argument on its way into a procedure.
pub enum Passed {
    Missing,
    Value(Value),
    /// The variable itself, so that the procedure can change it.
    Variable(Rc<Variable>),
}

/// Messages and questions that one macro may show.
const MAX_QUESTIONS: usize = 1_000;

/// What macros keep in memory between runs while their workbook stays open.
#[derive(Default)]
pub struct Memory {
    storages: Vec<Rc<Storage>>,
    constants: HashMap<(u32, u32), Option<Value>>,
    predeclared: HashMap<u32, Rc<Object>>,
    types: HashMap<(u32, u32), Rc<RecordType>>,
    seed: Option<u32>,
    pub forms: Forms,
    pub excel: excel::Kept,
}

pub struct Machine<'a> {
    pub modules: Rc<Vec<Module>>,
    /// Modules that could not be read, and why.
    pub broken: Vec<String>,
    storages: Vec<Rc<Storage>>,
    /// The values of constants that were used.
    constants: HashMap<(u32, u32), Option<Value>>,
    /// The objects of classes that can be used by their name.
    predeclared: HashMap<u32, Rc<Object>>,
    types: HashMap<(u32, u32), Rc<RecordType>>,
    pub error: ErrorState,
    pub host: &'a mut dyn Host,
    pub excel: Excel<'a>,
    /// The module whose procedure runs.
    current: u32,
    /// The state of Rnd.
    pub seed: u32,
    /// The unfinished line of Debug.Print.
    pub printed: String,
    pub printed_bytes: usize,
    /// Things that the macro asked for and did not get.
    pub refused: Vec<String>,
    limits: Limits,
    steps: u64,
    started: Instant,
    waited: Duration,
    /// Whether a class implements another one.
    pub has_interfaces: bool,
    /// How many messages and questions there were.
    questions: usize,
    stack: usize,
    /// How many procedures of events run inside each other.
    pub event_depth: u32,
    pub forms: Forms,
}

/// The procedure that runs when an object of a module ends.
fn end_name(module: &Module) -> &'static str {
    match module.kind {
        ModuleKind::Form => "userform_terminate",
        _ => "class_terminate",
    }
}

/// Says which classes want to know when their objects end.
fn want_ends(modules: &[Module]) {
    let ends = modules
        .iter()
        .map(|m| m.procedure(end_name(m), &[ProcedureKind::Sub]).is_some());
    objects::set_wants_end(ends.collect());
}

/// Where the stack is now.
fn stack_place() -> usize {
    let here = 0u8;
    std::hint::black_box(&raw const here) as usize
}

impl<'a> Machine<'a> {
    pub fn new(
        modules: Rc<Vec<Module>>,
        broken: Vec<String>,
        excel: Excel<'a>,
        host: &'a mut dyn Host,
        limits: Limits,
        memory: Memory,
    ) -> Self {
        want_ends(&modules);
        Self {
            has_interfaces: modules.iter().any(|m| !m.implements.is_empty()),
            modules,
            broken,
            storages: memory.storages,
            constants: memory.constants,
            predeclared: memory.predeclared,
            types: memory.types,
            error: ErrorState::default(),
            host,
            excel,
            current: 0,
            seed: memory.seed.unwrap_or(0x0005_0000),
            printed: String::new(),
            printed_bytes: 0,
            refused: Vec::new(),
            limits,
            steps: 0,
            started: Instant::now(),
            waited: Duration::ZERO,
            questions: 0,
            stack: stack_place(),
            event_depth: 0,
            forms: memory.forms,
        }
    }

    /// Gives what the next machine for the same workbook goes on with.
    pub fn release(mut self) -> Memory {
        Memory {
            storages: self.storages,
            constants: self.constants,
            predeclared: self.predeclared,
            types: self.types,
            seed: Some(self.seed),
            forms: self.forms.kept(),
            excel: self.excel.keep(),
        }
    }

    /// Starts to count time and steps anew, for what a person does next in a form.
    pub fn rest(&mut self) {
        if self.host.has_person() {
            (self.steps, self.questions) = (0, 0);
            (self.started, self.waited) = (Instant::now(), Duration::ZERO);
        }
    }

    /// Leaves out time in which a person thought.
    pub fn waited(&mut self, time: Duration) {
        self.waited += time;
    }

    /// Starts to count everything anew, for the next task.
    pub fn begin(&mut self) {
        (self.steps, self.questions, self.printed_bytes) = (0, 0, 0);
        (self.started, self.waited) = (Instant::now(), Duration::ZERO);
        self.refused.clear();
        self.excel.notes.clear();
        self.error = ErrorState::default();
    }

    /// Empties all variables, as the End statement does. No object is told about it.
    pub fn forget(&mut self) -> Res<()> {
        self.forms.close_all();
        self.publish_forms(true)?;
        objects::clear();
        want_ends(&self.modules);
        self.storages.clear();
        self.predeclared.clear();
        self.prepare()
    }

    /// Makes the variables of all modules, unless they are there from before. Those of classes come
    /// with each object.
    pub fn prepare(&mut self) -> Res<()> {
        if !self.storages.is_empty() {
            return Ok(());
        }
        let modules = self.modules.clone();
        for (i, module) in modules.iter().enumerate() {
            let storage = if module.is_class() {
                Storage::default()
            } else {
                self.storage(i as u32, module)?
            };
            self.storages.push(Rc::new(storage));
        }
        Ok(())
    }

    pub fn storage(&mut self, at: u32, module: &Module) -> Res<Storage> {
        let variables = module.variables.iter().map(|v| self.variable(at, None, v));
        Ok(Storage {
            variables: variables.collect::<Res<_>>()?,
            statics: RefCell::default(),
        })
    }

    /// Counts one step, and stops the macro when it should not go on.
    pub fn tick(&mut self) -> Res<()> {
        self.steps += 1;
        if !self.steps.is_multiple_of(STEPS_BETWEEN_CHECKS) {
            return Ok(());
        }
        self.check()
    }

    /// Looks at the Stop button and at the limits.
    pub fn check(&mut self) -> Res<()> {
        if self.host.is_stopped() {
            return Err(Fault::stopped());
        }
        if self.steps > self.limits.steps {
            return Err(Fault::limit(
                "The macro takes too many steps. It may never end.",
            ));
        }
        if self.started.elapsed().saturating_sub(self.waited) > self.limits.time {
            return Err(Fault::limit("The macro takes too long. It may never end."));
        }
        check_memory(0)
    }

    /// Counts work that one step does, such as going through many cells.
    pub fn charge_steps(&mut self, steps: usize) -> Res<()> {
        self.steps += steps as u64;
        self.check()
    }

    pub fn check_stack(&self) -> Res<()> {
        if self.stack.abs_diff(stack_place()) > USABLE_STACK {
            return Err(Fault::new(28));
        }
        Ok(())
    }

    /// Waits for a person without counting the time.
    pub fn wait<R>(&mut self, wait: impl FnOnce(&mut dyn Host) -> R) -> Res<R> {
        self.questions += 1;
        if self.questions > MAX_QUESTIONS {
            return Err(Fault::limit("The macro shows too many messages."));
        }
        // The forms behind the message show what was done so far.
        self.publish_forms(true)?;
        let start = Instant::now();
        let result = wait(self.host);
        self.waited += start.elapsed();
        if self.host.is_stopped() {
            return Err(Fault::stopped());
        }
        Ok(result)
    }

    /// The error for something that macros may not do here.
    pub fn refuse<T>(&mut self, what: &str) -> Res<T> {
        let text = format!("Macros cannot {what} here.");
        if !self.refused.contains(&text) && self.refused.len() < 100 {
            self.refused.push(text.clone());
        }
        Err(Fault::with(70, text))
    }

    /// Whether `Option Compare Text` is in the module that runs.
    pub fn ignores_case(&self) -> bool {
        self.modules
            .get(self.current as usize)
            .is_some_and(|m| m.ignores_case)
    }

    /// Where arrays start, as `Option Base` says in the module that runs.
    pub fn first_index(&self) -> i32 {
        self.modules
            .get(self.current as usize)
            .map_or(0, |m| m.first_index)
    }

    pub fn module(&self, at: u32) -> &Module {
        &self.modules[at as usize]
    }

    /// An error in the text of the macro, which On Error cannot handle.
    pub fn invalid<T>(&self, text: String) -> Res<T> {
        let mut fault = Fault::with(35, text);
        if let Some(broken) = self.broken.first() {
            fault.text = format!("{} A module could not be read: {broken}", fault.text);
        }
        fault.kind = FaultKind::Invalid;
        Err(fault)
    }

    /// Finds what a name stands for.
    pub fn bind(&mut self, f: &Frame, name: &Name, cell: &Cell<Binding>) -> Res<Binding> {
        let found = match cell.get() {
            Binding::Unknown => self.look_up(f, name)?,
            found => return Ok(found),
        };
        cell.set(found);
        Ok(found)
    }

    fn look_up(&mut self, f: &Frame, name: &Name) -> Res<Binding> {
        let modules = self.modules.clone();
        let own = &modules[f.module as usize];
        let procedure = &own.procedures[f.procedure as usize];
        if let Some(at) = procedure.names.borrow().get(&name.lower) {
            return Ok(Binding::Local(*at));
        }
        if let Some(found) = in_module(own, f.module, name, true) {
            return Ok(found);
        }
        if own.kind == ModuleKind::Document && excel::is_own(self.document(f.module).as_ref(), name)
        {
            return Ok(Binding::Own);
        }
        if own.kind == ModuleKind::Form && forms::is_own(self.forms.design(&own.name.shown), name) {
            return Ok(Binding::Own);
        }
        if let Some(found) = self.look_up_outside(name) {
            return Ok(found);
        }
        if own.has_explicit {
            return self.invalid(format!("\"{}\" is not declared.", name.shown));
        }
        self.add_local(own, procedure, name).map(Binding::Local)
    }

    /// Adds a variable that the procedure uses without declaring it.
    pub fn add_local(&self, module: &Module, procedure: &Procedure, name: &Name) -> Res<u32> {
        let mut locals = procedure.locals.borrow_mut();
        let at = locals.len() as u32;
        locals.push(Rc::new(Declaration {
            name: name.clone(),
            kind: module.type_for(name),
            bounds: None,
            makes_object: false,
            is_public: false,
            is_static: false,
            has_events: false,
            constant: None,
            line: 0,
        }));
        procedure.names.borrow_mut().insert(name.lower.clone(), at);
        Ok(at)
    }

    /// Whether the procedure has a declaration for a variable, or uses it without one.
    pub fn is_declared(&self, f: &Frame, at: u32) -> bool {
        let procedure = &self.modules[f.module as usize].procedures[f.procedure as usize];
        let locals = procedure.locals.borrow();
        locals.get(at as usize).is_some_and(|d| d.line != 0)
    }

    /// Finds a name that every module can use.
    pub fn look_up_outside(&self, name: &Name) -> Option<Binding> {
        let modules = || self.modules.iter().enumerate();
        let has_values =
            |m: &&(usize, &Module)| !m.1.is_class() && m.1.kind != ModuleKind::Document;
        let shared = modules()
            .filter(|m| has_values(&m))
            .find_map(|(i, m)| in_module(m, i as u32, name, false));
        if shared.is_some() {
            return shared;
        }
        // Constants of enumerations in classes can be used everywhere too.
        let constant = modules().find_map(|(i, m)| {
            let at = m
                .constants
                .iter()
                .position(|c| c.is_public && c.name.lower == name.lower)?;
            Some(Binding::Constant {
                module: i as u32,
                at: at as u32,
            })
        });
        if constant.is_some() {
            return constant;
        }
        if let Some(at) = modules().position(|(_, m)| m.name.lower == name.lower) {
            return Some(Binding::Module(at as u32));
        }
        let is_enumeration =
            modules().any(|(_, m)| m.enumerations.iter().any(|e| e.lower == name.lower));
        if is_enumeration
            || matches!(
                &*name.lower,
                "vba" | "excel" | "vbaproject" | "scripting" | "msforms" | "stdole"
            )
        {
            return Some(Binding::Prefix);
        }
        if let Some(at) = functions::find(name) {
            return Some(Binding::Function(at));
        }
        if let Some(at) = constants::find(name) {
            return Some(Binding::Known(at));
        }
        if excel::is_global(name) {
            return Some(Binding::Global);
        }
        // Enumerations of Excel, as in XlDirection.xlUp.
        let is_excel_name = ["xl", "vb", "mso", "fm"]
            .iter()
            .any(|p| name.starts_with(p));
        (is_excel_name && constants::is_enumeration(name)).then_some(Binding::Prefix)
    }

    /// The sheet or workbook that a module belongs to.
    pub fn document(&self, module: u32) -> Option<Rc<Object>> {
        self.excel.document(&self.module(module).name)
    }

    /// The object that stands for a module when it is used as a value.
    pub fn module_object(&mut self, at: u32) -> Res<Rc<Object>> {
        let module = self.module(at);
        let name = module.name.shown.clone();
        match module.kind {
            ModuleKind::Document => self.document(at).ok_or_else(|| {
                Fault::with(424, format!("The sheet of \"{name}\" does not exist."))
            }),
            ModuleKind::Form => match self.predeclared.get(&at) {
                Some(object) => Ok(object.clone()),
                None => self.new_form(at, true),
            },
            ModuleKind::Class if module.is_predeclared => {
                if let Some(object) = self.predeclared.get(&at) {
                    return Ok(object.clone());
                }
                let object = self.instance(at)?;
                self.predeclared.insert(at, object.clone());
                Ok(object)
            }
            _ => Err(Fault::with(
                424,
                format!("\"{name}\" is a module and not an object."),
            )),
        }
    }

    /// Makes a form the one that its name stands for.
    pub fn keep_default(&mut self, module: u32, form: Rc<Object>) {
        self.predeclared.insert(module, form);
    }

    pub fn forget_default(&mut self, module: u32, form: &Rc<Object>) {
        if (self.predeclared.get(&module)).is_some_and(|known| Rc::ptr_eq(known, form)) {
            self.predeclared.remove(&module);
        }
    }

    /// The variables that the procedures of a frame share.
    pub fn storage_of(&self, module: u32, me: Option<&Rc<Object>>) -> Res<StorageRef> {
        if !self.module(module).is_class() {
            return Ok(StorageRef::Module(self.storages[module as usize].clone()));
        }
        me.map(|object| StorageRef::Object(object.clone()))
            .ok_or_else(|| Fault::new(91))
    }

    pub fn module_variable(
        &self,
        module: u32,
        at: u32,
        me: Option<&Rc<Object>>,
    ) -> Res<Rc<Variable>> {
        let storage = self.storage_of(module, me)?;
        let variable = storage.get().and_then(|s| s.variables.get(at as usize));
        variable.cloned().ok_or_else(|| Fault::new(91))
    }

    /// A variable of the running procedure, which is made when it is first used.
    pub fn local(&mut self, f: &Frame, at: u32) -> Res<Rc<Variable>> {
        if let Some(Some(variable)) = f.variables.borrow().get(at as usize) {
            return Ok(variable.clone());
        }
        let modules = self.modules.clone();
        let procedure = &modules[f.module as usize].procedures[f.procedure as usize];
        let declaration = procedure.locals.borrow().get(at as usize).cloned();
        let declaration = declaration.ok_or_else(|| Fault::new(51))?;
        let variable = if declaration.is_static {
            let storage = self.storage_of(f.module, f.me.as_ref())?;
            let statics = storage
                .get()
                .map(|s| &s.statics)
                .ok_or_else(|| Fault::new(91))?;
            let known = statics.borrow().get(&(f.procedure, at)).cloned();
            match known {
                Some(variable) => variable,
                None => {
                    let variable = self.variable(f.module, Some(f), &declaration)?;
                    statics
                        .borrow_mut()
                        .insert((f.procedure, at), variable.clone());
                    variable
                }
            }
        } else {
            self.variable(f.module, Some(f), &declaration)?
        };
        f.set_variable(at, variable.clone());
        Ok(variable)
    }

    /// Makes a variable from its declaration.
    fn variable(
        &mut self,
        module: u32,
        f: Option<&Frame>,
        declaration: &Declaration,
    ) -> Res<Rc<Variable>> {
        if let Some(constant) = &declaration.constant {
            let value = self.constant_value(module, f, constant)?;
            let mut variable = Variable {
                value: RefCell::new(coerce(value, &declaration.kind)?),
                kind: declaration.kind.clone(),
                is_constant: true,
                makes_object: false,
                is_array: false,
            };
            if variable.kind == Type::Variant {
                variable.kind = type_of(&variable.value.borrow());
            }
            return Ok(Rc::new(variable));
        }
        let kind = self.known_type(module, &declaration.kind)?;
        let value = self.first_value(module, f, declaration, &kind)?;
        Ok(Rc::new(Variable {
            value: RefCell::new(value),
            is_array: declaration.bounds.is_some(),
            kind: if declaration.bounds.is_some() {
                Type::Variant
            } else {
                kind
            },
            is_constant: false,
            makes_object: declaration.makes_object,
        }))
    }

    /// What a variable, a field, or the items of an array hold at first.
    fn first_value(
        &mut self,
        module: u32,
        f: Option<&Frame>,
        declaration: &Declaration,
        kind: &Type,
    ) -> Res {
        let Some(bounds) = &declaration.bounds else {
            return self.default_of(module, kind);
        };
        if bounds.is_empty() {
            return Ok(Value::Array(Rc::new(Array::unsized_of(kind.clone()))));
        }
        let dimensions = self.dimensions(module, f, bounds)?;
        let fill = self.default_of(module, kind)?;
        let mut array = Array::new(dimensions, kind.clone(), &fill)?;
        array.is_fixed = true;
        Ok(Value::Array(Rc::new(array)))
    }

    pub fn dimensions(
        &mut self,
        module: u32,
        f: Option<&Frame>,
        bounds: &[Bounds],
    ) -> Res<Vec<Dimension>> {
        let first = self.module(module).first_index;
        let mut out = Vec::with_capacity(bounds.len());
        for (lower, upper) in bounds {
            let lower = match lower {
                Some(lower) => to_long(&self.constant_value(module, f, lower)?)?,
                None => first,
            };
            let upper = to_long(&self.constant_value(module, f, upper)?)?;
            out.push(Dimension::new(lower, upper)?);
        }
        Ok(out)
    }

    /// Reads an expression inside a procedure, or one in a declaration outside of all of them.
    fn constant_value(&mut self, module: u32, f: Option<&Frame>, expression: &Expr) -> Res {
        if let Some(f) = f {
            let value = self.eval(f, expression)?;
            return self.plain(value);
        }
        match expression {
            Expr::Constant(value) => Ok(value.clone()),
            Expr::Name(name, _) => {
                let modules = self.modules.clone();
                let found = in_module(&modules[module as usize], module, name, true)
                    .or_else(|| self.look_up_outside(name));
                match found {
                    Some(Binding::Constant { module, at }) => self.constant(module, at),
                    Some(Binding::Known(at)) => Ok(constants::value(at)),
                    _ => self.invalid(format!("\"{}\" is not a constant.", name.shown)),
                }
            }
            Expr::Member(_, name) => {
                let name = Expr::Name(name.clone(), Cell::new(Binding::Unknown));
                self.constant_value(module, None, &name)
            }
            Expr::Group(inner) => self.constant_value(module, None, inner),
            Expr::Negate(inner) => {
                super::convert::negate(&self.constant_value(module, None, inner)?)
            }
            Expr::Not(inner) => super::convert::not(&self.constant_value(module, None, inner)?),
            Expr::Binary(operator, a, b) => {
                let a = self.constant_value(module, None, a)?;
                let b = self.constant_value(module, None, b)?;
                super::convert::calculate(*operator, &a, &b, false, super::convert::Mixed::ByKind)
            }
            Expr::Call(callee, arguments) if matches!(&**callee, Expr::Name(..)) => {
                let Expr::Name(name, _) = &**callee else {
                    return Err(Fault::new(51));
                };
                let Some(at) = functions::find(name) else {
                    return self.invalid(format!("\"{}\" is not a constant.", name.shown));
                };
                let mut values = Vec::new();
                for argument in arguments.iter().filter_map(|a| a.value.as_ref()) {
                    values.push(self.constant_value(module, None, argument)?);
                }
                functions::call(self, at, &super::eval::Args::new(values))
            }
            _ => self.invalid("A constant has a value that is not constant.".into()),
        }
    }

    /// The value of a constant of a module.
    pub fn constant(&mut self, module: u32, at: u32) -> Res {
        match self.constants.get(&(module, at)) {
            Some(Some(value)) => return Ok(value.clone()),
            Some(None) => return self.invalid("A constant depends on itself.".into()),
            None => {}
        }
        self.constants.insert((module, at), None);
        let modules = self.modules.clone();
        let Constant {
            value,
            previous,
            kind,
            ..
        } = &modules[module as usize].constants[at as usize];
        let value = match (value, previous) {
            (Some(value), _) => self.constant_value(module, None, value)?,
            (None, None) => Value::Long(0),
            (None, Some(_)) => {
                // Counts up from the last member that has a value, without going back step by step.
                let list = &modules[module as usize].constants;
                let mut first = at;
                while list[first as usize].value.is_none()
                    && let Some(before) = list[first as usize].previous
                {
                    first = before;
                }
                whole(to_whole(&self.constant(module, first)?)? + i64::from(at - first))
            }
        };
        let value = coerce(value, kind)?;
        self.constants.insert((module, at), Some(value.clone()));
        Ok(value)
    }

    /// A type with names of enumerations resolved. Names that are not known are an error.
    pub fn known_type(&mut self, module: u32, kind: &Type) -> Res<Type> {
        if let Type::SizedString(name) = kind {
            let name = Expr::Name(Name::new(name), Cell::new(Binding::Unknown));
            let length = to_long(&self.constant_value(module, None, &name)?)?;
            let length = u32::try_from(length).ok().filter(|n| *n > 0);
            return length.map(Type::FixedString).ok_or_else(|| Fault::new(5));
        }
        let Type::Named(name) = kind else {
            return Ok(kind.clone());
        };
        if self.record_type(module, name).is_some() || self.class(name).is_some() {
            return Ok(kind.clone());
        }
        let modules = self.modules.clone();
        if modules
            .iter()
            .any(|m| m.enumerations.iter().any(|e| e.lower == *name))
            || constants::is_enumeration(name)
        {
            return Ok(Type::Long);
        }
        if excel::is_class(name)
            || library::is_class(name)
            || forms::is_class(name)
            || matches!(&**name, "collection" | "dictionary" | "errobject")
        {
            return Ok(kind.clone());
        }
        if functions::is_refused_class(name) {
            return self.refuse(&format!("use objects of the type {name}"));
        }
        self.invalid(format!("The type \"{name}\" is not known."))
    }

    pub fn class(&self, name: &str) -> Option<u32> {
        let at = self
            .modules
            .iter()
            .position(|m| m.is_class() && *m.name.lower == *name)?;
        Some(at as u32)
    }

    fn record_type(&self, module: u32, name: &str) -> Option<(u32, u32)> {
        let modules = self.modules.clone();
        let find = |types: &[TypeDeclaration], is_own: bool| {
            types
                .iter()
                .position(|t| *t.name.lower == *name && (is_own || t.is_public))
        };
        if let Some(at) = find(&modules[module as usize].types, true) {
            return Some((module, at as u32));
        }
        modules
            .iter()
            .enumerate()
            .find_map(|(i, m)| Some((i as u32, find(&m.types, false)? as u32)))
    }

    /// What a variable of a type holds at first.
    pub fn default_of(&mut self, module: u32, kind: &Type) -> Res {
        self.check_stack()?;
        Ok(match kind {
            Type::Variant => Value::Empty,
            Type::Object => Value::Nothing,
            Type::Date => Value::Date(0.0),
            Type::Named(name) => match self.record_type(module, name) {
                Some(place) => self.record(place)?,
                None => Value::Nothing,
            },
            kind => coerce(Value::Empty, kind)?,
        })
    }

    fn record(&mut self, place: (u32, u32)) -> Res {
        let (module, at) = place;
        let modules = self.modules.clone();
        let declaration = &modules[module as usize].types[at as usize];
        let mut kinds = Vec::new();
        let mut values = Vec::new();
        for field in &declaration.fields {
            let kind = self.known_type(module, &field.kind)?;
            values.push(self.first_value(module, None, field, &kind)?);
            kinds.push((
                field.name.lower.clone(),
                if field.bounds.is_some() {
                    Type::Variant
                } else {
                    kind
                },
            ));
        }
        let kind = self.types.entry(place).or_insert_with(|| {
            Rc::new(RecordType {
                name: declaration.name.shown.clone(),
                fields: kinds,
            })
        });
        let kind = kind.clone();
        Record::new(kind, values).map(|r| Value::Record(Rc::new(r)))
    }

    /// Makes an object of a class and runs its Class_Initialize.
    pub fn instance(&mut self, module: u32) -> Res<Rc<Object>> {
        let modules = self.modules.clone();
        let declaration = &modules[module as usize];
        if declaration.kind == ModuleKind::Form {
            return self.new_form(module, false);
        }
        check_memory(256)?;
        let storage = self.storage(module, declaration)?;
        let object = Object::new(Content::Instance {
            module,
            storage,
            form: None,
        });
        if let Some(at) = declaration.procedure("class_initialize", &[ProcedureKind::Sub]) {
            self.invoke(module, at as u32, Some(object.clone()), Vec::new())?;
        }
        Ok(object)
    }

    /// Runs the Class_Terminate of objects that ended.
    pub fn terminate_objects(&mut self) -> Res<()> {
        while let Some(object) = objects::next_to_terminate() {
            let Content::Instance { module, form, .. } = &object.content else {
                continue;
            };
            if let Some(form) = form {
                form.set_owner(&object);
            }
            let declaration = self.module(*module);
            let at = declaration.procedure(end_name(declaration), &[ProcedureKind::Sub]);
            if let Some(at) = at {
                self.invoke(*module, at as u32, Some(object.clone()), Vec::new())?;
            }
        }
        Ok(())
    }

    /// Calls a procedure with the arguments as they are written, and writes back what it changed.
    pub fn call(
        &mut self,
        f: &Frame,
        module: u32,
        at: u32,
        me: Option<Rc<Object>>,
        arguments: &[Argument],
    ) -> Res {
        let modules = self.modules.clone();
        let procedure = &modules[module as usize].procedures[at as usize];
        if procedure.is_foreign {
            return self.refuse(&format!("call {} from a library", procedure.name.shown));
        }
        let parameters = &procedure.parameters;
        let mut passed: Vec<Passed> = parameters.iter().map(|_| Passed::Missing).collect();
        let mut returned = Vec::new();
        let mut list = Vec::new();
        // The variables that a list of arguments can change, with their places in it.
        let mut listed = Vec::new();
        let mut before = None;
        for (i, argument) in arguments.iter().enumerate() {
            let place = match &argument.name {
                Some(name) => {
                    // The first variable is the result.
                    let at = procedure.names.borrow().get(&name.lower).copied();
                    at.and_then(|at| (at as usize).checked_sub(1))
                        .filter(|at| *at < parameters.len())
                        .ok_or_else(|| {
                            Fault::with(448, format!("There is no argument \"{}\".", name.shown))
                        })?
                }
                None => i,
            };
            let last_is_list = parameters.last().is_some_and(|p| p.is_list);
            if last_is_list && place + 1 >= parameters.len() {
                list.push(match &argument.value {
                    Some(value @ (Expr::Name(..) | Expr::Call(..) | Expr::Member(..))) => {
                        let target = self.reach(f, value)?;
                        if let Target::Place { variable, .. } = &target
                            && !variable.is_constant
                        {
                            listed.push((list.len(), target.clone()));
                        }
                        self.read(target)?
                    }
                    Some(value) => self.eval(f, value)?,
                    None => Value::Missing,
                });
                continue;
            }
            let Some(parameter) = parameters.get(place) else {
                return Err(Fault::with(
                    450,
                    format!(
                        "\"{}\" has only {} arguments.",
                        procedure.name.shown,
                        parameters.len()
                    ),
                ));
            };
            let Some(value) = &argument.value else {
                continue;
            };
            passed[place] = self.pass(
                f,
                value,
                parameter,
                &procedure.locals.borrow()[place + 1],
                &mut returned,
            )?;
        }
        if parameters.last().is_some_and(|p| p.is_list) {
            let last = parameters.len() - 1;
            let list = Rc::new(Array::list(0, list)?);
            let variable = Rc::new(Variable {
                value: RefCell::new(Value::Array(list.clone())),
                kind: Type::Variant,
                is_constant: false,
                makes_object: false,
                is_array: true,
            });
            passed[last] = Passed::Variable(variable.clone());
            before = Some((variable, list));
        }
        let result = self.invoke(module, at, me, passed)?;
        if let Some((variable, before)) = before
            && let Value::Array(after) = variable.get()
        {
            for (place, target) in listed {
                let Some(new) = after.values().get(place) else {
                    continue;
                };
                if !new.is_same(before.get(place)) {
                    let is_set = matches!(new, Value::Object(_) | Value::Nothing);
                    self.write(f, target, new.clone(), is_set)?;
                }
            }
        }
        for (variable, target) in returned {
            let value = variable.get();
            let is_set = matches!(value, Value::Object(_) | Value::Nothing);
            self.write(f, target, value, is_set)?;
        }
        Ok(result)
    }

    fn pass(
        &mut self,
        f: &Frame,
        value: &Expr,
        parameter: &Parameter,
        declaration: &Declaration,
        returned: &mut Vec<(Rc<Variable>, Target)>,
    ) -> Res<Passed> {
        let can_change = matches!(value, Expr::Name(..) | Expr::Call(..) | Expr::Member(..));
        if parameter.is_value || !can_change {
            return self.eval(f, value).map(Passed::Value);
        }
        let target = self.reach(f, value)?;
        let Target::Place { variable, path } = &target else {
            return self.read(target).map(Passed::Value);
        };
        if variable.is_constant {
            return Ok(Passed::Value(variable.get()));
        }
        let fits = declaration.kind == Type::Variant
            || declaration.bounds.is_some()
            || variable.kind == declaration.kind
            || matches!(declaration.kind, Type::Named(_) | Type::Object);
        if path.is_empty() && fits {
            return Ok(Passed::Variable(variable.clone()));
        }
        // An item of an array is not a variable of its own. It is copied in and back.
        let value = self.read(target.clone())?;
        if matches!(value, Value::Object(_)) {
            return Ok(Passed::Value(value));
        }
        let kind = self.known_type(f.module, &declaration.kind)?;
        let copy = Variable::new(coerce(value, &kind)?, kind);
        returned.push((copy.clone(), target));
        Ok(Passed::Variable(copy))
    }

    /// Runs a macro by the names of its module and its Sub, in lower case.
    pub fn start(&mut self, module: &str, name: &str) -> Res {
        let module = self.modules.iter().position(|m| *m.name.lower == *module);
        let found = module.and_then(|module| {
            let at = self.modules[module].procedure(name, &[ProcedureKind::Sub])?;
            Some((module as u32, at as u32))
        });
        let (module, at) = found.ok_or_else(|| Fault::new(35))?;
        self.invoke(module, at, None, Vec::new())
    }

    /// Prints a line that ended with a semicolon and that nothing came after.
    pub fn finish_line(&mut self) {
        let line = std::mem::take(&mut self.printed);
        if !line.is_empty() {
            self.host.print(&line);
        }
    }

    /// Runs a procedure and gives its result.
    pub fn invoke(
        &mut self,
        module: u32,
        at: u32,
        me: Option<Rc<Object>>,
        passed: Vec<Passed>,
    ) -> Res {
        self.check_stack()?;
        check_memory(1024)?;
        self.tick()?;
        let modules = self.modules.clone();
        let procedure = &modules[module as usize].procedures[at as usize];
        let count = procedure.locals.borrow().len();
        let me = match me {
            Some(me) => Some(me),
            None if modules[module as usize].kind == ModuleKind::Document => self.document(module),
            None => None,
        };
        let f = Frame {
            module,
            procedure: at,
            me,
            variables: RefCell::new(vec![None; count]),
            slots: RefCell::new((0..procedure.slots).map(|_| Slot::Empty).collect()),
            returns: RefCell::default(),
            on_error: Cell::new(OnError::Stop),
            handling: Cell::new(None),
        };
        for (i, (passed, parameter)) in passed.into_iter().zip(&procedure.parameters).enumerate() {
            let place = i as u32 + 1;
            let declaration = procedure.locals.borrow()[i + 1].clone();
            let value = match passed {
                Passed::Variable(variable) => {
                    f.set_variable(place, variable);
                    continue;
                }
                Passed::Value(value) if value.is_missing() && parameter.is_optional => None,
                Passed::Value(value) => Some(value),
                Passed::Missing => None,
            };
            let kind = self.known_type(module, &declaration.kind)?;
            let value = match value {
                Some(value) if declaration.bounds.is_some() || parameter.is_list => value,
                Some(value) => self.fit(module, value, &kind)?,
                None if !parameter.is_optional => {
                    return Err(Fault::with(
                        449,
                        format!(
                            "\"{}\" needs the argument \"{}\".",
                            procedure.name.shown, declaration.name.shown
                        ),
                    ));
                }
                None => match &parameter.default {
                    Some(default) => coerce(self.constant_value(module, None, default)?, &kind)?,
                    // Only a Variant can say that it is missing.
                    None if kind == Type::Variant => Value::Missing,
                    None => self.default_of(module, &kind)?,
                },
            };
            let mut variable = Variable {
                value: RefCell::new(value),
                kind,
                is_constant: false,
                makes_object: false,
                is_array: false,
            };
            if declaration.bounds.is_some() {
                (variable.kind, variable.is_array) = (Type::Variant, true);
            }
            f.set_variable(place, Rc::new(variable));
        }
        let caller = std::mem::replace(&mut self.current, module);
        // What its statements do is told to events, also when a member of Excel called it.
        let was_inside = self.excel.set_inside(false);
        let result = self.run(&f);
        self.excel.set_inside(was_inside);
        self.current = caller;
        result?;
        if procedure.has_result() {
            let value = self.local(&f, Procedure::RESULT)?.get();
            return Ok(value);
        }
        Ok(Value::Empty)
    }

    /// A value as a variable or parameter of a type takes it.
    pub fn fit(&mut self, module: u32, value: Value, kind: &Type) -> Res {
        match kind {
            Type::Variant => Ok(value),
            Type::Object => match value {
                Value::Object(_) | Value::Nothing => Ok(value),
                _ => Err(Fault::new(424)),
            },
            Type::Named(name) => match &value {
                Value::Nothing => Ok(value),
                Value::Object(object) => {
                    if self.is_a(object, name) {
                        Ok(value)
                    } else {
                        Err(Fault::with(
                            13,
                            format!("Type mismatch: this is not a {name}."),
                        ))
                    }
                }
                Value::Record(record) if *record.kind.name.to_lowercase() == **name => Ok(value),
                _ if self.record_type(module, name).is_some() => Err(Fault::new(13)),
                _ => Err(Fault::new(424)),
            },
            kind => {
                let value = self.plain(value)?;
                coerce(value, kind)
            }
        }
    }

    /// Whether an object is of a class, by the name of the class in lower case.
    pub fn is_a(&self, object: &Object, name: &str) -> bool {
        match &object.content {
            Content::Instance { module, form, .. } => {
                let module = self.module(*module);
                *module.name.lower == *name
                    || module.implements.iter().any(|i| *i.lower == *name)
                    || name == "object"
                    || form.is_some() && name == "userform"
            }
            Content::Form(form, piece) => piece.is_a(form, name),
            Content::Returned(value) => value.type_name().eq_ignore_ascii_case(name),
            Content::Forms => name == "object",
            Content::Collection(_) => matches!(name, "collection" | "object"),
            Content::Dictionary(_) => matches!(name, "dictionary" | "object"),
            Content::Library(library) => library.is_a(name),
            Content::Error => matches!(name, "errobject" | "object"),
            Content::Excel(thing) => excel::is_a(thing, name),
            Content::Debug | Content::Gone => false,
        }
    }

    fn run(&mut self, f: &Frame) -> Res<()> {
        let modules = self.modules.clone();
        let module = &modules[f.module as usize];
        let procedure = &module.procedures[f.procedure as usize];
        let mut at = 0;
        while let Some(statement) = procedure.body.get(at) {
            let result = self.tick().and_then(|()| self.step(f, &statement.step, at));
            let result = result.and_then(|next| self.terminate_objects().map(|()| next));
            let mut fault = match result {
                Ok(super::steps::Next::Step) => {
                    at += 1;
                    continue;
                }
                Ok(super::steps::Next::Jump(to)) => {
                    at = to;
                    continue;
                }
                Ok(super::steps::Next::Exit) => return Ok(()),
                Err(fault) => fault,
            };
            if fault.place.is_none() {
                fault.place = Some(Place {
                    module: module.name.shown.to_string(),
                    procedure: procedure.name.shown.to_string(),
                    line: statement.line,
                });
            }
            // An error while another one is handled goes to the caller.
            if !fault.can_be_handled() || f.handling.get().is_some() {
                return Err(fault);
            }
            let line = procedure.line_number(at);
            match f.on_error.get() {
                OnError::Next => at += 1,
                OnError::GoTo(target) => {
                    f.handling.set(Some(at));
                    at = target;
                }
                OnError::Stop | OnError::Clear => return Err(fault),
            }
            self.error = ErrorState {
                number: fault.number,
                source: fault.source.clone().unwrap_or_else(|| "VBAProject".into()),
                line,
                text: fault.text,
            };
        }
        Ok(())
    }
}

impl Frame {
    fn set_variable(&self, at: u32, variable: Rc<Variable>) {
        let mut variables = self.variables.borrow_mut();
        let at = at as usize;
        if variables.len() <= at {
            variables.resize(at + 1, None);
        }
        variables[at] = Some(variable);
    }
}

/// Where the variables of a module or object are.
pub enum StorageRef {
    Module(Rc<Storage>),
    Object(Rc<Object>),
}

impl StorageRef {
    pub fn get(&self) -> Option<&Storage> {
        match self {
            Self::Module(storage) => Some(storage),
            Self::Object(object) => match &object.content {
                Content::Instance { storage, .. } => Some(storage),
                _ => None,
            },
        }
    }
}

/// Finds a name among the variables, constants, and procedures of a module.
pub fn in_module(module: &Module, index: u32, name: &Name, is_own: bool) -> Option<Binding> {
    let name = &name.lower;
    if let Some(at) = module
        .variables
        .iter()
        .position(|v| v.name.lower == *name && (is_own || v.is_public))
    {
        return Some(Binding::Variable {
            module: index,
            at: at as u32,
        });
    }
    if let Some(at) = module
        .constants
        .iter()
        .position(|c| c.name.lower == *name && (is_own || c.is_public))
    {
        return Some(Binding::Constant {
            module: index,
            at: at as u32,
        });
    }
    let at = module
        .procedures
        .iter()
        .position(|p| p.name.lower == *name && (is_own || p.is_public))?;
    Some(Binding::Procedure {
        module: index,
        at: at as u32,
    })
}

fn type_of(value: &Value) -> Type {
    match value {
        Value::Text(_) => Type::String,
        value if value.is_number() => Type::Double,
        _ => Type::Variant,
    }
}
