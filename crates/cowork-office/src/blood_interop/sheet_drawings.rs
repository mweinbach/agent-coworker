//! Fixtures for `blood/sheet_drawings`.
//!
//! Each case is a chain of operations on one workbook, one call for each, so what a step writes is
//! read again by the next one. Only a hash of the drawings, charts, and pictures is kept of each
//! state: set `COWORK_DRAWING_DETAIL` to a folder to get all states as text. A number in
//! `COWORK_DRAWING_SEED` gives other random operations, to look for differences by hand.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::io::{Cursor, Read as _, Write as _};

use data_encoding::BASE64;
use serde_json::{Value as Json, json};

use super::expect;
use crate::render::{RasterPage, encode_png};
use crate::sheets::edit::{
    DrawingClip, USAGE, Which, edit_xlsx, file_name, link_address, parse_ops,
};
use crate::sheets::layout::Metrics;
use crate::sheets::model::{DrawingKind, Workbook};
use crate::sheets::write::blank_xlsx;
use crate::sheets::xml::{Document, Element, Node, local};

const AREA: &str = "sheet_drawings";
const FOLDERS: [&str; 6] = [
    "xl/charts/",
    "xl/media/",
    "xl/drawings/",
    "xl/embeddings/",
    "xl/ink/",
    "xl/externalLinks/",
];
const OPS: [&str; 10] = [
    "add_chart",
    "change_chart",
    "format_chart",
    "place_drawing",
    "copy_drawing",
    "paste_drawing",
    "add_picture",
    "add_shape",
    "change_shape",
    "delete_drawing",
];

type Parts = BTreeMap<String, Vec<u8>>;

/// One line for each entry, which keeps differences readable.
fn lines(all: &[Json]) -> String {
    let rows: Vec<String> = all.iter().map(Json::to_string).collect();
    format!("[\n{}\n]\n", rows.join(",\n"))
}

#[derive(Clone)]
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, count: usize) -> usize {
        (self.next() % count as u64) as usize
    }

    fn one_in(&mut self, count: usize) -> bool {
        self.below(count) == 0
    }

    fn pick<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }
}

/// FNV-1a.
fn hash(bytes: impl AsRef<[u8]>) -> String {
    let mut own = 0xcbf2_9ce4_8422_2325u64;
    for b in bytes.as_ref() {
        own = (own ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{:08x}", (own ^ (own >> 32)) as u32)
}

fn unpacked(bytes: &[u8]) -> Parts {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut parts = Parts::new();
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).unwrap();
        let name = file.name().unwrap().into_owned();
        let mut content = Vec::new();
        file.read_to_end(&mut content).unwrap();
        parts.insert(name, content);
    }
    parts
}

