//! Keeps lines attached to the shapes they connect.

use super::Editor;
use super::shapes::{flip, write_rect, xfrm_of};
use crate::render::Rect;
use crate::slides::draw::ShapeBox;

impl Editor<'_> {
    /// Remembers where a slide's shapes are, before the first of them moves.
    pub(super) fn before_move(&mut self, part: &str) -> Result<(), String> {
        if !self.before.contains_key(part) {
            let root = &self.deck.package.xml(part)?.root;
            let is_connected = root.find("stCxn").or_else(|| root.find("endCxn")).is_some();
            let boxes = if is_connected {
                self.boxes(part)?
            } else {
                Vec::new()
            };
            self.before.insert(part.to_owned(), boxes);
        }
        Ok(())
    }

    /// Takes the ends of connected lines along with the shapes that moved.
    pub(super) fn follow(&mut self) -> Result<(), String> {
        for (part, before) in std::mem::take(&mut self.before) {
            if before.is_empty() || !self.deck.package.has(&part) {
                continue;
            }
            let after = self.boxes(&part)?;
            for line in after.iter().filter(|s| s.kind == "line") {
                let Some(old) = find(&before, &line.id) else {
                    continue;
                };
                let shape = self.peek(&part, &line.id)?;
                let own = line.ends();
                let mut ends = own;
                for (i, name) in ["stCxn", "endCxn"].into_iter().enumerate() {
                    let moved = shape
                        .path(&["nvCxnSpPr", "cNvCxnSpPr", name])
                        .and_then(|e| e.attr("id"))
                        .and_then(|id| Some((find(&before, id)?, find(&after, id)?)))
                        .filter(|(from, to)| from.frame() != to.frame());
                    if let Some((from, to)) = moved {
                        ends[i] = from.carry(old.ends()[i], to);
                    }
                }
                let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).hypot(a.1 - b.1) < 0.05;
                if !near(own[0], ends[0]) || !near(own[1], ends[1]) {
                    // A line inside a turned group stays where it is.
                    let _ = self.place_line(&part, line, ends);
                }
            }
        }
        Ok(())
    }

    /// Runs a line between two points on the slide. It keeps its turn, so bent lines still leave
    /// from the same side.
    fn place_line(
        &mut self,
        part: &str,
        line: &ShapeBox,
        [(x1, y1), (x2, y2)]: [(f32, f32); 2],
    ) -> Result<(), String> {
        let (s, c) = (-line.rotation).to_radians().sin_cos();
        let (dx, dy) = (x2 - x1, y2 - y1);
        let (dx, dy) = (dx * c - dy * s, dx * s + dy * c);
        let (w, h) = (dx.abs(), dy.abs());
        let rect = Rect::new((x1 + x2 - w) / 2.0, (y1 + y2 - h) / 2.0, w, h);
        let own = self.within_groups(part, &line.id, rect)?;
        self.change(part, &line.id, |shape| {
            let xfrm = xfrm_of(shape)?;
            write_rect(xfrm, own, false);
            flip(xfrm, [Some(dx < -0.01), Some(dy < -0.01)]);
            Ok(())
        })
    }
}

fn find<'a>(shapes: &'a [ShapeBox], id: &str) -> Option<&'a ShapeBox> {
    shapes.iter().find(|s| s.id == id)
}
