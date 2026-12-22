//! Forms at work: what their controls hold while a macro runs, what the app draws, and what a person
//! does in them.
//!
//! The interpreter owns the forms. The app gets a [`FormView`] of each open one after every change,
//! and sends each click, text, and key back as an [`Action`]. Nothing of a form starts by itself.

mod acts;
mod life;
mod lists;
mod members;
mod pieces;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::designer::{Control, ControlKind, Form, REF_EDIT, TextBox};
use super::lexer::Name;
use super::objects::Object;
use lists::Rows;

pub use acts::{Act, Action, Mouse, Press};
pub use life::Forms;
pub use members::is_form_member;
pub use pieces::{Piece, Returned};

/// More controls than this are not put on one form.
const MAX_CONTROLS: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// In memory, but not on the screen.
    Loaded,
    Shown {
        is_modal: bool,
    },
    Unloaded,
}

/// A form that a macro has in memory.
#[derive(Debug)]
pub struct FormState {
    pub id: u32,
    module: u32,
    /// The object of its module, whose procedures its events run.
    owner: RefCell<Weak<Object>>,
    form: RefCell<Form>,
    parts: RefCell<Vec<Part>>,
    /// The places of the controls by their names in lower case.
    names: RefCell<HashMap<String, u32>>,
    focus: Cell<Option<u32>>,
    stage: Cell<Stage>,
}

/// A control of a form, with what a person or a macro did to it.
#[derive(Debug, Clone)]
struct Part {
    /// Without the controls inside, which are parts of their own.
    control: Control,
    parent: Option<u32>,
    /// Only controls that a macro added can be removed.
    is_added: bool,
    is_removed: bool,
    /// Higher ones are in front.
    order: i64,
    rows: Rows,
    /// The chosen row of a list.
    row: Option<usize>,
    /// The rows of a list with several choices that are on.
    chosen: Vec<bool>,
    top_row: usize,
    /// Where the selection starts in the text, and how long it is, in characters.
    selection: (usize, usize),
    /// Whether a person changed it since it got the focus.
    is_edited: bool,
}

impl Part {
    fn new(control: Control, parent: Option<u32>, order: i64) -> Self {
        Self {
            control,
            parent,
            is_added: false,
            is_removed: false,
            order,
            rows: Rows::default(),
            row: None,
            chosen: Vec::new(),
            top_row: 0,
            selection: (0, 0),
            is_edited: false,
        }
    }
}

impl FormState {
    fn new(id: u32, module: u32, design: &Form) -> Self {
        let state = Self {
            id,
            module,
            owner: RefCell::default(),
            form: RefCell::new(design.clone()),
            parts: RefCell::default(),
            names: RefCell::default(),
            focus: Cell::new(None),
            stage: Cell::new(Stage::Loaded),
        };
        state.reset(design);
        state
    }

    /// Gives the form back what its designer made.
    fn reset(&self, design: &Form) {
        let mut form = design.clone();
        let controls = std::mem::take(&mut form.controls);
        self.form.replace(form);
        self.parts.borrow_mut().clear();
        self.names.borrow_mut().clear();
        self.focus.set(None);
        // Controls inside others come after them. The list is worked off instead of calling
        // itself, since a file decides how deep it is.
        let mut left: std::collections::VecDeque<_> =
            controls.into_iter().map(|c| (c, None)).collect();
        while let Some((mut control, parent)) = left.pop_front() {
            let children = std::mem::take(&mut control.children);
            let Some(at) = self.add(control, parent) else {
                break;
            };
            left.extend(children.into_iter().map(|c| (c, Some(at))));
        }
    }

    /// Puts a control on the form, in front of the others.
    fn add(&self, mut control: Control, parent: Option<u32>) -> Option<u32> {
        if matches!(&control.kind, ControlKind::Unknown(class) if class == REF_EDIT) {
            // The box for a range works like a text box: its address is typed in.
            control.kind = ControlKind::TextBox(TextBox::default());
        }
        let mut parts = self.parts.borrow_mut();
        if parts.len() >= MAX_CONTROLS {
            return None;
        }
        let at = parts.len() as u32;
        self.names
            .borrow_mut()
            .insert(control.name.to_lowercase(), at);
        parts.push(Part::new(control, parent, i64::from(at)));
        Some(at)
    }

    fn named(&self, name: &str) -> Option<u32> {
        self.names.borrow().get(name).copied()
    }

    fn owner(&self) -> Option<Rc<Object>> {
        self.owner.borrow().upgrade()
    }

    pub fn set_owner(&self, owner: &Rc<Object>) {
        self.owner.replace(Rc::downgrade(owner));
    }

    fn is_shown(&self) -> bool {
        matches!(self.stage.get(), Stage::Shown { .. })
    }

