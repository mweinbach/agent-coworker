use serde_json::{Value, json};

use super::*;
use crate::render::{RasterOptions, encode_png, rasterize};

mod copying;
mod filming;
mod inheriting;
mod morphing;
mod moving;
mod spelling;

/// Draws every slide of `COWORK_SLIDES_IN` into the folder `COWORK_SLIDES_OUT` for checking by eye.
/// A .json file holds a deck to create under "create", and operations for it, or for the file named
/// by "open", under "edit".
#[test]
#[ignore = "writes pictures for manual review"]
fn draws_a_file_for_review() {
    let (Ok(input), Ok(output)) = (
        std::env::var("COWORK_SLIDES_IN"),
        std::env::var("COWORK_SLIDES_OUT"),
    ) else {
        return;
    };
    let mut bytes = std::fs::read(&input).unwrap();
    if input.ends_with(".json") {
        let spec: Value = serde_json::from_slice(&bytes).unwrap();
        let files = file_paths(&spec)
            .into_iter()
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        let mut deck = match spec["open"].as_str() {
            Some(path) => Deck::open(&std::fs::read(path).unwrap()).unwrap(),
            None => {
                create(spec["create"].as_object().unwrap(), &files)
                    .unwrap()
                    .0
            }
        };
        if let Some(operations) = spec["edit"].as_array() {
            for done in deck.edit(operations, &files).unwrap() {
                println!("{done}");
            }
        }
        for issue in deck.issues(None).unwrap() {
            println!("{issue}");
        }
        bytes = deck.save().unwrap();
        std::fs::write(format!("{output}/deck.pptx"), &bytes).unwrap();
    }
    if input.ends_with(".ppt") {
        let deck = open_any(&bytes).unwrap().0;
        std::fs::write(format!("{output}/deck.pptx"), deck.save().unwrap()).unwrap();
    }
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

fn files() -> Files {
    let page = crate::render::Page::new(40.0, 20.0);
    let png = encode_png(&rasterize(&page, RasterOptions::default()).unwrap()).unwrap();
    Files::from([("photo.png".to_owned(), png)])
}

fn build(slides: Value) -> Deck {
    let spec = json!({ "title": "Test", "slides": slides });
    create(spec.as_object().unwrap(), &files()).unwrap().0
}

/// Applies operations, then goes through a file as a save and a later open would.
fn edited(mut deck: Deck, operations: Value) -> (Deck, Vec<Value>) {
    let done = deck.edit(operations.as_array().unwrap(), &files()).unwrap();
    (Deck::open(&deck.save().unwrap()).unwrap(), done)
}

fn fails(deck: &mut Deck, operations: Value) -> String {
    deck.edit(operations.as_array().unwrap(), &files())
        .unwrap_err()
}

pub(super) fn slide(deck: &Deck, position: usize) -> Value {
    deck.read_slide(position - 1, ReadOptions::default())
        .unwrap()
}

fn shape<'a>(slide: &'a Value, id: &str) -> &'a Value {
    slide["shapes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == id)
        .unwrap_or_else(|| panic!("no shape {id} in {slide}"))
}

fn titles(deck: &Deck) -> Vec<String> {
    deck.outline(0, 100).unwrap()["slides"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["title"].as_str().unwrap_or("-").to_owned())
        .collect()
}

/// Every relationship must lead to a part, and every part must have a type and a link to it.
pub(super) fn assert_sound(deck: &Deck) {
    let names = deck.package.part_names();
    for name in &names {
        if name.ends_with(".rels") || name == "[Content_Types].xml" {
            continue;
        }
        assert!(deck.package.content_type(name).is_some(), "{name}: no type");
        assert!(deck.package.is_linked(name), "{name}: nothing links to it");
        for rel in deck.package.rels(name) {
            assert!(
                rel.external || deck.package.has(&rel.target),
                "{name} links to missing {}",
                rel.target
            );
        }
    }
}

#[test]
fn a_new_deck_has_every_layout_and_reads_back() {
    let deck = build(json!([
        { "layout": "title", "title": "Plan", "subtitle": "For the board" },
        { "title": "Points", "body": ["One", { "text": "Two", "level": 2 }], "notes": "Say hello" },
        { "layout": "two_columns", "title": "Both", "left": { "heading": "A", "body": ["x"] }, "right": { "heading": "B", "body": "y" } },
        { "layout": "chart", "title": "Trend", "chart": { "type": "line", "categories": ["a", "b"], "series": [{ "name": "S", "values": [1, 2.5] }] } },
        { "layout": "table", "title": "Costs", "table": [["Item", "Cost"], ["Rent", 10]] },
        { "layout": "picture", "title": "Site", "picture": "photo.png" },
        { "layout": "big_number", "title": "Growth", "number": "42%", "body": "since May" },
        { "layout": "quote", "quote": "It works.", "source": "A user" },
        { "layout": "closing", "title": "Thanks" },
    ]));
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    assert_eq!(deck.issues(None).unwrap(), Vec::<Value>::new());
    assert_eq!(titles(&deck)[..3], ["Plan", "Points", "Both"]);
    let points = slide(&deck, 2);
    assert_eq!(points["notes"], "Say hello");
    assert_eq!(
        points["shapes"][1]["paragraphs"],
        json!([{ "text": "One", "level": 1 }, { "text": "Two", "level": 2 }])
    );
    let chart = &slide(&deck, 4)["shapes"][1];
    assert_eq!(chart["chart_type"], "line");
    assert_eq!(chart["data"], json!([["", "S"], ["a", "1"], ["b", "2.5"]]));
    assert_eq!(
        slide(&deck, 5)["shapes"][1]["rows"],
        json!([["Item", "Cost"], ["Rent", "10"]])
    );
    assert_eq!(slide(&deck, 6)["shapes"][1]["type"], "picture");
}

