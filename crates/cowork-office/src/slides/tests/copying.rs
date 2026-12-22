//! Copying shapes and slides, and arranging shapes.

use super::*;
use crate::slides::xml::{Element, snippet};

fn themed(theme: &str, slides: Value) -> Deck {
    let spec = json!({ "title": "Other", "theme": theme, "slides": slides });
    let deck = create(spec.as_object().unwrap(), &files()).unwrap().0;
    Deck::open(&deck.save().unwrap()).unwrap()
}

fn part(deck: &Deck, position: usize) -> String {
    deck.slides().unwrap()[position - 1].part.clone()
}

fn id_of(deck: &Deck, position: usize) -> String {
    deck.slides().unwrap()[position - 1].id.clone()
}

fn count(deck: &Deck, what: &str) -> usize {
    let names = deck.package.part_names();
    names.iter().filter(|n| n.contains(what)).count()
}

fn copy(deck: &Deck, position: usize, ids: &[&str]) -> Clip {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    Clip::shapes(deck, &id_of(deck, position), &ids).unwrap()
}

/// Pastes, then goes through a file as a save and a later open would.
fn pasted(mut deck: Deck, clip: &Clip, position: usize) -> (Deck, Vec<String>) {
    let slide = id_of(&deck, position);
    let ids = deck.paste(clip, &slide).unwrap();
    let deck = Deck::open(&deck.save().unwrap()).unwrap();
    assert_sound(&deck);
    (deck, ids)
}

fn xml_of(deck: &Deck, position: usize) -> String {
    deck.package.xml(&part(deck, position)).unwrap().to_xml()
}

fn place(deck: &Deck, position: usize, id: &str) -> [f32; 4] {
    let r = boxed(deck, position, id).rect;
    [r.x, r.y, r.w, r.h].map(|v| (v * 10.0).round() / 10.0)
}

/// Three boxes of different sizes, a picture with a link, and a line between the first two.
fn furnished() -> (Deck, Vec<String>) {
    let deck = themed(
        "slate",
        json!([{ "layout": "blank" }, { "layout": "blank" }]),
    );
    let (deck, done) = edited(
        deck,
        json!([
            { "op": "add_shape", "slide": 1, "x": 100, "y": 100, "width": 60, "height": 40, "text": "One", "fill": "accent1", "ref": "a" },
            { "op": "add_shape", "slide": 1, "x": 300, "y": 160, "width": 100, "height": 20, "text": "Two", "ref": "b" },
            { "op": "add_shape", "slide": 1, "x": 200, "y": 300, "width": 30, "height": 80, "text": "Three" },
            { "op": "add_picture", "slide": 1, "path": "photo.png", "x": 500, "y": 300, "width": 80, "alt_text": "A photo" },
            { "op": "add_line", "slide": 1, "from_shape": "a", "to_shape": "b" },
        ]),
    );
    let ids = done
        .iter()
        .map(|d| d["shape"].as_str().unwrap().to_owned())
        .collect();
    (deck, ids)
}

