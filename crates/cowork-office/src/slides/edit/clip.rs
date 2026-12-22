//! Copying shapes and slides, within a deck or from another one, with all they need: pictures,
//! charts with their workbooks, links, layouts, and table styles.
//!
//! Copies take on the colors and fonts of the deck they arrive in.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::arrange::{fill_of, label, take_fill, union, versions};
use super::pages::{NOTES_TYPE, SLIDE_TYPE, is_empty, is_footer, pair, take_role};
use super::shapes::{emu_attr, flip, pin, turn, write_rect, xfrm_of};
use super::{Args, Editor, Files, Named, at, element_at, link_ids};
use crate::pptx::MAX_PPTX_SLIDES;
use crate::render::Rect;
use crate::slides::deck::{Deck, Placeholder, SlideRef, shape_tree, tree_text};
use crate::slides::draw::ShapeBox;
use crate::slides::package::{Package, Rel};
use crate::slides::ppt::is_compound_file;
use crate::slides::xml::{Element, Node, XmlDoc};

/// How far a copy moves away from a shape it would cover, in points.
const STEP: f32 = 12.0;
/// Layout and master numbers start here.
const FIRST_LAYOUT_ID: u32 = 2_147_483_648;

/// Shapes or slides that were copied, with the deck as it was at that moment.
#[derive(Clone)]
pub struct Clip {
    deck: Deck,
    what: What,
}

#[derive(Clone)]
enum What {
    Shapes { part: String, ids: Vec<String> },
    Slides(Vec<SlideRef>),
}

impl Clip {
    /// Copies shapes of one slide.
    pub fn shapes(deck: &Deck, slide: &str, ids: &[String]) -> Result<Self, String> {
        let part = part_of(deck, slide)?;
        let doc = deck.package.xml(&part)?;
        let known = super::shape_paths(&doc);
        if ids.is_empty() || !ids.iter().all(|id| known.iter().any(|(own, _)| own == id)) {
            return Err("Those shapes are no longer on the slide.".into());
        }
        Ok(Self {
            deck: deck.clone(),
            what: What::Shapes {
                part,
                ids: ids.to_vec(),
            },
        })
    }

    /// Copies whole slides, in the order they have in the deck.
    pub fn slides(deck: &Deck, ids: &[String]) -> Result<Self, String> {
        let mut slides = deck.slides()?;
        slides.retain(|slide| ids.contains(&slide.id));
        if slides.is_empty() {
            return Err("Those slides are no longer in the deck.".into());
        }
        Ok(Self {
            deck: deck.clone(),
            what: What::Slides(slides),
        })
    }

    pub fn has_slides(&self) -> bool {
        matches!(self.what, What::Slides(_))
    }

