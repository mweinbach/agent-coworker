//! Lining shapes up, spacing them evenly, and grouping them.

use serde_json::{Value, json};

use super::shapes::{FILLS, flip, properties_of, turn, write_rect, xfrm_of};
use super::{Args, Editor, Named, ShapePath, at, at_mut, element_at, shape_paths};
use crate::render::Rect;
use crate::slides::deck::{Placeholder, non_visual, shape_tree};
use crate::slides::draw::{ShapeBox, around, read_xfrm};
use crate::slides::xml::{Element, Node, escape, snippet};

/// The place of everything that belongs to a shape: the whole block when the file also has a
/// version of it for older programs.
pub(super) fn whole(tree: &Element, path: &[usize]) -> ShapePath {
    let is_version = path
        .split_last()
        .and_then(|(_, up)| at(tree, up))
        .is_some_and(|e| matches!(e.local(), "Choice" | "Fallback"));
    let end = if is_version {
        path.len() - 2
    } else {
        path.len()
    };
    path[..end].to_vec()
}

/// The shape itself, or each version of it when the node holds several.
pub(super) fn versions(node: &mut Element) -> Vec<&mut Element> {
    if node.is("AlternateContent") {
        node.elements_mut()
            .flat_map(Element::elements_mut)
            .filter(|e| non_visual(e).is_some())
            .collect()
    } else {
        vec![node]
    }
}

/// The numbers of the shapes in a node, without what is inside groups.
fn numbers(node: &Element) -> Vec<&str> {
    let own = |e| non_visual(e)?.child("cNvPr")?.attr("id");
    if node.is("AlternateContent") {
        node.elements()
            .flat_map(Element::elements)
            .filter_map(own)
            .collect()
    } else {
        own(node).into_iter().collect()
    }
}

/// The upright rectangle around rectangles.
pub(super) fn union(rects: impl IntoIterator<Item = Rect>) -> Option<Rect> {
    rects.into_iter().reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        let right = (a.x + a.w).max(b.x + b.w);
        let bottom = (a.y + a.h).max(b.y + b.h);
        Rect::new(x, y, right - x, bottom - y)
    })
}

/// Fills a shape that borrows its group's fill with that fill.
pub(super) fn take_fill(shape: &mut Element, fill: &Element) {
    let is_group = shape.is("grpSp");
    if is_group && shape.find("grpFill").is_none() {
        return;
    }
    let Some(properties) = shape.child_mut(if is_group { "grpSpPr" } else { "spPr" }) else {
        return;
    };
    let own = properties
        .children
        .iter()
        .position(|n| element_at(n).is_some_and(|e| FILLS.contains(&e.local())));
    match own {
        Some(i) if element_at(&properties.children[i]).is_some_and(|e| e.is("grpFill")) => {
            properties.children[i] = Node::Element(fill.clone());
        }
        // Shapes in this group look through it to the one around it.
        None if is_group => {
            properties.insert_after(&["xfrm"], fill.clone());
        }
        _ => {}
    }
}

/// The fill a group gives to the shapes in it.
pub(super) fn fill_of(group: &Element) -> Option<&Element> {
    group
        .child("grpSpPr")?
        .elements()
        .find(|e| FILLS.contains(&e.local()) && !e.is("grpFill"))
}