    /// The controls that are directly on the form or on one of its controls, from back to front.
    fn children(&self, parent: Option<u32>) -> Vec<u32> {
        let parts = self.parts.borrow();
        let mut found: Vec<(i64, u32)> = parts
            .iter()
            .zip(0..)
            .filter(|(p, _)| p.parent == parent && !p.is_removed)
            .map(|(p, at)| (p.order, at))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|f| f.1).collect()
    }

    /// The control and all that it is on, from the inside out.
    fn chain(&self, at: Option<u32>) -> Vec<u32> {
        let parts = self.parts.borrow();
        let mut chain = Vec::new();
        let mut next = at;
        while let Some(at) = next {
            chain.push(at);
            next = parts[at as usize].parent;
        }
        chain
    }

    /// Whether a person can use a control: nothing that it is on may be hidden or turned off.
    fn can_use(&self, at: u32) -> bool {
        let parts = self.parts.borrow();
        let is_page_open = |at: u32| {
            let Some(parent) = parts[at as usize].parent else {
                return true;
            };
            match &parts[parent as usize].control.kind {
                ControlKind::MultiPage(pages) => pages.tabs.selected.is_some_and(|selected| {
                    let mut pages = parts
                        .iter()
                        .zip(0..)
                        .filter(|(p, _)| p.parent == Some(parent) && !p.is_removed);
                    pages.nth(selected).is_some_and(|(_, page)| page == at)
                }),
                _ => true,
            }
        };
        self.form.borrow().is_enabled
            && self.chain(Some(at)).into_iter().all(|at| {
                let part = &parts[at as usize];
                part.control.is_visible
                    && part.control.is_enabled
                    && !part.is_removed
                    && is_page_open(at)
            })
    }

    /// The controls that the Tab key goes to, in order.
    fn tab_order(&self) -> Vec<u32> {
        let mut out = Vec::new();
        let mut left = vec![self.children(None)];
        while let Some(mut list) = left.pop() {
            let parts = self.parts.borrow();
            // Those without a place in the order are never reached.
            list.sort_by_key(|at| std::cmp::Reverse(parts[*at as usize].control.tab_index));
            drop(parts);
            let Some(at) = list.pop() else { continue };
            left.push(list);
            if !self.can_use(at) {
                continue;
            }
            let parts = self.parts.borrow();
            let control = &parts[at as usize].control;
            if takes_focus(&control.kind) && control.is_tab_stop {
                out.push(at);
            }
            let has_controls = control.kind.surface().is_some();
            drop(parts);
            if has_controls {
                left.push(self.children(Some(at)));
            }
        }
        out
    }
}

/// Whether a control can have the focus itself.
fn takes_focus(kind: &ControlKind) -> bool {
    !matches!(
        kind,
        ControlKind::Label
            | ControlKind::Image(_)
            | ControlKind::Frame(_)
            | ControlKind::Page(_)
            | ControlKind::Unknown(_)
    )
}

/// An open form as the app draws it.
#[derive(Debug, Clone, PartialEq)]
pub struct FormView {
    pub id: u32,
    /// Its own looks, without controls.
    pub form: Form,
    /// From back to front. Controls that others hold come after them or before them.
    pub parts: Vec<PartView>,
    pub focus: Option<u32>,
    /// Whether nothing else of the workbook can be used meanwhile.
    pub is_modal: bool,
}

impl FormView {
    /// The controls that are directly on the form or on one of its controls, from back to front.
    pub fn children(&self, parent: Option<u32>) -> impl Iterator<Item = &PartView> {
        self.parts.iter().filter(move |p| p.parent == parent)
    }

    pub fn part(&self, id: u32) -> Option<&PartView> {
        self.parts.iter().find(|p| p.id == id)
    }

    pub fn named(&self, name: &str) -> Option<&PartView> {
        let mut parts = self.parts.iter();
        parts.find(|p| p.control.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PartView {
    pub id: u32,
    pub parent: Option<u32>,
    pub control: Control,
    /// The texts of a list, row by row.
    pub rows: Arc<Vec<Vec<String>>>,
    /// The texts above the columns of a list.
    pub heads: Vec<String>,
    pub row: Option<usize>,
    pub chosen: Vec<bool>,
    pub top_row: usize,
    /// Where the selection starts in the text, and how long it is, in characters.
    pub selection: (usize, usize),
    /// Whether code wants to know about each key before the control gets it.
    pub wants_keys: bool,
    pub wants_mouse: bool,
    pub wants_moves: bool,
}

/// Whether a bare name in the module of a form means a control or a member of the form.
pub fn is_own(design: Option<&Form>, name: &Name) -> bool {
    fn has(controls: &[Control], name: &str) -> bool {
        let mut left: Vec<&Control> = controls.iter().collect();
        while let Some(control) = left.pop() {
            if control.name.eq_ignore_ascii_case(name) {
                return true;
            }
            left.extend(&control.children);
        }
        false
    }
    design.is_some_and(|form| has(&form.controls, &name.lower)) || is_form_member(&name.lower)
}

/// The types that a macro can give variables for controls.
pub fn is_class(name: &str) -> bool {
    matches!(
        name,
        "userform"
            | "control"
            | "controls"
            | "label"
            | "textbox"
            | "combobox"
            | "listbox"
            | "checkbox"
            | "optionbutton"
            | "togglebutton"
            | "commandbutton"
            | "frame"
            | "multipage"
            | "pages"
            | "page"
            | "tabstrip"
            | "tabs"
            | "tab"
            | "scrollbar"
            | "spinbutton"
            | "image"
            | "returnboolean"
            | "returninteger"
            | "stdfont"
            | "newfont"
    )
}