    pub fn len(&self) -> usize {
        match &self.what {
            What::Shapes { ids, .. } => ids.len(),
            What::Slides(slides) => slides.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// What other programs get: the text, or what the shapes show when they have none.
    pub fn text(&self) -> String {
        match &self.what {
            What::Shapes { part, ids } => {
                let files = Files::new();
                let editor = Editor::new(self.deck.clone(), &files);
                let picked = editor.outermost(part, ids).unwrap_or_default();
                let shapes: Vec<Element> = picked
                    .iter()
                    .filter_map(|(id, _)| editor.peek(part, id).ok())
                    .collect();
                let mut tree = Element::new("p:spTree");
                tree.children = shapes.iter().cloned().map(Node::Element).collect();
                let mut lines = tree_text(&tree);
                if lines.is_empty() {
                    lines.extend(shapes.iter().filter_map(label));
                }
                lines.join("\n")
            }
            What::Slides(slides) => {
                let texts = slides.iter().filter_map(|slide| {
                    let doc = self.deck.package.xml(&slide.part).ok()?;
                    Some(crate::slides::deck::slide_text(&doc).join("\n"))
                });
                texts.collect::<Vec<_>>().join("\n\n")
            }
        }
    }
}

fn part_of(deck: &Deck, slide: &str) -> Result<String, String> {
    deck.slides()?
        .into_iter()
        .find(|s| s.id == slide)
        .map(|s| s.part)
        .ok_or_else(|| format!("There is no slide '{slide}'."))
}

impl Deck {
    /// Pastes shapes onto a slide, or slides after it. Returns the ids of what is new. When
    /// something cannot be pasted nothing changes.
    pub fn paste(&mut self, clip: &Clip, slide: &str) -> Result<Vec<String>, String> {
        self.check_unsigned()?;
        let files = Files::new();
        let mut editor = Editor::new(self.clone(), &files);
        let ids = match &clip.what {
            What::Shapes { part, ids } => {
                let target = part_of(self, slide)?;
                editor
                    .bring_shapes(&clip.deck, part, ids, &target, (None, None))?
                    .into_iter()
                    .map(|(_, id)| id)
                    .collect()
            }
            What::Slides(slides) => {
                let order = self.slides()?;
                let after = order.iter().position(|s| s.id == slide);
                let position = after.map_or(order.len(), |i| i + 1);
                let new = editor.bring_slides(&clip.deck, slides, position)?;
                new.into_iter().map(|slide| slide.id).collect()
            }
        };
        editor.fit_text();
        *self = editor.deck;
        Ok(ids)
    }
}

/// What has been brought over from another part or deck so far, by its name there.
#[derive(Default)]
struct Brought {
    parts: HashMap<String, String>,
    slides: HashMap<String, String>,
    layouts: HashMap<String, String>,
}

/// A deck that something is copied from, and the part it is in.
struct Origin<'a> {
    deck: &'a Deck,
    part: &'a str,
}

/// What tells layouts of different decks apart.
#[derive(PartialEq)]
struct Facts {
    name: Option<String>,
    kind: Option<String>,
}

impl Facts {
    fn of(deck: &Deck, layout: &str) -> Self {
        let doc = deck.package.xml(layout).ok();
        let root = doc.as_ref().map(|doc| &doc.root);
        let name = root
            .and_then(|e| e.child("cSld")?.attr("name"))
            .map(|name| name.trim().to_lowercase());
        let kind = root
            .and_then(|e| e.attr("type"))
            .filter(|kind| *kind != "cust");
        Self {
            name: name.filter(|name| !name.is_empty()),
            kind: kind.map(str::to_owned),
        }
    }
}

fn is_media(package: &Package, part: &str) -> bool {
    let kind = package.content_type(part).unwrap_or_default();
    ["image/", "video/", "audio/"]
        .iter()
        .any(|start| kind.starts_with(start))
}

/// Parts that are the deck's own and never come along with a shape.
fn is_deck_part(rel: &Rel) -> bool {
    [
        "slide",
        "slideLayout",
        "slideMaster",
        "notesSlide",
        "notesMaster",
        "handoutMaster",
        "officeDocument",
        "comments",
    ]
    .iter()
    .any(|kind| rel.is(kind))
}

/// Takes out links whose target did not come along.
fn drop_dead(e: &mut Element, dead: &BTreeSet<String>) {
    if dead.is_empty() {
        return;
    }
    let is_dead = |e: &Element| {
        e.attrs.iter().any(|(key, value)| {
            key.contains(':') && !key.starts_with("xmlns") && dead.contains(value)
        })
    };
    e.walk_mut(&mut |e| {
        e.children.retain(|n| {
            !element_at(n).is_some_and(|c| {
                matches!(c.local(), "hlinkClick" | "hlinkHover" | "hlinkMouseOver") && is_dead(c)
            })
        });
        e.attrs.retain(|(key, value)| {
            !key.contains(':') || key.starts_with("xmlns") || !dead.contains(value)
        });
    });
}

/// The namespaces known at a place in a part.
fn names_at(root: &Element, tree_path: &[usize]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut take = |e: &Element| {
        for (key, value) in &e.attrs {
            if key == "xmlns" || key.starts_with("xmlns:") {
                out.insert(key.clone(), value.clone());
            }
        }
    };
    take(root);
    let mut e = root.child("cSld");
    e.map(&mut take);
    e = e.and_then(|e| e.child("spTree"));
    e.map(&mut take);
    for step in tree_path {
        e = e.and_then(|e| element_at(e.children.get(*step)?));
        e.map(&mut take);
    }
    out
}

/// The prefixes an element uses without declaring them, as names of the attributes that would.
fn loose_names(e: &Element, bound: &mut Vec<String>, out: &mut BTreeSet<String>) {
    let depth = bound.len();
    bound.extend(
        e.attrs
            .iter()
            .filter(|(key, _)| key == "xmlns" || key.starts_with("xmlns:"))
            .map(|(key, _)| key.clone()),
    );
    let mut need = |prefix: Option<&str>| {
        let key = prefix.map_or_else(|| "xmlns".to_owned(), |p| format!("xmlns:{p}"));
        if !bound.contains(&key) && key != "xmlns:xml" {
            out.insert(key);
        }
    };
    let prefix = |name: &'_ str| name.split_once(':').map(|(p, _)| p.to_owned());
    need(prefix(&e.name).as_deref());
    for (key, value) in &e.attrs {
        if key.starts_with("xmlns") {
            continue;
        }
        if let Some(prefix) = prefix(key) {
            need(Some(&prefix));
        }
        // These list prefixes in their values.
        if (key == "Requires" && e.is("Choice"))
            || key.ends_with(":Ignorable")
            || key.ends_with(":MustUnderstand")
        {
            value.split_whitespace().for_each(|p| need(Some(p)));
        }
    }
    for child in e.elements() {
        loose_names(child, bound, out);
    }
    bound.truncate(depth);
}

/// Declares the names a copied element uses where its new part does not know them, or means
/// something else by them.
fn carry_names(e: &mut Element, known: &BTreeMap<String, String>, from: &Element, to: &Element) {
    let mut loose = BTreeSet::new();
    loose_names(e, &mut Vec::new(), &mut loose);
    // Programs may skip what is in these.
    let ignorable = |root: &Element| -> Option<(String, Vec<String>)> {
        let (key, value) = root.attrs.iter().find(|(k, _)| k.ends_with(":Ignorable"))?;
        let list = value.split_whitespace().map(|p| format!("xmlns:{p}"));
        Some((key.clone(), list.collect()))
    };
    if let Some((key, mut list)) = ignorable(from) {
        let there = ignorable(to).map(|(_, list)| list).unwrap_or_default();
        list.retain(|p| loose.contains(p) && !there.contains(p));
        if !list.is_empty() && e.attr(&key).is_none() {
            let list: Vec<&str> = list.iter().map(|p| &p["xmlns:".len()..]).collect();
            e.set(&key, list.join(" "));
            loose.extend(key.split_once(':').map(|(p, _)| format!("xmlns:{p}")));
        }
    }
    for key in loose {
        if let Some(uri) = known.get(&key)
            && to.attr(&key) != Some(uri)
        {
            e.set(&key, uri.clone());
        }
    }
}

/// Gives the shapes in a copy numbers of their own. Versions of one shape share a number.
fn number(
    e: &mut Element,
    next: &mut u32,
    ids: &mut HashMap<String, String>,
    shared: Option<&mut HashMap<String, String>>,
) {
    let mut own = HashMap::new();
    let mut shared = match shared {
        Some(shared) => Some(shared),
        None if e.is("AlternateContent") => Some(&mut own),
        None => None,
    };
    if e.is("cNvPr") {
        let old = e.attr("id").unwrap_or_default().to_owned();
        let same = shared.as_ref().and_then(|s| s.get(&old)).cloned();
        let new = same.unwrap_or_else(|| {
            *next += 1;
            (*next - 1).to_string()
        });
        if let Some(shared) = &mut shared {
            shared.insert(old.clone(), new.clone());
        }
        ids.entry(old).or_insert_with(|| new.clone());
        e.set("id", new);
    }
    for child in e.elements_mut() {
        number(child, next, ids, shared.as_deref_mut());
    }
}

/// Connects copied lines to the copies of their shapes, and to nothing else.
pub(super) fn reconnect(e: &mut Element, ids: &HashMap<String, String>) {
    e.walk_mut(&mut |e| {
        if e.is("cNvCxnSpPr") {
            e.children.retain_mut(|n| match n {
                Node::Element(c) if matches!(c.local(), "stCxn" | "endCxn") => {
                    let new = c.attr("id").and_then(|id| ids.get(id)).cloned();
                    new.map(|new| c.set("id", new)).is_some()
                }
                _ => true,
            });
        }
    });
}

/// Moves a copy. One that was in a group, or got its place from the layout, is put where it was
/// drawn.
fn settle(shape: &mut Element, now: &ShapeBox, (dx, dy): (f32, f32)) {
    let own = match shape.local() {
        "graphicFrame" | "contentPart" => shape.child_mut("xfrm"),
        "grpSp" => shape.path_mut(&["grpSpPr", "xfrm"]),
        _ => shape.path_mut(&["spPr", "xfrm"]),
    };
    if now.parent.is_none()
        && let Some(xfrm) = own
        && xfrm.child("ext").is_some()
        && let Some(off) = xfrm.child_mut("off")
    {
        for (name, by) in [("x", dx), ("y", dy)] {
            if by != 0.0 {
                let at = f64::from(emu_attr(off, name)) + f64::from(by);
                off.set(name, format!("{:.0}", at * 12_700.0));
            }
        }
        return;
    }
    let is_group = shape.is("grpSp");
    if let Ok(xfrm) = xfrm_of(shape) {
        let rect = Rect::new(now.rect.x + dx, now.rect.y + dy, now.rect.w, now.rect.h);
        write_rect(xfrm, rect, is_group);
        if now.parent.is_some() {
            turn(xfrm, now.rotation);
            flip(xfrm, [Some(now.flip.0), Some(now.flip.1)]);
        }
    }
}

/// Office writes an embedded object twice: for old programs with a drawing on the slide, which a
/// shape does not bring along, and with a picture inside.
fn use_own_picture(e: &mut Element) {
    let is_old = |c: &Element| {
        c.is("AlternateContent")
            && c.child("Choice").and_then(|c| c.attr("Requires")) == Some("v")
            && c.child("Fallback").is_some_and(|f| f.find("pic").is_some())
    };
    e.walk_mut(&mut |e| {
        for node in &mut e.children {
            if let Node::Element(c) = node
                && is_old(c)
                && let Some(new) = c.child("Fallback").and_then(|f| f.elements().next())
            {
                *node = Node::Element(new.clone());
            }
        }
    });
}

struct Copied {
    old: String,
    node: Element,
    names: BTreeMap<String, String>,
    now: Option<ShapeBox>,
}

impl Editor<'_> {
    /// The deck a copy comes from when an operation names a file.
    fn other_deck(&mut self, args: &Args<'_>) -> Result<Option<Deck>, String> {
        let Some(path) = args.text("from_file")? else {
            return Ok(None);
        };
        if let Some(deck) = self.sources.get(path) {
            return Ok(Some(deck.clone()));
        }
        let bytes = self
            .files
            .get(path)
            .ok_or_else(|| format!("The file '{path}' was not found."))?;
        if is_compound_file(bytes) {
            return Err(format!(
                "'{path}' has the old .ppt format. Save it as .pptx first."
            ));
        }
        let deck = Deck::open(bytes).map_err(|e| format!("Cannot copy from '{path}': {e}"))?;
        self.sources.insert(path.to_owned(), deck.clone());
        Ok(Some(deck))
    }

