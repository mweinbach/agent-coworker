//! The zip file of an .xlsx, with changes kept apart until it is saved.

use std::collections::{BTreeMap, HashSet};
use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::packed::Packed;
use super::xml::{Document, Element};
use crate::zip_guard::{
    BoundedZipArchive, MAX_OOXML_COMPRESSED_BYTES, cell_bytes, into_utf8, max_workbook_part_bytes,
    open_workbook_zip, read_zip_bytes, relationship_part_path, resolve_relationship_target,
};

pub const RELATIONSHIPS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PACKAGE_RELATIONSHIPS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const CONTENT_TYPES: &str = "[Content_Types].xml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    pub id: String,
    /// The last word of the type, such as `worksheet`.
    pub kind: String,
    /// The type as it is written, which starts with a web address.
    pub full_kind: String,
    /// A part of the package, or an address outside it.
    pub target: String,
    pub external: bool,
}

/// A connection of a new part that keeps its id, because the part names it.
pub struct NewLink {
    pub id: String,
    pub kind: String,
    pub target: String,
    pub external: bool,
}

/// The characters of UTF-16 text, when the bytes start with its byte order mark.
pub fn utf16_units(bytes: &[u8]) -> Option<Vec<u16>> {
    let (mark, rest) = bytes.split_first_chunk::<2>()?;
    let read = match mark {
        [0xFF, 0xFE] => u16::from_le_bytes,
        [0xFE, 0xFF] => u16::from_be_bytes,
        _ => return None,
    };
    Some(rest.as_chunks().0.iter().map(|c| read(*c)).collect())
}

/// A character of the Windows code page for Western Europe, 1252, which old text files and the
/// functions CHAR and CODE use.
pub fn from_windows(code: u8) -> char {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    match code {
        0x80..=0x9F => HIGH[usize::from(code - 0x80)],
        _ => char::from(code),
    }
}

pub fn to_windows(c: char) -> Option<u8> {
    match u8::try_from(c) {
        Ok(code) if from_windows(code) == c => Some(code),
        _ => (0x80..=0x9F).find(|&code| from_windows(code) == c),
    }
}

enum Content {
    Bytes(Vec<u8>),
    Packed(Packed),
}

impl Content {
    fn len(&self) -> usize {
        match self {
            Self::Bytes(bytes) => bytes.len(),
            Self::Packed(packed) => packed.len(),
        }
    }
}

pub struct Package<'a> {
    source: &'a [u8],
    archive: Option<BoundedZipArchive<'a>>,
    /// New content of parts, or none for parts that are gone.
    changed: BTreeMap<String, Option<Content>>,
}

impl<'a> Package<'a> {
    pub fn open(bytes: &'a [u8]) -> Result<Self, String> {
        Ok(Self {
            source: bytes,
            archive: Some(open_workbook_zip(bytes)?),
            changed: BTreeMap::new(),
        })
    }

    pub fn empty() -> Self {
        Self {
            source: &[],
            archive: None,
            changed: BTreeMap::new(),
        }
    }

    /// Announces the work of reading all cells, each part of which is unpacked and then parsed.
    pub fn expect_cells(&mut self) {
        if let Some(archive) = &mut self.archive
            && crate::progress::current().is_some()
        {
            crate::progress::expect(2 * cell_bytes(archive));
        }
    }

    pub fn contains(&self, part: &str) -> bool {
        match self.changed.get(part) {
            Some(content) => content.is_some(),
            None => self.archive.as_ref().is_some_and(|a| a.contains_part(part)),
        }
    }

    pub fn part_names(&self) -> Vec<String> {
        let stored = self.archive.as_ref().map_or(&[][..], |a| a.part_names());
        let mut names: Vec<String> = stored
            .iter()
            .filter(|n| self.contains(n))
            .cloned()
            .collect();
        let known: HashSet<&String> = stored.iter().collect();
        let added = self
            .changed
            .iter()
            .filter(|(n, c)| c.is_some() && !known.contains(n));
        names.extend(added.map(|(n, _)| n.clone()));
        names
    }

