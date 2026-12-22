//! The macros of a presentation. They are kept as they are and never run.

use super::deck::Deck;

pub(super) const MACROS_PART: &str = "ppt/vbaProject.bin";
pub(super) const MACROS_TYPE: &str = "application/vnd.ms-office.vbaProject";
pub(super) const MACROS_LINK: &str =
    "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
/// How a button names the macro that it runs.
const RUNS_MACRO: &str = "ppaction://macro";

impl Deck {
    pub fn has_macros(&self) -> bool {
        self.package.has(MACROS_PART) || self.package.related(&self.main, "vbaProject").is_some()
    }

    /// Takes the macros out, and makes buttons that ran one do nothing, so that the deck can be
    /// saved as a .pptx.
    pub fn drop_macros(&mut self) -> Result<(), String> {
        if !self.has_macros() {
            return Ok(());
        }
        let main = self.main.clone();
        let mut gone = vec![MACROS_PART.to_owned()];
        for rel in self.package.rels(&main) {
            if rel.is("vbaProject") {
                self.package.unrelate(&main, &rel.id)?;
                gone.push(rel.target);
            }
        }
        for part in gone {
            // Signatures belong to the project.
            for rel in self.package.rels(&part) {
                self.package.delete(&rel.target)?;
            }
            self.package.delete(&part)?;
        }
        for part in self.package.part_names() {
            let is_drawn = part.starts_with("ppt/slide") && part.ends_with(".xml");
            if !is_drawn || !has_macro_button(&self.package.xml(&part)?.root) {
                continue;
            }
            self.package.edit(&part)?.root.walk_mut(&mut |e| {
                if e.attr("action").is_some_and(|a| a.starts_with(RUNS_MACRO)) {
                    e.set("action", "ppaction://noaction");
                }
            });
        }
        let kind = self.package.content_type(&main).unwrap_or_default();
        let plain = ["slideshow", "template"]
            .into_iter()
            .find(|k| kind.contains(k));
        let plain = plain.unwrap_or("presentation");
        self.package.set_content_type(
            &main,
            &format!(
                "application/vnd.openxmlformats-officedocument.presentationml.{plain}.main+xml"
            ),
        )
    }

    /// Marks a deck that came from an old file as the kind that `name` ends with. Its macros stay
    /// behind when files of that kind have none.
    pub fn fit_file_kind(&mut self, name: &str) -> Result<(), String> {
        let extension = name.rsplit('.').next().unwrap_or_default();
        if extension.to_lowercase().ends_with('x') {
            self.drop_macros()?;
        }
        self.set_file_kind(name)
    }
}

fn has_macro_button(root: &super::xml::Element) -> bool {
    let mut found = false;
    root.walk(&mut |e| {
        found |= e.attr("action").is_some_and(|a| a.starts_with(RUNS_MACRO));
    });
    found
}