#[test]
fn shapes_bring_what_they_need_into_another_deck() {
    let source = themed(
        "slate",
        json!([
            { "layout": "chart", "title": "Trend", "chart": { "type": "line", "categories": ["a", "b"], "series": [{ "name": "S", "values": [1, 2.5] }] } },
            { "layout": "table", "title": "Costs", "table": [["Item", "Cost"], ["Rent", 10]] },
        ]),
    );
    let (source, done) = edited(
        source,
        json!([
            { "op": "add_picture", "slide": 1, "path": "photo.png", "x": 10, "y": 10, "width": 50 },
            { "op": "add_text_box", "slide": 1, "x": 10, "y": 60, "width": 200, "text": [{ "runs": [{ "text": "site", "link": "https://example.com/" }] }] },
        ]),
    );
    let picture = done[0]["shape"].as_str().unwrap();
    let words = done[1]["shape"].as_str().unwrap();
    let before = source.save().unwrap();
    let target = themed("midnight", json!([{ "layout": "blank" }]));

    let clip = copy(&source, 1, &["4", picture, words]);
    assert_eq!(clip.text(), "site");
    let (target, new) = pasted(target, &clip, 1);
    assert_eq!(new.len(), 3);
    let read = slide(&target, 1);
    let chart = shape(&read, &new[0]);
    assert_eq!(chart["data"], json!([["", "S"], ["a", "1"], ["b", "2.5"]]));
    assert_eq!(shape(&read, &new[1])["type"], "picture");
    let links = target.package.rels(&part(&target, 1));
    assert!(
        links
            .iter()
            .any(|r| r.external && r.target == "https://example.com/")
    );
    assert!(xml_of(&target, 1).contains("hlinkClick"));
    assert_eq!(count(&target, "embeddings/"), 1);
    for (old, new) in ["4", picture, words].iter().zip(&new) {
        assert_eq!(place(&source, 1, old), place(&target, 1, new));
    }

    // The chart is a chart of its own, and the picture is stored once.
    let (target, more) = pasted(target, &clip, 1);
    assert_eq!(count(&target, "embeddings/"), 2);
    assert_eq!(count(&target, "ppt/media/"), 1);
    let (target, _) = edited(
        target,
        json!([{ "op": "set_chart_data", "slide": 1, "shape": more[0], "series": [{ "name": "S", "values": [7, 8] }] }]),
    );
    assert_eq!(
        shape(&slide(&target, 1), &new[0])["data"][1],
        json!(["a", "1"])
    );

    // A table brings the style it names.
    let (target, table) = pasted(target, &copy(&source, 2, &["4"]), 1);
    let styles = target.package.xml("ppt/tableStyles.xml").unwrap().to_xml();
    assert!(styles.contains("styleName=\"Minimal\""), "{styles}");
    assert_eq!(
        shape(&slide(&target, 1), &table[0])["rows"][1],
        json!(["Rent", "10"])
    );
    assert_eq!(source.save().unwrap(), before);
}

#[test]
fn copies_step_aside_only_where_they_would_cover_the_original() {
    let (deck, ids) = furnished();
    let clip = copy(&deck, 1, &[&ids[0], &ids[1]]);
    let (deck, first) = pasted(deck, &clip, 1);
    assert_eq!(place(&deck, 1, &first[0]), [112.0, 112.0, 60.0, 40.0]);
    assert_eq!(place(&deck, 1, &first[1]), [312.0, 172.0, 100.0, 20.0]);
    let (deck, second) = pasted(deck, &clip, 1);
    assert_eq!(place(&deck, 1, &second[0]), [124.0, 124.0, 60.0, 40.0]);
    // On another slide they stay where they were.
    let (deck, there) = pasted(deck, &clip, 2);
    assert_eq!(place(&deck, 2, &there[0]), [100.0, 100.0, 60.0, 40.0]);
    // So do shapes that were cut.
    let all = json!([ids[0], ids[1], first[0], first[1], second[0], second[1]]);
    let (deck, _) = edited(
        deck,
        json!([{ "op": "delete_shape", "slide": 1, "shapes": all }]),
    );
    let (deck, back) = pasted(deck, &clip, 1);
    assert_eq!(place(&deck, 1, &back[1]), [300.0, 160.0, 100.0, 20.0]);
}

#[test]
fn copied_lines_connect_the_copies() {
    let (deck, ids) = furnished();
    let (deck, new) = pasted(
        deck.clone(),
        &copy(&deck, 1, &[&ids[4], &ids[0], &ids[1]]),
        2,
    );
    // From back to front, whatever order they were chosen in.
    let line = snippet(&xml_of(&deck, 2)).unwrap();
    let line = line.find("cNvCxnSpPr").unwrap().clone();
    assert_eq!(
        line.child("stCxn").unwrap().attr("id"),
        Some(new[0].as_str())
    );
    assert_eq!(
        line.child("endCxn").unwrap().attr("id"),
        Some(new[1].as_str())
    );
    // Without its shapes a line is loose.
    let (deck, _) = pasted(deck.clone(), &copy(&deck, 1, &[&ids[4]]), 2);
    assert_eq!(xml_of(&deck, 2).matches("<a:stCxn").count(), 1);
}

