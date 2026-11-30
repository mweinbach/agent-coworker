//! Notices, keyed by [`Tone`]: the borderless tone-wash [`Banner`] (an inline status line in a
//! page or above the content) and the outlined [`Callout`] card (a titled notice with actions:
//! a recovery gate, a setup step, a locked-chat bar). Status rides on the glyph's ink and the
//! banner's wash, never on an accent stripe or a coloured outline.

use rune::{El, Icon, col, icon, row, text};
use rune_kit::Kit;

use super::badges::Tone;
use super::{icons, surfaces};
use crate::theme::{ThemeTokens, layout};

/// The tone's default notice glyph: a warning triangle for problems, a check for success, an
/// info mark otherwise.
fn tone_glyph(tone: Tone) -> &'static Icon {
    match tone {
        Tone::Danger | Tone::Warning => &icons::ALERT_TRIANGLE,
        Tone::Success => &icons::CHECK_CIRCLE,
        _ => &icons::INFO,
    }
}

/// An inline banner on the tone's soft wash (no outline): a leading glyph in the tone's ink,
/// the message in base ink (wrapping), an optional muted detail line and a trailing control.
/// `Neutral` is the plain soft fill (progress, "Downloading update…").
///
/// ```ignore
/// Banner::new(Tone::Danger, err).build(k, t)
/// Banner::new(Tone::Warning, "Reconnecting to workspace…").detail(reason)
///     .trailing(secondary_button("Restart server").build(k)).build(k, t)
/// Banner::new(Tone::Neutral, title).leading(spinner).trailing(progress_bar).build(k, t)
/// ```
pub struct Banner {
    tone: Tone,
    message: String,
    detail: Option<String>,
    glyph: Option<&'static Icon>,
    leading: Option<El>,
    trailing: Option<El>,
}

impl Banner {
    /// A banner in `tone` saying `message`.
    pub fn new(tone: Tone, message: impl Into<String>) -> Self {
        Self {
            tone,
            message: message.into(),
            detail: None,
            glyph: None,
            leading: None,
            trailing: None,
        }
    }

    /// A muted second line under the message.
    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = Some(d.into());
        self
    }

    /// A different glyph (still in the tone's ink) in place of the tone's default.
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// Any leading element (a spinner) in place of the glyph.
    pub fn leading(mut self, e: El) -> Self {
        self.leading = Some(e);
        self
    }

    /// A trailing control (a small button, a progress bar).
    pub fn trailing(mut self, e: El) -> Self {
        self.trailing = Some(e);
        self
    }

    /// Builds the banner.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let lead = self.leading.unwrap_or_else(|| {
            icon(
                self.glyph.unwrap_or_else(|| tone_glyph(self.tone)),
                layout::ICON_SM,
            )
            .color(self.tone.ink(t))
            .a11y_hidden()
        });
        let message = text(self.message)
            .key("message")
            .font(t.body)
            .color(t.text_base)
            .wrap();
        let lines = match self.detail {
            Some(d) => col().grow(1.0).min_w(0.0).gap(2.0).child(message).child(
                text(d)
                    .key("detail")
                    .font(t.body)
                    .color(t.text_muted)
                    .wrap(),
            ),
            None => message.grow(1.0).min_w(0.0),
        };
        row()
            .w_full()
            .radius(layout::RADIUS_MD)
            .fill(self.tone.fill(k, t))
            .px(layout::SPACE_MD)
            .py(10.0)
            .gap(layout::ROW_GAP)
            .items_center()
            .child(lead)
            .child(lines)
            .children(self.trailing)
    }
}

/// An outlined callout card: a glyph in the tone's ink, a medium title, a muted description,
/// optional extra content and a row of actions. Stacked by default (title line, then the copy,
/// then the actions: a recovery gate, the Tasks hero); [`Callout::inline`] lays it out as one
/// band (glyph, title over description, actions on the right: the chat's locked / read-only
/// bars), and [`Callout::soft`] puts it on the soft wash so it reads as a quiet notice rather
/// than content.
///
/// ```ignore
/// Callout::new("Workspace server unavailable").icon(&ALERT_TRIANGLE).tone(Tone::Danger)
///     .description(err).action(primary_button("Retry").build(k)).build(k, t)
/// Callout::new("This chat is locked while its task is active.").icon(&LOCK)
///     .description(title).action(open_task).inline().soft().build(k, t)
/// ```
pub struct Callout {
    title: String,
    description: Option<String>,
    glyph: Option<&'static Icon>,
    tone: Tone,
    body: Option<El>,
    actions: Vec<El>,
    inline: bool,
    soft: bool,
}

impl Callout {
    /// A callout titled `title`.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: None,
            glyph: None,
            tone: Tone::Neutral,
            body: None,
            actions: Vec::new(),
            inline: false,
            soft: false,
        }
    }

    /// Muted copy under the title (wraps).
    pub fn description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    /// The leading glyph (no glyph when unset).
    pub fn icon(mut self, glyph: &'static Icon) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// The glyph's ink (`Neutral`, the default, is muted ink).
    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    /// Extra content under the description (a progress line).
    pub fn body(mut self, e: El) -> Self {
        self.body = Some(e);
        self
    }

    /// Adds an action button; call again for more (they lay out in order).
    pub fn action(mut self, e: El) -> Self {
        self.actions.push(e);
        self
    }

    /// One band: glyph, title over description, actions on the right.
    pub fn inline(mut self) -> Self {
        self.inline = true;
        self
    }

    /// The soft wash behind the card.
    pub fn soft(mut self) -> Self {
        self.soft = true;
        self
    }

    /// Builds the card.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let ink = self.tone.ink(t);
        let title = text(self.title)
            .key("title")
            .font(k.ty.ui_medium)
            .color(t.text_base)
            .wrap()
            .role("heading");
        let description = self.description.map(|d| {
            text(d)
                .key("description")
                .font(t.body)
                .color(t.text_muted)
                .wrap()
        });
        let content = if self.inline {
            row()
                .w_full()
                .items_center()
                .gap(layout::SPACE_MD)
                .px(layout::SPACE_LG)
                .py(layout::SPACE_MD)
                .children(
                    self.glyph
                        .map(|g| icon(g, layout::ICON_SM).color(ink).a11y_hidden()),
                )
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(title)
                        .children(description)
                        .children(self.body),
                )
                .children(self.actions)
        } else {
            let mut c = col()
                .w_full()
                .padding(layout::SPACE_LG)
                .gap(layout::SPACE_SM)
                .child(
                    row()
                        .w_full()
                        .gap(layout::SPACE_SM)
                        .center_y()
                        .children(
                            self.glyph
                                .map(|g| icon(g, layout::ROW_ICON).color(ink).a11y_hidden()),
                        )
                        .child(title.grow(1.0).shrink()),
                )
                .children(description)
                .children(self.body);
            if !self.actions.is_empty() {
                c = c.child(
                    row()
                        .key("callout-actions")
                        .w_full()
                        .pt(layout::SPACE_XS)
                        .gap(layout::SPACE_SM)
                        .center_y()
                        .children(self.actions),
                );
            }
            c
        };
        let card = surfaces::content_card(t, content);
        if self.soft {
            card.fill(t.fill_soft)
        } else {
            card
        }
    }
}