#[test]
fn the_embedded_workbook_matches_the_chart() {
    let deck = build(json!([{ "layout": "chart", "title": "T", "chart": {
        "categories": ["Q1", "Q2"], "series": [{ "name": "Sales", "values": [3, null] }] } }]));
    let (deck, done) = edited(
        deck,
        json!([{ "op": "set_chart_data", "slide": 1, "shape": "4", "categories": ["Q1", "Q2", "Q3"],
            "series": [{ "name": "Sales", "values": [3, 4, 5] }, { "name": "Costs", "values": [1, 1, 2] }] }]),
    );
    assert_eq!(done[0]["series"], 2);
    assert_sound(&deck);
    let part = deck
        .package
        .part_names()
        .into_iter()
        .find(|n| n.ends_with(".xlsx"))
        .unwrap();
    let book = package::Package::open(&deck.package.bytes(&part).unwrap()).unwrap();
    let sheet = book.xml("xl/worksheets/sheet1.xml").unwrap();
    let mut cells = Vec::new();
    sheet.root.walk(&mut |e| {
        if e.is("c") {
            cells.push((e.attr("r").unwrap().to_owned(), e.text()));
        }
    });
    assert!(cells.contains(&("C1".into(), "Costs".into())));
    assert!(cells.contains(&("A4".into(), "Q3".into())));
    assert!(cells.contains(&("C4".into(), "2".into())));
    assert_eq!(
        slide(&deck, 1)["shapes"][1]["data"][3],
        json!(["Q3", "5", "2"])
    );
}

#[test]
fn a_failed_batch_changes_nothing() {
    let mut deck = build(json!([{ "title": "Keep", "body": "me" }]));
    let before = deck.save().unwrap();
    let error = fails(
        &mut deck,
        json!([
            { "op": "set_text", "slide": 1, "shape": "2", "text": "Changed" },
            { "op": "set_text", "slide": 1, "shape": "99", "text": "x" },
        ]),
    );
    assert!(error.contains("Operation 2 (set_text)"), "{error}");
    assert!(error.contains("Its shapes are: 2, 3"), "{error}");
    assert_eq!(deck.save().unwrap(), before);
    let error = fails(
        &mut deck,
        json!([{ "op": "set_text", "slide": 1, "shape": "2", "txt": "x" }]),
    );
    assert!(error.contains("'text' is required"), "{error}");
    let error = fails(
        &mut deck,
        json!([{ "op": "set_text", "slide": 1, "shape": "2", "text": "x", "colour": "red" }]),
    );
    assert!(error.contains("Unknown field colour"), "{error}");
    let error = fails(&mut deck, json!([{ "op": "delete_slide", "slide": 1 }]));
    assert!(error.contains("at least one slide"), "{error}");
}

#[test]
fn slides_can_be_copied_moved_and_deleted() {
    let deck = build(json!([
        { "title": "One", "notes": "n1" },
        { "layout": "chart", "title": "Two", "chart": { "categories": ["a"], "series": [{ "values": [1] }] } },
        { "title": "Three", "body": [{ "text": "to two", "link": "slide:2" }] },
    ]));
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "duplicate_slide", "slide": 2, "ref": "copy" },
            { "op": "set_text", "slide": "copy", "shape": "2", "text": "Copy" },
            { "op": "set_chart_data", "slide": "copy", "shape": "4", "series": [{ "values": [7] }] },
            { "op": "move_slide", "slide": "copy", "position": 1 },
            { "op": "duplicate_slide", "slide": "s256", "position": 5 },
        ]),
    );
    assert_eq!(titles(&deck), ["Copy", "One", "Two", "Three", "One"]);
    assert_eq!(slide(&deck, 1)["shapes"][1]["data"][1][1], "7");
    assert_eq!(slide(&deck, 3)["shapes"][1]["data"][1][1], "1");
    assert_eq!(slide(&deck, 5)["notes"], "n1");
    assert_sound(&deck);

    // The link to a deleted slide goes, but its words stay.
    let (deck, _) = edited(
        deck,
        json!([{ "op": "delete_slide", "slides": ["s257", 1] }]),
    );
    assert_eq!(titles(&deck), ["One", "Three", "One"]);
    assert_eq!(slide(&deck, 2)["shapes"][1]["text"], "to two");
    assert!(
        !deck
            .package
            .part_names()
            .iter()
            .any(|n| n.contains("chart") || n.contains("embeddings"))
    );
    assert_sound(&deck);
}

#[test]
fn new_text_keeps_the_look_of_the_old() {
    let deck = build(json!([{ "title": "T", "body": [
        { "text": "Lead", "bold": true, "color": "#FF0000" }, { "text": "Sub", "level": 2, "italic": true } ] }]));
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_text", "slide": 1, "shape": "3",
            "text": ["New lead", { "text": "New sub", "level": 2 }, { "text": "Plain", "bold": false }] }]),
    );
    let formatting = ReadOptions { formatting: true };
    let read = deck.read_slide(0, formatting).unwrap();
    let paragraphs = &shape(&read, "3")["paragraphs"];
    assert_eq!(paragraphs[0]["runs"][0]["bold"], true);
    assert_eq!(paragraphs[0]["runs"][0]["color"], "#FF0000");
    assert_eq!(paragraphs[1]["level"], 2);
    assert_eq!(paragraphs[1]["runs"][0]["italic"], true);
    assert_eq!(paragraphs[2]["level"], 1);
    assert_eq!(paragraphs[2]["runs"][0]["bold"], false);
}

#[test]
fn text_is_replaced_across_runs() {
    let deck = build(json!([{ "title": "T", "body": [
        { "runs": [{ "text": "Acme " }, { "text": "Corp", "bold": true }, { "text": " grew. acme corp" }] } ] }]));
    let (deck, done) = edited(
        deck,
        json!([{ "op": "replace_text", "find": "ACME CORP", "replace": "Öl & Co", "match_case": false }]),
    );
    assert_eq!(done[0]["count"], 2);
    assert_eq!(
        shape(&slide(&deck, 1), "3")["text"],
        "Öl & Co grew. Öl & Co"
    );
}

