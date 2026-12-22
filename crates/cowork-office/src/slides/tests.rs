use super::*;
use crate::render::{RasterOptions, encode_png, rasterize};

/// Draws every slide of `COWORK_SLIDES_IN` into the folder `COWORK_SLIDES_OUT` for checking by eye.
#[test]
#[ignore = "writes pictures for manual review"]
fn draws_a_file_for_review() {
    let (Ok(input), Ok(output)) = (
        std::env::var("COWORK_SLIDES_IN"),
        std::env::var("COWORK_SLIDES_OUT"),
    ) else {
        return;
    };
    let bytes = std::fs::read(input).unwrap();
    let laid_out = layout(&bytes, "deck.pptx", PageSelection::ALL).unwrap();
    for note in &laid_out.notes {
        println!("note: {note}");
    }
    for page in &laid_out.pages {
        let options = RasterOptions {
            scale: 100.0 / 72.0,
            ..RasterOptions::default()
        };
        let png = encode_png(&rasterize(&page.page, options).unwrap()).unwrap();
        std::fs::write(format!("{output}/{:03}.png", page.index + 1), png).unwrap();
    }
}
