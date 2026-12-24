//! Fixtures for `blood/sheet_layout`, see [`super`].

mod cases;
mod describe;

use std::io::{Cursor, Read as _, Write as _};
use std::sync::Arc;

use data_encoding::BASE64;
use serde_json::{Value as Json, json};

use self::describe::{BUNDLED_FAMILY, looks, round, steps};
use super::expect;
use crate::render::fonts::FontBook;
use crate::render::{LaidOut, PageSelection, Rect};
use crate::sheets::edit::{edit_xlsx, parse_ops};
use crate::sheets::html;
use crate::sheets::layout::{self, Metrics, SheetCanvas};
use crate::sheets::looks::Looks;
use crate::sheets::model::{Area, DrawingKind, FileKind, Style, Value, Workbook};
use crate::sheets::write::{new_theme, to_xlsx};

/// Whether this computer has the fonts that the fixtures were made with: Arial for what has no font of its own, and the
/// bundled one only from here.
fn has_fonts() -> bool {
    let name = |family: &str| FontBook::shared().face(family, false, false).family.clone();
    name("Arial") == "Arial" && name(BUNDLED_FAMILY) == BUNDLED_FAMILY
}

/// One case for each line, so that changes can be read.
fn expect_lines(name: &str, cases: &[Json]) {
    let lines: Vec<String> = cases.iter().map(ToString::to_string).collect();
    expect(
        "sheet_layout",
        name,
        format!("[\n{}\n]\n", lines.join(",\n")),
    );
}

/// Puts the bundled font in the place of all others.
fn with_own_font(bytes: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for i in 0..zip.len() {
        let mut part = zip.by_index(i).unwrap();
        let mut data = Vec::new();
        part.read_to_end(&mut data).unwrap();
        let name = part.name().unwrap().into_owned();
        out.start_file(&name, options).unwrap();
        if name.ends_with(".xml") {
            let mut text = String::from_utf8(data).unwrap();
            for name in ["Calibri Light", "Calibri", "Aptos Narrow", "Aptos", "Arial"] {
                text = text.replace(name, BUNDLED_FAMILY);
            }
            data = text.into_bytes();
        }
        out.write_all(&data).unwrap();
    }
    out.finish().unwrap().into_inner()
}

/// Edits that empty the cells below a merged one first, as merging refuses to hide something.
fn with_room(ops: &Json) -> Json {
    let mut all = Vec::new();
    for op in ops.as_array().unwrap() {
        if op["op"] == "merge" {
            let (sheet, area) = op["range"].as_str().unwrap().split_once('!').unwrap();
            let a = Area::parse(area).unwrap();
            let mut clear = |from: (u32, u32)| {
                if from.0 <= a.bottom && from.1 <= a.right {
                    let bottom = if from.1 == a.left {
                        (a.bottom, a.left)
                    } else {
                        (a.bottom, a.right)
                    };
                    all.push(json!({"op": "clear", "range": format!("{sheet}!{}", Area::new(from, bottom))}));
                }
            };
            clear((a.top, a.left + 1));
            clear((a.top + 1, a.left));
        }
        all.push(op.clone());
    }
    Json::Array(all)
}

/// A workbook with a sheet "Data" after some edits.
fn made(ops: &Json) -> Vec<u8> {
    let mut book = Workbook::new(FileKind::Xlsx);
    book.theme = new_theme();
    book.theme.major_font = BUNDLED_FAMILY.into();
    book.theme.minor_font = BUNDLED_FAMILY.into();
    book.styles = vec![Style::default()];
    book.sheets.push(crate::sheets::model::Sheet {
        name: "Data".into(),
        ..Default::default()
    });
    let bytes = with_own_font(&to_xlsx(&book).unwrap());
    let ops = &with_room(ops);
    let ops = parse_ops(ops).unwrap_or_else(|e| panic!("{e}: {ops}"));
    let bytes = edit_xlsx(&bytes, &ops)
        .unwrap_or_else(|e| panic!("{e}"))
        .bytes;
    with_own_font(&bytes)
}