#[test]
fn a_title_stays_a_title_where_there_is_room_for_one() {
    let deck = themed(
        "slate",
        json!([{ "title": "First", "body": "b" }, { "title": "Second", "body": "c" }, { "layout": "blank" }]),
    );
    let clip = copy(&deck, 1, &["2"]);
    let (with_title, new) = pasted(deck.clone(), &clip, 2);
    assert!(boxed(&with_title, 2, &new[0]).placeholder.is_none());
    assert_eq!(titles(&with_title)[1], "Second");
    let look = |deck: &Deck, position, id: &str| {
        let of = WordsOf {
            shape: id.into(),
            cell: None,
            hide: false,
        };
        let words = words(deck, position, &of);
        format!("{:?}", words.look_at(0..5))
    };
    assert_eq!(look(&deck, 1, "2"), look(&with_title, 2, &new[0]));

    // An empty title is filled, and a missing one comes back.
    let (empty, _) = edited(
        deck,
        json!([{ "op": "add_slide", "layout": "Title Only", "position": 4 }]),
    );
    let (filled, new) = pasted(empty, &clip, 4);
    assert_eq!(titles(&filled)[3], "First");
    let own = filled
        .draw(&part(&filled, 4), 1, DrawOptions::default())
        .unwrap()
        .shapes;
    let is_title = |s: &&ShapeBox| s.placeholder.as_ref().is_some_and(|p| p.is_title());
    assert_eq!(own.iter().filter(is_title).count(), 1);
    assert!(boxed(&filled, 4, &new[0]).placeholder.unwrap().is_title());
}

#[test]
fn links_to_slides_survive_only_within_a_deck() {
    let deck = themed(
        "slate",
        json!([{ "layout": "blank" }, { "layout": "blank" }]),
    );
    let (deck, done) = edited(
        deck,
        json!([{ "op": "add_text_box", "slide": 1, "x": 10, "y": 60, "width": 200, "text": [{ "runs": [{ "text": "next", "link": "slide:2" }] }] }]),
    );
    let clip = copy(&deck, 1, &[done[0]["shape"].as_str().unwrap()]);
    let (own, _) = pasted(deck.clone(), &clip, 2);
    assert!(xml_of(&own, 2).contains("hlinkClick"));
    let (other, _) = pasted(themed("midnight", json!([{ "layout": "blank" }])), &clip, 1);
    assert!(!xml_of(&other, 1).contains("hlinkClick"));

    // Slides copied together go on to link to each other.
    let clip = Clip::slides(&deck, &[id_of(&deck, 1), id_of(&deck, 2)]).unwrap();
    let (other, _) = pasted(themed("midnight", json!([{ "layout": "blank" }])), &clip, 1);
    let target = other.package.related(&part(&other, 2), "slide").unwrap();
    assert_eq!(target, part(&other, 3));
}

