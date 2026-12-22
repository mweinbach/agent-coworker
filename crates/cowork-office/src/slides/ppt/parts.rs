//! Collects the parts of the new presentation, with their links and types.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use crate::slides::package::{Package, REL_BASE, RELS_NS, relative_target};
use crate::slides::xml::escape;
use crate::zip_guard::{MAX_OOXML_ENTRY_BYTES, relationship_part_path};

const TOO_LARGE: &str = "This presentation is too large to open.";
/// Parts and links between them, over the whole file.
const MAX_LINKS: usize = 200_000;
/// A little less than a .pptx may hold.
const MAX_TOTAL_BYTES: usize = 240 * 1024 * 1024;
const MAX_PARTS: usize = 9_900;

struct Link {
    kind: String,
    target: String,
    is_external: bool,
}

#[derive(Default)]
pub struct Parts {
    files: Vec<(String, Vec<u8>)>,
    links: BTreeMap<String, Vec<Link>>,
    types: Vec<(String, String)>,
    defaults: BTreeMap<String, &'static str>,
    link_count: usize,
    bytes: usize,
}

impl Parts {
    pub fn add(&mut self, part: &str, kind: &str, bytes: Vec<u8>) -> Result<(), String> {
        self.types.push((part.into(), kind.into()));
        self.store(part, bytes)
    }

    /// Adds a picture or sound, whose type follows from the end of its name.
    pub fn add_media(
        &mut self,
        part: &str,
        kind: &'static str,
        bytes: Vec<u8>,
    ) -> Result<(), String> {
        let extension = part.rsplit('.').next().unwrap_or_default();
        self.defaults.insert(extension.into(), kind);
        self.store(part, bytes)
    }

    /// Whether another file of this size still fits.
    pub fn has_room(&self, bytes: usize) -> bool {
        bytes <= MAX_OOXML_ENTRY_BYTES && self.bytes + bytes <= MAX_TOTAL_BYTES
    }

    fn store(&mut self, part: &str, bytes: Vec<u8>) -> Result<(), String> {
        if !self.has_room(bytes.len()) || self.files.len() + self.links.len() >= MAX_PARTS {
            return Err(TOO_LARGE.into());
        }
        self.bytes += bytes.len();
        self.files.push((part.into(), bytes));
        Ok(())
    }

    /// Links `owner` to another part and returns the link's id.
    pub fn relate(&mut self, owner: &str, kind: &str, target: &str) -> String {
        self.link(owner, kind, target, false)
    }

    pub fn relate_outside(&mut self, owner: &str, kind: &str, url: &str) -> String {
        self.link(owner, kind, url, true)
    }

    fn link(&mut self, owner: &str, kind: &str, target: &str, is_external: bool) -> String {
        let list = self.links.entry(owner.into()).or_default();
        // Recent links are the likely repeats, and long lists stay fast this way.
        let near = list.len().saturating_sub(64);
        let same = |l: &Link| l.target == target && l.kind == kind && l.is_external == is_external;
        let at = match list[near..].iter().position(same) {
            Some(at) => near + at,
            None => {
                self.link_count += 1;
                list.push(Link {
                    kind: kind.into(),
                    target: target.into(),
                    is_external,
                });
                list.len() - 1
            }
        };
        format!("rId{}", at + 1)
    }

    pub fn finish(self) -> Result<Package, String> {
        if self.link_count > MAX_LINKS {
            return Err(TOO_LARGE.into());
        }
        let mut package = Package::empty()?;
        let mut types = String::from(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/>"#,
        );
        for (extension, kind) in &self.defaults {
            let _ = write!(
                types,
                r#"<Default Extension="{extension}" ContentType="{kind}"/>"#
            );
        }
        for (part, kind) in &self.types {
            let _ = write!(
                types,
                r#"<Override PartName="/{part}" ContentType="{kind}"/>"#
            );
        }
        types.push_str("</Types>");
        package.put_bytes("[Content_Types].xml", types.into_bytes());
        let names: HashSet<&str> = self.files.iter().map(|(name, _)| name.as_str()).collect();
        for (owner, links) in &self.links {
            debug_assert!(owner.is_empty() || names.contains(owner.as_str()));
            let mut out = format!(r#"<Relationships xmlns="{RELS_NS}">"#);
            for (i, link) in links.iter().enumerate() {
                let base = if link.kind.contains("://") {
                    ""
                } else {
                    REL_BASE
                };
                let (target, mode) = if link.is_external {
                    (link.target.clone(), r#" TargetMode="External""#)
                } else {
                    debug_assert!(names.contains(link.target.as_str()), "{}", link.target);
                    (relative_target(owner, &link.target), "")
                };
                let _ = write!(
                    out,
                    r#"<Relationship Id="rId{}" Type="{base}{}" Target="{}"{mode}/>"#,
                    i + 1,
                    link.kind,
                    escape(&target)
                );
            }
            out.push_str("</Relationships>");
            package.put_bytes(&relationship_part_path(owner), out.into_bytes());
        }
        for (name, bytes) in self.files {
            package.put_bytes(&name, bytes);
        }
        Ok(package)
    }
}
