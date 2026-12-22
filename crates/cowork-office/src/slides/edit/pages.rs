//! Slides: adding, copying, deleting, ordering, layouts, notes, backgrounds, and transitions.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::words::{read_text, write_text};
use super::{Args, Editor, Named, element_at};
use crate::pptx::MAX_PPTX_SLIDES;
use crate::slides::deck::{Placeholder, SlideRef, non_visual, shape_tree};
use crate::slides::package::Package;
use crate::slides::xml::{Element, Node, XmlDoc, escape, snippet};

pub(super) const SLIDE_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.slide+xml";
pub(super) const NOTES_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesSlide+xml";
const NOTES_MASTER_TYPE: &str =
    "application/vnd.openxmlformats-officedocument.presentationml.notesMaster+xml";
pub const THEME_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";

pub const XMLNS: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main""#;
/// What every shape list starts with.
pub const TREE_HEAD: &str = r#"<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/><a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>"#;

const TRANSITIONS: [&str; 9] = [
    "none", "fade", "push", "wipe", "split", "cut", "cover", "dissolve", "zoom",
];

/// Adds a part from XML text.
pub fn part_with(
    package: &mut Package,
    part: &str,
    kind: &str,
    source: &str,
) -> Result<(), String> {
    package.put_xml(part, XmlDoc::parse(source)?);
    package.set_content_type(part, kind)
}

pub(super) fn is_footer(kind: &str) -> bool {
    matches!(kind, "dt" | "ftr" | "sldNum" | "hdr")
}

/// An empty placeholder that takes its place and look from the layout.
fn placeholder_shape(source: &Element, id: u32) -> Result<Element, String> {
    let ph = non_visual(source)
        .and_then(|n| n.path(&["nvPr", "ph"]))
        .ok_or("The layout has an unusual placeholder.")?;
    let name = non_visual(source)
        .and_then(|n| n.child("cNvPr"))
        .and_then(|p| p.attr("name"))
        .unwrap_or("Placeholder");
    let mut role = Element::new("p:ph");
    role.attrs.clone_from(&ph.attrs);
    role.unset("hasCustomPrompt");
    snippet(&format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr>{}</p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US"/></a:p></p:txBody></p:sp>"#,
        escape(name),
        role.to_xml()
    ))
}

/// Pairs the placeholders of a slide with those of a new layout: the same one, then the same kind,
/// then any that holds the same sort of content.
pub(super) fn pair(
    olds: &[(usize, Placeholder)],
    wanted: &[(Placeholder, Element)],
) -> HashMap<usize, usize> {
    let mut taken = vec![false; wanted.len()];
    let mut pairs = HashMap::new();
    let same: [fn(&Placeholder, &Placeholder) -> bool; 3] = [
        |a, b| a == b,
        |a, b| a.kind == b.kind,
        |a, b| a.master_kind() == b.master_kind(),
    ];
    for matches in same {
        for (at, own) in olds {
            if pairs.contains_key(at) {
                continue;
            }
            let spot = (0..wanted.len()).find(|i| !taken[*i] && matches(own, &wanted[*i].0));
            if let Some(i) = spot {
                taken[i] = true;
                pairs.insert(*at, i);
            }
        }
    }
    pairs
}

/// Makes a placeholder follow the one of a layout.
pub(super) fn take_role(shape: &mut Element, source: &Element) -> Result<(), String> {
    let role = placeholder_shape(source, 0)?;
    let role = non_visual(&role)
        .and_then(|n| n.path(&["nvPr", "ph"]))
        .cloned();
    let own = shape
        .elements_mut()
        .find(|e| e.local().starts_with("nv"))
        .and_then(|e| e.child_mut("nvPr"));
    if let (Some(own), Some(role)) = (own, role) {
        own.remove("ph");
        own.insert_after(&[], role);
    }
    Ok(())
}

/// Whether a placeholder still waits for its content.
pub(super) fn is_empty(shape: &Element) -> bool {
    shape.is("sp")
        && shape
            .child("txBody")
            .is_none_or(|b| b.text().trim().is_empty())
}

/// A date, footer, or slide number for a layout, with the words or field of `words`.
fn footer_shape(source: &Element, words: &Element, id: u32) -> Result<Element, String> {
    let mut copy = placeholder_shape(source, id)?;
    if let Some(body) = words.child("txBody")
        && let Some(target) = copy.child_mut("txBody")
    {
        target.remove("p");
        for p in body.named("p") {
            target.push(p.clone());
        }
    }
    Ok(copy)
}

