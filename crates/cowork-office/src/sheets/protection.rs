//! Protection of sheets and workbooks: what stays allowed, and how their passwords are kept.
//!
//! Protection guards against mistakes. It hides nothing, since the file itself can be read.

use sha2::{Digest, Sha256, Sha384, Sha512};

use super::model::Area;
use super::xlsx::areas;
use super::xml::Element;

/// How often a new password is hashed, as Excel does it.
const SPINS: u32 = 100_000;
/// Files may ask for more than this, which would take minutes.
const MAX_SPINS: u32 = 2_000_000;
/// Characters in a password.
pub const MAX_PASSWORD: usize = 255;
const MAX_RANGES: usize = 1_000;

/// What a sheet can allow while it is protected: its name in operations, its name in the file, and
/// whether it is forbidden when the file does not say.
pub const PARTS: [(&str, &str, bool); 15] = [
    ("select_locked", "selectLockedCells", false),
    ("select_unlocked", "selectUnlockedCells", false),
    ("format_cells", "formatCells", true),
    ("format_columns", "formatColumns", true),
    ("format_rows", "formatRows", true),
    ("insert_columns", "insertColumns", true),
    ("insert_rows", "insertRows", true),
    ("insert_links", "insertHyperlinks", true),
    ("delete_columns", "deleteColumns", true),
    ("delete_rows", "deleteRows", true),
    ("sort", "sort", true),
    ("filter", "autoFilter", true),
    ("pivot_tables", "pivotTables", true),
    ("objects", "objects", false),
    ("scenarios", "scenarios", false),
];

/// A password as a file keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Password {
    /// The checksum of older programs, which many texts share.
    Short(u16),
    Salted {
        algorithm: String,
        hash: Vec<u8>,
        salt: Vec<u8>,
        spins: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Protection {
    pub password: Option<Password>,
    /// Names from `PARTS`.
    pub allowed: Vec<&'static str>,
}

impl Protection {
    pub fn allows(&self, part: &str) -> bool {
        self.allowed.contains(&part)
    }
}

/// Cells that can be changed although their sheet is protected.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EditRange {
    pub name: String,
    pub areas: Vec<Area>,
    pub has_password: bool,
}

/// Whether sheets can be added, moved, renamed, and deleted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkbookLock {
    pub structure: bool,
    pub password: Option<Password>,
}

fn spin<D: Digest>(password: &str, salt: &[u8], spins: u32) -> Vec<u8> {
    let text: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut hash = D::new().chain_update(salt).chain_update(text).finalize();
    for round in 0..spins {
        hash = (D::new().chain_update(&hash))
            .chain_update(round.to_le_bytes())
            .finalize();
    }
    hash.to_vec()
}

fn short_hash(password: &str) -> u16 {
    let turn = |hash: u16| (hash >> 14 & 1) | (hash << 1 & 0x7FFF);
    let bytes: Vec<u8> = password.chars().map(|c| c as u32 as u8).collect();
    let hash = (bytes.iter().rev()).fold(0, |hash, byte| turn(hash ^ u16::from(*byte)));
    hash ^ bytes.len() as u16 ^ 0xCE4B
}

impl Password {
    pub fn new(password: &str) -> Result<Self, String> {
        if password.encode_utf16().count() > MAX_PASSWORD {
            return Err(format!("A password has at most {MAX_PASSWORD} characters."));
        }
        let salt = uuid::Uuid::new_v4().as_bytes().to_vec();
        Ok(Self::Salted {
            algorithm: "SHA-512".into(),
            hash: spin::<Sha512>(password, &salt, SPINS),
            salt,
            spins: SPINS,
        })
    }

    /// Whether a text is this password.
    pub fn fits(&self, text: &str) -> Result<bool, String> {
        match self {
            Self::Short(hash) => Ok(short_hash(text) == *hash),
            Self::Salted {
                algorithm,
                hash,
                salt,
                spins,
            } => {
                let make = match algorithm.as_str() {
                    "SHA-512" => spin::<Sha512>,
                    "SHA-384" => spin::<Sha384>,
                    "SHA-256" => spin::<Sha256>,
                    _ => {
                        return Err("The password is kept in a way that cannot be checked here. Remove the protection in Excel.".into());
                    }
                };
                if *spins > MAX_SPINS {
                    return Err(
                        "Checking the password would take too long. Remove the protection in Excel."
                            .into(),
                    );
                }
                Ok(
                    text.encode_utf16().count() <= MAX_PASSWORD
                        && make(text, salt, *spins) == *hash,
                )
            }
        }
    }

    /// Reads a password from its attributes, which have longer names in the workbook.
    fn read(e: &Element, names: &[&str; 5]) -> Option<Self> {
        let base64 = |name: &str| {
            let text = e.attr(name)?;
            data_encoding::BASE64.decode(text.trim().as_bytes()).ok()
        };
        let [algorithm, hash, salt, spins, short] = names;
        if let Some(algorithm) = e.attr(algorithm) {
            return Some(Self::Salted {
                algorithm,
                hash: base64(hash).unwrap_or_default(),
                salt: base64(salt).unwrap_or_default(),
                spins: e
                    .index(spins)
                    .map_or(0, |s| s.min(u32::MAX as usize) as u32),
            });
        }
        let short = e.attr(short).filter(|p| !p.trim().is_empty())?;
        // Zero means that there is none.
        let short = u16::from_str_radix(short.trim(), 16).unwrap_or(u16::MAX);
        (short != 0).then_some(Self::Short(short))
    }