impl Editor<'_> {
    /// The shapes an operation names, from back to front. A shape goes with its group when both
    /// are named.
    fn picked(&mut self, args: &Args<'_>) -> Result<(String, Vec<(String, ShapePath)>), String> {
        let found = match args.list("shapes")? {
            Some(list) => list
                .iter()
                .map(|value| self.shape_at(args, value))
                .collect::<Result<Vec<_>, _>>()?,
            None => vec![self.shape(args)?],
        };
        let part = found.first().ok_or("'shapes' is empty.")?.0.clone();
        if found.iter().any(|(own, _)| *own != part) {
            return Err("The shapes must be on one slide.".into());
        }
        let mut ids = Vec::new();
        for (_, id) in &found {
            ids.push(self.own_ids(&part, id)?);
        }
        let picked = self.outermost(&part, &ids)?;
        Ok((part, picked))
    }

    /// The listed shapes that are not inside another one of them, from back to front, each with
    /// the place of everything that belongs to it.
    pub(super) fn outermost(
        &self,
        part: &str,
        ids: &[String],
    ) -> Result<Vec<(String, ShapePath)>, String> {
        let doc = self.deck.package.xml(part)?;
        let tree = shape_tree(&doc).ok_or("The slide has no shape list.")?;
        let found: Vec<(String, ShapePath)> = shape_paths(&doc)
            .into_iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(id, path)| (id, whole(tree, &path)))
            .collect();
        let is_inside = |path: &ShapePath| {
            found
                .iter()
                .any(|(_, up)| up.len() < path.len() && path.starts_with(up))
        };
        Ok(found
            .iter()
            .filter(|(_, path)| !is_inside(path))
            .cloned()
            .collect())
    }

    fn drawn_all(
        &self,
        part: &str,
        picked: &[(String, ShapePath)],
    ) -> Result<Vec<ShapeBox>, String> {
        let boxes = self.boxes(part)?;
        picked
            .iter()
            .map(|(id, _)| {
                boxes
                    .iter()
                    .find(|s| s.id == *id)
                    .cloned()
                    .ok_or_else(|| format!("The shape '{id}' is hidden or has no size."))
            })
            .collect()
    }

    /// Moves shapes by the given distances and says where they are now.
    fn shift(&mut self, part: &str, moves: Vec<(ShapeBox, f32, f32)>) -> Result<Value, String> {
        let mut out = Vec::new();
        for (shape, dx, dy) in moves {
            let (x, y) = (shape.rect.x + dx, shape.rect.y + dy);
            if dx.abs() > 0.005 || dy.abs() > 0.005 {
                self.resize(part, &shape.id, Some(x), Some(y), None, None)?;
            }
            let round = |v: f32| (f64::from(v) * 10.0).round() / 10.0;
            out.push(json!({ "shape": shape.id, "x": round(x), "y": round(y) }));
        }
        Ok(json!({ "slide": self.slide_id(part), "shapes": out }))
    }

    /// Whether to arrange shapes within the slide instead of among themselves.
    fn on_slide(args: &Args<'_>, among: bool) -> Result<bool, String> {
        let to = args.choice("relative_to", &["selection", "slide"])?;
        Ok(to.map_or(!among, |to| to == "slide"))
    }

    pub(super) fn align_shapes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, picked) = self.picked(args)?;
        let to = args
            .choice(
                "to",
                &["left", "center", "right", "top", "middle", "bottom"],
            )?
            .ok_or("'to' is required.")?;
        let shapes = self.drawn_all(&part, &picked)?;
        let frame = if Self::on_slide(args, shapes.len() > 1)? {
            let (w, h) = self.deck.size();
            Rect::new(0.0, 0.0, w, h)
        } else {
            union(shapes.iter().map(ShapeBox::bounds)).ok_or("'shapes' is empty.")?
        };
        let share = match to {
            "left" | "top" => 0.0,
            "center" | "middle" => 0.5,
            _ => 1.0,
        };
        let across = matches!(to, "left" | "center" | "right");
        let moves = shapes
            .into_iter()
            .map(|shape| {
                let own = shape.bounds();
                if across {
                    let x = frame.x + (frame.w - own.w) * share;
                    (shape, x - own.x, 0.0)
                } else {
                    let y = frame.y + (frame.h - own.h) * share;
                    (shape, 0.0, y - own.y)
                }
            })
            .collect();
        self.shift(&part, moves)
    }

    pub(super) fn distribute_shapes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, picked) = self.picked(args)?;
        let across = args
            .choice("direction", &["horizontal", "vertical"])?
            .ok_or("'direction' is required.")?
            == "horizontal";
        let on_slide = Self::on_slide(args, true)?;
        if picked.len() < if on_slide { 1 } else { 3 } {
            return Err(
                "Give at least three shapes, or 'relative_to': 'slide' to spread them over the slide."
                    .into(),
            );
        }
        // Along the direction: where a shape starts and how long it is.
        let span = |r: Rect| if across { (r.x, r.w) } else { (r.y, r.h) };
        let mut shapes = self.drawn_all(&part, &picked)?;
        shapes.sort_by(|a, b| {
            let middle = |s: &ShapeBox| {
                let (at, size) = span(s.bounds());
                at + size / 2.0
            };
            middle(a).total_cmp(&middle(b))
        });
        let filled: f32 = shapes.iter().map(|s| span(s.bounds()).1).sum();
        let (mut at, gap) = if on_slide {
            let (w, h) = self.deck.size();
            let room = if across { w } else { h };
            let gap = (room - filled) / (shapes.len() + 1) as f32;
            (gap, gap)
        } else {
            let (from, size) =
                span(union(shapes.iter().map(ShapeBox::bounds)).ok_or("'shapes' is empty.")?);
            (from, (size - filled) / (shapes.len() - 1) as f32)
        };
        let mut moves = Vec::new();
        for shape in shapes {
            let (from, size) = span(shape.bounds());
            let by = at - from;
            at += size + gap;
            moves.push(if across {
                (shape, by, 0.0)
            } else {
                (shape, 0.0, by)
            });
        }
        self.shift(&part, moves)
    }

    pub(super) fn order_shape(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, mut picked) = self.picked(args)?;
        let to = args
            .choice("to", &["front", "back", "forward", "backward"])?
            .ok_or("'to' is required.")?;
        // The first to move is the one that ends up furthest, so that the shapes keep their order.
        if matches!(to, "back" | "forward") {
            picked.reverse();
        }
        let ids: Vec<String> = picked.into_iter().map(|(id, _)| id).collect();
        let mut done = Vec::new();
        for id in &ids {
            let (position, of) = self.order_one(&part, id, to, &ids)?;
            done.push(json!({ "shape": id, "position": position, "of": of }));
        }
        let slide = self.slide_id(&part);
        if args.get("shapes").is_some() {
            return Ok(json!({ "slide": slide, "shapes": done }));
        }
        let mut one = done.pop().ok_or("There is no such shape.")?;
        one["slide"] = slide.into();
        Ok(one)
    }

    /// Moves one shape among its neighbours, but not past another that moves along. Returns its
    /// position, counted from the back, and how many there are.
    fn order_one(
        &mut self,
        part: &str,
        id: &str,
        to: &str,
        along: &[String],
    ) -> Result<(usize, usize), String> {
        let path = self.path_of(part, id)?;
        let tree = self.tree(part)?;
        let path = whole(tree, &path);
        let (own, parents) = path.split_last().ok_or("There is no such shape.")?;
        let parent = at_mut(tree, parents).ok_or("There is no such shape.")?;
        let is_shape = |n: &Node| {
            element_at(n).is_some_and(|e| {
                matches!(
                    e.local(),
                    "sp" | "pic"
                        | "cxnSp"
                        | "grpSp"
                        | "graphicFrame"
                        | "AlternateContent"
                        | "contentPart"
                )
            })
        };
        let spots: Vec<usize> = (0..parent.children.len())
            .filter(|i| is_shape(&parent.children[*i]))
            .collect();
        let rank = spots.iter().position(|i| i == own).unwrap_or(0);
        let last = spots.len() - 1;
        let free = |target: usize| {
            let moves_too = element_at(&parent.children[spots[target]])
                .is_some_and(|e| numbers(e).iter().any(|n| along.iter().any(|id| id == n)));
            if moves_too { rank } else { target }
        };
        let target = match to {
            "front" => last,
            "back" => 0,
            "forward" => free((rank + 1).min(last)),
            _ => free(rank.saturating_sub(1)),
        };
        let node = parent.children.remove(*own);
        parent.children.insert(spots[target], node);
        Ok((target + 1, last + 1))
    }

    pub(super) fn group_shapes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, picked) = self.picked(args)?;
        if picked.len() < 2 {
            return Err("Give at least two shapes to group.".into());
        }
        let parents = picked[0].1[..picked[0].1.len() - 1].to_vec();
        if picked
            .iter()
            .any(|(_, path)| path[..path.len() - 1] != parents[..])
        {
            return Err("The shapes are in different groups. Ungroup those first.".into());
        }
        let mut rects = Vec::new();
        for (id, _) in &picked {
            let mut shape = self.peek(&part, id)?;
            if Placeholder::of(&shape).is_some() {
                return Err(format!(
                    "{} is a placeholder, and PowerPoint does not group those. Group a copy of it instead.",
                    called(&shape, id)
                ));
            }
            if shape.path(&["graphic", "graphicData", "tbl"]).is_some() {
                return Err(format!(
                    "{} is a table, and PowerPoint does not group those.",
                    called(&shape, id)
                ));
            }
            let own = read_xfrm(xfrm_of(&mut shape)?)
                .ok_or_else(|| format!("The shape '{id}' has no position."))?;
            rects.push(around(own.rect, own.rotation));
        }
        let rect = union(rects).ok_or("'shapes' is empty.")?;
        let id = self.free_id(&part)?.to_string();
        let name = args
            .text("name")?
            .map_or_else(|| format!("Group {id}"), str::to_owned);
        let mut group = snippet(&format!(
            r#"<p:grpSp><p:nvGrpSpPr><p:cNvPr id="{id}" name="{}"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:grpSp>"#,
            escape(&name)
        ))?;
        let xfrm = xfrm_of(&mut group)?;
        write_rect(xfrm, rect, false);
        // Inside, everything keeps the coordinates it has.
        for (from, to, size) in [("off", "a:chOff", false), ("ext", "a:chExt", true)] {
            let attrs = xfrm
                .child(from)
                .map(|e| e.attrs.clone())
                .unwrap_or_default();
            let before: &[&str] = if size {
                &["off", "ext", "chOff"]
            } else {
                &["off", "ext"]
            };
            xfrm.ensure(to, before).attrs = attrs;
        }
        let tree = self.tree(&part)?;
        let parent = at_mut(tree, &parents).ok_or("There is no such shape.")?;
        let spots: Vec<usize> = picked
            .iter()
            .filter_map(|(_, path)| path.last().copied())
            .collect();
        let mut members = Vec::new();
        for spot in spots.iter().rev() {
            members.push(parent.children.remove(*spot));
        }
        members.reverse();
        for node in &mut members {
            if let Node::Element(e) = node {
                // A chart that filled a placeholder is still marked as one that cannot be grouped.
                e.walk_mut(&mut |e| {
                    if e.is("graphicFrameLocks") {
                        e.unset("noGrp");
                    }
                });
            }
        }
        group.children.extend(members);
        // The group takes the place of the shape that was in front.
        let front = spots.last().map_or(0, |last| last + 1 - spots.len());
        parent.children.insert(front, Node::Element(group));
        let ids: Vec<String> = picked.into_iter().map(|(id, _)| id).collect();
        // As in PowerPoint, only the whole group can be animated from now on.
        self.drop_steps(&part, &ids)?;
        self.remember(args, Named::Shape(part.clone(), id.clone()))?;
        let mut done = self.placed(&part, &id)?;
        done["grouped"] = ids.into();
        Ok(done)
    }

    pub(super) fn ungroup_shapes(&mut self, args: &Args<'_>) -> Result<Value, String> {
        let (part, picked) = self.picked(args)?;
        let mut freed = Vec::new();
        for (id, _) in &picked {
            freed.extend(self.ungroup(&part, id)?);
        }
        Ok(json!({ "slide": self.slide_id(&part), "shapes": freed }))
    }

    /// Takes a group apart. Its shapes stay where they are drawn. Returns their ids.
    fn ungroup(&mut self, part: &str, id: &str) -> Result<Vec<String>, String> {
        let path = self.path_of(part, id)?;
        let group = self.peek(part, id)?;
        if !group.is("grpSp") {
            return Err(format!("The shape '{id}' is not a group."));
        }
        let locked = group
            .path(&["nvGrpSpPr", "cNvGrpSpPr", "grpSpLocks"])
            .and_then(|e| e.flag("noUngrp"));
        if locked == Some(true) {
            return Err(format!("The group '{id}' is locked against ungrouping."));
        }
        let own = group.path(&["grpSpPr", "xfrm"]).and_then(read_xfrm);
        let is_nested = path.len() > 1;
        let none = Element::new("a:noFill");
        // In a group around this one, "the group's fill" goes on to mean that of the outer group.
        let fill = fill_of(&group).or((!is_nested).then_some(&none)).cloned();
        let tree = self.tree(part)?;
        if whole(tree, &path) != path {
            return Err(format!(
                "The group '{id}' has a second version for older programs and cannot be taken apart."
            ));
        }
        let (spot, parents) = path.split_last().ok_or("There is no such shape.")?;
        let parent = at_mut(tree, parents).ok_or("There is no such shape.")?;
        let Node::Element(mut shell) = parent.children.remove(*spot) else {
            return Err("There is no such shape.".into());
        };
        let mut members = Vec::new();
        shell.children.retain(|node| {
            let is_member = element_at(node)
                .is_some_and(|e| !matches!(e.local(), "nvGrpSpPr" | "grpSpPr" | "extLst"));
            if is_member {
                members.push(node.clone());
            }
            !is_member
        });
        let mut ids = Vec::new();
        for node in &mut members {
            let Node::Element(node) = node else { continue };
            for shape in versions(node) {
                if let Some(fill) = &fill {
                    take_fill(shape, fill);
                }
                let is_group = shape.is("grpSp");
                let (Some(own), Ok(xfrm)) = (&own, xfrm_of(shape)) else {
                    continue;
                };
                if let Some(inner) = read_xfrm(xfrm) {
                    let now = own.release(&inner);
                    write_rect(xfrm, now.rect, is_group);
                    turn(xfrm, now.rotation);
                    flip(xfrm, [Some(now.flip.0), Some(now.flip.1)]);
                }
            }
            ids.extend(numbers(node).first().map(|id| (*id).to_owned()));
        }
        parent.children.splice(*spot..*spot, members);
        self.drop_steps(part, &[id.to_owned()])?;
        self.drop_links(part, &shell)?;
        Ok(ids)
    }
}

/// What a shape without text is about: its description, or its name.
/// A shape in a message: its name for people, and its id for the next operation.
fn called(shape: &Element, id: &str) -> String {
    let mut shape = shape.clone();
    let own = properties_of(&mut shape).ok();
    match own.and_then(|own| own.attr("name")) {
        Some(name) if !name.trim().is_empty() => format!("'{name}' (shape {id})"),
        _ => format!("The shape '{id}'"),
    }
}

pub(super) fn label(shape: &Element) -> Option<String> {
    let mut shape = shape.clone();
    let own = properties_of(&mut shape).ok()?;
    let text = |name| own.attr(name).filter(|t| !t.trim().is_empty());
    text("descr").or(text("name")).map(str::to_owned)
}