/// Removes the steps that animate deleted shapes, and what is then empty.
pub fn drop_animations(timing: &mut Element, gone: &[String]) {
    fn targets(e: &Element, gone: &[String]) -> bool {
        let mut hit = false;
        e.walk(&mut |e| {
            hit |= e.is("spTgt")
                && e.attr("spid")
                    .is_some_and(|id| gone.iter().any(|g| g == id));
        });
        hit
    }
    /// Returns whether the element still does something.
    fn prune(e: &mut Element, gone: &[String]) -> bool {
        if e.local() == "childTnLst" {
            e.children.retain_mut(|n| match n {
                Node::Element(step) => prune(step, gone),
                _ => true,
            });
            return e.elements().next().is_some();
        }
        if !matches!(e.local(), "par" | "seq" | "excl") {
            return !targets(e, gone);
        }
        let Some(own) = e.child_mut("cTn") else {
            return true;
        };
        let keeps = own
            .child_mut("childTnLst")
            .is_none_or(|list| prune(list, gone));
        if !keeps {
            return false;
        }
        // A step can wait for a click on the deleted shape.
        !own.elements()
            .filter(|c| !c.is("childTnLst"))
            .any(|c| targets(c, gone))
    }
    if let Some(list) = timing.child_mut("tnLst") {
        list.children.retain_mut(|n| match n {
            Node::Element(step) => prune(step, gone),
            _ => true,
        });
        if list.elements().next().is_none() {
            timing.remove("tnLst");
        }
    }
    if let Some(builds) = timing.child_mut("bldLst") {
        builds.children.retain(|n| {
            !element_at(n)
                .and_then(|e| e.attr("spid"))
                .is_some_and(|id| gone.iter().any(|g| g == id))
        });
        if builds.elements().next().is_none() {
            timing.remove("bldLst");
        }
    }
}