#[test]
fn long_text_shrinks_and_boxes_grow() {
    let long = "A sentence that is long enough to need some room. ".repeat(40);
    let deck = build(json!([{ "title": "T", "body": long }]));
    let (deck, _) = edited(
        deck,
        json!([{ "op": "add_text_box", "slide": 1, "x": 10, "y": 10, "width": 200, "text": "one two three four five six seven eight nine ten eleven twelve" }]),
    );
    let read = slide(&deck, 1);
    assert!(shape(&read, "3")["text_size"].as_f64().unwrap() < 19.0);
    assert!(shape(&read, "4")["height"].as_f64().unwrap() > 60.0);
    let kinds: Vec<&Value> = read["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| &i["kind"])
        .collect();
    assert!(!kinds.contains(&&json!("text_overflow")), "{kinds:?}");
}

#[test]
fn problems_on_a_slide_are_found() {
    let deck = build(json!([{ "layout": "title_only", "title": "T" }]));
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "add_text_box", "slide": 1, "x": 100, "y": 200, "width": 100, "height": 20, "text": "far too much text for such a small box to hold", "ref": "a" },
            { "op": "add_shape", "slide": 1, "x": 900, "y": 200, "width": 120, "height": 40, "text": "edge" },
            { "op": "add_text_box", "slide": 1, "x": 400, "y": 300, "width": 200, "text": "pale", "color": "#EEEEEE" },
            { "op": "add_shape", "slide": 1, "x": 400, "y": 380, "width": 100, "height": 60, "text": "under" },
            { "op": "add_shape", "slide": 1, "x": 450, "y": 400, "width": 100, "height": 60, "text": "over" },
            { "op": "add_shape", "slide": 1, "x": 100, "y": 380, "width": 200, "height": 100 },
            { "op": "add_text_box", "slide": 1, "x": 110, "y": 390, "width": 150, "text": "on a card", "color": "background1" },
        ]),
    );
    let found: Vec<(String, Value)> = deck
        .issues(None)
        .unwrap()
        .into_iter()
        .map(|i| (i["kind"].as_str().unwrap().to_owned(), i["shapes"].clone()))
        .collect();
    assert_eq!(
        found,
        [
            ("text_overflow".to_owned(), json!(["3"])),
            ("off_slide".to_owned(), json!(["4"])),
            ("low_contrast".to_owned(), json!(["5"])),
            ("overlap".to_owned(), json!(["6", "7"])),
        ]
    );
}

#[test]
fn table_edits_keep_merged_cells_whole() {
    let deck = build(json!([{ "layout": "table", "title": "T", "table":
        [["a", "b", "c"], ["d", "e", "f"], ["g", "h", "i"]] }]));
    let table = json!("4");
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "merge_table_cells", "slide": 1, "shape": table, "row": 1, "column": 1, "rows": 2, "columns": 2 },
            { "op": "insert_table_rows", "slide": 1, "shape": table, "position": 2 },
            { "op": "insert_table_columns", "slide": 1, "shape": table, "position": 2, "values": [[null, null, null, "new"]] },
            { "op": "delete_table_rows", "slide": 1, "shape": table, "position": 1 },
        ]),
    );
    assert_eq!(
        shape(&slide(&deck, 1), "4")["rows"],
        json!([
            ["a\nb\nd\ne", null, null, ""],
            [null, null, null, "f"],
            ["g", "new", "h", "i"],
        ])
    );
}

const GROUPED: &str = r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="20" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="1270000" y="1270000"/><a:ext cx="2540000" cy="1270000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="635000"/></a:xfrm></p:grpSpPr><p:sp><p:nvSpPr><p:cNvPr id="21" name="Inner"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="127000" y="127000"/><a:ext cx="254000" cy="254000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:sp></p:grpSp>"#;
const TWO_VERSIONS: &str = r#"<mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main" Requires="a14"><p:sp><p:nvSpPr><p:cNvPr id="21" name="New"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm></p:spPr></p:sp></mc:Choice><mc:Fallback><p:sp><p:nvSpPr><p:cNvPr id="21" name="Old"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="127000" cy="127000"/></a:xfrm></p:spPr></p:sp></mc:Fallback></mc:AlternateContent>"#;
const UNKNOWN: &str = r#"<x:odd xmlns:x="urn:x" note="a &amp; b">kept</x:odd>"#;

/// A deck with a group, a shape in two versions, repeated ids, and something unknown.
fn unusual() -> Deck {
    let mut deck = build(json!([{ "title": "T", "body": "b" }]));
    let part = deck.slides().unwrap()[0].part.clone();
    let tree = deck
        .package
        .edit(&part)
        .unwrap()
        .root
        .path_mut(&["cSld", "spTree"])
        .unwrap();
    for source in [GROUPED, TWO_VERSIONS, UNKNOWN] {
        tree.push(xml::snippet(source).unwrap());
    }
    deck
}

#[test]
fn edits_find_the_shape_that_reading_named() {
    let deck = unusual();
    let part = deck.slides().unwrap()[0].part.clone();
    let drawn = deck.draw(&part, 1, DrawOptions::default()).unwrap();
    let doc = deck.package.xml(&part).unwrap();
    let mut read: Vec<&str> = drawn.shapes.iter().map(|s| s.id.as_str()).collect();
    let paths = edit::shape_paths(&doc);
    let mut found: Vec<&str> = paths.iter().map(|(id, _)| id.as_str()).collect();
    assert!(found.contains(&"21#2"));
    // Drawing reports a group after what is in it.
    read.sort_unstable();
    found.sort_unstable();
    assert_eq!(read, found);
}