fn laid_out(all: &LaidOut) -> Json {
    let pages: Vec<_> = (all.pages.iter())
        .map(|p| json!({"index": p.index, "label": p.label, "size": [round(p.page.width), round(p.page.height)], "steps": steps(&p.page.ops)}))
        .collect();
    json!({"total": all.total, "notes": all.notes, "pages": pages})
}

/// Where rows and columns are: the first ones and some far away.
fn places(metrics: &Metrics) -> Json {
    let far = |last: u32| (0..14).chain([99, last / 2, last - 1, last]);
    let xs: Vec<_> = far(crate::sheets::model::MAX_COLS)
        .map(|c| metrics.x(c))
        .collect();
    let ys: Vec<_> = far(crate::sheets::model::MAX_ROWS)
        .map(|r| metrics.y(r))
        .collect();
    let find = [-5.0, 0.0, 47.9, 48.1, 100.0, 777.7, 5e6, 1e12];
    let cols: Vec<_> = find.iter().map(|x| metrics.col_at(*x)).collect();
    let rows: Vec<_> = find.iter().map(|y| metrics.row_at(*y)).collect();
    json!({"xs": xs, "ys": ys, "find": find, "cols": cols, "rows": rows})
}

/// The looks, the places and the HTML of a sheet.
fn sheet_facts(book: &Workbook, index: usize, area: Area) -> Json {
    let own = Looks::new(book, index);
    let metrics = Metrics::new(book, &book.sheets[index]);
    let cells =
        (area.top..=area.bottom).flat_map(|r| (area.left..=area.right).map(move |c| (r, c)));
    let cells = cells.filter_map(|(r, c)| Some((r, c, own.at(r, c)?)));
    json!({
        "area": area.to_string(), "looks": looks(cells), "places": places(&metrics), "notes": own.notes(), "html": html::table(&own, &metrics, area),
        "drawings": book.sheets[index].drawings.iter().map(|d| {
            let (x, y, w, h) = layout::drawing_rect(&metrics, &d.anchor);
            json!([x, y, w, h])
        }).collect::<Vec<_>>(),
    })
}

/// What both sides draw of one case, cell for cell and step for step.
fn drawn_case(case: &cases::Case) -> Json {
    let bytes = made(&case.ops);
    let book = crate::sheets::read(&bytes, "book.xlsx").unwrap();
    let mut one = json!({"name": case.name, "book": describe::workbook(&book)});
    if let Some(area) = case.facts {
        one["facts"] = sheet_facts(&book, 0, Area::parse(area).unwrap());
    }
    if let Some(area) = case.range {
        let area = (!area.is_empty()).then(|| Area::parse(area).unwrap());
        one["range"] = match layout::range(&bytes, "book.xlsx", None, area, PageSelection::ALL) {
            Ok(all) => laid_out(&all),
            Err(e) => json!({"error": e}),
        };
        one["range_area"] = json!(area.map(|a| a.to_string()));
    }
    if let Some(count) = case.pages {
        let chosen = PageSelection { first: 0, count };
        one["pages"] = laid_out(&layout::pages(&bytes, "book.xlsx", chosen).unwrap());
        one["page_count"] = json!(count);
    }
    let parts: serde_json::Map<_, _> = (book.sheets.iter().flat_map(|s| &s.drawings))
        .filter_map(|d| match &d.kind {
            DrawingKind::Picture { part, .. } => Some(part.clone()),
            _ => None,
        })
        .map(|p| {
            let data = crate::sheets::part_bytes(&bytes, &p).unwrap();
            (p, json!(BASE64.encode(&data)))
        })
        .collect();
    if !parts.is_empty() {
        one["parts"] = Json::Object(parts);
    }
    one
}

