//! Fixtures for `blood/sheet_pivots`.
//!
//! Each case is a chain of changes to one pivot table. Its parts go through text and back between
//! the steps, so reading and writing are compared as well. Only hashes of the results are kept: set
//! `COWORK_PIVOT_DETAIL` to a folder to get everything as text.

use std::collections::HashMap;
use std::fmt::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use serde_json::{Map, Value as Json, json};

use super::expect;
use crate::sheets::edit::format_number;
use crate::sheets::model::{
    Area, CellFill, Edge, ErrorKind, FileKind, Sheet, Style, StyleChange, Theme, Value, Workbook,
};
use crate::sheets::numfmt::format_value;
use crate::sheets::pivot::cache::{Data, Fresh, from_records, from_source, moves};
use crate::sheets::pivot::change::{Label, Wish, apply, choose_like, rebase};
use crate::sheets::pivot::compute::items_with_data;
use crate::sheets::pivot::compute::{Layout, Placed, Role, lay_out};
use crate::sheets::pivot::filter::{self, FilterWish, Period};
use crate::sheets::pivot::looks::PivotParts;
use crate::sheets::pivot::read;
use crate::sheets::pivot::write::{self, Changes};
use crate::sheets::pivot::{
    Axis, BaseItem, Cache, Captions, FilterKind, GroupKind, Item, Line, LineKind, Pivot,
    PivotField, PivotStyle, Source, words,
};
use crate::sheets::styles::{StyleSheet, to_hex};
use crate::sheets::xml::{Document, Element, Node};

const AREA: &str = "sheet_pivots";
const PART: &str = "xl/pivotTables/pivotTable1.xml";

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

    fn pick<'a>(&mut self, all: &[&'a str]) -> &'a str {
        all[self.below(all.len())]
    }
}

