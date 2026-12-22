//! The animations of a slide.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::objects::{Object, REFERENCE};
use super::record::Record;
use super::remarks::Remark;
use super::shape::{Drawing, Shape};
use super::sheet::{Role, Sheet};
use super::{effects, extension, timeline};

/// A paragraph's place in the text, without the mark at its end, and its level.
pub type Paragraph = (Range<usize>, usize);

/// The shapes of a slide, for the animations that move them.
pub struct Cast<'s, 'b, 'a> {
    pub sheet: &'s Sheet<'b, 'a>,
    pub shapes: Vec<&'s Shape<'a>>,
    by_id: HashMap<u32, &'s Shape<'a>>,
    texts: RefCell<HashMap<u32, Rc<[Paragraph]>>>,
    is_whole: Cell<bool>,
}

impl<'s, 'b, 'a> Cast<'s, 'b, 'a> {
    fn new(sheet: &'s Sheet<'b, 'a>, drawing: &'s Drawing<'a>) -> Self {
        let mut shapes = Vec::new();
        drawing.each(&mut |shape| shapes.push(shape));
        Self {
            sheet,
            by_id: shapes.iter().map(|s| (s.id, *s)).collect(),
            shapes,
            texts: RefCell::default(),
            is_whole: Cell::new(true),
        }
    }

    /// Remembers that a part of the animations is left out.
    pub fn lose(&self) {
        self.is_whole.set(false);
    }

    /// The paragraphs of a shape.
    pub fn paragraphs(&self, id: u32) -> Rc<[Paragraph]> {
        if let Some(known) = self.texts.borrow().get(&id) {
            return known.clone();
        }
        let body = self.by_id.get(&id).and_then(|s| self.sheet.body(s));
        let found: Rc<[Paragraph]> = body.map(|b| b.paragraphs()).unwrap_or_default().into();
        self.texts.borrow_mut().insert(id, found.clone());
        found
    }

    /// Whether a shape is an ordinary one with text. Only those have a list of builds.
    pub fn has_text(&self, id: u32) -> bool {
        let shape = self.by_id.get(&id);
        shape.is_some_and(|s| s.text.is_some() && s.client_child(REFERENCE).is_none())
    }

    /// The element that plays the sound or movie of a shape.
    pub fn player(&self, id: u32) -> Option<&'static str> {
        let number = self.by_id.get(&id)?.client_child(REFERENCE)?.u32(0)?;
        match self.sheet.book.objects.get(&number)? {
            Object::Sound(_) | Object::SoundFile(_) => Some("audio"),
            Object::Movie(_) => Some("video"),
            _ => None,
        }
    }
}

/// The `p:timing` element of a slide, or nothing when nothing moves.
pub fn timing<'a>(sheet: &Sheet<'_, 'a>, drawing: &Drawing<'a>, slide: Record<'a>) -> String {
    let cast = Cast::new(sheet, drawing);
    let tag = extension(slide, "___PPT10");
    let made = match tag.and_then(|t| Some((t, t.child(timeline::TIME_NODE)?))) {
        Some((tag, root)) => timeline::to_xml(&cast, tag, root),
        None if sheet.role == Role::Slide => effects::to_xml(&cast),
        // Older files say on each slide that a shape follows its master, which is not kept.
        None => None,
    };
    if !cast.is_whole.get() {
        sheet.book.remarks.add(Remark::SomeAnimations);
    }
    made.unwrap_or_default()
}
