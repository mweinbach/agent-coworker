//! What layouts and masters move on the slides made from them.

use super::*;
use crate::slides::deck::{Placeholder, non_visual, shape_tree};
use crate::slides::motion::{Part, Start, Timeline};
use crate::slides::xml::{XmlDoc, snippet};
use crate::slides::{Piece, Stage};

const APPEAR: &str = r#"<p:set><p:cBhvr><p:cTn dur="1" fill="hold"/><p:tgtEl><p:spTgt spid="ID">PART</p:spTgt></p:tgtEl><p:attrNameLst><p:attrName>style.visibility</p:attrName></p:attrNameLst></p:cBhvr><p:to><p:strVal val="visible"/></p:to></p:set>"#;

/// One effect in the main sequence: the shape, the paragraph of its text, and how it starts.
fn effect(id: &str, paragraph: Option<usize>, start: &str) -> String {
    let part = paragraph.map(|n| format!(r#"<p:txEl><p:pRg st="{n}" end="{n}"/></p:txEl>"#));
    let steps = APPEAR
        .replace("ID", id)
        .replace("PART", &part.unwrap_or_default());
    format!(
        r#"<p:par><p:cTn presetID="1" presetClass="entr" presetSubtype="0" fill="hold" nodeType="{start}"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{steps}</p:childTnLst></p:cTn></p:par>"#
    )
}

/// Gives a layout or master these clicks, each with its effects.
fn animate(deck: &mut Deck, part: &str, clicks: &[String], builds: &str) {
    let clicks: String = clicks
        .iter()
        .map(|own| {
            let begin = if own.contains("clickEffect") { "indefinite" } else { "0" };
            format!(
                r#"<p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="{begin}"/></p:stCondLst><p:childTnLst><p:par><p:cTn fill="hold"><p:stCondLst><p:cond delay="0"/></p:stCondLst><p:childTnLst>{own}</p:childTnLst></p:cTn></p:par></p:childTnLst></p:cTn></p:par>"#
            )
        })
        .collect();
    let timing = snippet(&format!(
        r#"<p:timing><p:tnLst><p:par><p:cTn id="1" dur="indefinite" restart="never" nodeType="tmRoot"><p:childTnLst><p:seq concurrent="1" nextAc="seek"><p:cTn id="2" dur="indefinite" nodeType="mainSeq"><p:childTnLst>{clicks}</p:childTnLst></p:cTn></p:seq></p:childTnLst></p:cTn></p:par></p:tnLst><p:bldLst>{builds}</p:bldLst></p:timing>"#
    ))
    .unwrap();
    let mut doc = XmlDoc::clone(&*deck.package.xml(part).unwrap());
    doc.root.push(timing);
    deck.package.put_xml(part, doc);
}

struct Names {
    slide: String,
    layout: String,
    master: String,
}

fn names(deck: &Deck) -> Names {
    let slide = deck.slides().unwrap()[0].part.clone();
    let chain = deck.chain(&slide).unwrap();
    Names {
        layout: chain.layout.as_ref().unwrap().0.clone(),
        master: chain.master.as_ref().unwrap().0.clone(),
        slide,
    }
}

/// The ids of the places in a layout or master: the title and the text.
fn places(deck: &Deck, part: &str) -> (String, String) {
    let doc = deck.package.xml(part).unwrap();
    let mut own = shape_tree(&doc).unwrap().elements().filter_map(|e| {
        let place = Placeholder::of(e)?;
        let id = non_visual(e)?.child("cNvPr")?.attr("id")?.to_owned();
        Some((place.is_title(), id))
    });
    let all: Vec<_> = own.by_ref().collect();
    let first = |is_title| all.iter().find(|(t, _)| *t == is_title).unwrap().1.clone();
    (first(true), first(false))
}

fn deck() -> Deck {
    build(
        json!([{ "layout": "content", "title": "Plan", "body": ["One", { "text": "More", "level": 2 }, "Two"] }]),
    )
}

fn staged(deck: &Deck) -> Stage {
    deck.stage(&names(deck).slide, 1, false).unwrap()
}

fn clicks(timeline: &Timeline) -> Vec<Vec<(&str, Part, Start)>> {
    let steps = timeline.steps.iter();
    steps
        .map(|s| {
            let own = s.effects.iter();
            own.map(|e| (e.shape.as_str(), e.part, e.start)).collect()
        })
        .collect()
}

#[test]
fn text_comes_in_as_the_layout_says_for_each_level() {
    let mut deck = deck();
    let own = names(&deck);
    let (title, body) = places(&deck, &own.layout);
    let steps = [
        effect(&title, None, "clickEffect"),
        effect(&body, Some(0), "clickEffect") + &effect(&body, Some(1), "withEffect"),
    ];
    let builds = format!(r#"<p:bldP spid="{body}" grpId="0" build="p"/>"#);
    animate(&mut deck, &own.layout, &steps, &builds);

    let stage = staged(&deck);
    assert_eq!(stage.own, Timeline::default());
    let seen = clicks(&stage.timeline);
    let parts: Vec<Vec<Part>> = seen
        .iter()
        .map(|s| s.iter().map(|e| e.1).collect())
        .collect();
    let paragraph = |n| Part::Paragraphs(n, n);
    // The paragraph below the first one comes with it. The last is a click of its own.
    assert_eq!(
        parts,
        [
            vec![Part::Whole],
            vec![paragraph(0), paragraph(1)],
            vec![paragraph(2)]
        ]
    );
    // They move the shapes of the slide, not those with the same numbers in the layout.
    let shapes: Vec<&str> = seen.iter().map(|s| s[0].0).collect();
    let is_there = |id: &&str| stage.shapes.iter().any(|s| s.id == **id);
    assert!(shapes.iter().all(|id| is_there(&id)), "{shapes:?}");

    // People and agents are told, but can't change it here.
    let told = deck.read_slide(0, ReadOptions::default()).unwrap();
    assert_eq!(told["animations_from_layout"].as_array().unwrap().len(), 2);
    assert!(told.get("animations").is_none(), "{told}");
}

#[test]
fn shapes_of_the_master_move_on_every_slide() {
    let mut deck = deck();
    let own = names(&deck);
    let shape = snippet(r#"<p:sp><p:nvSpPr><p:cNvPr id="900" name="Band"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="900000" cy="900000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></p:spPr></p:sp>"#).unwrap();
    let mut doc = XmlDoc::clone(&*deck.package.xml(&own.master).unwrap());
    let tree = doc
        .root
        .child_mut("cSld")
        .unwrap()
        .child_mut("spTree")
        .unwrap();
    tree.push(shape);
    deck.package.put_xml(&own.master, doc);
    let steps = [
        effect("900", None, "afterEffect"),
        effect("901", None, "clickEffect"),
    ];
    animate(&mut deck, &own.master, &steps, "");

    let stage = staged(&deck);
    // The other shape is not there, so nothing waits for a click.
    let seen = clicks(&stage.timeline);
    assert_eq!(seen, [vec![("master:900", Part::Whole, Start::After)]]);
    assert!(stage.timeline.starts_itself);
    let actors = stage.pieces.iter().filter_map(|p| match p {
        Piece::Moves(actor) => Some(actor.shape.id.as_str()),
        Piece::Still(_) => None,
    });
    assert_eq!(actors.collect::<Vec<_>>(), ["master:900"]);

    // What the slide does itself comes later, and what starts by itself follows at once.
    let (title, _) = places(&deck, &own.slide);
    let (deck, _) = edited(
        deck,
        json!([{ "op": "add_animation", "slide": 1, "shape": title, "effect": "fade", "start": "after_previous" }]),
    );
    let seen = staged(&deck);
    let seen = clicks(&seen.timeline).concat();
    let shapes: Vec<&str> = seen.iter().map(|e| e.0).collect();
    assert_eq!(shapes, ["master:900", title.as_str()]);

    // A slide that hides what is behind it does not wait for it either.
    let mut deck = deck;
    let mut doc = XmlDoc::clone(&*deck.package.xml(&own.slide).unwrap());
    doc.root.set("showMasterSp", "0");
    deck.package.put_xml(&own.slide, doc);
    assert_eq!(staged(&deck).timeline, staged(&deck).own);
}