#[test]
fn smart_art_brings_its_finished_drawing() {
    let mut deck = themed("slate", json!([{ "layout": "blank" }]));
    let owner = part(&deck, 1);
    let kind = "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml";
    for name in ["drawing1", "data1", "layout1"] {
        let source = match name {
            "data1" => {
                r#"<dgm:dataModel xmlns:dgm="urn:d"><dgm:extLst><a:ext xmlns:a="urn:a" uri="u"><dsp:dataModelExt xmlns:dsp="urn:s" relId="rId77"/></a:ext></dgm:extLst></dgm:dataModel>"#
            }
            _ => r#"<dgm:x xmlns:dgm="urn:d"/>"#,
        };
        deck.package.put_xml(
            &format!("ppt/diagrams/{name}.xml"),
            xml::XmlDoc::parse(source).unwrap(),
        );
        deck.package
            .set_content_type(&format!("ppt/diagrams/{name}.xml"), kind)
            .unwrap();
    }
    let drawing = package::Rel {
        id: "rId77".into(),
        kind: "http://schemas.microsoft.com/office/2007/relationships/diagramDrawing".into(),
        target: String::new(),
        external: false,
    };
    deck.package
        .relate_as(&owner, &drawing, "ppt/diagrams/drawing1.xml")
        .unwrap();
    let data = deck
        .package
        .relate(&owner, "diagramData", "ppt/diagrams/data1.xml")
        .unwrap();
    let layout = deck
        .package
        .relate(&owner, "diagramLayout", "ppt/diagrams/layout1.xml")
        .unwrap();
    draw_in(
        &mut deck,
        1,
        &format!(
            r#"<p:graphicFrame><p:nvGraphicFramePr><p:cNvPr id="9" name="Art"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr><p:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="1270000"/></p:xfrm><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/diagram"><dgm:relIds xmlns:dgm="urn:d" r:dm="{data}" r:lo="{layout}"/></a:graphicData></a:graphic></p:graphicFrame>"#
        ),
    );
    let (target, _) = pasted(
        themed("midnight", json!([{ "layout": "blank" }])),
        &copy(&deck, 1, &["9"]),
        1,
    );
    let slide = part(&target, 1);
    let data = target.package.related(&slide, "diagramData").unwrap();
    let doc = target.package.xml(&data).unwrap();
    let link = doc
        .root
        .find("dataModelExt")
        .unwrap()
        .attr("relId")
        .unwrap();
    let drawing = target.package.rel(&slide, link).unwrap();
    assert!(drawing.is("diagramDrawing"));
    assert!(target.package.has(&drawing.target));
}

