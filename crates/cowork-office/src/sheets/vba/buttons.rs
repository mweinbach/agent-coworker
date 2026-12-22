//! Buttons and shapes on a sheet that run a macro.

use crate::sheets::drawings::{is_shown, read_anchor};
use crate::sheets::model::{MacroButton, Sheet};
use crate::sheets::xml::Element;

const MAX_BUTTONS: usize = 2_000;
const MAX_NAME: usize = 512;

/// Finds them in the drawing of a sheet. Buttons from the form tools are in there as hidden
/// shapes, since the file describes them a second time elsewhere.
pub fn read_buttons(root: &Element, sheet: &mut Sheet) {
    for entry in root.elements() {
        let anchor = if entry.local().ends_with("Anchor") {
            Some(entry)
        } else {
            let choices = entry.elements().flat_map(Element::elements);
            choices.into_iter().find(|e| e.local().ends_with("Anchor"))
        };
        let Some(anchor) = anchor else { continue };
        let mut found = None;
        let mut text = String::new();
        anchor.walk(&mut |e| {
            if found.is_none() {
                found = e.attr("macro").filter(|m| !m.trim().is_empty());
            }
            if e.local() == "p" && !text.is_empty() {
                text.push('\n');
            }
            if e.local() == "t" {
                text.push_str(&e.text());
            }
        });
        let Some(name) = found.as_deref().and_then(clean_name) else {
            continue;
        };
        if sheet.buttons.len() >= MAX_BUTTONS {
            return;
        }
        sheet.buttons.push(MacroButton {
            macro_name: name,
            text: text.trim().chars().take(MAX_NAME).collect(),
            anchor: read_anchor(anchor),
            is_drawing: is_shown(anchor),
        });
    }
}

/// The macro without the number that stands for the workbook itself. Macros of other files, and
/// formulas in place of a macro, are left out.
fn clean_name(name: &str) -> Option<String> {
    let name = name.trim();
    let name = match name.rsplit_once('!') {
        Some(("[0]", name)) => name,
        Some(_) => return None,
        None => name,
    };
    let is_name = name.len() <= MAX_NAME
        && !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
    is_name.then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::xml::Document;

    #[test]
    fn shapes_and_form_buttons_name_their_macro() {
        let place = "<from><col>1</col><colOff>0</colOff><row>2</row><rowOff>0</rowOff></from>\
                     <to><col>3</col><colOff>0</colOff><row>4</row><rowOff>0</rowOff></to>";
        let shape = |name: &str, hidden: &str, text: &str| {
            format!(
                "<twoCellAnchor>{place}<sp macro=\"{name}\"><nvSpPr><cNvPr id=\"2\" name=\"B\"{hidden}/></nvSpPr>\
                 <txBody><p><r><t>{text}</t></r></p></txBody></sp></twoCellAnchor>"
            )
        };
        let xml = format!(
            "<wsDr>{}<AlternateContent><Choice>{}</Choice><Fallback/></AlternateContent>{}{}</wsDr>",
            shape("[0]!Module1.Update", "", "Update"),
            shape("[0]!Clean", " hidden=\"1\"", "Clean up"),
            shape("", "", "Plain"),
            shape("'Other.xlsm'!Run", "", "Other"),
        );
        let doc = Document::parse(&xml).unwrap();
        let mut sheet = Sheet::default();
        read_buttons(&doc.root, &mut sheet);
        let found: Vec<_> = sheet
            .buttons
            .iter()
            .map(|b| (&*b.macro_name, &*b.text, b.is_drawing))
            .collect();
        assert_eq!(
            found,
            [
                ("Module1.Update", "Update", true),
                ("Clean", "Clean up", false)
            ]
        );
        assert_eq!(
            (
                sheet.buttons[0].anchor.from.row,
                sheet.buttons[0].anchor.from.col
            ),
            (2, 1)
        );
    }
}