    pub fn bytes(&mut self, part: &str) -> Result<Option<Vec<u8>>, String> {
        if let Some(content) = self.changed.get(part) {
            return Ok(content.as_ref().map(|content| match content {
                Content::Bytes(bytes) => bytes.clone(),
                Content::Packed(packed) => packed.unpack(),
            }));
        }
        match &mut self.archive {
            Some(archive) if archive.contains_part(part) => read_zip_bytes(archive, part).map(Some),
            _ => Ok(None),
        }
    }

    pub fn text(&mut self, part: &str) -> Result<Option<String>, String> {
        let Some(bytes) = self.bytes(part)? else {
            return Ok(None);
        };
        // A few programs write UTF-16, which starts with a byte order mark.
        match utf16_units(&bytes) {
            Some(units) => String::from_utf16(&units)
                .map(Some)
                .map_err(|_| format!("{part} is not valid text.")),
            None => into_utf8(bytes).map(Some),
        }
    }

    pub fn document(&mut self, part: &str) -> Result<Option<Document>, String> {
        let Some(text) = self.text(part)? else {
            return Ok(None);
        };
        Document::parse(&text)
            .map(Some)
            .map_err(|e| format!("{part} cannot be read. {e}"))
    }

    pub fn set(&mut self, part: &str, content: impl Into<Vec<u8>>) {
        let content = Content::Bytes(content.into());
        self.changed.insert(part.to_owned(), Some(content));
    }

    /// Sets a part that is compressed already.
    pub fn set_packed(&mut self, part: &str, content: Packed) {
        let content = Content::Packed(content);
        self.changed.insert(part.to_owned(), Some(content));
    }

    pub fn remove(&mut self, part: &str) {
        self.changed.insert(part.to_owned(), None);
        let relationships = relationship_part_path(part);
        if self.contains(&relationships) {
            self.changed.insert(relationships, None);
        }
        let _ = self.edit_content_types(|types| {
            let name = format!("/{part}");
            types.retain_elements(|e| {
                e.local() != "Override"
                    || e.attr("PartName")
                        .is_none_or(|n| !n.eq_ignore_ascii_case(&name))
            });
        });
    }

    pub fn relationships(&mut self, owner: &str) -> Result<Vec<Relationship>, String> {
        let Some(doc) = self.document(&relationship_part_path(owner))? else {
            return Ok(Vec::new());
        };
        let read = |e: &Element| {
            let external = e.attr("TargetMode").as_deref() == Some("External");
            let target = e.attr("Target")?;
            Some(Relationship {
                id: e.attr("Id")?,
                kind: e.attr("Type")?.rsplit('/').next()?.to_owned(),
                full_kind: e.attr("Type")?,
                target: if external {
                    target
                } else {
                    resolve_relationship_target(owner, &target)
                },
                external,
            })
        };
        Ok(doc.root.all("Relationship").filter_map(read).collect())
    }

    /// Writes the connections of a new part.
    pub fn set_relationships(&mut self, owner: &str, links: &[NewLink]) {
        let mut root = Element::new("Relationships").with("xmlns", PACKAGE_RELATIONSHIPS);
        for link in links {
            let mut e = Element::new("Relationship")
                .with("Id", &link.id)
                .with("Type", &link.kind);
            if link.external {
                e.set_attr("Target", &link.target);
                e.set_attr("TargetMode", "External");
            } else {
                e.set_attr("Target", &format!("/{}", link.target));
            }
            root.push(e);
        }
        let part = relationship_part_path(owner);
        self.set(&part, Document::new(root).to_xml());
    }

    /// Connects a copy of a part to what the original is connected to. `new` has the parts, by the
    /// id of their connection, that the copy has for itself.
    pub fn copy_relationships(
        &mut self,
        from: &str,
        to: &str,
        new: &std::collections::HashMap<String, String>,
    ) -> Result<(), String> {
        let Some(mut doc) = self.document(&relationship_part_path(from))? else {
            return Ok(());
        };
        for link in doc.root.elements_mut() {
            let target = link.attr("Target").unwrap_or_default();
            let is_outside = link.attr("TargetMode").as_deref() == Some("External");
            // A place in the workbook is not a part.
            if is_outside || target.starts_with('#') {
                continue;
            }
            let own = link.attr("Id").and_then(|id| new.get(&id));
            let part = match own {
                Some(part) => part.clone(),
                None => resolve_relationship_target(from, &target),
            };
            link.set_attr("Target", &format!("/{part}"));
        }
        self.set(&relationship_part_path(to), doc.to_xml());
        Ok(())
    }

