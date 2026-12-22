//! Bounded OOXML ZIP & XML readers enforcing entry count, compressed/uncompressed byte caps,
//! XML text length limits, and path-traversal confinement.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;

use crate::sha256_hex;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

pub const MAX_OOXML_COMPRESSED_BYTES: usize = 100 * 1024 * 1024;
pub const MAX_OOXML_ENTRIES: usize = 10_000;
pub const MAX_OOXML_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_OOXML_TOTAL_READ_BYTES: usize = MAX_OOXML_UNCOMPRESSED_BYTES * 2;
pub const MAX_OOXML_ENTRY_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_OOXML_TEXT_CHARS: usize = 8 * 1024 * 1024;
/// Largest XML part of a Word document. A page takes 5 to 20 KB, so this holds a book of 6000 pages
/// even when every word has a format of its own.
pub const MAX_DOCUMENT_TEXT: usize = 128 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = 512 * 1024 * 1024;
/// A sheet with a million rows and ten columns is about half a gigabyte of XML.
const MAX_SHEET_BYTES: usize = 1024 * 1024 * 1024;
const MAX_WORKBOOK_BYTES: usize = 3 * 512 * 1024 * 1024;
/// How much smaller compression can make the cells of a real sheet. Every row and cell has its own
/// address, so even a sheet full of zeros stays below this. Files made to fill up memory shrink a
/// thousand times.
const MAX_SHEET_RATIO: u64 = 60;

/// How much a package may unpack to.
#[derive(Debug, Clone, Copy)]
struct Limits {
    total: u64,
    part: fn(&str) -> usize,
    /// Characters of a part that is read as text.
    text: usize,
    /// How many times smaller a part above the usual size may be in the package.
    ratio: Option<u64>,
}

const OFFICE: Limits = Limits {
    total: MAX_OOXML_UNCOMPRESSED_BYTES as u64,
    part: max_part_bytes,
    text: MAX_OOXML_TEXT_CHARS,
    ratio: None,
};
const DOCUMENT: Limits = Limits {
    total: MAX_DOCUMENT_BYTES as u64,
    part: max_document_part_bytes,
    text: MAX_DOCUMENT_TEXT,
    ratio: None,
};
const WORKBOOK: Limits = Limits {
    total: MAX_WORKBOOK_BYTES as u64,
    part: max_workbook_part_bytes,
    text: MAX_OOXML_TEXT_CHARS,
    ratio: Some(MAX_SHEET_RATIO),
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OoxmlMedia {
    pub path: String,
    pub mime_type: String,
    pub size_bytes: usize,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OoxmlRelationship {
    pub id: String,
    pub rel_type: String,
    pub target: String,
    pub target_mode: Option<String>,
}

/// An OOXML ZIP archive opened through [`open_bounded_zip`].
///
/// Part contents are only reachable through [`read_zip_bytes`] (and the text/relationship/media
/// readers built on it), which share one decompressed-byte budget per archive: every part's
/// actual decompressed length must equal its declared `size()`, the bytes actually inflated
/// across all distinct parts may not exceed [`MAX_OOXML_UNCOMPRESSED_BYTES`], and cumulative bytes
/// read across all calls (including repeated reads of the same part) may not exceed
/// [`MAX_OOXML_TOTAL_READ_BYTES`]. Header sizes are never trusted on their own.
pub struct BoundedZipArchive<'a> {
    archive: ZipArchive<Cursor<&'a [u8]>>,
    limits: Limits,
    part_names: Vec<String>,
    decompressed_bytes: u64,
    total_read_bytes: u64,
    counted_parts: HashSet<String>,
}

impl std::fmt::Debug for BoundedZipArchive<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoundedZipArchive")
            .field("part_names", &self.part_names)
            .field("decompressed_bytes", &self.decompressed_bytes)
            .field("total_read_bytes", &self.total_read_bytes)
            .finish_non_exhaustive()
    }
}

impl BoundedZipArchive<'_> {
    /// Names of every non-directory entry, in central-directory order.
    pub fn part_names(&self) -> &[String] {
        &self.part_names
    }

    /// Whether the archive has an entry with exactly this name.
    pub fn contains_part(&self, name: &str) -> bool {
        self.archive.index_for_name(name).is_some()
    }

    /// Total decompressed bytes actually read so far (each distinct part counted once).
    pub fn decompressed_bytes(&self) -> u64 {
        self.decompressed_bytes
    }
}

