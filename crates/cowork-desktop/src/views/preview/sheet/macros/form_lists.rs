//! Draws list boxes and combo boxes.

use std::borrow::Cow;
use std::sync::Arc;

use cowork_office::sheets::vba::designer::{List, ListStyle, MultiSelect, ShowDropButton};
use cowork_office::sheets::vba::{Act, PartView};
use rune::{
    Align, Color, El, GrowthSpec, ScrollSpec, Side, TextStyle, Tx, col, el, icon, row, text,
};
use rune_kit::Kit;

use super::form_controls::{boxed, field};
use super::form_view::{Pen, arrow};
use super::forms::{self, OpenForm, SCALE, part_key, row_key};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, icons};
use crate::views::preview::sheet::SheetView;

/// The narrowest column whose width nobody said, in points of the form.
const LEAST_COLUMN: f32 = 48.0;
const PADDING: f32 = 4.0;

/// How the rows of a list look.
#[derive(Clone)]
struct Look {
    form: u32,
    control: u32,
    rows: Arc<Vec<Vec<String>>>,
    /// The columns that show, each with its width.
    columns: Vec<(usize, f32)>,
    chosen: Vec<bool>,
    row: Option<usize>,
    /// Whether each row has a mark that says if it is on, and whether that is round.
    mark: Option<bool>,
    font: TextStyle,
    height: f32,
    ink: Color,
    is_on: bool,
    t: ThemeTokens,
    growth: GrowthSpec,
}

/// The columns of a list that fit into a width. A column of width 0 is hidden.
fn columns_of(list: &List, rows: &[Vec<String>], width: f32) -> Vec<(usize, f32)> {
    let count = match usize::try_from(list.column_count) {
        Ok(count) => count,
        Err(_) => rows.iter().map(Vec::len).max().unwrap_or(1),
    };
    let given = |at: usize| list.column_widths.get(at).copied().flatten();
    let count = count.clamp(1, 256);
    let open = (0..count).filter(|at| given(*at).is_none()).count();
    let taken: f32 = (0..count).filter_map(given).sum::<f32>() * SCALE;
    let share = ((width - taken) / open.max(1) as f32).max(LEAST_COLUMN * SCALE);
    let columns = (0..count).map(|at| (at, given(at).map_or(share, |w| w * SCALE)));
    let mut columns: Vec<_> = columns.filter(|c| c.1 > 0.0).collect();
    if let [only] = &mut columns[..] {
        only.1 = only.1.max(width);
    }
    columns
}

impl Look {
    fn new(pen: &Pen<'_>, part: &PartView, list: &List, width: f32) -> Self {
        let font = pen.font(part);
        let has_marks = list.list_style == ListStyle::Option;
        Self {
            form: pen.id(),
            control: part.id,
            rows: part.rows.clone(),
            columns: columns_of(list, &part.rows, width - 2.0 * PADDING),
            chosen: part.chosen.clone(),
            row: part.row,
            mark: has_marks.then_some(list.multi_select == MultiSelect::Single),
            font,
            height: font.line_px() + 4.0,
            ink: pen.ink(part),
            is_on: pen.is_on(part),
            t: pen.t,
            growth: pen.growth,
        }
    }

    fn is_chosen(&self, row: usize) -> bool {
        if self.chosen.is_empty() {
            self.row == Some(row)
        } else {
            self.chosen.get(row).copied().unwrap_or(false)
        }
    }

    fn cells(&self, texts: &[String], ink: Color) -> Vec<El> {
        let cells = self.columns.iter().map(|&(at, width)| {
            let words = texts.get(at).cloned().unwrap_or_default();
            let words = text(words).font(self.font).color(ink).truncate();
            row().w(width).pr(PADDING).child(words.min_w(0.0))
        });
        cells.collect()
    }

    fn row(&self, at: usize) -> El {
        let Some(texts) = self.rows.get(at) else {
            return row();
        };
        let t = &self.t;
        let is_chosen = self.is_chosen(at);
        let ink = if is_chosen && self.is_on {
            t.accent_on
        } else {
            self.ink
        };
        let mark = self.mark.map(|is_round| {
            let radius = if is_round { 6.0 } else { 2.0 };
            let mark = el()
                .size(12.0, 12.0)
                .radius(radius)
                .border(1.0, ink)
                .center();
            let sign = is_chosen.then(|| icon(&icons::CHECK, 9.0).color(ink));
            row().pr(6.0).child(mark.children(sign)).a11y_hidden()
        });
        let mut e = row()
            .w_full()
            .h(self.height)
            .px(PADDING)
            .center_y()
            .role("option")
            .label(texts.join(", "))
            .checked(is_chosen)
            .children(mark)
            .children(self.cells(texts, ink));
        if is_chosen {
            e = e.fill(if self.is_on { t.accent } else { t.fill_soft });
        } else if self.is_on {
            e = e.hover(t.hover);
        }
        if !self.is_on {
            return e;
        }
        let (form, control) = (self.form, self.control);
        e.on_press(move |s: &mut AppState, tx: &mut Tx| {
            forms::press_row(s, form, control, at, tx);
        })
        .on_double_press(move |s: &mut AppState, _: &mut Tx| {
            forms::act(s, form, Some(control), Act::DoubleClick);
        })
        // The keyboard stays with the list.
        .focusable(false)
    }