#[test]
fn shapes_in_groups_move_in_slide_coordinates() {
    let (deck, done) = edited(
        unusual(),
        json!([
            { "op": "set_position", "slide": 1, "shape": "21", "x": 200, "y": 150, "width": 60 },
            { "op": "set_position", "slide": 1, "shape": "21#2", "x": 30, "height": 40 },
        ]),
    );
    assert_eq!(done[0]["x"], 200.0);
    assert_eq!(done[0]["y"], 150.0);
    assert_eq!(done[0]["width"], 60.0);
    assert_eq!(done[0]["height"], 40.0);
    // Both versions of the second shape moved, and what is unknown stayed.
    let part = deck.slides().unwrap()[0].part.clone();
    let xml = deck.package.xml(&part).unwrap().to_xml();
    assert_eq!(xml.matches(r#"<a:off x="381000" y="0"/>"#).count(), 2);
    assert!(xml.contains(UNKNOWN), "{xml}");
}

#[test]
fn deleting_a_shape_removes_its_picture_and_animation() {
    let deck = build(json!([{ "layout": "picture", "title": "T", "picture": "photo.png" }]));
    let mut deck = Deck::open(&deck.save().unwrap()).unwrap();
    let part = deck.slides().unwrap()[0].part.clone();
    let id = slide(&deck, 1)["shapes"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let timing = format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1"><p:childTnLst><p:seq><p:cTn id="2" nodeType="mainSeq"><p:childTnLst><p:par><p:cTn id="3"><p:childTnLst><p:set><p:cBhvr><p:cTn id="4"/><p:tgtEl><p:spTgt spid="{id}"/></p:tgtEl></p:cBhvr></p:set></p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst></p:timing>"#
    );
    deck.package
        .edit(&part)
        .unwrap()
        .root
        .push(xml::snippet(&timing).unwrap());
    let (deck, _) = edited(
        deck,
        json!([{ "op": "delete_shape", "slide": 1, "shape": id }]),
    );
    let xml = deck.package.xml(&part).unwrap().to_xml();
    assert!(!xml.contains("spTgt"), "{xml}");
    assert!(
        !deck
            .package
            .part_names()
            .iter()
            .any(|n| n.contains("media"))
    );
    assert_sound(&deck);
}

#[test]
fn a_new_layout_takes_over_the_text() {
    let deck =
        build(json!([{ "layout": "two_columns", "title": "T", "left": ["l"], "right": ["r"] }]));
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_layout", "slide": 1, "layout": "Title and Content" }]),
    );
    let read = slide(&deck, 1);
    assert_eq!(read["layout"], "Title and Content");
    assert_eq!(shape(&read, "3")["width"], 852.0);
    // The second column has no place in the new layout and stays where it was.
    assert_eq!(shape(&read, "4")["text"], "r");
    assert_eq!(shape(&read, "4")["x"], 492.0);
}

#[test]
fn deck_settings_reach_every_slide() {
    let deck = build(json!([{ "title": "T", "body": "b" }]));
    let (deck, _) = edited(
        deck,
        json!([
            { "op": "set_theme_colors", "colors": { "background1": "#101010", "text1": "#F0F0F0" } },
            { "op": "set_theme_fonts", "heading": "Georgia" },
            { "op": "set_slide_size", "size": "4:3" },
            { "op": "set_footer", "slide_numbers": true, "footer": "Draft" },
        ]),
    );
    let read = slide(&deck, 1);
    assert_eq!(read["background"], "#101010");
    assert_eq!(shape(&read, "2")["text_color"], "#F0F0F0");
    assert_eq!(shape(&read, "2")["width"], 639.0);
    let outline = deck.outline(0, 1).unwrap();
    assert_eq!(outline["size"]["width"], 720.0);
    assert_eq!(outline["theme"]["heading_font"], "Georgia");
    assert!(
        read["shapes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["text"] == "Draft")
    );
}

#[test]
fn hostile_decks_fail_without_a_panic() {
    let bytes = build(json!([{ "title": "T", "body": "b" }]))
        .save()
        .unwrap();
    assert!(layout(b"PK not a zip", "a.pptx", PageSelection::ALL).is_err());
    assert!(layout(&bytes[..bytes.len() / 2], "a.pptx", PageSelection::ALL).is_err());
    let mut deck = Deck::open(&bytes).unwrap();
    let part = deck.slides().unwrap()[0].part.clone();
    let deep = format!(
        "{}{}",
        "<p:grpSp><p:nvGrpSpPr/><p:grpSpPr/>".repeat(200),
        "</p:grpSp>".repeat(200)
    );
    let tree = [
        r#"<p:sp><p:nvSpPr><p:cNvPr id="x"/></p:nvSpPr><p:spPr><a:xfrm rot="NaN"><a:off x="1e99" y="-9"/><a:ext cx="-5" cy="99999999999999999999"/></a:xfrm><a:prstGeom prst="nope"/></p:spPr><p:txBody><a:p><a:pPr lvl="77" marL="-9999999999"/><a:r><a:rPr sz="-3"/><a:t>x</a:t></a:r></a:p></p:txBody></p:sp>"#,
        r#"<p:graphicFrame><p:xfrm><a:off x="0" y="0"/><a:ext cx="100" cy="100"/></p:xfrm><a:graphic><a:graphicData><a:tbl><a:tr h="1"><a:tc gridSpan="9999" rowSpan="0"/></a:tr></a:tbl></a:graphicData></a:graphic></p:graphicFrame>"#,
        r#"<p:pic><p:blipFill><a:blip r:embed="rId999"/></p:blipFill><p:spPr/></p:pic>"#,
    ];
    let source = format!(
        r#"<p:sld xmlns:p="p" xmlns:a="a" xmlns:r="r"><p:cSld><p:spTree>{}{deep}</p:spTree></p:cSld></p:sld>"#,
        tree.concat()
    );
    if let Ok(doc) = xml::XmlDoc::parse(&source) {
        deck.package.put_xml(&part, doc);
        let bytes = deck.save().unwrap();
        let drawn = layout(&bytes, "a.pptx", PageSelection::ALL).unwrap();
        assert_eq!(drawn.pages.len(), 1);
        to_text(&bytes, "a.pptx").unwrap();
    }
}

/// Types over the first difference between two texts, as an editor reports it.
fn typed(deck: &mut Deck, slide: &str, of: &WordsOf, old: &str, new: &str) {
    let same = |a: &mut dyn Iterator<Item = char>, b: &mut dyn Iterator<Item = char>| {
        a.zip(b).take_while(|(a, b)| a == b).count()
    };
    let head = same(&mut old.chars(), &mut new.chars());
    let (before, after) = (old.chars().count(), new.chars().count());
    let tail = same(&mut old.chars().rev(), &mut new.chars().rev()).min(before.min(after) - head);
    let sources: Vec<Source> = (0..after)
        .map(|i| match i {
            i if i < head => Source {
                at: i,
                is_old: true,
            },
            i if i >= after - tail => Source {
                at: i + before - after,
                is_old: true,
            },
            _ => Source {
                at: head.saturating_sub(1),
                is_old: false,
            },
        })
        .collect();
    deck.retype(slide, of, new, &sources).unwrap();
}

fn words(deck: &Deck, slide: usize, of: &WordsOf) -> Words {
    let part = &deck.slides().unwrap()[slide - 1].part;
    let options = DrawOptions {
        words: Some(of.clone()),
        ..DrawOptions::default()
    };
    deck.draw(part, 1, options).unwrap().words.unwrap()
}

#[test]
fn typing_keeps_the_formatting_of_the_rest() {
    let mut deck = build(json!([{ "layout": "blank" }]));
    deck.edit(
        json!([{
            "op": "add_text_box", "slide": 1, "x": 40, "y": 40, "width": 400,
            "text": [
                { "runs": [{ "text": "One " }, { "text": "red", "color": "#FF0000", "bold": true }] },
                { "text": "Two", "align": "right", "size": 30 },
                { "text": "Three", "italic": true },
            ],
        }])
        .as_array()
        .unwrap(),
        &files(),
    )
    .unwrap();
    let of = WordsOf {
        shape: slide(&deck, 1)["shapes"][0]["id"].as_str().unwrap().into(),
        cell: None,
        hide: false,
    };
    let red = crate::render::Color::rgb(255, 0, 0);
    let old = words(&deck, 1, &of);
    assert_eq!(old.text, "One red\nTwo\nThree");

    // Into the middle of a run, then a new paragraph, then two paragraphs into one.
    typed(&mut deck, "1", &of, &old.text, "One big red\nTwo\nThree");
    typed(
        &mut deck,
        "1",
        &of,
        "One big red\nTwo\nThree",
        "One big red\nTwo\nHalf\nThree",
    );
    let now = words(&deck, 1, &of);
    assert_eq!(now.look_at(4..5).color, old.look_at(0..1).color);
    assert_eq!(now.look_at(10..11).color, red);
    assert!(now.look_at(10..11).bold && !now.look_at(0..1).bold);
    assert_eq!(now.look_at(18..19).size, 30.0);
    assert_eq!(now.paragraphs[2].align, crate::render::text::Align::Right);
    assert!(now.look_at(now.paragraphs[3].range.clone()).italic);
    typed(
        &mut deck,
        "1",
        &of,
        &now.text,
        "One big redTwo\nHalf\nThree",
    );
    let now = words(&deck, 1, &of);
    assert_eq!(now.paragraphs.len(), 3);
    assert_eq!(now.paragraphs[0].align, old.paragraphs[0].align);
    assert_eq!(now.look_at(12..13).size, 30.0);

    // Formatting part of the text leaves the rest alone.
    deck.format_words(
        "1",
        &of,
        4..8,
        &json!({ "underline": true, "align": "center" }),
    )
    .unwrap();
    let now = words(&deck, 1, &of);
    assert!(now.look_at(4..5).underline && !now.look_at(0..1).underline);
    assert_eq!(now.paragraphs[0].align, crate::render::text::Align::Center);
    assert_eq!(now.paragraphs[1].align, crate::render::text::Align::Right);

    // Emptying a box keeps its look for what comes next.
    deck.retype("1", &of, "", &[]).unwrap();
    assert_eq!(words(&deck, 1, &of).text, "");
    let wrong = deck.retype("1", &of, "ab", &[]).unwrap_err();
    assert!(wrong.contains("do not match"));
    assert_sound(&Deck::open(&deck.save().unwrap()).unwrap());
}

#[test]
fn table_cells_can_be_typed_in() {
    let mut deck = build(json!([{ "layout": "blank" }]));
    let done = deck
        .edit(
            json!([{ "op": "add_table", "slide": 1, "rows": [["A", "B"], ["1", ""]], "x": 40, "y": 60, "width": 400 }])
                .as_array()
                .unwrap(),
            &files(),
        )
        .unwrap();
    let mut of = WordsOf {
        shape: done[0]["shape"].as_str().unwrap().into(),
        cell: Some((0, 1)),
        hide: true,
    };
    let head = words(&deck, 1, &of);
    assert_eq!(head.text, "B");
    assert!(head.look_at(0..0).bold && head.area.x > 240.0 && head.area.y >= 60.0);
    of.cell = Some((1, 1));
    let new = |at| Source { at, is_old: false };
    deck.retype("1", &of, "42", &[new(0), new(0)]).unwrap();
    assert_eq!(words(&deck, 1, &of).text, "42");
    of.cell = Some((5, 0));
    assert!(
        deck.retype("1", &of, "", &[])
            .unwrap_err()
            .contains("row 6")
    );
}

/// Adds shapes as XML on top of the others.
fn draw_in(deck: &mut Deck, position: usize, source: &str) {
    let part = deck.slides().unwrap()[position - 1].part.clone();
    let root = &mut deck.package.edit(&part).unwrap().root;
    let tree = root.path_mut(&["cSld", "spTree"]).unwrap();
    tree.push(xml::snippet(source).unwrap());
}

/// A box at (100, 100), 200 points wide, that grows with its text.
fn growing(id: &str, text: &str) -> String {
    format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Box"/><p:cNvSpPr txBox="1"/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="1270000" y="1270000"/><a:ext cx="2540000" cy="381000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr><p:txBody><a:bodyPr wrap="square"><a:spAutoFit/></a:bodyPr><a:lstStyle/><a:p><a:r><a:rPr sz="1800"/><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
    )
}

fn turned(inner: &str) -> String {
    format!(
        r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="40" name="Group"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm rot="900000" flipH="1"><a:off x="1270000" y="1270000"/><a:ext cx="2540000" cy="381000"/><a:chOff x="1270000" y="1270000"/><a:chExt cx="2540000" cy="381000"/></a:xfrm></p:grpSpPr>{inner}</p:grpSp>"#
    )
}

fn boxed(deck: &Deck, position: usize, id: &str) -> ShapeBox {
    let part = &deck.slides().unwrap()[position - 1].part;
    let shapes = deck.draw(part, 1, DrawOptions::default()).unwrap().shapes;
    shapes.into_iter().find(|s| s.id == id).unwrap()
}

#[test]
fn a_box_in_a_turned_group_grows_with_its_text() {
    let mut deck = build(json!([{ "layout": "blank" }]));
    draw_in(&mut deck, 1, &turned(&growing("50", "Hi")));
    let before = boxed(&deck, 1, "50").rect;
    let long = "Words that need a second and a third line in this box";
    let (mut deck, _) = edited(
        deck,
        json!([{ "op": "set_text", "slide": 1, "shape": "50", "text": long }]),
    );
    let after = boxed(&deck, 1, "50");
    let fit = after.text.clone().unwrap();
    assert!((fit.height - fit.room).abs() < 1.0, "{fit:?}");
    assert!(after.rect.h > before.h + 20.0 && (after.rect.w - before.w).abs() < 0.1);

    let of = WordsOf {
        shape: "50".into(),
        cell: None,
        hide: false,
    };
    typed(&mut deck, "1", &of, long, &format!("{long}, and a fourth"));
    assert_eq!(words(&deck, 1, &of).text, format!("{long}, and a fourth"));
    edited(
        deck,
        json!([{ "op": "set_theme_fonts", "body": "Arial" }, { "op": "set_slide_size", "size": "4:3" }]),
    );
}

#[test]
fn reading_a_part_again_does_not_use_up_the_limit() {
    // Zeros pack well, so the file stays small. PNG allows data after its end.
    let mut deck = build(json!([{ "layout": "picture", "title": "T", "picture": "photo.png" }]));
    let is_picture = |n: &String| n.contains("media");
    let picture = deck.package.part_names().into_iter().find(is_picture);
    let picture = picture.unwrap();
    let mut bytes = deck.package.bytes(&picture).unwrap().to_vec();
    bytes.resize(40 << 20, 0);
    deck.package.put_bytes(&picture, bytes);
    let mut deck = Deck::open(&deck.save().unwrap()).unwrap();
    let part = deck.slides().unwrap()[0].part.clone();
    for i in 0..30 {
        let page = deck.draw(&part, 1, DrawOptions::default()).unwrap().page;
        assert!(format!("{page:?}").contains("Image"), "drawing {i}");
        deck = deck.clone();
        deck.edit(
            &[json!({ "op": "set_position", "slide": 1, "shape": "2", "x": 50 + i })],
            &files(),
        )
        .unwrap();
    }
    edited(deck, json!([{ "op": "duplicate_slide", "slide": 1 }]));
}

#[test]
fn a_file_that_unpacks_to_too_much_is_still_refused() {
    let mut deck = build(json!([{ "title": "T", "body": "b" }]));
    for i in 0..5 {
        let name = format!("ppt/media/image{i}.png");
        deck.package.put_bytes(&name, vec![0; 60 << 20]);
    }
    let Ok(deck) = deck.save().and_then(|bytes| Deck::open(&bytes)) else {
        return;
    };
    let read = |i: usize| {
        deck.clone()
            .package
            .bytes(&format!("ppt/media/image{i}.png"))
    };
    assert!((0..5).any(|i| read(i).is_err()));
}

#[test]
fn part_names_may_differ_in_case() {
    use std::io::{Cursor, Read, Write};
    let bytes = build(json!([{ "title": "T", "body": "b" }])).save();
    let mut old = zip::ZipArchive::new(Cursor::new(bytes.unwrap())).unwrap();
    let mut new = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..old.len() {
        let mut entry = old.by_index(i).unwrap();
        let name = entry
            .name()
            .unwrap()
            .replace("slides/slide1.xml", "slides/Slide1.xml");
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        new.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        new.write_all(&bytes).unwrap();
    }
    let deck = Deck::open(&new.finish().unwrap().into_inner()).unwrap();
    let count = deck.package.part_names().len();
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_text", "slide": 1, "shape": "2", "text": "New" }]),
    );
    assert_eq!(titles(&deck), ["New"]);
    assert_eq!(deck.package.part_names().len(), count);
    assert_sound(&deck);
}