    pub(super) fn copy_shapes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let other = self.other_deck(args)?;
        let is_other = other.is_some();
        // Ids belong to the deck that the shapes are in.
        let (deck, part, ids) = {
            let files = Files::new();
            let mut outside = other.map(|deck| Editor::new(deck, &files));
            let list = args.list("shapes")?;
            let found = match (&mut outside, list) {
                (Some(from), Some(list)) => from.shapes_at(args, list)?,
                (Some(from), None) => vec![from.shape(args)?],
                (None, Some(list)) => self.shapes_at(args, list)?,
                (None, None) => vec![self.shape(args)?],
            };
            let part = found.first().ok_or("'shapes' is empty.")?.0.clone();
            if found.iter().any(|(own, _)| *own != part) {
                return Err("The shapes must be on one slide.".into());
            }
            let from = outside.map_or_else(|| self.deck.clone(), |from| from.deck);
            let ids: Vec<String> = found.into_iter().map(|(_, id)| id).collect();
            (from, part, ids)
        };
        let target = match args.get("to_slide") {
            Some(value) => self.slide_at(value)?.1.part,
            None if is_other => {
                return Err("'to_slide' is required when copying from another file.".into());
            }
            None => part.clone(),
        };
        let at = (args.number("x")?, args.number("y")?);
        let new = self.bring_shapes(&deck, &part, &ids, &target, at)?;
        if args.text("ref")?.is_some() {
            let [(_, id)] = &new[..] else {
                return Err("'ref' can name one copy. Leave it out for several shapes.".into());
            };
            self.remember(args, Named::Shape(target.clone(), id.clone()))?;
        }
        let shapes = new
            .iter()
            .map(|(old, id)| {
                let mut placed = self.placed(&target, id)?;
                placed["copy_of"] = old.as_str().into();
                if let Some(placed) = placed.as_object_mut() {
                    placed.remove("slide");
                }
                Ok(placed)
            })
            .collect::<Result<Vec<Value>, String>>()?;
        Ok(json!({ "slide": self.slide_id(&target), "shapes": shapes }))
    }

    fn shapes_at(&self, args: &Args<'_>, list: &[Value]) -> Result<Vec<(String, String)>, String> {
        list.iter()
            .map(|value| self.shape_at(args, value))
            .collect()
    }

    pub(super) fn copy_slides(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let other = self.other_deck(args)?;
        let count = self.deck.slides()?.len();
        let (deck, mut slides) = match other {
            Some(deck) => {
                let files = Files::new();
                let from = Editor::new(deck, &files);
                let slides = from.slides(args)?;
                (from.deck, slides)
            }
            None => (self.deck.clone(), self.slides(args)?),
        };
        let mut seen = BTreeSet::new();
        slides.retain(|slide| seen.insert(slide.part.clone()));
        let after = if deck.package.is_same_file(&self.deck.package) {
            let order = self.deck.slides()?;
            order
                .iter()
                .rposition(|own| slides.contains(own))
                .map_or(count, |i| i + 1)
        } else {
            count
        };
        let position = match args.get("position") {
            Some(_) => self.position(args, "position", count)?,
            None => after,
        };
        let new = self.bring_slides(&deck, &slides, position)?;
        if args.text("ref")?.is_some() {
            let [slide] = &new[..] else {
                return Err("'ref' can name one copy. Leave it out for several slides.".into());
            };
            self.remember(args, Named::Slide(slide.part.clone()))?;
        }
        let out: Vec<Value> = slides
            .iter()
            .zip(&new)
            .enumerate()
            .map(|(i, (old, new))| {
                json!({ "slide": new.id, "position": position + i + 1, "copy_of": old.id })
            })
            .collect();
        Ok(json!({ "slides": out }))
    }

    fn check_form(&self, from: &Deck) -> Result<(), String> {
        if self.deck.package.is_strict() == from.package.is_strict() {
            return Ok(());
        }
        Err(
            "One of the two decks is saved as Strict Open XML. Save it as a normal .pptx first."
                .into(),
        )
    }

    /// The placeholders of the slide's layout that the slide does not use, and those it has but
    /// that are still empty, each with the shape's id.
    fn open_placeholders(&self, part: &str) -> Result<Vec<(Placeholder, Option<String>)>, String> {
        let chain = self.deck.chain(part)?;
        let Some((_, layout)) = &chain.layout else {
            return Ok(Vec::new());
        };
        let used: Vec<(Placeholder, String, bool)> = super::shape_paths(&chain.slide)
            .into_iter()
            .filter_map(|(id, path)| {
                let shape = at(shape_tree(&chain.slide)?, &path)?;
                Some((Placeholder::of(shape)?, id, is_empty(shape)))
            })
            .collect();
        Ok(shape_tree(layout)
            .into_iter()
            .flat_map(Element::elements)
            .filter_map(Placeholder::of)
            .filter_map(|own| match used.iter().find(|(p, ..)| *p == own) {
                None => Some((own, None)),
                Some((_, id, true)) => Some((own, Some(id.clone()))),
                Some(_) => None,
            })
            .collect())
    }

    /// Copies shapes of a slide of `from` onto `part`. Returns their ids there and here.
    fn bring_shapes(
        &mut self,
        from: &Deck,
        source: &str,
        ids: &[String],
        part: &str,
        (x, y): (Option<f32>, Option<f32>),
    ) -> Result<Vec<(String, String)>, String> {
        self.check_form(from)?;
        let is_same = self.deck.package.is_same_file(&from.package);
        let files = Files::new();
        let mut origin = Editor::new(from.clone(), &files);
        let boxes = origin.boxes(source)?;
        let picked = origin.outermost(source, ids)?;
        if picked.is_empty() {
            return Err("Those shapes are no longer there.".into());
        }
        let chain = origin.deck.chain(source)?;
        let tree = shape_tree(&chain.slide).ok_or("The slide has no shape list.")?;
        let mut open = if is_same && source == part {
            Vec::new()
        } else {
            self.open_placeholders(part)?
        };
        let mut copies = Vec::new();
        for (id, path) in &picked {
            let mut node = at(tree, path).ok_or("There is no such shape.")?.clone();
            let now = boxes.iter().find(|s| s.id == *id).cloned();
            // A title stays the title when its new slide has a place for one.
            let role = Placeholder::of(&node)
                .and_then(|own| open.iter().position(|(p, _)| *p == own))
                .filter(|_| x.is_none() && y.is_none());
            if let Some(i) = role {
                if let Some(empty) = open.remove(i).1 {
                    self.remove_shape(part, &empty)?;
                }
            } else {
                node.walk_mut(&mut |e| origin.detach(&chain, e));
            }
            let fill = (0..path.len())
                .rev()
                .filter_map(|end| at(tree, &path[..end]))
                .find_map(fill_of);
            if let Some(fill) = fill {
                for shape in versions(&mut node) {
                    take_fill(shape, fill);
                }
            }
            use_own_picture(&mut node);
            copies.push(Copied {
                old: id.clone(),
                node,
                names: names_at(&chain.slide.root, &path[..path.len() - 1]),
                now: now.filter(|_| role.is_none()),
            });
        }
        let shift = self.room_for(part, &copies, (x, y))?;
        let mut next = self.free_id(part)?;
        let mut numbers = HashMap::new();
        for copy in &mut copies {
            if let Some(now) = &copy.now {
                for shape in versions(&mut copy.node) {
                    settle(shape, now, shift);
                }
            }
            number(&mut copy.node, &mut next, &mut numbers, None);
        }
        let mut brought = Brought::default();
        let mut out = Vec::new();
        for mut copy in copies {
            reconnect(&mut copy.node, &numbers);
            let origin = Origin {
                deck: &origin.deck,
                part: source,
            };
            self.bring_links(&origin, part, &mut copy.node, &mut brought)?;
            self.bring_table_styles(origin.deck, &copy.node)?;
            let root = &self.root(part)?;
            carry_names(&mut copy.node, &copy.names, &chain.slide.root, root);
            let number = copy.old.split('#').next().unwrap_or_default();
            let new = numbers.get(number).cloned();
            let own = versions(&mut copy.node).into_iter().find_map(|e| {
                super::shapes::properties_of(e)
                    .ok()?
                    .attr("id")
                    .map(str::to_owned)
            });
            let id = own.or(new).ok_or("The shape has no name.")?;
            self.add(part, copy.node)?;
            // Another font may need another size.
            if !is_same || source != part {
                self.refit.insert((part.to_owned(), id.clone()));
            }
            out.push((copy.old, id));
        }
        self.bring_motion(from, source, part, &numbers)?;
        Ok(out)
    }

    /// How far copies move: to the place asked for, or away from shapes they would cover exactly.
    fn room_for(
        &self,
        part: &str,
        copies: &[Copied],
        (x, y): (Option<f32>, Option<f32>),
    ) -> Result<(f32, f32), String> {
        let placed: Vec<&ShapeBox> = copies.iter().filter_map(|c| c.now.as_ref()).collect();
        let Some(all) = union(placed.iter().map(|s| s.rect)) else {
            return Ok((0.0, 0.0));
        };
        if x.is_some() || y.is_some() {
            return Ok((x.map_or(0.0, |x| x - all.x), y.map_or(0.0, |y| y - all.y)));
        }
        let (w, h) = self.deck.size();
        let is_outside = all.x >= w || all.y >= h || all.x + all.w <= 0.0 || all.y + all.h <= 0.0;
        let (dx, dy) = if is_outside {
            ((w - all.w) / 2.0 - all.x, (h - all.h) / 2.0 - all.y)
        } else {
            (0.0, 0.0)
        };
        let there = self.boxes(part)?;
        let is_covered = |by: f32| {
            placed.iter().all(|s| {
                there.iter().any(|t| {
                    let near = |a: f32, b: f32| (a - b).abs() < 0.5;
                    t.kind == s.kind
                        && near(t.rect.x, s.rect.x + dx + by)
                        && near(t.rect.y, s.rect.y + dy + by)
                        && near(t.rect.w, s.rect.w)
                        && near(t.rect.h, s.rect.h)
                })
            })
        };
        let step = (0..200u8)
            .map(|n| f32::from(n) * STEP)
            .find(|by| !is_covered(*by))
            .unwrap_or(0.0);
        Ok((dx + step, dy + step))
    }

    /// Copies what an element links to and points it at the copies.
    fn bring_links(
        &mut self,
        from: &Origin<'_>,
        part: &str,
        e: &mut Element,
        brought: &mut Brought,
    ) -> Result<(), String> {
        let mut new = HashMap::new();
        let mut dead = BTreeSet::new();
        for id in link_ids(e) {
            let Some(rel) = from.deck.package.rel(from.part, &id) else {
                continue;
            };
            match self.bring_target(from.deck, &rel, brought)? {
                Some(target) => {
                    let link = self.link(part, &rel, &target)?;
                    if rel.is("diagramData") {
                        self.bring_drawing(from, part, &target, brought)?;
                    }
                    new.insert(id, link);
                }
                None => {
                    dead.insert(id);
                }
            }
        }
        drop_dead(e, &dead);
        e.walk_mut(&mut |e| {
            for (key, value) in &mut e.attrs {
                if key.contains(':')
                    && !key.starts_with("xmlns")
                    && let Some(link) = new.get(value)
                {
                    value.clone_from(link);
                }
            }
        });
        Ok(())
    }

    /// The part, or the address, that a copied link leads to. `None` when it leads nowhere.
    fn bring_target(
        &mut self,
        from: &Deck,
        rel: &Rel,
        brought: &mut Brought,
    ) -> Result<Option<String>, String> {
        if rel.external {
            return Ok(Some(rel.target.clone()));
        }
        if rel.is("slide") {
            if let Some(new) = brought.slides.get(&rel.target) {
                return Ok(Some(new.clone()));
            }
            // Within a deck, links go on to lead to the same slide.
            let is_there = self.deck.package.is_same_file(&from.package) && {
                let id = |deck: &Deck| -> Result<Option<String>, String> {
                    let slides = deck.slides()?;
                    Ok(slides
                        .into_iter()
                        .find(|s| s.part == rel.target)
                        .map(|s| s.id))
                };
                let own = id(&self.deck)?;
                own.is_some() && own == id(from)?
            };
            return Ok(is_there.then(|| rel.target.clone()));
        }
        if is_deck_part(rel) || !from.package.has(&rel.target) {
            return Ok(None);
        }
        self.bring_part(&from.package, &rel.target, brought)
            .map(Some)
    }

    /// Adds a link of the same kind as `rel`, or finds the one that is there.
    fn link(&mut self, part: &str, rel: &Rel, target: &str) -> Result<String, String> {
        let same = self
            .deck
            .package
            .rels(part)
            .into_iter()
            .find(|r| r.kind == rel.kind && r.external == rel.external && r.target == target);
        match same {
            Some(own) => Ok(own.id),
            None if rel.external => self.deck.package.relate_external(part, &rel.kind, target),
            None => self.deck.package.relate(part, &rel.kind, target),
        }
    }

    /// Copies a part with everything below it. Media is stored once.
    fn bring_part(
        &mut self,
        from: &Package,
        part: &str,
        brought: &mut Brought,
    ) -> Result<String, String> {
        if let Some(done) = brought.parts.get(part) {
            return Ok(done.clone());
        }
        let bytes = from.bytes(part)?;
        let kind = from.content_type(part);
        let (stem, extension) = part.rsplit_once('.').ok_or("A part has no file type.")?;
        let package = &mut self.deck.package;
        let target = if is_media(from, part) {
            if package.has(part) && package.bytes(part)? == bytes {
                brought.parts.insert(part.to_owned(), part.to_owned());
                return Ok(part.to_owned());
            }
            let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes)[..12]);
            format!("ppt/media/image-{digest}.{}", extension.to_lowercase())
        } else {
            let stem = stem.trim_end_matches(|c: char| c.is_ascii_digit());
            package.free_name(stem, extension)
        };
        brought.parts.insert(part.to_owned(), target.clone());
        if package.has(&target) {
            return Ok(target);
        }
        package.put_bytes(&target, bytes.to_vec());
        if let Some(kind) = kind {
            if is_media(from, part) {
                package.set_default_type(&extension.to_lowercase(), &kind)?;
            }
            package.set_content_type(&target, &kind)?;
        }
        for rel in from.rels(part) {
            let to = if rel.external {
                rel.target.clone()
            } else if is_deck_part(&rel) || !from.has(&rel.target) {
                continue;
            } else {
                self.bring_part(from, &rel.target, brought)?
            };
            self.deck.package.relate_as(&target, &rel, &to)?;
        }
        Ok(target)
    }

    /// SmartArt keeps a finished drawing beside its data. Only the data says where, by a link of
    /// the slide.
    fn bring_drawing(
        &mut self,
        from: &Origin<'_>,
        part: &str,
        data: &str,
        brought: &mut Brought,
    ) -> Result<(), String> {
        let doc = self.deck.package.xml(data)?;
        let old = doc.root.find("dataModelExt").and_then(|e| e.attr("relId"));
        let Some(rel) = old.and_then(|id| from.deck.package.rel(from.part, id)) else {
            return Ok(());
        };
        let Some(target) = self.bring_target(from.deck, &rel, brought)? else {
            return Ok(());
        };
        let link = self.link(part, &rel, &target)?;
        self.deck.package.edit(data)?.root.walk_mut(&mut |e| {
            if e.is("dataModelExt") {
                e.set("relId", link.clone());
            }
        });
        Ok(())
    }

    /// Copies the table styles that tables in `e` use and this deck does not have.
    fn bring_table_styles(&mut self, from: &Deck, e: &Element) -> Result<(), String> {
        let mut wanted = BTreeSet::new();
        e.walk(&mut |e| {
            if e.is("tableStyleId") {
                wanted.insert(e.text().trim().to_owned());
            }
        });
        if wanted.is_empty() || self.deck.package.is_same_file(&from.package) {
            return Ok(());
        }
        let Some(part) = from.package.related(&from.main, "tableStyles") else {
            return Ok(());
        };
        let styles = from.package.xml(&part)?;
        for style in styles.root.named("tblStyle") {
            if style.attr("styleId").is_some_and(|id| wanted.contains(id)) {
                let mut style = style.clone();
                let bare = Element::new("a:tblStyleLst")
                    .with(&[("xmlns:a", styles.root.attr("xmlns:a").unwrap_or_default())]);
                carry_names(
                    &mut style,
                    &names_at(&styles.root, &[]),
                    &styles.root,
                    &bare,
                );
                self.keep_table_style(style)?;
            }
        }
        Ok(())
    }

    /// Copies slides of `from` to a position in this deck.
    fn bring_slides(
        &mut self,
        from: &Deck,
        picked: &[SlideRef],
        position: usize,
    ) -> Result<Vec<SlideRef>, String> {
        self.check_form(from)?;
        if self.deck.slides()?.len() + picked.len() > MAX_PPTX_SLIDES {
            return Err(format!("A deck can have at most {MAX_PPTX_SLIDES} slides."));
        }
        let is_same = self.deck.package.is_same_file(&from.package);
        let files = Files::new();
        let mut origin = Editor::new(from.clone(), &files);
        let (w, h) = self.deck.size();
        let (old_w, old_h) = from.size();
        if (w - old_w).abs() > 0.5 || (h - old_h).abs() > 0.5 {
            let size: Map<String, Value> = [("width", w), ("height", h)]
                .into_iter()
                .map(|(key, v)| (key.to_owned(), v.into()))
                .collect();
            origin.set_slide_size(&Args::new(&size))?;
        }
        let mut brought = Brought::default();
        let mut new = Vec::new();
        // Slides can link to each other, so every name is needed first.
        for slide in picked {
            let part = self.deck.package.free_name("ppt/slides/slide", "xml");
            let doc = origin.deck.package.xml(&slide.part)?;
            self.deck.package.put_xml(&part, (*doc).clone());
            self.deck.package.set_content_type(&part, SLIDE_TYPE)?;
            brought.slides.insert(slide.part.clone(), part.clone());
            new.push(part);
        }
        for (slide, part) in picked.iter().zip(&new) {
            self.bring_slide(&mut origin, &slide.part, part, &mut brought)?;
            if is_same {
                let pending: Vec<_> = self
                    .refit
                    .iter()
                    .filter(|(own, _)| *own == slide.part)
                    .map(|(_, id)| (part.clone(), id.clone()))
                    .collect();
                self.refit.extend(pending);
            } else {
                let doc = self.deck.package.xml(part)?;
                for (id, _) in super::shape_paths(&doc) {
                    self.refit.insert((part.clone(), id));
                }
            }
        }
        new.into_iter()
            .enumerate()
            .map(|(i, part)| {
                let id = self.list_slide(&part, position + i)?;
                Ok(SlideRef { id, part })
            })
            .collect()
    }

    /// Fills a new slide part with what belongs to the slide it is a copy of.
    fn bring_slide(
        &mut self,
        origin: &mut Editor<'_>,
        source: &str,
        part: &str,
        brought: &mut Brought,
    ) -> Result<(), String> {
        let mut doc = (*origin.deck.package.xml(source)?).clone();
        let layout = self.layout_for(&origin.deck, source, brought)?;
        if origin.deck.layout_of(source).as_deref() != Some(layout.as_str())
            || !self.deck.package.is_same_file(&origin.deck.package)
        {
            self.fit_placeholders(origin, source, &mut doc, &layout)?;
        }
        let mut dead = BTreeSet::new();
        let mut has_layout = false;
        // Read after the placeholders, which may have needed links of their own.
        for rel in origin.deck.package.rels(source) {
            // Comments belong to the discussion of the first slide.
            if rel.is("comments") {
                continue;
            }
            let target = if rel.is("slideLayout") && !rel.external {
                has_layout = true;
                Some(layout.clone())
            } else if rel.is("notesSlide") && !rel.external {
                self.bring_notes(&origin.deck, &rel.target, part, brought)?
            } else {
                self.bring_target(&origin.deck, &rel, brought)?
            };
            match target {
                Some(target) => self.deck.package.relate_as(part, &rel, &target)?,
                None => {
                    dead.insert(rel.id);
                }
            }
        }
        if !has_layout {
            self.deck.package.relate(part, "slideLayout", &layout)?;
        }
        drop_dead(&mut doc.root, &dead);
        self.bring_table_styles(&origin.deck, &doc.root)?;
        self.deck.package.put_xml(part, doc);
        Ok(())
    }

    fn bring_notes(
        &mut self,
        from: &Deck,
        source: &str,
        slide: &str,
        brought: &mut Brought,
    ) -> Result<Option<String>, String> {
        if !from.package.has(source) {
            return Ok(None);
        }
        let mut doc = (*from.package.xml(source)?).clone();
        let main = self.deck.main.clone();
        let master = match self.deck.package.related(&main, "notesMaster") {
            Some(master) => master,
            None => self.new_notes_master()?,
        };
        let part = self
            .deck
            .package
            .free_name("ppt/notesSlides/notesSlide", "xml");
        self.deck.package.put_xml(&part, doc.clone());
        self.deck.package.set_content_type(&part, NOTES_TYPE)?;
        let mut dead = BTreeSet::new();
        for rel in from.package.rels(source) {
            let target = if rel.is("slide") {
                Some(slide.to_owned())
            } else if rel.is("notesMaster") {
                Some(master.clone())
            } else {
                self.bring_target(from, &rel, brought)?
            };
            match target {
                Some(target) => self.deck.package.relate_as(&part, &rel, &target)?,
                None => {
                    dead.insert(rel.id);
                }
            }
        }
        drop_dead(&mut doc.root, &dead);
        self.deck.package.put_xml(&part, doc);
        Ok(Some(part))
    }

    /// The layout of this deck for a slide of another one: the one with the same name, else one of
    /// the same type, else a copy of the slide's own.
    fn layout_for(
        &mut self,
        from: &Deck,
        slide: &str,
        brought: &mut Brought,
    ) -> Result<String, String> {
        let layouts = self.deck.layouts();
        let Some(source) = from.layout_of(slide) else {
            let first = layouts.into_iter().next();
            return first
                .map(|(part, _)| part)
                .ok_or("The deck has no layouts.".into());
        };
        if let Some(done) = brought.layouts.get(&source) {
            return Ok(done.clone());
        }
        let wanted = Facts::of(from, &source);
        let there: Vec<(String, Facts)> = layouts
            .into_iter()
            .map(|(part, _)| {
                let facts = Facts::of(&self.deck, &part);
                (part, facts)
            })
            .collect();
        let is_own = self.deck.package.is_same_file(&from.package);
        let find = |matches: &dyn Fn(&str, &Facts) -> bool| {
            there.iter().find(|(part, f)| matches(part, f))
        };
        let found = find(&|part, _| is_own && part == source)
            .or_else(|| find(&|_, f| f.name.is_some() && *f == wanted))
            .or_else(|| find(&|_, f| f.name.is_some() && f.name == wanted.name))
            .or_else(|| find(&|_, f| f.kind.is_some() && f.kind == wanted.kind))
            .map(|(part, _)| part.clone());
        let layout = match found {
            Some(part) => part,
            None => self.bring_layout(from, &source, brought)?,
        };
        brought.layouts.insert(source, layout.clone());
        Ok(layout)
    }

    /// Adds a layout of another deck under this deck's master, whose colors and fonts it takes on.
    fn bring_layout(
        &mut self,
        from: &Deck,
        source: &str,
        brought: &mut Brought,
    ) -> Result<String, String> {
        let main = self.deck.main.clone();
        let first = self.deck.layouts().into_iter().next();
        let master = first
            .and_then(|(layout, _)| self.deck.package.related(&layout, "slideMaster"))
            .or_else(|| self.deck.package.related(&main, "slideMaster"))
            .ok_or("The deck has no slide master.")?;
        let mut doc = (*from.package.xml(source)?).clone();
        let part = self
            .deck
            .package
            .free_name("ppt/slideLayouts/slideLayout", "xml");
        self.deck.package.put_xml(&part, doc.clone());
        self.deck.package.set_content_type(
            &part,
            "application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml",
        )?;
        let mut dead = BTreeSet::new();
        for rel in from.package.rels(source) {
            let target = if rel.is("slideMaster") {
                Some(master.clone())
            } else {
                self.bring_target(from, &rel, brought)?
            };
            match target {
                Some(target) => self.deck.package.relate_as(&part, &rel, &target)?,
                None => {
                    dead.insert(rel.id);
                }
            }
        }
        drop_dead(&mut doc.root, &dead);
        self.deck.package.put_xml(&part, doc);

        // Masters and layouts share one series of numbers.
        let mut highest = FIRST_LAYOUT_ID;
        let mut parts = vec![main.clone()];
        parts.extend(
            self.deck
                .package
                .rels(&main)
                .into_iter()
                .filter(|r| r.is("slideMaster"))
                .map(|r| r.target),
        );
        for owner in &parts {
            self.deck.package.xml(owner)?.root.walk(&mut |e| {
                if matches!(e.local(), "sldMasterId" | "sldLayoutId")
                    && let Some(id) = e.attr("id").and_then(|id| id.parse::<u32>().ok())
                {
                    highest = highest.max(id);
                }
            });
        }
        let id = highest
            .checked_add(1)
            .ok_or("The deck has no layout numbers left.")?;
        let link = self.deck.package.relate(&master, "slideLayout", &part)?;
        self.root(&master)?
            .ensure("p:sldLayoutIdLst", &["cSld", "clrMap"])
            .push(Element::new("p:sldLayoutId").with(&[("id", &id.to_string()), ("r:id", &link)]));
        Ok(part)
    }

    /// Fits a copied slide's placeholders to its new layout. Content without a place there becomes
    /// an ordinary shape that looks the same.
    fn fit_placeholders(
        &self,
        origin: &mut Editor<'_>,
        source: &str,
        doc: &mut XmlDoc,
        layout: &str,
    ) -> Result<(), String> {
        let target = self.deck.package.xml(layout)?;
        let (footers, wanted): (Vec<_>, Vec<_>) = shape_tree(&target)
            .into_iter()
            .flat_map(Element::elements)
            .filter_map(|e| Some((Placeholder::of(e)?, e.clone())))
            .partition(|(p, _)| is_footer(&p.kind));
        let boxes = origin.boxes(source)?;
        let chain = origin.deck.chain(source)?;
        let Some(tree) = doc.root.path_mut(&["cSld", "spTree"]) else {
            return Ok(());
        };
        let (bottom, olds): (Vec<_>, Vec<_>) = tree
            .children
            .iter()
            .enumerate()
            .filter_map(|(i, n)| Some((i, Placeholder::of(element_at(n)?)?)))
            .partition(|(_, p)| is_footer(&p.kind));
        let pairs = pair(&olds, &wanted);
        let mut gone = Vec::new();
        for (i, own) in olds.iter().chain(&bottom) {
            let Some(Node::Element(e)) = tree.children.get_mut(*i) else {
                continue;
            };
            let role = if is_footer(&own.kind) {
                footers.iter().find(|(p, _)| p.kind == own.kind)
            } else {
                pairs.get(i).map(|i| &wanted[*i])
            };
            if let Some((new, shape)) = role {
                if new != own {
                    take_role(e, shape)?;
                }
                continue;
            }
            if is_empty(e) {
                gone.push(*i);
                continue;
            }
            let id = label_id(e);
            origin.detach(&chain, e);
            if let Some(now) = boxes.iter().find(|s| Some(&s.id) == id.as_ref()) {
                pin(e, now.rect)?;
            }
        }
        for i in gone.into_iter().rev() {
            tree.children.remove(i);
        }
        Ok(())
    }
}

fn label_id(shape: &Element) -> Option<String> {
    crate::slides::deck::non_visual(shape)?
        .child("cNvPr")?
        .attr("id")
        .map(str::to_owned)
}
