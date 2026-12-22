//! Errors of a running macro.

use std::fmt;

/// Why a macro stopped or a statement failed.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub number: i32,
    pub text: String,
    pub kind: FaultKind,
    /// What Err.Raise gave as the source.
    pub source: Option<String>,
    /// Where it happened. Set where the statement is run.
    pub place: Option<Place>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// An error that On Error can handle.
    Error,
    /// The person stopped the macro.
    Stopped,
    /// A limit on time, memory, or the like.
    Limit,
    /// The text of the macro is wrong, such as a name that is not declared.
    Invalid,
    /// The End statement, which finishes the macro without an error.
    End,
    /// An error inside of a form, which the code that showed the form does not handle.
    Unhandled,
    /// The code in the file is another one than the person said yes to.
    Changed,
}

/// A line of a module, counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub module: String,
    pub procedure: String,
    pub line: u32,
}

pub type Res<T = super::value::Value> = Result<T, Box<Fault>>;

impl Fault {
    /// An error with the usual text for its number.
    pub fn new(number: i32) -> Box<Self> {
        Self::with(number, message(number))
    }

    pub fn with(number: i32, text: impl Into<String>) -> Box<Self> {
        Box::new(Self {
            number,
            text: text.into(),
            kind: FaultKind::Error,
            source: None,
            place: None,
        })
    }

    /// The error that Excel gives when it cannot do what was asked.
    pub fn excel(text: impl Into<String>) -> Box<Self> {
        Self::with(1004, text)
    }

    pub fn limit(text: &str) -> Box<Self> {
        Box::new(Self {
            kind: FaultKind::Limit,
            ..*Self::with(7, text)
        })
    }

    pub fn stopped() -> Box<Self> {
        Box::new(Self {
            kind: FaultKind::Stopped,
            ..*Self::with(18, "The macro was stopped.")
        })
    }

    pub fn end() -> Box<Self> {
        Box::new(Self {
            kind: FaultKind::End,
            ..*Self::with(0, "")
        })
    }

    pub fn can_be_handled(&self) -> bool {
        self.kind == FaultKind::Error
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(place) = &self.place {
            write!(f, "{}, line {}: ", place.module, place.line)?;
        }
        f.write_str(&self.text)?;
        if matches!(self.kind, FaultKind::Error | FaultKind::Unhandled) {
            write!(f, " (error {})", self.number)?;
        }
        Ok(())
    }
}

/// The text of a VBA error.
pub fn message(number: i32) -> &'static str {
    match number {
        3 => "Return without GoSub.",
        5 => "Invalid procedure call or argument.",
        6 => "Overflow.",
        7 => "Out of memory.",
        9 => "Subscript out of range.",
        10 => "This array is fixed or temporarily locked.",
        11 => "Division by zero.",
        13 => "Type mismatch.",
        14 => "Out of string space.",
        17 => "Can't perform requested operation.",
        18 => "The macro was stopped.",
        20 => "Resume without error.",
        28 => "Out of stack space. The procedures call each other too often.",
        35 => "Sub or Function not defined.",
        48 => "Error in loading DLL.",
        51 => "Internal error.",
        53 => "File not found.",
        70 => "Permission denied.",
        91 => "Object variable or With block variable not set.",
        92 => "For loop not initialized.",
        93 => "Invalid pattern string.",
        94 => "Invalid use of Null.",
        424 => "Object required.",
        429 => "ActiveX component can't create object.",
        438 => "Object doesn't support this property or method.",
        445 => "Object doesn't support this action.",
        448 => "Named argument not found.",
        449 => "Argument not optional.",
        450 => "Wrong number of arguments or invalid property assignment.",
        451 => {
            "Property let procedure not defined and property get procedure did not return an object."
        }
        457 => "This key is already associated with an element of this collection.",
        458 => "Variable uses an Automation type not supported in Visual Basic.",
        461 => "Method or data member not found.",
        1004 => "Application-defined or object-defined error.",
        _ => "Application-defined or object-defined error.",
    }
}
