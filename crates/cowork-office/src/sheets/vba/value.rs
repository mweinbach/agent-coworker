//! The values of VBA: Variants, arrays, user-defined types, and objects.
//!
//! Text, arrays, and objects report the memory they use, so that a macro cannot fill the computer.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::byte_text::Bytes;
use super::decimal::Decimal;
use super::fault::{Fault, Res};
use super::objects::Object;

/// Memory that the values of one macro may use.
pub const MAX_MEMORY: usize = 256 << 20;
/// Arrays inside arrays.
const MAX_ARRAY_DEPTH: u32 = 64;
const MAX_DIMENSIONS: usize = 60;
const VALUE_BYTES: usize = size_of::<Value>();

thread_local! {
    static USED: Cell<usize> = const { Cell::new(0) };
}

/// Counts memory while it exists.
#[derive(Debug, Default)]
pub struct Charge(Cell<usize>);

impl Charge {
    pub fn new(bytes: usize) -> Self {
        USED.set(USED.get().saturating_add(bytes));
        Self(Cell::new(bytes))
    }

    pub fn change(&self, bytes: usize) {
        USED.set(
            USED.get()
                .saturating_sub(self.0.get())
                .saturating_add(bytes),
        );
        self.0.set(bytes);
    }

    pub fn grow(&self, bytes: usize) {
        self.change(self.0.get().saturating_add(bytes));
    }

    pub fn shrink(&self, bytes: usize) {
        self.change(self.0.get().saturating_sub(bytes));
    }
}

impl Clone for Charge {
    fn clone(&self) -> Self {
        Self::new(self.0.get())
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        USED.set(USED.get().saturating_sub(self.0.get()));
    }
}

/// Whether this much more memory may be used.
pub fn check_memory(more: usize) -> Res<()> {
    if USED.get().saturating_add(more) > MAX_MEMORY {
        return Err(Fault::limit("The macro uses too much memory."));
    }
    Ok(())
}

#[derive(Debug)]
struct TextData {
    text: Box<str>,
    is_ascii: bool,
    _charge: Charge,
}

/// Text that is shared between the values that hold it.
#[derive(Debug, Clone)]
pub struct Text(Rc<TextData>);

impl Text {
    pub fn new(text: impl Into<Box<str>>) -> Self {
        let text = text.into();
        Self(Rc::new(TextData {
            is_ascii: text.is_ascii(),
            _charge: Charge::new(text.len() + 48),
            text,
        }))
    }

    /// The length in characters.
    pub fn count(&self) -> usize {
        if self.0.is_ascii {
            self.0.text.len()
        } else {
            self.0.text.chars().count()
        }
    }

    /// `count` characters from the character `start` on, as far as there are any.
    pub fn part(&self, start: usize, count: usize) -> &str {
        let text = &*self.0.text;
        if self.0.is_ascii {
            let start = start.min(text.len());
            return &text[start..start.saturating_add(count).min(text.len())];
        }
        let place = |text: &str, n: usize| text.char_indices().nth(n).map_or(text.len(), |c| c.0);
        let rest = &text[place(text, start)..];
        &rest[..place(rest, count)]
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0.text
    }
}

#[derive(Debug, Clone)]
pub enum Value {
    Empty,
    Null,
    /// An argument that was left out.
    Missing,
    Bool(bool),
    Byte(u8),
    Integer(i16),
    Long(i32),
    LongLong(i64),
    Single(f32),
    Double(f64),
    /// In ten-thousandths.
    Currency(i64),
    /// Days since December 30, 1899.
    Date(f64),
    Decimal(Rc<Decimal>),
    Text(Text),
    /// Text whose bytes make no letters.
    Bytes(Rc<Bytes>),
    /// An error value, as CVErr makes it.
    Error(i32),
    Nothing,
    Object(Rc<Object>),
    Array(Rc<Array>),
    Record(Rc<Record>),
}

