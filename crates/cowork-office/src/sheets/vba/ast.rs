//! A module as the interpreter runs it: expressions as trees, and statements as a flat list with
//! jumps. With the list, GoTo, On Error, and Resume are only changes of the place in it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use super::convert::Operator;
use super::lexer::Name;
use super::project::ModuleKind;
use super::value::{Type, Value};

/// What a name in a procedure stands for. It is looked up when it is first used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Binding {
    Unknown,
    /// A variable of the procedure.
    Local(u32),
    /// A variable of a module. For a class, it is in the object.
    Variable {
        module: u32,
        at: u32,
    },
    Constant {
        module: u32,
        at: u32,
    },
    Procedure {
        module: u32,
        at: u32,
    },
    Module(u32),
    /// The name of an enumeration or a library, which only says where to look.
    Prefix,
    /// A function of the language, by its place in the table.
    Function(u16),
    /// A constant of the language or of Excel, by its place in the table.
    Known(u16),
    /// Something of Excel that needs no object before it, such as Range.
    Global,
    /// The same, from the sheet or workbook that the module belongs to.
    Own,
}

#[derive(Debug)]
pub enum Expr {
    Constant(Value),
    Name(Name, Cell<Binding>),
    Me,
    /// The object of the With block that keeps it in this place.
    With(u32),
    Member(Box<Expr>, Name),
    /// `a!b`, which is the item "b" of a.
    Item(Box<Expr>, Name),
    Call(Box<Expr>, Vec<Argument>),
    /// An expression in parentheses. A procedure cannot change what is inside.
    Group(Box<Expr>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    Binary(Operator, Box<Expr>, Box<Expr>),
    New(Name),
    TypeOf(Box<Expr>, Name),
    /// `[A1]`
    Evaluate(String),
}

#[derive(Debug)]
pub struct Argument {
    pub name: Option<Name>,
    /// Nothing when it is left out, as in `f(1, , 3)`.
    pub value: Option<Expr>,
}

/// A lower bound, if one is given, and an upper bound.
pub type Bounds = (Option<Expr>, Expr);

#[derive(Debug)]
pub enum Case {
    Is(Operator, Expr),
    Range(Expr, Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum After {
    /// `;` or nothing: the next text follows at once.
    Nothing,
    /// `,`: the next text starts in the next column.
    Column,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    /// Stop the macro.
    Stop,
    Next,
    GoTo(usize),
    /// Forget the error that is being handled.
    Clear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    Same,
    Next,
    GoTo(usize),
}

#[derive(Debug)]
pub enum Step {
    Let(Expr, Expr),
    Set(Expr, Expr),
    Call(Expr),
    Jump(usize),
    JumpUnless(Expr, usize),
    JumpIf(Expr, usize),
    /// Starts to count, or jumps past the loop.
    For {
        counter: Expr,
        from: Expr,
        to: Expr,
        step: Option<Expr>,
        slot: u32,
        end: usize,
    },
    /// Counts on and jumps back to the start of the loop.
    Next {
        counter: Rc<Expr>,
        slot: u32,
        start: usize,
    },
    ForEach {
        item: Rc<Expr>,
        group: Expr,
        slot: u32,
        end: usize,
    },
    NextEach {
        item: Rc<Expr>,
        slot: u32,
        start: usize,
    },
    With(Expr, u32),
    EndWith(u32),
    Select(Expr, u32),
    /// Jumps when one of the cases fits.
    Case(Vec<Case>, u32, usize),
    OnError(OnError),
    Resume(Resume),
    GoSub(usize),
    Return,
    /// `On n GoTo a, b`
    Choose {
        index: Expr,
        targets: Vec<usize>,
        returns: bool,
    },
    ReDim {
        target: Expr,
        bounds: Vec<Bounds>,
        kind: Option<Type>,
        keeps: bool,
    },
    Erase(Expr),
    /// `Mid(text, start, length) = value`
    SetMid {
        target: Expr,
        start: Expr,
        length: Option<Expr>,
        value: Expr,
        /// Whether the places are those of bytes, as with MidB.
        in_bytes: bool,
    },
    /// `LSet` and `RSet`
    Align {
        target: Expr,
        value: Expr,
        right: bool,
    },
    Print(Vec<(Option<Expr>, After)>),
    Raise(Expr),
    RaiseEvent(Name, Vec<Argument>),
    Refused(&'static str),
    /// `Stop`
    Pause,
    Exit,
    End,
}

#[derive(Debug)]
pub struct Statement {
    pub step: Step,
    pub line: u32,
}

/// A variable where it is declared.
#[derive(Debug)]
pub struct Declaration {
    pub name: Name,
    pub kind: Type,
    /// The sizes of an array. Empty for one that ReDim sizes.
    pub bounds: Option<Vec<Bounds>>,
    pub makes_object: bool,
    pub is_public: bool,
    pub is_static: bool,
    pub has_events: bool,
    /// The value of a constant.
    pub constant: Option<Expr>,
    pub line: u32,
}

#[derive(Debug)]
pub struct Parameter {
    /// By value instead of by reference.
    pub is_value: bool,
    pub is_optional: bool,
    pub is_list: bool,
    pub default: Option<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcedureKind {
    Sub,
    Function,
    Get,
    Let,
    Set,
}

#[derive(Debug)]
pub struct Procedure {
    pub name: Name,
    pub kind: ProcedureKind,
    pub is_public: bool,
    /// One for each parameter. The variables of the parameters come first, after the result.
    pub parameters: Vec<Parameter>,
    pub locals: RefCell<Vec<Rc<Declaration>>>,
    pub names: RefCell<HashMap<Rc<str>, u32>>,
    pub body: Vec<Statement>,
    /// Places for loops and With blocks.
    pub slots: u32,
    /// The numbers of lines that have one, with the step that comes after it.
    pub numbers: Vec<(usize, i32)>,
    /// Whether it is a procedure of a library outside of the file, which cannot be called.
    pub is_foreign: bool,
}

impl Procedure {
    /// The place of the variable that holds the result.
    pub const RESULT: u32 = 0;

    /// The number of the last line before a step that has one, as Erl tells it.
    pub fn line_number(&self, step: usize) -> i32 {
        let before = self.numbers.partition_point(|(at, _)| *at <= step);
        before.checked_sub(1).map_or(0, |at| self.numbers[at].1)
    }

    pub fn has_result(&self) -> bool {
        matches!(self.kind, ProcedureKind::Function | ProcedureKind::Get)
    }
}

#[derive(Debug)]
pub struct TypeDeclaration {
    pub name: Name,
    pub fields: Vec<Declaration>,
    pub is_public: bool,
}

#[derive(Debug)]
pub struct Constant {
    pub name: Name,
    pub kind: Type,
    /// The member of an enumeration that has no value of its own is one more than the last one.
    pub value: Option<Expr>,
    pub previous: Option<u32>,
    pub is_public: bool,
}

#[derive(Debug)]
pub struct Module {
    pub name: Name,
    pub kind: ModuleKind,
    pub is_predeclared: bool,
    pub has_explicit: bool,
    pub ignores_case: bool,
    pub first_index: i32,
    pub is_private: bool,
    pub variables: Vec<Declaration>,
    pub constants: Vec<Constant>,
    pub types: Vec<TypeDeclaration>,
    pub enumerations: Vec<Name>,
    pub implements: Vec<Name>,
    pub procedures: Vec<Procedure>,
    /// The member that is used when only the object is named.
    pub default_member: Option<Name>,
    pub enumerator: Option<Name>,
    /// The types of names that are declared without one, by their first letter. The last one is for
    /// letters outside of the English alphabet.
    pub letters: [Type; 27],
}

impl Module {
    /// The type of a variable or function that is declared without one, as DefInt and others say.
    pub fn type_for(&self, name: &Name) -> Type {
        let letter = match name.lower.as_bytes().first() {
            Some(letter @ b'a'..=b'z') => usize::from(letter - b'a'),
            _ => 26,
        };
        self.letters[letter].clone()
    }

    /// Whether each object of the module has its own variables.
    pub fn is_class(&self) -> bool {
        matches!(self.kind, ModuleKind::Class | ModuleKind::Form)
    }

    pub fn procedure(&self, name: &str, kinds: &[ProcedureKind]) -> Option<usize> {
        self.procedures
            .iter()
            .position(|p| &*p.name.lower == name && kinds.contains(&p.kind))
    }
}
