//! Objects of a running macro: those of its classes, collections, dictionaries, and those of Excel.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

use super::convert::{to_double, to_text};
use super::excel::Thing;
use super::fault::{Fault, Res};
use super::forms::{FormState, Piece, Returned};
use super::library::Library;
use super::value::{Charge, Value, Variable, check_memory};

/// The variables of a module or of one object of a class.
#[derive(Debug, Default)]
pub struct Storage {
    pub variables: Vec<Rc<Variable>>,
    /// Static variables, by their procedure and place.
    pub statics: RefCell<HashMap<(u32, u32), Rc<Variable>>>,
}

#[derive(Debug)]
pub enum Content {
    /// An object of a class, which is a module.
    Instance {
        module: u32,
        storage: Storage,
        /// What an object of the module of a form shows.
        form: Option<Rc<FormState>>,
    },
    /// A control, or something else of a form.
    Form(Rc<FormState>, Piece),
    /// What an event gives, and what code can answer with it.
    Returned(Returned),
    /// The collection UserForms.
    Forms,
    Collection(RefCell<Collection>),
    Dictionary(RefCell<Dictionary>),
    Library(Library),
    /// The Err object.
    Error,
    Debug,
    Excel(Thing),
    /// Taken apart at the end.
    Gone,
}

#[derive(Debug)]
pub struct Object {
    pub content: Content,
    /// Whether the macro was told that the object ends.
    is_ending: bool,
    /// How often the workbook had been opened when it was made.
    born: u32,
    _charge: Charge,
}

thread_local! {
    /// Contents of objects that ended. They are dropped one after the other, since dropping an
    /// object inside another one inside another one would use up the stack.
    static ENDED: RefCell<Vec<Content>> = const { RefCell::new(Vec::new()) };
    static IS_CLEANING: Cell<bool> = const { Cell::new(false) };
    /// Objects of classes that end and whose Class_Terminate has not run.
    static TO_TERMINATE: RefCell<Vec<Content>> = const { RefCell::new(Vec::new()) };
    /// Everything that can be part of a circle of objects, to take circles apart at the end.
    static ALIVE: RefCell<(Vec<Weak<Object>>, usize)> = const { RefCell::new((Vec::new(), 1024)) };
    /// Classes that want to know when their objects end.
    static WANTS_END: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    static OPENED: Cell<u32> = const { Cell::new(0) };
}

/// Says that the workbook was opened again, so that what older objects point to may be gone.
pub fn opened_again() {
    OPENED.set(OPENED.get().wrapping_add(1));
}

impl Object {
    pub fn new(content: Content) -> Rc<Self> {
        let is_kept = matches!(
            content,
            Content::Instance { .. }
                | Content::Collection(_)
                | Content::Dictionary(_)
                | Content::Library(_)
        );
        let object = Rc::new(Self {
            content,
            is_ending: false,
            born: OPENED.get(),
            _charge: Charge::new(size_of::<Self>() + 64),
        });
        if is_kept {
            ALIVE.with_borrow_mut(|(alive, limit)| {
                if alive.len() >= *limit {
                    alive.retain(|o| o.strong_count() > 0);
                    *limit = (alive.len() * 2).max(1024);
                }
                alive.push(Rc::downgrade(&object));
            });
        }
        object
    }

    pub fn excel(thing: Thing) -> Value {
        Value::Object(Self::new(Content::Excel(thing)))
    }

    pub fn collection() -> Value {
        Value::Object(Self::new(Content::Collection(RefCell::default())))
    }

    /// What it is of Excel, unless that is gone.
    pub fn as_excel(&self) -> Option<&Thing> {
        match &self.content {
            Content::Excel(thing) if self.born == OPENED.get() || thing.is_lasting() => Some(thing),
            _ => None,
        }
    }

    /// The same for an object that is one of Excel.
    pub fn known(&self) -> Res<&Thing> {
        self.as_excel().ok_or_else(|| Fault::new(424))
    }
}