/// How much of a part is read before the progress is reported.
const READ_BYTES: u64 = 4 << 20;

/// The size of the parts that hold cells.
pub fn cell_bytes(archive: &mut BoundedZipArchive<'_>) -> u64 {
    let names = archive.part_names.iter().filter(|n| has_cells(n));
    let sizes = names.filter_map(|n| Some(archive.archive.by_name(n).ok()?.size()));
    sizes.sum()
}

/// Whether a part holds the cells of a workbook, which are data more than markup. The data of pivot
/// tables is as large as the cells it came from.
fn has_cells(part: &str) -> bool {
    part.starts_with("xl/worksheets/sheet")
        || part.starts_with("xl/pivotCache/")
        || part == "xl/sharedStrings.xml"
        || part == "content.xml"
}

fn max_part_bytes(part: &str) -> usize {
    if !is_xml_or_rels_part(part) || (has_cells(part) && part != "content.xml") {
        MAX_OOXML_ENTRY_BYTES
    } else {
        MAX_OOXML_TEXT_CHARS
    }
}

fn max_document_part_bytes(part: &str) -> usize {
    if is_xml_or_rels_part(part) {
        MAX_DOCUMENT_TEXT
    } else {
        MAX_OOXML_ENTRY_BYTES
    }
}

/// Largest size of a part in a file opened with [`open_workbook_zip`].
pub fn max_workbook_part_bytes(part: &str) -> usize {
    if has_cells(part) {
        MAX_SHEET_BYTES
    } else {
        max_part_bytes(part)
    }
}

/// Validates and opens an OOXML ZIP archive, enforcing entry count, path confinement,
/// cumulative uncompressed size, per-entry byte limits, and XML/rels text limits before extraction.
pub fn open_bounded_zip(bytes: &[u8]) -> Result<BoundedZipArchive<'_>, String> {
    open_zip(bytes, OFFICE)
}

/// Opens a text document, whose text may be much longer than that of other files.
pub fn open_document_zip(bytes: &[u8]) -> Result<BoundedZipArchive<'_>, String> {
    open_zip(bytes, DOCUMENT)
}

/// Opens a spreadsheet, whose parts with cells may be much larger than any other part. They have to
/// take up space in the file too, so a small file cannot fill up memory.
pub fn open_workbook_zip(bytes: &[u8]) -> Result<BoundedZipArchive<'_>, String> {
    open_zip(bytes, WORKBOOK)
}

fn open_zip(bytes: &[u8], limits: Limits) -> Result<BoundedZipArchive<'_>, String> {
    if bytes.len() > MAX_OOXML_COMPRESSED_BYTES {
        return Err(format!(
            "Office package exceeds the {MAX_OOXML_COMPRESSED_BYTES}-byte compressed-size limit."
        ));
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("Invalid Office ZIP package: {e}"))?;

    let mut non_dir_entries = 0usize;
    let mut total_uncompressed: u64 = 0;
    let mut part_names = Vec::new();

    for idx in 0..archive.len() {
        let entry = archive
            .by_index_raw(idx)
            .map_err(|e| format!("Invalid Office ZIP entry at index {idx}: {e}"))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("Invalid Office ZIP entry name at index {idx}: {e}"))?;
        validate_zip_entry_name(&raw_name)?;
        if entry.is_dir() || raw_name.ends_with('/') {
            continue;
        }
        non_dir_entries += 1;
        part_names.push(raw_name.clone().into_owned());
        if non_dir_entries > MAX_OOXML_ENTRIES {
            return Err(format!(
                "Office package exceeds the {MAX_OOXML_ENTRIES}-entry limit."
            ));
        }

        let declared = entry.size();
        let limit = (limits.part)(&raw_name);
        if declared > limit as u64 {
            return Err(format!(
                "Office package part {raw_name} exceeds the {limit}-byte limit."
            ));
        }
        if let Some(ratio) = limits.ratio
            && declared > max_part_bytes(&raw_name) as u64
            && declared / ratio > entry.compressed_size()
        {
            return Err(format!(
                "Office package part {raw_name} unpacks to far more than its size in the file."
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(declared);
        if total_uncompressed > limits.total {
            return Err(format!(
                "Office package exceeds the {}-byte uncompressed-size limit.",
                limits.total
            ));
        }
    }

    Ok(BoundedZipArchive {
        archive,
        limits,
        part_names,
        decompressed_bytes: 0,
        total_read_bytes: 0,
        counted_parts: HashSet::new(),
    })
}

pub fn archive_file_names(archive: &BoundedZipArchive<'_>) -> Vec<String> {
    archive
        .archive
        .file_names()
        .filter_map(|n| n.ok().map(|c| c.into_owned()))
        .collect()
}

pub fn validate_zip_entry_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains('\0') {
        return Err("Office package contains an empty or NUL-terminated entry path.".to_owned());
    }
    if name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        return Err(format!(
            "Office package contains unsafe path separator or root prefix: {name}"
        ));
    }
    if name.as_bytes().get(1) == Some(&b':') {
        return Err(format!(
            "Office package contains drive-prefixed entry path: {name}"
        ));
    }
    for seg in name.split('/') {
        if seg == ".." {
            return Err(format!(
                "Office package contains path traversal segment in entry: {name}"
            ));
        }
    }
    Ok(())
}