fn packed(parts: &Parts) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default());
    for (name, content) in parts {
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// An element without its prefixes. The parts of a line are sorted, as Rust puts new colors at the
/// wrong place among them.
fn say(e: &Element, out: &mut String) {
    let _ = write!(out, "<{}", e.local());
    let mut attrs: Vec<(String, String)> = e
        .attrs()
        .filter(|(name, _)| !name.starts_with("xmlns"))
        .map(|(name, value)| (local(name).to_owned(), value))
        .collect();
    attrs.sort();
    for (name, value) in attrs {
        let _ = write!(out, " {name}=\"{value}\"");
    }
    out.push('>');
    let mut inner: Vec<&Element> = e.elements().collect();
    if e.local() == "ln" {
        inner.sort_by_key(|c| c.local().to_owned());
    }
    if inner.is_empty() {
        let texts = e.children.iter().filter(|n| matches!(n, Node::Text(_)));
        if texts.count() > 0 {
            out.push_str(&e.text());
        }
    }
    for child in inner {
        say(child, out);
    }
    out.push_str("</>");
}

fn root_of(content: &[u8]) -> Element {
    Document::parse(&String::from_utf8_lossy(content))
        .unwrap()
        .root
}

/// The part that a relation leads to.
fn resolved(list: &str, target: &str) -> String {
    if let Some(target) = target.strip_prefix('/') {
        return target.to_owned();
    }
    let owner = list.replace("_rels/", "");
    let mut path: Vec<&str> = owner.split('/').collect();
    path.pop();
    for step in target.split('/') {
        match step {
            ".." => drop(path.pop()),
            "." => {}
            _ => path.push(step),
        }
    }
    path.join("/")
}

fn say_relations(list: &str, content: &[u8], wanted: Option<&str>, out: &mut String) {
    let mut all = Vec::new();
    for e in root_of(content).all("Relationship") {
        let get = |name: &str| e.attr(name).unwrap_or_default();
        let (kind, target) = (get("Type"), get("Target"));
        if wanted.is_some_and(|w| !kind.ends_with(w)) {
            continue;
        }
        let is_outside = get("TargetMode") == "External" || target.starts_with('#');
        let to = match is_outside {
            true => format!("{} {target}", get("TargetMode")),
            false => resolved(list, &target),
        };
        all.push(format!("{} {kind} {to}\n", get("Id")));
    }
    all.sort();
    out.push_str(&all.concat());
}

/// All that belongs to the drawings of a workbook, in one text.
fn state(bytes: &[u8]) -> String {
    let parts = unpacked(bytes);
    let mut out = String::new();
    let types = root_of(&parts["[Content_Types].xml"]);
    for (name, content) in &parts {
        let is_sheet = name.starts_with("xl/worksheets/sheet");
        if is_sheet || name == "xl/workbook.xml" {
            let wanted = if is_sheet {
                "drawing"
            } else {
                "externalReferences"
            };
            if let Some(e) = root_of(content).child(wanted) {
                let _ = write!(out, "{name} ");
                say(e, &mut out);
                out.push('\n');
            }
            continue;
        }
        if name.starts_with("xl/worksheets/_rels/") || name == "xl/_rels/workbook.xml.rels" {
            let wanted = if name.ends_with("workbook.xml.rels") {
                "/externalLink"
            } else {
                "/drawing"
            };
            say_relations(name, content, Some(wanted), &mut out);
            continue;
        }
        if !FOLDERS.iter().any(|f| name.starts_with(f)) {
            continue;
        }
        let _ = write!(out, "{name} ");
        if name.ends_with(".rels") {
            out.push('\n');
            say_relations(name, content, None, &mut out);
            continue;
        }
        let part_name = format!("/{name}");
        let own = types.all("Override");
        let own = own
            .into_iter()
            .find(|e| e.attr("PartName").as_ref() == Some(&part_name));
        let _ = write!(
            out,
            "{} ",
            own.and_then(|e| e.attr("ContentType"))
                .unwrap_or("-".into())
        );
        if name.ends_with(".xml") {
            say(&root_of(content), &mut out);
        } else {
            out.push_str(&hash(content));
        }
        out.push('\n');
    }
    out
}

fn picture(red: u8, width: u32, height: u32) -> Vec<u8> {
    let page = RasterPage {
        width,
        height,
        rgba: [red, 20, 30, 255].repeat((width * height) as usize),
    };
    encode_png(&page).unwrap()
}

fn encoded(format: image::ImageFormat) -> Vec<u8> {
    let own = image::RgbImage::from_fn(12, 6, |x, y| image::Rgb([x as u8 * 20, y as u8 * 40, 90]));
    let mut out = Cursor::new(Vec::new());
    own.write_to(&mut out, format).unwrap();
    out.into_inner()
}

/// The pictures that operations name by their number, as in `"data": 2`.
fn pictures() -> Vec<Vec<u8>> {
    vec![
        picture(200, 8, 4),
        picture(10, 8, 4),
        picture(90, 900, 300),
        picture(30, 1, 400),
        encoded(image::ImageFormat::Bmp),
        encoded(image::ImageFormat::Gif),
        encoded(image::ImageFormat::Tiff),
        encoded(image::ImageFormat::Jpeg),
        b"GIF8".to_vec(),
        Vec::new(),
    ]
}

const SHAPES: &str = r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>8</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>3</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>12</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:grpSp macro="[0]!Run"><xdr:nvGrpSpPr><xdr:cNvPr id="37" name="Flow"/><xdr:cNvGrpSpPr/></xdr:nvGrpSpPr><xdr:grpSpPr/><xdr:sp macro="" textlink="Budget!$A$1"><xdr:nvSpPr><xdr:cNvPr id="38" name="A"/><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr/></xdr:sp><xdr:cxnSp macro=""><xdr:nvCxnSpPr><xdr:cNvPr id="39" name="Line"/><xdr:cNvCxnSpPr><a:stCxn id="38" idx="1"/></xdr:cNvCxnSpPr></xdr:nvCxnSpPr><xdr:spPr/></xdr:cxnSp></xdr:grpSp><xdr:clientData/></xdr:twoCellAnchor><xdr:absoluteAnchor><xdr:pos x="1270000" y="635000"/><xdr:ext cx="1270000" cy="254000"/><xdr:sp macro="" textlink=""><xdr:nvSpPr><xdr:cNvPr id="40" name="Fixed"><a:extLst><a:ext uri="{keep}"/></a:extLst></xdr:cNvPr><xdr:cNvSpPr/></xdr:nvSpPr><xdr:spPr><a:xfrm rot="600000"><a:off x="0" y="0"/><a:ext cx="1270000" cy="254000"/></a:xfrm><a:prstGeom prst="sun"><a:avLst/></a:prstGeom><a:gradFill><a:gsLst/></a:gradFill><a:ln w="9525"><a:headEnd type="oval"/></a:ln><a:effectLst><a:glow rad="9"/></a:effectLst></xdr:spPr><xdr:txBody><a:bodyPr vert="vert270"/><a:lstStyle/><a:p><a:pPr algn="r"/><a:r><a:rPr lang="de-DE" i="1"><a:latin typeface="Arial"/></a:rPr><a:t>Alt</a:t></a:r><a:br/><a:r><a:t>Neu</a:t></a:r></a:p><a:p/></xdr:txBody></xdr:sp><xdr:clientData fPrintsWithSheet="0"/></xdr:absoluteAnchor>"#;

fn changed(mut parts: Parts, name: &str, change: impl Fn(&str) -> String) -> Parts {
    let text = String::from_utf8(parts[name].clone()).unwrap();
    let new = change(&text);
    assert_ne!(new, text, "{name}");
    parts.insert(name.to_owned(), new.into_bytes());
    parts
}

fn edited(bytes: &[u8], ops: Json) -> Vec<u8> {
    edit_xlsx(bytes, &parse_ops(&with_data(&ops, &[])).unwrap())
        .unwrap()
        .bytes
}

/// A workbook with charts of all types, pictures, shapes, and things that nobody here knows.
fn base() -> Vec<u8> {
    let names = ["Budget", "My Data", "Notes"].map(str::to_owned);
    let bytes = edited(
        &blank_xlsx(&names).unwrap(),
        json!([
            {"op": "set", "range": "Budget!A1", "values": [["Item", "Qty", "Price", "Total", 2025], ["Desk", 2, 100.5, "=B2*C2", true], ["Chair", 4, 50, "=B3*C3", null], ["Lamp & <co>", 1, 20.25, "=B4*C4", "text"], ["Sum", null, null, "=SUM(D2:D4)", "=1/0"]]},
            {"op": "set", "range": "'My Data'!A1", "values": [["Day", "North", "South", "East"], [45000, 0.5, 1e-7, 12], [45001, 0.25, 1e21, -3], [45002, null, "n/a", 0], [45003, 1.5, 7, 0.1]]},
            {"op": "format", "range": "'My Data'!A2:A5", "number_format": "yyyy-mm-dd"},
            {"op": "format", "range": "'My Data'!B2:B5", "number_format": "0.0%"},
            {"op": "format", "range": "Budget!C2:C4", "number_format": "#,##0.00"},
            {"op": "columns", "columns": "Budget!A:A", "width": 20},
            {"op": "columns", "columns": "Budget!G:H", "hidden": true},
            {"op": "rows", "rows": "Budget!3:3", "height": 33},
            {"op": "add_chart", "sheet": "Budget", "type": "column", "range": "A1:C4", "title": "Costs", "at": "J2", "y_title": "Dollars", "number_format": "0.0"},
            {"op": "add_chart", "sheet": "Budget", "type": "line", "range": "'My Data'!A1:D5", "at": "J24"},
            {"op": "add_chart", "sheet": "Budget", "type": "pie", "range": "A1:B4", "at": "A20", "labels": true},
            {"op": "add_chart", "sheet": "Budget", "type": "scatter", "series": [{"name": "'My Data'!C1", "values": "'My Data'!C2:C5"}, {"name": "Typed", "values": "'My Data'!D2:D5", "color": "#00B050"}], "categories": "'My Data'!B2:B5", "at": "A40", "x_title": "X"},
            {"op": "add_chart", "sheet": "My Data", "type": "area", "range": "A1:D5", "stacked": true, "at": "F2"},
            {"op": "add_chart", "sheet": "My Data", "type": "doughnut", "range": "Budget!A1:B4", "at": "F24"},
            {"op": "add_chart", "sheet": "My Data", "type": "bar", "range": "Budget!A1:D4", "at": "F44", "labels": true, "legend": "right"},
            {"op": "add_chart", "sheet": "My Data", "type": "column", "range": "A1:D5", "at": "F64", "name": "Mixed"},
            {"op": "format_chart", "sheet": "My Data", "name": "Mixed", "part": "series", "series": 2, "type": "line", "axis": "second"},
            {"op": "format_chart", "sheet": "My Data", "name": "Mixed", "part": "trendline", "series": 1, "add": true, "type": "linear"},
            {"op": "add_picture", "sheet": "Budget", "at": "B7", "name": "Logo", "alt_text": "The \"logo\"", "data": 0},
            {"op": "add_picture", "sheet": "My Data", "at": "B7", "data": 2},
            {"op": "add_shape", "sheet": "Budget", "type": "rounded_rectangle", "at": "F8", "name": "Box", "text": "Run me\nnow", "fill": "#1F3864", "color": "#FFFFFF", "macro": "Refresh"},
            {"op": "add_shape", "sheet": "Budget", "type": "arrow", "at": "F12", "width": 90, "height": 30, "name": "Arrow"},
            {"op": "add_shape", "sheet": "My Data", "type": "text_box", "at": "A10", "name": "Same", "text": "One"},
            {"op": "add_shape", "sheet": "My Data", "type": "button", "at": "A14", "text": "Two", "link": "https://example.com/a?b=1&c=2"},
            {"op": "add_shape", "sheet": "My Data", "type": "oval", "at": "A18", "name": "Hidden one", "hidden": true}
        ]),
    );
    let parts = changed(unpacked(&bytes), "xl/drawings/drawing1.xml", |xml| {
        let end = xml.rfind("</").unwrap();
        format!("{}{SHAPES}{}", &xml[..end], &xml[end..])
    });
    let parts = changed(parts, "xl/drawings/drawing2.xml", |xml| {
        xml.replace("name=\"Button 1\"", "name=\"Same\"")
    });
    let mut parts = changed(parts, "xl/charts/chart1.xml", |xml| {
        xml.replacen("<c:gapWidth", "<c:gapWidth o=\"1\"", 1)
            .replacen(
                "<a:schemeClr val=\"accent2\"/>",
                "<a:srgbClr val=\"123456\"/>",
                1,
            )
            .replacen("sz=\"1400\"", "sz=\"2200\"", 1)
            .replace(
                "</c:chartSpace>",
                r#"<c:extLst><c:ext uri="{keep}"/></c:extLst></c:chartSpace>"#,
            )
    });
    parts.insert(
        "xl/charts/style1.xml".into(),
        b"<cs:chartStyle xmlns:cs=\"s\"/>".to_vec(),
    );
    parts.insert(
        "xl/charts/_rels/chart1.xml.rels".into(),
        br#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.microsoft.com/office/2011/relationships/chartStyle" Target="style1.xml"/></Relationships>"#.to_vec(),
    );
    let parts = changed(parts, "[Content_Types].xml", |xml| {
        xml.replace(
            "</Types>",
            r#"<Override PartName="/xl/charts/style1.xml" ContentType="application/vnd.ms-office.chartstyle+xml"/></Types>"#,
        )
    });
    packed(&parts)
}

fn other_base() -> Vec<u8> {
    edited(
        &blank_xlsx(&["Report".to_owned()]).unwrap(),
        json!([{"op": "set", "range": "A1", "values": [["Name", "Value"], ["a", 3], ["b", 4]]}, {"op": "add_chart", "type": "line", "range": "A1:B3"}]),
    )
}

fn read(bytes: &[u8]) -> Workbook {
    crate::sheets::read(bytes, "a.xlsx").unwrap()
}

/// Where the first columns and rows of each sheet begin.
fn places(bytes: &[u8]) -> Json {
    let book = read(bytes);
    let sheets = book.sheets.iter().map(|sheet| {
        let metrics = Metrics::new(&book, sheet);
        let x: Vec<f64> = (0..=60).map(|i| metrics.x(i)).collect();
        let y: Vec<f64> = (0..=120).map(|i| metrics.y(i)).collect();
        json!({"x": x, "y": y})
    });
    sheets.collect()
}

/// Puts pictures and clips in for their numbers.
fn with_data(ops: &Json, clips: &[Json]) -> Json {
    let mut ops = ops.clone();
    for op in ops.as_array_mut().unwrap() {
        if let Some(index) = op["data"].as_u64() {
            op["data"] = json!(BASE64.encode(&pictures()[index as usize]));
        }
        if let Some(index) = op["clip"].as_u64() {
            op["clip"] = clips[index as usize].clone();
        }
    }
    ops
}

fn plain(e: &str) -> String {
    let e = e.split_once("): ").map_or(e, |(_, e)| e);
    let e = e.strip_suffix(" Nothing was changed.").unwrap_or(e);
    e.split(" It is written like this: ")
        .next()
        .unwrap()
        .to_owned()
}

/// Does one operation. The state after it is `None` when it failed.
fn step(bytes: &[u8], op: &Json, clips: &[Json]) -> (String, Option<Vec<u8>>) {
    let ops = with_data(&json!([op]), clips);
    match parse_ops(&ops).and_then(|ops| edit_xlsx(bytes, &ops)) {
        Ok(new) => (new.report.steps[0].clone(), Some(new.bytes)),
        Err(e) => (plain(&e), None),
    }
}

fn detail(name: &str, text: &str) {
    if let Some(folder) = std::env::var_os("COWORK_DRAWING_DETAIL") {
        std::fs::write(std::path::Path::new(&folder).join(name), text).unwrap();
    }
}

fn step_json(name: &str, op: &Json, words: String, new: Option<&Vec<u8>>) -> Json {
    let Some(new) = new else {
        return json!([op, words]);
    };
    let state = state(new);
    detail(name, &state);
    json!([op, words, hash(&state)])
}

/// Operations of which each starts with the workbook as it was.
fn singles(name: &str, bytes: &[u8], ops: &[Json], clips: &[Json]) {
    let mut all = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let (words, new) = step(bytes, op, clips);
        all.push(step_json(&format!("{name}-{i}"), op, words, new.as_ref()));
    }
    expect(AREA, &format!("{name}.json"), lines(&all));
}

