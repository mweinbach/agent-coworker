//! Page rows and sections: setting rows in hairline-separated groups, list rows, the page title,
//! section headers, and the heading line and inset hairlines of lists inside content cards.

use rune::{El, Icon, Tx, col, el, icon, row, text};
use rune_kit::Kit;

use super::trailing::{self, Trailing};
use super::{DISABLED_OPACITY, Handler, attach_press, badges, handler};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// A setting row: title (with an optional inline soft badge), a muted description in the same
/// 14 pt size, and the control on the right (switch, filled field, segmented control, secondary
/// button, select trigger). Rows sit flat; put them in a [`setting_group`] for the hairlines.
///
/// ```ignore
/// SettingRow::new("Dynamic workflows").badge("Local only")
///     .description("Let Claude run several agents at once on complex tasks.")
///     .control(settings_switch(on, "Dynamic workflows").on_toggle(..).build(k))
///     .build(k, t)
/// ```
pub struct SettingRow {
    title: String,
    badge: Option<String>,
    description: Option<String>,
    meta: Option<String>,
    leading: Option<El>,
    control: Option<El>,
    body: Option<El>,
    danger: bool,
}

impl SettingRow {
    /// A row titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            badge: None,
            description: None,
            meta: None,
            leading: None,
            control: None,
            body: None,
            danger: false,
        }
    }

    /// A soft badge right after the title ("Local only", "Beta").
    pub fn badge(mut self, b: impl Into<String>) -> Self {
        self.badge = Some(b.into());
        self
    }

    /// Muted guidance under the title, wrapping at `layout::SETTING_DESC_MAX_WIDTH`.
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    /// A faint third line under the description ("Active via system accessibility settings.",
    /// "Flag key: tasks").
    pub fn meta(mut self, m: impl Into<String>) -> Self {
        self.meta = Some(m.into());
        self
    }

    /// A leading tile before the text (an entity icon), for rows that summarise one provider or
    /// model.
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// The control on the right, vertically centred on the text.
    pub fn control(mut self, c: El) -> Self {
        self.control = Some(c);
        self
    }

    /// Content under the text (a shortcut recorder, a list), full row width.
    pub fn body(mut self, b: El) -> Self {
        self.body = Some(b);
        self
    }

    /// Danger ink on the title (destructive settings).
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }

    /// Builds the row.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let mut title = row().gap(8.0).center_y().min_w(0.0).child(
            text(self.title)
                .key("title")
                .font(t.body)
                .color(if self.danger { t.danger } else { t.text_base })
                .wrap()
                .shrink(),
        );
        if let Some(b) = self.badge {
            title = title.child(badges::soft_badge(k, t, b).key("badge"));
        }
        let mut text_col = col().grow(1.0).min_w(0.0).gap(2.0).child(title);
        if let Some(d) = self.description {
            text_col = text_col.child(
                text(d)
                    .key("description")
                    .font(t.body)
                    .color(t.text_muted)
                    .max_w(layout::SETTING_DESC_MAX_WIDTH)
                    .wrap(),
            );
        }
        if let Some(m) = self.meta {
            text_col = text_col.child(
                text(m)
                    .key("meta")
                    .font(t.body)
                    .color(t.text_faint)
                    .max_w(layout::SETTING_DESC_MAX_WIDTH)
                    .wrap(),
            );
        }
        let head = match self.leading {
            Some(lead) => row()
                .grow(1.0)
                .min_w(0.0)
                .center_y()
                .gap(layout::SPACE_MD)
                .child(el().key("lead").shrink().child(lead).a11y_hidden())
                .child(text_col),
            None => text_col,
        };
        let mut line = row()
            .w_full()
            .min_w(0.0)
            .center_y()
            .flex_wrap()
            .gaps(layout::SPACE_SM, layout::SPACE_XL)
            .child(head.min_w(208.0));
        if let Some(c) = self.control {
            line = line.child(row().key("control").shrink().center_y().gap(8.0).child(c));
        }
        let mut out = col()
            .w_full()
            .min_w(0.0)
            .py(layout::SETTING_ROW_PY)
            .gap(10.0)
            .child(line);
        if let Some(b) = self.body {
            out = out.child(el().key("body").w_full().min_w(0.0).child(b));
        }
        out
    }
}

/// Stacks rows flat with a hairline between neighbours (none above the first or below the
/// last), as Claude's settings pages do.
pub fn setting_group(t: &ThemeTokens, rows: impl IntoIterator<Item = El>) -> El {
    let mut group = col().w_full().min_w(0.0);
    for (i, r) in rows.into_iter().enumerate() {
        group = group.child(if i > 0 {
            r.border_sides([1.0, 0.0, 0.0, 0.0], t.border_muted)
        } else {
            r
        });
    }
    group
}

/// Interleaves `rows` with hairlines inset by `SPACE_SM` (none outside): the
/// [`setting_group`] rhythm for a list inside an outlined card, where an edge-to-edge rule would
/// touch the card's border. Returns the children so the caller's column keeps its own key, gap
/// and transitions.
pub fn hairline_separated(t: &ThemeTokens, rows: impl IntoIterator<Item = El>) -> Vec<El> {
    let rows = rows.into_iter();
    let mut out = Vec::with_capacity(rows.size_hint().0 * 2);
    for (i, r) in rows.enumerate() {
        if i > 0 {
            out.push(
                el().w_full()
                    .px(layout::SPACE_SM)
                    .child(super::surfaces::hairline(t)),
            );
        }
        out.push(r);
    }
    out
}