impl Value {
    pub fn text(text: impl Into<Box<str>>) -> Self {
        Self::Text(Text::new(text))
    }

    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// Whether both have the same type and content. Arrays and records must be the same one.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Empty | Self::Nothing, Self::Empty | Self::Nothing)
            | (Self::Null, Self::Null)
            | (Self::Missing, Self::Missing) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Byte(a), Self::Byte(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Long(a), Self::Long(b)) | (Self::Error(a), Self::Error(b)) => a == b,
            (Self::LongLong(a), Self::LongLong(b)) | (Self::Currency(a), Self::Currency(b)) => {
                a == b
            }
            (Self::Single(a), Self::Single(b)) => a == b,
            (Self::Double(a), Self::Double(b)) | (Self::Date(a), Self::Date(b)) => a == b,
            (Self::Decimal(a), Self::Decimal(b)) => a == b,
            (Self::Text(a), Self::Text(b)) => **a == **b,
            (Self::Bytes(a), Self::Bytes(b)) => ***a == ***b,
            (Self::Object(a), Self::Object(b)) => Rc::ptr_eq(a, b),
            (Self::Array(a), Self::Array(b)) => Rc::ptr_eq(a, b),
            (Self::Record(a), Self::Record(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn is_number(&self) -> bool {
        matches!(
            self,
            Self::Bool(_)
                | Self::Byte(_)
                | Self::Integer(_)
                | Self::Long(_)
                | Self::LongLong(_)
                | Self::Single(_)
                | Self::Double(_)
                | Self::Currency(_)
                | Self::Date(_)
                | Self::Decimal(_)
        )
    }
}

impl From<Decimal> for Value {
    fn from(v: Decimal) -> Self {
        Self::Decimal(Rc::new(v))
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Self::Double(v)
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Long(v)
    }
}

impl From<usize> for Value {
    fn from(v: usize) -> Self {
        Self::Long(i32::try_from(v).unwrap_or(i32::MAX))
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::Long(i32::try_from(v).unwrap_or(i32::MAX))
    }
}

impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Self::text(v)
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::text(v)
    }
}

/// What a variable can hold.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Type {
    #[default]
    Variant,
    Boolean,
    Byte,
    Integer,
    Long,
    LongLong,
    Single,
    Double,
    Currency,
    Decimal,
    Date,
    String,
    /// Text that always has this length.
    FixedString(u32),
    /// The same, with the name of the constant that gives the length.
    SizedString(Rc<str>),
    Object,
    /// A class, a type, or an enumeration, by its name in lower case.
    Named(Rc<str>),
}