    /// Writes a password in place of the one that was there.
    fn write(password: Option<&Self>, e: &mut Element, names: &[&str; 5]) {
        names.iter().for_each(|name| e.remove_attr(name));
        let [algorithm, hash, salt, spins, short] = names;
        match password {
            None => {}
            Some(Self::Short(own)) => e.set_attr(short, &format!("{own:04X}")),
            Some(Self::Salted {
                algorithm: own,
                hash: own_hash,
                salt: own_salt,
                spins: own_spins,
            }) => {
                e.set_attr(algorithm, own);
                e.set_attr(hash, &data_encoding::BASE64.encode(own_hash));
                e.set_attr(salt, &data_encoding::BASE64.encode(own_salt));
                e.set_attr(spins, &own_spins.to_string());
            }
        }
    }
}

const SHEET: [&str; 5] = [
    "algorithmName",
    "hashValue",
    "saltValue",
    "spinCount",
    "password",
];
const WORKBOOK: [&str; 5] = [
    "workbookAlgorithmName",
    "workbookHashValue",
    "workbookSaltValue",
    "workbookSpinCount",
    "workbookPassword",
];

/// The protection of a sheet, from the root of its part.
pub fn read_protection(root: &Element) -> Option<Protection> {
    let e = root.child("sheetProtection")?;
    e.flag("sheet", false).then(|| Protection {
        password: Password::read(e, &SHEET),
        allowed: (PARTS.iter())
            .filter(|(_, name, is_forbidden)| !e.flag(name, *is_forbidden))
            .map(|part| part.0)
            .collect(),
    })
}

/// The element that protects a sheet.
pub fn write_protection(prefix: &str, protection: &Protection) -> Element {
    let mut e = Element::new(format!("{prefix}sheetProtection"));
    Password::write(protection.password.as_ref(), &mut e, &SHEET);
    e.set_attr("sheet", "1");
    for (part, name, is_forbidden) in PARTS {
        if protection.allows(part) == is_forbidden {
            e.set_attr(name, if is_forbidden { "0" } else { "1" });
        }
    }
    e
}

pub fn read_edit_ranges(root: &Element) -> Vec<EditRange> {
    let list = root.child("protectedRanges").into_iter();
    list.flat_map(|l| l.all("protectedRange"))
        .take(MAX_RANGES)
        .map(|e| EditRange {
            name: e.attr("name").unwrap_or_default(),
            areas: areas(&e.attr("sqref").unwrap_or_default()),
            has_password: Password::read(e, &SHEET).is_some()
                || e.attr("securityDescriptor").is_some(),
        })
        .collect()
}

/// The entry of cells that can be changed on a protected sheet.
pub fn write_edit_range(
    prefix: &str,
    name: &str,
    area: Area,
    password: Option<&Password>,
) -> Element {
    let mut e = Element::new(format!("{prefix}protectedRange"));
    Password::write(password, &mut e, &SHEET);
    e.with("sqref", area).with("name", name)
}

/// The lock of a workbook, from the root of its main part.
pub fn read_lock(root: &Element) -> WorkbookLock {
    let Some(e) = root.child("workbookProtection") else {
        return WorkbookLock::default();
    };
    WorkbookLock {
        structure: e.flag("lockStructure", false),
        password: Password::read(e, &WORKBOOK),
    }
}

/// Puts a lock into the element of a workbook, which can also hold other settings.
pub fn write_lock(e: &mut Element, lock: &WorkbookLock) {
    Password::write(lock.password.as_ref(), e, &WORKBOOK);
    if lock.structure {
        e.set_attr("lockStructure", "1");
    } else {
        e.remove_attr("lockStructure");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sheets::xml::Document;

    #[test]
    fn passwords_are_checked_as_excel_keeps_them() {
        // The checksum of "test" and the hash of "password" are the ones that Excel writes.
        assert_eq!(short_hash("test"), 0xCBEB);
        assert!(Password::Short(0xCBEB).fits("test").unwrap());
        assert!(!Password::Short(0xCBEB).fits("Test").unwrap());
        let new = Password::new("Sommer \u{e4}").unwrap();
        assert!(new.fits("Sommer \u{e4}").unwrap());
        assert!(!new.fits("sommer \u{e4}").unwrap());
        assert!(!new.fits(&"x".repeat(300)).unwrap());
        assert!(Password::new(&"x".repeat(256)).is_err());
        let slow = Password::Salted {
            algorithm: "SHA-512".into(),
            hash: Vec::new(),
            salt: Vec::new(),
            spins: u32::MAX,
        };
        assert!(slow.fits("a").is_err());
    }

    #[test]
    fn protection_is_read_as_it_was_written() {
        let own = Protection {
            password: Some(Password::new("a").unwrap()),
            allowed: vec!["select_unlocked", "format_cells", "sort"],
        };
        let e = write_protection("", &own);
        let root = Element::new("worksheet").with_child(e);
        assert_eq!(read_protection(&root), Some(own));
        let old = Document::parse(
            r#"<w><sheetProtection password="CBEB" sheet="1" objects="1"/><protectedRanges><protectedRange name="In" sqref="A1 B2:C3"/><protectedRange password="1" name="P" sqref="D1"/></protectedRanges></w>"#,
        )
        .unwrap();
        let read = read_protection(&old.root).unwrap();
        assert_eq!(read.password, Some(Password::Short(0xCBEB)));
        assert_eq!(
            read.allowed,
            ["select_locked", "select_unlocked", "scenarios"]
        );
        let ranges = read_edit_ranges(&old.root);
        assert_eq!((ranges[0].areas.len(), ranges[0].has_password), (2, false));
        assert!(ranges[1].has_password);
        let off = Document::parse(r#"<w><sheetProtection sheet="0"/></w>"#).unwrap();
        assert_eq!(read_protection(&off.root), None);
    }
}