/// Rules, tables, sizes and values that nobody would make, without a file.
fn random_looks(seed: u64) -> Json {
    let book = cases::random_book(seed);
    let facts = sheet_facts(&book, 0, Area::new((0, 0), (17, 7)));
    json!({"name": format!("random {seed}"), "book": describe::workbook(&book), "facts": facts})
}

#[test]
fn drawn_sheets() {
    if has_fonts() {
        let all: Vec<_> = cases::drawn().iter().map(drawn_case).collect();
        expect_lines("drawn.json", &all);
    }
}

#[test]
fn looks_of_random_sheets() {
    if has_fonts() {
        let all: Vec<_> = (0..8).map(random_looks).collect();
        expect_lines("looks.json", &all);
    }
}

/// Some of the sheets that [`many_random_sheets`] writes, for the same tests in Blood where nobody ran it.
#[test]
fn some_random_sheets() {
    if has_fonts() {
        let looks: Vec<_> = [1136, 1278].map(random_looks).into();
        expect_lines("many_looks.json", &looks);
        let drawn: Vec<_> = [1031, 1032]
            .map(|seed| drawn_case(&cases::random_case(seed)))
            .into();
        expect_lines("many_drawn.json", &drawn);
    }
}

/// Many more sheets than the fixtures have room for, in `target/sheet_layout/`, where the tests in Blood look for them.
/// `COWORK_WRITE_SHEET_CASES=300 cargo test -p cowork-office blood_interop::sheet_layout`
#[test]
fn many_random_sheets() {
    let Some(count) = std::env::var("COWORK_WRITE_SHEET_CASES")
        .ok()
        .and_then(|n| n.parse::<u64>().ok())
    else {
        return;
    };
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/sheet_layout");
    std::fs::create_dir_all(&folder).unwrap();
    let looks: Vec<_> = (1000..1000 + count).map(random_looks).collect();
    std::fs::write(folder.join("looks.json"), json!(looks).to_string()).unwrap();
    let drawn: Vec<_> = (1000..1000 + count / 3)
        .map(|seed| drawn_case(&cases::random_case(seed)))
        .collect();
    std::fs::write(folder.join("drawn.json"), json!(drawn).to_string()).unwrap();
}

#[test]
fn charts() {
    if !has_fonts() {
        return;
    }
    let mut all = Vec::new();
    for (name, chart) in cases::charts() {
        let mut ops = Vec::new();
        let theme = cases::theme();
        layout::draw_chart(
            &chart,
            &theme,
            Rect::new(10.0, 20.0, 320.0, 200.0),
            &mut ops,
        );
        let scales: Vec<_> = [(true, false), (true, true), (false, false)]
            .map(|(is_values, is_second)| {
                layout::chart_scale(&chart, is_values, is_second, (320.0, 200.0))
            })
            .into();
        all.push(json!({"name": name, "chart": describe::chart(&chart), "scales": scales, "steps": steps(&ops)}));
    }
    expect_lines("charts.json", &all);
}

#[test]
fn slicers() {
    if !has_fonts() {
        return;
    }
    let mut all = Vec::new();
    for (name, slicer, (width, height)) in cases::slicers() {
        let mut ops = Vec::new();
        layout::slicer::draw(
            &slicer,
            &cases::theme(),
            Rect::new(5.0, 7.0, width, height),
            &mut ops,
        );
        let places = layout::slicer::slicer_places(&slicer, width, height);
        let part = |r: Option<Rect>| r.map(|r| [r.x, r.y, r.w, r.h].map(round));
        all.push(json!({
            "name": name, "slicer": describe::slicer(&slicer), "size": [width, height], "steps": steps(&ops),
            "places": [part(places.header), part(places.clear), part(Some(places.body))],
        }));
    }
    expect_lines("slicers.json", &all);
}

