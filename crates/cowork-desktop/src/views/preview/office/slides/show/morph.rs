//! Draws a morph: every shape that both slides have goes from its old place to the new one.

use cowork_office::render::Rect;
use cowork_office::slides::{Pair, Part, Passage, Pose, between};
use rune::{El, Pixels, el};

use super::scene::{Actor, Drawn};
use super::view::{Frame, at, image, mix, smooth, transformed};

/// How far the pictures of a shape reach from its middle, across and down.
fn reach(own: &[Passage<Pixels>]) -> (f32, f32) {
    let looks = own.iter().flat_map(Passage::looks);
    looks.fold((0.0, 0.0), |(x, y), (r, _)| {
        (
            r.x.abs().max((r.x + r.w).abs()).max(x),
            r.y.abs().max((r.y + r.h).abs()).max(y),
        )
    })
}

/// The pictures of one part of a shape, around the middle of an element that reaches this far.
fn pictures_of(own: &Passage<Pixels>, share: f32, zoom: f32, room: (f32, f32)) -> Vec<El> {
    let step = smooth(share);
    let draw = |r: Rect, pixels: &Pixels, opacity: f32| {
        let area = [
            (r.x + room.0) * zoom,
            (r.y + room.1) * zoom,
            r.w * zoom,
            r.h * zoom,
        ];
        (opacity > 0.0).then(|| image(area, pixels).layer_opacity(opacity.min(1.0)))
    };
    match own {
        Passage::Steps { looks, is_clear } => {
            let last = looks.len().saturating_sub(1);
            let now = step * last as f32;
            let first = (now as usize).min(last.saturating_sub(1));
            let part = now - first as f32;
            let Some((a, one)) = looks.get(first) else {
                return Vec::new();
            };
            let Some((b, other)) = looks.get(first + 1) else {
                return draw(*a, one, 1.0).into_iter().collect();
            };
            let place = between(*a, *b, part);
            if *is_clear {
                let nearest = if part < 0.5 { one } else { other };
                return draw(place, nearest, 1.0).into_iter().collect();
            }
            // The next one comes over this one, so nothing behind them shines through.
            let both = [draw(place, one, 1.0), draw(place, other, part)];
            both.into_iter().flatten().collect()
        }
        Passage::Fades { from, to } => match (from, to) {
            (Some((a, one)), Some((b, other))) => {
                let place = between(*a, *b, step);
                let both = [
                    draw(place, one, 2.0 - share * 2.0),
                    draw(place, other, share * 2.0),
                ];
                both.into_iter().flatten().collect()
            }
            // One text is gone before the other comes.
            (Some((r, own)), None) => draw(*r, own, 1.0 - share * 2.0).into_iter().collect(),
            (None, Some((r, own))) => draw(*r, own, share * 2.0 - 1.0).into_iter().collect(),
            (None, None) => Vec::new(),
        },
    }
}

/// Every shape on both slides moves from its old place to the new one, and its look fades over.
pub(super) fn morph(old: Frame, new: &Frame, pairs: &[Pair<Pixels>], share: f32) -> El {
    let step = smooth(share);
    let still = |frame: &Frame, opacity: f32| -> Vec<El> {
        let pieces = frame.scene.pieces.iter();
        let still = pieces.filter(|piece| matches!(piece, Drawn::Still(_)));
        let still = still.filter_map(|piece| frame.piece(piece));
        still.map(|el| el.layer_opacity(opacity)).collect()
    };
    let old_actors: Vec<&Actor> = old.scene.actors().collect();
    let gone = old_actors.iter().enumerate();
    let gone = gone.filter(|(o, _)| pairs.iter().all(|own| own.from != *o));
    let gone = gone.filter_map(|(_, actor)| Some(old.actor(actor)?.layer_opacity(1.0 - share)));
    let (w, h) = new.size();
    let mut out = el()
        .absolute(0.0, 0.0)
        .size(w, h)
        .children(still(&old, 1.0))
        .children(still(new, share))
        .children(gone);
    for (n, actor) in new.scene.actors().enumerate() {
        let pair = pairs.iter().find(|own| own.to == n);
        let from = pair.and_then(|own| old_actors.get(own.from));
        // A shape that was hidden on the old slide appears where it belongs.
        let from = from.and_then(|from| {
            let pose = old.pose(&from.shape.id, Part::Whole, from.frame);
            pose.is_visible.then_some((from, pose))
        });
        let Some((from, pose)) = from else {
            out = out.children(new.actor(actor).map(|el| el.layer_opacity(share)));
            continue;
        };
        let end = new.pose(&actor.shape.id, Part::Whole, actor.frame);
        if !end.is_visible {
            continue;
        }
        let (ax, ay) = old.middle(&pose, from.frame);
        let (bx, by) = new.middle(&end, actor.frame);
        let middle = (
            mix(ax * old.zoom, bx * new.zoom, step),
            mix(ay * old.zoom, by * new.zoom, step),
        );
        let sides = |frame: &Frame, actor: &Actor, pose: &Pose| {
            let r = actor.shape.rect;
            let zoom = frame.zoom;
            (r.w * pose.scale.0 * zoom, r.h * pose.scale.1 * zoom)
        };
        let (a, b) = (sides(&old, from, &pose), sides(new, actor, &end));
        let size = (mix(a.0, b.0, step), mix(a.1, b.1, step));
        let turn = end.turn + actor.shape.rotation - pose.turn - from.shape.rotation;
        // The short way around.
        let turn = (turn + 180.0).rem_euclid(360.0) - 180.0;
        // What the slides draw is enough when no animation has changed it.
        if let Some(pair) = pair.filter(|own| !own.passages.is_empty())
            && old.is_at_rest(from, &pose)
            && new.is_at_rest(actor, &end)
        {
            // Everything turns around the middle of the shape.
            let room = reach(&pair.passages);
            let (x, y) = (room.0 * new.zoom, room.1 * new.zoom);
            let place = [middle.0 - x, middle.1 - y, x * 2.0, y * 2.0];
            let along = pose.turn + from.shape.rotation + turn * step;
            let pictures = pair.passages.iter();
            let pictures = pictures.flat_map(|own| pictures_of(own, share, new.zoom, room));
            out = out.child(transformed(at(place), (1.0, 1.0), 0.0, along).children(pictures));
            continue;
        }
        // Each look stays whole until the other one covers it.
        let looks = [
            (
                &old,
                *from,
                &pose,
                pose.turn + turn * step,
                2.0 - share * 2.0,
            ),
            (
                new,
                actor,
                &end,
                end.turn + turn * (step - 1.0),
                share * 2.0,
            ),
        ];
        for (frame, actor, pose, turn, opacity) in looks {
            let opacity = opacity.clamp(0.0, 1.0) * pose.opacity;
            if opacity <= 0.0 {
                continue;
            }
            let (w, h) = (actor.frame.w * frame.zoom, actor.frame.h * frame.zoom);
            // A line has no height to stretch.
            let stretch = |to: f32, own: f32| {
                if own * frame.zoom > 0.5 {
                    to / (own * frame.zoom)
                } else {
                    1.0
                }
            };
            let r = actor.shape.rect;
            let scale = (stretch(size.0, r.w), stretch(size.1, r.h));
            let place = at([middle.0 - w / 2.0, middle.1 - h / 2.0, w, h]);
            let look = transformed(place, scale, actor.shape.rotation, turn);
            let pictures = frame.sprites(actor, (frame.zoom, frame.zoom), pose);
            out = out.child(look.layer_opacity(opacity).child(pictures));
        }
    }
    out
}
