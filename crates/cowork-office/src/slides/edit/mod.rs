//! Changes to a presentation, described as a list of operations.
//!
//! Every operation works on the XML that is already there, so anything this code does not know
//! stays in the file. All lengths are in points.

mod args;
mod arrange;
mod charts;
mod clip;
mod inherit;
mod lines;
mod look;
mod media;
mod motion;
mod pages;
mod shapes;
mod tables;
mod typing;
mod words;

use std::collections::{BTreeSet, HashMap};

use serde_json::{Map, Value, json};

pub(super) use self::args::{Args, color_element};
pub use self::clip::Clip;
pub(super) use self::motion::Repeat;
pub(super) use self::pages::{THEME_TYPE, TREE_HEAD, XMLNS, part_with};
pub(super) use self::shapes::to_emu;
pub use self::typing::Source;

use super::deck::{Deck, Placeholder, SlideRef};
use super::draw::{DrawOptions, ShapeBox, can_draw, shape_id};
use super::motion::sound::STOP;
use super::text::Fit;
use super::xml::{Element, Node, XmlDoc};
use crate::render::Rect;

/// Operations in one batch.
const MAX_OPERATIONS: usize = 1_000;

/// Every operation, for messages and tool descriptions.
pub const OPERATIONS: &[&str] = &[
    "add_slide",
    "duplicate_slide",
    "copy_slides",
    "delete_slide",
    "move_slide",
    "set_layout",
    "hide_slide",
    "set_notes",
    "set_background",
    "set_transition",
    "add_animation",
    "change_animation",
    "move_animation",
    "remove_animation",
    "set_footer",
    "set_text",
    "format_text",
    "replace_text",
    "add_text_box",
    "add_shape",
    "add_line",
    "add_picture",
    "replace_picture",
    "add_media",
    "set_media",
    "add_table",
    "set_table_cells",
    "insert_table_rows",
    "delete_table_rows",
    "insert_table_columns",
    "delete_table_columns",
    "merge_table_cells",
    "add_chart",
    "set_chart_data",
    "set_position",
    "format_shape",
    "order_shape",
    "duplicate_shape",
    "copy_shapes",
    "delete_shape",
    "align_shapes",
    "distribute_shapes",
    "group_shapes",
    "ungroup_shapes",
    "set_alt_text",
    "set_slide_size",
    "set_theme_colors",
    "set_theme_fonts",
];

#[derive(Debug, Clone)]
enum Named {
    Slide(String),
    Shape(String, String),
}

/// Pictures, media, and decks an operation may use, by the path the operation names.
pub type Files = HashMap<String, Vec<u8>>;

pub(super) struct Editor<'a> {
    pub deck: Deck,
    /// How it was before the first operation.
    first: Deck,
    files: &'a Files,
    /// Decks from `files` that operations copied from.
    sources: HashMap<String, Deck>,
    names: HashMap<String, Named>,
    /// Shapes whose text or size changed, by slide part and shape id.
    refit: BTreeSet<(String, String)>,
    /// The new ids of shapes that shared theirs, by slide part and former id.
    renamed: HashMap<(String, String), String>,
    /// Those the answer to this operation has to mention.
    unsaid: Vec<(String, String, String)>,
    /// Shapes by slide part, as they were before the first of them moved.
    before: HashMap<String, Vec<ShapeBox>>,
}