#[test]
fn copies_of_placeholders_look_the_same() {
    let deck =
        build(json!([{ "title": "My title", "body": ["First", { "text": "Sub", "level": 2 }] }]));
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "duplicate_shape", "slide": 1, "shape": "2" },
            { "op": "duplicate_shape", "slide": 1, "shape": "3" },
        ]),
    );
    for (old, done) in ["2", "3"].into_iter().zip(&done) {
        let new = done["shape"].as_str().unwrap();
        let look = |id: &str| {
            let of = WordsOf {
                shape: id.into(),
                cell: None,
                hide: false,
            };
            let words = words(&deck, 1, &of);
            let looks: Vec<String> = words
                .paragraphs
                .iter()
                .map(|p| format!("{p:?} {:?}", words.look_at(p.range.clone())))
                .collect();
            let shape = boxed(&deck, 1, id);
            let fit = shape.text.unwrap();
            (looks, fit.height, fit.room, fit.lines, shape.fill)
        };
        assert_eq!(look(old), look(new));
        assert!(boxed(&deck, 1, new).placeholder.is_none());
    }
    assert_sound(&deck);
}

#[test]
fn a_copy_from_a_turned_group_is_turned() {
    let mut deck = build(json!([{ "layout": "blank" }]));
    draw_in(&mut deck, 1, &turned(&growing("50", "Hi")));
    let (deck, done) = edited(
        deck,
        json!([{ "op": "duplicate_shape", "slide": 1, "shape": "50" }]),
    );
    let old = boxed(&deck, 1, "50");
    let new = boxed(&deck, 1, done[0]["shape"].as_str().unwrap());
    assert_eq!((new.rotation, new.flip), (15.0, (true, false)));
    assert_eq!((new.rotation, new.flip), (old.rotation, old.flip));
}

