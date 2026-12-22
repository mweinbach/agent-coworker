//! Macros come along, and so do the buttons that run them.

use std::io::Write as _;

use super::*;
use crate::vba::tests::with_form;

fn packed(project: &[u8]) -> Vec<u8> {
    let mut data = (project.len() as u32).to_le_bytes().to_vec();
    let mut packer = flate2::write::ZlibEncoder::new(&mut data, flate2::Compression::default());
    packer.write_all(project).unwrap();
    packer.finish().unwrap();
    data
}

/// A slide with a button that runs a macro.
fn with_button(macros: Option<Vec<u8>>) -> File {
    let mut data = longs(&[0, 0]);
    data.extend([1, 0, 0, 0, 0xff, 0, 0, 0]);
    let button = list(4082, &[atom(4083, &data), string(2, "Module1.Hello")]);
    let shape = Shape::new(1, 0x801, [100, 100, 700, 700]).holds(button);
    let mut made = file(vec![page(256, 16, Vec::new(), &[shape.write()])]);
    made.macros = macros;
    made
}

const RUN: &str = r#"action="ppaction://macro?name=Module1.Hello""#;

#[test]
fn macros_and_their_buttons_come_along() {
    let project = with_form();
    for object in [
        atom_of(4113, 1, &packed(&project)),
        atom_of(4113, 0, &project),
    ] {
        let (mut deck, notes) = open(&with_button(Some(object)));
        assert_eq!(notes, Vec::<String>::new());
        assert!(deck.has_macros());
        let own = deck.package.bytes("ppt/vbaProject.bin").unwrap();
        assert_eq!(
            &own[..],
            crate::vba::extract_project(&project).unwrap().unwrap()
        );
        let slide = source(&deck, "ppt/slides/slide1.xml");
        assert!(slide.contains(RUN), "{slide}");

        assert!(deck.clone().set_file_kind("Deck.pptx").is_err());
        for (name, kind) in [
            (
                "Deck.pptm",
                "ms-powerpoint.presentation.macroEnabled.main+xml",
            ),
            ("Deck.ppsm", "ms-powerpoint.slideshow.macroEnabled.main+xml"),
        ] {
            deck.fit_file_kind(name).unwrap();
            let own = deck.package.content_type("ppt/presentation.xml").unwrap();
            assert!(own.ends_with(kind), "{own}");
            assert!(deck.has_macros());
        }
        // A name for files without macros leaves them out, and what named them.
        deck.fit_file_kind("Deck.PPSX").unwrap();
        let deck = Deck::open(&deck.save().unwrap()).unwrap();
        assert_sound(&deck);
        assert!(!deck.has_macros());
        let own = deck.package.content_type("ppt/presentation.xml").unwrap();
        assert!(own.ends_with("presentationml.slideshow.main+xml"), "{own}");
        let slide = source(&deck, "ppt/slides/slide1.xml");
        assert!(
            !slide.contains("macro") && slide.contains("noaction"),
            "{slide}"
        );
        assert!(!source(&deck, "[Content_Types].xml").contains("vba"));
        assert!(!source(&deck, "ppt/_rels/presentation.xml.rels").contains("vba"));
    }
}

#[test]
fn damaged_macros_are_left_out_and_the_slides_still_open() {
    let whole = atom_of(4113, 1, &packed(&with_form()));
    let mut short = whole.clone();
    short.truncate(200);
    for object in [
        atom_of(4113, 1, b"no"),
        atom_of(4113, 0, b"none"),
        short,
        atom(1, &[]),
    ] {
        let (deck, notes) = open(&with_button(Some(object)));
        assert!(!deck.has_macros());
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("macros are damaged"), "{notes:?}");
    }
    let (_, notes) = open(&with_button(None));
    assert_eq!(
        notes,
        ["Buttons for macros that are not in this file do nothing."]
    );
}

const SAMPLE: &str = "tests/fixtures/macros.ppt";

#[test]
#[ignore = "writes tests/fixtures/macros.ppt again"]
fn writes_the_sample() {
    use crate::sheets::vba::{ModuleKind, sample::project_bytes};
    let code = "Sub Hello()\nMsgBox \"Hello\"\nEnd Sub\n";
    let project = project_bytes(&[("Module1", ModuleKind::Standard, code)]).unwrap();
    let project = Some(atom_of(4113, 1, &packed(&project)));
    std::fs::write(SAMPLE, with_button(project).write()).unwrap();
}

#[test]
fn the_sample_has_macros() {
    let deck = convert(&std::fs::read(SAMPLE).unwrap()).unwrap().deck;
    assert!(deck.has_macros());
    assert!(source(&deck, "ppt/slides/slide1.xml").contains(RUN));
}