/// FNV-1a.
fn hash(text: &str) -> String {
    let mut own = 0xcbf2_9ce4_8422_2325u64;
    for b in text.bytes() {
        own = (own ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{:08x}", (own ^ (own >> 32)) as u32)
}

// What the results look like as text. The Blood tests write them in the same way.

fn number(v: f64) -> String {
    format_number(v + 0.0)
}

fn say_item(item: &Item) -> String {
    match item {
        Item::Blank => "-".into(),
        Item::Number(v) => format!("n{}", number(*v)),
        Item::Date(v) => format!("d{}", number(*v)),
        Item::Text(text) => format!("s{text}"),
        Item::Bool(v) => format!("b{v}"),
        Item::Error(e) => format!("e{}", e.as_str()),
    }
}

fn say_items(items: &[Item]) -> String {
    items.iter().map(say_item).collect::<Vec<_>>().join("|")
}

fn say_option<T: std::fmt::Display>(own: &Option<T>) -> String {
    own.as_ref().map_or("-".into(), |v| format!("={v}"))
}

fn say_flags(all: &[bool]) -> String {
    all.iter().map(|v| if *v { '1' } else { '0' }).collect()
}

fn say_source(source: &Source) -> String {
    match source {
        Source::Range { sheet, area } => format!("range {sheet}!{area}"),
        Source::Name(name) => format!("name {name}"),
        Source::Ranges(parts) => {
            let mut out = String::from("ranges");
            for part in parts {
                let _ = write!(out, " [{}", say_source(&part.place));
                for page in &part.pages {
                    let _ = write!(out, ",{}", say_option(page));
                }
                out.push(']');
            }
            out
        }
        Source::File { file, place } => {
            let place = place.as_ref().map(|p| say_source(p));
            format!("file {file} {}", say_option(&place))
        }
        Source::Other(why) => format!("other {why}"),
    }
}

fn say_cache(cache: &Cache) -> String {
    let mut out = format!(
        "cache {} {}\n{}\n",
        cache.id,
        say_option(&cache.obstacle),
        say_source(&cache.source)
    );
    for field in &cache.fields {
        let _ = write!(
            out,
            "field {} {} {} {} [{}]",
            field.name,
            field.format,
            say_option(&field.formula),
            say_flags(&[field.is_stored, field.lists_items]),
            say_items(&field.items)
        );
        if let Some(group) = &field.group {
            let _ = write!(out, " group {}", group.base);
            match &group.kind {
                GroupKind::Steps(s) => {
                    let _ = write!(
                        out,
                        " {} {} {} {} {}",
                        s.by.name(),
                        number(s.start),
                        number(s.end),
                        number(s.interval),
                        say_flags(&[s.auto_start, s.auto_end])
                    );
                }
                GroupKind::Picked(places) => {
                    let _ = write!(out, " {places:?}");
                }
            }
            let _ = write!(out, " [{}]", say_items(&group.items));
        }
        out.push('\n');
    }
    for own in &cache.calculated {
        let _ = writeln!(out, "calculated {} {} {}", own.field, own.item, own.formula);
    }
    out
}

fn say_axis(axis: &[Axis]) -> String {
    let one = |a: &Axis| match a {
        Axis::Field(field) => field.to_string(),
        Axis::Values => "v".into(),
    };
    axis.iter().map(one).collect::<Vec<_>>().join(",")
}

fn say_line(line: &Line) -> String {
    let kind = match line.kind {
        LineKind::Item => "i".into(),
        LineKind::Subtotal(own) => format!("s{}", say_option(&own.map(|f| f.op_name()))),
        LineKind::Grand => "g".into(),
        LineKind::Blank => "b".into(),
    };
    format!("{kind} {} {:?}", line.data, line.path)
}

fn say_lines(lines: &[Line]) -> String {
    lines.iter().map(say_line).collect::<Vec<_>>().join("; ")
}

fn say_field(field: &PivotField) -> String {
    let mut out = format!(
        "{} {} {:?} {} {:?}",
        say_option(&field.caption),
        say_flags(&[
            field.compact,
            field.outline,
            field.subtotal_on_top,
            field.default_subtotal,
            field.show_empty,
            field.blank_line,
            field.repeat_labels,
            field.include_new,
            field.several,
        ]),
        field.order as u8,
        say_option(&field.order_by),
        field.order_in
    );
    for function in &field.subtotals {
        let _ = write!(out, " {}", function.op_name());
    }
    for item in &field.items {
        let _ = write!(
            out,
            " {}/{}",
            item.item,
            say_flags(&[item.hidden, item.collapsed, item.gone])
        );
        if let Some(caption) = &item.caption {
            let _ = write!(out, "={caption}");
        }
    }
    out
}

fn say_pivot(pivot: &Pivot) -> String {
    let mut out = format!(
        "pivot {} {} {} {} {} {} {} {}\n",
        pivot.name,
        pivot.area,
        pivot.first_header_row,
        pivot.first_data_row,
        pivot.first_data_col,
        pivot.page_wrap,
        pivot.indent,
        say_flags(&[
            pivot.date1904,
            pivot.page_across,
            pivot.total_row,
            pivot.total_column,
            pivot.show_headers,
            pivot.merge_labels,
            pivot.compact,
            pivot.outline,
            pivot.fits_columns,
            pivot.hides_values_row,
        ])
    );
    for field in &pivot.fields {
        let _ = writeln!(out, "field {}", say_field(field));
    }
    let _ = writeln!(
        out,
        "axes {} / {} / {}",
        say_axis(&pivot.rows),
        say_axis(&pivot.columns),
        pivot
            .pages
            .iter()
            .map(|p| format!("{}{}", p.field, say_option(&p.item)))
            .collect::<Vec<_>>()
            .join(",")
    );
    for data in &pivot.data {
        let base = match data.base_item {
            BaseItem::Previous => "previous".into(),
            BaseItem::Next => "next".into(),
            BaseItem::Item(item) => item.to_string(),
        };
        let _ = writeln!(
            out,
            "data {} {} {} {} {} {base} {}",
            data.field,
            data.name,
            data.function.op_name(),
            data.show_as.op_name(),
            data.base_field,
            say_option(&data.format)
        );
    }
    for filter in &pivot.filters {
        let own = FilterWish::of(pivot, filter);
        let label = |l: &Option<Label>| {
            say_option(&l.as_ref().map(|l| match l {
                Label::Bool(v) => format!("b{v}"),
                Label::Number(v) => format!("n{}", number(*v)),
                Label::Text(text) => format!("s{text}"),
            }))
        };
        let _ = writeln!(
            out,
            "filter {} {} {} is{} value{} and{} of{} count{} percent{} sum{}",
            filter.field,
            filter.measure,
            own.by,
            say_option(&own.is),
            label(&own.value),
            label(&own.and),
            say_option(&own.of),
            say_option(&own.count.map(number)),
            say_option(&own.percent.map(number)),
            say_option(&own.sum.map(number))
        );
    }
    let c = &pivot.captions;
    let _ = writeln!(
        out,
        "captions {} {} {} {} {} {}",
        c.values,
        say_option(&c.grand),
        say_option(&c.rows),
        say_option(&c.columns),
        say_option(&c.missing),
        say_option(&c.error)
    );
    let s = &pivot.style;
    let _ = writeln!(
        out,
        "style {} {}",
        say_option(&s.name),
        say_flags(&[
            s.row_headers,
            s.column_headers,
            s.row_stripes,
            s.column_stripes
        ])
    );
    let _ = writeln!(out, "rows {}", say_lines(&pivot.row_lines));
    let _ = writeln!(out, "columns {}", say_lines(&pivot.column_lines));
    let _ = writeln!(
        out,
        "why {} {}",
        say_option(&pivot.obstacle),
        say_option(&pivot.why_fixed())
    );
    out
}

/// Sums of many numbers can differ in the last digit, as the order is not the same.
fn say_value(value: &Value) -> String {
    match value {
        Value::Empty => String::new(),
        Value::Number(v) if *v == 0.0 || v.abs() < 1e-9 => "0".into(),
        Value::Number(_) => format_value("0.0000000000E+00", value, false).text,
        Value::Text(text) => format!("'{text}"),
        Value::Bool(v) => v.to_string(),
        Value::Error(e) => e.as_str().into(),
    }
}

/// What a cell shows. Blood follows Excel where Rust doesn't: TRUE and errors are text in labels, and a count of zero or a
/// calculated field without records is not the same as in Rust. So those say the same here, and Blood has its own tests.
fn say_shown(cell: &Placed, missing: Option<&str>) -> String {
    let is_missing = match (&cell.value, missing) {
        (Value::Text(text), Some(missing)) => **text == *missing,
        (Value::Number(v), Some(missing)) => missing.trim().parse() == Ok(*v),
        _ => false,
    };
    match say_value(&cell.value).as_str() {
        "0" | "" if cell.role == Role::Value => "-".into(),
        _ if cell.role == Role::Value && is_missing => "-".into(),
        "true" => "'TRUE".into(),
        "false" => "'FALSE".into(),
        error if error.starts_with('#') && cell.role != Role::Value => format!("'{error}"),
        other => other.into(),
    }
}

fn say_placed(cell: &Placed, missing: Option<&str>) -> String {
    let role = match cell.role {
        Role::Heading => "h".into(),
        Role::ValueName => "n".into(),
        Role::RowLabel { indent } => format!("r{indent}"),
        Role::ColumnLabel => "c".into(),
        Role::Value => "v".into(),
    };
    format!(
        "{},{} {role} {} {}",
        cell.row,
        cell.col,
        say_option(&cell.format),
        say_shown(cell, missing)
    )
}

fn say_layout(layout: &Layout, missing: Option<&str>) -> String {
    let mut out = format!("{}x{}\n", layout.rows, layout.cols);
    for cell in &layout.cells {
        let _ = writeln!(out, "{}", say_placed(cell, missing));
    }
    for (name, choice) in &layout.pages {
        let _ = writeln!(
            out,
            "page {} / {}",
            say_placed(name, None),
            say_placed(choice, None)
        );
    }
    for area in &layout.merges {
        let _ = writeln!(out, "merge {area}");
    }
    out
}

/// An element with its attributes in order, so that only what they say counts.
fn say_xml(e: &Element, out: &mut String) {
    let _ = write!(out, "<{}", e.name);
    let mut attrs: Vec<(String, String)> = e.attrs().map(|(n, v)| (n.to_owned(), v)).collect();
    attrs.sort();
    for (name, value) in attrs {
        let _ = write!(out, " {name}=\"{value}\"");
    }
    out.push_str(">\n");
    for child in &e.children {
        if let Node::Element(child) = child {
            say_xml(child, out);
        }
    }
    out.push_str("</>\n");
}

fn canonical(doc: &Document) -> String {
    let mut out = String::new();
    say_xml(&doc.root, &mut out);
    out
}

fn say_change(change: &StyleChange) -> String {
    let edge = |e: &Option<Edge>| {
        let own = e.map(|e| format!("{:?} {}", e.style, to_hex(e.color)));
        say_option(&own)
    };
    let fill = match &change.fill {
        None => "-".into(),
        Some(CellFill::Solid(color)) => to_hex(*color),
        Some(CellFill::Gradient(..)) => "gradient".into(),
    };
    let edges = [
        change.borders.left,
        change.borders.top,
        change.borders.right,
        change.borders.bottom,
    ];
    format!(
        "{} {} {fill} {}",
        say_option(&change.bold),
        say_option(&change.color.map(to_hex)),
        edges.iter().map(edge).collect::<Vec<_>>().join(" ")
    )
}

fn say_places(places: &[Option<impl std::fmt::Display>]) -> String {
    places.iter().map(say_option).collect::<Vec<_>>().join(" ")
}

// The data.

const HEADINGS: [&str; 9] = [
    "Region", "Product", "Size", "Day", "Sales", "Units", "Mixed", "Flag", "Note",
];

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// A row of data.
fn data_row(random: &mut Random, kind: usize) -> Vec<Value> {
    let region = match random.below(6) {
        0 => Value::Empty,
        n => text(["North", "South", "East", "north", "Süd \"x\" & <y>"][n - 1]),
    };
    let product = ["Desk", "Lamp", "Rug", "12", "Chair", "Bed", "desk lamp"][random.below(7)];
    let size = Value::Number([0.0, 10.0, 12.5, 20.0, 35.0, -5.0][random.below(6)]);
    let time = if kind == 1 && random.one_in(3) {
        random.below(24) as f64 / 24.0
    } else {
        0.0
    };
    let day =
        Value::Number(45_292.0 + random.below(if kind == 1 { 40 } else { 700 }) as f64 + time);
    let sales = Value::Number(random.below(5000) as f64 / if kind == 0 { 1.0 } else { 4.0 });
    let units = match random.below(8) {
        0 => Value::Empty,
        1 => text("none"),
        n => Value::Number(n as f64),
    };
    let mixed = match random.below(9) {
        0 => Value::Empty,
        1 => Value::Bool(true),
        2 => Value::Bool(false),
        3 => Value::Error(ErrorKind::Na),
        4 => text("a\nb\tc"),
        5 => text("_x0041_"),
        6 => text("7"),
        n => Value::Number(n as f64),
    };
    let flag = Value::Bool(random.one_in(2));
    let note = text(&format!("note {}", random.below(30)));
    vec![
        region,
        text(product),
        size,
        day,
        sales,
        units,
        mixed,
        flag,
        note,
    ]
}

fn json_value(value: &Value) -> Json {
    match value {
        Value::Empty => Json::Null,
        Value::Number(v) => json!(v),
        Value::Text(text) => json!(&**text),
        Value::Bool(v) => json!(v),
        Value::Error(e) => json!({"error": e.as_str()}),
    }
}

/// The number formats of the columns.
fn formats(kind: usize) -> [&'static str; 9] {
    let day = if kind == 2 { "yyyy-mm-dd" } else { "m/d/yyyy" };
    let money = if kind == 0 { "General" } else { "#,##0.00" };
    [
        "General", "General", "0.0", day, money, "General", "General", "General", "@",
    ]
}

fn sheet(rows: &[Vec<Value>]) -> Sheet {
    let mut sheet = Sheet {
        name: "My data".into(),
        ..Sheet::default()
    };
    for (row, values) in rows.iter().enumerate() {
        for (col, value) in values.iter().enumerate() {
            let cell = sheet.cell_mut(row as u32, col as u32);
            cell.value = value.clone();
            cell.style = if row == 0 { 0 } else { col as u32 + 1 };
        }
    }
    sheet
}

fn book(rows: &[Vec<Value>], kind: usize) -> Workbook {
    let mut book = Workbook::new(FileKind::Xlsx);
    book.date1904 = kind == 1;
    for format in formats(kind) {
        book.styles.push(Style {
            number_format: format.into(),
            ..Style::default()
        });
    }
    book.sheets.push(sheet(rows));
    book
}

// The changes that are asked for.

const FUNCTIONS: [&str; 12] = [
    "sum",
    "count",
    "average",
    "max",
    "min",
    "product",
    "count_numbers",
    "std_dev",
    "std_dev_p",
    "var",
    "var_p",
    "median",
];
const SHOW_AS: [&str; 16] = [
    "normal",
    "percent_of_total",
    "percent_of_row",
    "percent_of_column",
    "percent_of",
    "difference",
    "percent_difference",
    "running_total",
    "percent_running_total",
    "index",
    "percent_of_parent_row",
    "percent_of_parent_column",
    "percent_of_parent",
    "rank_ascending",
    "rank_descending",
    "share",
];

fn item_name(random: &mut Random, field: &str, known: &Known) -> Json {
    let own = known.items.iter().find(|i| i.0 == field);
    if let Some((_, items)) = own.filter(|o| !o.1.is_empty() && !random.one_in(6)) {
        return json!(items[random.below(items.len())]);
    }
    match field {
        "Region" => json!(random.pick(&["North", "south", "East", "(blank)", "West"])),
        "Product" => match random.below(4) {
            0 => json!(12),
            _ => json!(random.pick(&["Desk", "Lamp", "Rug", "12", "Chair", "Bed"])),
        },
        "Size" => match random.below(3) {
            0 => json!(random.pick(&["10.0", "20.0", "x"])),
            _ => json!([0, 10, 20, 35][random.below(4)]),
        },
        "Flag" => json!(random.one_in(2)),
        "Mixed" => json!(random.pick(&["7", "#N/A", "TRUE", "(blank)", "_x0041_"])),
        "Day" => json!(random.pick(&["1/5/2024", "2024-02-03", "Jan", "2024", "Qtr1"])),
        _ => json!(format!("note {}", random.below(30))),
    }
}

fn item_names(random: &mut Random, field: &str, known: &Known) -> Json {
    let count = random.below(4);
    Json::from(
        (0..count)
            .map(|_| item_name(random, field, known))
            .collect::<Vec<_>>(),
    )
}

fn without_twins(names: Json) -> Json {
    let mut own: Vec<Json> = Vec::new();
    let low = |v: &Json| v.to_string().to_lowercase().replace('"', "");
    for name in names.as_array().into_iter().flatten() {
        if own.iter().all(|o| low(o) != low(name)) {
            own.push(name.clone());
        }
    }
    Json::from(own)
}

/// What a wish can name.
struct Known {
    has_calculated: bool,
    fields: Vec<String>,
    values: Vec<String>,
    /// The items of the fields.
    items: Vec<(String, Vec<String>)>,
    rows: usize,
}

impl Known {
    fn of(pivot: Option<&Pivot>) -> Self {
        let mut own = Self {
            has_calculated: pivot.is_some_and(|p| !p.cache.calculated.is_empty()),
            fields: Vec::new(),
            values: vec!["Sales".into()],
            items: Vec::new(),
            rows: 0,
        };
        if let Some(pivot) = pivot {
            let axes = [&pivot.rows, &pivot.columns].into_iter().flatten();
            let fields = axes.filter_map(|a| match a {
                Axis::Field(field) => Some(*field),
                Axis::Values => None,
            });
            let fields: Vec<usize> = fields.chain(pivot.pages.iter().map(|p| p.field)).collect();
            own.rows = pivot.rows.iter().filter(|a| **a != Axis::Values).count();
            for field in fields {
                let name = pivot.field_name(field).to_string();
                let items = pivot.fields[field].items.iter();
                let items = items.take(40).map(|i| pivot.item_name(field, i)).collect();
                own.items.push((name.clone(), items));
                own.fields.push(name);
            }
            own.values
                .extend(pivot.data.iter().map(|d| d.name.to_string()));
        }
        own
    }

    fn field(&self, random: &mut Random) -> String {
        if self.fields.is_empty() || random.one_in(12) {
            random
                .pick(&["Region", "Product", "Flag", "Size"])
                .to_owned()
        } else {
            self.fields[random.below(self.fields.len())].clone()
        }
    }

    /// A field that is not on the same side.
    fn across(&self, random: &mut Random, field: &str) -> String {
        let at = self.fields.iter().position(|f| f == field);
        let is_row = at.is_some_and(|at| at < self.rows);
        let (rows, columns) = self.fields.split_at(self.rows);
        let other = if is_row { columns } else { rows };
        if other.is_empty() {
            return self.field(random);
        }
        other[random.below(other.len())].clone()
    }

    fn value(&self, random: &mut Random) -> &str {
        let at = random.below(self.values.len() * 3 + 1);
        self.values.get(at % self.values.len()).unwrap()
    }
}

fn random_filter(random: &mut Random, field: &str, known: &Known) -> Json {
    let end = random.pick(&["top", "bottom"]);
    let compare = random.pick(&[
        "=",
        "<>",
        ">",
        ">=",
        "<",
        "<=",
        "between",
        "not_between",
        "equals",
    ]);
    let is_range = compare.contains("between");
    let mut own = match random.below(7) {
        0 | 1 => {
            let compare = random.pick(&[
                "=",
                "<>",
                ">=",
                "<",
                "begins_with",
                "not_begins_with",
                "ends_with",
                "not_ends_with",
                "contains",
                "not_contains",
                ">",
                "<=",
                "between",
                "not_between",
            ]);
            let mut own = json!({"by": "label", "is": compare, "value": random.pick(&["o", "D*", "e?", "n", "L", "1", "Lamp", "*o*"])});
            if compare.contains("between") {
                own["and"] = json!("S");
            }
            own
        }
        2 | 6 if field == "Day" && random.one_in(2) => {
            let mut own = json!({"by": "date", "is": compare, "value": random.pick(&["2024-01-20", "2024-02-02", "2028-01-20"])});
            if is_range {
                own["and"] = json!(random.pick(&["2024-09-01", "2028-02-01"]));
            }
            own
        }
        2 | 6 if field == "Day" || random.one_in(6) => {
            json!({"by": "date", "is": random.pick(&["quarter_1", "quarter_3", "march", "december"])})
        }
        3 => {
            let mut own = json!({"by": "value", "is": compare, "value": random.pick(&["3000", "700", "3", "12"])});
            if is_range {
                own["and"] = json!([9000.5, 1000.0, 5.0][random.below(3)]);
            }
            own
        }
        4 => json!({"by": end, "count": random.below(4)}),
        _ if random.one_in(2) => json!({"by": end, "percent": 40}),
        _ => json!({"by": end, "sum": 9000}),
    };
    if own["by"] != "label" && own["by"] != "date" && !random.one_in(4) {
        own["of"] = json!(known.value(random));
    }
    own
}

fn field_wish(random: &mut Random, field: &str, known: &Known) -> Json {
    let mut own = Map::new();
    let mut set = |name: &str, value: Json| {
        own.insert(name.into(), value);
    };
    for _ in 0..=random.below(2) {
        match random.below(21) {
            0 => set(
                "sort",
                json!(random.pick(&["ascending", "descending", "manual", "up"])),
            ),
            1 => set("sort_by", json!(known.value(random))),
            2 => {
                let other = known.across(random, field);
                let item = item_name(random, &other, known);
                set("sort_by", json!(known.value(random)));
                set("sort_in", json!({other: item}));
            }
            3 => set("show", item_names(random, field, known)),
            4 => set("hide", item_names(random, field, known)),
            // Blood puts an item in the list once, also when it is named twice.
            5 => set("order", without_twins(item_names(random, field, known))),
            6 if random.one_in(2) => set("collapsed", json!(random.one_in(2))),
            6 => set("collapsed", item_names(random, field, known)),
            7 if random.one_in(2) => set("subtotals", json!(random.one_in(2))),
            7 => set(
                "subtotals",
                json!([random.pick(&FUNCTIONS), random.pick(&FUNCTIONS[..11])]),
            ),
            8 => set(
                "caption",
                [
                    json!(null),
                    json!("My\nname"),
                    json!("Mein Name"),
                    json!(" "),
                ][random.below(4)]
                .clone(),
            ),
            9 => set("show_empty", json!(random.one_in(2))),
            10 => set(
                "layout",
                json!(random.pick(&["compact", "outline", "tabular"])),
            ),
            11 => set("subtotals_at", json!(random.pick(&["top", "bottom"]))),
            12 => {
                set("repeat_labels", json!(random.one_in(2)));
                set("blank_lines", json!(random.one_in(2)));
            }
            13 if random.one_in(4) => set("filter", json!(null)),
            13 if random.one_in(3) => set(
                "filter",
                json!([
                    random_filter(random, field, known),
                    random_filter(random, field, known)
                ]),
            ),
            13 => set("filter", random_filter(random, field, known)),
            14 => set("group", group(random, field, known)),
            15 => set(
                "calculated",
                match field {
                    "Region" => json!({"Both": "=North+South", "Half": "=East/2"}),
                    "Product" => json!({"Soft": "='desk lamp'+Rug*2-1"}),
                    "Flag" => json!({"All": "TRUE+FALSE"}),
                    _ => json!({"Odd": "=Nothing+1"}),
                },
            ),
            16..=19 => set("filter", random_filter(random, field, known)),
            _ => set("calculated", json!({"Both": null})),
        }
    }
    Json::Object(own)
}

fn group(random: &mut Random, field: &str, known: &Known) -> Json {
    match field {
        _ if random.one_in(3) => Json::Null,
        "Day" => match random.below(5) {
            0 => json!({"by": "months"}),
            1 => json!({"by": ["months", "years"]}),
            2 => json!({"by": ["quarters", "days", "years"], "start": "2024-03-01"}),
            3 => json!({"by": 30, "start": "2024-01-10", "end": "2025-01-01"}),
            _ => json!({"by": random.pick(&["hours", "weeks", "minutes", "seconds"])}),
        },
        "Size" => match random.below(3) {
            0 => json!({"by": 15}),
            1 => json!({"by": 0.5, "start": 5, "end": 20}),
            _ => json!({"by": 10, "start": 0}),
        },
        "Product" => {
            json!({"groups": {"Home": ["Lamp", "Rug"], "Work": ["Desk", item_name(random, field, known)]}})
        }
        "Region" => json!({"groups": {"Cold": ["North", "East"]}}),
        _ => json!({"groups": {"A": item_names(random, field, known)}}),
    }
}

fn value_wish(random: &mut Random, known: &Known) -> Json {
    let field = random.pick(&["Sales", "Sales", "Units", "Size", "Mixed", "Note", "Sales"]);
    if random.one_in(3) {
        return json!(field);
    }
    let mut own = json!({"field": field});
    if random.one_in(2) {
        let last = if random.one_in(12) { 12 } else { 11 };
        own["function"] = json!(random.pick(&FUNCTIONS[..last]));
    }
    if random.one_in(2) {
        let last = if random.one_in(12) { 16 } else { 15 };
        own["show_as"] = json!(random.pick(&SHOW_AS[..last]));
        if random.one_in(2) {
            let field = known.field(random);
            let field = field.as_str();
            own["base_field"] = json!(field);
            if random.one_in(2) {
                own["base_item"] = match random.below(4) {
                    0 => json!("next"),
                    1 => json!("previous"),
                    _ => item_name(random, field, known),
                };
            }
        }
    }
    if random.one_in(5) {
        own["number_format"] =
            [json!("0.000"), json!(null), json!("#,##0")][random.below(3)].clone();
    }
    if random.one_in(6) {
        own["name"] = json!(random.pick(&["Mine", "Mine", "Region", "Yours ", "Yours ", " "]));
    }
    own
}

fn wish(random: &mut Random, step: usize, mut known: Known) -> Json {
    let names = ["Region", "Product", "Size", "Day", "Mixed", "Flag"];
    let mut own = Map::new();
    if step == 0 || random.one_in(3) {
        let mut places: [Vec<&str>; 6] = Default::default();
        for name in names {
            places[random.below(6)].push(name);
        }
        if random.one_in(4) {
            places[random.below(2)].push("Values");
        }
        let [rows, columns, filters, ..] = &places;
        if step == 0 {
            let all = rows.iter().chain(columns).chain(filters);
            known.fields = all.map(|f| (*f).to_owned()).collect();
        }
        for (name, list) in [("rows", rows), ("columns", columns), ("filters", filters)] {
            if step == 0 || !random.one_in(5) {
                own.insert(name.into(), json!(list));
            }
        }
    }
    if step == 0 || random.one_in(4) {
        let count = 1 + random.below(3);
        let values: Vec<Json> = (0..count).map(|_| value_wish(random, &known)).collect();
        own.insert("values".into(), Json::from(values));
    }
    let mut fields = Map::new();
    for _ in 0..random.below(3) {
        let name = if known.fields.is_empty() || random.one_in(12) {
            random.pick(&names).to_owned()
        } else {
            known.fields[random.below(known.fields.len())].clone()
        };
        let wish = field_wish(random, &name, &known);
        fields.insert(name, wish);
    }
    if random.one_in(40) {
        fields.insert("Nowhere".into(), json!({}));
    }
    // Without values, Rust shows no rows at all when there are calculated items. Blood does.
    let has_calculated =
        known.has_calculated || fields.values().any(|f| f.get("calculated").is_some());
    if has_calculated && (known.values.len() == 1 || own.contains_key("values")) {
        let values = own.entry("values").or_insert_with(|| json!([]));
        values.as_array_mut().unwrap().push(json!("Units"));
    }
    if !fields.is_empty() {
        own.insert("fields".into(), Json::Object(fields));
    }
    if step == 0 && random.one_in(2) {
        own.insert(
            "calculated".into(),
            json!({"Each": random.pick(&["=Sales/Units", "IF(Units>9,Sales,'Size'*2)", "IF(Units>9,Sales,'Size'*2)", "Sales*0.1-Units", "Sales+Nope"])}),
        );
        if let Some(Json::Array(values)) = own.get_mut("values") {
            values.push(json!({"field": "Each"}));
        }
    }
    for (name, all) in [
        ("layout", ["compact", "outline", "tabular"]),
        ("subtotals", ["top", "bottom", "none"]),
        (
            "style",
            ["PivotStyleDark3", "PivotStyleMedium22", "PivotStyleLight9"],
        ),
    ] {
        if random.one_in(6) {
            own.insert(name.into(), json!(random.pick(&all)));
        }
    }
    for name in [
        "total_row",
        "total_column",
        "repeat_labels",
        "blank_lines",
        "merge_labels",
        "row_stripes",
        "column_stripes",
    ] {
        if random.one_in(9) {
            own.insert(name.into(), json!(random.one_in(2)));
        }
    }
    Json::Object(own)
}

// A pivot table that is changed again and again, as the editor does it.

struct State {
    table: String,
    cache: String,
    records: String,
}

struct Table {
    styles: StyleSheet,
    book: Workbook,
    state: Option<State>,
    /// How the pivot table was some steps ago.
    other: Option<Pivot>,
    last: Option<Pivot>,
}

/// What came out of a step, as text.
type Results = Vec<(&'static str, String)>;

/// Where the fields were before, and for each the new numbers of its items.
type Origins<'a> = (&'a [Option<usize>], &'a [Option<Vec<Option<u32>>>]);

fn new_pivot(cache: Arc<Cache>, date1904: bool) -> Pivot {
    Pivot {
        name: "Pivot & 1".into(),
        part: PART.into(),
        date1904,
        area: Area::cell(9, 1),
        first_header_row: 0,
        first_data_row: 0,
        first_data_col: 0,
        fields: vec![PivotField::default(); cache.fields.len()],
        sliced: Vec::new(),
        rows: Vec::new(),
        columns: Vec::new(),
        pages: Vec::new(),
        page_wrap: 0,
        page_across: false,
        data: Vec::new(),
        filters: Vec::new(),
        total_row: true,
        total_column: true,
        show_headers: true,
        indent: 0,
        merge_labels: false,
        compact: true,
        outline: true,
        fits_columns: true,
        hides_values_row: true,
        captions: Captions::default(),
        style: PivotStyle::default(),
        row_lines: Vec::new(),
        column_lines: Vec::new(),
        obstacle: None,
        cache,
    }
}

impl Table {
    fn read(&self) -> Option<(Arc<Cache>, Option<Pivot>)> {
        let state = self.state.as_ref()?;
        let date1904 = self.book.date1904;
        let around = read::Around {
            links: &[],
            connections: &HashMap::new(),
        };
        let doc = Document::parse(&state.cache).ok()?;
        let records = Some("records".to_owned());
        let cache = Arc::new(read::cache(
            &doc,
            "cache",
            7,
            records,
            &around,
            &self.styles,
            date1904,
        ));
        let doc = Document::parse(&state.table).ok()?;
        let pivot = read::pivot(&doc, PART, cache.clone(), &self.styles, date1904);
        Some((cache, pivot))
    }

    /// One change. With `refresh` the data is read from the cells again.
    fn step(&mut self, wish: &Json, refresh: bool) -> Result<Results, String> {
        let wish: Wish = serde_json::from_value(wish.clone()).map_err(|e| format!("wish: {e}"))?;
        let date1904 = self.book.date1904;
        let mut out: Results = Vec::new();
        let old = self.read();
        let (known, old) = match old {
            Some((cache, pivot)) => {
                let pivot = pivot.ok_or("The pivot table cannot be read.")?;
                out.push(("read", say_cache(&cache) + &say_pivot(&pivot)));
                if let Some(why) = pivot.why_fixed() {
                    return Err(why.into());
                }
                (cache, Some(pivot))
            }
            None => {
                let area = self.book.sheets[0].used_area().unwrap();
                let source = Source::Range {
                    sheet: "My data".into(),
                    area,
                };
                let cache = Cache {
                    id: 7,
                    part: "cache".into(),
                    records_part: None,
                    source,
                    fields: Vec::new(),
                    calculated: Vec::new(),
                    obstacle: None,
                };
                (Arc::new(cache), None)
            }
        };
        let (before, mut cache, mut data, mut origin) = match &self.state {
            Some(state) if !refresh => {
                let (full, data) = from_records(&known, &state.records, date1904)?;
                let origin = (0..full.fields.len()).map(Some).collect();
                (Arc::new(full.clone()), full, data, origin)
            }
            _ => {
                let has_items = |field: usize| {
                    old.as_ref()
                        .is_some_and(|p| !p.fields[field].items.is_empty())
                        || known.fields.iter().any(|f| {
                            f.group.as_ref().is_some_and(|g| {
                                g.base == field && matches!(g.kind, GroupKind::Picked(_))
                            })
                        })
                };
                let Fresh {
                    cache,
                    data,
                    origin,
                } = from_source(&known, &self.book, &has_items)?;
                (known, cache, data, origin)
            }
        };
        let moved = moves(&before, &cache, &origin);
        let (mut pivot, gone) = match &old {
            Some(old) => rebase(old, Arc::new(cache.clone()), &origin, &moved),
            None => (new_pivot(Arc::new(cache.clone()), date1904), Vec::new()),
        };
        let mut text = format!("{}\n{}\n", gone.join("|"), say_places(&origin));
        for places in &moved {
            let own = places.as_ref().map(|p| say_places(p));
            let _ = writeln!(text, "{}", say_option(&own));
        }
        out.push(("gone", text));
        apply(&mut pivot, &wish)?;
        cache.fields.clone_from(&pivot.cache.fields);
        cache.calculated.clone_from(&pivot.cache.calculated);
        let count = cache.fields.len();
        origin.resize(count, None);
        data.columns.resize(count, Vec::new());
        for index in 0..count {
            let is_listed = pivot.is_on_axis(index)
                || !pivot.fields[index].items.is_empty()
                || cache
                    .fields
                    .iter()
                    .any(|f| f.group.as_ref().is_some_and(|g| g.base == index));
            let field = &mut cache.fields[index];
            field.lists_items |= is_listed && field.is_stored;
        }
        let cache = Arc::new(cache);
        pivot.cache = cache.clone();
        out.push(("changed", say_cache(&cache) + &say_pivot(&pivot)));
        let layout = lay_out(&mut pivot, &data)?;
        out.push((
            "layout",
            say_layout(&layout, pivot.captions.missing.as_deref()),
        ));
        // As the editor places it.
        pivot.area.bottom = pivot.area.top + layout.rows.max(1) - 1;
        pivot.area.right = pivot.area.left + layout.cols.max(1) - 1;
        out.push(("settled", say_pivot(&pivot)));
        out.push(("words", words::describe(&pivot)));
        out.push(("looks", self.looks(&pivot)));
        out.push(("items", self.items(&pivot, &data)));
        self.write(old.as_ref(), &pivot, &data, (&origin, &moved), &mut out)?;
        self.other = self.last.replace(pivot);
        Ok(out)
    }

    fn looks(&self, pivot: &Pivot) -> String {
        let name = pivot.style.name.as_deref().unwrap_or_default();
        let theme = Theme::default();
        let Some(parts) = PivotParts::named(name, &theme) else {
            return String::new();
        };
        let mut out = String::new();
        let area = pivot.area;
        for row in area.top.saturating_sub(1)..=area.bottom.min(area.top + 12) {
            for col in area.left..=area.right.min(area.left + 5) {
                let _ = writeln!(out, "{}", say_change(&parts.at(pivot, row, col)));
            }
        }
        out
    }

    /// Which items have data, and what another pivot table of the same data would take over.
    fn items(&self, pivot: &Pivot, data: &Data) -> String {
        let mut out = String::new();
        for field in 0..pivot.fields.len() {
            let is_listed = !pivot.fields[field].items.is_empty();
            if is_listed && pivot.cache.fields[field].formula.is_none() {
                let own = items_with_data(pivot, data, field);
                let _ = writeln!(out, "{field} {}", say_flags(&own));
            }
            let other = self
                .other
                .as_ref()
                .filter(|o| o.fields.len() == pivot.fields.len());
            if let Some(other) = other {
                let mut own = pivot.clone();
                let done = choose_like(&mut own, field, other);
                let done = done.map_or_else(|e| e, |done| done.to_string());
                let _ = writeln!(out, "{done} {}", say_field(&own.fields[field]));
            }
        }
        out
    }

    fn write(
        &mut self,
        old: Option<&Pivot>,
        pivot: &Pivot,
        data: &Data,
        (origin, moved): Origins,
        out: &mut Results,
    ) -> Result<(), String> {
        let cache = &pivot.cache;
        let styles = &mut self.styles;
        let date1904 = pivot.date1904;
        let (mut table, mut definition) = match &self.state {
            Some(state) => (
                Document::parse(&state.table)?,
                Document::parse(&state.cache)?,
            ),
            None => (write::new_table(), write::new_cache()),
        };
        let changes = old.map(|old| Changes { old, origin, moved });
        let dropped = write::table(&mut table, pivot, changes.as_ref(), styles);
        out.push((
            "table",
            format!("{}\n{}", dropped.join("|"), canonical(&table)),
        ));
        write::set_source(&mut definition.root, &cache.source);
        write::cache(&mut definition, cache, data, origin, date1904, styles);
        out.push(("cache", canonical(&definition)));
        let records = write::records(cache, data, date1904, 1 << 26).ok_or("too large")?;
        out.push(("records", records.clone()));
        self.state = Some(State {
            table: table.to_xml(),
            cache: definition.to_xml(),
            records,
        });
        Ok(())
    }
}

fn detail(name: &str, text: &str) {
    if let Some(folder) = std::env::var_os("COWORK_PIVOT_DETAIL") {
        let path = std::path::PathBuf::from(folder).join(name);
        std::fs::write(path, text).unwrap();
    }
}

/// What a step gave: hashes, or the message of an error.
fn say_step(name: &str, result: &Result<Results, String>) -> Json {
    match result {
        Ok(all) => {
            let mut text = String::new();
            for (what, own) in all {
                let _ = writeln!(text, "=== {what}\n{own}");
            }
            detail(name, &text);
            let all = all.iter().map(|(_, own)| hash(own));
            Json::from(all.collect::<Vec<_>>().join(" "))
        }
        Err(message) => json!({"error": message}),
    }
}

#[test]
fn chains_of_changes() {
    let mut cases = Vec::new();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for chain in 0..60 {
        let kind = chain % 3;
        let mut rows = vec![HEADINGS.iter().map(|h| text(h)).collect::<Vec<_>>()];
        let count = [25, 60, 12, 1][random.below(4)];
        for _ in 0..count {
            rows.push(data_row(&mut random, kind));
        }
        let mut table = Table {
            styles: StyleSheet::blank(Theme::default()),
            book: book(&rows, kind),
            state: None,
            other: None,
            last: None,
        };
        let json_row =
            |row: &Vec<Value>| Json::from(row.iter().map(json_value).collect::<Vec<_>>());
        let first: Vec<Json> = rows.iter().map(json_row).collect();
        let mut steps = Vec::new();
        for step in 0..12 {
            let wish = wish(&mut random, step, Known::of(table.last.as_ref()));
            let refresh = step > 0 && random.one_in(5);
            let mut changed = Vec::new();
            if refresh {
                for _ in 0..random.below(4) {
                    let at = 1 + random.below(rows.len() - 1);
                    rows[at] = data_row(&mut random, kind);
                    changed.push(json!([at, json_row(&rows[at])]));
                }
                if random.one_in(5) {
                    rows[0].swap(1, 2);
                    changed.push(json!([0, json_row(&rows[0])]));
                }
                table.book = book(&rows, kind);
            }
            let result = catch_unwind(AssertUnwindSafe(|| table.step(&wish, refresh)))
                .unwrap_or_else(|_| Err("panic".into()));
            let made = say_step(&format!("{chain}-{step}.txt"), &result);
            steps.push(json!({"wish": wish, "refresh": refresh, "rows": changed, "made": made}));
        }
        cases.push(json!({"kind": kind, "rows": first, "steps": steps}));
    }
    expect(AREA, "chains.json", lines(&cases));
}

// Whole files, also when they are damaged.

const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const TABLE_AT: usize = 0;
const CACHE_AT: usize = 1;
const RECORDS_AT: usize = 2;
const CACHE_LINKS_AT: usize = 4;

/// Parts of a small workbook, and the cells its pivot table comes from.
struct Base {
    kind: usize,
    rows: Vec<Vec<Value>>,
    styles: String,
    parts: Vec<(String, String)>,
}

fn links(all: &[(&str, &str, &str)]) -> String {
    let own: Vec<String> = all
        .iter()
        .map(|(id, kind, target)| {
            let mode = if target.contains(':') {
                " TargetMode=\"External\""
            } else {
                ""
            };
            format!(r#"<Relationship Id="{id}" Type="{OFFICE}/{kind}" Target="{target}"{mode}/>"#)
        })
        .collect();
    format!(
        r#"<Relationships xmlns="{PACKAGE}">{}</Relationships>"#,
        own.concat()
    )
}

fn package_of(state: State, styles: &StyleSheet, rows: Vec<Vec<Value>>, kind: usize) -> Base {
    let date1904 = if kind == 1 { " date1904=\"1\"" } else { "" };
    let parts = [
        ("xl/pivotTables/pivotTable1.xml", state.table),
        ("xl/pivotCache/pivotCacheDefinition1.xml", state.cache),
        ("xl/pivotCache/pivotCacheRecords1.xml", state.records),
        (
            "xl/pivotTables/_rels/pivotTable1.xml.rels",
            links(&[(
                "rId1",
                "pivotCacheDefinition",
                "../pivotCache/pivotCacheDefinition1.xml",
            )]),
        ),
        (
            "xl/pivotCache/_rels/pivotCacheDefinition1.xml.rels",
            links(&[
                ("rId1", "pivotCacheRecords", "pivotCacheRecords1.xml"),
                (
                    "rId9",
                    "externalLinkPath",
                    "file:///C:\\Reports\\My%20sales.xlsx",
                ),
            ]),
        ),
        (
            "xl/connections.xml",
            format!(
                r#"<connections xmlns="{MAIN}"><connection id="4" name="Orders" type="1"/></connections>"#
            ),
        ),
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#.into(),
        ),
        (
            "_rels/.rels",
            links(&[("rId1", "officeDocument", "xl/workbook.xml")]),
        ),
        (
            "xl/workbook.xml",
            format!(
                r#"<workbook xmlns="{MAIN}" xmlns:r="{OFFICE}"><workbookPr{date1904}/><sheets><sheet name="My data" sheetId="1" r:id="rId1"/><sheet name="Pivot" sheetId="2" r:id="rId2"/></sheets><pivotCaches><pivotCache cacheId="7" r:id="rId3"/></pivotCaches></workbook>"#
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            links(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                (
                    "rId3",
                    "pivotCacheDefinition",
                    "pivotCache/pivotCacheDefinition1.xml",
                ),
                ("rId4", "styles", "styles.xml"),
                ("rId5", "connections", "connections.xml"),
            ]),
        ),
        (
            "xl/worksheets/sheet1.xml",
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData/></worksheet>"#),
        ),
        (
            "xl/worksheets/sheet2.xml",
            format!(r#"<worksheet xmlns="{MAIN}"><sheetData/></worksheet>"#),
        ),
        (
            "xl/worksheets/_rels/sheet2.xml.rels",
            links(&[("rId1", "pivotTable", "../pivotTables/pivotTable1.xml")]),
        ),
    ];
    Base {
        kind,
        rows,
        styles: styles.doc.to_xml(),
        parts: parts.map(|(name, text)| (name.to_owned(), text)).into(),
    }
}

fn zipped(base: &Base, parts: &[(String, String)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let styles = ("xl/styles.xml".to_owned(), base.styles.clone());
    for (name, text) in parts.iter().chain([&styles]) {
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file(name, options).unwrap();
        std::io::Write::write_all(&mut writer, text.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn or_message(own: Result<String, String>) -> String {
    own.unwrap_or_else(|message| {
        // How XML is broken is said in other words.
        let is_xml = message.contains("XML") || message.contains("cannot be read.");
        format!("error: {}\n", if is_xml { "broken" } else { &message })
    })
}

/// Everything that is done with the pivot tables of a file.
fn say_file(base: &Base, parts: &[(String, String)]) -> Results {
    let mut out: Results = Vec::new();
    let read = match crate::sheets::read(&zipped(base, parts), "a.xlsx") {
        Ok(read) => read,
        Err(message) => return vec![("failed", message)],
    };
    let notes = read.notes.iter().filter(|n| n.contains("pivot table"));
    out.push(("notes", notes.cloned().collect::<Vec<_>>().join("\n")));
    let cells = book(&base.rows, base.kind);
    let date1904 = cells.date1904;
    let mut styles = StyleSheet::new(Document::parse(&base.styles).unwrap(), Theme::default());
    let part = |name: &str| parts.iter().find(|p| p.0 == name).map(|p| p.1.as_str());
    for pivot in read.sheets.iter().flat_map(|s| &s.pivots) {
        let mut pivot = Pivot::clone(pivot);
        pivot.cache = Arc::new(Cache {
            part: String::new(),
            ..Cache::clone(&pivot.cache)
        });
        let known = pivot.cache.clone();
        out.push(("read", say_cache(&known) + &say_pivot(&pivot)));
        out.push(("words", words::describe(&pivot)));
        let records = known.records_part.as_deref().and_then(part);
        if let Some(records) = records {
            let made = from_records(&known, records, date1904).and_then(|(full, data)| {
                let count = full.fields.len();
                let mut own = pivot.clone();
                own.cache = Arc::new(full);
                let layout = lay_out(&mut own, &data)?;
                let mut text = say_cache(&own.cache)
                    + &say_pivot(&own)
                    + &say_layout(&layout, own.captions.missing.as_deref());
                let mut doc = Document::parse(part(PART).unwrap())?;
                let origin: Vec<Option<usize>> = (0..count).map(Some).collect();
                let changes = Changes {
                    old: &pivot,
                    origin: &origin,
                    moved: &vec![None; count],
                };
                let dropped = write::table(&mut doc, &own, Some(&changes), &mut styles);
                let _ = write!(text, "{}\n{}", dropped.join("|"), canonical(&doc));
                let mut doc = Document::parse(part(&read_part(parts)).unwrap())?;
                write::set_source(&mut doc.root, &own.cache.source);
                write::cache(&mut doc, &own.cache, &data, &origin, date1904, &mut styles);
                text += &canonical(&doc);
                let records = write::records(&own.cache, &data, date1904, 1 << 26);
                text += &records.unwrap_or_default();
                Ok(text)
            });
            out.push(("copied", or_message(made)));
        }
        let has_items = |field: usize| !pivot.fields[field].items.is_empty();
        let made = from_source(&known, &cells, &has_items).and_then(|fresh| {
            let moved = moves(&known, &fresh.cache, &fresh.origin);
            let cache = Arc::new(fresh.cache);
            let (mut own, gone) = rebase(&pivot, cache, &fresh.origin, &moved);
            let mut text = format!("{}\n{}\n", gone.join("|"), say_places(&fresh.origin));
            text += &(say_cache(&own.cache) + &say_pivot(&own));
            let layout = lay_out(&mut own, &fresh.data)?;
            text += &say_layout(&layout, own.captions.missing.as_deref());
            Ok(text)
        });
        out.push(("fresh", or_message(made)));
    }
    out
}

fn read_part(parts: &[(String, String)]) -> String {
    parts[CACHE_AT].0.clone()
}

/// A stretch of a part that something else takes the place of.
struct Edit {
    part: usize,
    at: usize,
    removed: usize,
    new: String,
}

const MARKS: [&str; 24] = [
    "x=\"",
    "v=\"",
    "\"",
    "/>",
    "<item ",
    "<i>",
    "count=\"",
    "field=\"",
    "fld=\"",
    "base=\"",
    "i=\"",
    "r=\"",
    "ref=\"",
    "<field ",
    "name=\"",
    "<x ",
    "<s ",
    "<n ",
    "<d ",
    "<groupItems",
    "baseItem=\"",
    "showDataAs=\"",
    "t=\"",
    "axis=\"",
];
const PUTS: [&str; 24] = [
    "0",
    "1",
    "-1",
    "-2",
    "4294967295",
    "4294967296",
    "99999999999999999999",
    "2",
    "3",
    "7",
    "1e400",
    "NaN",
    "",
    "A1:XFD1048576",
    "grand",
    "default",
    "axisRow",
    "axisPage",
    "axisCol",
    "12",
    "\"",
    "<",
    "&amp;",
    "2024-13-45T99:00:00",
];

/// Changes one attribute, takes something out, puts it in again somewhere else, or cuts the end off.
fn damage(random: &mut Random, parts: &[(String, String)]) -> Edit {
    let part = [TABLE_AT, TABLE_AT, TABLE_AT, CACHE_AT, CACHE_AT, RECORDS_AT][random.below(6)];
    let text = &parts[part].1;
    let bound = |mut at: usize| {
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    };
    let from = bound(random.below(text.len()));
    let mark = random.pick(&MARKS);
    let found = text[from..].find(mark).or_else(|| text.find(mark));
    let at = found.map_or(from, |f| {
        if text[from..].contains(mark) {
            from + f
        } else {
            f
        }
    });
    match random.below(8) {
        0 => Edit {
            part,
            at: from,
            removed: text.len() - from,
            new: String::new(),
        },
        // An element, or what is left of it, once more or not at all.
        1 | 2 => {
            let start = text[..at].rfind('<').unwrap_or(0);
            let end = text[start..]
                .find("/>")
                .map_or(text.len(), |e| start + e + 2);
            let own = &text[start..end];
            if own.len() > 400 || random.one_in(2) {
                Edit {
                    part,
                    at: start,
                    removed: end - start,
                    new: String::new(),
                }
            } else {
                Edit {
                    part,
                    at: start,
                    removed: 0,
                    new: own.repeat(1 + random.below(3)),
                }
            }
        }
        _ => {
            let start = text[at..].find('"').map_or(text.len(), |q| at + q + 1);
            let end = text[start..].find('"').map_or(text.len(), |q| start + q);
            Edit {
                part,
                at: start,
                removed: end - start,
                new: random.pick(&PUTS).to_owned(),
            }
        }
    }
}

/// Changes that are worth a look of their own, as text that takes the place of other text.
fn curated(parts: &[(String, String)]) -> Vec<Edit> {
    let source_of = |source: &str| {
        let text = &parts[CACHE_AT].1;
        let start = text.find("<cacheSource").unwrap();
        let end = text.find("</cacheSource>").unwrap() + "</cacheSource>".len();
        Edit {
            part: CACHE_AT,
            at: start,
            removed: end - start,
            new: source.to_owned(),
        }
    };
    let first = |part: usize, old: &str, new: &str| {
        let at = parts[part]
            .1
            .find(old)
            .unwrap_or_else(|| panic!("no {old}"));
        Edit {
            part,
            at,
            removed: old.len(),
            new: new.to_owned(),
        }
    };
    let mut all: Vec<Edit> = [
        r#"<cacheSource type="external" connectionId="4"/>"#,
        r#"<cacheSource type="external" connectionId="5"/>"#,
        r#"<cacheSource type="scenario"/>"#,
        r#"<cacheSource type="odd"/>"#,
        r#"<cacheSource/>"#,
        "",
        r#"<cacheSource type="worksheet"/>"#,
        r#"<cacheSource type="worksheet"><worksheetSource name="Sales"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource name="Sales" sheet="It's"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A:I" sheet="My data"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="B1:E1048576" sheet="my DATA"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A3:I9" sheet="My data"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:I1" sheet="My data"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:K9" sheet="My data"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:XFE9" sheet="My data"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="B2:A1" sheet="Gone"/></cacheSource>"#,
        r##"<cacheSource type="worksheet"><worksheetSource ref="#REF!" sheet="My data"/></cacheSource>"##,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:C4" sheet="Data" r:id="rId9"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource ref="A1:C4" sheet="Data" r:id="rId77"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource name="Table1" r:id="rId9"/></cacheSource>"#,
        r#"<cacheSource type="worksheet"><worksheetSource r:id="rId9"/></cacheSource>"#,
        r#"<cacheSource type="consolidation"><consolidation autoPage="0"><pages count="1"><page count="2"><pageItem name="N"/><pageItem name="S"/></page></pages><rangeSets count="2"><rangeSet i1="0" ref="A1:C3" sheet="My data"/><rangeSet i1="1" ref="B2:E9" sheet="My data"/></rangeSets></consolidation></cacheSource>"#,
        r#"<cacheSource type="consolidation"><consolidation><pages count="9"><page><pageItem name="N"/></page><page/></pages><rangeSets><rangeSet i1="8" i2="0" ref="A1:I6" sheet="My data"/></rangeSets></consolidation></cacheSource>"#,
        r#"<cacheSource type="consolidation"><consolidation><rangeSets><rangeSet ref="A1:A3" sheet="My data"/></rangeSets></consolidation></cacheSource>"#,
        r#"<cacheSource type="consolidation"><consolidation><rangeSets><rangeSet ref="A1:C3" sheet="My data" r:id="rId9"/></rangeSets></consolidation></cacheSource>"#,
        r#"<cacheSource type="consolidation"><consolidation><rangeSets/></consolidation></cacheSource>"#,
        r#"<cacheSource type="consolidation"/>"#,
    ]
    .into_iter()
    .map(source_of)
    .collect();
    all.extend([
        first(
            CACHE_AT,
            "</cacheFields>",
            "</cacheFields><cacheHierarchies><cacheHierarchy uniqueName=\"[R]\"/></cacheHierarchies>",
        ),
        first(
            CACHE_AT,
            "</cacheFields>",
            "</cacheFields><calculatedItems><calculatedItem formula=\"North*2\"/></calculatedItems>",
        ),
        first(
            CACHE_AT,
            "</cacheFields>",
            "</cacheFields><dimensions count=\"1\"><dimension/></dimensions>",
        ),
        first(TABLE_AT, "cacheId=\"7\"", ""),
        first(TABLE_AT, "<location ", "<loc "),
        first(TABLE_AT, "<pivotFields", "<pivotFelds"),
        first(CACHE_AT, "<cacheFields", "<cacheFelds"),
        // Parts that lead to each other, or nowhere.
        first(3, "pivotCacheDefinition1.xml", "../pivotTables/pivotTable1.xml"),
        first(3, "pivotCacheDefinition1.xml", "none.xml"),
        first(3, "pivotCacheDefinition\"", "other\""),
        first(CACHE_LINKS_AT, "pivotCacheRecords1.xml", "none.xml"),
        first(CACHE_LINKS_AT, "pivotCacheRecords1.xml", "pivotCacheDefinition1.xml"),
        first(CACHE_LINKS_AT, "pivotCacheRecords1.xml", "../pivotTables/pivotTable1.xml"),
        first(CACHE_LINKS_AT, "<Relationships", "<"),
        first(8, "cacheId=\"7\"", "cacheId=\"8\""),
        first(8, "cacheId=\"7\"", "cacheId=\"x\""),
        first(9, "pivotCache/pivotCacheDefinition1.xml", "none.xml"),
        first(9, "connections.xml", "workbook.xml"),
    ]);
    all
}

#[test]
fn whole_and_damaged_files() {
    let mut random = Random(0x1234_5678_9abc_def1);
    let mut bases = Vec::new();
    let mut chain = 0;
    while bases.len() < 8 {
        chain += 1;
        let kind = chain % 3;
        let mut rows = vec![HEADINGS.iter().map(|h| text(h)).collect::<Vec<_>>()];
        rows.extend((0..12).map(|_| data_row(&mut random, kind)));
        let mut table = Table {
            styles: StyleSheet::blank(Theme::default()),
            book: book(&rows, kind),
            state: None,
            other: None,
            last: None,
        };
        let mut worked = 0;
        for step in 0..10 {
            let wish = wish(&mut random, step, Known::of(table.last.as_ref()));
            worked += usize::from(table.step(&wish, false).is_ok());
        }
        let last = table.last.as_ref();
        let is_good = last.is_some_and(|p| !p.rows.is_empty() && !p.data.is_empty());
        if worked < 5 || !is_good {
            continue;
        }
        bases.push(package_of(table.state.unwrap(), &table.styles, rows, kind));
    }
    let mut out = Vec::new();
    for (at, base) in bases.iter().enumerate() {
        let mut edits = vec![Edit {
            part: 0,
            at: 0,
            removed: 0,
            new: String::new(),
        }];
        if at < 3 {
            edits.extend(curated(&base.parts));
        }
        edits.extend((0..150).map(|_| damage(&mut random, &base.parts)));
        let mut cases = Vec::new();
        for (step, edit) in edits.iter().enumerate() {
            let mut parts = base.parts.clone();
            let own = &mut parts[edit.part].1;
            own.replace_range(edit.at..edit.at + edit.removed, &edit.new);
            let mut made = catch_unwind(AssertUnwindSafe(|| say_file(base, &parts)))
                .map_err(|_| "panic".to_owned());
            // Rust cuts such numbers off, and Blood takes the largest one. No file has so many.
            if ["4294967296", "99999999999999999999"].contains(&edit.new.as_str()) {
                made = Err("large".to_owned());
            }
            // Rust takes the records before the end of a file that was cut off. Blood says that it is broken.
            if edit.part == RECORDS_AT
                && edit.new.is_empty()
                && !parts[RECORDS_AT].1.contains("</pivotCacheRecords>")
            {
                made = Err("cut".to_owned());
            }
            let made = say_step(&format!("f{at}-{step}.txt"), &made);
            cases.push(json!([edit.part, edit.at, edit.removed, edit.new, made]));
        }
        let rows: Vec<Vec<Json>> = base
            .rows
            .iter()
            .map(|r| r.iter().map(json_value).collect())
            .collect();
        let styles = Document::parse(&base.styles).unwrap();
        let formats = styles.root.child("numFmts").into_iter();
        let formats: Vec<String> = formats
            .flat_map(|f| f.all("numFmt"))
            .filter_map(|f| f.attr("formatCode"))
            .collect();
        out.push(json!({
            "kind": base.kind, "rows": rows, "formats": formats, "parts": base.parts, "cases": cases
        }));
    }
    expect(AREA, "files.json", lines(&out));
}

// Small pieces.

/// Wishes that are written in a wrong way, and some that are right.
fn odd_wishes() -> Vec<Json> {
    vec![
        json!(null),
        json!(1),
        json!("rows"),
        json!({"rows": "Region"}),
        json!({"rows": ["Region", 1]}),
        json!({"rows": null}),
        json!({"row": ["Region"]}),
        json!({"values": [1]}),
        json!({"values": [{"function": "sum"}]}),
        json!({"values": [{"field": "Sales", "functions": "sum"}]}),
        json!({"values": [{"field": "Sales", "number_format": null, "base_item": true}]}),
        json!({"values": {}}),
        json!({"fields": []}),
        json!({"fields": null}),
        json!({"fields": {"Region": null}}),
        json!({"fields": {"Region": {"sort": 1}}}),
        json!({"fields": {"Region": {"sort": null, "sort_by": null, "caption": null, "filter": null, "group": null}}}),
        json!({"fields": {"Region": {"sort_by": true}}}),
        json!({"fields": {"Region": {"sort_in": ["a"]}}}),
        json!({"fields": {"Region": {"sort_in": {"a": null}}}}),
        json!({"fields": {"Region": {"show": "North"}}}),
        json!({"fields": {"Region": {"show": [null]}}}),
        json!({"fields": {"Region": {"show": [["a"]]}}}),
        json!({"fields": {"Region": {"collapsed": "North"}}}),
        json!({"fields": {"Region": {"collapsed": 2.5}}}),
        json!({"fields": {"Region": {"subtotals": "sum"}}}),
        json!({"fields": {"Region": {"subtotals": [1]}}}),
        json!({"fields": {"Region": {"caption": 1}}}),
        json!({"fields": {"Region": {"show_empty": "yes"}}}),
        json!({"fields": {"Region": {"show_empty": -3}}}),
        json!({"fields": {"Region": {"calculated": {"a": 1}}}}),
        json!({"fields": {"Region": {"calculated": "a"}}}),
        json!({"fields": {"Region": {"group": {"by": true}}}}),
        json!({"fields": {"Region": {"group": {"by": ["a", 2]}}}}),
        json!({"fields": {"Region": {"group": {"to": 3}}}}),
        json!({"fields": {"Region": {"group": 3}}}),
        json!({"fields": {"Region": {"group": {"groups": {"A": "x"}}}}}),
        json!({"fields": {"Region": {"filter": {"is": "="}}}}),
        json!({"fields": {"Region": {"filter": {"by": "label", "than": 1}}}}),
        json!({"fields": {"Region": {"filter": [{"by": 1}]}}}),
        json!({"fields": {"Region": {"filter": "x"}}}),
        json!({"fields": {"Region": {"filter": []}}}),
        json!({"fields": {"Region": {"shown": ["a"]}}}),
        json!({"calculated": {"a": null}}),
        json!({"calculated": {"a": {}}}),
        json!({"calculated": []}),
        json!({"total_row": 1}),
        json!({"total_row": null}),
        json!({"layout": false}),
        json!({"style": 1.5}),
        json!({"style": 1e300}),
        json!({"style": 12345678901234567890u64}),
    ]
}

fn filter_wishes() -> Vec<Json> {
    let mut all = Vec::new();
    let compares = [
        "=",
        "==",
        "equals",
        "<>",
        "!=",
        ">",
        ">=",
        "<",
        "<=",
        "before",
        "after",
        "between",
        "not_between",
        "begins_with",
        "not_begins_with",
        "ends_with",
        "not_ends_with",
        "contains",
        "not_contains",
        "odd",
    ];
    for is in compares {
        for value in ["a*b?~", "12", "<&\">"] {
            all.push(json!({"by": "label", "is": is, "value": value, "and": "z*"}));
        }
        all.push(json!({"by": "date", "is": is, "value": "2024-02-03", "and": "2023-01-01"}));
        all.push(json!({"by": "date", "is": is, "value": "2024-02-03 13:45", "and": "2024-12-31"}));
        all.push(json!({"by": "value", "is": is, "value": 2.5, "and": "-7", "of": "Sum of Sales"}));
    }
    for (period, _, name, _) in Period::NAMES {
        // What the file says about the others changes with the day.
        if matches!(period, Period::Quarter(_) | Period::Month(_)) {
            all.push(json!({"by": "date", "is": name}));
        }
    }
    for by in ["top", "bottom", "middle"] {
        all.push(json!({"by": by, "count": 10}));
        all.push(json!({"by": by, "count": 2.7, "of": "Units"}));
        all.push(json!({"by": by, "count": 0}));
        all.push(json!({"by": by, "count": 1, "sum": 2}));
        all.push(json!({"by": by, "percent": 12.5}));
        all.push(json!({"by": by, "percent": 101}));
        all.push(json!({"by": by, "sum": -1e6}));
        all.push(json!({"by": by}));
    }
    all.extend([
        json!({"by": "label"}),
        json!({"by": "label", "is": "between", "value": "a"}),
        json!({"by": "date", "is": "<", "value": "soon"}),
        json!({"by": "date", "is": "<", "value": 0.5}),
        json!({"by": "date", "is": "<", "value": true}),
        json!({"by": "value", "is": "<", "value": "much"}),
        json!({"by": "value", "is": "<", "value": "1e3"}),
        json!({"by": "value", "is": "<", "value": 1, "of": "Nothing"}),
        json!({"by": "value", "is": "<", "value": 1, "of": "sales"}),
    ]);
    all
}

#[test]
fn small_pieces() {
    let mut random = Random(0xfeed_beef_1234_5678);
    let mut rows = vec![HEADINGS.iter().map(|h| text(h)).collect::<Vec<_>>()];
    rows.extend((0..20).map(|_| data_row(&mut random, 0)));
    let mut table = Table {
        styles: StyleSheet::blank(Theme::default()),
        book: book(&rows, 0),
        state: None,
        other: None,
        last: None,
    };
    let start = json!({
        "rows": ["Day", "Product"], "columns": ["Flag"], "filters": ["Region"], "values": ["Sales", "Units"],
        "blank_lines": true
    });
    table.step(&start, false).unwrap();
    let pivot = table.last.clone().unwrap();

    let mut periods = Vec::new();
    for date1904 in [false, true] {
        for today in [
            45_658.6_f64,
            45_351.0,
            45_350.99,
            45_747.5,
            45_291.9,
            60.5,
            1.0,
            0.0,
        ] {
            for period in Period::all() {
                let kind = FilterKind::Period(period);
                let keeps = (-420..420).map(|d| {
                    let date = f64::from(d) / 2.0 * 3.5 + 0.25 + today.floor();
                    kind.keeps_date(Some(date), today, date1904).unwrap()
                });
                let bits = say_flags(&keeps.collect::<Vec<_>>());
                periods.push(json!([period.op_name(), today, date1904, hash(&bits)]));
            }
        }
    }

    let mut filters = Vec::new();
    for wish in filter_wishes() {
        let mut own = pivot.clone();
        let day = json!({"fields": {"Day": {"filter": wish.clone()}}});
        let made = apply(&mut own, &serde_json::from_value(day).unwrap()).map(|()| {
            let filter = &own.filters[0];
            let e = filter::write("x:", filter, 3, 45_658.6, false);
            let mut text = String::new();
            say_xml(&e, &mut text);
            text += &words::filter(&own, filter);
            own.filters = filter::read(&e, own.fields.len(), 2).into_iter().collect();
            text + &say_pivot(&own)
        });
        filters.push(json!([
            wish,
            made.map_or_else(|e| format!("error: {e}"), |t| hash(&t))
        ]));
    }

    let looks: Vec<Json> = ["Light", "Medium", "Dark"]
        .iter()
        .flat_map(|family| (0..=29).map(move |n| format!("PivotStyle{family}{n}")))
        .chain(
            [
                "PivotStyleé1",
                "Light16",
                "",
                "PivotStyleLight01",
                "pivotstylelight3",
            ]
            .map(String::from),
        )
        .map(|name| {
            let mut own = pivot.clone();
            own.style.name = Some(name.as_str().into());
            let mut seen = String::new();
            for (row, column) in [(false, false), (true, false), (false, true), (true, true)] {
                (own.style.row_stripes, own.style.column_stripes) = (row, column);
                (own.style.row_headers, own.style.column_headers) = (!row, !column);
                seen += &table.looks(&own);
            }
            json!([name, hash(&seen)])
        })
        .collect();

    let times = [
        "2024-01-05T00:00:00",
        "2024-01-05",
        "2024-01-05T13:45:30",
        "2024-01-05T13:45:30.5",
        "1900-01-00T00:00:00",
        "1899-12-30T12:00:00",
        "1899-12-31T12:00:00",
        "1900-02-28",
        "1900-02-29",
        "1900-03-01",
        "1904-01-01",
        "1904-01-02T06:00:00",
        "2024-13-01",
        "2024-02-30",
        "2024-1-5",
        "24-01-05",
        "T12:00",
        "12:30:00",
        "",
        "x",
        "2024-01-05Tx",
        "2024-01-05T25:00:00",
        " 2024-01-05 ",
        "2024-01-05T00:00:00Z",
        "99999-01-01",
        "9999-12-31T23:59:59",
        "-1-01-01",
        "2024--1-01",
    ];
    let serials: Vec<Json> = times
        .iter()
        .map(|text| {
            let own = [false, true].map(|d| read::serial(text, d).map(number));
            json!([text, own])
        })
        .collect();
    let dates: Vec<Json> = [
        0.0,
        0.5,
        1.0,
        59.0,
        60.0,
        61.0,
        45_292.0,
        45_292.999_999,
        45_292.123_456,
        2_958_465.5,
        2_958_466.0,
        -1.0,
        1e300,
    ]
    .iter()
    .map(|v| {
        let own = [false, true].map(|d| {
            let label = filter::date_text(*v, d).text();
            format!("{} {label}", write::iso_date(*v, d))
        });
        json!([v, own])
    })
    .collect();

    let wishes: Vec<Json> = odd_wishes()
        .into_iter()
        .map(|wish| {
            let made = serde_json::from_value::<Wish>(wish.clone());
            json!([wish, made.map_or_else(|e| e.to_string(), |_| "ok".into())])
        })
        .collect();
    let row = |r: &Vec<Value>| Json::from(r.iter().map(json_value).collect::<Vec<_>>());
    let all = [
        json!({"rows": rows.iter().map(row).collect::<Vec<_>>(), "start": start}),
        Json::from(periods),
        Json::from(filters),
        Json::from(looks),
        Json::from(serials),
        Json::from(dates),
        Json::from(wishes),
    ];
    expect(AREA, "pieces.json", lines(&all));
}

/// Prints how long a pivot table of 1,000,000 records takes, to compare with `blood bench -k sheet_pivots`:
/// `cargo test --release -p cowork-office blood_interop::sheet_pivots::speed -- --ignored --nocapture`.
#[test]
#[ignore = "only measures"]
fn speed() {
    use std::time::Instant;
    let rows = 1_000_000u32;
    let mut sheet = Sheet {
        name: "My data".into(),
        ..Sheet::default()
    };
    let heads = [
        "Region", "Product", "Item", "Day", "Customer", "Sales", "Units", "Price",
    ];
    for (c, h) in heads.iter().enumerate() {
        sheet.cell_mut(0, c as u32).value = text(h);
    }
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for row in 1..=rows {
        let values = [
            text(&format!("Region {}", random.below(12))),
            text(&format!("Product {}", random.below(30))),
            text(&format!("Item {}", random.below(40))),
            Value::Number(45_292.0 + random.below(366) as f64),
            text(&format!("Customer {}", random.below(100_000))),
            Value::Number(random.below(1_000_000) as f64 / 4.0),
            Value::Number(random.below(100) as f64),
            Value::Number(random.below(5000) as f64 / 8.0),
        ];
        for (col, value) in values.into_iter().enumerate() {
            let cell = sheet.cell_mut(row, col as u32);
            cell.style = u32::from(col == 3);
            cell.value = value;
        }
    }
    let mut book = Workbook::new(FileKind::Xlsx);
    book.styles.push(Style {
        number_format: "m/d/yyyy".into(),
        ..Style::default()
    });
    book.sheets.push(sheet);
    let area = book.sheets[0].used_area().unwrap();
    let known = Cache {
        id: 7,
        part: "cache".into(),
        records_part: None,
        source: Source::Range {
            sheet: "My data".into(),
            area,
        },
        fields: Vec::new(),
        calculated: Vec::new(),
        obstacle: None,
    };
    let t = Instant::now();
    let fresh = from_source(&known, &book, &|_| false).unwrap();
    println!("from_source {:?}", t.elapsed());
    let wish: Wish = serde_json::from_value(json!({
        "rows": ["Region", "Product", "Item"], "columns": ["Day"], "filters": ["Customer"],
        "values": ["Sales", {"field": "Units", "function": "average"}, {"field": "Customer", "function": "count"}, {"field": "Price", "function": "max"}],
        "fields": {"Day": {"group": {"by": "months"}},
            "Product": {"filter": {"by": "label", "is": "not_contains", "value": "Product 1"}},
            "Item": {"filter": {"by": "value", "is": ">", "value": 1000, "of": "Sum of Sales"}},
            "Customer": {"hide": ["Customer 5", "Customer 77", "Customer 9999"]}}
    })).unwrap();
    let mut pivot = new_pivot(Arc::new(fresh.cache.clone()), false);
    let t = Instant::now();
    apply(&mut pivot, &wish).unwrap();
    println!("apply {:?}", t.elapsed());
    let mut data = fresh.data;
    let mut cache = Cache::clone(&pivot.cache);
    data.columns.resize(cache.fields.len(), Vec::new());
    for f in &mut cache.fields {
        f.lists_items = f.is_stored;
    }
    pivot.cache = Arc::new(cache);
    for _ in 0..3 {
        let t = Instant::now();
        let layout = lay_out(&mut pivot, &data).unwrap();
        println!(
            "lay_out {:?} {}x{} {}",
            t.elapsed(),
            layout.rows,
            layout.cols,
            hash(&say_layout(&layout, None))
        );
    }
    let t = Instant::now();
    let xml = write::records(&pivot.cache, &data, false, 1 << 30).unwrap();
    println!("records {:?} {}", t.elapsed(), xml.len());
    let mut styles = StyleSheet::blank(Theme::default());
    let origin: Vec<Option<usize>> = (0..pivot.cache.fields.len()).map(Some).collect();
    let mut doc = write::new_cache();
    let t = Instant::now();
    write::cache(&mut doc, &pivot.cache, &data, &origin, false, &mut styles);
    let text = doc.to_xml();
    println!("cache {:?} {}", t.elapsed(), text.len());
    let mut table = write::new_table();
    let t = Instant::now();
    write::table(&mut table, &pivot, None, &mut styles);
    let text = table.to_xml();
    println!("table {:?} {}", t.elapsed(), text.len());
    let t = Instant::now();
    let doc = Document::parse(&text).unwrap();
    let again = read::pivot(&doc, PART, pivot.cache.clone(), &styles, false).unwrap();
    println!("read table {:?} {}", t.elapsed(), again.row_lines.len());
    for _ in 0..2 {
        let t = Instant::now();
        let (_, data) = from_records(&pivot.cache, &xml, false).unwrap();
        println!("from_records {:?} {}", t.elapsed(), data.columns.len());
    }
    let t = Instant::now();
    let own = items_with_data(&pivot, &data, 4);
    println!("items_with_data {:?} {}", t.elapsed(), own.len());
}