fn is_xml_or_rels_part(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".xml") || lower.ends_with(".rels")
}

/// Reads a bounded binary part from the ZIP archive.
///
/// The read is capped one byte past the part's declared size, so a spoofed (e.g. zero) header
/// size cannot inflate more than that; a part whose decompressed length differs from its
/// declared size is rejected. Distinct parts are charged once to [`MAX_OOXML_UNCOMPRESSED_BYTES`],
/// and every read (including re-reads) is charged to [`MAX_OOXML_TOTAL_READ_BYTES`] so repeated
/// references to the same part cannot amplify inflation beyond the archive budget.
pub fn read_zip_bytes(archive: &mut BoundedZipArchive<'_>, part: &str) -> Result<Vec<u8>, String> {
    validate_zip_entry_name(part)?;
    let already_counted = archive.counted_parts.contains(part);
    let limits = archive.limits;
    let remaining = limits.total.saturating_sub(archive.decompressed_bytes);
    let remaining_total = (limits.total * 2).saturating_sub(archive.total_read_bytes);
    let file = archive
        .archive
        .by_name(part)
        .map_err(|_| format!("Missing Office package part: {part}"))?;
    let declared = file.size();
    let limit = (limits.part)(part);
    if declared > limit as u64 {
        return Err(format!(
            "Office package part {part} exceeds the {limit}-byte limit."
        ));
    }
    if !already_counted && declared > remaining {
        return Err(format!(
            "Office package exceeds the {}-byte uncompressed-size limit.",
            limits.total
        ));
    }
    if declared > remaining_total {
        return Err(format!(
            "Office package exceeds the {}-byte cumulative read limit.",
            limits.total * 2
        ));
    }
    let mut buf = Vec::with_capacity((declared as usize).min(4 * 1024 * 1024));
    let mut file = file.take(declared + 1);
    loop {
        let read = (&mut file)
            .take(READ_BYTES)
            .read_to_end(&mut buf)
            .map_err(|e| format!("Failed reading Office part {part}: {e}"))?;
        if has_cells(part) {
            crate::progress::add(read)?;
        }
        if read < READ_BYTES as usize {
            break;
        }
    }
    let actual = buf.len() as u64;
    archive.total_read_bytes = archive.total_read_bytes.saturating_add(actual);
    if actual != declared {
        return Err(format!(
            "Office package part {part} decompressed size does not match its declared size."
        ));
    }
    if !already_counted {
        archive.decompressed_bytes += actual;
        archive.counted_parts.insert(part.to_owned());
    }
    Ok(buf)
}

