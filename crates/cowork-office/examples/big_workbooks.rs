//! Makes large spreadsheets and times the engine on them.
//!
//!     cargo run --release -p cowork-office --example big_workbooks -- make <folder>
//!     cargo run --release -p cowork-office --example big_workbooks -- time <file>...
//!     cargo run --release -p cowork-office --example big_workbooks -- change <name> <file>
//!
//! `change` makes one change the way the app does, with the file on show and its state before the
//! change kept for undo. Run it under `/usr/bin/time -l` to see the memory of the whole process.

use std::error::Error;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use cowork_office::sheets::layout::SheetCanvas;
use cowork_office::sheets::{
    convert::edit_file, edit::Known, edit::parse_ops, model::col_name, session::OpenFile,
    text_file::TextFile,
};
use serde_json::{Value, json};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type Outcome = Result<(), Box<dyn Error>>;

const WORDS: [&str; 12] = [
    "north", "south", "river", "stone", "paper", "cloud", "green", "metal", "amber", "field",
    "ocean", "maple",
];

/// Numbers that look random and are the same in every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn price(&mut self) -> f64 {
        (self.next() % 10_000_000) as f64 / 1000.0
    }
}

/// A list of orders: id, customer, date, price, count, a formula for the total, and then plain
/// numbers up to the wanted number of columns. A second sheet adds it up.
fn workbook(path: &Path, rows: u32, columns: u32) -> Outcome {
    const CUSTOMERS: u64 = 50_000;
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    let options = SimpleFileOptions::default().large_file(true);
    let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    let office = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let package = "http://schemas.openxmlformats.org/package/2006";
    let types = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    zip.start_file("[Content_Types].xml", options)?;
    write!(
        zip,
        r#"<Types xmlns="{package}/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="{types}.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="{types}.worksheet+xml"/><Override PartName="/xl/worksheets/sheet2.xml" ContentType="{types}.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="{types}.styles+xml"/><Override PartName="/xl/sharedStrings.xml" ContentType="{types}.sharedStrings+xml"/></Types>"#
    )?;
    zip.start_file("_rels/.rels", options)?;
    write!(
        zip,
        r#"<Relationships xmlns="{package}/relationships"><Relationship Id="rId1" Type="{office}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
    )?;
    zip.start_file("xl/_rels/workbook.xml.rels", options)?;
    write!(
        zip,
        r#"<Relationships xmlns="{package}/relationships"><Relationship Id="rId1" Type="{office}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{office}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{office}/styles" Target="styles.xml"/><Relationship Id="rId4" Type="{office}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
    )?;
    zip.start_file("xl/workbook.xml", options)?;
    write!(
        zip,
        r#"<workbook xmlns="{main}" xmlns:r="{office}"><sheets><sheet name="Orders" sheetId="1" r:id="rId1"/><sheet name="Totals" sheetId="2" r:id="rId2"/></sheets></workbook>"#
    )?;
    zip.start_file("xl/styles.xml", options)?;
    write!(
        zip,
        r#"<styleSheet xmlns="{main}"><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/></numFmts><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border/></borders><cellStyleXfs count="1"><xf/></cellStyleXfs><cellXfs count="4"><xf/><xf fontId="1" applyFont="1"/><xf numFmtId="164" applyNumberFormat="1"/><xf numFmtId="4" applyNumberFormat="1"/></cellXfs></styleSheet>"#
    )?;
    let mut numbers = Numbers(0x9E37_79B9_7F4A_7C15);
    let headings = ["Order", "Customer", "Date", "Price", "Count", "Total"];
    zip.start_file("xl/sharedStrings.xml", options)?;
    write!(zip, r#"<sst xmlns="{main}">"#)?;
    for i in 0..CUSTOMERS {
        let mut word = || WORDS[(numbers.next() % 12) as usize];
        write!(zip, "<si><t>{} {} {} {i}</t></si>", word(), word(), word())?;
    }
    for heading in headings {
        write!(zip, "<si><t>{heading}</t></si>")?;
    }
    write!(zip, "</sst>")?;
    zip.start_file("xl/worksheets/sheet1.xml", options)?;
    let end = format!("{}{rows}", col_name(columns - 1));
    write!(
        zip,
        r#"<worksheet xmlns="{main}"><dimension ref="A1:{end}"/><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><cols><col min="2" max="2" width="28" customWidth="1"/><col min="3" max="6" width="12" customWidth="1"/></cols><sheetData><row r="1">"#
    )?;
    for i in 0..headings.len() {
        let index = CUSTOMERS as usize + i;
        write!(
            zip,
            r#"<c r="{}1" s="1" t="s"><v>{index}</v></c>"#,
            col_name(i as u32)
        )?;
    }
    write!(zip, "</row>")?;
    let more: Vec<String> = (6..columns).map(col_name).collect();
    for row in 2..=rows {
        let (price, count) = (numbers.price(), numbers.next() % 100 + 1);
        write!(
            zip,
            r#"<row r="{row}"><c r="A{row}"><v>{}</v></c><c r="B{row}" t="s"><v>{}</v></c><c r="C{row}" s="2"><v>{}</v></c><c r="D{row}" s="3"><v>{price}</v></c><c r="E{row}"><v>{count}</v></c><c r="F{row}" s="3"><f>D{row}*E{row}</f><v>{}</v></c>"#,
            row - 1,
            numbers.next() % CUSTOMERS,
            44_000 + numbers.next() % 2000,
            price * count as f64,
        )?;
        for name in &more {
            write!(zip, r#"<c r="{name}{row}"><v>{}</v></c>"#, numbers.price())?;
        }
        write!(zip, "</row>")?;
    }
    write!(zip, "</sheetData></worksheet>")?;
    zip.start_file("xl/worksheets/sheet2.xml", options)?;
    write!(
        zip,
        r#"<worksheet xmlns="{main}"><sheetData><row r="1"><c r="A1"><f>SUM(Orders!F2:F{rows})</f><v>0</v></c><c r="B1"><f>COUNTIF(Orders!E2:E{rows},"&gt;50")</f><v>0</v></c></row><row r="2"><c r="A2"><f>A1*2</f><v>0</v></c></row></sheetData></worksheet>"#
    )?;
    zip.finish()?.flush()?;
    Ok(())
}

/// The same kind of list for LibreOffice.
fn open_document(path: &Path, rows: u32) -> Outcome {
    let mut zip = ZipWriter::new(BufWriter::new(File::create(path)?));
    let options = SimpleFileOptions::default().large_file(true);
    zip.start_file("mimetype", options)?;
    write!(zip, "application/vnd.oasis.opendocument.spreadsheet")?;
    zip.start_file("content.xml", options)?;
    let names = "urn:oasis:names:tc:opendocument:xmlns";
    write!(
        zip,
        r#"<office:document-content xmlns:office="{names}:office:1.0" xmlns:table="{names}:table:1.0" xmlns:text="{names}:text:1.0"><office:body><office:spreadsheet><table:table table:name="Orders">"#
    )?;
    let mut numbers = Numbers(11);
    for row in 1..=rows {
        write!(zip, "<table:table-row>")?;
        for value in [f64::from(row), numbers.price(), numbers.price()] {
            write!(
                zip,
                r#"<table:table-cell office:value-type="float" office:value="{value}"><text:p>{value}</text:p></table:table-cell>"#
            )?;
        }
        let word = WORDS[(numbers.next() % 12) as usize];
        write!(
            zip,
            r#"<table:table-cell office:value-type="string"><text:p>{word} {row}</text:p></table:table-cell></table:table-row>"#
        )?;
    }
    write!(
        zip,
        "</table:table></office:spreadsheet></office:body></office:document-content>"
    )?;
    zip.finish()?.flush()?;
    Ok(())
}

fn text_file(path: &Path, rows: u32) -> Outcome {
    let mut out = BufWriter::new(File::create(path)?);
    let mut numbers = Numbers(7);
    writeln!(out, "Order,Customer,Date,Price,Count,Note,More")?;
    for row in 1..rows {
        let mut word = || WORDS[(numbers.next() % 12) as usize];
        let (a, b, c, d) = (word(), word(), word(), word());
        let price = numbers.price();
        writeln!(
            out,
            "{row},{a} {b},2026-01-{:02},{price:.2},{},\"{c}, {d}\",{:.3}",
            row % 28 + 1,
            row % 97,
            numbers.price()
        )?;
    }
    Ok(out.flush()?)
}

/// The most memory the process had so far, in megabytes.
#[cfg(unix)]
fn peak() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: `usage` is large enough, and zeroes are a valid value when the call fails.
    let usage = unsafe {
        libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr());
        usage.assume_init()
    };
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    usage.ru_maxrss as u64 * unit / (1 << 20)
}