/// The pictures, sounds, and decks that operations, or the outline of a new deck, name.
pub fn file_paths(value: &Value) -> Vec<String> {
    fn collect(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Array(list) => list.iter().for_each(|v| collect(v, out)),
            Value::Object(map) => {
                let op = map.get("op").and_then(Value::as_str);
                let is_animation = matches!(op, Some("add_animation" | "change_animation"));
                for (key, value) in map {
                    let is_file = |value: &str| match key.as_str() {
                        // The path of an animation is a line on the slide.
                        "path" => !is_animation,
                        "picture" | "poster" | "from_file" => true,
                        "sound" => op.is_some() && !matches!(value, "none" | STOP),
                        "captions" => op.is_some() && value != "none",
                        _ => false,
                    };
                    match value.as_str() {
                        Some(path) if is_file(path) => {
                            if !out.iter().any(|p| p == path) {
                                out.push(path.to_owned());
                            }
                        }
                        _ => collect(value, out),
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(value, &mut out);
    out
}

impl Deck {
    /// Applies operations in order. When one fails nothing changes. Returns what each one did.
    pub fn edit(&mut self, operations: &[Value], files: &Files) -> Result<Vec<Value>, String> {
        if operations.len() > MAX_OPERATIONS {
            return Err(format!(
                "One call takes at most {MAX_OPERATIONS} operations. Split them up."
            ));
        }
        self.check_unsigned()?;
        let mut editor = Editor::new(self.clone(), files);
        let mut changes = Vec::new();
        for (index, operation) in operations.iter().enumerate() {
            let map = operation
                .as_object()
                .ok_or_else(|| format!("Operation {} must be an object.", index + 1))?;
            let name = map
                .get("op")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("Operation {} needs an 'op' field.", index + 1))?;
            let done = editor
                .apply(name, map)
                .map_err(|e| format!("Operation {} ({name}): {e}", index + 1))?;
            changes.push(done);
        }
        editor.fit_text();
        *self = editor.deck;
        Ok(changes)
    }

    /// Refuses a presentation that no edit can be saved in.
    pub fn check_unsigned(&self) -> Result<(), String> {
        if self.package.is_signed() {
            return Err(
                "This presentation is digitally signed, and any change would break the signature. Remove the signature in PowerPoint first."
                    .into(),
            );
        }
        Ok(())
    }
}

/// The operation's own name in its answer, with the fields it adds.
fn answer(op: &str, fields: Value) -> Value {
    let mut out = Map::new();
    out.insert("op".into(), op.into());
    if let Value::Object(fields) = fields {
        out.extend(fields);
    }
    Value::Object(out)
}

/// Where a shape sits in a slide's XML: child positions from `p:spTree` down.
type ShapePath = Vec<usize>;

fn element_at(node: &Node) -> Option<&Element> {
    match node {
        Node::Element(e) => Some(e),
        _ => None,
    }
}

/// The branch of `mc:AlternateContent` that is drawn.
fn branch_of(e: &Element) -> Option<usize> {
    let find = |name: &str| {
        e.children
            .iter()
            .position(|n| element_at(n).is_some_and(|c| c.is(name)))
    };
    let choice = find("Choice").filter(|i| element_at(&e.children[*i]).is_some_and(can_draw));
    choice.or_else(|| find("Fallback"))
}

/// Every shape on a slide with its id, in drawing order. Ids match the ones drawing reports.
pub(super) fn shape_paths(doc: &XmlDoc) -> Vec<(String, ShapePath)> {
    fn visit(
        tree: &Element,
        path: &mut ShapePath,
        seen: &mut HashMap<String, usize>,
        out: &mut Vec<(String, ShapePath)>,
    ) {
        for (i, node) in tree.children.iter().enumerate() {
            let Some(e) = element_at(node) else { continue };
            path.push(i);
            match e.local() {
                "AlternateContent" => {
                    if let Some(branch) = branch_of(e)
                        && let Some(inner) = element_at(&e.children[branch])
                    {
                        path.push(branch);
                        visit(inner, path, seen, out);
                        path.pop();
                    }
                }
                "sp" | "pic" | "cxnSp" | "grpSp" | "graphicFrame" => {
                    let own = super::deck::non_visual(e)
                        .and_then(|n| n.child("cNvPr"))
                        .and_then(|p| p.attr("id"))
                        .unwrap_or("0");
                    out.push((shape_id(own, seen), path.clone()));
                    if e.is("grpSp") {
                        visit(e, path, seen, out);
                    }
                }
                _ => {}
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    if let Some(tree) = super::deck::shape_tree(doc) {
        visit(tree, &mut Vec::new(), &mut HashMap::new(), &mut out);
    }
    out
}

fn at<'a>(tree: &'a Element, path: &[usize]) -> Option<&'a Element> {
    path.iter()
        .try_fold(tree, |e, i| element_at(e.children.get(*i)?))
}

/// The shape at a path from [`shape_paths`].
pub(super) fn element_of<'a>(doc: &'a XmlDoc, path: &[usize]) -> Option<&'a Element> {
    at(super::deck::shape_tree(doc)?, path)
}

fn at_mut<'a>(tree: &'a mut Element, path: &[usize]) -> Option<&'a mut Element> {
    path.iter()
        .try_fold(tree, |e, i| match e.children.get_mut(*i)? {
            Node::Element(e) => Some(e),
            _ => None,
        })
}

