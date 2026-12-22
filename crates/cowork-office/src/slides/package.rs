//! An open presentation package: parts, relationships, and content types. Untouched parts keep
//! their compressed bytes when the package is written back.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read as _, Write as _};
use std::sync::{Arc, Mutex, PoisonError};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::xml::{Element, XmlDoc};
use crate::zip_guard::{
    MAX_OOXML_ENTRY_BYTES, MAX_OOXML_UNCOMPRESSED_BYTES, open_bounded_zip, relationship_part_path,
    resolve_relationship_target,
};

const CONTENT_TYPES: &str = "[Content_Types].xml";
pub const RELS_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub const REL_BASE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/";
const REL_BASE_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships/";

#[derive(Clone)]
struct Bytes(Arc<[u8]>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rel {
    pub id: String,
    pub kind: String,
    /// The part name, or the address when external.
    pub target: String,
    pub external: bool,
}

impl Rel {
    pub fn is(&self, kind: &str) -> bool {
        self.kind.rsplit('/').next() == Some(kind)
    }
}

#[derive(Clone)]
enum Change {
    Bytes(Arc<[u8]>),
    Xml(Arc<XmlDoc>),
    Deleted,
}

/// Unpacked parts of the archive. Every copy of a package shares them, so each part is unpacked
/// once, and a limit on their total size holds for the file rather than for a long session.
#[derive(Default)]
struct Unpacked {
    parts: HashMap<String, Arc<[u8]>>,
    total: usize,
}

pub struct Package {
    source: Bytes,
    archive: ZipArchive<Cursor<Bytes>>,
    /// Lowercase name to the name in the archive, because some writers disagree on case.
    names: Arc<HashMap<String, String>>,
    changes: BTreeMap<String, Change>,
    parsed: Mutex<HashMap<String, Arc<XmlDoc>>>,
    unpacked: Arc<Mutex<Unpacked>>,
}

impl Clone for Package {
    fn clone(&self) -> Self {
        Self {
            source: self.source.clone(),
            archive: self.archive.clone(),
            names: self.names.clone(),
            changes: self.changes.clone(),
            parsed: Mutex::new(self.cache().clone()),
            unpacked: self.unpacked.clone(),
        }
    }
}

/// Lowercase part names to the names in the archive. No two may differ only in case.
fn part_names_of(bytes: &[u8]) -> Result<HashMap<String, String>, String> {
    let mut map = HashMap::new();
    for name in open_bounded_zip(bytes)?.part_names() {
        if map.insert(name.to_lowercase(), name.clone()).is_some() {
            return Err("The presentation contains duplicate parts.".into());
        }
    }
    Ok(map)
}

impl Package {
    pub fn open(bytes: &[u8]) -> Result<Self, String> {
        let names = part_names_of(bytes)?;
        let source = Bytes(bytes.into());
        let archive = ZipArchive::new(Cursor::new(source.clone()))
            .map_err(|e| format!("Cannot open the presentation: {e}"))?;
        Ok(Self {
            source,
            archive,
            names: Arc::new(names),
            changes: BTreeMap::new(),
            parsed: Mutex::default(),
            unpacked: Arc::default(),
        })
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<XmlDoc>>> {
        self.parsed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How the archive spells a part, or `part` itself when it is new. Changes are kept under
    /// this name, so that they replace the part that is there.
    fn spelled<'a>(&'a self, part: &'a str) -> &'a str {
        self.names
            .get(&part.to_lowercase())
            .map_or(part, String::as_str)
    }

    pub fn has(&self, part: &str) -> bool {
        match self.changes.get(self.spelled(part)) {
            Some(Change::Deleted) => false,
            Some(_) => true,
            None => self.names.contains_key(&part.to_lowercase()),
        }
    }

    /// About how many bytes the file takes, and rather too many than too few.
    pub fn weight(&self) -> usize {
        let changes = self.changes.values().map(|change| match change {
            Change::Bytes(bytes) => bytes.len(),
            _ => 0,
        });
        changes.fold(self.source.0.len(), usize::saturating_add)
    }

    /// Whether both came from the same opened file, whatever has changed since.
    pub fn is_same_file(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.source.0, &other.source.0)
    }

    /// Whether the file uses the names of the strict variant of the format.
    pub fn is_strict(&self) -> bool {
        self.rels("")
            .iter()
            .any(|r| r.kind.starts_with(REL_BASE_STRICT))
    }

    pub fn is_signed(&self) -> bool {
        self.names.keys().any(|n| n.starts_with("_xmlsignatures/"))
    }

    /// Every part name, changed or not.
    pub fn part_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .names
            .values()
            .filter(|n| !self.changes.contains_key(*n))
            .cloned()
            .collect();
        names.extend(
            self.changes
                .iter()
                .filter(|(_, c)| !matches!(c, Change::Deleted))
                .map(|(n, _)| n.clone()),
        );
        names.sort();
        names
    }

    pub fn bytes(&self, part: &str) -> Result<Arc<[u8]>, String> {
        let part = self.spelled(part);
        match self.changes.get(part) {
            Some(Change::Bytes(bytes)) => return Ok(bytes.clone()),
            Some(Change::Xml(doc)) => return Ok(doc.to_xml().into_bytes().into()),
            Some(Change::Deleted) => return Err(format!("The presentation has no part {part}.")),
            None => {}
        }
        if !self.names.contains_key(&part.to_lowercase()) {
            return Err(format!("The presentation has no part {part}."));
        }
        let unpacked = || self.unpacked.lock().unwrap_or_else(PoisonError::into_inner);
        let room = {
            let unpacked = unpacked();
            if let Some(bytes) = unpacked.parts.get(part) {
                return Ok(bytes.clone());
            }
            (MAX_OOXML_UNCOMPRESSED_BYTES - unpacked.total).min(MAX_OOXML_ENTRY_BYTES)
        };
        // The archive shares its bytes and directory, so this clone is cheap and keeps reads
        // possible from a shared reference.
        let mut archive = self.archive.clone();
        let failed = |e: &dyn std::fmt::Display| format!("Cannot read {part}: {e}");
        let entry = archive.by_name(part).map_err(|e| failed(&e))?;
        let mut out = Vec::new();
        entry
            .take(room as u64 + 1)
            .read_to_end(&mut out)
            .map_err(|e| failed(&e))?;
        let mut unpacked = unpacked();
        // Another thread may have unpacked the same part, or others, in the meantime.
        if let Some(bytes) = unpacked.parts.get(part) {
            return Ok(bytes.clone());
        }
        let total = unpacked.total + out.len();
        if out.len() > room || total > MAX_OOXML_UNCOMPRESSED_BYTES {
            return Err(format!("{part} is too large to read."));
        }
        unpacked.total = total;
        let bytes: Arc<[u8]> = out.into();
        unpacked.parts.insert(part.into(), bytes.clone());
        Ok(bytes)
    }

    pub fn xml(&self, part: &str) -> Result<Arc<XmlDoc>, String> {
        let part = self.spelled(part);
        if let Some(Change::Xml(doc)) = self.changes.get(part) {
            return Ok(doc.clone());
        }
        if let Some(doc) = self.cache().get(part) {
            return Ok(doc.clone());
        }
        let bytes = self.bytes(part)?;
        let doc = Arc::new(
            XmlDoc::parse(&decode_text(&bytes)?).map_err(|e| format!("{e} (part {part})"))?,
        );
        self.cache().insert(part.into(), doc.clone());
        Ok(doc)
    }

    /// The part's XML for changing. It is written back even when left as it was.
    pub fn edit(&mut self, part: &str) -> Result<&mut XmlDoc, String> {
        let part = &self.spelled(part).to_owned();
        if !matches!(self.changes.get(part), Some(Change::Xml(_))) {
            let doc = self.xml(part)?;
            self.cache().remove(part);
            self.changes.insert(part.into(), Change::Xml(doc));
        }
        match self.changes.get_mut(part) {
            Some(Change::Xml(doc)) => Ok(Arc::make_mut(doc)),
            _ => unreachable!("the part was just added"),
        }
    }

    pub fn put_xml(&mut self, part: &str, doc: XmlDoc) {
        let part = &self.spelled(part).to_owned();
        self.cache().remove(part);
        self.changes.insert(part.into(), Change::Xml(Arc::new(doc)));
    }

    pub fn put_bytes(&mut self, part: &str, bytes: Vec<u8>) {
        let part = &self.spelled(part).to_owned();
        self.cache().remove(part);
        self.changes
            .insert(part.into(), Change::Bytes(bytes.into()));
    }

    /// Removes a part and its relationships and content type.
    pub fn delete(&mut self, part: &str) -> Result<(), String> {
        for name in [part.to_owned(), relationship_part_path(part)] {
            if self.has(&name) {
                let name = self.spelled(&name).to_owned();
                self.cache().remove(&name);
                self.changes.insert(name, Change::Deleted);
            }
        }
        let wanted = format!("/{part}");
        self.edit(CONTENT_TYPES)?.root.children.retain(|n| {
            !matches!(n, super::xml::Node::Element(e)
                if e.attr("PartName").is_some_and(|p| p.eq_ignore_ascii_case(&wanted)))
        });
        Ok(())
    }

    pub fn rels(&self, part: &str) -> Vec<Rel> {
        let path = relationship_part_path(part);
        if !self.has(&path) {
            return Vec::new();
        }
        let Ok(doc) = self.xml(&path) else {
            return Vec::new();
        };
        doc.root
            .named("Relationship")
            .filter_map(|e| {
                let external = e.attr("TargetMode") == Some("External");
                let target = e.attr("Target")?;
                Some(Rel {
                    id: e.attr("Id")?.into(),
                    kind: e.attr("Type").unwrap_or_default().into(),
                    target: if external {
                        target.into()
                    } else {
                        let target = target.split('#').next().unwrap_or(target);
                        let target = resolve_relationship_target(part, target);
                        self.spelled(&target).to_owned()
                    },
                    external,
                })
            })
            .collect()
    }

    pub fn rel(&self, part: &str, id: &str) -> Option<Rel> {
        self.rels(part).into_iter().find(|r| r.id == id)
    }

    /// The first internal relationship of a kind, such as `slideLayout`.
    pub fn related(&self, part: &str, kind: &str) -> Option<String> {
        self.rels(part)
            .into_iter()
            .find(|r| r.is(kind) && !r.external && self.has(&r.target))
            .map(|r| r.target)
    }

    /// Links `owner` to `target` and returns the relationship id. An existing link is reused.
    pub fn relate(&mut self, owner: &str, kind: &str, target: &str) -> Result<String, String> {
        if let Some(rel) = self
            .rels(owner)
            .into_iter()
            .find(|r| r.is(kind) && !r.external && r.target == target)
        {
            return Ok(rel.id);
        }
        let relative = relative_target(owner, target);
        self.add_rel(owner, kind, &relative, false)
    }

    pub fn relate_external(
        &mut self,
        owner: &str,
        kind: &str,
        url: &str,
    ) -> Result<String, String> {
        if let Some(rel) = self
            .rels(owner)
            .into_iter()
            .find(|r| r.is(kind) && r.external && r.target == url)
        {
            return Ok(rel.id);
        }
        self.add_rel(owner, kind, url, true)
    }

    /// Copies a relationship to another owner, keeping its id because the copied XML uses it.
    pub fn relate_as(&mut self, owner: &str, rel: &Rel, target: &str) -> Result<(), String> {
        let written = if rel.external {
            target.to_owned()
        } else {
            relative_target(owner, target)
        };
        let id = self.add_rel(owner, &rel.kind, &written, rel.external)?;
        let path = relationship_part_path(owner);
        if let Some(e) = self
            .edit(&path)?
            .root
            .elements_mut()
            .find(|e| e.attr("Id") == Some(&id))
        {
            e.set("Id", rel.id.clone());
        }
        Ok(())
    }

    fn add_rel(
        &mut self,
        owner: &str,
        kind: &str,
        target: &str,
        external: bool,
    ) -> Result<String, String> {
        let strict = self.is_strict();
        let path = relationship_part_path(owner);
        if !self.has(&path) {
            let root = Element::new("Relationships").with(&[("xmlns", RELS_NS)]);
            self.put_xml(&path, XmlDoc { root });
        }
        let root = &mut self.edit(&path)?.root;
        let next = root
            .named("Relationship")
            .filter_map(|e| e.attr("Id")?.strip_prefix("rId")?.parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let id = format!("rId{next}");
        let kind = if kind.contains("://") {
            kind.to_owned()
        } else {
            let base = if strict { REL_BASE_STRICT } else { REL_BASE };
            format!("{base}{kind}")
        };
        let mut rel =
            Element::new("Relationship").with(&[("Id", &id), ("Type", &kind), ("Target", target)]);
        if external {
            rel.set("TargetMode", "External");
        }
        root.push(rel);
        Ok(id)
    }

    pub fn unrelate(&mut self, owner: &str, id: &str) -> Result<(), String> {
        self.edit(&relationship_part_path(owner))?
            .root
            .children
            .retain(|n| {
                !matches!(n, super::xml::Node::Element(e)
                    if e.is("Relationship") && e.attr("Id") == Some(id))
            });
        Ok(())
    }

    /// Whether any part still links to `target`.
    pub fn is_linked(&self, target: &str) -> bool {
        self.part_names().iter().any(|name| {
            let Some((dir, file)) = name.rsplit_once("_rels/") else {
                return false;
            };
            let owner = format!("{dir}{}", file.trim_end_matches(".rels"));
            self.rels(&owner)
                .iter()
                .any(|r| !r.external && r.target == target)
        })
    }

    pub fn content_type(&self, part: &str) -> Option<String> {
        let doc = self.xml(CONTENT_TYPES).ok()?;
        let wanted = format!("/{part}");
        let named = doc.root.named("Override").find(|e| {
            e.attr("PartName")
                .is_some_and(|p| p.eq_ignore_ascii_case(&wanted))
        });
        let ext = part.rsplit('.').next()?;
        named
            .or_else(|| {
                doc.root.named("Default").find(|e| {
                    e.attr("Extension")
                        .is_some_and(|x| x.eq_ignore_ascii_case(ext))
                })
            })?
            .attr("ContentType")
            .map(str::to_owned)
    }

    pub fn set_content_type(&mut self, part: &str, kind: &str) -> Result<(), String> {
        if self.content_type(part).as_deref() == Some(kind) {
            return Ok(());
        }
        let root = &mut self.edit(CONTENT_TYPES)?.root;
        let wanted = format!("/{part}");
        if let Some(e) = root.elements_mut().find(|e| {
            e.attr("PartName")
                .is_some_and(|p| p.eq_ignore_ascii_case(&wanted))
        }) {
            e.set("ContentType", kind);
            return Ok(());
        }
        root.push(Element::new("Override").with(&[("PartName", &wanted), ("ContentType", kind)]));
        Ok(())
    }

    /// Adds a default type for a file extension, for media.
    pub fn set_default_type(&mut self, extension: &str, kind: &str) -> Result<(), String> {
        let probe = format!("probe.{extension}");
        if self.content_type(&probe).is_some() {
            return Ok(());
        }
        let root = &mut self.edit(CONTENT_TYPES)?.root;
        root.insert_after(
            &["Default"],
            Element::new("Default").with(&[("Extension", extension), ("ContentType", kind)]),
        );
        Ok(())
    }

    /// A part name that is not taken, such as `ppt/slides/slide7.xml`.
    pub fn free_name(&self, stem: &str, extension: &str) -> String {
        let mut n = 1usize;
        loop {
            let name = format!("{stem}{n}.{extension}");
            if !self.has(&name) {
                return name;
            }
            n += 1;
        }
    }

    /// The package as a file. Parts that did not change are copied without recompressing.
    pub fn save(&self) -> Result<Vec<u8>, String> {
        if self.changes.is_empty() {
            return Ok(self.source.0.to_vec());
        }
        let failed = |e: &dyn std::fmt::Display| format!("Cannot write the presentation: {e}");
        let mut archive = self.archive.clone();
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .set_raw_comment(archive.comment().into())
            .map_err(|e| failed(&e))?;
        let mut pending: BTreeMap<&str, &Change> =
            self.changes.iter().map(|(k, v)| (k.as_str(), v)).collect();
        for i in 0..archive.len() {
            let entry = archive.by_index_raw(i).map_err(|e| failed(&e))?;
            let name = entry.name().map_err(|e| failed(&e))?.into_owned();
            match pending.remove(name.as_str()) {
                Some(change) => write_part(&mut writer, &name, change)?,
                None => writer.raw_copy_file(entry).map_err(|e| failed(&e))?,
            }
        }
        // A new package has its content types among the additions, and readers expect them first.
        if let Some(types) = pending.remove(CONTENT_TYPES) {
            write_part(&mut writer, CONTENT_TYPES, types)?;
        }
        for (name, change) in pending {
            write_part(&mut writer, name, change)?;
        }
        let out = writer.finish().map_err(|e| failed(&e))?.into_inner();
        // What cannot be opened again must not replace a file.
        part_names_of(&out)?;
        Ok(out)
    }

    /// A package with no parts besides empty content types.
    pub fn empty() -> Result<Self, String> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let types = Element::new("Types").with(&[(
            "xmlns",
            "http://schemas.openxmlformats.org/package/2006/content-types",
        )]);
        write_part(
            &mut writer,
            CONTENT_TYPES,
            &Change::Xml(Arc::new(XmlDoc { root: types })),
        )?;
        let bytes = writer
            .finish()
            .map_err(|e| format!("Cannot start a presentation: {e}"))?
            .into_inner();
        let mut package = Self::open(&bytes)?;
        package.set_default_type(
            "rels",
            "application/vnd.openxmlformats-package.relationships+xml",
        )?;
        package.set_default_type("xml", "application/xml")?;
        Ok(package)
    }
}

fn write_part(
    writer: &mut ZipWriter<Cursor<Vec<u8>>>,
    name: &str,
    change: &Change,
) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("Cannot write {name}: {e}");
    let bytes = match change {
        Change::Bytes(bytes) => bytes.clone(),
        Change::Xml(doc) => doc.to_xml().into_bytes().into(),
        Change::Deleted => return Ok(()),
    };
    // These are compressed already.
    let packed = [
        ".png", ".jpg", ".jpeg", ".gif", ".xlsx", ".mp4", ".m4v", ".mov", ".m4a", ".mp3", ".wmv",
        ".webm", ".aac",
    ]
    .iter()
    .any(|x| name.ends_with(x));
    let options = SimpleFileOptions::default().compression_method(if packed {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    });
    writer.start_file(name, options).map_err(|e| failed(&e))?;
    writer.write_all(&bytes).map_err(|e| failed(&e))
}

