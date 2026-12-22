//! Finds, adds, and changes styles and list definitions.

use crate::docs::look::Look;
use crate::docs::styles::StyleKind;
use crate::docs::xml::{NodeId, escape};

use super::format::{self, PARA, STYLE};
use super::spec::{ParaFormat, TextFormat};
use super::{Editor, MAIN_NS};

/// A list of the document: `w:num` ids by kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbers {
    Bullets,
    /// A list that starts at this number.
    From(i64),
}

const BULLETS: &str = "CoworkBullets";
const NUMBERS: &str = "CoworkNumbers";

fn squash(name: &str) -> String {
    name.to_lowercase().replace([' ', '-', '_'], "")
}

impl Editor {
    /// The part of this kind, created when the document has none.
    pub(super) fn ensure_part(
        &mut self,
        kind: &str,
        name: &str,
        content_type: &str,
        text: &str,
    ) -> Result<String, String> {
        if let Some(part) = self.docx.related(kind) {
            return Ok(part);
        }
        let name = if self.docx.package.has(name) {
            let stem = name.trim_end_matches(".xml");
            self.docx.package.free_name(stem)
        } else {
            name.to_owned()
        };
        self.docx.package.add_part(&name, content_type, text)?;
        let main = self.docx.main.clone();
        self.docx.package.relate(&main, kind, &name, false)?;
        self.docx.load(&name)?;
        Ok(name)
    }