/// A few sheets as pixels, every sixth one of them each way.
#[test]
fn pixels() {
    if !has_fonts() {
        return;
    }
    let mut all = Vec::new();
    for case in cases::drawn().into_iter().filter(|c| c.pixels) {
        let bytes = made(&case.ops);
        let book = Arc::new(crate::sheets::read(&bytes, "book.xlsx").unwrap());
        let mut canvas = SheetCanvas::new(book, bytes.into(), 0);
        let made = canvas.draw((20.0, 10.0), (240.0, 160.0), 1.5).unwrap();
        let mut colors = Vec::new();
        for y in (0..made.height).step_by(6) {
            for x in (0..made.width).step_by(6) {
                let at = ((y * made.width + x) * 4) as usize;
                colors.extend_from_slice(&made.rgba[at..at + 3]);
            }
        }
        all.push(json!({"name": case.name, "size": [made.width, made.height], "colors": BASE64.encode(&colors)}));
    }
    expect_lines("pixels.json", &all);
}

/// Prints how long large sheets take, to compare with `blood bench -k sheet_layout`:
/// `cargo test --release -p cowork-office blood_interop::sheet_layout::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    let rows = 1_000_000u32;
    let time = |what: &str, times: usize, run: &mut dyn FnMut()| {
        let best = (0..times).map(|_| {
            let start = std::time::Instant::now();
            run();
            start.elapsed()
        });
        println!("{what}: {:?}", best.min().unwrap());
    };
    let plain = cases::large_book(rows, false);
    let ruled = cases::large_book(rows, true);
    let screens = |what: &str, book: &Workbook, times: usize| {
        let mut book = Arc::new(book.clone());
        for (place, row) in [("at the top", 0u32), ("far down", 900_000)] {
            let at = (0.0, f64::from(row) * 15.0);
            let mut kept = None;
            time(&format!("{what} {place}, first"), times, &mut || {
                let mut canvas = SheetCanvas::new(book.clone(), Vec::new().into(), 0);
                canvas.draw(at, (1200.0, 900.0), 1.0).unwrap();
                kept = Some(canvas);
            });
            let mut canvas = kept.unwrap();
            time(&format!("{what} {place}, again"), 5, &mut || {
                canvas.draw(at, (1200.0, 900.0), 1.0).unwrap();
            });
        }
        // The app makes a new canvas after each change.
        let mut value = 0.0;
        time(&format!("{what}, after a change"), times, &mut || {
            value += 1.0;
            Arc::make_mut(&mut book).sheets[0]
                .cell_mut(900_005, 0)
                .value = Value::Number(value);
            let mut canvas = SheetCanvas::new(book.clone(), Vec::new().into(), 0);
            canvas
                .draw((0.0, 900_000.0 * 15.0), (1200.0, 900.0), 1.0)
                .unwrap();
        });
    };
    screens("screen", &plain, 5);
    screens("rules", &ruled, 2);
    let mut book = Workbook::new(FileKind::Xlsx);
    book.styles = vec![Style::default()];
    let mut sheet = crate::sheets::model::Sheet::default();
    for row in 0..rows {
        sheet.rows.row_mut(row).height = Some((row % 40) as f32 + 5.0);
    }
    book.sheets.push(sheet);
    time("places of a million rows", 5, &mut || {
        let metrics = Metrics::new(&book, &book.sheets[0]);
        assert_eq!(metrics.row_at(metrics.y(777_777)), 777_777);
    });
    let (chart, book) = cases::large_chart();
    // More cells than it follows, so the points are those of the file.
    time("chart with many points", 5, &mut || {
        let mut ops = Vec::new();
        let own = layout::resolve_chart(&chart, &book);
        layout::draw_chart(
            &own,
            &book.theme,
            Rect::new(0.0, 0.0, 400.0, 250.0),
            &mut ops,
        );
        assert!(!ops.is_empty());
    });
    let looks = Looks::new(&plain, 0);
    let metrics = Metrics::new(&plain, &plain.sheets[0]);
    time("HTML", 5, &mut || {
        assert!(html::table(&looks, &metrics, Area::new((0, 0), (9_999, 4))).is_some());
    });
}