    /// All rows, of which only those in view are made.
    fn list(self) -> El {
        let (form, control, height) = (self.form, self.control, self.height);
        let width: f32 = self.columns.iter().map(|c| c.1).sum();
        let rows = col().w_full().min_w(width).growth(self.growth);
        rows.virtual_rows(
            self.rows.len(),
            height,
            move |_: &AppState, at| Cow::Owned(row_key(form, control, at)),
            move |_: &AppState, at| self.row(at),
        )
    }

    fn heads(&self, part: &PartView) -> Option<El> {
        let heads = row()
            .w_full()
            .h(self.height)
            .px(PADDING)
            .center_y()
            .fill(self.t.fill_soft)
            .children(self.cells(&part.heads, self.t.text_muted));
        (!part.heads.is_empty()).then_some(heads)
    }
}

fn scrolling() -> El {
    col().w_full().scroll(ScrollSpec {
        stick_bottom: false,
    })
}

pub(super) fn list_box(pen: &Pen<'_>, part: &PartView, list: &List, frame: El) -> El {
    let look = Look::new(pen, part, list, part.control.width * SCALE);
    let heads = look.heads(part);
    let rows = scrolling()
        .key("rows")
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .child(look.list());
    let frame = boxed(pen, part, false, frame)
        .role("listbox")
        .label(part.control.name.clone())
        .child(col().w_full().h_full().children(heads).child(rows));
    pen.focused(frame, part, pen.is_on(part))
}

pub(super) fn combo_box(pen: &Pen<'_>, part: &PartView, list: &List, frame: El) -> El {
    let (id, own) = (pen.id(), part.id);
    let is_on = pen.is_on(part) && !part.control.is_locked;
    let is_typed = !list.is_drop_down_list;
    let edit = pen.form.field(own).filter(|_| is_typed);
    let is_focused = edit.is_some_and(|e| e.focused);
    let has_button = match list.show_drop_button {
        ShowDropButton::Always => true,
        ShowDropButton::Focus => is_focused || !is_typed,
        ShowDropButton::Never => !is_typed,
    };
    let open = move |s: &mut AppState, _: &mut Tx| forms::open_list(s, id, own);
    let content = match edit {
        Some(edit) => field(pen, part, edit, false),
        None => text(part.control.value.clone())
            .font(pen.font(part))
            .color(pen.ink(part))
            .truncate()
            .w_full()
            .min_w(0.0),
    };
    let mut button = row()
        .key(format!("{}-open", part_key(id, own)))
        .h_full()
        .px(4.0)
        .center()
        .child(arrow(0.0, pen.t.text_muted));
    if is_on && is_typed {
        button = button
            .role("button")
            .label("Open the list")
            .hover(pen.t.hover)
            .focusable(false)
            .on_press(open);
    }
    let frame = boxed(pen, part, is_focused, frame)
        .pl(PADDING)
        .center_y()
        .role("combobox")
        .label(part.control.name.clone())
        .expanded(pen.form.list == Some(own))
        .child(row().grow(1.0).shrink().min_w(0.0).child(content))
        .children(has_button.then_some(button));
    if is_typed {
        return frame;
    }
    let frame = frame.a11y_value(part.control.value.clone());
    if !is_on {
        return frame.disabled(true);
    }
    pen.focused(frame.on_press(open), part, true)
}

/// The open list of a combo box, above everything else.
pub(super) fn open_list(
    s: &AppState,
    v: &SheetView,
    form: &OpenForm,
    part: &PartView,
    k: &Kit,
    t: &ThemeTokens,
) -> El {
    use cowork_office::sheets::vba::designer::ControlKind;
    let id = form.view.id;
    let ControlKind::ComboBox(list) = &part.control.kind else {
        return el();
    };
    let width = part.control.width.max(list.list_width) * SCALE;
    let pen = Pen {
        form,
        forms: &v.live.forms,
        t: *t,
        growth: s.motion_tokens().growth_spec(),
    };
    let mut look = Look::new(&pen, part, list, width);
    // It lies on a menu of the app, not on the color of the control.
    look.ink = t.text_base;
    let shown = part.rows.len().clamp(1, usize::from(list.list_rows.max(1)));
    let height = shown as f32 * look.height;
    let heads = look.heads(part);
    let content = if part.rows.is_empty() {
        text("This list is empty.")
            .font(t.caption)
            .color(t.text_muted)
            .padding(PADDING)
    } else {
        scrolling().key("rows").h(height).child(look.list())
    };
    let card = col()
        .key(format!("{}-list", part_key(id, part.id)))
        .role("listbox")
        .w(width.max(80.0))
        .clip_rounded(layout::RADIUS_SM)
        .padding(1.0)
        .children(heads)
        .child(content);
    base::popover_surface(k, t, card)
        .radius(layout::RADIUS_SM)
        .anchored_fit(part_key(id, part.id), Side::Bottom, Align::Start, 2.0)
        .modal(true, move |s: &mut AppState| forms::close_list(s, id))
}