#[test]
fn copies_keep_what_is_unknown_and_its_names() {
    let mut deck = unusual();
    let owner = part(&deck, 1);
    let root = &mut deck.package.edit(&owner).unwrap().root;
    root.set("xmlns:q", "urn:source");
    draw_in(
        &mut deck,
        1,
        &growing("70", "Hi").replace("<p:nvPr/>", r#"<p:nvPr><q:mark q:is="1"/></p:nvPr>"#),
    );
    let mut target = themed("midnight", json!([{ "layout": "blank" }]));
    let owner = part(&target, 1);
    let root = &mut target.package.edit(&owner).unwrap().root;
    root.set("xmlns:q", "urn:other");
    let (target, new) = pasted(target, &copy(&deck, 1, &["70", "21#2", "20"]), 1);
    let source = xml_of(&target, 1);
    assert!(
        source.contains(r#"<p:sp xmlns:q="urn:source">"#),
        "{source}"
    );
    assert!(source.contains(r#"<q:mark q:is="1"/>"#), "{source}");
    // Both versions of a shape have its new number, which nothing else has.
    let choice = source.split("<mc:Choice").nth(1).unwrap();
    let mut numbers = choice
        .split("cNvPr id=\"")
        .skip(1)
        .map(|t| t.split('"').next().unwrap());
    let number = numbers.next().unwrap();
    assert_eq!(numbers.next(), Some(number));
    assert!(new.contains(&number.to_owned()));
    assert_eq!(source.matches(&format!("cNvPr id=\"{number}\"")).count(), 2);
}

#[test]
fn a_shape_copied_out_of_a_group_looks_the_same() {
    let mut deck = themed("slate", json!([{ "layout": "blank" }]));
    let inner = growing("50", "Hi").replace(
        r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>"#,
        r#"<a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:grpFill/></p:spPr>"#,
    );
    let group = turned(&inner).replace(
        "</a:xfrm></p:grpSpPr>",
        r#"</a:xfrm><a:solidFill><a:srgbClr val="AA0000"/></a:solidFill></p:grpSpPr>"#,
    );
    draw_in(&mut deck, 1, &group);
    let old = boxed(&deck, 1, "50");
    let (copied, new) = pasted(deck.clone(), &copy(&deck, 1, &["50"]), 1);
    let new = boxed(&copied, 1, &new[0]);
    assert_eq!(
        (new.rotation, new.flip, new.fill),
        (old.rotation, old.flip, old.fill)
    );
    assert!(new.fill.is_some());

    // The same when the group is taken apart.
    let (free, done) = edited(
        deck,
        json!([{ "op": "ungroup_shapes", "slide": 1, "shape": "40" }]),
    );
    assert_eq!(done[0]["shapes"], json!(["50"]));
    let new = boxed(&free, 1, "50");
    assert_eq!(new.parent, None);
    assert_eq!(
        (new.rotation, new.flip, new.fill),
        (old.rotation, old.flip, old.fill)
    );
    let near = |a: f32, b: f32| (a - b).abs() < 0.1;
    assert!(near(new.rect.x, old.rect.x) && near(new.rect.y, old.rect.y));
    assert_sound(&free);
}

#[test]
fn slides_fit_the_layouts_of_their_new_deck() {
    let source = themed(
        "slate",
        json!([
            { "title": "Points", "body": ["One", "Two"], "notes": "Say hello" },
            { "layout": "picture", "title": "Site", "picture": "photo.png" },
        ]),
    );
    let (mut source, _) = edited(source, json!([{ "op": "set_slide_size", "size": "4:3" }]));
    // The second slide's layout has another name and no type there.
    let layout = source.layout_of(&part(&source, 2)).unwrap();
    let root = &mut source.package.edit(&layout).unwrap().root;
    root.unset("type");
    root.child_mut("cSld").unwrap().set("name", "Postcard");
    let target = themed(
        "midnight",
        json!([{ "title": "Here" }, { "title": "Last" }]),
    );
    let layouts = target.layouts().len();
    let clip = Clip::slides(&source, &[id_of(&source, 2), id_of(&source, 1)]).unwrap();
    assert!(clip.text().starts_with("Points\nOne\nTwo"));
    assert!(clip.text().contains("\n\nSite"));
    let (target, new) = pasted(target, &clip, 1);
    assert_eq!(titles(&target), ["Here", "Points", "Site", "Last"]);
    assert_eq!(new, [id_of(&target, 2), id_of(&target, 3)]);
    assert_eq!(slide(&target, 2)["notes"], "Say hello");

    // The first uses the layout with the same name, and the other brought its own along.
    assert_eq!(target.layouts().len(), layouts + 1);
    assert_eq!(target.layouts().last().unwrap().1, "Postcard");
    assert_eq!(
        target.layout_of(&part(&target, 2)),
        target.layout_of(&part(&target, 1))
    );
    let brought = target.layout_of(&part(&target, 3)).unwrap();
    let master = target.package.related(&brought, "slideMaster").unwrap();
    assert_eq!(count(&target, "slideMasters/slideMaster"), 1);
    let mut ids = Vec::new();
    for part in [&master, &target.main] {
        target
            .package
            .xml(part)
            .unwrap()
            .root
            .walk(&mut |e: &Element| {
                if matches!(e.local(), "sldLayoutId" | "sldMasterId") {
                    ids.push(e.attr("id").unwrap().to_owned());
                }
            });
    }
    let total = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), total);

    // Copied for a page of another shape, everything is still on it.
    let (w, _) = target.size();
    assert_eq!(w, 960.0);
    assert_eq!(target.issues(None).unwrap(), Vec::<Value>::new());

    // The same layout is not brought twice.
    let (target, _) = pasted(target, &clip, 1);
    assert_eq!(target.layouts().len(), layouts + 1);
}

#[test]
fn content_without_a_place_in_the_layout_stays() {
    let source = themed(
        "slate",
        json!([{ "layout": "two_columns", "title": "Both", "left": ["left words"], "right": ["right words"] }]),
    );
    let mut target = themed("midnight", json!([{ "title": "Here" }]));
    // This deck's layout of the same name has one column only.
    let layout = source.layout_of(&part(&source, 1)).unwrap();
    let name = &source
        .layouts()
        .into_iter()
        .find(|(p, _)| *p == layout)
        .unwrap()
        .1;
    let own = target
        .layouts()
        .into_iter()
        .find(|(_, n)| n == name)
        .unwrap()
        .0;
    let root = &mut target.package.edit(&own).unwrap().root;
    let tree = root.path_mut(&["cSld", "spTree"]).unwrap();
    let last = tree
        .children
        .iter()
        .rposition(|n| match n {
            xml::Node::Element(e) => e.to_xml().contains("idx=\"2\""),
            _ => false,
        })
        .unwrap();
    tree.children.remove(last);
    let clip = Clip::slides(&source, &[id_of(&source, 1)]).unwrap();
    let (target, _) = pasted(target, &clip, 1);
    let read = slide(&target, 2).to_string();
    assert!(
        read.contains("left words") && read.contains("right words"),
        "{read}"
    );
    let part = part(&target, 2);
    let shapes = target
        .draw(&part, 1, DrawOptions::default())
        .unwrap()
        .shapes;
    let loose: Vec<_> = shapes.iter().filter(|s| s.placeholder.is_none()).collect();
    assert_eq!(loose.len(), 1);
    let old = source
        .draw(&self::part(&source, 1), 1, DrawOptions::default())
        .unwrap()
        .shapes;
    assert!(old.iter().any(|s| s.rect == loose[0].rect));
}

#[test]
fn operations_copy_from_another_file() {
    let source = themed(
        "slate",
        json!([{ "title": "Theirs", "body": "b" }, { "layout": "picture", "title": "Site", "picture": "photo.png" }]),
    );
    let operations = json!([
        { "op": "copy_slides", "from_file": "other.pptx", "slide": 2, "position": 1, "ref": "site" },
        { "op": "set_text", "slide": "site", "shape": "2", "text": "Our site" },
        { "op": "copy_shapes", "from_file": "other.pptx", "slide": 2, "shapes": ["5"], "to_slide": 2, "x": 5, "y": 6, "ref": "photo" },
        { "op": "set_alt_text", "shape": "photo", "text": "Seen before" },
        { "op": "copy_slides", "slides": [1, 2] },
    ]);
    assert_eq!(file_paths(&operations), ["other.pptx"]);
    let mut files = files();
    files.insert("other.pptx".into(), source.save().unwrap());
    files.insert(
        "old.pptx".into(),
        vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1],
    );
    let mut deck = themed("midnight", json!([{ "title": "Ours", "body": "b" }]));
    let done = deck.edit(operations.as_array().unwrap(), &files).unwrap();
    assert_sound(&deck);
    assert_eq!(titles(&deck), ["Our site", "Ours", "Our site", "Ours"]);
    assert_eq!(done[0]["slides"][0]["position"], 1);
    assert_eq!(done[2]["shapes"][0]["copy_of"], "5");
    assert_eq!(
        (&done[2]["shapes"][0]["x"], &done[2]["shapes"][0]["y"]),
        (&json!(5.0), &json!(6.0))
    );
    assert_eq!(count(&deck, "ppt/media/"), 1);
    for (operation, wanted) in [
        (
            json!({ "op": "copy_slides", "from_file": "gone.pptx", "all": true }),
            "was not found",
        ),
        (
            json!({ "op": "copy_slides", "from_file": "old.pptx", "all": true }),
            "Cannot copy from 'old.pptx'",
        ),
        (
            json!({ "op": "copy_shapes", "from_file": "other.pptx", "slide": 1, "shape": "2" }),
            "'to_slide' is required",
        ),
        (
            json!({ "op": "copy_shapes", "from_file": "other.pptx", "slide": 1, "shape": "99", "to_slide": 1 }),
            "Its shapes are: 2, 3",
        ),
        (
            json!({ "op": "copy_shapes", "slide": 2, "shapes": ["2", "3"], "ref": "both" }),
            "can name one copy",
        ),
    ] {
        let error = deck.edit(&[operation], &files).unwrap_err();
        assert!(error.contains(wanted), "{error}");
    }
}

#[test]
fn decks_of_two_kinds_do_not_mix() {
    let mut deck = themed("midnight", json!([{ "title": "Ours", "body": "b" }]));
    let mut strict = themed("slate", json!([{ "title": "Theirs", "body": "b" }]));
    let rels = strict.package.edit("_rels/.rels").unwrap();
    rels.root.walk_mut(&mut |e| {
        if let Some(kind) = e.attr("Type").map(str::to_owned) {
            let base = "http://purl.oclc.org/ooxml/officeDocument/relationships/";
            e.set("Type", kind.replace(package::REL_BASE, base));
        }
    });
    let slide = id_of(&deck, 1);
    let clip = Clip::slides(&strict, &[id_of(&strict, 1)]).unwrap();
    let error = deck.paste(&clip, &slide).unwrap_err();
    assert!(error.contains("Strict Open XML"), "{error}");
}

#[test]
fn shapes_line_up_and_spread_out() {
    let (deck, ids) = furnished();
    let three = json!([ids[0], ids[1], ids[2]]);
    let at = |deck: &Deck| [0, 1, 2].map(|i| place(deck, 1, &ids[i]));
    let align = |to: &str, on: Value| {
        let mut operation = json!({ "op": "align_shapes", "slide": 1, "shapes": three, "to": to });
        if !on.is_null() {
            operation["relative_to"] = on;
        }
        at(&edited(deck.clone(), json!([operation])).0)
    };
    assert_eq!(align("left", Value::Null).map(|r| r[0]), [100.0; 3]);
    assert_eq!(
        align("right", Value::Null).map(|r| r[0]),
        [340.0, 300.0, 370.0]
    );
    assert_eq!(
        align("center", Value::Null).map(|r| r[0] + r[2] / 2.0),
        [250.0; 3]
    );
    assert_eq!(
        align("middle", Value::Null).map(|r| r[1] + r[3] / 2.0),
        [240.0; 3]
    );
    assert_eq!(
        align("bottom", json!("slide")).map(|r| r[1] + r[3]),
        [540.0; 3]
    );
    let spread = |direction: &str, on: &str| {
        let operation = json!({ "op": "distribute_shapes", "slide": 1, "shapes": three, "direction": direction, "relative_to": on });
        at(&edited(deck.clone(), json!([operation])).0)
    };
    // 300 wide with 190 filled leaves two gaps of 55.
    assert_eq!(
        spread("horizontal", "selection").map(|r| r[0]),
        [100.0, 300.0, 215.0]
    );
    assert_eq!(
        spread("vertical", "slide").map(|r| r[1]),
        [100.0, 240.0, 360.0]
    );

    // A turned shape is lined up by what is seen of it, and lines go along.
    let (turned, _) = edited(
        deck.clone(),
        json!([
            { "op": "set_position", "slide": 1, "shape": ids[1], "rotation": 90 },
            { "op": "align_shapes", "slide": 1, "shapes": [ids[0], ids[1]], "to": "left" },
        ]),
    );
    assert_eq!(boxed(&turned, 1, &ids[1]).bounds().x.round(), 100.0);
    let end = boxed(&turned, 1, &ids[4]).ends()[1];
    let there = boxed(&turned, 1, &ids[1]).bounds();
    assert!(there.x - 0.1 <= end.0 && end.0 <= there.x + there.w + 0.1);

    let mut deck = deck;
    let error = fails(
        &mut deck,
        json!([{ "op": "distribute_shapes", "slide": 1, "shapes": [ids[0], ids[1]], "direction": "horizontal" }]),
    );
    assert!(error.contains("at least three"), "{error}");
    // One shape alone is lined up with the slide.
    let (deck, _) = edited(
        deck,
        json!([{ "op": "align_shapes", "slide": 1, "shape": ids[0], "to": "center" }]),
    );
    assert_eq!(place(&deck, 1, &ids[0])[0], 450.0);
}

#[test]
fn groups_can_be_made_and_taken_apart() {
    let (deck, ids) = furnished();
    let look = |deck: &Deck| {
        let shapes = deck
            .draw(&part(deck, 1), 1, DrawOptions::default())
            .unwrap()
            .shapes;
        let of = |id: &String| {
            let s = shapes.iter().find(|s| s.id == *id).unwrap();
            let r = s.rect;
            (
                [r.x, r.y, r.w, r.h, s.rotation].map(|v| (v * 10.0).round()),
                s.flip,
            )
        };
        ids.iter().map(of).collect::<Vec<_>>()
    };
    let before = look(&deck);
    let (grouped, done) = edited(
        deck.clone(),
        json!([{ "op": "group_shapes", "slide": 1, "shapes": [ids[2], ids[0]], "name": "Pair", "ref": "pair" }]),
    );
    let id = done[0]["shape"].as_str().unwrap();
    assert_eq!(done[0]["grouped"], json!([ids[0], ids[2]]));
    assert_eq!(look(&grouped), before);
    assert_eq!(place(&grouped, 1, id), [100.0, 100.0, 130.0, 280.0]);
    assert_eq!(boxed(&grouped, 1, &ids[0]).parent.as_deref(), Some(id));
    // It takes the place of its front shape, so it is above the second one and below the picture.
    let order: Vec<String> = edit::shape_paths(&grouped.package.xml(&part(&grouped, 1)).unwrap())
        .into_iter()
        .map(|(id, _)| id)
        .skip(1)
        .collect();
    assert_eq!(order, [&ids[1], id, &ids[0], &ids[2], &ids[3], &ids[4]]);

    // Turned, mirrored, and stretched, then taken apart, everything stays where it was drawn.
    let (moved, _) = edited(
        grouped,
        json!([{ "op": "set_position", "slide": 1, "shape": id, "x": 200, "width": 260, "height": 560, "rotation": 30, "flip_horizontal": true }]),
    );
    let (free, done) = edited(
        moved.clone(),
        json!([{ "op": "ungroup_shapes", "slide": 1, "shape": id }]),
    );
    assert_eq!(done[0]["shapes"], json!([ids[0], ids[2]]));
    assert_eq!(look(&free), look(&moved));
    assert!(!xml_of(&free, 1).contains("grpSp>"));
    assert_sound(&free);

    let mut deck = deck;
    let error = fails(
        &mut deck,
        json!([{ "op": "group_shapes", "slide": 1, "shapes": [ids[0]] }]),
    );
    assert!(error.contains("at least two"), "{error}");
    let error = fails(
        &mut deck,
        json!([{ "op": "ungroup_shapes", "slide": 1, "shape": ids[0] }]),
    );
    assert!(error.contains("not a group"), "{error}");
    let mut deck = themed("slate", json!([{ "title": "T", "body": "b" }]));
    let error = fails(
        &mut deck,
        json!([{ "op": "group_shapes", "slide": 1, "shapes": ["2", "3"] }]),
    );
    assert!(error.contains("placeholder"), "{error}");
}

#[test]
fn several_shapes_change_their_order_together() {
    let (deck, ids) = furnished();
    let order = |to: &str, chosen: [usize; 2]| {
        let shapes = chosen.map(|i| &ids[i]);
        let (deck, _) = edited(
            deck.clone(),
            json!([{ "op": "order_shape", "slide": 1, "shapes": shapes, "to": to }]),
        );
        let doc = deck.package.xml(&part(&deck, 1)).unwrap();
        let now: Vec<usize> = edit::shape_paths(&doc)
            .iter()
            .filter_map(|(id, _)| ids.iter().position(|own| own == id))
            .collect();
        now
    };
    assert_eq!(order("front", [2, 0]), [1, 3, 4, 0, 2]);
    assert_eq!(order("back", [2, 4]), [2, 4, 0, 1, 3]);
    assert_eq!(order("forward", [0, 1]), [2, 0, 1, 3, 4]);
    assert_eq!(order("forward", [3, 4]), [0, 1, 2, 3, 4]);
    assert_eq!(order("backward", [0, 1]), [0, 1, 2, 3, 4]);
    assert_eq!(order("backward", [2, 3]), [0, 2, 3, 1, 4]);
}