#[cfg(not(unix))]
fn peak() -> u64 {
    0
}

/// The operations of a change that touches every row of a list made by [`workbook`].
fn change_of_all(name: &str, sheet: &str, last: usize) -> Option<Value> {
    let source = format!("{sheet}!A1:F{last}");
    Some(match name {
        "cell" => json!([{"op": "set", "range": format!("{sheet}!D3"), "value": 5}]),
        "sort" => {
            json!([{"op": "sort", "range": source, "by": [{"column": "D"}], "header": true}])
        }
        "insert-row" => json!([{"op": "insert_rows", "sheet": sheet, "at": 5}]),
        "delete-rows" => json!([{"op": "delete_rows", "sheet": sheet, "at": 5, "count": last / 2}]),
        "insert-column" => json!([{"op": "insert_columns", "sheet": sheet, "at": "B"}]),
        "fill" => {
            json!([{"op": "copy", "from": format!("{sheet}!F2"), "to": format!("{sheet}!H2:H{last}")}])
        }
        "format" => {
            json!([{"op": "format", "range": format!("{sheet}!D2:D{last}"), "bold": true}])
        }
        "clear" => json!([{"op": "clear", "range": format!("{sheet}!B2:B{last}")}]),
        "replace" => json!([{"op": "replace", "find": "1", "replace": "2", "sheet": sheet}]),
        "paste" => {
            let row = |r: usize| json!([r, format!("Item {}", r % 5000), 0.25 * r as f64]);
            let values: Vec<Value> = (0..last).map(row).collect();
            json!([{"op": "set", "range": format!("{sheet}!H1"), "values": values}])
        }
        "pivot" => json!([{"op": "create_pivot", "source": source, "rows": ["Date"],
            "sheet": "Pivot", "values": [{"field": "Total", "function": "sum"}]}]),
        _ => return None,
    })
}

