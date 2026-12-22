//! The parts of a document and the file they make up.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use crate::zip_guard::MAX_OOXML_TEXT_CHARS;

use super::super::convert::TOO_LONG;
use super::super::package::{self, REL};
use super::super::xml::escape;
use super::lists::{List, ListUse, numbering};
use super::props::{Chars, Para};
use super::story::{Finished, Stamp};

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const WORD: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
const MACRO_DOCUMENT: &str = "application/vnd.ms-word.document.macroEnabled.main+xml";
const MACRO_REL: &str = "http://schemas.microsoft.com/office/2006/relationships";
const NAMESPACES: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" mc:Ignorable="w14""#;
/// All pictures of a document together.
const MAX_MEDIA: usize = 200 * 1024 * 1024;

/// The pictures of a document. The same bytes are kept once.
#[derive(Debug, Default)]
pub struct Media {
    items: Vec<(Vec<u8>, &'static str)>,
    known: HashMap<String, usize>,
    size: usize,
}

/// A name ending for the picture, when it is of a kind that Word shows.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    let is_emf = bytes.get(40..44) == Some(b" EMF");
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'B', b'M', ..] => "bmp",
        [b'I', b'I', b'*', 0, ..] | [b'M', b'M', 0, b'*', ..] => "tiff",
        [1, 0, 0, 0, ..] if is_emf => "emf",
        [0xd7, 0xcd, 0xc6, 0x9a, ..] | [1 | 2, 0, 9, 0, ..] => "wmf",
        _ => return None,
    })
}

