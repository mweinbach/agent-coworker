//! The texts and settings of input rules.

use serde::Deserialize;

use crate::sheets::sheet_xml::escape_text;
use crate::sheets::xml::Element;

/// The parts of an input rule that are asked for less often.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckMore {
    /// The title of the message that a chosen cell shows.
    pub title: Option<String>,
    /// What a wrong value is answered with.
    pub error_title: Option<String>,
    pub error: Option<String>,
    pub style: Option<String>,
    pub ignore_blank: Option<bool>,
    pub dropdown: Option<bool>,
    pub show_message: Option<bool>,
}

fn cut(text: &str, limit: usize) -> String {
    let text: String = text.chars().take(limit).collect();
    escape_text(&text).into_owned()
}

impl CheckMore {
    /// Changes a rule that has its usual settings already.
    pub fn apply(&self, item: &mut Element) -> Result<(), String> {
        for (name, text, limit) in [
            ("promptTitle", &self.title, 32),
            ("errorTitle", &self.error_title, 32),
            ("error", &self.error, 255),
        ] {
            if let Some(text) = text.as_deref().filter(|t| !t.is_empty()) {
                item.set_attr(name, &cut(text, limit));
            }
        }
        if self.title.as_deref().is_some_and(|t| !t.is_empty()) {
            item.set_attr("showInputMessage", "1");
        }
        match self.style.as_deref() {
            None | Some("stop") => {}
            Some(style @ ("warning" | "information")) => item.set_attr("errorStyle", style),
            Some(other) => {
                return Err(format!(
                    "\"{other}\" is not a style. Use stop, warning, or information."
                ));
            }
        }
        if self.ignore_blank == Some(false) {
            item.remove_attr("allowBlank");
        }
        // The file says this one the other way around.
        if self.dropdown == Some(false) {
            item.set_attr("showDropDown", "1");
        }
        match self.show_message {
            Some(true) => item.set_attr("showInputMessage", "1"),
            Some(false) => item.remove_attr("showInputMessage"),
            None => {}
        }
        Ok(())
    }
}
