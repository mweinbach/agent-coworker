//! What the tests of all these formats need, and what is the same for them.

use super::super::Docx;
use super::super::layout::{Cache, Options, lay_out};
use super::*;

/// The words, with a line for each paragraph.
pub fn words(xml: &str) -> String {
    let mut out = String::new();
    for paragraph in xml.split("</w:p>") {
        for text in paragraph.split("<w:t xml:space=\"preserve\">").skip(1) {
            out.push_str(text.split("</w:t>").next().unwrap());
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

/// The part before some text, from the last place where something opens.
pub fn around<'a>(xml: &'a str, text: &str, open: &str) -> &'a str {
    let at = xml.find(&format!(">{text}<")).expect("the text");
    let start = xml[..at].rfind(open).expect("something around it");
    &xml[start..at]
}

pub fn drawn(bytes: &[u8]) -> usize {
    let made = to_docx(bytes).unwrap().unwrap();
    let docx = Docx::open(&made.bytes).unwrap();
    let pages = lay_out(&docx, Options::default(), &mut Cache::default()).unwrap();
    pages.total
}

/// A gray picture.
pub fn png(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&vec![128; (width * height) as usize])
        .unwrap();
    writer.finish().unwrap();
    out
}

#[test]
fn only_files_of_these_formats_are_converted() {
    assert!(to_docx(b"plain").is_none());
    assert!(to_docx(b"PK\x03\x04").is_none());
    for bytes in [br"{\rtf1}".as_slice(), br"{\rtf1"] {
        assert!(drawn(bytes) >= 1);
    }
    let made = to_docx(br"{\rtf1 x}").unwrap().unwrap();
    assert!(
        to_docx(&made.bytes).is_none(),
        "a Word file is not converted"
    );
}