/// Makes one change while the state before it stays in use, as in the app.
fn change(name: &str, path: &Path) -> Outcome {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let file = {
        let bytes: Arc<[u8]> = fs::read(path)?.into();
        step("open", || OpenFile::read(bytes, &file_name))?
    };
    let shown = SheetCanvas::new(file.book().clone(), file.bytes().clone(), 0);
    let sheet = &file.book().sheets[0];
    let ops = change_of_all(name, &sheet.name, sheet.rows.len()).ok_or("No such change.")?;
    let changed = step(name, || file.edit(&parse_ops(&ops)?))?;
    drop(ops);
    let new = changed.file;
    let after = SheetCanvas::new(new.book().clone(), new.bytes().clone(), 0);
    println!("  {}", changed.report.steps.join(" "));
    println!("  {} MB, {:08x}", new.bytes().len() >> 20, crc(new.bytes()));
    drop((shown, file));
    drop(after);
    Ok(())
}

/// Tells whether two versions of the engine write the same file.
fn crc(bytes: &[u8]) -> u32 {
    crc32fast::hash(bytes)
}

fn step<T>(name: &str, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = run();
    let time = start.elapsed().as_secs_f64() * 1000.0;
    println!("  {name:<34} {time:>9.1} ms   peak {:>6} MB", peak());
    result
}

fn time(path: &Path) -> Outcome {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let bytes: Arc<[u8]> = step("read the file", || fs::read(path))?.into();
    println!("{name}: {} MB", bytes.len() >> 20);
    let book = Arc::new(step("open", || cowork_office::sheets::read(&bytes, &name))?);
    let cells: usize = book.sheets[0].rows.values().map(|r| r.cells.len()).sum();
    println!("  {} rows, {cells} cells", book.sheets[0].rows.len());
    let mut canvas = step("lay out", || {
        SheetCanvas::new(book.clone(), bytes.clone(), 0)
    });
    let middle = canvas.metrics().y(book.sheets[0].rows.len() as u32 / 2);
    step("draw a piece", || {
        canvas.draw((0.0, middle), (768.0, 384.0), 1.333)
    })?;
    let sheet = &book.sheets[0].name;
    let last = book.sheets[0].rows.len();
    let edits = [
        (
            "change one cell",
            json!([{"op": "set", "range": format!("{sheet}!D3"), "value": 5}]),
        ),
        (
            "insert a row",
            json!([{"op": "insert_rows", "sheet": sheet, "at": 5}]),
        ),
        (
            "sort",
            json!([{"op": "sort", "range": format!("{sheet}!A1:F{last}"), "by": [{"column": "D"}], "header": true}]),
        ),
    ];
    if name.ends_with(".csv") {
        let mut file = step("take apart", || TextFile::read(&bytes, &name))?;
        for (label, ops) in &edits {
            let changed = step(&format!("{label}, again"), || file.edit(&parse_ops(ops)?))?;
            file = changed.file;
            step("show", || file.show());
        }
    }
    let known = step("take apart", || Known::read(&bytes));
    if let Ok(mut known) = known {
        let mut now = bytes.to_vec();
        for (label, ops) in &edits {
            let result = step(&format!("{label}, again"), || {
                let result = known.edit(&now, &parse_ops(ops)?);
                result.map(|(edited, new)| (now, known) = (edited.bytes, new))
            });
            if let Err(message) = result {
                println!("    refused: {message}");
            }
        }
        println!("  {} MB after", now.len() >> 20);
    }
    for (label, ops) in edits {
        let result = step(label, || {
            edit_file(&bytes, &name, &name, &parse_ops(&ops)?, None)
        });
        if let Err(message) = result {
            println!("    refused: {message}");
        }
    }
    Ok(())
}

fn main() -> Outcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["make", folder] => {
            let folder = Path::new(folder);
            fs::create_dir_all(folder)?;
            workbook(&folder.join("orders-200k.xlsx"), 200_000, 6)?;
            workbook(&folder.join("orders-1m.xlsx"), 1_000_000, 6)?;
            workbook(&folder.join("orders-1m-wide.xlsx"), 1_000_000, 11)?;
            open_document(&folder.join("orders-1m.ods"), 1_000_000)?;
            text_file(&folder.join("orders-200k.csv"), 200_000)?;
            text_file(&folder.join("orders-1m.csv"), 1_000_000)
        }
        ["time", files @ ..] if !files.is_empty() => {
            files.iter().try_for_each(|file| time(Path::new(file)))
        }
        ["change", name, file] => change(name, Path::new(file)),
        _ => Err("Use: make <folder>, time <file>..., or change <name> <file>".into()),
    }
}