const NAMESPACES: [(&str, &str, &str); 3] = [
    (
        "a",
        "http://schemas.openxmlformats.org/drawingml/2006/main",
        "http://purl.oclc.org/ooxml/drawingml/main",
    ),
    (
        "r",
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        "http://purl.oclc.org/ooxml/officeDocument/relationships",
    ),
    (
        "p",
        "http://schemas.openxmlformats.org/presentationml/2006/main",
        "http://purl.oclc.org/ooxml/presentationml/main",
    ),
];

/// Makes sure the prefixes new elements use mean what they should in this part.
fn declare(root: &mut Element) -> Result<(), String> {
    let strict = root
        .attrs
        .iter()
        .any(|(key, value)| key.starts_with("xmlns") && value.contains("purl.oclc.org"));
    for (prefix, transitional, strict_uri) in NAMESPACES {
        let key = format!("xmlns:{prefix}");
        let found = root.attrs.iter().find(|(k, _)| *k == key);
        match found.map(|(_, uri)| uri.as_str()) {
            Some(uri) if uri == transitional || uri == strict_uri => {}
            Some(_) => return Err("This file uses unusual XML names and cannot be edited.".into()),
            None => root.set(&key, if strict { strict_uri } else { transitional }),
        }
    }
    Ok(())
}

impl<'a> Editor<'a> {
    pub fn new(deck: Deck, files: &'a Files) -> Self {
        Self {
            first: deck.clone(),
            deck,
            files,
            sources: HashMap::new(),
            names: HashMap::new(),
            refit: BTreeSet::new(),
            renamed: HashMap::new(),
            unsaid: Vec::new(),
            before: HashMap::new(),
        }
    }

