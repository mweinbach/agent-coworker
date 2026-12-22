//! What a running macro needs from the app or tool that started it.

use super::forms::{Action, FormView};

/// A message with buttons, as MsgBox shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: String,
    pub text: String,
    pub icon: MessageIcon,
    pub buttons: Vec<Button>,
    /// The place of the button that Return presses.
    pub default: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageIcon {
    None,
    Error,
    Question,
    Warning,
    Information,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Ok = 1,
    Cancel = 2,
    Abort = 3,
    Retry = 4,
    Ignore = 5,
    Yes = 6,
    No = 7,
}

impl Button {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Cancel => "Cancel",
            Self::Abort => "Abort",
            Self::Retry => "Retry",
            Self::Ignore => "Ignore",
            Self::Yes => "Yes",
            Self::No => "No",
        }
    }
}

/// A question that is answered with text, as InputBox shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub default: String,
}

/// Answers the questions of a macro. The calls wait for the answer.
pub trait Host {
    /// The button that was pressed. Nothing stops the macro.
    fn show_message(&mut self, message: Message) -> Option<Button>;
    /// The text that was typed, or nothing when the question was canceled.
    fn ask(&mut self, question: Question) -> Option<String>;
    /// A line of Debug.Print.
    fn print(&mut self, line: &str);
    /// Whether the person wants the macro to stop.
    fn is_stopped(&self) -> bool;
    /// Whether forms can be shown and answered.
    fn has_forms(&self) -> bool {
        false
    }
    /// Whether a person is there, who can stop what takes too long.
    fn has_person(&self) -> bool {
        false
    }
    /// Shows the open forms as they are now. Code knows about the actions up to the number
    /// `seen`.
    fn show_forms(&mut self, _forms: &[FormView], _seen: u64) {}
    /// What the person did next in a form. It waits for that, or gives nothing when nothing is
    /// there yet. Nothing after waiting means that nobody can answer.
    fn next_action(&mut self, _waits: bool) -> Option<Action> {
        None
    }
}