    fn add_link(
        &mut self,
        owner: &str,
        kind: &str,
        target: &str,
        external: bool,
    ) -> Result<String, String> {
        let part = relationship_part_path(owner);
        let mut doc = match self.document(&part)? {
            Some(doc) => doc,
            None => {
                Document::new(Element::new("Relationships").with("xmlns", PACKAGE_RELATIONSHIPS))
            }
        };
        let used: HashSet<String> = doc.root.elements().filter_map(|e| e.attr("Id")).collect();
        let id = (1..)
            .map(|n| format!("rId{n}"))
            .find(|id| !used.contains(id))
            .unwrap_or_default();
        let kind = if kind.contains("://") {
            kind.to_owned()
        } else {
            format!("{RELATIONSHIPS}/{kind}")
        };
        let mut link = Element::new(format!("{}Relationship", doc.root.prefix()))
            .with("Id", &id)
            .with("Type", kind)
            .with("Target", target);
        if external {
            link.set_attr("TargetMode", "External");
        }
        doc.root.push(link);
        self.set(&part, doc.to_xml());
        Ok(id)
    }

    /// Connects a part to another one and returns the id of the connection.
    pub fn add_relationship(
        &mut self,
        owner: &str,
        kind: &str,
        target: &str,
    ) -> Result<String, String> {
        self.add_link(owner, kind, &format!("/{target}"), false)
    }

    pub fn add_external_link(
        &mut self,
        owner: &str,
        kind: &str,
        address: &str,
    ) -> Result<String, String> {
        self.add_link(owner, kind, address, true)
    }

    /// A link to a place in the same workbook, such as `#Data!A1`.
    pub fn add_place_link(
        &mut self,
        owner: &str,
        kind: &str,
        place: &str,
    ) -> Result<String, String> {
        self.add_link(owner, kind, place, false)
    }

    pub fn remove_relationship(&mut self, owner: &str, id: &str) -> Result<(), String> {
        let part = relationship_part_path(owner);
        if let Some(mut doc) = self.document(&part)? {
            doc.root
                .retain_elements(|e| e.attr("Id").as_deref() != Some(id));
            self.set(&part, doc.to_xml());
        }
        Ok(())
    }

    fn edit_content_types(&mut self, edit: impl FnOnce(&mut Element)) -> Result<(), String> {
        // Packages made by hand sometimes come without the list. Then there is nothing to update.
        let Some(mut doc) = self.document(CONTENT_TYPES)? else {
            return Ok(());
        };
        edit(&mut doc.root);
        self.set(CONTENT_TYPES, doc.to_xml());
        Ok(())
    }

    /// The content type of a part, by its own entry or that of its extension.
    pub fn content_type(&mut self, part: &str) -> Result<Option<String>, String> {
        let Some(doc) = self.document(CONTENT_TYPES)? else {
            return Ok(None);
        };
        let name = format!("/{part}");
        let extension = part.rsplit('.').next().unwrap_or_default();
        let find = |kind: &str, attr: &str, value: &str| {
            let entry = doc
                .root
                .all(kind)
                .find(|e| e.attr(attr).is_some_and(|v| v.eq_ignore_ascii_case(value)));
            entry.and_then(|e| e.attr("ContentType"))
        };
        Ok(find("Override", "PartName", &name).or_else(|| find("Default", "Extension", extension)))
    }

    /// Adds a part with its content type.
    pub fn add_part(
        &mut self,
        part: &str,
        content_type: &str,
        content: impl Into<Vec<u8>>,
    ) -> Result<(), String> {
        self.set(part, content);
        self.set_content_type(part, content_type)
    }

    pub fn set_content_type(&mut self, part: &str, content_type: &str) -> Result<(), String> {
        let name = format!("/{part}");
        self.edit_content_types(|types| {
            let known = types.elements_mut().find(|e| {
                e.local() == "Override"
                    && e.attr("PartName")
                        .is_some_and(|n| n.eq_ignore_ascii_case(&name))
            });
            if let Some(known) = known {
                known.set_attr("ContentType", content_type);
                return;
            }
            let entry = Element::new(format!("{}Override", types.prefix()))
                .with("PartName", &name)
                .with("ContentType", content_type);
            types.push(entry);
        })
    }