    pub fn apply(&mut self, name: &str, map: &Map<String, Value>) -> Result<Value, String> {
        let args = Args::new(map);
        args.skip("op");
        // Shapes that move together count as one step for the lines between them.
        if name != "set_position" {
            self.follow()?;
        }
        let mut done = match name {
            "add_slide" => self.add_slide(&args),
            "duplicate_slide" => self.duplicate_slide(&args),
            "copy_slides" => self.copy_slides(&args),
            "delete_slide" => self.delete_slide(&args),
            "move_slide" => self.move_slide(&args),
            "set_layout" => self.set_layout(&args),
            "hide_slide" => self.hide_slide(&args),
            "set_notes" => self.set_notes(&args),
            "set_background" => self.set_background(&args),
            "set_transition" => self.set_transition(&args),
            "add_animation" => self.add_animation(&args),
            "change_animation" => self.change_animation(&args),
            "move_animation" => self.move_animation(&args),
            "remove_animation" => self.remove_animation(&args),
            "set_footer" => self.set_footer(&args),
            "set_text" => self.set_text(&args),
            "format_text" => self.format_text(&args),
            "replace_text" => self.replace_text(&args),
            "add_text_box" => self.add_text_box(&args),
            "add_shape" => self.add_shape(&args),
            "add_line" => self.add_line(&args),
            "add_picture" => self.add_picture(&args),
            "replace_picture" => self.replace_picture(&args),
            "add_media" => self.add_media(&args),
            "set_media" => self.set_media(&args),
            "add_table" => self.add_table(&args),
            "set_table_cells" => self.set_table_cells(&args),
            "insert_table_rows" => self.insert_table_rows(&args),
            "delete_table_rows" => self.delete_table_rows(&args),
            "insert_table_columns" => self.insert_table_columns(&args),
            "delete_table_columns" => self.delete_table_columns(&args),
            "merge_table_cells" => self.merge_table_cells(&args),
            "add_chart" => self.add_chart(&args),
            "set_chart_data" => self.set_chart_data(&args),
            "set_position" => self.set_position(&args),
            "format_shape" => self.format_shape(&args),
            "order_shape" => self.order_shape(&args),
            "duplicate_shape" => self.duplicate_shape(&args),
            "copy_shapes" => self.copy_shapes(&args),
            "delete_shape" => self.delete_shape(&args),
            "align_shapes" => self.align_shapes(&args),
            "distribute_shapes" => self.distribute_shapes(&args),
            "group_shapes" => self.group_shapes(&args),
            "ungroup_shapes" => self.ungroup_shapes(&args),
            "set_alt_text" => self.set_alt_text(&args),
            "set_slide_size" => self.set_slide_size(&args),
            "set_theme_colors" => self.set_theme_colors(&args),
            "set_theme_fonts" => self.set_theme_fonts(&args),
            _ => {
                return Err(format!(
                    "There is no such operation. Use one of: {}.",
                    OPERATIONS.join(", ")
                ));
            }
        }?;
        args.finish()?;
        let renamed: Map<String, Value> = std::mem::take(&mut self.unsaid)
            .into_iter()
            .filter(|(part, _, new)| self.path_of(part, new).is_ok())
            .map(|(_, old, new)| (old, new.into()))
            .collect();
        if !renamed.is_empty() {
            done["new_ids"] = renamed.into();
        }
        Ok(answer(name, done))
    }

    /// Remembers `ref` so that later operations can use what this one made.
    fn remember(&mut self, args: &Args<'_>, named: Named) -> Result<(), String> {
        if let Some(name) = args.text("ref")?
            && self.names.insert(name.to_owned(), named).is_some()
        {
            return Err(format!("The ref '{name}' is used twice."));
        }
        Ok(())
    }

    fn slide_at(&self, value: &Value) -> Result<(usize, SlideRef), String> {
        let slides = self.deck.slides()?;
        let by_part = |part: &str| slides.iter().position(|s| s.part == part);
        let count = slides.len();
        let by_number = |n: u64| {
            usize::try_from(n)
                .ok()
                .and_then(|n| n.checked_sub(1))
                .filter(|i| *i < count)
                .ok_or_else(|| format!("There is no slide {n}. The deck has {count}."))
        };
        let index = match value {
            Value::Number(n) => by_number(n.as_u64().ok_or("'slide' must be 1 or more.")?)?,
            Value::String(text) => {
                let text = text.trim();
                match self.names.get(text) {
                    Some(Named::Slide(part) | Named::Shape(part, _)) => by_part(part),
                    None => slides.iter().position(|s| s.id == text),
                }
                .map_or_else(
                    || match text.parse() {
                        Ok(n) => by_number(n),
                        Err(_) => Err(format!(
                            "There is no slide '{text}'. Use an id from slides_read such as 's256', or a position such as 3."
                        )),
                    },
                    Ok,
                )?
            }
            _ => return Err("'slide' must be a slide id or a position.".into()),
        };
        Ok((index, slides[index].clone()))
    }

    fn slide(&self, args: &Args<'_>) -> Result<(usize, SlideRef), String> {
        self.slide_at(args.need("slide")?)
    }

