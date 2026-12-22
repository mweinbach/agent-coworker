use std::io::{Cursor, Write as _};

use super::super::{Docx, fit_file_kind};
use super::commands::NOTES;
use super::fixture::*;
use crate::vba::tests::{add_project, entries, signed_properties, with_form};

fn text(docx: &Docx, part: &str) -> String {
    String::from_utf8(docx.package.read(part).unwrap().to_vec()).unwrap()
}

fn numbers(values: &[u16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// A shortcut: its keys, what kind of thing it does, and the four bytes that say which.
fn shortcut(keys: [u16; 2], kind: u16, what: [u16; 2]) -> Vec<u8> {
    numbers(&[0, 0, keys[0], keys[1], kind, what[0], what[1]])
}

fn list(kind: u8, items: &[Vec<u8>]) -> Vec<u8> {
    [
        &[kind][..],
        &(items.len() as u32).to_le_bytes(),
        &items.concat(),
    ]
    .concat()
}

/// The table of commands with two macros and a shortcut of each kind.
fn commands(toolbars: u16) -> Vec<u8> {
    let macro_of = |own: u16, shown: u16| {
        let mut out = vec![0x56, 0];
        out.extend(numbers(&[own, shown, 0xffff]));
        out.resize(24, 0);
        out
    };
    let terminated = |index: u16, name: &str| [numbers(&[index]), wide(name), vec![0, 0]].concat();
    [
        vec![0xff],
        list(1, &[macro_of(4, 1), macro_of(9, 0), macro_of(77, 0)]),
        list(2, &[vec![0; 4]]),
        list(
            3,
            &[
                shortcut([0x0341, 0x00ff], 0, [2, 4]),
                shortcut([0x0642, 0x0043], 0, [2, 9]),
                shortcut([0x0244, 0x00ff], 0, [0x2d << 3 | 1, 7]),
                shortcut([0x0245, 0x00ff], 1, [0x20ac, 0]),
                shortcut([0x0246, 0x00ff], 3, [0, 0]),
                shortcut([0x0247, 0x00ff], 0, [3, 0]),
                shortcut([0x0248, 0x00ff], 0, [2, 50]),
            ],
        ),
        vec![0x10],
        names(&[
            ("something else", &[1, 0]),
            ("Project.Module1.Hello", &[1, 0]),
        ]),
        [vec![0x11], numbers(&[2])].concat(),
        terminated(4, "PROJECT.MODULE1.HELLO"),
        terminated(9, "PROJECT.MODULE1.A<B"),
        [vec![0x12, 0, 0, 7], numbers(&[6, 12, 18, toolbars])].concat(),
        vec![0; 4],
    ]
    .concat()
}

fn document(commands: Vec<u8>) -> Maker {
    let mut doc = Maker::new();
    // Code for opening and closing the document.
    doc.settings[434] = 2 | 4;
    doc.table(24, commands);
    doc.para(BODY, 0, &[], &[("Words", &[])]);
    doc
}

fn convert(file: &[u8]) -> (Docx, Vec<String>) {
    let converted = super::super::to_docx(file).unwrap().unwrap();
    (Docx::open(&converted.bytes).unwrap(), converted.notes)
}

#[test]
fn macros_come_along_with_their_names_events_and_shortcuts() {
    let project = with_form();
    let file = add_project(&document(commands(0)).build(), "/Macros", &project);
    let (mut docx, notes) = convert(&file);
    assert_eq!(notes, [NOTES[3]]);
    assert!(docx.has_macros());
    let own = docx.package.read("word/vbaProject.bin").unwrap();
    assert!(entries(&own, "/") == entries(&project, "/"));

    let data = text(&docx, "word/vbaData.xml");
    let events = "<wne:docEvents><wne:eventDocOpen/><wne:eventDocClose/></wne:docEvents>";
    assert!(data.contains(events), "{data}");
    let named = r#"wne:macroName="PROJECT.MODULE1.HELLO" wne:name="Project.Module1.Hello""#;
    assert!(data.contains(named), "{data}");
    assert!(
        data.contains(r#"wne:name="PROJECT.MODULE1.A&lt;B""#),
        "{data}"
    );
    assert_eq!(data.matches("<wne:mcd ").count(), 2, "{data}");
    let keys = text(&docx, "word/customizations.xml");
    for wanted in [
        r#"<wne:keymap wne:kcmPrimary="0341"><wne:macro wne:macroName="PROJECT.MODULE1.HELLO"/>"#,
        r#"wne:kcmPrimary="0642" wne:kcmSecondary="0043"><wne:macro "#,
        r#"wne:kcmPrimary="0244"><wne:fci wne:fciIndex="002D" wne:swArg="0007"/>"#,
        r#"wne:kcmPrimary="0245"><wne:wch wne:val="000020AC"/>"#,
        r#"<wne:keymap wne:mask="1" wne:kcmPrimary="0246"/>"#,
    ] {
        assert!(keys.contains(wanted), "{wanted}\n{keys}");
    }
    assert_eq!(keys.matches("<wne:keymap ").count(), 5, "{keys}");
    for part in ["word/vbaData.xml", "word/customizations.xml"] {
        roxmltree::Document::parse(&text(&docx, part)).unwrap();
    }

    let kind = |docx: &Docx, part: &str| docx.package.type_of(part).unwrap_or_default();
    let main = "word/document.xml";
    assert_eq!(
        kind(&docx, main),
        "application/vnd.ms-word.document.macroEnabled.main+xml"
    );
    assert_eq!(
        kind(&docx, "word/vbaProject.bin"),
        "application/vnd.ms-office.vbaProject"
    );
    assert_eq!(
        docx.package.rels("word/vbaProject.bin")[0].kind,
        "wordVbaData"
    );

    let whole = docx.save().unwrap();
    assert!(
        docx.set_file_kind("New.docx")
            .unwrap_err()
            .contains(".docm")
    );
    assert!(fit_file_kind(whole.clone(), "New.docm").unwrap() == whole);

    // Without them it is a document like any other.
    let plain = Docx::open(&fit_file_kind(whole, "New.DOCX").unwrap()).unwrap();
    let error = plain.clone().set_file_kind("New.docm").unwrap_err();
    assert!(error.contains(".docx"), "{error}");
    assert!(!plain.has_macros());
    assert!(kind(&plain, main).ends_with("wordprocessingml.document.main+xml"));
    let left: Vec<&str> = plain.package.names().collect();
    for gone in ["vba", "customizations"] {
        assert!(!left.iter().any(|name| name.contains(gone)), "{left:?}");
        assert!(!text(&plain, "[Content_Types].xml").contains(gone));
        assert!(!text(&plain, "word/_rels/document.xml.rels").contains(gone));
    }
    assert!(plain.package.has("word/styles.xml"));
}

#[test]
fn what_macros_lose_is_said() {
    let doc = add_project(&document(commands(2)).build(), "/Macros", &with_form());
    let mut signed = cfb::CompoundFile::open(Cursor::new(doc)).unwrap();
    signed
        .create_stream("/\u{5}DocumentSummaryInformation")
        .unwrap()
        .write_all(&signed_properties())
        .unwrap();
    signed.flush().unwrap();
    let mut file = signed.into_inner().into_inner();
    assert_eq!(convert(&file).1, NOTES[1..]);

    // A document still opens when its macros are damaged.
    let name: Vec<u8> = "dir".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut entry = name.clone();
    entry.resize(64, 0);
    let at = memchr::memmem::find(&file, &entry).unwrap();
    // The size of the stream, which no file has room for.
    file[at + 120..at + 124].fill(0x7f);
    let (docx, notes) = convert(&file);
    assert_eq!(notes, [NOTES[0]]);
    assert!(!docx.has_macros());
    assert_eq!(
        convert(&document(commands(2)).build()).1,
        Vec::<String>::new()
    );
}

#[test]
fn damaged_commands_never_stop_the_document_from_opening() {
    let whole = commands(1);
    let project = with_form();
    let mut seed = 0x2545_f491_u32;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for round in 0..150 {
        let mut table = whole.clone();
        table.truncate(random() % (whole.len() + 1));
        for _ in 0..round % 5 {
            if !table.is_empty() {
                let at = random() % table.len();
                table[at] = [0, 0xff, random() as u8][random() % 3];
            }
        }
        let file = add_project(&document(table).build(), "/Macros", &project);
        let (docx, _) = convert(&file);
        assert!(docx.has_macros());
        for part in ["word/vbaData.xml", "word/customizations.xml"] {
            if docx.package.has(part) {
                roxmltree::Document::parse(&text(&docx, part)).unwrap();
            }
        }
    }
}

const SAMPLE: &str = "tests/fixtures/macros.doc";

#[test]
#[ignore = "writes tests/fixtures/macros.doc again"]
fn writes_the_sample() {
    use crate::sheets::vba::{ModuleKind, sample::project_bytes};
    let code = "Sub Hello()\nMsgBox \"Hello\"\nEnd Sub\n";
    let project = project_bytes(&[("Module1", ModuleKind::Standard, code)]).unwrap();
    let mut doc = Maker::new();
    doc.table(24, commands(0));
    doc.para(BODY, 0, &[], &[("The plan", &[])]);
    std::fs::write(SAMPLE, add_project(&doc.build(), "/Macros", &project)).unwrap();
}

#[test]
fn the_sample_has_macros() {
    let (docx, _) = convert(&std::fs::read(SAMPLE).unwrap());
    assert!(docx.has_macros() && docx.package.has("word/customizations.xml"));
}