#[test]
fn workbooks() {
    let (first, second) = (base(), other_base());
    let all = [("base", &first), ("other", &second)];
    let mut places_of = serde_json::Map::new();
    let mut hashes = serde_json::Map::new();
    for (name, bytes) in all {
        let start = state(bytes);
        detail(&format!("{name}.start"), &start);
        hashes.insert(name.into(), json!([hash(&start)]));
        expect(AREA, &format!("{name}.xlsx"), bytes);
        places_of.insert(name.into(), places(bytes));
    }
    expect(AREA, "start.json", Json::Object(hashes).to_string());
    expect(AREA, "places.json", Json::Object(places_of).to_string());
    let own: Vec<Json> = pictures().iter().map(|p| json!(BASE64.encode(p))).collect();
    expect(AREA, "pictures.json", lines(&own));
}

/// Names that random operations use, by sheet, and whether each is a chart.
fn names_in(bytes: &[u8]) -> Vec<(String, String, bool)> {
    let book = read(bytes);
    let mut names = Vec::new();
    for sheet in &book.sheets {
        for d in sheet.drawings.iter().chain(&sheet.hidden_drawings) {
            let is_chart = matches!(d.kind, DrawingKind::Chart(_));
            names.push((sheet.name.to_string(), d.name.to_string(), is_chart));
        }
    }
    names
}

const COLORS: [&str; 6] = ["#FF8000", "112233", "none", "#00B050", "#abcdef", "#FFFFFF"];
const FORMATS: [&str; 4] = ["#,##0", "0.0%", "yyyy-mm-dd", "0.0 \"a&b\""];
const TEXTS: [&str; 6] = [
    "Plan",
    "A <new> \"title\"",
    "",
    "Zwei\nZeilen",
    " x ",
    "日本 🎉",
];
const RANGES: [&str; 12] = [
    "Budget!A1:C4",
    "Budget!A1:B4",
    "'My Data'!A1:D5",
    "'My Data'!B1:C5",
    "Budget!A1:A4,Budget!D1:D4",
    "=Budget!$A$1:$A$3,Budget!$D$1:$D$3",
    "Budget!A2:C2",
    "Budget!B2:C4",
    "My Data!A1:B5",
    "Budget!A1:E5",
    "Budget!B:C",
    "Budget!J1:K4",
];
const LISTS: [&str; 8] = [
    "Budget!B2:B4",
    "Budget!D2:D4",
    "'My Data'!B2:B5",
    "'My Data'!C2:C5",
    "Budget!B2:D2",
    "Budget!A2:A4",
    "=Budget!$C$2:$C$4",
    "Budget!E1:E5",
];
const PLACES: [&str; 7] = ["B3", "A1", "H4", "L30", "C100", "Z2", "XFD1048576"];
const KINDS: [&str; 7] = [
    "column", "bar", "line", "area", "pie", "doughnut", "scatter",
];
const SHAPE_KINDS: [&str; 20] = [
    "rectangle",
    "rounded_rectangle",
    "oval",
    "text_box",
    "button",
    "line",
    "arrow",
    "elbow",
    "curve",
    "right_arrow",
    "left_arrow",
    "up_arrow",
    "down_arrow",
    "star",
    "callout",
    "note",
    "chevron",
    "flowChartDecision",
    "bentConnector5",
    "sun",
];

struct Maker<'a> {
    random: &'a mut Random,
    op: serde_json::Map<String, Json>,
}

impl Maker<'_> {
    /// Sets a field once in a while.
    fn maybe(&mut self, one_in: usize, name: &str, values: &[Json]) {
        if self.random.one_in(one_in) {
            let value = self.random.pick(values);
            self.op.insert(name.to_owned(), value);
        }
    }

    fn some(&mut self, one_in: usize, name: &str, values: &[&str]) {
        let values: Vec<Json> = values.iter().map(|v| json!(v)).collect();
        self.maybe(one_in, name, &values);
    }

    fn switch(&mut self, one_in: usize, name: &str) {
        self.maybe(one_in, name, &[json!(true), json!(false)]);
    }
}

fn random_font(random: &mut Random) -> Json {
    let op = serde_json::Map::new();
    let mut m = Maker { random, op };
    m.switch(2, "bold");
    m.switch(3, "italic");
    m.switch(3, "underline");
    m.maybe(2, "size", &[json!(8), json!(10.5), json!(24)]);
    m.some(2, "color", &COLORS);
    m.some(3, "font", &["Arial", "Noto & Sans"]);
    Json::Object(m.op)
}

/// The settings of a part of a chart, most of them ones that it has.
fn format_part(m: &mut Maker<'_>) {
    let part = m.random.pick(&[
        "chart",
        "chart_area",
        "plot_area",
        "title",
        "legend",
        "x_axis",
        "y_axis",
        "x_axis",
        "y_axis",
        "second_x_axis",
        "second_y_axis",
        "x_title",
        "y_title",
        "second_y_title",
        "x_gridlines",
        "y_gridlines",
        "x_minor_gridlines",
        "y_minor_gridlines",
        "series",
        "series",
        "series",
        "series",
        "labels",
        "labels",
        "trendline",
        "trendline",
        "group",
        "group",
        "roof",
    ]);
    m.op.insert("part".into(), json!(part));
    if part != "chart" && part != "group" {
        m.some(4, "line", &COLORS);
        m.maybe(5, "line_width", &[json!(1), json!(2.25), json!(0.5)]);
        m.some(
            5,
            "dash",
            &["solid", "dot", "dash", "dash_dot", "long_dash"],
        );
        if !part.ends_with("gridlines") {
            m.some(4, "fill", &COLORS);
        }
    }
    let has_text = !part.ends_with("gridlines") && !matches!(part, "chart" | "group" | "series");
    if has_text && m.random.one_in(4) {
        let font = random_font(m.random);
        m.op.insert("font".into(), font);
    }
    match part {
        "chart" => {
            m.maybe(2, "style", &[json!(1), json!(12), json!(48), json!(49)]);
            m.some(2, "blanks", &["gap", "zero", "span"]);
            m.switch(2, "hidden_cells");
        }
        "legend" => {
            m.some(2, "place", &["top", "bottom", "left", "right", "none"]);
            m.switch(3, "overlay");
        }
        "title" | "x_title" | "y_title" | "second_y_title" => {
            m.maybe(2, "text", &[json!("New"), json!(null), json!("a&b\nc")]);
            m.switch(4, "overlay");
            m.maybe(4, "rotation", &[json!(0), json!(90), json!(-45)]);
        }
        "x_axis" | "y_axis" | "second_x_axis" | "second_y_axis" => {
            let limits = [json!(null), json!(0), json!(-12.5), json!(100), json!(1e6)];
            m.maybe(4, "min", &limits[..3]);
            m.maybe(4, "max", &[json!(null), json!(150), json!(1e6)]);
            m.maybe(4, "major", &[json!(null), json!(10), json!(0.5)]);
            m.maybe(5, "minor", &[json!(null), json!(2)]);
            m.maybe(6, "log", &[json!(null), json!(10), json!(2.5)]);
            m.some(4, "number_format", &FORMATS);
            m.switch(4, "reversed");
            m.switch(5, "hidden");
            m.switch(4, "gridlines");
            m.switch(5, "minor_gridlines");
            m.some(4, "tick_labels", &["next_to", "low", "high", "none"]);
            m.some(4, "ticks", &["none", "in", "out", "cross"]);
            m.some(5, "minor_ticks", &["none", "in", "out", "cross"]);
            m.maybe(
                4,
                "crosses",
                &[
                    json!(3),
                    json!(-0.5),
                    json!("auto"),
                    json!("min"),
                    json!("max"),
                ],
            );
            m.maybe(5, "rotation", &[json!(45), json!(-90), json!(0)]);
        }
        "series" => {
            if m.random.one_in(4) {
                m.op.insert("add".into(), json!(true));
            } else {
                m.maybe(1, "series", &[json!(1), json!(1), json!(2), json!(3)]);
                if m.random.one_in(6) {
                    m.op.insert("delete".into(), json!(true));
                    ["fill", "line", "line_width", "dash"]
                        .iter()
                        .for_each(|k| drop(m.op.remove(*k)));
                    return;
                }
                m.maybe(6, "point", &[json!(1), json!(2), json!(3)]);
            }
            if m.op.contains_key("point") {
                m.some(4, "marker", &["circle", "none"]);
                return;
            }
            m.maybe(
                3,
                "text",
                &[
                    json!("Goal"),
                    json!("=Budget!$B$1"),
                    json!("Budget!C1"),
                    json!(null),
                ],
            );
            m.maybe(
                3,
                "values",
                &[
                    json!([5, 6.5, 7]),
                    json!("Budget!D2:D4"),
                    json!([1e-7, null, 1e21, 100000.0]),
                    json!("'My Data'!B2:C5"),
                ],
            );
            m.maybe(
                4,
                "categories",
                &[
                    json!(["a", "b & c", ""]),
                    json!("Budget!A2:A4"),
                    json!([1, 2.5]),
                    json!([1e16, -1.2345e22, 0.00001, 1.5e-7, 1234567890123456.0]),
                    json!(["x", 1, true]),
                    json!("'My Data'!A2:A5"),
                ],
            );
            m.some(4, "type", &["column", "line", "area", "bar"]);
            m.some(4, "axis", &["first", "second"]);
            m.switch(4, "smooth");
            m.some(4, "marker", &["none", "auto", "circle", "diamond", "plus"]);
            m.maybe(4, "marker_size", &[json!(5), json!(72), json!(1)]);
            m.some(4, "marker_fill", &COLORS);
        }
        "labels" => {
            m.maybe(1, "series", &[json!(1), json!(1), json!(2)]);
            if m.random.one_in(6) {
                m.op.retain(|k, _| {
                    matches!(k.as_str(), "op" | "sheet" | "name" | "part" | "series")
                });
                m.op.insert("delete".into(), json!(true));
                return;
            }
            m.maybe(6, "point", &[json!(1), json!(2)]);
            m.maybe(
                2,
                "show",
                &[
                    json!(["value"]),
                    json!(["category", "percent"]),
                    json!(["series", "legend_key", "value"]),
                    json!([]),
                ],
            );
            m.some(
                3,
                "position",
                &[
                    "center",
                    "inside_end",
                    "inside_base",
                    "outside_end",
                    "best_fit",
                    "above",
                    "right",
                ],
            );
            m.some(4, "separator", &["; ", "\n"]);
            m.some(4, "number_format", &FORMATS);
        }
        "trendline" => {
            m.maybe(1, "series", &[json!(1), json!(1), json!(2)]);
            if m.random.one_in(3) {
                m.op.insert("trendline".into(), json!(1));
                if m.random.one_in(4) {
                    m.op.retain(|k, _| {
                        matches!(
                            k.as_str(),
                            "op" | "sheet" | "name" | "part" | "series" | "trendline"
                        )
                    });
                    m.op.insert("delete".into(), json!(true));
                    return;
                }
            } else {
                m.op.insert("add".into(), json!(true));
            }
            m.op.remove("fill");
            m.op.remove("font");
            m.some(3, "text", &["Trend"]);
            m.some(
                2,
                "type",
                &[
                    "linear",
                    "exponential",
                    "logarithmic",
                    "polynomial",
                    "power",
                    "moving_average",
                ],
            );
            m.maybe(5, "order", &[json!(2), json!(6)]);
            m.maybe(5, "period", &[json!(2), json!(3)]);
            m.maybe(4, "forward", &[json!(1), json!(0.5)]);
            m.maybe(4, "backward", &[json!(0.5), json!(2)]);
            m.maybe(4, "intercept", &[json!(null), json!(0), json!(1.25)]);
            m.switch(3, "equation");
            m.switch(3, "r_squared");
        }
        "group" => {
            m.maybe(2, "series", &[json!(1), json!(2)]);
            m.some(3, "stacking", &["none", "stacked", "percent"]);
            m.maybe(3, "gap", &[json!(0), json!(75), json!(500)]);
            m.maybe(4, "overlap", &[json!(-100), json!(0), json!(30)]);
            m.maybe(5, "hole", &[json!(10), json!(75)]);
            m.maybe(5, "angle", &[json!(0), json!(270)]);
            m.switch(5, "vary_colors");
            m.switch(5, "markers");
            m.switch(5, "lines");
            m.switch(5, "smooth");
        }
        _ => {}
    }
}