#[test]
fn shapes_that_share_an_id_stay_apart() {
    let mut deck = build(json!([{ "layout": "blank" }]));
    for text in ["one", "two", "three"] {
        draw_in(&mut deck, 1, &growing("4", text));
    }
    let texts = |deck: &Deck| -> Vec<Value> {
        let read = slide(deck, 1);
        let shapes = read["shapes"].as_array().unwrap();
        shapes.iter().map(|s| s["text"].clone()).collect()
    };
    let ways = [
        json!([{ "op": "delete_shape", "slide": 1, "shapes": ["4", "4#2"] }]),
        json!([
            { "op": "delete_shape", "slide": 1, "shape": "4" },
            { "op": "delete_shape", "slide": 1, "shape": "4#2" },
        ]),
    ];
    for operations in ways {
        let (deck, done) = edited(deck.clone(), operations);
        assert_eq!(texts(&deck), ["three"]);
        let new = done[0]["new_ids"]["4#3"].as_str().unwrap();
        assert_eq!(slide(&deck, 1)["shapes"][0]["id"], new);
    }
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "order_shape", "slide": 1, "shape": "4#2", "to": "front" },
            { "op": "order_shape", "slide": 1, "shape": "4", "to": "front" },
            { "op": "set_text", "slide": 1, "shape": "4", "text": "ONE" },
            { "op": "set_text", "slide": 1, "shape": "4#2", "text": "TWO" },
        ]),
    );
    assert_eq!(texts(&deck), ["three", "TWO", "ONE"]);
    let new = done[0]["shape"].as_str().unwrap();
    assert_eq!(shape(&slide(&deck, 1), new)["text"], "TWO");
}