    pub(super) fn styles_part(&mut self) -> Result<String, String> {
        self.ensure_part(
            "styles",
            "word/styles.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles {MAIN_NS}/>"#
            ),
        )
    }

    /// The id of a style. A well-known style that the document lacks is added.
    pub(super) fn style_id(&mut self, name: &str, kind: StyleKind) -> Result<String, String> {
        if let Some(style) = self.docx.formats.styles.find(name, kind) {
            return Ok(style.id.clone());
        }
        let look = Look::of_theme(&self.docx.formats.theme);
        let wanted = match kind {
            StyleKind::Paragraph => r#"w:type="paragraph""#,
            StyleKind::Character => r#"w:type="character""#,
            StyleKind::Table => r#"w:type="table""#,
            StyleKind::List => "",
        };
        let new = look.style(&squash(name)).filter(|s| s.contains(wanted));
        let Some(new) = new else {
            let mut known: Vec<&str> = self
                .docx
                .formats
                .styles
                .list
                .iter()
                .filter(|s| s.kind == kind)
                .map(|s| s.name.as_str())
                .collect();
            known.sort_unstable();
            known.truncate(60);
            return Err(format!(
                "There is no style named \"{name}\". Add it with define_style, or use one of: {}.",
                known.join(", ")
            ));
        };
        let part = self.styles_part()?;
        let normal = self.docx.formats.styles.normal.clone();
        let xml = self.docx.xml_mut(&part);
        let node = xml.fragment(&new)?;
        let mut id = xml.attr(node, "styleId").unwrap_or_default().into_owned();
        // The id can belong to a style of another kind or name.
        if self.docx.formats.styles.get(&id).is_some() {
            id = format!("{id}Cowork");
        }
        let xml = self.docx.xml_mut(&part);
        xml.set_attr(node, "w:styleId", &id);
        for tag in ["basedOn", "next"] {
            let Some(link) = xml.child(node, tag) else {
                continue;
            };
            match &normal {
                Some(normal) => xml.set_attr(link, "w:val", normal),
                None => xml.detach(link),
            }
        }
        let root = xml.root();
        xml.append(root, node);
        self.docx.refresh_formats();
        Ok(id)
    }

    /// Adds a style, or changes the one with this name.
    pub(super) fn define_style(
        &mut self,
        name: &str,
        based_on: Option<&str>,
        next: Option<&str>,
        text: &TextFormat,
        paragraph: &ParaFormat,
    ) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() || name.len() > 200 {
            return Err("A style needs a name of at most 200 characters.".into());
        }
        let part = self.styles_part()?;
        let existing = self.docx.formats.styles.find(name, StyleKind::Paragraph);
        let existing = existing.map(|s| s.id.clone());
        let known = Look::of_theme(&self.docx.formats.theme).style(&squash(name));
        let id = match existing {
            Some(id) => id,
            None if known
                .as_deref()
                .is_some_and(|s| s.contains(r#"w:type="paragraph""#)) =>
            {
                self.style_id(name, StyleKind::Paragraph)?
            }
            None => {
                let stem: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                let stem = if stem.is_empty() {
                    "Style".to_owned()
                } else {
                    stem
                };
                let id = (0..)
                    .map(|n| {
                        if n == 0 {
                            stem.clone()
                        } else {
                            format!("{stem}{n}")
                        }
                    })
                    .find(|id| self.docx.formats.styles.get(id).is_none())
                    .unwrap_or_default();
                let base = self.docx.formats.styles.normal.clone();
                let base = base.map_or_else(String::new, |b| {
                    format!(r#"<w:basedOn w:val="{}"/>"#, escape(&b))
                });
                let xml = self.docx.xml_mut(&part);
                let node = xml.fragment(&format!(
                    r#"<w:style w:type="paragraph" w:customStyle="1" w:styleId="{id}"><w:name w:val="{}"/>{base}<w:qFormat/></w:style>"#,
                    escape(name)
                ))?;
                let root = xml.root();
                xml.append(root, node);
                self.docx.refresh_formats();
                id
            }
        };
        for (tag, other) in [("basedOn", based_on), ("next", next)] {
            let Some(other) = other else {
                continue;
            };
            let other = self.style_id(other, StyleKind::Paragraph)?;
            if tag == "basedOn"
                && self
                    .docx
                    .formats
                    .styles
                    .chain(&other)
                    .iter()
                    .any(|s| s.id == id)
            {
                return Err(format!(
                    "\"{name}\" cannot be based on a style that is based on it."
                ));
            }
            let node = self.style_node(&part, &id)?;
            let xml = self.docx.xml_mut(&part);
            format::put(
                xml,
                node,
                &format!(r#"<w:{tag} w:val="{}"/>"#, escape(&other)),
                STYLE,
            )?;
        }
        let node = self.style_node(&part, &id)?;
        let xml = self.docx.xml_mut(&part);
        if *paragraph != ParaFormat::default() {
            let props = format::ensure(xml, node, "pPr", STYLE)?;
            format::paragraph(xml, props, paragraph)?;
        }
        if *text != TextFormat::default() {
            let props = format::ensure(xml, node, "rPr", STYLE)?;
            format::text(xml, props, text)?;
        }
        self.docx.refresh_formats();
        Ok(id)
    }

    fn style_node(&self, part: &str, id: &str) -> Result<NodeId, String> {
        let xml = self.docx.xml(part);
        xml.all(xml.root(), "style")
            .find(|s| xml.attr(*s, "styleId").as_deref() == Some(id))
            .ok_or_else(|| format!("The style \"{id}\" is missing."))
    }

    pub(super) fn numbering_part(&mut self) -> Result<String, String> {
        self.ensure_part(
            "numbering",
            "word/numbering.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:numbering {MAIN_NS}/>"#
            ),
        )
    }

    /// The number of a list to put paragraphs in. Bullets share one; numbered lists each get
    /// their own so that they count on their own.
    pub(super) fn list(&mut self, kind: Numbers) -> Result<i64, String> {
        let id = self.add_list(kind)?;
        self.docx.refresh_formats();
        Ok(id)
    }

    /// [`Editor::list`] for several lists: the formats are not read again.
    pub(super) fn add_list(&mut self, kind: Numbers) -> Result<i64, String> {
        let part = self.numbering_part()?;
        let name = match kind {
            Numbers::Bullets => BULLETS,
            Numbers::From(_) => NUMBERS,
        };
        let xml = self.docx.xml(&part);
        let root = xml.root();
        let number = |node, attr: &str| xml.attr(node, attr).and_then(|v| v.parse::<i64>().ok());
        let top = |tag: &str, attr: &str| {
            xml.all(root, tag)
                .filter_map(|n| number(n, attr))
                .max()
                .unwrap_or(0)
        };
        let (next_abstract, next_num) = (
            top("abstractNum", "abstractNumId") + 1,
            top("num", "numId") + 1,
        );
        let own = xml
            .all(root, "abstractNum")
            .find(|n| xml.val(*n, "name").as_deref() == Some(name))
            .and_then(|n| number(n, "abstractNumId"));
        if kind == Numbers::Bullets
            && let Some(own) = own
            && let Some(num) = xml
                .all(root, "num")
                .find(|n| xml.val(*n, "abstractNumId").as_deref() == Some(&own.to_string()))
            && let Some(id) = number(num, "numId")
        {
            return Ok(id);
        }
        let xml = self.docx.xml_mut(&part);
        let definition = match own {
            Some(own) => own,
            None => {
                let node = xml.fragment(&abstract_num(next_abstract, name, kind))?;
                self.put_definition(&part, node);
                next_abstract
            }
        };
        let start = match kind {
            Numbers::From(start) => format!(
                r#"<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{}"/></w:lvlOverride>"#,
                start.clamp(0, 32_767)
            ),
            Numbers::Bullets => String::new(),
        };
        let xml = self.docx.xml_mut(&part);
        let node = xml.fragment(&format!(
            r#"<w:num w:numId="{next_num}"><w:abstractNumId w:val="{definition}"/>{start}</w:num>"#
        ))?;
        self.put_list(&part, node);
        Ok(next_num)
    }

    /// Adds a numbered list with the number that each of its first levels starts at. The formats
    /// are not read again.
    pub(super) fn add_list_from(&mut self, starts: &[i64]) -> Result<i64, String> {
        let id = self.add_list(Numbers::From(starts.first().copied().unwrap_or(1)))?;
        if starts.len() < 2 {
            return Ok(id);
        }
        let part = self.numbering_part()?;
        let xml = self.docx.xml_mut(&part);
        let own = id.to_string();
        let list = xml
            .all(xml.root(), "num")
            .find(|n| xml.attr(*n, "numId").as_deref() == Some(&*own))
            .ok_or("The new list is missing.")?;
        for (level, start) in starts.iter().enumerate().skip(1) {
            let node = xml.fragment(&format!(
                r#"<w:lvlOverride w:ilvl="{level}"><w:startOverride w:val="{start}"/></w:lvlOverride>"#
            ))?;
            xml.append(list, node);
        }
        Ok(id)
    }

    /// Adds a list definition. They come before the lists that use them.
    pub(super) fn put_definition(&mut self, part: &str, node: NodeId) {
        let xml = self.docx.xml_mut(part);
        let root = xml.root();
        let first = xml
            .elements(root)
            .find(|n| matches!(xml.tag(*n), "num" | "numIdMacAtCleanup"));
        match first {
            Some(first) => xml.insert_before(first, node),
            None => xml.append(root, node),
        }
    }

    /// Adds a list after the others.
    pub(super) fn put_list(&mut self, part: &str, node: NodeId) {
        let xml = self.docx.xml_mut(part);
        let root = xml.root();
        let after = xml
            .all(root, "num")
            .last()
            .or_else(|| xml.all(root, "abstractNum").last());
        match after {
            Some(after) => xml.insert_after(after, node),
            None => xml.append(root, node),
        }
    }

    /// Moves a list item to another level of its list.
    pub(super) fn set_level(
        &mut self,
        part: &str,
        para: NodeId,
        id: i64,
        level: usize,
    ) -> Result<(), String> {
        const ORDER: &[&str] = &["ilvl", "numId"];
        let xml = self.docx.xml_mut(part);
        let ppr = xml.ensure_first(para, "pPr")?;
        // The list level sets the indent.
        xml.remove_all(ppr, "ind");
        let number = format::ensure(xml, ppr, "numPr", PARA)?;
        format::put(xml, number, &format!(r#"<w:ilvl w:val="{level}"/>"#), ORDER)?;
        format::put(xml, number, &format!(r#"<w:numId w:val="{id}"/>"#), ORDER)
    }

    /// Puts a paragraph in a list, or takes it out of one.
    pub(super) fn set_number(
        &mut self,
        part: &str,
        para: NodeId,
        list: Option<(i64, usize)>,
    ) -> Result<(), String> {
        let style = self.style_id("List Paragraph", StyleKind::Paragraph);
        let at = super::At {
            part: part.to_owned(),
            node: para,
        };
        let current = self.para(&at).props;
        let is_plain = current.style.is_none() || current.style == self.docx.formats.styles.normal;
        let in_style = current.style.as_deref().is_some_and(|s| {
            self.docx
                .formats
                .styles
                .chain(s)
                .iter()
                .any(|s| s.para.num_id.is_some())
        });
        let normal = self.docx.formats.styles.normal.clone();
        let xml = self.docx.xml_mut(part);
        let ppr = xml.ensure_first(para, "pPr")?;
        // The list level sets the indent.
        xml.remove_all(ppr, "ind");
        match list {
            Some((id, level)) => {
                if is_plain && let Ok(style) = style {
                    format::put(
                        xml,
                        ppr,
                        &format!(r#"<w:pStyle w:val="{}"/>"#, escape(&style)),
                        PARA,
                    )?;
                }
                format::put(
                    xml,
                    ppr,
                    &format!(
                        r#"<w:numPr><w:ilvl w:val="{}"/><w:numId w:val="{id}"/></w:numPr>"#,
                        level.min(8)
                    ),
                    PARA,
                )
            }
            None => {
                xml.remove_all(ppr, "numPr");
                if current.style.is_some() && current.style == style.ok() {
                    match normal {
                        Some(normal) => format::put(
                            xml,
                            ppr,
                            &format!(r#"<w:pStyle w:val="{}"/>"#, escape(&normal)),
                            PARA,
                        )?,
                        None => xml.remove_all(ppr, "pStyle"),
                    }
                }
                if in_style {
                    format::put(xml, ppr, r#"<w:numPr><w:numId w:val="0"/></w:numPr>"#, PARA)?;
                }
                Ok(())
            }
        }
    }

    /// Turns on a setting such as `evenAndOddHeaders`.
    pub(super) fn turn_on(&mut self, setting: &str) -> Result<(), String> {
        let part = self.ensure_part(
            "settings",
            "word/settings.xml",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
            &format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:settings {MAIN_NS}/>"#
            ),
        )?;
        let xml = self.docx.xml_mut(&part);
        let root = xml.root();
        format::put(xml, root, &format!("<w:{setting}/>"), format::SETTINGS)?;
        self.docx.refresh_formats();
        Ok(())
    }

    /// Sets a paragraph's style.
    pub(super) fn set_style(&mut self, part: &str, para: NodeId, name: &str) -> Result<(), String> {
        let id = self.style_id(name, StyleKind::Paragraph)?;
        let xml = self.docx.xml_mut(part);
        let ppr = xml.ensure_first(para, "pPr")?;
        format::put(
            xml,
            ppr,
            &format!(r#"<w:pStyle w:val="{}"/>"#, escape(&id)),
            PARA,
        )
    }
}

fn abstract_num(id: i64, name: &str, kind: Numbers) -> String {
    let levels: String = (0..9)
        .map(|level| {
            let (format, text) = match kind {
                Numbers::Bullets => ("bullet", ["\u{2022}", "\u{25e6}", "\u{25aa}"][level % 3].to_owned()),
                Numbers::From(_) => (
                    ["decimal", "lowerLetter", "lowerRoman"][level % 3],
                    format!("%{}.", level + 1),
                ),
            };
            format!(
                r#"<w:lvl w:ilvl="{level}"><w:start w:val="1"/><w:numFmt w:val="{format}"/><w:lvlText w:val="{text}"/><w:lvlJc w:val="left"/><w:pPr><w:ind w:left="{}" w:hanging="360"/></w:pPr></w:lvl>"#,
                540 + 360 * level
            )
        })
        .collect();
    format!(
        r#"<w:abstractNum w:abstractNumId="{id}"><w:multiLevelType w:val="hybridMultilevel"/><w:name w:val="{name}"/>{levels}</w:abstractNum>"#
    )
}