fn place_fields(m: &mut Maker<'_>, name: &str, one_in: usize) {
    m.some(one_in, name, &PLACES);
    if m.op.contains_key(name) {
        m.maybe(3, "dx", &[json!(3), json!(10.5), json!(-4), json!(700)]);
        m.maybe(3, "dy", &[json!(0), json!(4.5), json!(-30), json!(200)]);
    }
}

fn look_fields(m: &mut Maker<'_>) {
    m.some(3, "text", &TEXTS);
    m.some(6, "font", &["Arial", "Noto & Sans"]);
    m.maybe(6, "size", &[json!(8), json!(10.5), json!(24)]);
    m.switch(6, "bold");
    m.switch(7, "italic");
    m.switch(7, "underline");
    m.some(5, "color", &COLORS);
    m.some(6, "align", &["left", "center", "right", "justify"]);
    m.some(6, "valign", &["top", "middle", "bottom"]);
    m.some(4, "fill", &COLORS);
    m.maybe(6, "transparency", &[json!(0), json!(0.25), json!(1)]);
    m.some(4, "line", &COLORS);
    m.maybe(5, "line_width", &[json!(0), json!(2.25)]);
    m.some(5, "dash", &["solid", "dash", "dashDot", "sysDot"]);
    m.switch(8, "start_arrow");
    m.switch(8, "end_arrow");
    m.maybe(
        6,
        "rotation",
        &[json!(30), json!(-200), json!(0), json!(725.5)],
    );
    m.switch(7, "flip_horizontal");
    m.switch(7, "flip_vertical");
    m.switch(9, "hidden");
    m.some(7, "alt_text", &TEXTS);
    m.maybe(
        7,
        "macro",
        &[json!("Run"), json!(null), json!("Module1.Go")],
    );
    m.maybe(
        6,
        "link",
        &[
            json!("https://example.com/?a=1&b=2"),
            json!(null),
            json!("#'My Data'!B2"),
            json!("mailto:a@example.com"),
            json!("#Nowhere!A1"),
        ],
    );
    m.some(8, "link_tip", &["Go <there>"]);
    m.some(6, "placement", &["move_and_size", "move", "free"]);
    m.switch(8, "keep_ratio");
}

fn random_op(random: &mut Random, names: &[(String, String, bool)]) -> Json {
    let kind = random.pick(&[
        "add_chart",
        "change_chart",
        "change_chart",
        "format_chart",
        "format_chart",
        "format_chart",
        "format_chart",
        "format_chart",
        "place_drawing",
        "copy_drawing",
        "add_picture",
        "add_shape",
        "add_shape",
        "change_shape",
        "change_shape",
        "change_shape",
        "delete_drawing",
    ]);
    let mut op = serde_json::Map::new();
    op.insert("op".into(), json!(kind));
    let wants_chart = matches!(kind, "change_chart" | "format_chart");
    let wants_shape = kind == "change_shape" && !random.one_in(8);
    let fits = |chart: bool| if chart { !wants_shape } else { !wants_chart };
    let fitting: Vec<_> = names.iter().filter(|n| fits(n.2)).collect();
    let mut m = Maker { random, op };
    let is_new = kind.starts_with("add_");
    if is_new || fitting.is_empty() {
        m.some(
            1,
            "sheet",
            &["Budget", "Budget", "My Data", "my data", "Notes"],
        );
        if !is_new {
            m.some(1, "name", &["Chart 1", "Nobody"]);
        }
    } else {
        let own = m.random.pick(&fitting);
        m.op.insert("sheet".into(), json!(own.0));
        m.op.insert("name".into(), json!(own.1));
        m.maybe(12, "nth", &[json!(1), json!(2)]);
    }
    match kind {
        "add_chart" => {
            m.some(1, "type", &KINDS);
            if m.random.one_in(3) {
                let count = m.random.below(4);
                let series = (0..count).map(|_| {
                    let op = serde_json::Map::new();
                    let mut one = Maker {
                        random: &mut *m.random,
                        op,
                    };
                    one.some(1, "values", &LISTS);
                    one.some(2, "name", &["Budget!B1", "Typed", "'My Data'!C1"]);
                    one.some(3, "color", &["#C00000", "00FF00"]);
                    Json::Object(one.op)
                });
                let series: Vec<Json> = series.collect();
                m.op.insert("series".into(), json!(series));
                m.some(2, "categories", &LISTS);
            } else {
                m.some(1, "range", &RANGES);
            }
            m.some(3, "title", &TEXTS);
            m.some(4, "x_title", &TEXTS);
            m.some(4, "y_title", &TEXTS);
            m.some(2, "at", &PLACES);
            m.maybe(4, "dx", &[json!(3), json!(10.5)]);
            m.maybe(4, "dy", &[json!(0), json!(4.5)]);
            m.maybe(3, "width", &[json!(300), json!(50.5)]);
            m.maybe(3, "height", &[json!(200), json!(3000)]);
            m.some(3, "legend", &["none", "top", "bottom", "left", "right"]);
            m.switch(3, "stacked");
            m.switch(3, "labels");
            m.some(4, "number_format", &FORMATS);
            m.some(5, "name", &["Mine", "Chart 1"]);
        }
        "change_chart" => {
            m.some(3, "type", &KINDS);
            m.maybe(4, "title", &[json!("Other"), json!(null), json!("a & b")]);
            if m.random.one_in(4) {
                m.some(1, "range", &RANGES);
            }
            m.some(4, "legend", &["none", "top", "bottom", "left", "right"]);
            m.maybe(6, "x_title", &[json!("Across"), json!(null)]);
            m.maybe(6, "y_title", &[json!("Up"), json!(null)]);
            m.switch(5, "labels");
            m.maybe(
                5,
                "colors",
                &[
                    json!(["#112233"]),
                    json!([null, "#FF8000"]),
                    json!([null, null, "00FF00"]),
                ],
            );
            m.maybe(5, "number_format", &[json!("#,##0"), json!(null)]);
        }
        "format_chart" => format_part(&mut m),
        "place_drawing" => {
            place_fields(&mut m, "at", 2);
            m.maybe(2, "width", &[json!(300), json!(50.5)]);
            m.maybe(3, "height", &[json!(200), json!(5)]);
        }
        "copy_drawing" => {
            place_fields(&mut m, "to", 2);
            if m.op.contains_key("to") && m.random.one_in(3) {
                m.some(1, "to", &["Notes!B2", "'My Data'!C3"]);
            }
        }
        "add_picture" => {
            m.some(1, "at", &PLACES);
            m.maybe(1, "data", &[0, 1, 2, 3, 4, 5, 6, 7].map(|i| json!(i)));
            m.maybe(3, "width", &[json!(120), json!(40.5)]);
            m.maybe(3, "height", &[json!(60), json!(5)]);
            m.some(3, "name", &["Logo", "Logo 2", " "]);
            m.some(3, "alt_text", &TEXTS);
            m.maybe(4, "dx", &[json!(3)]);
        }
        "add_shape" => {
            m.some(1, "type", &SHAPE_KINDS);
            m.some(1, "at", &PLACES);
            m.maybe(3, "width", &[json!(140), json!(0)]);
            m.maybe(3, "height", &[json!(33.3), json!(0)]);
            m.some(3, "name", &["Box", "Box 7", "Mark", " "]);
            m.maybe(5, "dx", &[json!(3), json!(-900)]);
            look_fields(&mut m);
        }
        "change_shape" => {
            m.some(9, "type", &SHAPE_KINDS);
            m.some(9, "new_name", &["Renamed", "Box"]);
            m.some(7, "order", &["front", "back", "forward", "backward"]);
            place_fields(&mut m, "at", 6);
            m.maybe(7, "width", &[json!(140), json!(12.25)]);
            m.maybe(7, "height", &[json!(33.3), json!(0)]);
            look_fields(&mut m);
        }
        _ => {}
    }
    Json::Object(m.op)
}

