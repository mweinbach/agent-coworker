//! The zip package around a Word document: parts, relationships, and content types.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{Cursor, Write as _};
use std::sync::Arc;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::xml::{NodeId, Xml, escape};
use crate::zip_guard::{
    decode_utf8, open_document_zip, read_zip_bytes, relationship_part_path,
    resolve_relationship_target,
};

const TYPES: &str = "[Content_Types].xml";
const EMPTY_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"></Relationships>"#;
pub const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[derive(Debug, Clone, PartialEq)]
pub struct Relationship {
    pub id: String,
    /// The last part of the type URI, such as `image`.
    pub kind: String,
    /// A part name, or the address of an external target.
    pub target: String,
    pub external: bool,
}

#[derive(Debug, Clone)]
pub struct Package {
    bytes: Arc<[u8]>,
    names: BTreeSet<String>,
    changed: BTreeMap<String, Arc<[u8]>>,
    removed: BTreeSet<String>,
    rels: HashMap<String, Vec<Relationship>>,
}

impl Package {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let archive = open_document_zip(bytes)?;
        let mut names = BTreeSet::new();
        for name in archive.part_names() {
            if !names.insert(name.clone()) {
                return Err("The document contains the same part twice.".into());
            }
        }
        Ok(Self {
            bytes: bytes.into(),
            names,
            changed: BTreeMap::new(),
            removed: BTreeSet::new(),
            rels: HashMap::new(),
        })
    }

    /// Whether changing the file would break a digital signature.
    pub fn signed(&self) -> bool {
        self.names.iter().any(|n| n.starts_with("_xmlsignatures/"))
    }

    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    pub fn read(&self, name: &str) -> Result<Arc<[u8]>, String> {
        if let Some(bytes) = self.changed.get(name) {
            return Ok(bytes.clone());
        }
        Ok(read_zip_bytes(&mut open_document_zip(&self.bytes)?, name)?.into())
    }

    /// The bytes that a part is in: its own when it was changed, and otherwise the file.
    pub fn holder(&self, name: &str) -> &Arc<[u8]> {
        self.changed.get(name).unwrap_or(&self.bytes)
    }

    pub fn read_xml(&self, name: &str) -> Result<Xml, String> {
        Xml::parse(decode_utf8(&self.read(name)?)?).map_err(|e| format!("{name}: {e}"))
    }

    pub fn put(&mut self, name: &str, bytes: impl Into<Arc<[u8]>>) {
        self.names.insert(name.to_owned());
        self.removed.remove(name);
        self.changed.insert(name.to_owned(), bytes.into());
    }

    /// Takes a part out, with its own relationships and content type.
    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        for name in [name, &relationship_part_path(name)] {
            if self.names.remove(name) {
                self.changed.remove(name);
                self.removed.insert(name.to_owned());
            }
        }
        self.rels.remove(name);
        self.change_types(|types| {
            for node in types.elements(types.root()).collect::<Vec<_>>() {
                if is_type_of(types, node, name) {
                    types.detach(node);
                }
            }
        })
    }

    /// Takes the relationships of these kinds out of a part, and returns the parts that they led
    /// to.
    pub fn unrelate(&mut self, owner: &str, kinds: &[&str]) -> Result<Vec<String>, String> {
        let old = self.rels(owner).iter();
        let gone: Vec<Relationship> = old.filter(|r| kinds.contains(&&*r.kind)).cloned().collect();
        if gone.is_empty() {
            return Ok(Vec::new());
        }
        let part = relationship_part_path(owner);
        let mut xml = self.read_xml(&part)?;
        for node in xml.elements(xml.root()).collect::<Vec<_>>() {
            let id = xml.attr(node, "Id");
            if gone.iter().any(|r| id.as_deref() == Some(&r.id)) {
                xml.detach(node);
            }
        }
        self.put(&part, xml.write()?.into_bytes());
        self.rels.remove(owner);
        self.rels(owner);
        let inside = gone.into_iter().filter(|r| !r.external);
        Ok(inside.map(|r| r.target).collect())
    }

    /// Changes the content type of a part that has one of its own.
    pub fn set_type(&mut self, name: &str, content_type: &str) -> Result<(), String> {
        self.change_types(|types| {
            for node in types.elements(types.root()).collect::<Vec<_>>() {
                if is_type_of(types, node, name) {
                    types.set_attr(node, "ContentType", content_type);
                }
            }
        })
    }

    pub fn type_of(&self, name: &str) -> Option<String> {
        let types = self.read_xml(TYPES).ok()?;
        let mut all = types.elements(types.root());
        let own = all.find(|n| is_type_of(&types, *n, name))?;
        Some(types.attr(own, "ContentType")?.into_owned())
    }

    fn change_types(&mut self, change: impl FnOnce(&mut Xml)) -> Result<(), String> {
        let mut types = self.read_xml(TYPES)?;
        change(&mut types);
        self.put(TYPES, types.write()?.into_bytes());
        Ok(())
    }

    /// The relationships of a part. A damaged list reads as empty.
    pub fn rels(&mut self, owner: &str) -> &[Relationship] {
        if !self.rels.contains_key(owner) {
            let parsed = self
                .read_xml(&relationship_part_path(owner))
                .map(|xml| {
                    let nodes = xml.elements(xml.root());
                    nodes
                        .filter_map(|n| {
                            let target = xml.attr(n, "Target")?.into_owned();
                            let external = xml.attr(n, "TargetMode").as_deref() == Some("External");
                            Some(Relationship {
                                id: xml.attr(n, "Id")?.into_owned(),
                                kind: xml.attr(n, "Type")?.rsplit('/').next()?.to_owned(),
                                target: if external {
                                    target
                                } else {
                                    resolve_relationship_target(owner, &target)
                                },
                                external,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.rels.insert(owner.to_owned(), parsed);
        }
        &self.rels[owner]
    }

    /// The relationships of a part that [`Self::rels`] has read already.
    pub fn rels_of(&self, owner: &str) -> &[Relationship] {
        self.rels.get(owner).map_or(&[], Vec::as_slice)
    }

    /// Adds a relationship, or returns the id of an equal one. `target` is a part name or an
    /// external address.
    pub fn relate(
        &mut self,
        owner: &str,
        kind: &str,
        target: &str,
        external: bool,
    ) -> Result<String, String> {
        let rels = self.rels(owner);
        if let Some(rel) = rels
            .iter()
            .find(|r| r.kind == kind && r.target == target && r.external == external)
        {
            return Ok(rel.id.clone());
        }
        let id = (1..)
            .map(|n| format!("rId{n}"))
            .find(|id| rels.iter().all(|r| r.id != *id))
            .unwrap_or_default();
        let part = relationship_part_path(owner);
        let xml = match self.read(&part) {
            Ok(bytes) => decode_utf8(&bytes)?,
            Err(_) => EMPTY_RELS.to_owned(),
        };
        // Targets are written from the package root so they do not depend on the owner's folder.
        let (written, mode) = if external {
            (escape(target), r#" TargetMode="External""#)
        } else {
            (format!("/{}", escape(target)), "")
        };
        let end = xml.rfind("</").or_else(|| xml.rfind("/>"));
        let end = end.ok_or("The document's relationships are damaged.")?;
        let item = format!(
            r#"<Relationship Id="{id}" Type="{}" Target="{written}"{mode}/>"#,
            relationship_type(kind)
        );
        let updated = if xml[end..].starts_with("</") {
            format!("{}{item}{}", &xml[..end], &xml[end..])
        } else {
            format!("{}>{item}</Relationships>", &xml[..end])
        };
        self.put(&part, updated.into_bytes());
        if let Some(rels) = self.rels.get_mut(owner) {
            rels.push(Relationship {
                id: id.clone(),
                kind: kind.to_owned(),
                target: target.to_owned(),
                external,
            });
        }
        Ok(id)
    }

    fn edit_types(&mut self, edit: impl FnOnce(&Xml) -> Option<String>) -> Result<(), String> {
        let text = decode_utf8(&self.read(TYPES)?)?;
        let Some(item) = edit(&Xml::parse(text.as_str())?) else {
            return Ok(());
        };
        let end = text
            .rfind("</")
            .ok_or("The document's content types are damaged.")?;
        let updated = format!("{}{item}{}", &text[..end], &text[end..]);
        self.put(TYPES, updated.into_bytes());
        Ok(())
    }

    /// Adds an XML part with its content type.
    pub fn add_part(&mut self, name: &str, content_type: &str, text: &str) -> Result<(), String> {
        self.put(name, text.as_bytes());
        self.edit_types(|types| {
            let path = format!("/{name}");
            let known = types
                .elements(types.root())
                .any(|n| types.attr(n, "PartName").as_deref() == Some(&path));
            (!known).then(|| {
                format!(
                    r#"<Override PartName="{}" ContentType="{content_type}"/>"#,
                    escape(&path)
                )
            })
        })
    }

    /// Stores a picture and returns its part name. The same bytes are stored once.
    pub fn add_image(&mut self, bytes: &[u8]) -> Result<String, String> {
        let (extension, content_type) =
            image_type(bytes).ok_or("Only PNG, JPEG, and GIF pictures can be added.")?;
        let hash = crate::sha256_hex(bytes);
        let name = format!("word/media/image-{}.{extension}", &hash[..12]);
        if !self.has(&name) {
            self.put(&name, bytes);
        }
        self.edit_types(|types| {
            let known = types.elements(types.root()).any(|n| {
                types
                    .attr(n, "Extension")
                    .is_some_and(|e| e.eq_ignore_ascii_case(extension))
            });
            (!known).then(|| {
                format!(r#"<Default Extension="{extension}" ContentType="{content_type}"/>"#)
            })
        })?;
        Ok(name)
    }

    /// Copies a part of another package, and the parts that it needs. Returns its name here.
    pub fn import(&mut self, from: &Self, name: &str) -> Result<String, String> {
        const MAX_PARTS: usize = 200;
        let types = from.read_xml(TYPES)?;
        let type_of = |name: &str| {
            let path = format!("/{name}");
            let extension = name.rsplit_once('.').map_or("", |(_, e)| e);
            let mut own = types.elements(types.root());
            let own = own.find(|n| {
                let part = types.attr(*n, "PartName");
                part.is_some_and(|p| p.eq_ignore_ascii_case(&path))
            });
            let mut all = types.elements(types.root());
            let found = own.or_else(|| {
                all.find(|n| {
                    let of = types.attr(*n, "Extension");
                    of.is_some_and(|e| e.eq_ignore_ascii_case(extension))
                })
            });
            Some(types.attr(found?, "ContentType")?.into_owned())
        };
        let mut names: HashMap<String, String> = HashMap::new();
        let mut queue = vec![name.to_owned()];
        names.insert(name.to_owned(), self.free_copy(name));
        while let Some(old) = queue.pop() {
            let new = names[&old].clone();
            let bytes = from.read(&old)?;
            self.put(&new, bytes);
            let content_type = type_of(&old).unwrap_or_else(|| "application/octet-stream".into());
            self.edit_types(|types| {
                let path = format!("/{new}");
                let known = types
                    .elements(types.root())
                    .any(|n| types.attr(n, "PartName").as_deref() == Some(&path));
                (!known).then(|| {
                    format!(
                        r#"<Override PartName="{}" ContentType="{}"/>"#,
                        escape(&path),
                        escape(&content_type)
                    )
                })
            })?;
            let rels = relationship_part_path(&old);
            if !from.has(&rels) {
                continue;
            }
            let mut xml = from.read_xml(&rels)?;
            for node in xml.elements(xml.root()).collect::<Vec<_>>() {
                if xml.attr(node, "TargetMode").as_deref() == Some("External") {
                    continue;
                }
                let target = xml.attr(node, "Target").unwrap_or_default().into_owned();
                let target = resolve_relationship_target(&old, &target);
                if !from.has(&target) {
                    continue;
                }
                if !names.contains_key(&target) {
                    if names.len() >= MAX_PARTS {
                        return Err("What you copied is made of too many parts.".into());
                    }
                    names.insert(target.clone(), self.free_copy(&target));
                    queue.push(target.clone());
                }
                xml.set_attr(node, "Target", &format!("/{}", names[&target]));
            }
            self.put(&relationship_part_path(&new), xml.write()?.into_bytes());
        }
        Ok(names[name].clone())
    }

    /// A name for a copy of a part, which is taken from then on.
    fn free_copy(&mut self, name: &str) -> String {
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "bin"));
        let new = std::iter::once(name.to_owned())
            .chain((2..).map(|n| format!("{stem}-{n}.{extension}")))
            .find(|n| !self.has(n))
            .unwrap_or_default();
        self.names.insert(new.clone());
        new
    }

    /// A part name that is not taken, such as `word/header3.xml`.
    pub fn free_name(&self, stem: &str) -> String {
        (1..)
            .map(|n| format!("{stem}{n}.xml"))
            .find(|name| !self.has(name))
            .unwrap_or_default()
    }

    /// Writes the package. Parts that did not change are copied without recompressing them.
    pub fn save(&self) -> Result<Vec<u8>, String> {
        if self.changed.is_empty() && self.removed.is_empty() {
            return Ok(self.bytes.to_vec());
        }
        let fail = |e: &dyn std::fmt::Display| format!("Could not write the document: {e}");
        let mut archive = ZipArchive::new(Cursor::new(&self.bytes[..])).map_err(|e| fail(&e))?;
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .set_raw_comment(archive.comment().into())
            .map_err(|e| fail(&e))?;
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        let mut left = self.changed.clone();
        for i in 0..archive.len() {
            let entry = archive.by_index_raw(i).map_err(|e| fail(&e))?;
            let name = entry.name().map_err(|e| fail(&e))?.into_owned();
            if self.removed.contains(&name) {
                continue;
            }
            match left.remove(&name) {
                Some(bytes) => {
                    writer.start_file(&name, options).map_err(|e| fail(&e))?;
                    writer.write_all(&bytes).map_err(|e| fail(&e))?;
                }
                None => writer.raw_copy_file(entry).map_err(|e| fail(&e))?,
            }
        }
        for (name, bytes) in left {
            writer.start_file(&name, options).map_err(|e| fail(&e))?;
            writer.write_all(&bytes).map_err(|e| fail(&e))?;
        }
        let bytes = writer.finish().map_err(|e| fail(&e))?.into_inner();
        open_document_zip(&bytes)?;
        Ok(bytes)
    }
}

/// Builds a package from text parts.
pub fn build(parts: &[(&str, impl AsRef<[u8]>)]) -> Result<Vec<u8>, String> {
    let fail = |e: &dyn std::fmt::Display| format!("Could not write the document: {e}");
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, content) in parts {
        writer
            .start_file(*name, SimpleFileOptions::default())
            .map_err(|e| fail(&e))?;
        writer.write_all(content.as_ref()).map_err(|e| fail(&e))?;
    }
    Ok(writer.finish().map_err(|e| fail(&e))?.into_inner())
}

/// Whether an entry of the content types is about this part.
fn is_type_of(types: &Xml, entry: NodeId, name: &str) -> bool {
    let part = types.attr(entry, "PartName");
    part.is_some_and(|p| p.trim_start_matches('/').eq_ignore_ascii_case(name))
}

fn relationship_type(kind: &str) -> String {
    match kind {
        "commentsExtended" => {
            format!("http://schemas.microsoft.com/office/2011/relationships/{kind}")
        }
        "core-properties" => {
            format!("http://schemas.openxmlformats.org/package/2006/relationships/metadata/{kind}")
        }
        _ => format!("{REL}/{kind}"),
    }
}

fn image_type(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(("png", "image/png"))
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some(("jpeg", "image/jpeg"))
    } else if bytes.starts_with(b"GIF8") {
        Some(("gif", "image/gif"))
    } else {
        None
    }
}

/// Width and height in pixels, read from the picture's header.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| {
        Some(u32::from(u16::from_be_bytes([
            *bytes.get(at)?,
            *bytes.get(at + 1)?,
        ])))
    };
    let size = match image_type(bytes)?.0 {
        "png" => ((be16(16)? << 16) | be16(18)?, (be16(20)? << 16) | be16(22)?),
        "gif" => (
            u32::from(u16::from_le_bytes([*bytes.get(6)?, *bytes.get(7)?])),
            u32::from(u16::from_le_bytes([*bytes.get(8)?, *bytes.get(9)?])),
        ),
        _ => {
            let mut at = 2;
            loop {
                if *bytes.get(at)? != 0xff {
                    return None;
                }
                let marker = *bytes.get(at + 1)?;
                // Start-of-frame markers, without the tables that share the range.
                if matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc) {
                    break (be16(at + 7)?, be16(at + 5)?);
                }
                at += 2;
                if marker != 0xff && !matches!(marker, 0x01 | 0xd0..=0xd8) {
                    at += be16(at)? as usize;
                }
            }
        }
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}