/// A column chart with a line over it and dates along the bottom.
fn combined() -> (Deck, String) {
    let deck = build(json!([{ "layout": "blank" }]));
    let (mut deck, done) = edited(
        deck,
        json!([{ "op": "add_chart", "slide": 1, "type": "column", "x": 40, "y": 40, "width": 400, "height": 300,
            "categories": ["a", "b"], "series": [{ "name": "S", "values": [1, 2] }] }]),
    );
    let part = "ppt/charts/chart1.xml";
    let source = deck.package.xml(part).unwrap().to_xml();
    let (head, rest) = source.split_once("<c:cat>").unwrap();
    let (_, tail) = rest.split_once("</c:cat>").unwrap();
    let dates = r#"<c:cat><c:numRef><c:f>Sheet1!$A$2:$A$3</c:f><c:numCache><c:formatCode>m/d/yyyy</c:formatCode><c:ptCount val="2"/><c:pt idx="0"><c:v>45292</c:v></c:pt><c:pt idx="1"><c:v>45323</c:v></c:pt></c:numCache></c:numRef></c:cat>"#;
    let line = r#"</c:barChart><c:lineChart><c:grouping val="standard"/><c:varyColors val="0"/><c:ser><c:idx val="1"/><c:order val="1"/><c:tx><c:v>L</c:v></c:tx><c:spPr><a:ln w="38100"><a:solidFill><a:srgbClr val="00AA00"/></a:solidFill><a:prstDash val="dash"/></a:ln></c:spPr><c:marker><c:symbol val="none"/></c:marker><c:val><c:numRef><c:f>Sheet1!$C$2:$C$3</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="2"/><c:pt idx="0"><c:v>3</c:v></c:pt><c:pt idx="1"><c:v>4</c:v></c:pt></c:numCache></c:numRef></c:val><c:smooth val="0"/></c:ser><c:marker val="1"/><c:axId val="111111111"/><c:axId val="222222222"/></c:lineChart>"#;
    let source = format!("{head}{dates}{tail}").replace("</c:barChart>", line);
    deck.package
        .put_xml(part, xml::XmlDoc::parse(&source).unwrap());
    (deck, done[0]["shape"].as_str().unwrap().to_owned())
}