impl Drop for Object {
    fn drop(&mut self) {
        let content = std::mem::replace(&mut self.content, Content::Gone);
        if let Content::Instance { module, .. } = &content
            && !self.is_ending
            && WANTS_END.with_borrow(|w| w.get(*module as usize) == Some(&true))
        {
            TO_TERMINATE.with_borrow_mut(|list| list.push(content));
            return;
        }
        ENDED.with_borrow_mut(|list| list.push(content));
        if IS_CLEANING.replace(true) {
            return;
        }
        while let Some(content) = ENDED.with_borrow_mut(Vec::pop) {
            drop(content);
        }
        IS_CLEANING.set(false);
    }
}

pub fn set_wants_end(classes: Vec<bool>) {
    WANTS_END.set(classes);
}

/// The next object whose Class_Terminate should run. It ends for good after that.
pub fn next_to_terminate() -> Option<Rc<Object>> {
    let content = TO_TERMINATE.with_borrow_mut(Vec::pop)?;
    Some(Rc::new(Object {
        content,
        is_ending: true,
        born: OPENED.get(),
        _charge: Charge::default(),
    }))
}

/// All objects of classes, for finding who listens to an event.
pub fn instances() -> Vec<Rc<Object>> {
    ALIVE.with_borrow(|(alive, _)| {
        let all = alive.iter().filter_map(Weak::upgrade);
        all.filter(|o| matches!(o.content, Content::Instance { .. }))
            .collect()
    })
}

/// Takes all objects apart, so that circles of them do not stay in memory.
pub fn clear() {
    WANTS_END.set(Vec::new());
    let alive = ALIVE.with_borrow_mut(|(alive, _)| std::mem::take(alive));
    for object in alive.iter().filter_map(Weak::upgrade) {
        match &object.content {
            Content::Instance { storage, .. } => {
                storage.statics.borrow_mut().clear();
                for variable in &storage.variables {
                    variable.value.replace(Value::Empty);
                }
            }
            Content::Collection(items) => drop(items.take()),
            Content::Dictionary(items) => drop(items.take()),
            Content::Library(library) => library.clear(),
            _ => {}
        }
    }
    TO_TERMINATE.take();
}

/// What a collection or dictionary uses for each item, besides the value.
const ITEM_BYTES: usize = 96;

/// A Collection: a list whose items can have a text as a key.
#[derive(Debug, Default)]
pub struct Collection {
    items: Vec<(Option<Rc<str>>, Value)>,
    keys: HashSet<Rc<str>>,
    charge: Charge,
}

impl Collection {
    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn values(&self) -> Vec<Value> {
        self.items.iter().map(|i| i.1.clone()).collect()
    }

    fn place(&self, key: &Value) -> Res<usize> {
        if let Value::Text(text) = key {
            let known = self.keys.get(&*text.to_lowercase());
            let key = known.ok_or_else(|| Fault::new(5))?;
            let mut items = self.items.iter();
            return items
                .position(|i| i.0.as_ref().is_some_and(|k| Rc::ptr_eq(k, key)))
                .ok_or_else(|| Fault::new(5));
        }
        let at = to_double(key)?.round_ties_even();
        if at >= 1.0 && at <= self.items.len() as f64 {
            Ok(at as usize - 1)
        } else {
            Err(Fault::new(9))
        }
    }

    pub fn get(&self, key: &Value) -> Res {
        Ok(self.items[self.place(key)?].1.clone())
    }

