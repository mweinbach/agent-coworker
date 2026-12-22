//! What did not come along into the new format, said once each.

use std::cell::RefCell;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Remark {
    DamagedMacros,
    SignedMacros,
    LostMacro,
    Controls,
    LinkedMovies,
    LinkedSounds,
    LinkedObjects,
    Programs,
    BrokenPictures,
    WordArt,
    SomeAnimations,
    LostTables,
}

impl Remark {
    fn text(self) -> &'static str {
        match self {
            Self::DamagedMacros => {
                "The macros are damaged and are left out. Buttons that ran one do nothing."
            }
            Self::SignedMacros => {
                "The macros were signed, and the new file is not. Office may ask before it runs them."
            }
            Self::LostMacro => "Buttons for macros that are not in this file do nothing.",
            Self::Controls => "Form controls became pictures.",
            Self::LinkedMovies => {
                "Movies are stored outside of this file. They play in PowerPoint as long as they stay where they are."
            }
            Self::LinkedSounds => {
                "Some sounds are stored outside of this file. They play in PowerPoint as long as they stay where they are."
            }
            Self::LinkedObjects => {
                "Objects linked to another file became pictures and no longer update."
            }
            Self::Programs => "Buttons that started another program do nothing.",
            Self::BrokenPictures => "Some pictures are damaged and could not be read.",
            Self::WordArt => {
                "WordArt became text. It is drawn straight here and bent in PowerPoint."
            }
            Self::SomeAnimations => "Some animations were too unusual to keep.",
            Self::LostTables => "Some tables are too irregular and became separate shapes.",
        }
    }
}

/// Every remark once.
#[derive(Default)]
pub struct Remarks(RefCell<BTreeSet<Remark>>);

impl Remarks {
    pub fn add(&self, remark: Remark) {
        self.0.borrow_mut().insert(remark);
    }

    pub fn list(&self) -> Vec<String> {
        self.0
            .borrow()
            .iter()
            .map(|r| r.text().to_owned())
            .collect()
    }
}