impl Media {
    /// Keeps a picture and returns its number, if it is one that can be shown.
    pub fn add(&mut self, bytes: Vec<u8>) -> Option<usize> {
        let kind = picture_kind(&bytes)?;
        let hash = crate::sha256_hex(&bytes);
        if let Some(index) = self.known.get(&hash) {
            return Some(*index);
        }
        if self.size + bytes.len() > MAX_MEDIA {
            return None;
        }
        self.size += bytes.len();
        self.items.push((bytes, kind));
        self.known.insert(hash, self.items.len() - 1);
        Some(self.items.len() - 1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleKind {
    Paragraph,
    Character,
}

#[derive(Debug, Clone)]
pub struct Style {
    pub kind: StyleKind,
    pub id: Arc<str>,
    pub name: String,
    pub based_on: Option<Arc<str>>,
    pub next: Option<Arc<str>>,
    /// The style for paragraphs or text that name none.
    pub is_default: bool,
    pub para: Para,
    pub chars: Chars,
}

/// A footnote or endnote. Notes count from 1 in the order they are listed.
#[derive(Debug, Clone, Default)]
pub struct Note {
    pub text: Finished,
}

/// A comment. Comments count from 0 in the order they are listed.
#[derive(Debug, Clone, Default)]
pub struct Comment {
    pub by: Stamp,
    pub initials: String,
    pub text: Finished,
}

#[derive(Debug, Clone, Default)]
pub struct Properties {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
}

/// The VBA project of a document and what goes with it.
#[derive(Debug, Default)]
pub struct Macros {
    /// The content of `vbaProject.bin`.
    pub project: Vec<u8>,
    /// The names of the macros and the events with code, as a part.
    pub data: String,
    /// Keyboard shortcuts, as a part.
    pub keys: Option<String>,
}

/// Everything a document is made of.
#[derive(Debug, Default)]
pub struct Parts {
    pub body: Finished,
    /// The page setup of the last section.
    pub section: String,
    /// The formatting of text that nothing says more about.
    pub chars: Chars,
    pub styles: Vec<Style>,
    pub lists: Vec<List>,
    pub list_uses: Vec<ListUse>,
    /// Headers (true) and footers.
    pub bands: Vec<(bool, Finished)>,
    pub footnotes: Vec<Note>,
    pub endnotes: Vec<Note>,
    pub comments: Vec<Comment>,
    pub media: Media,
    pub tab_width: Option<i32>,
    pub even_and_odd: bool,
    pub mirror_margins: bool,
    pub track_changes: bool,
    pub gutter_at_top: bool,
    /// Number formats of all footnotes and all endnotes.
    pub note_formats: [Option<&'static str>; 2],
    pub properties: Properties,
    pub macros: Option<Macros>,
}

/// The parts written so far with their content types and relationships.
#[derive(Default)]
struct Files {
    parts: Vec<(String, Vec<u8>)>,
    types: String,
    relationships: String,
    /// Elements that say nothing in this document.
    idle: Vec<&'static str>,
}

impl Files {
    fn part(&mut self, name: &str, content_type: &str, mut text: String) {
        for idle in &self.idle {
            if text.contains(idle) {
                text = text.replace(idle, "");
            }
        }
        let _ = write!(
            self.types,
            r#"<Override PartName="/{name}" ContentType="{content_type}"/>"#
        );
        self.parts.push((name.to_owned(), text.into_bytes()));
    }

    /// Adds a part that the main document names.
    fn related(&mut self, id: &str, kind: &str, file: &str, content: &str, text: String) {
        let _ = write!(
            self.relationships,
            r#"<Relationship Id="{id}" Type="{REL}/{kind}" Target="{file}"/>"#
        );
        self.part(
            &format!("word/{file}"),
            &format!("{WORD}.{content}+xml"),
            text,
        );
    }
}

/// Adds the macros of a document. Their parts are not among those that `Files::related` knows.
fn add_macros(files: &mut Files, macros: Macros) {
    let mut add = |id: &str, kind: &str, name: &str, content: &str, bytes: Vec<u8>| {
        let _ = write!(
            files.relationships,
            r#"<Relationship Id="{id}" Type="{MACRO_REL}/{kind}" Target="{name}"/>"#
        );
        let _ = write!(
            files.types,
            r#"<Override PartName="/word/{name}" ContentType="application/{content}"/>"#
        );
        files.parts.push((format!("word/{name}"), bytes));
    };
    add(
        "rIdMacros",
        "vbaProject",
        "vbaProject.bin",
        "vnd.ms-office.vbaProject",
        macros.project,
    );
    if let Some(keys) = macros.keys {
        add(
            "rIdKeys",
            "keyMapCustomizations",
            "customizations.xml",
            "vnd.ms-word.keyMapCustomizations+xml",
            keys.into_bytes(),
        );
    }
    // This one belongs to the project rather than to the document.
    let link =
        format!(r#"<Relationship Id="rId1" Type="{MACRO_REL}/wordVbaData" Target="vbaData.xml"/>"#);
    files.parts.push((
        "word/_rels/vbaProject.bin.rels".into(),
        relationships(&link).into_bytes(),
    ));
    files.part(
        "word/vbaData.xml",
        "application/vnd.ms-word.vbaData+xml",
        macros.data,
    );
}

fn pictures(used: &BTreeSet<usize>, media: &Media) -> String {
    let items = used.iter().filter_map(|index| {
        let kind = media.items.get(*index)?.1;
        Some(format!(
            r#"<Relationship Id="rIdM{index}" Type="{REL}/image" Target="media/image{index}.{kind}"/>"#
        ))
    });
    items.collect()
}

fn relationships(items: &str) -> String {
    format!(
        r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{items}</Relationships>"#
    )
}

fn notes(tag: &str, notes: &[Note]) -> (String, BTreeSet<usize>) {
    let mut media = BTreeSet::new();
    let mut out = format!(
        r#"{HEAD}<w:{tag}s {NAMESPACES}><w:{tag} w:type="separator" w:id="-1"><w:p><w:r><w:separator/></w:r></w:p></w:{tag}><w:{tag} w:type="continuationSeparator" w:id="0"><w:p><w:r><w:continuationSeparator/></w:r></w:p></w:{tag}>"#
    );
    for (index, note) in notes.iter().enumerate() {
        let _ = write!(
            out,
            r#"<w:{tag} w:id="{}">{}</w:{tag}>"#,
            index + 1,
            note.text.xml
        );
        media.extend(&note.text.media);
    }
    let _ = write!(out, "</w:{tag}s>");
    (out, media)
}

impl Parts {
    /// The document as a .docx file, or as a .docm when it has macros.
    pub fn build(mut self) -> Result<Vec<u8>, String> {
        if self.body.xml.len() > MAX_OOXML_TEXT_CHARS - 10_000 {
            return Err(TOO_LONG.into());
        }
        let mut files = Files::default();
        // Left to right is what counts without a word about it. The readers of Apple take these
        // elements for right to left, whatever their value is, so they are only there when needed.
        if !self.styles.iter().any(|s| s.para.rtl == Some(true)) {
            files.idle.push(r#"<w:bidi w:val="0"/>"#);
        }
        if !self.styles.iter().any(|s| s.chars.rtl == Some(true)) {
            files.idle.push(r#"<w:rtl w:val="0"/>"#);
        }
        let macros = self.macros.take();
        let main_type = match macros {
            Some(_) => MACRO_DOCUMENT.to_owned(),
            None => format!("{WORD}.document.main+xml"),
        };
        files.part(
            "word/document.xml",
            &main_type,
            format!(
                "{HEAD}<w:document {NAMESPACES}><w:body>{}{}</w:body></w:document>",
                self.body.xml, self.section
            ),
        );
        files.related("rIdStyles", "styles", "styles.xml", "styles", self.styles());
        files.related(
            "rIdSettings",
            "settings",
            "settings.xml",
            "settings",
            self.settings(),
        );
        if let Some(text) = numbering(&self.lists, &self.list_uses, NAMESPACES) {
            files.related(
                "rIdNumbering",
                "numbering",
                "numbering.xml",
                "numbering",
                format!("{HEAD}{text}"),
            );
        }
        if let Some(macros) = macros {
            add_macros(&mut files, macros);
        }
        let mut own = Vec::new();
        for (index, (header, band)) in self.bands.iter().enumerate() {
            let (kind, tag) = if *header {
                ("header", "hdr")
            } else {
                ("footer", "ftr")
            };
            let file = format!("{kind}{}.xml", index + 1);
            let text = format!("{HEAD}<w:{tag} {NAMESPACES}>{}</w:{tag}>", band.xml);
            files.related(&format!("rIdB{index}"), kind, &file, kind, text);
            own.push((file, band.media.clone()));
        }
        for (tag, list) in [("footnote", &self.footnotes), ("endnote", &self.endnotes)] {
            if !list.is_empty() {
                let (text, media) = notes(tag, list);
                let (kind, file) = (format!("{tag}s"), format!("{tag}s.xml"));
                files.related(&format!("rId{tag}s"), &kind, &file, &kind, text);
                own.push((file, media));
            }
        }
        if !self.comments.is_empty() {
            let (text, media) = self.comments();
            files.related("rIdComments", "comments", "comments.xml", "comments", text);
            own.push(("comments.xml".into(), media));
        }
        for (file, media) in own.iter().filter(|(_, media)| !media.is_empty()) {
            let text = relationships(&pictures(media, &self.media));
            let name = format!("word/_rels/{file}.rels");
            files.parts.push((name, text.into_bytes()));
        }
        let main = format!(
            "{}{}",
            files.relationships,
            pictures(&self.body.media, &self.media)
        );
        files.parts.push((
            "word/_rels/document.xml.rels".into(),
            relationships(&main).into_bytes(),
        ));
        files.part(
            "docProps/core.xml",
            "application/vnd.openxmlformats-package.core-properties+xml",
            self.properties.xml(),
        );
        files.parts.push((
            "_rels/.rels".into(),
            relationships(&format!(
                r#"<Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#
            ))
            .into_bytes(),
        ));
        let kinds: BTreeSet<&str> = self.media.items.iter().map(|i| i.1).collect();
        for kind in kinds {
            let kind_name = match kind {
                "emf" | "wmf" => format!("x-{kind}"),
                kind => kind.to_owned(),
            };
            let _ = write!(
                files.types,
                r#"<Default Extension="{kind}" ContentType="image/{kind_name}"/>"#
            );
        }
        let types = format!(
            r#"{HEAD}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>{}</Types>"#,
            files.types
        );
        let mut parts: Vec<(&str, &[u8])> = vec![("[Content_Types].xml", types.as_bytes())];
        parts.extend(files.parts.iter().map(|(n, b)| (n.as_str(), &b[..])));
        let names: Vec<String> = (0..self.media.items.len())
            .map(|i| format!("word/media/image{i}.{}", self.media.items[i].1))
            .collect();
        for (name, (bytes, _)) in names.iter().zip(&self.media.items) {
            parts.push((name, bytes));
        }
        package::build(&parts)
    }

    fn styles(&self) -> String {
        let mut out = format!(
            "{HEAD}<w:styles {NAMESPACES}><w:docDefaults><w:rPrDefault><w:rPr>{}</w:rPr></w:rPrDefault><w:pPrDefault/></w:docDefaults>",
            self.chars.xml()
        );
        for style in &self.styles {
            let kind = match style.kind {
                StyleKind::Paragraph => "paragraph",
                StyleKind::Character => "character",
            };
            let _ = write!(out, r#"<w:style w:type="{kind}""#);
            if style.is_default {
                out.push_str(r#" w:default="1""#);
            }
            let _ = write!(
                out,
                r#" w:styleId="{}"><w:name w:val="{}"/>"#,
                escape(&style.id),
                escape(&style.name)
            );
            for (tag, other) in [("basedOn", &style.based_on), ("next", &style.next)] {
                if let Some(other) = other {
                    let _ = write!(out, r#"<w:{tag} w:val="{}"/>"#, escape(other));
                }
            }
            out.push_str("<w:qFormat/>");
            if style.kind == StyleKind::Paragraph {
                let _ = write!(out, "<w:pPr>{}</w:pPr>", style.para.xml());
            }
            let _ = write!(out, "<w:rPr>{}</w:rPr></w:style>", style.chars.xml());
        }
        // Word expects a table style for tables that name none.
        out.push_str(r#"<w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:tblPr><w:tblInd w:w="0" w:type="dxa"/><w:tblCellMar><w:top w:w="0" w:type="dxa"/><w:left w:w="108" w:type="dxa"/><w:bottom w:w="0" w:type="dxa"/><w:right w:w="108" w:type="dxa"/></w:tblCellMar></w:tblPr></w:style></w:styles>"#);
        out
    }

    fn settings(&self) -> String {
        let mut out = format!("{HEAD}<w:settings {NAMESPACES}>");
        for (tag, on) in [
            ("mirrorMargins", self.mirror_margins),
            ("gutterAtTop", self.gutter_at_top),
            ("trackRevisions", self.track_changes),
        ] {
            if on {
                let _ = write!(out, "<w:{tag}/>");
            }
        }
        let tab = self.tab_width.filter(|t| (1..=31_680).contains(t));
        let _ = write!(out, r#"<w:defaultTabStop w:val="{}"/>"#, tab.unwrap_or(720));
        if self.even_and_odd {
            out.push_str("<w:evenAndOddHeaders/>");
        }
        out.push_str(r#"<w:characterSpacingControl w:val="doNotCompress"/>"#);
        for (tag, format, used) in [
            ("footnote", self.note_formats[0], !self.footnotes.is_empty()),
            ("endnote", self.note_formats[1], !self.endnotes.is_empty()),
        ] {
            if used {
                let _ = write!(out, "<w:{tag}Pr>");
                if let Some(format) = format {
                    let _ = write!(out, r#"<w:numFmt w:val="{format}"/>"#);
                }
                let _ = write!(
                    out,
                    r#"<w:{tag} w:id="-1"/><w:{tag} w:id="0"/></w:{tag}Pr>"#
                );
            }
        }
        out.push_str(r#"<w:compat><w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/></w:compat></w:settings>"#);
        out
    }

    fn comments(&self) -> (String, BTreeSet<usize>) {
        let mut media = BTreeSet::new();
        let mut out = format!("{HEAD}<w:comments {NAMESPACES}>");
        for (index, comment) in self.comments.iter().enumerate() {
            let _ = write!(
                out,
                r#"<w:comment w:id="{index}" w:author="{}" w:initials="{}""#,
                escape(&comment.by.author),
                escape(&comment.initials)
            );
            if let Some(date) = &comment.by.date {
                let _ = write!(out, r#" w:date="{}""#, escape(date));
            }
            let _ = write!(out, ">{}</w:comment>", comment.text.xml);
            media.extend(&comment.text.media);
        }
        out.push_str("</w:comments>");
        (out, media)
    }
}

impl Properties {
    fn xml(&self) -> String {
        let mut out = format!(
            r#"{HEAD}<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/">"#
        );
        for (tag, value) in [
            ("dc:title", &self.title),
            ("dc:creator", &self.author),
            ("dc:subject", &self.subject),
            ("cp:keywords", &self.keywords),
        ] {
            if !value.is_empty() {
                let _ = write!(out, "<{tag}>{}</{tag}>", escape(value));
            }
        }
        out.push_str("</cp:coreProperties>");
        out
    }
}