    /// The slides an operation works on: one, a list, or all of them.
    fn slides(&self, args: &Args<'_>) -> Result<Vec<SlideRef>, String> {
        if args.flag("all")? == Some(true) {
            return self.deck.slides();
        }
        if let Some(list) = args.get("slides") {
            let list = list.as_array().ok_or("'slides' must be a list.")?;
            return list
                .iter()
                .map(|value| self.slide_at(value).map(|(_, slide)| slide))
                .collect();
        }
        Ok(vec![self.slide(args)?.1])
    }

    /// The slide part and id of a shape named by `value`.
    fn shape_at(&self, args: &Args<'_>, value: &Value) -> Result<(String, String), String> {
        let id = match value {
            Value::Number(n) => n.to_string(),
            Value::String(text) => text.trim().to_owned(),
            _ => return Err("'shape' must be a shape id from slides_read.".into()),
        };
        if let Some(named) = self.names.get(&id) {
            let Named::Shape(part, id) = named else {
                return Err(format!("'{id}' names a slide, not a shape."));
            };
            args.skip("slide");
            return Ok((part.clone(), id.clone()));
        }
        let (index, slide) = self.slide(args)?;
        let id = self.id_now(&slide.part, &id);
        let doc = self.deck.package.xml(&slide.part)?;
        let shapes = shape_paths(&doc);
        if !shapes.iter().any(|(own, _)| *own == id) {
            let known: Vec<&str> = shapes.iter().map(|(id, _)| id.as_str()).take(60).collect();
            return Err(format!(
                "Slide {} has no shape '{id}'. Its shapes are: {}.",
                index + 1,
                known.join(", ")
            ));
        }
        Ok((slide.part, id))
    }

    fn shape(&self, args: &Args<'_>) -> Result<(String, String), String> {
        self.shape_at(args, args.need("shape")?)
    }

    /// The id of a shape that was known as `id` when the batch began.
    fn id_now(&self, part: &str, id: &str) -> String {
        let renamed = self.renamed.get(&(part.to_owned(), id.to_owned()));
        renamed.map_or(id, String::as_str).to_owned()
    }

    /// Gives shapes that share a number with this one, or with a shape in it, numbers of their own.
    /// The ids of the others count repeats, so they would change when this one goes or moves.
    /// Returns the shape's id from now on.
    fn own_ids(&mut self, part: &str, id: &str) -> Result<String, String> {
        let id = self.id_now(part, id);
        let mut shared = Vec::new();
        self.peek(part, &id)?.walk(&mut |e| {
            if e.is("cNvPr") {
                shared.extend(e.attr("id").map(str::to_owned));
            }
        });
        let doc = self.deck.package.xml(part)?;
        let mut free = self.free_id(part)?..;
        for (old, path) in shape_paths(&doc) {
            let Some((own, _)) = old
                .split_once('#')
                .filter(|(n, _)| shared.iter().any(|s| s == n))
            else {
                continue;
            };
            let new = free.next().unwrap_or(u32::MAX).to_string();
            self.change_at(part, &path, own, |shape| {
                shapes::properties_of(shape)?.set("id", new.clone());
                Ok(())
            })?;
            let key = (part.to_owned(), old);
            if self.refit.remove(&key) {
                self.refit.insert((key.0.clone(), new.clone()));
            }
            for named in self.names.values_mut() {
                if let Named::Shape(p, id) = named
                    && (&*p, &*id) == (&key.0, &key.1)
                {
                    id.clone_from(&new);
                }
            }
            self.unsaid
                .push((key.0.clone(), key.1.clone(), new.clone()));
            self.renamed.insert(key, new);
        }
        Ok(self.id_now(part, &id))
    }

    fn path_of(&self, part: &str, id: &str) -> Result<ShapePath, String> {
        let doc = self.deck.package.xml(part)?;
        shape_paths(&doc)
            .into_iter()
            .find(|(own, _)| own == id)
            .map(|(_, path)| path)
            .ok_or_else(|| format!("There is no shape '{id}'."))
    }