fn decode_text(bytes: &[u8]) -> Result<String, String> {
    let wide = |rest: &[u8], big: bool| {
        let units = rest.as_chunks::<2>().0.iter().map(|&c| {
            if big {
                u16::from_be_bytes(c)
            } else {
                u16::from_le_bytes(c)
            }
        });
        char::decode_utf16(units)
            .map(|c| c.unwrap_or('\u{fffd}'))
            .collect::<String>()
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => Ok(wide(rest, false)),
        [0xfe, 0xff, rest @ ..] => Ok(wide(rest, true)),
        _ => crate::zip_guard::decode_utf8(bytes),
    }
}

pub(super) fn relative_target(owner: &str, target: &str) -> String {
    let from: Vec<&str> = owner.split('/').collect();
    let from = &from[..from.len().saturating_sub(1)];
    let to: Vec<&str> = target.split('/').collect();
    let shared = from
        .iter()
        .zip(&to)
        .take_while(|(a, b)| a == b)
        .count()
        .min(to.len().saturating_sub(1));
    let mut out = "../".repeat(from.len() - shared);
    out.push_str(&to[shared..].join("/"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relationships_use_paths_relative_to_their_owner() {
        assert_eq!(
            relative_target("ppt/slides/slide1.xml", "ppt/media/a.png"),
            "../media/a.png"
        );
        assert_eq!(
            relative_target("ppt/presentation.xml", "ppt/slides/slide1.xml"),
            "slides/slide1.xml"
        );
        assert_eq!(
            relative_target("", "ppt/presentation.xml"),
            "ppt/presentation.xml"
        );
    }

    #[test]
    fn unchanged_parts_are_copied_and_deleted_ones_disappear() {
        let mut package = Package::empty().unwrap();
        package.put_bytes("a/one.xml", b"<one  k='1'/>".to_vec());
        package.put_bytes("a/two.xml", b"<two/>".to_vec());
        package.set_content_type("a/two.xml", "text/two").unwrap();
        let first = package.save().unwrap();

        let mut again = Package::open(&first).unwrap();
        again.delete("a/two.xml").unwrap();
        let second = Package::open(&again.save().unwrap()).unwrap();
        assert_eq!(&*second.bytes("a/one.xml").unwrap(), b"<one  k='1'/>");
        assert!(!second.has("a/two.xml"));
        assert_eq!(
            second.content_type("a/two.xml").as_deref(),
            Some("application/xml")
        );
    }
}