    /// The first free name such as `xl/tables/table3.xml`.
    pub fn free_name(&self, stem: &str, extension: &str) -> String {
        let used: HashSet<String> = self
            .part_names()
            .iter()
            .map(|n| n.to_ascii_lowercase())
            .collect();
        (1..)
            .map(|n| format!("{stem}{n}.{extension}"))
            .find(|name| !used.contains(&name.to_ascii_lowercase()))
            .unwrap_or_default()
    }

    /// Writes the package. Parts that did not change are copied as they are.
    pub fn save(&self) -> Result<Vec<u8>, String> {
        let failed = |e: zip::result::ZipError| format!("The file could not be written: {e}");
        const TOO_LARGE: &str = "The workbook would become too large to open again.";
        let too_large = |(name, content): (&String, &Option<Content>)| {
            content
                .as_ref()
                .is_some_and(|c| c.len() > max_workbook_part_bytes(name))
        };
        if self.changed.iter().any(too_large) {
            return Err(TOO_LARGE.into());
        }
        let mut writer = ZipWriter::new(Cursor::new(Vec::with_capacity(self.source.len())));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let write = |writer: &mut ZipWriter<_>, name: &str, content: &Content| match content {
            Content::Packed(packed) => packed.write(name, writer),
            Content::Bytes(bytes) => {
                writer.start_file(name, options).map_err(failed)?;
                writer.write_all(bytes).map_err(|e| e.to_string())
            }
        };
        let mut written = HashSet::new();
        if self.archive.is_some() {
            let mut source = ZipArchive::new(Cursor::new(self.source)).map_err(failed)?;
            for index in 0..source.len() {
                let entry = source.by_index_raw(index).map_err(failed)?;
                let name = entry.name().map_err(failed)?.into_owned();
                match self.changed.get(&name) {
                    None => writer.raw_copy_file(entry).map_err(failed)?,
                    Some(None) => {}
                    Some(Some(content)) => write(&mut writer, &name, content)?,
                }
                written.insert(name);
            }
        }
        for (name, content) in &self.changed {
            if let Some(content) = content
                && !written.contains(name)
            {
                write(&mut writer, name, content)?;
            }
        }
        let bytes = writer.finish().map_err(failed)?.into_inner();
        if bytes.len() > MAX_OOXML_COMPRESSED_BYTES {
            return Err(TOO_LARGE.into());
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_untouched_parts_and_applies_changes() {
        let mut new = Package::empty();
        new.set(
            CONTENT_TYPES,
            "<Types><Override PartName=\"/b.xml\" ContentType=\"b\"/></Types>",
        );
        new.set("a.bin", vec![0u8, 159, 146, 150]);
        new.set("b.xml", "<b/>");
        let first = new.save().unwrap();

        let mut package = Package::open(&first).unwrap();
        package.remove("b.xml");
        package.add_part("x/c1.xml", "c", "<c/>").unwrap();
        assert_eq!(package.free_name("x/c", "xml"), "x/c2.xml");
        assert_eq!(
            package
                .add_relationship("x/c1.xml", "image", "a.bin")
                .unwrap(),
            "rId1"
        );
        assert_eq!(
            package
                .add_external_link("x/c1.xml", "hyperlink", "https://example.com/?a=1&b=2")
                .unwrap(),
            "rId2"
        );
        let second = package.save().unwrap();

        let mut package = Package::open(&second).unwrap();
        assert_eq!(
            package.bytes("a.bin").unwrap().unwrap(),
            [0u8, 159, 146, 150]
        );
        assert!(!package.contains("b.xml"));
        assert_eq!(
            package.text(CONTENT_TYPES).unwrap().unwrap(),
            "<Types><Override PartName=\"/x/c1.xml\" ContentType=\"c\"/></Types>"
        );
        let links = package.relationships("x/c1.xml").unwrap();
        assert_eq!(
            (links[0].kind.as_str(), links[0].target.as_str()),
            ("image", "a.bin")
        );
        assert_eq!(
            (links[1].target.as_str(), links[1].external),
            ("https://example.com/?a=1&b=2", true)
        );
    }
}