impl Editor<'_> {
    /// Finds a layout by name, kind, or position in the list slides_read gives.
    fn layout(&self, value: &Value) -> Result<String, String> {
        let layouts = self.deck.layouts();
        let names = || {
            layouts
                .iter()
                .map(|(_, name)| format!("'{name}'"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let found = match value {
            Value::Number(n) => n
                .as_u64()
                .and_then(|n| layouts.get((n as usize).checked_sub(1)?)),
            Value::String(text) => {
                let same = |name: &str| name.trim().eq_ignore_ascii_case(text.trim());
                layouts.iter().find(|(_, name)| same(name)).or_else(|| {
                    layouts.iter().find(|(part, _)| {
                        self.deck.package.xml(part).is_ok_and(|doc| {
                            doc.root
                                .attr("type")
                                .is_some_and(|kind| kind == text.trim())
                        })
                    })
                })
            }
            _ => None,
        };
        found
            .map(|(part, _)| part.clone())
            .ok_or_else(|| format!("There is no such layout. This deck has: {}.", names()))
    }

    /// The list of slides in the presentation part.
    fn slide_list(&mut self) -> Result<&mut Element, String> {
        let main = self.deck.main.clone();
        Ok(self.root(&main)?.ensure(
            "p:sldIdLst",
            &["sldMasterIdLst", "notesMasterIdLst", "handoutMasterIdLst"],
        ))
    }

    /// Where a new or moved slide goes, counting from 0.
    pub(super) fn position(
        &self,
        args: &Args<'_>,
        key: &str,
        last: usize,
    ) -> Result<usize, String> {
        match args.count(key)? {
            None => Ok(last),
            Some(n) if (1..=last + 1).contains(&n) => Ok(n - 1),
            Some(_) => Err(format!("'{key}' must be between 1 and {}.", last + 1)),
        }
    }

    /// Lists a finished slide part in the deck and returns its id.
    pub(super) fn list_slide(&mut self, part: &str, position: usize) -> Result<String, String> {
        let main = self.deck.main.clone();
        self.deck.package.set_content_type(part, SLIDE_TYPE)?;
        let rel = self.deck.package.relate(&main, "slide", part)?;
        let list = self.slide_list()?;
        let id = list
            .named("sldId")
            .filter_map(|e| e.attr("id")?.parse::<u32>().ok())
            .max()
            .unwrap_or(255)
            .max(255)
            + 1;
        let e = Element::new("p:sldId").with(&[("id", &id.to_string()), ("r:id", &rel)]);
        let spots: Vec<usize> = (0..list.children.len())
            .filter(|i| element_at(&list.children[*i]).is_some_and(|e| e.is("sldId")))
            .collect();
        let at = spots.get(position).copied().unwrap_or(list.children.len());
        list.children.insert(at, Node::Element(e));
        self.sort_sections()?;
        Ok(format!("s{id}"))
    }

    /// Keeps the named sections in step with the order of the slides. A new slide joins the section
    /// of the one before it.
    fn sort_sections(&mut self) -> Result<(), String> {
        let main = self.deck.main.clone();
        let doc = self.deck.package.xml(&main)?;
        if doc.root.find("sectionLst").is_none() {
            return Ok(());
        }
        let order: Vec<String> = doc
            .root
            .child("sldIdLst")
            .into_iter()
            .flat_map(|l| l.named("sldId"))
            .filter_map(|e| e.attr("id").map(str::to_owned))
            .collect();
        let root = self.root(&main)?;
        root.walk_mut(&mut |e| {
            if !e.is("sectionLst") {
                return;
            }
            let mut owner = HashMap::new();
            let mut count = 0;
            for section in e.elements_mut().filter(|e| e.is("section")) {
                if let Some(list) = section.child("sldIdLst") {
                    for slide in list.named("sldId") {
                        owner.insert(slide.attr("id").unwrap_or_default().to_owned(), count);
                    }
                }
                count += 1;
            }
            let mut lists: Vec<Vec<String>> = vec![Vec::new(); count];
            let mut current = 0;
            for id in &order {
                // Sections hold neighbouring slides, so the order can only go forward.
                current = owner.get(id).copied().unwrap_or(current).max(current);
                if let Some(list) = lists.get_mut(current) {
                    list.push(id.clone());
                }
            }
            for (section, ids) in e.elements_mut().filter(|e| e.is("section")).zip(lists) {
                let prefix = section.name.split(':').next().unwrap_or("p14").to_owned();
                let list = section.ensure(&format!("{prefix}:sldIdLst"), &[]);
                list.children.clear();
                for id in ids {
                    list.push(Element::new(&format!("{prefix}:sldId")).with(&[("id", &id)]));
                }
            }
        });
        Ok(())
    }

    fn check_room(&self) -> Result<usize, String> {
        let count = self.deck.slides()?.len();
        if count >= MAX_PPTX_SLIDES {
            return Err(format!("A deck can have at most {MAX_PPTX_SLIDES} slides."));
        }
        Ok(count)
    }

    pub(super) fn add_slide(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let count = self.check_room()?;
        let layouts = self.deck.layouts();
        let layout = match args.get("layout") {
            Some(value) => self.layout(value)?,
            // The usual "Title and Content" comes second.
            None => layouts
                .get(1)
                .or(layouts.first())
                .map(|(part, _)| part.clone())
                .ok_or("The deck has no layouts.")?,
        };
        let position = self.position(args, "position", count)?;
        let mut slide = XmlDoc::parse(&format!(
            r#"<p:sld {XMLNS}><p:cSld><p:spTree>{TREE_HEAD}</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"#
        ))?;
        let source = self.deck.package.xml(&layout)?;
        // A strict file needs its own set of names.
        for (key, value) in &source.root.attrs {
            if matches!(key.as_str(), "xmlns:a" | "xmlns:r" | "xmlns:p") {
                slide.root.set(key, value.as_str());
            }
        }
        // Footers appear on new slides when the slide before shows them.
        let slides = self.deck.slides()?;
        let shown: Vec<(String, Element)> = position
            .checked_sub(1)
            .and_then(|i| slides.get(i))
            .and_then(|s| self.deck.package.xml(&s.part).ok())
            .and_then(|doc| {
                Some(
                    shape_tree(&doc)?
                        .elements()
                        .filter_map(|e| Some((Placeholder::of(e)?.kind, e.clone())))
                        .filter(|(kind, _)| is_footer(kind))
                        .collect(),
                )
            })
            .unwrap_or_default();
        let mut next = 2;
        let tree = slide
            .root
            .path_mut(&["cSld", "spTree"])
            .ok_or("The slide has no shape list.")?;
        for shape in shape_tree(&source).into_iter().flat_map(Element::elements) {
            let Some(own) = Placeholder::of(shape) else {
                continue;
            };
            if is_footer(&own.kind) {
                if let Some((_, before)) = shown.iter().find(|(kind, _)| *kind == own.kind) {
                    tree.push(footer_shape(shape, before, next)?);
                    next += 1;
                }
                continue;
            }
            tree.push(placeholder_shape(shape, next)?);
            next += 1;
        }
        let part = self.deck.package.free_name("ppt/slides/slide", "xml");
        self.deck.package.put_xml(&part, slide);
        self.deck.package.relate(&part, "slideLayout", &layout)?;
        let id = self.list_slide(&part, position)?;
        self.remember(args, Named::Slide(part.clone()))?;

        if let Some(title) = args.get("title") {
            let target = self
                .empty_placeholder(&part, &["title", "ctrTitle"])
                .ok_or("This layout has no title. Leave 'title' out or pick another layout.")?;
            self.write_into(&part, &target, title)?;
        }
        if let Some(body) = args.get("body") {
            // A list of lists fills several placeholders in order.
            let bodies: Vec<&Value> = match body {
                Value::Array(list) if !list.is_empty() && list.iter().all(Value::is_array) => {
                    list.iter().collect()
                }
                one => vec![one],
            };
            for body in bodies {
                let target = self
                    .empty_placeholder(&part, &["body", "subTitle", "obj", ""])
                    .ok_or("This layout has fewer text placeholders than 'body' has parts.")?;
                self.write_into(&part, &target, body)?;
            }
        }
        if let Some(notes) = args.get("notes") {
            self.write_notes(&part, notes)?;
        }
        Ok(json!({
            "slide": id,
            "position": position + 1,
            "placeholders": self.placeholders(&part)?,
        }))
    }

    fn write_into(&mut self, part: &str, id: &str, value: &Value) -> Result<(), String> {
        let text = read_text(value)?;
        self.change(part, id, |shape| {
            write_text(super::words::body_of(shape)?, &text);
            Ok(())
        })?;
        self.refit.insert((part.to_owned(), id.to_owned()));
        Ok(())
    }

    fn placeholders(&self, part: &str) -> Result<Vec<Value>, String> {
        Ok(self
            .boxes(part)?
            .into_iter()
            .filter_map(|s| {
                let own = s.placeholder?;
                let kind = if own.kind.is_empty() {
                    "obj"
                } else {
                    &own.kind
                };
                Some(json!({ "shape": s.id, "kind": kind, "name": s.name }))
            })
            .collect())
    }

    /// Copies a part and what belongs to it alone, such as a chart with its workbook.
    pub(super) fn copy_part(&mut self, part: &str) -> Result<String, String> {
        let (stem, extension) = part.rsplit_once('.').ok_or("A part has no file type.")?;
        let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
        let target = self.deck.package.free_name(stem, extension);
        let bytes = self.deck.package.bytes(part)?;
        self.deck.package.put_bytes(&target, bytes.to_vec());
        if let Some(kind) = self.deck.package.content_type(part) {
            self.deck.package.set_content_type(&target, &kind)?;
        }
        for rel in self.deck.package.rels(part) {
            let own = rel.is("package")
                || rel.is("chartStyle")
                || rel.is("chartColorStyle")
                || rel.is("chartUserShapes");
            let to = if own && !rel.external {
                self.copy_part(&rel.target)?
            } else {
                rel.target.clone()
            };
            self.deck.package.relate_as(&target, &rel, &to)?;
        }
        Ok(target)
    }

    /// Gives a copied shape its own charts, so that changing one leaves the other alone.
    pub(super) fn copy_charts(&mut self, part: &str, copy: &mut Element) -> Result<(), String> {
        let mut failed = None;
        copy.walk_mut(&mut |e| {
            if failed.is_some() || !e.is("chart") {
                return;
            }
            for (key, value) in &mut e.attrs {
                if !key.ends_with(":id") {
                    continue;
                }
                let Some(rel) = self.deck.package.rel(part, value) else {
                    continue;
                };
                let linked = self
                    .copy_part(&rel.target)
                    .and_then(|new| self.deck.package.relate(part, "chart", &new));
                match linked {
                    Ok(id) => *value = id,
                    Err(e) => failed = Some(e),
                }
            }
        });
        failed.map_or(Ok(()), Err)
    }

    pub(super) fn duplicate_slide(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let count = self.check_room()?;
        let (index, slide) = self.slide(args)?;
        let position = match args.get("position") {
            Some(_) => self.position(args, "position", count)?,
            None => index + 1,
        };
        let doc = self.deck.package.xml(&slide.part)?;
        let part = self.deck.package.free_name("ppt/slides/slide", "xml");
        self.deck.package.put_xml(&part, (*doc).clone());
        self.deck.package.set_content_type(&part, SLIDE_TYPE)?;
        for rel in self.deck.package.rels(&slide.part) {
            // Comments belong to the discussion of the first slide.
            if rel.is("comments") || rel.kind.ends_with("/comments") {
                continue;
            }
            if rel.is("notesSlide") {
                let notes = self
                    .deck
                    .package
                    .free_name("ppt/notesSlides/notesSlide", "xml");
                let source = self.deck.package.xml(&rel.target)?;
                self.deck.package.put_xml(&notes, (*source).clone());
                self.deck.package.set_content_type(&notes, NOTES_TYPE)?;
                for own in self.deck.package.rels(&rel.target) {
                    let to = if own.is("slide") { &part } else { &own.target };
                    self.deck.package.relate_as(&notes, &own, to)?;
                }
                self.deck.package.relate_as(&part, &rel, &notes)?;
                continue;
            }
            let to = if rel.is("chart") && !rel.external {
                self.copy_part(&rel.target)?
            } else {
                rel.target.clone()
            };
            self.deck.package.relate_as(&part, &rel, &to)?;
        }
        let pending: Vec<_> = self
            .refit
            .iter()
            .filter(|(own, _)| *own == slide.part)
            .map(|(_, id)| (part.clone(), id.clone()))
            .collect();
        self.refit.extend(pending);
        let id = self.list_slide(&part, position)?;
        self.remember(args, Named::Slide(part))?;
        Ok(json!({ "slide": id, "position": position + 1, "copy_of": slide.id }))
    }

    pub(super) fn delete_slide(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let slides = self.slides(args)?;
        if slides.len() >= self.deck.slides()?.len() {
            return Err("A deck needs at least one slide.".into());
        }
        for slide in &slides {
            self.remove_slide(slide)?;
        }
        let ids: Vec<&String> = slides.iter().map(|s| &s.id).collect();
        Ok(json!({ "deleted": ids, "slides_left": self.deck.slides()?.len() }))
    }

    fn remove_slide(&mut self, slide: &SlideRef) -> Result<(), String> {
        let main = self.deck.main.clone();
        // Links from other parts would point at nothing.
        for owner in self.deck.package.part_names() {
            if owner == slide.part || !owner.ends_with(".xml") || owner.contains("_rels/") {
                continue;
            }
            let links: Vec<String> = self
                .deck
                .package
                .rels(&owner)
                .into_iter()
                .filter(|r| !r.external && r.target == slide.part)
                .map(|r| r.id)
                .collect();
            // The slide's own notes go with it.
            if links.is_empty()
                || self
                    .deck
                    .package
                    .related(&slide.part, "notesSlide")
                    .as_ref()
                    == Some(&owner)
            {
                continue;
            }
            for link in links {
                let own = |e: &Element| {
                    e.attrs
                        .iter()
                        .any(|(key, value)| key.ends_with(":id") && *value == link)
                };
                self.root(&owner)?.walk_mut(&mut |e| {
                    e.children.retain(|n| {
                        !element_at(n).is_some_and(|c| {
                            own(c)
                                && matches!(
                                    c.local(),
                                    "sldId"
                                        | "sld"
                                        | "hlinkClick"
                                        | "hlinkHover"
                                        | "hlinkMouseOver"
                                )
                        })
                    });
                });
                self.deck.package.unrelate(&owner, &link)?;
            }
        }
        let number = slide.id.trim_start_matches('s').to_owned();
        self.root(&main)?.walk_mut(&mut |e| {
            if e.is("section")
                && let Some(list) = e.child_mut("sldIdLst")
            {
                list.children
                    .retain(|n| element_at(n).and_then(|e| e.attr("id")) != Some(&number));
            }
        });
        let below = self.deck.package.rels(&slide.part);
        self.deck.package.delete(&slide.part)?;
        for rel in below.into_iter().filter(|r| !r.external) {
            // Notes link back to their slide, which no longer keeps them alive.
            self.drop_part(&rel.target, &rel.kind)?;
        }
        Ok(())
    }

    pub(super) fn move_slide(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (index, slide) = self.slide(args)?;
        let count = self.deck.slides()?.len();
        args.need("position")?;
        let position = self.position(args, "position", count - 1)?;
        let list = self.slide_list()?;
        let spots: Vec<usize> = (0..list.children.len())
            .filter(|i| element_at(&list.children[*i]).is_some_and(|e| e.is("sldId")))
            .collect();
        // Entries that could not be read are not counted as slides, so find this one by its id.
        let number = slide.id.trim_start_matches('s');
        let from = spots
            .iter()
            .copied()
            .find(|i| element_at(&list.children[*i]).and_then(|e| e.attr("id")) == Some(number))
            .ok_or("The slide is not in the deck's list.")?;
        let node = list.children.remove(from);
        list.children
            .insert(spots[position.min(spots.len() - 1)], node);
        self.move_section(number, position)?;
        self.sort_sections()?;
        Ok(json!({ "slide": slide.id, "from": index + 1, "position": position + 1 }))
    }

    /// Puts a moved slide into the section of its new neighbour.
    fn move_section(&mut self, number: &str, position: usize) -> Result<(), String> {
        let slides = self.deck.slides()?;
        let neighbour = position
            .checked_sub(1)
            .or(Some(1))
            .and_then(|i| slides.get(i))
            .map(|s| s.id.trim_start_matches('s').to_owned());
        let main = self.deck.main.clone();
        let doc = self.deck.package.xml(&main)?;
        if doc.root.find("sectionLst").is_none() {
            return Ok(());
        }
        self.root(&main)?.walk_mut(&mut |e| {
            if !e.is("section") {
                return;
            }
            let Some(list) = e.child_mut("sldIdLst") else {
                return;
            };
            let id_of = |n: &Node| element_at(n).and_then(|e| e.attr("id")).map(str::to_owned);
            let own = list
                .children
                .iter()
                .position(|n| id_of(n).as_deref() == Some(number));
            let node = own.map(|i| list.children.remove(i));
            let at = list.children.iter().position(|n| id_of(n) == neighbour);
            if let Some(at) = at {
                let name = element_at(&list.children[at])
                    .map_or_else(|| "p14:sldId".to_owned(), |e| e.name.clone());
                let node = node
                    .unwrap_or_else(|| Node::Element(Element::new(&name).with(&[("id", number)])));
                list.children.insert(at + 1, node);
            }
        });
        Ok(())
    }

    pub(super) fn hide_slide(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let slides = self.slides(args)?;
        let hidden = args.flag("hidden")?.unwrap_or(true);
        for slide in &slides {
            let root = self.root(&slide.part)?;
            if hidden {
                root.set("show", "0");
            } else {
                root.unset("show");
            }
        }
        let ids: Vec<&String> = slides.iter().map(|s| &s.id).collect();
        Ok(json!({ "slides": ids, "hidden": hidden }))
    }

    pub(super) fn set_layout(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        let layout = self.layout(args.need("layout")?)?;
        let part = &slide.part;
        let source = self.deck.package.xml(&layout)?;
        let wanted: Vec<(Placeholder, Element)> = shape_tree(&source)
            .into_iter()
            .flat_map(Element::elements)
            .filter_map(|e| Some((Placeholder::of(e)?, e.clone())))
            .filter(|(p, _)| !is_footer(&p.kind))
            .collect();
        let before = self.boxes(part)?;
        for rel in self.deck.package.rels(part) {
            if rel.is("slideLayout") {
                self.deck.package.unrelate(part, &rel.id)?;
            }
        }
        self.deck.package.relate(part, "slideLayout", &layout)?;

        let doc = self.deck.package.xml(part)?;
        let olds: Vec<(usize, Placeholder)> = shape_tree(&doc)
            .into_iter()
            .flat_map(|tree| tree.children.iter().enumerate())
            .filter_map(|(at, n)| Some((at, Placeholder::of(element_at(n)?)?)))
            .filter(|(_, p)| !is_footer(&p.kind))
            .collect();
        let pairs = pair(&olds, &wanted);
        let mut next = self.free_id(part)?;
        let tree = self.tree(part)?;
        let mut kept = Vec::new();
        for (at, node) in std::mem::take(&mut tree.children).into_iter().enumerate() {
            let Node::Element(mut e) = node else {
                kept.push(node);
                continue;
            };
            let own = Placeholder::of(&e).filter(|p| !is_footer(&p.kind));
            let Some(own) = own else {
                kept.push(Node::Element(e));
                continue;
            };
            if let Some(i) = pairs.get(&at) {
                if own != wanted[*i].0 {
                    take_role(&mut e, &wanted[*i].1)?;
                }
                kept.push(Node::Element(e));
                continue;
            }
            // Content without a place in the new layout stays where it was, as in PowerPoint.
            if is_empty(&e) {
                continue;
            }
            let id = non_visual(&e)
                .and_then(|n| n.child("cNvPr"))
                .and_then(|p| p.attr("id"));
            if let Some(rect) = before
                .iter()
                .find(|s| Some(s.id.as_str()) == id)
                .map(|s| s.rect)
            {
                super::shapes::pin(&mut e, rect)?;
            }
            kept.push(Node::Element(e));
        }
        tree.children = kept;
        for (i, (_, shape)) in wanted.iter().enumerate() {
            if !pairs.values().any(|taken| *taken == i) {
                let new = placeholder_shape(shape, next)?;
                next += 1;
                tree.push(new);
            }
        }
        for shape in self.boxes(part)? {
            if shape.placeholder.is_some() {
                self.refit.insert((part.clone(), shape.id));
            }
        }
        Ok(json!({ "slide": slide.id, "placeholders": self.placeholders(part)? }))
    }

    pub(super) fn set_notes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (_, slide) = self.slide(args)?;
        self.write_notes(&slide.part, args.need("text")?)?;
        Ok(json!({ "slide": slide.id }))
    }

    pub(super) fn write_notes(&mut self, part: &str, value: &Value) -> Result<(), String> {
        let text = read_text(value)?;
        let notes = match self.deck.package.related(part, "notesSlide") {
            Some(notes) => notes,
            None => self.new_notes(part)?,
        };
        let root = self.root(&notes)?;
        let tree = root
            .path_mut(&["cSld", "spTree"])
            .ok_or("The notes have no shape list.")?;
        let is_body = |e: &Element| Placeholder::of(e).is_some_and(|p| p.kind == "body");
        if !tree.elements().any(is_body) {
            tree.push(notes_body(tree.elements().count() as u32 + 100)?);
        }
        let body = tree
            .elements_mut()
            .find(|e| is_body(e))
            .ok_or("The notes have no text.")?;
        write_text(super::words::body_of(body)?, &text);
        Ok(())
    }

    fn new_notes(&mut self, part: &str) -> Result<String, String> {
        let main = self.deck.main.clone();
        let master = match self.deck.package.related(&main, "notesMaster") {
            Some(master) => master,
            None => self.new_notes_master()?,
        };
        let notes = self
            .deck
            .package
            .free_name("ppt/notesSlides/notesSlide", "xml");
        let mut doc = XmlDoc::parse(&format!(
            r#"<p:notes {XMLNS}><p:cSld><p:spTree>{TREE_HEAD}<p:sp><p:nvSpPr><p:cNvPr id="2" name="Slide Image"/><p:cNvSpPr><a:spLocks noGrp="1" noRot="1" noChangeAspect="1"/></p:cNvSpPr><p:nvPr><p:ph type="sldImg"/></p:nvPr></p:nvSpPr><p:spPr/></p:sp></p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:notes>"#
        ))?;
        if let Some(tree) = doc.root.path_mut(&["cSld", "spTree"]) {
            tree.push(notes_body(3)?);
        }
        self.deck.package.put_xml(&notes, doc);
        self.deck.package.set_content_type(&notes, NOTES_TYPE)?;
        self.deck.package.relate(&notes, "notesMaster", &master)?;
        self.deck.package.relate(&notes, "slide", part)?;
        self.deck.package.relate(part, "notesSlide", &notes)?;
        Ok(notes)
    }

    pub(super) fn new_notes_master(&mut self) -> Result<String, String> {
        let main = self.deck.main.clone();
        let part = self
            .deck
            .package
            .free_name("ppt/notesMasters/notesMaster", "xml");
        let shape = |id: u32, name: &str, role: &str, y: u32, h: u32, body: &str| {
            format!(
                r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="{name}"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph {role}/></p:nvPr></p:nvSpPr><p:spPr><a:xfrm><a:off x="685800" y="{y}"/><a:ext cx="5486400" cy="{h}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr>{body}</p:sp>"#
            )
        };
        let source = format!(
            r#"<p:notesMaster {XMLNS}><p:cSld><p:bg><p:bgRef idx="1001"><a:schemeClr val="bg1"/></p:bgRef></p:bg><p:spTree>{TREE_HEAD}{}{}</p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:notesStyle><a:lvl1pPr marL="0" algn="l"><a:defRPr sz="1200"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill><a:latin typeface="+mn-lt"/><a:ea typeface="+mn-ea"/><a:cs typeface="+mn-cs"/></a:defRPr></a:lvl1pPr></p:notesStyle></p:notesMaster>"#,
            shape(
                2,
                "Slide Image",
                r#"type="sldImg" idx="2""#,
                1_143_000,
                3_086_100,
                ""
            ),
            shape(
                3,
                "Notes",
                r#"type="body" sz="quarter" idx="3""#,
                4_400_550,
                3_600_450,
                r#"<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:pPr lvl="0"/><a:r><a:rPr lang="en-US"/><a:t>Notes</a:t></a:r></a:p></p:txBody>"#
            ),
        );
        self.deck.package.put_xml(&part, XmlDoc::parse(&source)?);
        self.deck
            .package
            .set_content_type(&part, NOTES_MASTER_TYPE)?;
        // Every master needs a theme part of its own.
        let theme = self
            .deck
            .package
            .part_names()
            .into_iter()
            .find(|name| self.deck.package.content_type(name).as_deref() == Some(THEME_TYPE))
            .ok_or("The deck has no theme.")?;
        let copy = self.copy_part(&theme)?;
        self.deck.package.relate(&part, "theme", &copy)?;
        let rel = self.deck.package.relate(&main, "notesMaster", &part)?;
        let mut list = Element::new("p:notesMasterIdLst");
        list.push(Element::new("p:notesMasterId").with(&[("r:id", &rel)]));
        self.root(&main)?.insert_after(&["sldMasterIdLst"], list);
        Ok(part)
    }

    pub(super) fn set_background(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let value = args.need("fill")?;
        // Without slides the background goes on the masters, where every slide gets it.
        let everywhere = ["slide", "slides", "all"]
            .iter()
            .all(|key| args.get(key).is_none());
        let parts: Vec<String> = if everywhere {
            let main = self.deck.main.clone();
            self.deck
                .package
                .rels(&main)
                .into_iter()
                .filter(|r| r.is("slideMaster"))
                .map(|r| r.target)
                .collect()
        } else {
            self.slides(args)?.into_iter().map(|s| s.part).collect()
        };
        let reset = value.as_str() == Some("none");
        if reset && everywhere {
            return Err("Name the slides that should go back to the master's background.".into());
        }
        for part in &parts {
            let old = self
                .deck
                .package
                .xml(part)?
                .root
                .path(&["cSld", "bg"])
                .cloned();
            let new = if reset {
                None
            } else {
                let mut properties = Element::new("p:bgPr");
                properties.push(self.fill(part, value)?);
                properties.push(Element::new("a:effectLst"));
                let mut bg = Element::new("p:bg");
                bg.push(properties);
                Some(bg)
            };
            let common = self
                .root(part)?
                .child_mut("cSld")
                .ok_or("The slide is incomplete.")?;
            common.remove("bg");
            if let Some(new) = new {
                common.insert_after(&[], new);
            }
            if let Some(old) = old {
                self.drop_links(part, &old)?;
            }
        }
        Ok(
            json!({ "changed": if everywhere { "the slide master".to_owned() } else { format!("{} slide(s)", parts.len()) } }),
        )
    }

    pub(super) fn set_footer(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let slides = if ["slide", "slides"]
            .iter()
            .all(|key| args.get(key).is_none())
        {
            args.skip("all");
            self.deck.slides()?
        } else {
            self.slides(args)?
        };
        let footer = args.text("footer")?;
        let date = args.text("date")?;
        let wanted = [
            ("sldNum", args.flag("slide_numbers")?, None),
            ("ftr", footer.map(|t| !t.is_empty()), footer),
            ("dt", date.map(|t| !t.is_empty()), date),
        ];
        if wanted.iter().all(|w| w.1.is_none()) {
            return Err("Give 'slide_numbers', 'footer', or 'date'.".into());
        }
        let mut without = Vec::new();
        for slide in &slides {
            for (kind, on, text) in &wanted {
                let Some(on) = on else { continue };
                let doc = self.deck.package.xml(&slide.part)?;
                let is_own = |e: &Element| Placeholder::of(e).is_some_and(|p| p.kind == *kind);
                let old = super::shape_paths(&doc)
                    .into_iter()
                    .find(|(_, path)| super::element_of(&doc, path).is_some_and(is_own))
                    .map(|(id, _)| id);
                let id = match (on, old) {
                    (false, Some(id)) => {
                        self.remove_shape(&slide.part, &id)?;
                        continue;
                    }
                    (false, None) => continue,
                    (true, Some(id)) => id,
                    (true, None) => {
                        let layout = self.deck.chain(&slide.part)?.layout;
                        let source = layout
                            .as_ref()
                            .and_then(|(_, doc)| shape_tree(doc))
                            .and_then(|tree| tree.elements().find(|e| is_own(e)));
                        let Some(source) = source else {
                            without.push(slide.id.clone());
                            continue;
                        };
                        let shape = footer_shape(source, source, self.free_id(&slide.part)?)?;
                        self.add(&slide.part, shape)?
                    }
                };
                if let Some(text) = text {
                    let text = read_text(&Value::from(*text))?;
                    self.change(&slide.part, &id, |shape| {
                        write_text(super::words::body_of(shape)?, &text);
                        Ok(())
                    })?;
                }
            }
        }
        without.dedup();
        let mut out = json!({ "slides": slides.len() });
        if !without.is_empty() {
            out["no_place_in_layout"] = without.into();
        }
        Ok(out)
    }

    pub(super) fn set_transition(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let slides = self.slides(args)?;
        let kind = args
            .choice("type", &TRANSITIONS)?
            .ok_or_else(|| format!("'type' must be one of: {}.", TRANSITIONS.join(", ")))?;
        let speed = args
            .choice("speed", &["slow", "medium", "fast"])?
            .unwrap_or("medium");
        let after = args.size("advance_after_seconds")?;
        for slide in &slides {
            let root = self.root(&slide.part)?;
            // Newer transitions come wrapped with one for older programs.
            root.children.retain(|n| {
                !element_at(n).is_some_and(|e| {
                    e.is("transition")
                        || (e.is("AlternateContent") && e.find("transition").is_some())
                })
            });
            if kind == "none" && after.is_none() {
                continue;
            }
            let mut e = Element::new("p:transition").with(&[(
                "spd",
                match speed {
                    "slow" => "slow",
                    "fast" => "fast",
                    _ => "med",
                },
            )]);
            if let Some(after) = after {
                e.set("advTm", format!("{:.0}", after * 1000.0));
            }
            if kind != "none" {
                e.push(Element::new(&format!("p:{kind}")));
            }
            root.insert_after(&["cSld", "clrMapOvr"], e);
        }
        Ok(json!({ "type": kind, "slides": slides.len() }))
    }
}

fn notes_body(id: u32) -> Result<Element, String> {
    snippet(&format!(
        r#"<p:sp><p:nvSpPr><p:cNvPr id="{id}" name="Notes"/><p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:lstStyle/><a:p/></p:txBody></p:sp>"#
    ))
}
