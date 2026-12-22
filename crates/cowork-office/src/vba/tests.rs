use std::io::{Cursor, Read as _, Write as _};

use super::*;
use crate::sheets::vba::{ModuleKind, parse_project, sample::project_bytes};

type Entries = Vec<(String, uuid::Uuid, u32, Option<Vec<u8>>)>;

/// All that is below a folder of a compound file.
pub fn entries(bytes: &[u8], folder: &str) -> Entries {
    let mut file = cfb::CompoundFile::open_strict(Cursor::new(bytes)).unwrap();
    let list: Vec<_> = file.walk_storage(folder).unwrap().skip(1).collect();
    list.into_iter()
        .map(|entry| {
            let data = entry.is_stream().then(|| {
                let mut out = Vec::new();
                let mut stream = file.open_stream(entry.path()).unwrap();
                stream.read_to_end(&mut out).unwrap();
                out
            });
            let path = entry.path().to_str().unwrap();
            let path = path[folder.len()..].trim_start_matches('/').to_owned();
            (path, *entry.clsid(), entry.state_bits(), data)
        })
        .collect()
}

/// Puts a project into a folder of an older file.
pub fn add_project(file: &[u8], folder: &str, project: &[u8]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::open(Cursor::new(file.to_vec())).unwrap();
    file.create_storage_all(folder).unwrap();
    for (path, clsid, state, data) in entries(project, "/") {
        let path = format!("{folder}/{path}");
        match data {
            Some(data) => file.create_stream(&path).unwrap().write_all(&data).unwrap(),
            None => {
                file.create_storage(&path).unwrap();
                file.set_storage_clsid(&path, clsid).unwrap();
            }
        }
        file.set_state_bits(&path, state).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

/// The start of a stream of properties with a signature in it.
pub fn signed_properties() -> Vec<u8> {
    let mut out = vec![0; 44];
    for number in [48_u32, 24, 1, 0x18, 16, 0x41, 4] {
        out.extend(number.to_le_bytes());
    }
    out
}

fn older_file(project: &[u8], folder: &str, others: &[(&str, &[u8])]) -> Vec<u8> {
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    for (name, data) in others {
        file.create_stream(name).unwrap().write_all(data).unwrap();
    }
    file.flush().unwrap();
    add_project(&file.into_inner().into_inner(), folder, project)
}

/// A project with a form, whose folder has a class and a name that starts with a control
/// character.
pub fn with_form() -> Vec<u8> {
    let plain = project_bytes(&[
        ("Module1", ModuleKind::Standard, "Sub Hello()\nEnd Sub"),
        ("UserForm1", ModuleKind::Form, "Sub Click()\nEnd Sub"),
    ])
    .unwrap();
    let mut file = cfb::CompoundFile::open(Cursor::new(plain)).unwrap();
    file.create_stream("/VBA/_VBA_PROJECT")
        .unwrap()
        .write_all(b"compiled")
        .unwrap();
    file.create_storage("/UserForm1").unwrap();
    let class = uuid::Uuid::from_u128(0xc62a_69f0_16dc_11ce_9e98_00aa_0057_4a4f);
    file.set_storage_clsid("/UserForm1", class).unwrap();
    for (name, data) in [
        ("\u{3}VBFrame", &b"VERSION 5.00\r\n"[..]),
        ("f", &[7; 90]),
        ("o", &[9; 9_000]),
    ] {
        let path = format!("/UserForm1/{name}");
        file.create_stream(&path).unwrap().write_all(data).unwrap();
        file.set_state_bits(&path, 3).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

#[test]
fn a_project_in_an_older_file_becomes_a_part_of_a_newer_one() {
    let project = with_form();
    for (folder, own) in [
        ("/_VBA_PROJECT_CUR", "/Workbook"),
        ("/Macros", "/WordDocument"),
    ] {
        let old = older_file(&project, folder, &[(own, b"content")]);
        assert!(has_project(&old));
        let new = extract_project(&old).unwrap().unwrap();
        assert_eq!(entries(&new, "/"), entries(&project, "/"), "{folder}");
        assert_eq!(
            parse_project(&new).unwrap(),
            parse_project(&project).unwrap()
        );
        let version = cfb::CompoundFile::open(Cursor::new(&new[..]))
            .unwrap()
            .version();
        assert_eq!(version, cfb::Version::V3);
        // Doing it again changes nothing.
        assert_eq!(extract_project(&new).unwrap().unwrap(), new);
    }
}

#[test]
fn macros_of_an_embedded_file_are_not_those_of_the_file_around_it() {
    let project = with_form();
    let embedded = "/MBD0001/_VBA_PROJECT_CUR";
    let old = older_file(&project, embedded, &[("/Workbook", b"content")]);
    assert!(!has_project(&old));
    assert_eq!(extract_project(&old), Ok(None));
}

#[test]
fn damaged_files_are_refused_and_never_panic() {
    let old = older_file(&with_form(), "/Macros", &[("/WordDocument", b"content")]);
    assert!(extract_project(b"").is_err());
    assert!(extract_project(&old[..600]).is_err());
    let mut seed = 0x9e37_79b9_u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for _ in 0..3_000 {
        let mut bytes = old.clone();
        for _ in 0..1 + random() % 6 {
            let at = random() % bytes.len();
            bytes[at] = random() as u8;
        }
        if let Ok(Some(new)) = extract_project(&bytes) {
            assert!(extract_project(&new).unwrap().is_some());
            let _ = parse_project(&new);
        }
    }
}

#[test]
fn signatures_are_found_among_the_properties() {
    let properties = signed_properties();
    let name = "/\u{5}DocumentSummaryInformation";
    let signed = |data: &[u8]| is_signed(&older_file(&with_form(), "/Macros", &[(name, data)]));
    assert!(signed(&properties));
    let mut empty = properties.clone();
    let end = empty.len() - 4;
    empty[end..].fill(0);
    assert!(!signed(&empty) && !signed(b"") && !is_signed(b"x"));
    for end in 0..properties.len() {
        signed(&properties[..end]);
    }
}

#[test]
fn folders_without_end_are_refused() {
    let mut file = cfb::CompoundFile::open(Cursor::new(with_form())).unwrap();
    let mut path = String::new();
    for _ in 0..40 {
        path.push_str("/deeper");
        file.create_storage(&path).unwrap();
    }
    file.flush().unwrap();
    let bytes = file.into_inner().into_inner();
    assert_eq!(extract_project(&bytes), Err(TOO_LARGE.into()));
}
