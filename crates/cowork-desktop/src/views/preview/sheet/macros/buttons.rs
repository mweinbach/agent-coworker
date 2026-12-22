//! Buttons and shapes on a sheet that run a macro.

use cowork_office::sheets::layout::drawing_rect;
use cowork_office::sheets::model::MacroButton;
use rune::{Cursor, El, TextStyle, Tx, el, text};

use super::confirm;
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::preview::sheet::grid::{Geometry, Pane};
use crate::views::preview::sheet::{Menu, SheetView, commit, rgb, view_mut};

/// The size of the text on a button, in points of the sheet.
const TEXT_SIZE: f64 = 11.0;

impl SheetView {
    /// The drawing that a button is, unless it is a plain button.
    fn drawing_of(&self, button: &MacroButton) -> Option<usize> {
        let mut drawings = self.sheet().drawings.iter();
        drawings
            .position(|d| d.anchor == button.anchor)
            .filter(|_| button.is_drawing)
    }

    /// The buttons of a pane. A shape that is chosen with the right mouse button can be moved, so
    /// it does not run its macro then.
    pub(in crate::views::preview::sheet) fn macro_buttons_in(
        &self,
        g: &Geometry,
        pane: &Pane,
        number: usize,
        t: &ThemeTokens,
    ) -> Vec<El> {
        let picked = self.picked.as_ref().map(|p| p.index);
        let mut parts = Vec::new();
        for (index, button) in self.sheet().buttons.iter().enumerate() {
            let drawing = self.drawing_of(button);
            let frame = drawing_rect(self.canvas.metrics(), &button.anchor);
            let Some([x, y, w, h]) = self.frame_in(g, pane, frame) else {
                continue;
            };
            if drawing.is_some() && drawing == picked {
                continue;
            }
            let name = button.macro_name.clone();
            let title = if button.text.is_empty() {
                name.clone()
            } else {
                button.text.replace('\n', " ")
            };
            let mut part = el()
                .key(format!("sheet-button-{index}-{number}"))
                .role("button")
                .label(format!("{title}: runs the macro {name}"))
                .absolute(x, y)
                .size(w, h)
                .cursor(Cursor::Pointer)
                .focusable(true)
                .on_press(move |s: &mut AppState, tx: &mut Tx| confirm(s, &name, tx));
            if let Some(drawing) = drawing.filter(|_| self.can_edit) {
                part = part.on_secondary_press_local(move |s: &mut AppState, p, _| {
                    if commit(s)
                        && let Some(v) = view_mut(s)
                    {
                        v.pick(drawing);
                        v.menu = Some(Menu::Drawing {
                            x: p.window_x,
                            y: p.window_y,
                        });
                    }
                });
            }
            if !button.is_drawing {
                // The sheet is light in every theme, and so is what lies on it.
                part = part
                    .center()
                    .clip_rounded(layout::RADIUS_XS)
                    .fill(rgb([236; 3]))
                    .hover_fill(rgb([224; 3]))
                    .outline(1.0, -1.0, rgb([150; 3]))
                    .child(
                        text(button.text.clone())
                            .font(TextStyle {
                                size: (TEXT_SIZE * g.unit()) as f32,
                                ..t.ui_small
                            })
                            .color(rgb([30; 3]))
                            .truncate(),
                    );
            }
            parts.push(part);
        }
        parts
    }
}