    /// A copy of a shape's XML, for looking at.
    fn peek(&self, part: &str, id: &str) -> Result<Element, String> {
        let path = self.path_of(part, id)?;
        let doc = self.deck.package.xml(part)?;
        super::deck::shape_tree(&doc)
            .and_then(|tree| at(tree, &path))
            .cloned()
            .ok_or_else(|| format!("There is no shape '{id}'."))
    }

    fn root(&mut self, part: &str) -> Result<&mut Element, String> {
        let root = &mut self.deck.package.edit(part)?.root;
        declare(root)?;
        Ok(root)
    }

    fn tree(&mut self, part: &str) -> Result<&mut Element, String> {
        self.root(part)?
            .path_mut(&["cSld", "spTree"])
            .ok_or_else(|| "The slide has no shape list.".into())
    }

    /// Changes one shape. A copy kept for older programs gets the same change where it can.
    fn change<R>(
        &mut self,
        part: &str,
        id: &str,
        work: impl FnMut(&mut Element) -> Result<R, String>,
    ) -> Result<R, String> {
        let path = self.path_of(part, id)?;
        let number = id.split('#').next().unwrap_or(id);
        self.change_at(part, &path, number, work)
    }

    /// The same for the shape at `path`, whose number in the file is `number`.
    fn change_at<R>(
        &mut self,
        part: &str,
        path: &[usize],
        number: &str,
        mut work: impl FnMut(&mut Element) -> Result<R, String>,
    ) -> Result<R, String> {
        let tree = self.tree(part)?;
        let missing = || format!("There is no shape '{number}'.");
        let done = work(at_mut(tree, path).ok_or_else(missing)?)?;
        // `[.., AlternateContent, branch, shape]`: look for the same shape in the other branch.
        if let [parents @ .., branch, _] = path
            && let Some(outer) = at_mut(tree, parents)
            && outer.is("AlternateContent")
        {
            for (i, node) in outer.children.iter_mut().enumerate() {
                let Node::Element(other) = node else { continue };
                if i == *branch {
                    continue;
                }
                for e in other.elements_mut() {
                    let same = super::deck::non_visual(e)
                        .and_then(|n| n.child("cNvPr"))
                        .and_then(|p| p.attr("id"))
                        == Some(number);
                    if same {
                        // A fallback is often a plain picture that this change does not suit.
                        let _ = work(e);
                    }
                }
            }
        }
        Ok(done)
    }

    /// Shapes as they are drawn now.
    pub fn boxes(&self, part: &str) -> Result<Vec<ShapeBox>, String> {
        let options = DrawOptions {
            prompts: true,
            ..DrawOptions::default()
        };
        Ok(self.deck.draw(part, 1, options)?.shapes)
    }