/// The heading line of a content card ("Artifacts 3", "Work Items 2/5 … Collapse"): an optional
/// muted 16 pt glyph and the medium title. Append counts, badges or buttons with `.child(..)`.
pub fn card_heading(k: &Kit, t: &ThemeTokens, glyph: Option<&'static Icon>, title: &str) -> El {
    let mut r = row().w_full().gap(layout::SPACE_SM).center_y();
    if let Some(g) = glyph {
        r = r.child(icon(g, layout::ICON_SM).color(t.text_muted).a11y_hidden());
    }
    r.child(
        text(title.to_owned())
            .font(k.ty.ui_medium)
            .color(t.text_base)
            .role("heading"),
    )
}

/// A list row: leading tile or avatar, title, muted subtitle, trailing marks (a status badge
/// then a chevron). The whole row presses ("Google — Click to configure credentials — Not
/// configured ›"). Put list rows in a [`setting_group`] for the hairlines.
pub struct ListRow {
    title: String,
    subtitle: Option<String>,
    leading: Option<El>,
    trailing: Vec<Trailing>,
    selected: bool,
    disabled: bool,
    on_click: Option<Handler>,
}

impl ListRow {
    /// A row titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            leading: None,
            trailing: Vec::new(),
            selected: false,
            disabled: false,
            on_click: None,
        }
    }

    /// A muted second line.
    pub fn subtitle(mut self, s: impl Into<String>) -> Self {
        self.subtitle = Some(s.into());
        self
    }

    /// The leading tile (an entity icon, an avatar, a 32 pt glyph tile).
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// Adds a trailing mark (a badge, a chevron, a count, any element).
    pub fn trailing(mut self, mark: Trailing) -> Self {
        self.trailing.push(mark);
        self
    }

    /// The expanded or chosen row: the neutral selected wash.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Dims the row and makes it inert.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called when the row is pressed.
    pub fn on_click(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_click = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the row is pressed.
    pub fn on_click_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_click = Some(Box::new(f));
        self
    }

    /// Builds the row.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let (marks, words) = trailing::build_all(self.trailing, k, t, t.text_base);
        let interactive = self.on_click.is_some() && !self.disabled;
        let mut r = row()
            .label(self.title.clone())
            .w_full()
            .min_w(0.0)
            .py(layout::LIST_ROW_PY)
            .px(layout::SPACE_SM)
            .gap(layout::SPACE_MD)
            .center_y()
            .radius(layout::RADIUS_MD);
        let mut description = self.subtitle.clone().unwrap_or_default();
        if !words.is_empty() {
            description = if description.is_empty() {
                words
            } else {
                format!("{description}, {words}")
            };
        }
        r = r.description(description);
        if let Some(lead) = self.leading {
            r = r.child(el().key("lead").shrink().child(lead).a11y_hidden());
        }
        let mut lines = col().key("lines").grow(1.0).min_w(0.0).gap(2.0).child(
            text(self.title)
                .key("title")
                .font(t.body)
                .color(t.text_base)
                .truncate(),
        );
        if let Some(sub) = self.subtitle {
            lines = lines.child(
                text(sub)
                    .key("subtitle")
                    .font(t.body)
                    .color(t.text_muted)
                    .truncate(),
            );
        }
        r = r.child(lines.a11y_hidden()).children(marks);
        if self.disabled {
            return r.disabled(true).layer_opacity(DISABLED_OPACITY);
        }
        if self.selected {
            r = r.fill(t.nav_selected);
        }
        if interactive {
            r = attach_press(k.interactive(r.focusable(true)), self.on_click).role("button");
        }
        r
    }
}

/// A page title ("Claude Code", "Models"): the medium-weight title style in base ink.
pub fn page_title(t: &ThemeTokens, title: impl Into<String>) -> El {
    text(title.into())
        .font(t.title)
        .color(t.text_base)
        .role("heading")
        .level(1)
}

/// A section header inside a page: medium title, optional muted description, optional trailing
/// action (a secondary button, a count badge).
pub struct SectionHeader {
    title: String,
    description: Option<String>,
    action: Option<El>,
}

impl SectionHeader {
    /// A header titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            action: None,
        }
    }

    /// Muted guidance under the title.
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    /// A trailing control, aligned to the title block's bottom.
    pub fn action(mut self, e: El) -> Self {
        self.action = Some(e);
        self
    }

    /// Builds the header.
    pub fn build(self, _k: &Kit, t: &ThemeTokens) -> El {
        let mut block = col().grow(1.0).min_w(0.0).gap(2.0).child(
            text(self.title)
                .key("title")
                .font(t.title_sm)
                .color(t.text_base)
                .role("heading")
                .level(2)
                .wrap(),
        );
        if let Some(d) = self.description {
            block = block.child(
                text(d)
                    .key("description")
                    .font(t.body)
                    .color(t.text_muted)
                    .max_w(layout::SETTING_DESC_MAX_WIDTH)
                    .wrap(),
            );
        }
        let mut header = row()
            .w_full()
            .min_w(0.0)
            .items_end()
            .flex_wrap()
            .gaps(layout::SPACE_SM, layout::SPACE_MD)
            .child(block.min_w(208.0));
        if let Some(a) = self.action {
            header = header.child(row().key("action").shrink().center_y().gap(8.0).child(a));
        }
        header
    }
}