fn chains(name: &str, seed: u64, count: usize, length: usize) {
    let first = base();
    let other = std::env::var("COWORK_DRAWING_SEED").map_or(0, |s| s.parse::<u64>().unwrap());
    let mut random = Random(seed.wrapping_add(other.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
    let mut all = Vec::new();
    for chain in 0..count {
        let mut bytes = first.clone();
        let mut steps = Vec::new();
        for i in 0..length {
            let op = random_op(&mut random, &names_in(&bytes));
            let (words, new) = step(&bytes, &op, &[]);
            let label = format!("{name}-{chain}-{i}");
            steps.push(step_json(&label, &op, words, new.as_ref()));
            bytes = new.unwrap_or(bytes);
        }
        all.push(Json::Array(steps));
    }
    let made = all.iter().flat_map(|c| c.as_array().unwrap());
    let good = made.clone().filter(|s| s.as_array().unwrap().len() == 3);
    let (good, total) = (good.count(), made.count());
    assert!(good * 2 > total, "{good} of {total}");
    expect(AREA, &format!("{name}.json"), lines(&all));
}

#[test]
fn random_chains_1() {
    chains("chains1", 0x9e37_79b9_7f4a_7c15, 40, 12);
}

#[test]
fn random_chains_2() {
    chains("chains2", 0xd1b5_4a32_d192_ed03, 40, 12);
}

#[test]
fn random_chains_3() {
    chains("chains3", 0x94d0_49bb_1331_11eb, 40, 12);
}

#[test]
fn random_chains_4() {
    chains("chains4", 0x2545_f491_4f6c_dd1d, 6, 60);
}

fn merged(base: &Json, more: &Json) -> Json {
    let mut op = base.as_object().unwrap().clone();
    op.extend(more.as_object().unwrap().clone());
    Json::Object(op)
}

fn each(base: Json, more: Json) -> Vec<Json> {
    more.as_array()
        .unwrap()
        .iter()
        .map(|own| merged(&base, own))
        .collect()
}

#[test]
fn charts_one_by_one() {
    let mut ops = Vec::new();
    // Each type becomes each other one.
    for (sheet, name) in [
        ("Budget", "Chart 1"),
        ("Budget", "Chart 2"),
        ("Budget", "Chart 3"),
        ("Budget", "Chart 4"),
        ("My Data", "Chart 1"),
        ("My Data", "Chart 2"),
        ("My Data", "Chart 3"),
        ("My Data", "Mixed"),
    ] {
        for kind in KINDS {
            ops.push(json!({"op": "change_chart", "sheet": sheet, "name": name, "type": kind}));
        }
        let own = json!({"op": "change_chart", "sheet": sheet, "name": name});
        ops.extend(each(own, json!([
            {"range": "Budget!A1:C4"},
            {"range": "Budget!A1:C4", "type": "line"},
            {"series": [{"values": "Budget!B2:B4", "name": "Typed", "color": "#123456"}], "categories": "Budget!A2:A4"},
            {"series": []},
            {"categories": "'My Data'!A2:A5"},
            {"title": null, "x_title": "Across", "y_title": "Up"},
            {"title": "New", "legend": "top", "labels": true, "number_format": "0.00"},
            {"legend": "none", "labels": false, "number_format": null},
            {"colors": ["#112233", null, "445566"]},
            {"colors": ["#112233", "#112233", "#112233", "#112233", "#112233", "#112233"]}
        ])));
        let own = json!({"op": "format_chart", "sheet": sheet, "name": name});
        ops.extend(each(own, json!([
            {"part": "x_axis", "hidden": true, "min": 1, "max": 5},
            {"part": "y_axis", "min": 1, "max": 100, "major": 10, "minor": 5, "log": 10, "tick_labels": "none", "crosses": "min"},
            {"part": "y_axis", "crosses": 4.5, "number_format": null, "gridlines": false, "minor_gridlines": true},
            {"part": "second_y_axis", "min": 0, "font": {"size": 7}},
            {"part": "second_x_axis", "hidden": false},
            {"part": "second_y_title", "text": "Right"},
            {"part": "x_gridlines", "line": "#00B050", "line_width": 1.5, "dash": "dash"},
            {"part": "series", "series": 1, "type": "line", "axis": "second", "smooth": true, "marker": "diamond"},
            {"part": "series", "series": 2, "type": "area"},
            {"part": "series", "series": 1, "delete": true},
            {"part": "series", "series": 2, "axis": "second"},
            {"part": "series", "series": 2, "axis": "first"},
            {"part": "series", "series": 1, "point": 2, "fill": "#FF0000", "line": "none"},
            {"part": "series", "series": 1, "fill": "#00FF00", "line": "#0000FF", "line_width": 3},
            {"part": "series", "series": 1, "marker": "auto", "marker_size": 9, "marker_fill": "#00FF00"},
            {"part": "series", "add": true, "text": "Goal", "values": [5, 6, 7], "categories": ["a", "b", "c"]},
            {"part": "labels", "series": 1, "show": ["value", "category"], "position": "outside_end", "separator": ", "},
            {"part": "labels", "series": 1, "point": 2, "show": ["percent"]},
            {"part": "labels", "series": 1, "position": "center", "number_format": "0%"},
            {"part": "labels", "series": 1, "delete": true},
            {"part": "trendline", "series": 1, "add": true, "type": "polynomial", "order": 3, "equation": true, "r_squared": true},
            {"part": "trendline", "series": 1, "trendline": 1, "forward": 2, "line": "#FF0000"},
            {"part": "trendline", "series": 1, "trendline": 1, "delete": true},
            {"part": "group", "stacking": "percent"},
            {"part": "group", "series": 1, "gap": 40, "overlap": 10},
            {"part": "group", "hole": 30, "angle": 90},
            {"part": "group", "markers": true, "lines": false, "smooth": true},
            {"part": "group", "vary_colors": true},
            {"part": "title", "text": "Look", "font": {"bold": false, "size": 9, "color": "#808080", "font": "Arial"}, "fill": "#EEEEEE", "overlay": true},
            {"part": "legend", "place": "left", "font": {"italic": true}, "overlay": true},
            {"part": "chart_area", "fill": "none", "line": "none"},
            {"part": "plot_area", "fill": "#FFFFCC", "line": "#000000", "dash": "dot"}
        ])));
    }
    for kind in KINDS {
        for range in RANGES {
            ops.push(json!({"op": "add_chart", "sheet": "Notes", "type": kind, "range": range}));
        }
        let own = json!({"op": "add_chart", "sheet": "Notes", "type": kind, "at": "C3"});
        ops.extend(each(own, json!([
            {"series": []},
            {"range": "Budget!A1:C4", "stacked": true, "labels": true, "legend": "left", "title": "T", "x_title": "X", "y_title": "Y", "number_format": "0.0"},
            {"series": [{"values": "Budget!B2:B4"}, {"values": "Budget!C2:C4", "name": "=Budget!$C$1", "color": "ABCDEF"}], "categories": "Budget!A2:A4", "width": 50, "height": 3000}
        ])));
    }
    singles("charts", &base(), &ops, &[]);
}

#[test]
fn shapes_one_by_one() {
    let mut ops = Vec::new();
    for kind in SHAPE_KINDS {
        ops.push(json!({"op": "add_shape", "sheet": "Notes", "type": kind, "at": "B2"}));
        ops.push(json!({"op": "add_shape", "sheet": "My Data", "type": kind, "at": "B2", "text": "a\nb", "fill": "#112233", "line": "#445566", "line_width": 2, "start_arrow": true, "end_arrow": true, "transparency": 0.5, "placement": "free", "rotation": 44}));
    }
    let looks = json!([
        {"text": "One\n\nthree"}, {"text": ""}, {"font": "Arial", "size": 9.5, "bold": true, "italic": false, "underline": true},
        {"color": "#FF0000", "align": "center", "valign": "bottom"}, {"align": "justify"}, {"fill": "none"}, {"fill": "#00FF00", "transparency": 0.3},
        {"transparency": 0.75}, {"line": "none"}, {"line": "#0000FF", "line_width": 0, "dash": "lgDashDot"}, {"start_arrow": true, "end_arrow": false},
        {"rotation": 370.25}, {"rotation": -15}, {"flip_horizontal": true, "flip_vertical": true}, {"flip_horizontal": false},
        {"hidden": true}, {"hidden": false}, {"alt_text": "What <it> shows"}, {"alt_text": ""}, {"macro": "Module1.Run"}, {"macro": null},
        {"link": "https://example.com", "link_tip": "Go"}, {"link": "#Budget!A1"}, {"link": "#'My Data'!B2:C3"}, {"link": null},
        {"placement": "move"}, {"placement": "free"}, {"placement": "move_and_size", "at": "D4"}, {"keep_ratio": true}, {"keep_ratio": false},
        {"new_name": "Other"}, {"type": "star"}, {"type": "elbow"}, {"order": "front"}, {"order": "back"}, {"order": "forward"}, {"order": "backward"},
        {"at": "E5", "dx": 2, "dy": 3.5}, {"width": 200}, {"height": 10}, {"at": "A1", "width": 1, "height": 1}, {}
    ]);
    for (sheet, name) in [
        ("Budget", "Box"),
        ("Budget", "Arrow"),
        ("Budget", "Flow"),
        ("Budget", "Fixed"),
        ("Budget", "Logo"),
        ("Budget", "Chart 1"),
        ("My Data", "Same"),
        ("My Data", "Hidden one"),
    ] {
        let own = json!({"op": "change_shape", "sheet": sheet, "name": name});
        ops.extend(each(own, looks.clone()));
        let own = json!({"sheet": sheet, "name": name});
        ops.extend(each(own, json!([
            {"op": "delete_drawing"}, {"op": "copy_drawing"}, {"op": "copy_drawing", "to": "Notes!C3", "dx": 5}, {"op": "copy_drawing", "to": "A1", "dy": -3},
            {"op": "place_drawing", "at": "H20", "dx": 1.5}, {"op": "place_drawing", "width": 33, "height": 44}, {"op": "place_drawing", "at": "C4", "width": 5}
        ])));
    }
    ops.extend(each(
        json!({"op": "change_shape", "sheet": "My Data", "name": "Same", "nth": 2}),
        looks,
    ));
    for data in 0..8 {
        ops.push(json!({"op": "add_picture", "at": "Notes!C3", "data": data}));
        ops.push(json!({"op": "add_picture", "at": "Budget!C3", "data": data, "width": 100, "alt_text": "x", "name": "Logo"}));
    }
    singles("shapes", &base(), &ops, &[]);
}

/// Requests that people and models get wrong.
#[test]
fn refusals() {
    let chart = json!({"op": "add_chart", "sheet": "Budget", "type": "column"});
    let mut ops = each(
        chart,
        json!([
            {}, {"range": "Budget!A1:A2, Notes!A1:A2"}, {"range": "Budget!A1:A2, C1:C4"}, {"range": "Budget!J1:K4"}, {"range": "nope"}, {"range": ""}, {"range": "Gone!A1:B2"},
            {"range": "A1:C4", "series": [{"values": "B2:B4"}]}, {"range": "A1:C4", "categories": "A2:A4"}, {"range": "A1:C4", "type": "radar"}, {"range": "A1:C4", "type": "Column"},
            {"range": "A1:C4", "width": 49}, {"range": "A1:C4", "height": 3001}, {"range": "A1:C4", "dx": -1}, {"range": "A1:C4", "dy": 10001}, {"range": "A1:C4", "at": "Notes!A1"},
            {"range": "A1:C4", "at": "ZZZZ1"}, {"range": "A1:C4", "legend": "above"}, {"range": "A1:C4", "sheet": "Gone"}, {"range": "A1:C4", "sheet": null},
            {"series": [{"values": "B2:C4"}]}, {"series": [{"values": "B2:B4", "color": "reddish"}]}, {"series": [{"values": "B2:B4", "name": "Gone!A1"}]}, {"series": [{"values": ""}]},
            {"series": [{"values": "B2:B4"}], "categories": "A2:B4"}, {"series": [{"values": "B2:B4"}], "categories": "Gone!A2:B4"}, {"categories": "A2:A4"},
            {"range": "A1:XFD1048576"}, {"range": "A:A"}, {"range": "1:3"}, {"range": "A1"}, {"range": "D2"}, {"range": "'My Data'!A1:D5,'My Data'!A7:D9"}
        ]),
    );
    ops.push(json!({"op": "add_chart", "sheet": "Budget", "type": "line", "series": vec![json!({"values": "B2:B4"}); 51]}));
    ops.extend(each(json!({"op": "change_chart", "sheet": "Budget", "name": "Chart 1"}), json!([
        {}, {"name": "Nobody"}, {"name": "Logo"}, {"nth": 0}, {"nth": 2}, {"type": "radar"}, {"colors": ["#FF0000", null, "#00FF00"]}, {"colors": ["red-ish"]}, {"colors": []},
        {"legend": "above"}, {"type": "pie", "x_title": "Item"}, {"title": ""}, {"range": "Notes!A1:B3"}, {"range": "A1:C4", "series": []}, {"sheet": "Notes"}, {"sheet": null},
        {"labels": true, "type": "scatter"}, {"range": "A1:E5"}
    ])));
    ops.extend(each(json!({"op": "format_chart", "sheet": "Budget", "name": "Chart 1"}), json!([
        {}, {"part": ""}, {"part": "roof"}, {"part": "title"}, {"part": "title", "min": 3}, {"part": "series"}, {"part": "series", "series": 9, "fill": "none"}, {"part": "series", "series": 0, "fill": "none"},
        {"part": "series", "series": 1}, {"part": "series", "series": 1, "add": true}, {"part": "series", "series": 1, "type": "pie"}, {"part": "series", "series": 1, "type": "x"},
        {"part": "series", "series": 1, "axis": "third"}, {"part": "series", "series": 1, "values": 5}, {"part": "series", "series": 1, "values": ["a"]}, {"part": "series", "series": 1, "values": "B2:C4"},
        {"part": "series", "series": 1, "values": vec![1; 1001]}, {"part": "series", "series": 1, "values": []}, {"part": "series", "series": 1, "categories": {}}, {"part": "series", "series": 1, "marker": "heart"}, {"part": "series", "series": 1, "marker_size": 1},
        {"part": "series", "series": 1, "marker_size": 73}, {"part": "series", "series": 1, "point": 0, "fill": "none"}, {"part": "series", "series": 1, "point": 4, "fill": "none"}, {"part": "series", "series": 1, "point": 9999999, "fill": "none"},
        {"part": "series", "series": 1, "fill": "blurple"}, {"part": "series", "series": 1, "line_width": -1}, {"part": "series", "series": 1, "line_width": 1585}, {"part": "series", "series": 1, "dash": "wavy"},
    ])));
    ops.extend(each(json!({"op": "format_chart", "sheet": "Budget", "name": "Chart 1"}), json!([
        {"part": "second_y_axis", "min": 0}, {"part": "labels", "series": 1, "position": "left"}, {"part": "labels", "series": 1, "position": "nowhere"}, {"part": "labels", "series": 1, "show": ["price"]}, {"part": "labels"}, {"part": "labels", "series": 7, "show": ["value"]},
        {"part": "chart", "blanks": "hole"}, {"part": "chart", "style": 0}, {"part": "chart", "style": 49}, {"part": "chart", "fill": "none"}, {"part": "y_axis", "min": 5, "max": 1}, {"part": "y_axis", "log": 1}, {"part": "y_axis", "log": 1001},
        {"part": "y_axis", "major": 0}, {"part": "y_axis", "major": -1}, {"part": "y_axis", "crosses": "middle"}, {"part": "y_axis", "crosses": []}, {"part": "y_axis", "tick_labels": "up"}, {"part": "y_axis", "ticks": "up"}, {"part": "y_axis", "rotation": 91},
        {"part": "y_axis", "rotation": -91}, {"part": "x_axis", "min": 3}, {"part": "title", "font": {"size": 0.5}}, {"part": "title", "font": {"color": "x"}}, {"part": "title", "text": "a", "rotation": 100}, {"part": "legend", "place": "middle"},
        {"part": "trendline", "series": 1}, {"part": "trendline", "series": 1, "trendline": 1, "fill": "none"}, {"part": "trendline", "series": 1, "add": true, "type": "wild"}, {"part": "trendline", "series": 1, "add": true, "type": "polynomial", "order": 7},
        {"part": "trendline", "series": 1, "add": true, "type": "moving_average", "period": 1}, {"part": "trendline", "series": 1, "add": true, "forward": -1}, {"part": "group", "stacking": "high"}, {"part": "group", "gap": 501}, {"part": "group", "overlap": 101},
        {"part": "group", "hole": 50}, {"part": "group", "angle": 10}, {"part": "group", "series": 5, "gap": 5}, {"part": "group"}, {"part": "title", "delete": true}, {"part": "title", "add": true}, {"part": "x_gridlines", "fill": "none"}, {"part": "chart", "delete": true}
    ])));
    ops.extend(each(json!({"sheet": "Budget", "name": "Chart 1"}), json!([
        {"op": "place_drawing"}, {"op": "place_drawing", "dx": 1}, {"op": "place_drawing", "at": "Notes!A1"}, {"op": "place_drawing", "width": 4.9}, {"op": "place_drawing", "height": 10001}, {"op": "place_drawing", "at": "A0"}, {"op": "place_drawing", "at": "A1:B2"},
        {"op": "copy_drawing", "from_file": "b.xlsx"}, {"op": "copy_drawing", "to": "Gone!A1"}, {"op": "copy_drawing", "to": "?"}, {"op": "copy_drawing", "name": "x"}, {"op": "delete_drawing", "name": "x"}, {"op": "delete_drawing", "nth": 5}, {"op": "delete_drawing", "sheet": "Notes"},
        {"op": "change_shape", "width": -1}, {"op": "change_shape", "height": 10001}, {"op": "change_shape", "new_name": ""}, {"op": "change_shape", "new_name": "x".repeat(256)}, {"op": "change_shape", "order": "top"}, {"op": "change_shape", "text": "x"}, {"op": "change_shape", "type": "oval"}
    ])));
    ops.extend(each(json!({"op": "change_shape", "sheet": "Budget", "name": "Box"}), json!([
        {"size": 0.5}, {"size": 4001}, {"color": "x"}, {"fill": "x"}, {"line": "x"}, {"align": "middle"}, {"valign": "center"}, {"transparency": 1.1}, {"transparency": -0.1}, {"line_width": -1}, {"line_width": 1585}, {"dash": "dash_dot"}, {"rotation": 1e300},
        {"macro": ""}, {"macro": "a b"}, {"macro": "x".repeat(300)}, {"link": "ftp://x"}, {"link": "#"}, {"link": "#A1"}, {"link": "#Total"}, {"link": "#Budget!A1:"}, {"link": "javascript:x"}, {"link": "https://a b"}, {"placement": "stay"}, {"dx": 3}, {"at": "Notes!A1"},
        {"type": "line"}, {"type": "blob"}, {"type": ""}, {"text": "x".repeat(32768)}, {"alt_text": "x".repeat(40000)}, {"font": ""}, {"start_arrow": true}
    ])));
    ops.extend(each(
        json!({"op": "change_shape", "sheet": "Budget", "name": "Arrow"}),
        json!([{"text": "x"}, {"fill": "#FF0000"}, {"type": "curve"}, {"type": "oval"}]),
    ));
    ops.extend(each(json!({"op": "add_shape", "type": "oval", "at": "Budget!A1"}), json!([
        {}, {"at": "A1"}, {"at": "Gone!A1"}, {"sheet": "Notes"}, {"sheet": "Gone"}, {"type": "blob"}, {"width": -1}, {"name": ""}, {"name": "x".repeat(300)}, {"type": "line", "text": "x"}, {"type": "line", "fill": "#FF0000"}, {"link": "#Gone!A1"}
    ])));
    ops.extend(each(json!({"op": "add_picture", "at": "Budget!A1"}), json!([
        {}, {"path": "logo.png"}, {"data": "?"}, {"data": "R0lG"}, {"data": ""}, {"data": "AAAA="}, {"data": " AA== "}, {"data": 0, "width": 4}, {"data": 3, "height": 5}, {"data": 0, "at": "A1"}, {"data": 0, "at": "Gone!A1"}, {"data": 0, "sheet": "Gone"}, {"data": 0, "sheet": "Gone", "at": "A1"},
        {"data": 0, "sheet": "Notes", "at": "B2"}
    ])));
    singles("refusals", &base(), &ops, &[]);
}

/// Every field of every operation with values of each type. Only a hash of the errors is kept.
#[test]
fn wrong_fields() {
    let values = [
        json!(null),
        json!(true),
        json!(5),
        json!(-1),
        json!(1.5),
        json!(100000.0),
        json!(1e30),
        json!(1e16),
        json!(1.5e-7),
        json!(-1.2345e22),
        json!(0.00001),
        json!(1234567890123456.0),
        json!(-0.0),
        json!(5_000_000_000u64),
        json!(-5_000_000_000i64),
        json!(u64::MAX),
        json!("a \"b\"\n\u{1b}é"),
        json!([]),
        json!([null]),
        json!(["a", 1]),
        json!([{"values": "A1"}]),
        json!([{"values": 3, "zebra": 1}]),
        json!([{"apple": 1}]),
        json!({}),
        json!({"bold": 1}),
        json!({"size": "x", "a": 1}),
    ];
    let mut all = Vec::new();
    for op in OPS {
        let least = match op {
            "add_chart" => json!({"op": op, "type": "column"}),
            "format_chart" => json!({"op": op}),
            "add_shape" => json!({"op": op, "type": "oval", "at": "A1"}),
            "add_picture" => json!({"op": op, "at": "A1"}),
            "paste_drawing" => {
                json!({"op": op, "at": "A1", "clip": {"name": "a", "anchor": "", "width": 1, "height": 2, "links": [], "parts": []}})
            }
            _ => json!({"op": op, "name": "x"}),
        };
        assert!(parse_ops(&json!([least])).is_ok(), "{op}");
        let mut fields: Vec<String> = Vec::new();
        let mut unknown = least.clone();
        unknown["zz"] = json!(1);
        let error = parse_ops(&json!([unknown])).unwrap_err();
        fields.extend(error.split('`').skip(1).step_by(2).map(str::to_owned));
        let outer = "sheet type at dx dy width height name nth new_name order look op";
        fields.extend(
            outer
                .split(' ')
                .filter(|_| op.ends_with("shape"))
                .map(str::to_owned),
        );
        for field in fields {
            let mut errors = String::new();
            for (i, value) in values.iter().enumerate() {
                let mut own = least.clone();
                own[&field] = value.clone();
                let error = match field.as_str() {
                    "op" => String::new(),
                    // Rust takes a list for the fields of these in their order, which nobody writes.
                    "font" | "clip" if value.is_array() && !op.ends_with("shape") => "list".into(),
                    _ => parse_ops(&json!([own])).err().unwrap_or_default(),
                };
                let _ = writeln!(errors, "{i} {}", plain(&error));
            }
            detail(&format!("wrong-{op}-{field}"), &errors);
            all.push(json!([least, field, hash(&errors)]));
        }
        let mut errors = Vec::new();
        for missing in least.as_object().unwrap().keys().filter(|k| *k != "op") {
            let mut own = least.clone();
            own.as_object_mut().unwrap().remove(missing);
            errors.push(json!([
                missing,
                plain(&parse_ops(&json!([own])).unwrap_err())
            ]));
        }
        all.push(json!([least, errors]));
    }
    let given: Vec<Json> = vec![json!({"values": values})];
    expect(AREA, "wrong_fields.json", lines(&[given, all].concat()));
    // The words that show how each one is written.
    let usage: Vec<Json> = OPS
        .iter()
        .map(|op| {
            let error = parse_ops(&json!([{"op": op, "zz": 1}])).unwrap_err();
            let own = USAGE.iter().find(|u| u.0 == *op);
            if let Some(own) = own {
                assert!(error.contains(own.2));
            }
            let error = error.split_once("): ").unwrap().1;
            json!([
                op,
                hash(error.strip_suffix(" Nothing was changed.").unwrap())
            ])
        })
        .collect();
    expect(AREA, "usage.json", lines(&usage));
}

fn sheet_names(bytes: &[u8]) -> Vec<String> {
    read(bytes)
        .sheets
        .iter()
        .map(|s| s.name.to_string())
        .collect()
}

fn clip_json(clip: &DrawingClip) -> Json {
    serde_json::to_value(clip).unwrap()
}

/// Drawings that go to another workbook, or come back to their own one.
#[test]
fn clips() {
    let first = base();
    // Formulas that can't be looked up in another workbook, and a title from a cell.
    let title = r#"<c:tx><c:strRef><c:f>[3]Old!$A$1</c:f><c:strCache><c:ptCount val="2"/><c:pt idx="0"><c:v>From a</c:v></c:pt><c:pt idx="1"><c:v>cell &amp; more</c:v></c:pt></c:strCache></c:strRef></c:tx>"#;
    let parts = changed(unpacked(&first), "xl/charts/chart1.xml", |xml| {
        let (start, end) = (
            xml.find("<c:tx>").unwrap(),
            xml.find("</c:tx>").unwrap() + 7,
        );
        format!("{}{title}{}", &xml[..start], &xml[end..])
            .replace("<c:chart>", "<c:pivotSource><c:name>[a.xlsx]S!P</c:name><c:fmtId val=\"0\"/></c:pivotSource><c:chart>")
            .replacen("Budget!$C$2:$C$4", "Budget!$C$2:$C$4*2", 1)
    });
    let parts = changed(parts, "xl/charts/chart2.xml", |xml| {
        xml.replacen("'My Data'!$A$2:$A$5", "Gone:Budget!$A$2:$A$5", 1)
            .replacen("'My Data'!$B$1", "", 1)
            .replacen(
                "'My Data'!$C$2:$C$5",
                "('My Data'!$C$2:$C$3,'My Data'!$C$5)",
                1,
            )
            .replacen("'My Data'!$C$1", "'It''s'!Name", 1)
            .replacen("'My Data'!$D$1", "[2]Sheet1!$D$1", 1)
    });
    let source = packed(&parts);
    let book = read(&source);
    let sheets = sheet_names(&source);
    let addresses = ["file:///Users/Shared/My%20costs.xlsx", "costs.xlsx"];
    let mut taken = Vec::new();
    for (sheet, own) in book.sheets.iter().enumerate() {
        for d in own.drawings.iter() {
            let which = Which {
                sheet,
                name: &d.name,
                nth: None,
            };
            // Links to places of the workbook can't be taken along in Rust.
            let Ok(clip) = DrawingClip::read(&source, &book, &which) else {
                continue;
            };
            taken.push((sheet, d.name.to_string(), clip));
        }
    }
    let mut all: Vec<Json> = Vec::new();
    let mut listed = Vec::new();
    for (sheet, name, clip) in &taken {
        let mut own = clip_json(clip);
        let mut anchor = String::new();
        say(
            &root_of(own["anchor"].as_str().unwrap().as_bytes()),
            &mut anchor,
        );
        all.push(own.clone());
        let more = clip
            .clone()
            .from_file(addresses[all.len() / 2 % 2], sheets.clone());
        all.push(clip_json(&more));
        own["anchor"] = json!(hash(anchor));
        for part in own["parts"].as_array_mut().unwrap() {
            part["data"] = json!(hash(part["data"].as_str().unwrap()));
        }
        listed.push(json!([sheet, name, own]));
    }
    expect(AREA, "clip_source.xlsx", &source);
    expect(AREA, "clips.json", lines(&listed));
    let mut chains = Vec::new();
    for (target, bytes) in [("other", other_base()), ("base", first)] {
        let mut bytes = bytes;
        let mut steps = Vec::new();
        for i in 0..all.len() {
            let at = ["Report!B3", "Report!H30", "C70"][i % 3];
            let at = if target == "base" { "Notes!C3" } else { at };
            let op = json!({"op": "paste_drawing", "at": at, "dx": i, "clip": i});
            let (words, new) = step(&bytes, &op, &all);
            let label = format!("clips-{target}-{i}");
            steps.push(step_json(&label, &op, words, new.as_ref()));
            bytes = new.unwrap_or(bytes);
        }
        chains.push(json!([target, steps]));
    }
    expect(AREA, "pastes.json", lines(&chains));
    // Charts of the other workbook keep their values.
    let paths = [
        ("/a/b/My costs.xlsx", "/a/b/c.xlsx"),
        ("/a/b/My costs.xlsx", "/a/c.xlsx"),
        ("/a/b/100% größer.xlsx", "/a/c.xlsx"),
        ("/a/./b.xlsx", "/a/c.xlsx"),
        ("/a//b.xlsx", "/a/c.xlsx"),
        ("b.xlsx", "c.xlsx"),
        ("x/b.xlsx", "c.xlsx"),
        ("/b.xlsx", "/c.xlsx"),
        ("/a/(b)~[1]-_.xlsx", "/c.xlsx"),
    ];
    let mut names: Vec<Json> = paths
        .iter()
        .map(|(a, b)| json!([a, b, link_address(a.as_ref(), b.as_ref())]))
        .collect();
    for address in [
        "file:///Users/Shared/My%20costs.xlsx",
        "costs.xlsx",
        "C:\\x\\a%2",
        "a/%C3%A4%zz%FF.xlsx",
        "",
        "x/",
        "%41%4",
    ] {
        names.push(json!([address, file_name(address)]));
    }
    expect(AREA, "addresses.json", lines(&names));
}

/// Charts keep up with their cells.
#[test]
fn values_change() {
    let mut bytes = base();
    let mut random = Random(0x1234_5678_9abc_def1);
    let mut steps = Vec::new();
    let cells = [
        "Budget!B2",
        "Budget!B3",
        "Budget!C4",
        "Budget!A2",
        "Budget!B1",
        "Budget!E2",
        "'My Data'!A2",
        "'My Data'!B3",
        "'My Data'!C4",
        "'My Data'!D5",
        "'My Data'!C1",
        "Notes!A1",
    ];
    let values = [
        json!(7),
        json!(0.125),
        json!(-1e9),
        json!(1e-9),
        json!("word"),
        json!("a & b"),
        json!(null),
        json!(true),
        json!(45010),
        json!(1.0e20),
    ];
    for i in 0..60 {
        let changes: Vec<Json> = (0..=random.below(3))
            .map(|_| json!([random.pick(&cells), random.pick(&values)]))
            .collect();
        let ops: Vec<Json> = changes
            .iter()
            .map(|c| match c[1].is_null() {
                true => json!({"op": "clear", "range": c[0], "what": "values"}),
                false => json!({"op": "set", "range": c[0], "value": c[1]}),
            })
            .collect();
        bytes = edited(&bytes, json!(ops));
        let state = state(&bytes);
        detail(&format!("values-{i}"), &state);
        // Totals are calculated, so the cells with formulas are listed as well.
        let book = read(&bytes);
        let totals = ["D2", "D3", "D4", "D5"].map(|cell| {
            let area = crate::sheets::model::Area::parse(cell).unwrap();
            let cell = book.sheets[0].cell(area.top, area.left);
            match cell.map(|c| c.value.clone()) {
                Some(crate::sheets::model::Value::Number(v)) => json!(v),
                Some(crate::sheets::model::Value::Error(e)) => json!({"error": e.as_str()}),
                other => json!(format!("{other:?}")),
            }
        });
        steps.push(json!([changes, totals, hash(&state)]));
    }
    expect(AREA, "values.json", lines(&steps));
}

/// Prints how long changes in big workbooks take. `blood bench -k sheet_drawings` does the same in Blood:
/// `cargo test --release -p cowork-office --lib sheet_drawings::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use crate::sheets::edit::Known;

    fn sheet(rows: usize) -> Vec<u8> {
        let mut parts = unpacked(&blank_xlsx(&["Data".into()]).unwrap());
        let mut xml = String::from(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
        );
        for i in 1..=rows {
            write!(
                xml,
                r#"<row r="{i}"><c r="A{i}"><v>{}</v></c><c r="B{i}"><v>{}.5</v></c></row>"#,
                i * 7919 % 10_007,
                i * 31 % 997
            )
            .unwrap();
        }
        xml.push_str("</sheetData></worksheet>");
        parts.insert("xl/worksheets/sheet1.xml".into(), xml.into_bytes());
        packed(&parts)
    }
    fn measure(name: &str, bytes: &[u8], ops: &Json) -> Vec<u8> {
        let known = Known::read(bytes).unwrap();
        let ops = parse_ops(ops).unwrap();
        let mut times = Vec::new();
        let mut result = Vec::new();
        for _ in 0..3 {
            let start = std::time::Instant::now();
            result = known.edit(bytes, &ops).unwrap().0.bytes;
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!("{name}: {:.2} ms", times[1]);
        result
    }

    let charts: Vec<Json> = (0..1000)
        .map(|i| {
            json!({"op": "add_chart", "sheet": "Data", "type": "column", "range": "A1:B20",
                "name": format!("C{i}"), "at": format!("D{}", i * 16 + 1)})
        })
        .collect();
    let many = measure("add 1,000 charts", &sheet(20), &json!(charts));
    let change = json!([{"op": "format_chart", "sheet": "Data", "name": "C500", "part": "series",
        "series": 1, "fill": "#112233"}]);
    measure("change 1 of 1,000 charts", &many, &change);
    let cell = json!([{"op": "set", "range": "Data!F50", "value": 5}]);
    measure("a cell that none of 1,000 charts shows", &many, &cell);
    let long = json!([{"op": "add_chart", "sheet": "Data", "type": "line", "name": "Long",
        "series": vec![json!({"values": "A1:A20000"}); 5]}]);
    let long = measure("add a chart of 100,000 points", &sheet(20_000), &long);
    let cell = json!([{"op": "set", "range": "Data!A51", "value": 5}]);
    measure("a cell that this chart shows", &long, &cell);
    measure("the same cell without a chart", &sheet(20_000), &cell);

    let mut state = 88_172_645_463_325_252_u64;
    let mut pixels = Vec::new();
    for _ in 0..2640 * 2640 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        pixels.extend([state as u8, (state >> 8) as u8, (state >> 16) as u8, 255]);
    }
    let file = encode_png(&RasterPage {
        width: 2640,
        height: 2640,
        rgba: pixels,
    })
    .unwrap();
    println!("a picture of {} bytes", file.len());
    let add =
        json!([{"op": "add_picture", "at": "Data!D2", "name": "P", "data": BASE64.encode(&file)}]);
    let with = measure("add the picture", &sheet(20), &add);
    let copy = json!([{"op": "copy_drawing", "sheet": "Data", "name": "P", "to": "H20"}]);
    measure("copy the picture", &with, &copy);
}