/// Reads and UTF-8 decodes a bounded XML/text part, enforcing the limit on characters.
pub fn read_zip_text(archive: &mut BoundedZipArchive<'_>, part: &str) -> Result<String, String> {
    let limit = archive.limits.text;
    let too_long =
        || format!("Office package XML part {part} exceeds the {limit}-character text limit.");
    let bytes = read_zip_bytes(archive, part)?;
    if bytes.len() > limit * 4 {
        return Err(too_long());
    }
    let text = decode_utf8(&bytes)?;
    if text.len() > limit && text.chars().count() > limit {
        return Err(too_long());
    }
    Ok(text)
}

pub fn try_read_zip_text(
    archive: &mut BoundedZipArchive<'_>,
    part: &str,
) -> Result<Option<String>, String> {
    if !archive.contains_part(part) {
        return Ok(None);
    }
    read_zip_text(archive, part).map(Some)
}

pub fn decode_utf8(bytes: &[u8]) -> Result<String, String> {
    let s = std::str::from_utf8(bytes).map_err(|e| format!("Invalid UTF-8 text: {e}"))?;
    Ok(s.strip_prefix('\u{feff}').unwrap_or(s).to_owned())
}

/// The same for bytes that are not needed any more, which can be a gigabyte.
pub fn into_utf8(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.starts_with("\u{feff}".as_bytes()) {
        return decode_utf8(&bytes);
    }
    String::from_utf8(bytes).map_err(|e| format!("Invalid UTF-8 text: {}", e.utf8_error()))
}

pub fn local_tag_name(raw: &str) -> String {
    raw.rsplit(':').next().unwrap_or(raw).to_owned()
}

pub fn unescape_xml_str(raw: &str) -> String {
    quick_xml::escape::unescape(raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.to_owned())
}

pub fn decode_xml_text(t: &quick_xml::events::BytesText<'_>) -> String {
    let raw = t.xml10_content();
    quick_xml::escape::unescape(&raw)
        .map(|c| c.into_owned())
        .unwrap_or_else(|_| raw.into_owned())
}

pub fn decode_general_ref(g: &quick_xml::events::BytesRef<'_>) -> String {
    let content = g.xml10_content();
    let raw = format!("&{content};");
    quick_xml::escape::unescape(&raw)
        .map(|c| c.into_owned())
        .unwrap_or(raw)
}

pub fn normalize_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_ws = false;
    for ch in value.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                prev_ws = true;
            }
        } else {
            if prev_ws {
                out.push(' ');
                prev_ws = false;
            }
            out.push(ch);
        }
    }
    out
}

pub fn normalize_zip_path(input: &str) -> String {
    let replaced = input.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in replaced.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

pub fn relationship_part_path(owner_part: &str) -> String {
    if owner_part.is_empty() {
        return "_rels/.rels".to_owned();
    }
    let normalized = normalize_zip_path(owner_part);
    match normalized.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{normalized}.rels"),
    }
}

pub fn resolve_relationship_target(owner_part: &str, target: &str) -> String {
    if let Some(stripped) = target.strip_prefix('/') {
        return normalize_zip_path(stripped);
    }
    let normalized_owner = normalize_zip_path(owner_part);
    match normalized_owner.rsplit_once('/') {
        Some((dir, _)) => normalize_zip_path(&format!("{dir}/{target}")),
        None => normalize_zip_path(target),
    }
}

pub fn read_relationships(
    archive: &mut BoundedZipArchive<'_>,
    owner_part: &str,
) -> Result<BTreeMap<String, OoxmlRelationship>, String> {
    let rels_path = relationship_part_path(owner_part);
    let Some(xml) = try_read_zip_text(archive, &rels_path)? else {
        return Ok(BTreeMap::new());
    };
    let mut map = BTreeMap::new();
    let mut reader = Reader::from_str(&xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e))
                if local_tag_name(e.name().as_ref()) == "Relationship" =>
            {
                let mut id = None;
                let mut rel_type = None;
                let mut target = None;
                let mut target_mode = None;
                for attr in e.attributes().flatten() {
                    let k = local_tag_name(attr.key.as_ref());
                    let v = unescape_xml_str(&attr.value);
                    match k.as_str() {
                        "Id" => id = Some(v),
                        "Type" => rel_type = Some(v),
                        "Target" => target = Some(v),
                        "TargetMode" => target_mode = Some(v),
                        _ => {}
                    }
                }
                if let (Some(id), Some(rel_type), Some(target)) = (id, rel_type, target)
                    && target_mode.as_deref() != Some("External")
                {
                    map.insert(
                        id.clone(),
                        OoxmlRelationship {
                            id,
                            rel_type,
                            target,
                            target_mode,
                        },
                    );
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(format!("Relationships XML parse error ({rels_path}): {e}")),
            _ => {}
        }
        buf.clear();
    }
    Ok(map)
}