impl Type {
    /// The type that a name stands for.
    pub fn named(name: &str) -> Self {
        match name {
            "variant" | "any" => Self::Variant,
            "boolean" => Self::Boolean,
            "byte" => Self::Byte,
            "integer" => Self::Integer,
            "long" => Self::Long,
            "longlong" | "longptr" => Self::LongLong,
            "single" => Self::Single,
            "double" => Self::Double,
            "currency" => Self::Currency,
            "date" => Self::Date,
            "string" => Self::String,
            "object" => Self::Object,
            _ => Self::Named(name.into()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimension {
    pub lower: i32,
    pub count: u32,
}

impl Dimension {
    pub fn new(lower: i32, upper: i32) -> Res<Self> {
        let count = i64::from(upper) - i64::from(lower) + 1;
        match u32::try_from(count) {
            Ok(count) => Ok(Self { lower, count }),
            Err(_) => Err(Fault::new(9)),
        }
    }

    pub fn upper(self) -> i32 {
        (i64::from(self.lower) + i64::from(self.count) - 1) as i32
    }
}

#[derive(Debug, Clone)]
pub struct Array {
    /// Empty until ReDim gives the array a size.
    pub dimensions: Vec<Dimension>,
    pub element: Type,
    /// The last index changes slowest.
    data: Vec<Value>,
    depth: u32,
    /// Whether its size is part of its declaration.
    pub is_fixed: bool,
    charge: Charge,
}

impl Array {
    pub fn unsized_of(element: Type) -> Self {
        Self {
            dimensions: Vec::new(),
            element,
            data: Vec::new(),
            depth: 1,
            is_fixed: false,
            charge: Charge::default(),
        }
    }

    pub fn new(dimensions: Vec<Dimension>, element: Type, fill: &Value) -> Res<Self> {
        let count = Self::size(&dimensions)?;
        Ok(Self {
            depth: 1 + depth_of(fill),
            dimensions,
            element,
            data: vec![fill.clone(); count],
            is_fixed: false,
            charge: Charge::new(count * VALUE_BYTES),
        })
    }

    fn size(dimensions: &[Dimension]) -> Res<usize> {
        if dimensions.len() > MAX_DIMENSIONS {
            return Err(Fault::new(9));
        }
        let count = dimensions
            .iter()
            .try_fold(1usize, |n, d| n.checked_mul(d.count as usize))
            .filter(|n| *n <= MAX_MEMORY / VALUE_BYTES)
            .ok_or_else(|| Fault::limit("The macro uses too much memory."))?;
        check_memory(count * VALUE_BYTES)?;
        Ok(count)
    }

    /// A list with one dimension.
    pub fn list(lower: i32, data: Vec<Value>) -> Res<Self> {
        let dimension = Dimension {
            lower,
            count: data.len() as u32,
        };
        Self::filled(vec![dimension], data)
    }

    /// An array with one row after the other, both counted from 1, as ranges give them.
    pub fn table(rows: usize, cols: usize, mut at: impl FnMut(usize, usize) -> Value) -> Res<Self> {
        let count = |count: usize| Dimension {
            lower: 1,
            count: count as u32,
        };
        let dimensions = vec![count(rows), count(cols)];
        Self::size(&dimensions)?;
        let data = (0..cols).flat_map(|c| (0..rows).map(move |r| (r, c)));
        let data = data.map(|(r, c)| at(r, c)).collect();
        Self::filled(dimensions, data)
    }

    fn filled(dimensions: Vec<Dimension>, data: Vec<Value>) -> Res<Self> {
        let depth = 1 + data.iter().map(depth_of).max().unwrap_or(0);
        if depth > MAX_ARRAY_DEPTH {
            return Err(Fault::limit(
                "The macro puts too many arrays into each other.",
            ));
        }
        check_memory(data.len() * VALUE_BYTES)?;
        Ok(Self {
            dimensions,
            element: Type::Variant,
            charge: Charge::new(data.len() * VALUE_BYTES),
            data,
            depth,
            is_fixed: false,
        })
    }

    pub fn values(&self) -> &[Value] {
        &self.data
    }

    pub fn place(&self, indexes: &[i32]) -> Res<usize> {
        if indexes.len() != self.dimensions.len() || indexes.is_empty() {
            return Err(Fault::new(9));
        }
        let (mut at, mut step) = (0usize, 1usize);
        for (index, d) in indexes.iter().zip(&self.dimensions) {
            let offset = i64::from(*index) - i64::from(d.lower);
            if offset < 0 || offset >= i64::from(d.count) {
                return Err(Fault::new(9));
            }
            at += offset as usize * step;
            step *= d.count as usize;
        }
        Ok(at)
    }

    pub fn get(&self, at: usize) -> &Value {
        &self.data[at]
    }

    /// Changes one element. What is in it may become a deeper array.
    pub fn change<R>(&mut self, at: usize, change: impl FnOnce(&mut Value) -> Res<R>) -> Res<R> {
        let result = change(&mut self.data[at])?;
        let depth = 1 + depth_of(&self.data[at]);
        if depth > MAX_ARRAY_DEPTH {
            self.data[at] = Value::Empty;
            return Err(Fault::limit(
                "The macro puts too many arrays into each other.",
            ));
        }
        self.depth = self.depth.max(depth);
        Ok(result)
    }

    /// The array with another last size, and the values that still have a place.
    pub fn resized(&self, dimensions: Vec<Dimension>, fill: &Value) -> Res<Self> {
        let keeps = self.dimensions.len() == dimensions.len()
            && self
                .dimensions
                .iter()
                .zip(&dimensions)
                .enumerate()
                .all(|(i, (a, b))| a == b || (i + 1 == dimensions.len() && a.lower == b.lower));
        if !keeps {
            return Err(Fault::new(9));
        }
        let count = Self::size(&dimensions)?;
        let mut data = self.data[..count.min(self.data.len())].to_vec();
        data.resize(count, fill.clone());
        Ok(Self {
            dimensions,
            element: self.element.clone(),
            data,
            depth: self.depth.max(1 + depth_of(fill)),
            is_fixed: false,
            charge: Charge::new(count * VALUE_BYTES),
        })
    }

    pub fn clear(&mut self) {
        self.dimensions.clear();
        self.data.clear();
        self.charge.change(0);
    }

    pub fn fill(&mut self, value: &Value) {
        self.data.fill(value.clone());
    }
}

/// How deep arrays and records are inside each other.
fn depth_of(value: &Value) -> u32 {
    match value {
        Value::Array(array) => array.depth,
        Value::Record(record) => record.depth,
        _ => 0,
    }
}

#[derive(Debug)]
pub struct RecordType {
    pub name: Rc<str>,
    pub fields: Vec<(Rc<str>, Type)>,
}

/// A value of a type made with Type ... End Type.
#[derive(Debug, Clone)]
pub struct Record {
    pub kind: Rc<RecordType>,
    values: Vec<Value>,
    depth: u32,
    _charge: Charge,
}

impl Record {
    pub fn new(kind: Rc<RecordType>, values: Vec<Value>) -> Res<Self> {
        let depth = 1 + values.iter().map(depth_of).max().unwrap_or(0);
        if depth > MAX_ARRAY_DEPTH {
            return Err(Fault::limit(
                "The macro puts too many types into each other.",
            ));
        }
        check_memory(values.len() * VALUE_BYTES)?;
        Ok(Self {
            kind,
            _charge: Charge::new(values.len() * VALUE_BYTES),
            values,
            depth,
        })
    }

    pub fn field(&self, name: &str) -> Res<usize> {
        let mut fields = self.kind.fields.iter();
        fields
            .position(|f| &*f.0 == name)
            .ok_or_else(|| Fault::with(461, format!("The type has no field \"{name}\".")))
    }

    pub fn values(&self) -> &[Value] {
        &self.values
    }

    pub fn get(&self, at: usize) -> &Value {
        &self.values[at]
    }

    pub fn change<R>(&mut self, at: usize, change: impl FnOnce(&mut Value) -> Res<R>) -> Res<R> {
        let result = change(&mut self.values[at])?;
        let depth = 1 + depth_of(&self.values[at]);
        if depth > MAX_ARRAY_DEPTH {
            self.values[at] = Value::Empty;
            return Err(Fault::limit(
                "The macro puts too many arrays into each other.",
            ));
        }
        self.depth = self.depth.max(depth);
        Ok(result)
    }
}

/// A variable, which procedures can share.
#[derive(Debug)]
pub struct Variable {
    pub value: RefCell<Value>,
    pub kind: Type,
    pub is_constant: bool,
    /// Whether the variable makes its object when it is first used.
    pub makes_object: bool,
    /// Whether it was declared as an array, so that it can hold nothing else.
    pub is_array: bool,
}

impl Variable {
    pub fn new(value: Value, kind: Type) -> Rc<Self> {
        Rc::new(Self {
            value: RefCell::new(value),
            kind,
            is_constant: false,
            makes_object: false,
            is_array: false,
        })
    }

    pub fn get(&self) -> Value {
        self.value.borrow().clone()
    }
}