#[test]
fn a_combined_chart_keeps_its_lines_and_dates() {
    let (deck, id) = combined();
    let (deck, _) = edited(
        deck,
        json!([{ "op": "set_chart_data", "slide": 1, "shape": id, "series": [
            { "name": "S", "values": [5, 6] },
            { "name": "L", "values": [7, 8], "color": "#0000FF" },
            { "name": "New", "values": [1, 1] },
        ] }]),
    );
    let doc = deck.package.xml("ppt/charts/chart1.xml").unwrap();
    let plot = doc.root.path(&["chart", "plotArea"]).unwrap();
    let lines: Vec<&xml::Element> = plot.child("lineChart").unwrap().named("ser").collect();
    assert_eq!(lines.len(), 2);
    let blue = lines[0].child("spPr").unwrap();
    assert_eq!(
        blue.to_xml(),
        r#"<c:spPr><a:ln w="38100"><a:solidFill><a:srgbClr val="0000FF"/></a:solidFill><a:prstDash val="dash"/></a:ln></c:spPr>"#
    );
    let added = lines[1].child("spPr").unwrap();
    assert!(added.child("solidFill").is_none());
    assert!(added.path(&["ln", "solidFill", "schemeClr"]).is_some());
    for ser in plot.elements().flat_map(|group| group.named("ser")) {
        let dates = ser.path(&["cat", "numRef", "numCache"]).unwrap();
        assert_eq!(dates.child("formatCode").unwrap().text(), "m/d/yyyy");
        assert_eq!(dates.named("pt").next().unwrap().text(), "45292");
    }
    let is_book = |n: &String| n.ends_with(".xlsx");
    let book = deck.package.part_names().into_iter().find(is_book).unwrap();
    let bytes = deck.package.bytes(&book).unwrap();
    let book = package::Package::open(&bytes).unwrap();
    let sheet = book.xml("xl/worksheets/sheet1.xml").unwrap().to_xml();
    assert!(
        sheet.contains(r#"<c r="A2" s="1"><v>45292</v></c>"#),
        "{sheet}"
    );
    assert!(
        book.xml("xl/styles.xml")
            .unwrap()
            .to_xml()
            .contains("m/d/yyyy")
    );
    let read = crate::sheets::to_text(&bytes, "book.xlsx").unwrap();
    assert!(
        read.contains("1/1/2024") || read.contains("2024-01-01"),
        "{read}"
    );
}

#[test]
fn lines_follow_the_shapes_they_connect() {
    let deck = build(json!([{ "layout": "blank" }]));
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "add_shape", "slide": 1, "x": 50, "y": 50, "width": 80, "height": 40, "ref": "a" },
            { "op": "add_shape", "slide": 1, "x": 300, "y": 200, "width": 80, "height": 40, "ref": "b" },
            { "op": "add_line", "slide": 1, "from_shape": "a", "to_shape": "b" },
            { "op": "add_line", "slide": 1, "from_shape": "a", "to_shape": "b", "style": "elbow" },
        ]),
    );
    let ids: Vec<&str> = done.iter().map(|d| d["shape"].as_str().unwrap()).collect();
    let near = |a: [(f32, f32); 2], b: [(f32, f32); 2]| {
        let gap = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1);
        gap(a[0], b[0]) < 0.1 && gap(a[1], b[1]) < 0.1
    };
    let ends = |deck: &Deck, i: usize| boxed(deck, 1, ids[i]).ends();
    let start = [(90.0, 90.0), (340.0, 200.0)];
    assert!(near(ends(&deck, 2), start));

    // Past the other shape, so that the line turns around.
    let (moved, _) = edited(
        deck.clone(),
        json!([{ "op": "set_position", "slide": 1, "shape": ids[0], "x": 500, "y": 400 }]),
    );
    for i in [2, 3] {
        assert!(near(ends(&moved, i), [(540.0, 440.0), start[1]]));
    }
    // Growing and turning count too.
    let (grown, _) = edited(
        deck.clone(),
        json!([{ "op": "set_position", "slide": 1, "shape": ids[1], "x": 200, "y": 200, "width": 80, "height": 80, "rotation": 90 }]),
    );
    assert!(near(ends(&grown, 2), [start[0], (280.0, 240.0)]));

    // Everything together, as an editor nudges a selection, in any order and many times.
    let mut deck = deck;
    let elbow = ends(&deck, 3);
    for _ in 0..20 {
        let moves: Vec<Value> = [3, 0, 2, 1]
            .into_iter()
            .map(|i| {
                let r = boxed(&deck, 1, ids[i]).rect;
                json!({ "op": "set_position", "slide": 1, "shape": ids[i], "x": r.x + 1.0, "y": r.y })
            })
            .collect();
        deck.edit(&moves, &files()).unwrap();
    }
    let shift = |ends: [(f32, f32); 2]| ends.map(|(x, y)| (x + 20.0, y));
    assert!(near(ends(&deck, 2), shift(start)));
    assert!(near(ends(&deck, 3), shift(elbow)));
    assert_eq!(boxed(&deck, 1, ids[0]).rect.x, 70.0);
}

#[test]
fn a_file_may_allow_macros_and_have_none() {
    let mut deck = build(json!([{ "title": "T" }]));
    let error = deck.set_file_kind("Deck.pptm").unwrap_err();
    assert!(error.contains("no macros"), "{error}");
    let kind = "application/vnd.ms-powerpoint.presentation.macroEnabled.main+xml";
    let main = deck.main.clone();
    deck.package.set_content_type(&main, kind).unwrap();
    let mut deck = Deck::open(&deck.save().unwrap()).unwrap();
    deck.set_file_kind("Deck.PPTM").unwrap();
    assert_eq!(deck.package.content_type(&main).as_deref(), Some(kind));
    // Macros never go into a file whose name says there are none.
    deck.package
        .put_bytes("ppt/vbaProject.bin", b"code".to_vec());
    let error = deck.set_file_kind("Deck.pptx").unwrap_err();
    assert!(error.contains("has macros"), "{error}");
}

#[test]
fn footers_are_not_titles() {
    let shape = |kind: &str, text: &str| {
        let ph = if kind.is_empty() {
            String::new()
        } else {
            format!(r#"<p:ph type="{kind}"/>"#)
        };
        format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="x"/><p:cNvSpPr/><p:nvPr>{ph}</p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>{text}</a:t></a:r></a:p></p:txBody></p:sp>"#
        )
    };
    let slide = |shapes: &str| {
        let xml = format!(
            r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree>{shapes}</p:spTree></p:cSld></p:sld>"#
        );
        crate::slides::xml::XmlDoc::parse(&xml).unwrap()
    };
    let footers = shape("sldNum", "‹#›") + &shape("ftr", "Acme");
    let doc = slide(&(footers.clone() + &shape("", "Costs")));
    assert_eq!(deck::slide_title(&doc).as_deref(), Some("Costs"));
    assert_eq!(deck::slide_text(&doc), ["Acme", "Costs"]);
    assert_eq!(deck::slide_title(&slide(&footers)), None);
    let titled = slide(&(shape("", "Costs") + &shape("title", "Plan")));
    assert_eq!(deck::slide_title(&titled).as_deref(), Some("Plan"));
}