pub fn detect_media_mime(bytes: &[u8], filename: &str) -> String {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return "image/png".to_owned();
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return "image/jpeg".to_owned();
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif".to_owned();
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp".to_owned();
    }
    if bytes.starts_with(b"BM") {
        return "image/bmp".to_owned();
    }
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("emf") => "image/emf",
        Some("wmf") => "image/wmf",
        _ => "application/octet-stream",
    }
    .to_owned()
}

pub fn read_media(
    archive: &mut BoundedZipArchive<'_>,
    prefix: &str,
    filter: Option<&BTreeSet<String>>,
) -> Result<Vec<OoxmlMedia>, String> {
    let mut names: Vec<String> = archive_file_names(archive)
        .into_iter()
        .filter(|n| {
            n.starts_with(prefix)
                && !n.ends_with('/')
                && filter.is_none_or(|set| set.contains(n.as_str()))
        })
        .collect();
    names.sort();
    names.dedup();
    let mut media = Vec::new();
    for name in names {
        let bytes = read_zip_bytes(archive, &name)?;
        let mime_type = detect_media_mime(&bytes, &name);
        media.push(OoxmlMedia {
            path: name,
            mime_type,
            size_bytes: bytes.len(),
            sha256: sha256_hex(&bytes),
        });
    }
    Ok(media)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    #[test]
    fn large_sheets_open_as_workbooks_unless_they_are_bombs() {
        let package = |name: &str, content: &[u8]| {
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            writer
                .start_file(name, SimpleFileOptions::default())
                .unwrap();
            writer.write_all(content).unwrap();
            writer.finish().unwrap().into_inner()
        };
        let mut cells = String::new();
        for row in 0.. {
            if cells.len() > MAX_OOXML_ENTRY_BYTES {
                break;
            }
            cells.push_str(&format!(
                "<row r=\"{row}\"><c r=\"A{row}\"><v>0</v></c></row>"
            ));
        }
        let sheet = package("xl/worksheets/sheet1.xml", cells.as_bytes());
        assert!(open_bounded_zip(&sheet).is_err());
        let mut archive = open_workbook_zip(&sheet).unwrap();
        let read = read_zip_bytes(&mut archive, "xl/worksheets/sheet1.xml").unwrap();
        assert_eq!(read.len(), cells.len());

        let spaces = vec![b' '; MAX_OOXML_ENTRY_BYTES + 1];
        let bomb = package("xl/worksheets/sheet1.xml", &spaces);
        assert!(open_workbook_zip(&bomb).unwrap_err().contains("far more"));
        let other = package("xl/media/image1.png", &spaces);
        assert!(open_workbook_zip(&other).unwrap_err().contains("limit"));
    }

    #[test]
    fn repeated_reads_enforce_cumulative_total_read_cap() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file("word/media/a.bin", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"abcdef").unwrap();
        let bytes = writer.finish().unwrap().into_inner();

        let mut archive = open_bounded_zip(&bytes).unwrap();
        archive.total_read_bytes = (MAX_OOXML_TOTAL_READ_BYTES as u64) - 10;

        assert_eq!(
            read_zip_bytes(&mut archive, "word/media/a.bin").unwrap(),
            b"abcdef"
        );
        assert_eq!(archive.decompressed_bytes(), 6);
        assert_eq!(
            archive.total_read_bytes,
            (MAX_OOXML_TOTAL_READ_BYTES as u64) - 4
        );

        let err = read_zip_bytes(&mut archive, "word/media/a.bin")
            .expect_err("second read exceeding cumulative cap must fail");
        assert!(
            err.contains("cumulative read limit"),
            "unexpected error: {err}"
        );
        assert_eq!(archive.decompressed_bytes(), 6);
    }
}
