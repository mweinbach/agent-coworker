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
    expect_like(area, name, made.as_ref(), first_difference);
}

/// As [`expect`], where `difference` says how the kept file differs from the new one, if it does.
pub(crate) fn expect_like(
    area: &str,
    name: &str,
    made: &[u8],
    difference: impl Fn(&[u8], &[u8]) -> Option<String>,
) {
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
    if let Some(difference) = difference(&kept, made) {
        panic!(
            "{} is out of date. Run with COWORK_WRITE_INTEROP_FIXTURE=1, and then the Blood tests.\n{difference}",
            path.display()
        );
    }
}

/// Where two files first differ, with some of what is there.
fn first_difference(kept: &[u8], made: &[u8]) -> Option<String> {
    if kept == made {
        return None;
    }
    let at = kept.iter().zip(made).take_while(|(a, b)| a == b).count();
    let around = |bytes: &[u8]| {
        let part = &bytes[at.saturating_sub(40)..bytes.len().min(at + 80)];
        String::from_utf8_lossy(part).into_owned()
    };
    Some(format!(
        "At byte {at}:\n  kept {:?}\n  made {:?}",
        around(kept),
        around(made)
    ))
}

/// As [`expect`] for a text, whose numbers may differ by `relative` of their size or by `absolute`. The mathematics of
/// another system can give another last digit.
pub(crate) fn expect_near(area: &str, name: &str, made: &str, relative: f64, absolute: f64) {
    expect_like(area, name, made.as_bytes(), |kept, made| {
        let texts = std::str::from_utf8(kept)
            .ok()
            .zip(std::str::from_utf8(made).ok());
        let is_near = texts.is_some_and(|(kept, made)| {
            let (mut kept, mut made) = (pieces(kept), pieces(made));
            loop {
                match (kept.next(), made.next()) {
                    (None, None) => return true,
                    (Some(a), Some(b)) if a == b => {}
                    (Some(a), Some(b)) => match (a.parse::<f64>(), b.parse::<f64>()) {
                        (Ok(a), Ok(b)) if (a - b).abs() <= absolute.max(a.abs() * relative) => {}
                        _ => return false,
                    },
                    _ => return false,
                }
            }
        });
        if is_near {
            None
        } else {
            first_difference(kept, made)
        }
    });
}

/// The numbers of a text, and what is between them.
fn pieces(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let is_number = rest.chars().next()?.is_ascii_digit();
        let end = if is_number {
            let digits =
                |from: usize| from + rest[from..].bytes().take_while(u8::is_ascii_digit).count();
            let mut end = digits(0);
            if rest[end..].starts_with('.') && digits(end + 1) > end + 1 {
                end = digits(end + 1);
            }
            if let Some(power) = rest[end..].strip_prefix(['e', 'E']) {
                let sign = usize::from(power.starts_with(['+', '-']));
                if digits(end + 1 + sign) > end + 1 + sign {
                    end = digits(end + 1 + sign);
                }
            }
            end
        } else {
            rest.find(|c: char| c.is_ascii_digit())
                .unwrap_or(rest.len())
        };
        let (piece, after) = rest.split_at(end);
        rest = after;
        Some(piece)
    })
}

#[test]
fn numbers_are_pieces_of_their_own() {
    let parts: Vec<&str> = pieces("[\"*#N/A,0.5\",-1.25E-7,3.x 2e]").collect();
    assert_eq!(
        parts,
        [
            "[\"*#N/A,",
            "0.5",
            "\",-",
            "1.25E-7",
            ",",
            "3",
            ".x ",
            "2",
            "e]"
        ]
    );
}

/// `expect` with a value as readable JSON.
pub(crate) fn expect_json(area: &str, name: &str, made: &impl serde::Serialize) {
    let mut text = serde_json::to_string_pretty(made).expect("JSON");
    text.push('\n');
    expect(area, name, text);
}
