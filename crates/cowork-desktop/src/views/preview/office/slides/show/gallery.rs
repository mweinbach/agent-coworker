//! Every transition at a few moments, side by side. It is a scene for looking at them, and not a
//! part of the editor.

use std::sync::Arc;

use cowork_office::slides::transitions;
use rune::{Color, El, col, el, row, text};
use serde_json::json;

use super::{Enter, Player, SceneWant, stage};
use crate::theme::ThemeTokens;
use crate::views::preview::office::slides::DeckEditor;

const MOMENTS: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 0.9];
const WIDTH: f32 = 230.0;

struct Line {
    name: String,
    player: Player,
    duration: f64,
}

/// What the scene shows.
pub(in super::super) struct Gallery(Vec<Line>);

impl Gallery {
    /// `names` lists transitions with commas between them, each with a direction or without. An
    /// empty list means all of them.
    pub fn new(e: &DeckEditor, names: &str) -> Self {
        let wanted: Vec<&str> = names.split(',').filter(|name| !name.is_empty()).collect();
        let mut lines = Vec::new();
        for own in transitions().filter(|own| !matches!(own.name, "none" | "random")) {
            let directions = if own.directions.is_empty() {
                &[""][..]
            } else {
                own.directions
            };
            for direction in directions {
                let name = format!("{} {direction}", own.name).trim().to_owned();
                let is_first = *direction == directions[0];
                let fits = |wanted: &&str| *wanted == name || *wanted == own.name;
                if if wanted.is_empty() {
                    !is_first
                } else {
                    !wanted.iter().any(fits)
                } {
                    continue;
                }
                let mut op = json!({ "type": own.name });
                if !direction.is_empty() {
                    op["direction"] = (*direction).into();
                }
                lines.extend(Self::line(e, name, op));
            }
        }
        Self(lines)
    }

    fn line(e: &DeckEditor, name: String, mut op: serde_json::Value) -> Option<Line> {
        let mut deck = (*e.now.deck).clone();
        let mut wants = [e.scene_want(0)?, e.scene_want(1)?];
        for want in &mut wants {
            want.width = WIDTH as u32 * 3;
        }
        op["op"] = "set_transition".into();
        op["slide"] = wants[1].slide.clone().into();
        let ground = |want: &SceneWant, color: &str| json!({ "op": "set_background", "slide": want.slide, "fill": color });
        let grounds = [ground(&wants[1], "F6D9B8")];
        deck.edit(&grounds, &Default::default()).ok()?;
        deck.edit(&[op], &Default::default()).ok()?;
        let mut player = Player::default();
        let [from, to] = wants;
        player.enter(Arc::new(from.draw(&deck)), Enter::Back, 0.0);
        player.enter(Arc::new(to.draw(&deck)), Enter::Forward, 0.0);
        let duration = player.change.as_ref()?.duration.into();
        Some(Line {
            name,
            player,
            duration,
        })
    }

    pub fn view(&self, e: &DeckEditor, t: &ThemeTokens) -> El {
        let (w, h) = e.now.deck.size();
        let height = WIDTH * h / w;
        let lines = self.0.iter().map(|line| {
            let frames = MOMENTS.map(|share| {
                el().size(WIDTH, height)
                    .clip_soft(0.0)
                    .fill(Color::BLACK)
                    .children(stage(&line.player, None, share * line.duration, WIDTH))
            });
            col()
                .gap(2.0)
                .child(text(line.name.clone()).font(t.caption).color(t.text_muted))
                .child(row().gap(6.0).children(frames))
        });
        col()
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .px(8.0)
            .py(8.0)
            .gap(6.0)
            .fill(t.panel_bg)
            .children(lines)
    }
}
