//! Fixtures for the pivot tables and slicers of `blood/sheet_edit`, see [`super`].
//!
//! They work like those of [`super::sheet_edit`]: lists of operations in `cases.json`, written by
//! hand, and in `random.json`, written by the random tests of the Blood package. The workbooks are
//! texts with all parts, since they are what other programs write.

use std::panic::catch_unwind;

use serde_json::{Value as Json, json};

use super::expect;
use super::sheet_edit::{
    Known, Tidy, changed, folder, hash, lines, pack, parts_of, report_lines, show_report, tidy_file,
};
use crate::sheets::edit::{Edited, edit_xlsx, parse_ops};

const AREA: &str = "sheet_edit_pivots";

fn text(name: &str) -> String {
    let path = folder().join(AREA).join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The parts without the time at which the data was read.
fn timeless(bytes: &[u8], known: &Known) -> Tidy {
    let mut all = tidy_file(bytes, known);
    for line in all.values_mut().flatten() {
        if !line.starts_with("<pivotCacheDefinition") {
            continue;
        }
        if let Some((start, rest)) = line.split_once(" refreshedDate=\"") {
            let end = rest.split_once('"').unwrap().1;
            *line = format!("{start} refreshedDate=?{end}");
        }
    }
    all
}

/// The cases of a fixture, each with its workbook and calls.
fn cases(name: &str) -> Vec<(String, Vec<Json>)> {
    let all: Vec<Json> = serde_json::from_str(&text(name)).unwrap();
    all.into_iter()
        .map(|case| {
            let calls = case["calls"].as_array().unwrap().clone();
            (case["book"].as_str().unwrap().to_owned(), calls)
        })
        .collect()
}

/// Applies a list. Gives nothing where a test build of Rust stops at a check of its own.
fn apply(bytes: &[u8], ops: &Json) -> Option<Result<Edited, String>> {
    catch_unwind(|| parse_ops(ops).and_then(|ops| edit_xlsx(bytes, &ops))).ok()
}

/// An error without the values of a column, which Rust lists in another order each time.
fn told(error: String) -> String {
    match error.split_once(" has no value ") {
        Some((start, _)) => format!("{start} has no value"),
        None => error,
    }
}

/// The result of each call of a case, one after the other on the same workbook.
fn results(name: &str, calls: &[Json]) -> Json {
    let mut bytes = pack(&text(&format!("books/{name}.txt")));
    let known = Known::of(&parts_of(&bytes));
    let mut parts = timeless(&bytes, &known);
    let mut out = Vec::new();
    for ops in calls {
        let Some(made) = apply(&bytes, ops) else {
            out.push(Json::Null);
            break;
        };
        out.push(match made {
            Ok(edited) => {
                let now = timeless(&edited.bytes, &known);
                let mut report = show_report(&edited.report);
                report["parts"] = changed(&parts, &now);
                bytes = edited.bytes;
                parts = now;
                report
            }
            Err(error) => json!({ "error": told(error) }),
        });
    }
    json!(out)
}

/// The hash of what each call gave: its error, or its report and the whole file.
fn hashed_results(name: &str, calls: &[Json]) -> Json {
    let mut bytes = pack(&text(&format!("books/{name}.txt")));
    let known = Known::of(&parts_of(&bytes));
    let mut out = Vec::new();
    for ops in calls {
        let Some(made) = apply(&bytes, ops) else {
            out.push(Json::Null);
            break;
        };
        let text = match made {
            Err(error) => told(error),
            Ok(edited) => {
                bytes = edited.bytes;
                let mut text = report_lines(&show_report(&edited.report)).join("\n");
                for (name, lines) in timeless(&bytes, &known) {
                    text += &format!("\n@@ {name}\n{}", lines.join("\n"));
                }
                text
            }
        };
        if let Some(folder) = std::env::var_os("COWORK_SHOW_INTEROP") {
            let file = format!("{name}-{}.txt", hash(text.as_bytes()));
            std::fs::write(std::path::Path::new(&folder).join(file), &text).unwrap();
        }
        out.push(json!(hash(text.as_bytes())));
    }
    json!(out)
}

/// Makes the results of all cases of a fixture on a few threads.
fn made(name: &str, make: fn(&str, &[Json]) -> Json) -> Vec<Json> {
    let all = cases(name);
    let made = std::sync::Mutex::new(vec![Json::Null; all.len()]);
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((name, calls)) = all.get(i) else {
                        break;
                    };
                    let result = make(name, calls);
                    made.lock().unwrap()[i] = result;
                }
            });
        }
    });
    made.into_inner().unwrap()
}

#[test]
fn pivot_tables_and_slicers_change() {
    expect(AREA, "made_cases.json", lines(&made("cases.json", results)));
}

#[test]
fn random_lists_change_pivot_tables_and_slicers() {
    let made = made("random.json", hashed_results);
    expect(AREA, "made_random.json", lines(&made));
}
