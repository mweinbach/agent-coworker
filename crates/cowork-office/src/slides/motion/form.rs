//! The timing of a slide in two forms. PowerPoint writes one with what only newer programs know, and
//! beside it a plain one for all others. Edits change the first and make the second again.

use std::collections::{BTreeSet, HashSet};

use crate::slides::xml::{Element, Node};

const MC: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
pub(super) const P14: &str = "http://schemas.microsoft.com/office/powerpoint/2010/main";
/// What every program knows.
const PLAIN: [&str; 5] = ["p", "a", "r", "mc", "xml"];

/// The timing of a slide, also inside of `mc:AlternateContent`, whose newest form comes first.
pub(crate) fn timing_of(slide: &Element) -> Option<&Element> {
    slide.elements().find_map(|e| match e.local() {
        "timing" => Some(e),
        "AlternateContent" => e.elements().find_map(|branch| branch.child("timing")),
        _ => None,
    })
}

/// The newest form, with the names that were declared around it.
fn newest(wrapper: &Element) -> Option<Element> {
    let branch = wrapper.elements().find(|b| b.child("timing").is_some())?;
    let mut timing = branch.child("timing")?.clone();
    for (name, value) in branch.attrs.iter().chain(&wrapper.attrs) {
        if name.starts_with("xmlns:") && timing.attr(name).is_none() {
            timing.set(name, value.clone());
        }
    }
    Some(timing)
}

/// Leaves only the newest form, to change it. [`close`] makes the plain one again.
pub(crate) fn open(slide: &mut Element) -> Option<&mut Element> {
    for n in &mut slide.children {
        if let Node::Element(e) = n
            && e.is("AlternateContent")
            && let Some(timing) = newest(e)
        {
            *n = Node::Element(timing);
        }
    }
    slide.child_mut("timing")
}

/// The prefix of a name, unless every program knows what it stands for.
fn new_prefix(name: &str) -> Option<&str> {
    let (prefix, _) = name.split_once(':')?;
    (prefix != "xmlns" && !PLAIN.contains(&prefix)).then_some(prefix)
}

/// The prefixes that a program has to know. Extensions may be skipped by those that do not.
fn needs(e: &Element, out: &mut BTreeSet<String>) {
    if e.is("extLst") {
        return;
    }
    let names = e.attrs.iter().map(|(name, _)| name).chain([&e.name]);
    out.extend(names.filter_map(|name| new_prefix(name)).map(str::to_owned));
    for child in e.elements() {
        needs(child, out);
    }
}

/// Takes out what only newer programs know: whole sequences that start at a bookmark, and settings
/// of single steps.
fn make_plain(timing: &mut Element) {
    fn has_new(e: &Element) -> bool {
        let mut found = false;
        e.walk(&mut |e| found |= new_prefix(&e.name).is_some());
        found
    }
    fn strip(e: &mut Element) {
        if e.is("extLst") {
            return;
        }
        e.attrs.retain(|(name, _)| new_prefix(name).is_none());
        let is_new_start = |c: &Element| {
            let starts = c.child("cTn").and_then(|node| node.child("stCondLst"));
            starts.is_some_and(has_new)
        };
        e.children.retain_mut(|n| {
            let Node::Element(c) = n else { return true };
            if new_prefix(&c.name).is_some() || is_new_start(c) {
                return false;
            }
            strip(c);
            true
        });
    }
    strip(timing);
    // The list of builds only names groups that are there.
    let mut groups = HashSet::new();
    timing.walk(&mut |e| {
        if let (Some(group), Some(target)) = (e.attr("grpId"), e.find("spTgt"))
            && e.is("cTn")
        {
            let shape = target.attr("spid").unwrap_or_default();
            groups.insert((shape.to_owned(), group.to_owned()));
        }
    });
    if let Some(list) = timing.child_mut("bldLst") {
        list.children.retain(|n| {
            let Node::Element(e) = n else { return true };
            let name = |name: &str| e.attr(name).unwrap_or_default().to_owned();
            !e.is("bldP") || groups.contains(&(name("spid"), name("grpId")))
        });
        if list.elements().next().is_none() {
            timing.remove("bldLst");
        }
    }
}

/// Puts the plain form beside the timing again, when it holds something that is not plain.
pub(crate) fn close(slide: &mut Element) {
    let mut wanted = BTreeSet::new();
    let Some(timing) = slide.child("timing") else {
        return;
    };
    needs(timing, &mut wanted);
    if wanted.is_empty() {
        return;
    }
    let mut plain = timing.clone();
    make_plain(&mut plain);
    let mut choice = Element::new("mc:Choice");
    for prefix in &wanted {
        let name = format!("xmlns:{prefix}");
        let known = (prefix == "p14").then_some(P14);
        // Names that the slide itself declares need no more.
        if let Some(space) = timing.attr(&name).or(known) {
            choice.set(&name, space);
        }
    }
    let names: Vec<&str> = wanted.iter().map(String::as_str).collect();
    choice.set("Requires", names.join(" "));
    choice.push(timing.clone());
    let mut out = Element::new("mc:AlternateContent").with(&[("xmlns:mc", MC)]);
    out.push(choice);
    let is_empty = plain
        .path(&["tnLst", "par", "cTn", "childTnLst"])
        .is_none_or(|list| list.elements().next().is_none());
    let fallback = out.push(Element::new("mc:Fallback"));
    if !is_empty {
        fallback.push(plain);
    }
    for n in &mut slide.children {
        if matches!(n, Node::Element(e) if e.is("timing")) {
            *n = Node::Element(out);
            return;
        }
    }
}