    pub fn add(&mut self, value: Value, key: &Value, before: &Value, after: &Value) -> Res<()> {
        check_memory(ITEM_BYTES)?;
        let key: Option<Rc<str>> = match key {
            Value::Missing => None,
            Value::Text(text) => Some(text.to_lowercase().into()),
            _ => return Err(Fault::new(13)),
        };
        let at = match (before, after) {
            (Value::Missing, Value::Missing) => self.items.len(),
            (before, Value::Missing) => self.place(before)?,
            (_, after) => self.place(after)? + 1,
        };
        if let Some(key) = &key
            && !self.keys.insert(key.clone())
        {
            return Err(Fault::new(457));
        }
        self.items.insert(at, (key, value));
        self.charge.grow(ITEM_BYTES);
        Ok(())
    }

    pub fn remove(&mut self, key: &Value) -> Res<()> {
        let at = self.place(key)?;
        if let Some(key) = self.items.remove(at).0 {
            self.keys.remove(&key);
        }
        self.charge.shrink(ITEM_BYTES);
        Ok(())
    }
}

/// A key of a dictionary. Numbers of all types are the same key when they are equal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Empty,
    Number(u64),
    Text(Box<str>),
    Object(usize),
}

/// A Scripting.Dictionary, which keeps the order in which keys were added.
#[derive(Debug, Default)]
pub struct Dictionary {
    pub ignores_case: bool,
    places: HashMap<Key, u64>,
    items: std::collections::BTreeMap<u64, (Value, Value)>,
    next: u64,
    charge: Charge,
}

impl Dictionary {
    fn key(&self, key: &Value) -> Res<Key> {
        Ok(match key {
            Value::Empty | Value::Missing => Key::Empty,
            Value::Text(text) if self.ignores_case => Key::Text(text.to_lowercase().into()),
            Value::Text(text) => Key::Text((**text).into()),
            Value::Object(object) => Key::Object(Rc::as_ptr(object) as usize),
            Value::Error(_) => Key::Text(to_text(key)?.to_string().into()),
            // Minus zero is zero.
            key => Key::Number((to_double(key)? + 0.0).to_bits()),
        })
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    pub fn has(&self, key: &Value) -> Res<bool> {
        Ok(self.places.contains_key(&self.key(key)?))
    }

    pub fn get(&self, key: &Value) -> Res<Option<Value>> {
        let place = self.places.get(&self.key(key)?);
        Ok(place.map(|p| self.items[p].1.clone()))
    }

    pub fn put(&mut self, key: &Value, value: Value) -> Res<()> {
        let name = self.key(key)?;
        if let Some(place) = self.places.get(&name) {
            if let Some(item) = self.items.get_mut(place) {
                item.1 = value;
            }
            return Ok(());
        }
        check_memory(ITEM_BYTES * 2)?;
        self.places.insert(name, self.next);
        self.items.insert(self.next, (key.clone(), value));
        self.next += 1;
        self.charge.grow(ITEM_BYTES * 2);
        Ok(())
    }

    pub fn add(&mut self, key: &Value, value: Value) -> Res<()> {
        if self.has(key)? {
            return Err(Fault::new(457));
        }
        self.put(key, value)
    }

    pub fn rename(&mut self, key: &Value, new: &Value) -> Res<()> {
        let (old, name) = (self.key(key)?, self.key(new)?);
        if self.places.contains_key(&name) {
            return Err(Fault::new(457));
        }
        let place = self.places.remove(&old).ok_or_else(|| Fault::new(32811))?;
        self.places.insert(name, place);
        if let Some(item) = self.items.get_mut(&place) {
            item.0 = new.clone();
        }
        Ok(())
    }

    pub fn remove(&mut self, key: &Value) -> Res<()> {
        let name = self.key(key)?;
        let place = self
            .places
            .remove(&name)
            .ok_or_else(|| Fault::with(32811, "The dictionary has no such key."))?;
        self.items.remove(&place);
        self.charge.shrink(ITEM_BYTES * 2);
        Ok(())
    }

    pub fn keys(&self) -> Vec<Value> {
        self.items.values().map(|i| i.0.clone()).collect()
    }

    pub fn values(&self) -> Vec<Value> {
        self.items.values().map(|i| i.1.clone()).collect()
    }
}
