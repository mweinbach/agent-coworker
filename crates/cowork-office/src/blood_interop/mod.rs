//! Writes what this crate gives for some files, for the tests of the Blood port in `blood/`. See
//! `docs/blood-office.md`.
//!
//! Each area is one file, so that several people can add to them at the same time. Set
//! `COWORK_WRITE_INTEROP_FIXTURE=1` to write the fixtures instead of comparing with them.

mod code_pages;
mod doc_edit;
mod doc_files;
mod doc_layout;
mod doc_odt;
mod doc_older;
mod doc_rtf;
mod doc_session;
mod documents;
mod drawing;
mod fonts;
mod formulas;
mod macro_forms;
mod markdown;
mod office_files;
mod office_html;
mod pdf;
mod pictures;
mod presentations;
mod previews;
mod raster;
mod shaping;
mod sheet_drawings;
mod sheet_edit;
mod sheet_edit_drawings;
mod sheet_edit_macros;
mod sheet_edit_pivots;
mod sheet_files;
mod sheet_layout;
mod sheet_macros;
mod sheet_macros_drawings;
mod sheet_macros_lists;
mod sheet_macros_pivots;
mod sheet_macros_things;
mod sheet_model;
mod sheet_ods;
mod sheet_older;
mod sheet_parts;
mod sheet_pivots;
mod sheet_xls;
mod slide_edit;
mod slide_files;
mod slide_layout;
mod slide_motion;
mod slide_older;
mod slide_shows;
mod spreadsheet_files;
mod text;
mod vba;
mod vba_projects;
mod workbooks;
mod workbooks_edit;

use std::path::PathBuf;

/// Compares `made` with the fixture `area/name`, or writes the fixture when that was asked for.
pub(crate) fn expect(area: &str, name: &str, made: impl AsRef<[u8]>) {
    let made = made.as_ref();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop")
        .join(area)
        .join(name);
    if std::env::var_os("COWORK_WRITE_INTEROP_FIXTURE").is_some() {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("make the folder");
        std::fs::write(&path, made).expect("write the fixture");
        return;
    }
    let kept = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(
        kept == made,
        "{} is out of date. Run with COWORK_WRITE_INTEROP_FIXTURE=1, and then the Blood tests.",
        path.display()
    );
}

/// `expect` with a value as readable JSON.
pub(crate) fn expect_json(area: &str, name: &str, made: &impl serde::Serialize) {
    let mut text = serde_json::to_string_pretty(made).expect("JSON");
    text.push('\n');
    expect(area, name, text);
}