    fn drawn(&self, part: &str, id: &str) -> Result<ShapeBox, String> {
        self.boxes(part)?
            .into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("The shape '{id}' is hidden or has no size."))
    }

    fn free_id(&self, part: &str) -> Result<u32, String> {
        let doc = self.deck.package.xml(part)?;
        let mut highest = 1u32;
        doc.root.walk(&mut |e| {
            if e.is("cNvPr")
                && let Some(id) = e.attr("id").and_then(|id| id.parse::<u32>().ok())
            {
                highest = highest.max(id);
            }
        });
        highest
            .checked_add(1)
            .filter(|id| *id < i32::MAX as u32)
            .ok_or_else(|| "The slide has no shape numbers left.".into())
    }

    /// Adds a shape on top of the others and returns its id.
    fn add(&mut self, part: &str, shape: Element) -> Result<String, String> {
        let id = super::deck::non_visual(&shape)
            .and_then(|n| n.child("cNvPr"))
            .and_then(|p| p.attr("id"))
            .unwrap_or_default()
            .to_owned();
        let tree = self.tree(part)?;
        // Extensions stay last.
        let end = tree
            .children
            .iter()
            .position(|n| element_at(n).is_some_and(|e| e.is("extLst")))
            .unwrap_or(tree.children.len());
        tree.children.insert(end, Node::Element(shape));
        Ok(id)
    }

    fn slide_id(&self, part: &str) -> String {
        self.deck
            .slides()
            .ok()
            .and_then(|slides| slides.into_iter().find(|s| s.part == part))
            .map(|s| s.id)
            .unwrap_or_default()
    }

    /// The place and id of the placeholder that a new table or chart replaces.
    fn taken(&mut self, part: &str, args: &Args<'_>) -> Result<Option<(Rect, String)>, String> {
        let Some(name) = args.text("placeholder")? else {
            return Ok(None);
        };
        let missing = |_| format!("There is no placeholder '{name}' on this slide.");
        let id = self.own_ids(part, name).map_err(missing)?;
        let rect = self.drawn(part, &id).map_err(missing)?.rect;
        Ok(Some((rect, id)))
    }

    /// What an operation on one shape reports: where it is now.
    fn placed(&self, part: &str, id: &str) -> Result<Value, String> {
        let mut out = json!({ "slide": self.slide_id(part), "shape": id });
        if let Some(shape) = self.boxes(part)?.into_iter().find(|s| s.id == id) {
            let round = |v: f32| (f64::from(v) * 10.0).round() / 10.0;
            out["x"] = round(shape.rect.x).into();
            out["y"] = round(shape.rect.y).into();
            out["width"] = round(shape.rect.w).into();
            out["height"] = round(shape.rect.h).into();
        }
        Ok(out)
    }

    /// Shrinks text, or grows shapes, whose own settings ask for it, and then moves lines along.
    /// The changes stand without this, so a shape that cannot be fitted keeps its size.
    pub fn fit_text(&mut self) {
        for (part, id) in std::mem::take(&mut self.refit) {
            // Later operations may have removed the shape.
            if self.deck.package.has(&part) && self.path_of(&part, &id).is_ok() {
                let _ = self.fit_one(&part, &id);
                let _ = self.follow_text(&part, &id);
            }
        }
        let _ = self.follow();
    }

    fn fit_one(&mut self, part: &str, id: &str) -> Result<(), String> {
        let Some(shape) = self.boxes(part)?.into_iter().find(|s| s.id == id) else {
            return Ok(());
        };
        let Some(fit) = shape.text.as_ref() else {
            return Ok(());
        };
        match self.autofit(part, id)? {
            Fit::None => Ok(()),
            Fit::Shape => {
                let height = shape.rect.h + fit.height - fit.room;
                if (height - shape.rect.h).abs() < 0.5 || fit.is_empty {
                    return Ok(());
                }
                let height = height.max(1.0);
                self.before_move(part)?;
                // Its own height grows in the group's coordinates, so the group may be turned.
                let scale = height / shape.rect.h;
                let grown = self.change(part, id, |shape| {
                    let own = shape
                        .path_mut(&["spPr", "xfrm", "ext"])
                        .filter(|_| scale.is_finite())
                        .ok_or("The shape has no height of its own.")?;
                    own.set("cy", to_emu(shapes::emu_attr(own, "cy") * scale));
                    Ok(())
                });
                match grown {
                    Ok(()) => Ok(()),
                    Err(_) => self.resize(part, id, None, None, None, Some(height)),
                }
            }
            Fit::Text => {
                // PowerPoint shrinks in steps like these, tightening the lines along the way.
                const STEPS: [(f32, f32); 11] = [
                    (100.0, 0.0),
                    (92.5, 0.0),
                    (92.5, 10.0),
                    (85.0, 10.0),
                    (77.5, 15.0),
                    (70.0, 20.0),
                    (62.5, 20.0),
                    (55.0, 20.0),
                    (47.5, 20.0),
                    (40.0, 20.0),
                    (25.0, 20.0),
                ];
                let mut tight = STEPS.len() - 1;
                let mut loose = 0;
                while loose < tight {
                    let middle = usize::midpoint(loose, tight);
                    self.set_font_scale(part, id, STEPS[middle])?;
                    let fits = self
                        .drawn(part, id)?
                        .text
                        .is_none_or(|t| t.height <= t.room + 0.5);
                    if fits {
                        tight = middle;
                    } else {
                        loose = middle + 1;
                    }
                }
                self.set_font_scale(part, id, STEPS[tight])
            }
        }
    }

    /// How the shape's text and size follow each other, with what it inherits.
    fn autofit(&self, part: &str, id: &str) -> Result<Fit, String> {
        let shape = self.peek(part, id)?;
        // A table or picture in a placeholder does not follow the placeholder's text settings.
        if shape.child("txBody").is_none() {
            return Ok(Fit::None);
        }
        let chain = self.deck.chain(part)?;
        let mut layers = vec![&shape];
        if let Some(placeholder) = Placeholder::of(&shape) {
            layers.extend(chain.parents(&placeholder));
        }
        for layer in layers {
            let Some(body) = layer.path(&["txBody", "bodyPr"]) else {
                continue;
            };
            for (name, fit) in [
                ("normAutofit", Fit::Text),
                ("spAutoFit", Fit::Shape),
                ("noAutofit", Fit::None),
            ] {
                if body.child(name).is_some() {
                    return Ok(fit);
                }
            }
        }
        Ok(Fit::None)
    }

    fn set_font_scale(
        &mut self,
        part: &str,
        id: &str,
        (scale, reduction): (f32, f32),
    ) -> Result<(), String> {
        self.change(part, id, |shape| {
            let body = shape
                .path_mut(&["txBody", "bodyPr"])
                .ok_or("The shape has no text.")?;
            body.remove_any(&["noAutofit", "spAutoFit"]);
            let fit = body.ensure("a:normAutofit", &["prstTxWarp"]);
            let mut set = |name: &str, value: f32, plain: f32| {
                if value == plain {
                    fit.unset(name);
                } else {
                    fit.set(name, format!("{:.0}", value * 1000.0));
                }
            };
            set("fontScale", scale, 100.0);
            set("lnSpcReduction", reduction, 0.0);
            Ok(())
        })
    }

    /// Removes links that only `removed` used, and parts nothing links to any more.
    fn drop_links(&mut self, part: &str, removed: &Element) -> Result<(), String> {
        let ids = link_ids(removed);
        let doc = self.deck.package.xml(part)?;
        let kept = link_ids(&doc.root);
        for id in ids.difference(&kept) {
            let Some(rel) = self.deck.package.rel(part, id) else {
                continue;
            };
            self.deck.package.unrelate(part, id)?;
            if !rel.external {
                self.drop_part(&rel.target, &rel.kind)?;
            }
        }
        Ok(())
    }

    /// Deletes a part, and what only it used, once nothing links to it.
    fn drop_part(&mut self, part: &str, kind: &str) -> Result<(), String> {
        // These belong to the deck, not to one slide.
        const SHARED: [&str; 7] = [
            "slide",
            "slideLayout",
            "slideMaster",
            "notesMaster",
            "handoutMaster",
            "theme",
            "officeDocument",
        ];
        let kind = kind.rsplit('/').next().unwrap_or(kind);
        if SHARED.contains(&kind)
            || !self.deck.package.has(part)
            || self.deck.package.is_linked(part)
        {
            return Ok(());
        }
        let below = self.deck.package.rels(part);
        self.deck.package.delete(part)?;
        for rel in below.into_iter().filter(|r| !r.external) {
            self.drop_part(&rel.target, &rel.kind)?;
        }
        Ok(())
    }
}

/// Every relationship id used at or below an element.
fn link_ids(e: &Element) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    e.walk(&mut |e| {
        for (key, value) in &e.attrs {
            // Office always names the relationships namespace "r", but any prefix is allowed.
            if key.contains(':') && !key.starts_with("xmlns") {
                out.insert(value.clone());
            }
        }
    });
    out
}
