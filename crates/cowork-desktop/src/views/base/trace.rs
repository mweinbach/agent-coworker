//! The activity trace: how an agent's turn reads between its messages.
//!
//! A collapsed group is one quiet line ([`TraceSummary`]: "Read 8 files, ran a command, 1 failed
//! ›", with a `+N −N` [`diff_stat`] in success / danger ink). Opened, an outlined
//! [`trace_card`] sits under it whose cells are divided by full-width hairlines: reasoning notes
//! ([`TraceNote`], muted text with a chevron at the far right) and steps ([`TraceStep`]: muted
//! verb, base-ink object, an inline chevron, and the step's detail revealed in the same cell).
//! A running group leads with the working indicator; a command's detail is a [`command_block`]
//! followed by [`trace_output`].
//!
//! ```ignore
//! TraceSummary::new("Read 8 files, ran a command").open(open).on_toggle(..).build(k, t);
//! trace_card(t, [
//!     TraceNote::new(reasoning_el).open(true).on_toggle(..).build(k, t),
//!     TraceStep::new("Read").object("spec.md").on_toggle(..).build(k, t),
//!     TraceStep::new("Edited").object("theme.rs").diff_stat(74, 0).build(k, t),
//! ]);
//! ```

use rune::{
    Direction, El, Icon, MotionIntent, ScrollSpec, TextStyle, Transition, Tx, col, el, rich, row,
    spacer, text,
};
use rune_kit::Kit;
use rune_kit::syntax::{Highlight, Highlighter, Paint, Syntax, SyntaxTheme};

use super::badges::Tone;
use super::surfaces::{content_card, hairline};
use super::{Handler, attach_press, handler, icons};
use crate::state::AppState;
use crate::theme::{ThemeTokens, layout};

/// Horizontal padding of a trace card cell.
const CELL_PX: f32 = 12.0;
/// Vertical padding of a cell's head line (a 22 pt line makes a 38 pt row).
const CELL_PY: f32 = 8.0;
/// Gap between a step's verb and its object.
const VERB_GAP: f32 = 7.0;
/// Size of the inline disclosure chevron.
const CHEVRON: f32 = 14.0;
/// Width of the working indicator slot, left of the summary line.
pub const WORKING_SLOT: f32 = 30.0;
/// Corner radius of a command block.
const COMMAND_RADIUS: f32 = 10.0;

/// A left-pointing chevron: the back button of a detail view (subagent detail).
pub static BACK_CHEVRON: Icon = Icon {
    name: "cowork-base-chevron-left",
    view: 16.0,
    body: r#"<path d="M9.5 4L5.5 8L9.5 12" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// The face of trace lines: the transcript's prose size (15 pt) on a 22 pt line, so summaries
/// and steps read at the same size as the assistant text between them.
pub fn trace_font(t: &ThemeTokens) -> TextStyle {
    TextStyle {
        line_height: 22.0,
        ..t.body_lg
    }
}

/// The monospaced face of command blocks and output: the theme's code face at 13 pt.
pub fn trace_mono(t: &ThemeTokens) -> TextStyle {
    TextStyle {
        size: 13.0,
        line_height: 19.0,
        ..t.code
    }
}

/// What the chevron after a trace line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Chevron {
    /// No chevron: nothing to open.
    None,
    /// A disclosure: › while closed, ⌄ while open.
    Disclosure(bool),
    /// Always ›: pressing opens somewhere else (a subagent's detail).
    Opens,
}

fn chevron_el(k: &Kit, t: &ThemeTokens, chevron: Chevron) -> Option<El> {
    let open = match chevron {
        Chevron::None => return None,
        Chevron::Disclosure(open) => open,
        Chevron::Opens => false,
    };
    Some(
        crate::views::disclosure_chevron(&icons::CHEVRON_RIGHT, open, CHEVRON, k.motion.disclosure)
            .color(t.text_muted)
            .a11y_hidden(),
    )
}

/// `+added −removed` in success and danger ink, each part only when non-zero; `None` when both
/// are zero.
pub fn diff_stat(t: &ThemeTokens, added: usize, removed: usize) -> Option<El> {
    if added == 0 && removed == 0 {
        return None;
    }
    let mut r = row().gap(6.0).center_y().label(match (added, removed) {
        (a, 0) => format!("{a} lines added"),
        (0, r) => format!("{r} lines removed"),
        (a, r) => format!("{a} lines added, {r} removed"),
    });
    if added > 0 {
        r = r.child(
            text(format!("+{added}"))
                .font(trace_font(t))
                .color(t.success)
                .a11y_hidden(),
        );
    }
    if removed > 0 {
        r = r.child(
            text(format!("\u{2212}{removed}"))
                .font(trace_font(t))
                .color(t.danger)
                .a11y_hidden(),
        );
    }
    Some(r)
}

/// Three dots in the accent ink, pulsing one after another: the turn is still working.
/// Under Reduce Motion they hold still.
pub fn working_dots(t: &ThemeTokens) -> El {
    let dot = |i: u8| {
        el().key(format!("dot{i}"))
            .size(4.5, 4.5)
            .radius(layout::RADIUS_PILL)
            .fill(t.accent)
            .looping(rune::LoopSpec::opacity(1.2, f64::from(i) * 0.2, 0.35, 1.0))
    };
    row()
        .key("working-dots")
        .gap(4.0)
        .center_y()
        .shrink()
        .role("progressbar")
        .label("Working")
        .child(dot(0))
        .child(dot(1))
        .child(dot(2))
}

/// The pieces of one trace line: muted verb, base-ink object, status word, meta, diffstat.
#[derive(Default)]
struct Line {
    verb: String,
    object: Option<String>,
    status: Option<(String, Tone)>,
    meta: Option<String>,
    added: usize,
    removed: usize,
}

impl Line {
    fn spoken(&self) -> String {
        let mut words = self.verb.clone();
        for part in [self.object.as_deref(), self.meta.as_deref()]
            .into_iter()
            .flatten()
            .chain(self.status.as_ref().map(|(s, _)| s.as_str()))
        {
            words.push(' ');
            words.push_str(part);
        }
        words
    }

    /// The line's elements, then `chevron` right after them.
    fn children(self, k: &Kit, t: &ThemeTokens, chevron: Chevron) -> Vec<El> {
        let mut out = Vec::with_capacity(6);
        let object = self.object.filter(|o| !o.is_empty());
        // Only the longest text gives way when the line runs out of room: the object when
        // there is one (the verb stays whole), else the verb (a long summary sentence).
        let verb = text(self.verb)
            .key("verb")
            .font(trace_font(t))
            .color(t.text_muted)
            .a11y_hidden();
        out.push(if object.is_some() {
            verb
        } else {
            verb.truncate().shrink().min_w(0.0)
        });
        if let Some(object) = object {
            out.push(
                text(object)
                    .key("object")
                    .font(trace_font(t))
                    .color(t.text_base)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .a11y_hidden(),
            );
        }
        if let Some(meta) = self.meta {
            out.push(
                text(meta)
                    .key("meta")
                    .font(trace_font(t))
                    .color(t.text_muted)
                    .a11y_hidden(),
            );
        }
        if let Some((status, tone)) = self.status {
            out.push(
                text(status)
                    .key("status")
                    .font(trace_font(t))
                    .color(tone.ink(t))
                    .a11y_hidden(),
            );
        }
        if let Some(stat) = diff_stat(t, self.added, self.removed) {
            out.push(stat.key("diffstat").a11y_hidden());
        }
        out.extend(chevron_el(k, t, chevron));
        out
    }
}

/// The one-line summary of an activity group: a muted sentence, then an optional base-ink
/// object (a single-step group reads like its step: "Read  default.png"), elapsed time, a status
/// word, the `+N −N` diffstat and a small disclosure chevron. No pill and no fill at rest; a
/// gray wash on hover. `working` leads it with the feed's indicator for the live group.
pub struct TraceSummary {
    line: Line,
    open: bool,
    working: Option<El>,
    help: Option<String>,
    trailing: Vec<El>,
    on_toggle: Option<Handler>,
}

impl TraceSummary {
    /// A summary reading `sentence` ("Read 9 files, ran 23 commands").
    pub fn new(sentence: impl Into<String>) -> Self {
        Self {
            line: Line {
                verb: sentence.into(),
                ..Line::default()
            },
            open: false,
            working: None,
            help: None,
            trailing: Vec::new(),
            on_toggle: None,
        }
    }

    /// A base-ink object after the sentence, for a group of one step ("Edited  theme.rs").
    pub fn object(mut self, object: impl Into<String>) -> Self {
        self.line.object = Some(object.into());
        self
    }

    /// Muted metadata after the sentence: the live group's elapsed time ("33s").
    pub fn meta(mut self, meta: impl Into<String>) -> Self {
        self.line.meta = Some(meta.into());
        self
    }

    /// A status word in a tone's ink ("Needs review" in danger).
    pub fn status(mut self, status: impl Into<String>, tone: Tone) -> Self {
        self.line.status = Some((status.into(), tone));
        self
    }

    /// Lines the group added and removed, drawn as `+N −N` at the end.
    pub fn diff_stat(mut self, added: usize, removed: usize) -> Self {
        self.line.added = added;
        self.line.removed = removed;
        self
    }

    /// Whether the group's card is showing (chevron ⌄).
    pub fn open(mut self, open: bool) -> Self {
        self.open = open;
        self
    }

    /// Leads the live line with the feed's current working indicator.
    pub fn working(mut self, indicator: El) -> Self {
        self.working = Some(indicator);
        self
    }

    /// Tooltip text, also read as the line's description ("8s").
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// An element after the line, outside its press target (a Retry button).
    pub fn trailing(mut self, e: El) -> Self {
        self.trailing.push(e);
        self
    }

    /// Called when the line is pressed: flips the group open or closed.
    pub fn on_toggle(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_toggle = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the line is pressed.
    pub fn on_toggle_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    /// Builds the line: `row(indicator slot?, [trigger, trailing…])`.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let spoken = self.line.spoken();
        let mut trigger = row()
            .key("trace-summary")
            .role("button")
            .label(spoken)
            .expanded(self.open)
            .center_y()
            .gap(VERB_GAP)
            .min_w(0.0)
            .shrink()
            // The wash reaches 6 pt past the text on each side while the text stays flush
            // with the card's edge below it.
            .px(6.0)
            .py(2.0)
            .offset(-6.0, 0.0)
            .radius(layout::RADIUS_SM)
            .children(self.line.children(k, t, Chevron::Disclosure(self.open)));
        if let Some(help) = self.help {
            trigger = trigger.help(help.clone()).description(help);
        }
        let trigger = match self.on_toggle {
            Some(h) => attach_press(
                k.interactive_with(trigger.focusable(true), t.hover, t.pressed),
                Some(h),
            ),
            None => trigger,
        };
        let line = row()
            .key("trace-summary-line")
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(layout::SPACE_SM)
            .child(trigger)
            .children(self.trailing);
        if let Some(indicator) = self.working {
            row()
                .key("trace-summary-live")
                .w_full()
                .min_w(0.0)
                .center_y()
                .child(row().w(WORKING_SLOT).child(indicator))
                .child(line)
        } else {
            line
        }
    }
}

/// An outlined trace card: canvas fill, hairline edge, generous radius, no shadow, with a
/// full-width hairline between consecutive cells.
pub fn trace_card(t: &ThemeTokens, cells: impl IntoIterator<Item = El>) -> El {
    let mut body = col().key("trace-card").w_full().min_w(0.0);
    for (idx, cell) in cells.into_iter().enumerate() {
        if idx > 0 {
            body = body.child(hairline(t));
        }
        body = body.child(cell);
    }
    content_card(t, body)
}

/// A step cell: "Read  spec.md                              ›" — muted verb, base-ink object,
/// an optional status word ("Failed" in danger), the `+N −N` diffstat, and a chevron flush right
/// (matching [`TraceNote`]). Pressing the header line toggles `body`, which shows in the same
/// cell under the line while `open`.
pub struct TraceStep {
    line: Line,
    chevron: Chevron,
    body: Option<El>,
    body_transition: Option<(Transition, MotionIntent)>,
    help: Option<String>,
    on_toggle: Option<Handler>,
}

impl TraceStep {
    /// A step whose muted verb is `verb` ("Read", "Running subagent").
    pub fn new(verb: impl Into<String>) -> Self {
        Self {
            line: Line {
                verb: verb.into(),
                ..Line::default()
            },
            chevron: Chevron::None,
            body: None,
            body_transition: None,
            help: None,
            on_toggle: None,
        }
    }

    /// The base-ink object after the verb ("spec.md", "Migrate shell views to primitives").
    pub fn object(mut self, object: impl Into<String>) -> Self {
        self.line.object = Some(object.into());
        self
    }

    /// A status word after the object in a tone's ink ("Failed", "Review").
    pub fn status(mut self, status: impl Into<String>, tone: Tone) -> Self {
        self.line.status = Some((status.into(), tone));
        self
    }

    /// Lines the step added and removed, drawn as `+N −N`.
    pub fn diff_stat(mut self, added: usize, removed: usize) -> Self {
        self.line.added = added;
        self.line.removed = removed;
        self
    }

    /// Makes the step a disclosure, open or closed (chevron ⌄ / ›).
    pub fn open(mut self, open: bool) -> Self {
        self.chevron = Chevron::Disclosure(open);
        self
    }

    /// Pressing the step opens somewhere else (a subagent's detail): the chevron stays ›.
    pub fn opens(mut self) -> Self {
        self.chevron = Chevron::Opens;
        self
    }

    /// The step's detail, shown under its line in the same cell.
    pub fn body(mut self, body: El) -> Self {
        self.body = Some(body);
        self
    }

    /// Transition attached to the collapsible `step-body` wrapper itself so in-flow collapse
    /// (`hold_layout`) shrinks and clips exiting content without bleeding over sibling rows.
    pub fn body_transition(mut self, transition: Transition, intent: MotionIntent) -> Self {
        self.body_transition = Some((transition, intent));
        self
    }

    /// Tooltip text on the line, also read as its description ("Took 2s").
    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Called when the line is pressed.
    pub fn on_toggle(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_toggle = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the line is pressed.
    pub fn on_toggle_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    /// Builds the cell.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let spoken = self.line.spoken();
        let mut head = row()
            .key("step-line")
            .role("button")
            .label(spoken)
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(VERB_GAP)
            .px(CELL_PX)
            .py(CELL_PY)
            .children(self.line.children(k, t, Chevron::None))
            .child(spacer());
        if let Some(chev) = chevron_el(k, t, self.chevron) {
            head = head.child(
                row()
                    .key("step-chevron")
                    .h(22.0)
                    .center_y()
                    .shrink()
                    .child(chev),
            );
        }
        if let Chevron::Disclosure(open) = self.chevron {
            head = head.expanded(open);
        }
        if let Some(help) = self.help {
            head = head.help(help.clone()).description(help);
        }
        let head = match self.on_toggle {
            Some(h) => attach_press(
                k.interactive_with(head.focusable(true), t.hover, t.pressed),
                Some(h),
            ),
            None => head,
        };
        let mut cell = col().w_full().min_w(0.0).clip_rounded(0.0).child(head);
        if let Some(body) = self.body {
            let mut body_wrap = col()
                .key("step-body")
                .w_full()
                .min_w(0.0)
                .gap(layout::SPACE_MD)
                .px(CELL_PX)
                .pt(2.0)
                .pb(CELL_PX)
                .clip_rounded(0.0)
                .child(body);
            if let Some((transition, intent)) = self.body_transition {
                body_wrap = body_wrap.transition(transition).motion_intent(intent);
            }
            cell = cell.child(body_wrap);
        }
        cell
    }
}

/// A reasoning cell: when closed, a single muted preview line with a chevron flush right; when
/// open, a dedicated hoverable header row (with the chevron flush right) above clean,
/// non-interactive, selectable body prose so hovering or selecting text never lights up the card.
pub struct TraceNote {
    content: El,
    open: Option<bool>,
    label: Option<String>,
    body_transition: Option<(Transition, MotionIntent)>,
    on_toggle: Option<Handler>,
}

impl TraceNote {
    /// A note showing `content`.
    pub fn new(content: El) -> Self {
        Self {
            content,
            open: None,
            label: None,
            body_transition: None,
            on_toggle: None,
        }
    }

    /// Makes the note collapsible: ⌄ while its full text shows, › while cut to one line.
    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    /// The disclosure button's accessible name ("Thinking").
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Transition attached to the collapsible `note-body` sibling wrapper so opening and closing
    /// unfold/collapse smoothly in flow without moving `note-body` inside or out of `note-header`.
    pub fn body_transition(mut self, transition: Transition, intent: MotionIntent) -> Self {
        self.body_transition = Some((transition, intent));
        self
    }

    /// Called when the header row (or the cut-down line) is pressed.
    pub fn on_toggle(mut self, f: impl Fn(&mut AppState) + 'static) -> Self {
        self.on_toggle = Some(handler(f));
        self
    }

    /// Called with the commit's [`Tx`] when the header row (or the cut-down line) is pressed.
    pub fn on_toggle_tx(mut self, f: impl Fn(&mut AppState, &mut Tx) + 'static) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    /// Builds the cell.
    pub fn build(self, k: &Kit, t: &ThemeTokens) -> El {
        let Some(open) = self.open else {
            return col()
                .key("note")
                .w_full()
                .min_w(0.0)
                .px(CELL_PX)
                .py(CELL_PY)
                .child(
                    col()
                        .key("note-body")
                        .w_full()
                        .min_w(0.0)
                        .child(self.content),
                );
        };
        let label = self.label.unwrap_or_else(|| "Thinking".to_string());
        let chevron = row()
            .key("note-chevron")
            .h(22.0)
            .center_y()
            .shrink()
            // Open notes point down (⌄), cut-down notes point right (›).
            .children(chevron_el(k, t, Chevron::Disclosure(open)));

        let mut header = row()
            .key("note-header")
            .role("button")
            .expanded(open)
            .label(label.clone())
            .w_full()
            .min_w(0.0)
            .center_y()
            .gap(layout::SPACE_MD)
            .px(CELL_PX)
            .py(CELL_PY);
        if let Some(h) = self.on_toggle {
            header = attach_press(
                k.interactive_with(header.focusable(true), t.hover, t.pressed),
                Some(h),
            );
        }

        if !open {
            // Keep closed preview keyed distinctly (`note-preview`) so `note-body` never
            // reparents between inside `note-header` and sibling of `note-header`.
            header = header
                .child(
                    col()
                        .key("note-preview")
                        .grow(1.0)
                        .min_w(0.0)
                        .transition(Transition::none())
                        .child(self.content),
                )
                .child(chevron);
            return col()
                .key("note")
                .w_full()
                .min_w(0.0)
                .clip_rounded(0.0)
                .child(header);
        }

        header = header
            .child(
                text(label)
                    .key("note-title")
                    .font(trace_font(t))
                    .color(t.text_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0)
                    .transition(Transition::none())
                    .a11y_hidden(),
            )
            .child(spacer())
            .child(chevron);
        let mut body_wrap = col()
            .key("note-body")
            .w_full()
            .min_w(0.0)
            .px(CELL_PX)
            .pt(2.0)
            .pb(CELL_PX)
            .clip_rounded(0.0)
            .child(self.content);
        if let Some((transition, intent)) = self.body_transition {
            body_wrap = body_wrap.transition(transition).motion_intent(intent);
        }
        col()
            .key("note")
            .w_full()
            .min_w(0.0)
            .clip_rounded(0.0)
            .child(header)
            .child(body_wrap)
    }
}

/// A bordered, rounded, syntax-highlighted code or JSON panel with a pinned header outside its
/// bounded vertical scroll container. Used for Code Mode/Visualize previews and raw payloads.
#[allow(clippy::too_many_arguments)]
pub fn code_block(
    k: &Kit,
    t: &ThemeTokens,
    key: impl Into<String>,
    label: impl Into<String>,
    lang: &str,
    code: &str,
    max_height: f32,
    header_trailing: Vec<El>,
    notice: Option<El>,
) -> El {
    let key = key.into();
    let theme = SyntaxTheme::from_kit(k);
    let highlights = Highlighter::builtin().highlight(Some(lang), code);
    let spans = theme.spans(&highlights, 0);
    let font = trace_mono(t);
    let header = row()
        .key(format!("{key}:header"))
        .w_full()
        .min_w(0.0)
        .center_y()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_MD)
        .py(6.0)
        .child(
            text(label.into())
                .font(t.ui_small)
                .color(t.text_muted)
                .truncate()
                .shrink()
                .min_w(0.0),
        )
        .child(spacer())
        .children(header_trailing);

    // Ensure the header stays compact and clearly separated from scrollable code.
    let mut box_el = col()
        .key(key.clone())
        .dir(Direction::Ltr)
        .w_full()
        .min_w(0.0)
        .radius(COMMAND_RADIUS)
        .border(1.0, t.border_muted)
        .border_layout()
        .clip_rounded(COMMAND_RADIUS)
        .child(header)
        .child(hairline(t));
    if let Some(notice_el) = notice {
        box_el = box_el
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .px(layout::SPACE_MD)
                    .py(6.0)
                    .fill(t.fill_soft)
                    .child(notice_el),
            )
            .child(hairline(t));
    }
    let body = col()
        .key(format!("{key}:scroll"))
        .w_full()
        .min_w(0.0)
        .max_h(max_height)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(12.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .px(layout::SPACE_MD)
                .py(10.0)
                .child(
                    rich(code.to_string(), spans)
                        .font(font)
                        .color(t.text_base)
                        .wrap_anywhere()
                        .selectable(true)
                        .w_full()
                        .min_w(0.0),
                ),
        );
    box_el.child(k.scroll_bar(body))
}

/// A command as the trace shows it: a hairline-bordered rounded mono block with a muted `$`
/// prompt and shell syntax tint (command words, arguments, variables, comments), wrapping with
/// a hanging indent.
pub fn command_block(k: &Kit, t: &ThemeTokens, command: &str) -> El {
    let theme = SyntaxTheme::from_kit(k);
    let spans = theme.spans(&shell_highlights(command), 0);
    let font = trace_mono(t);
    row()
        .key("command")
        .dir(rune::Direction::Ltr)
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(layout::SPACE_SM)
        .px(layout::SPACE_MD)
        .py(10.0)
        .radius(COMMAND_RADIUS)
        .border(1.0, t.border_muted)
        .child(
            text("$")
                .font(font)
                .color(t.text_muted)
                .shrink()
                .a11y_hidden(),
        )
        .child(
            rich(command.to_string(), spans)
                .font(font)
                .color(t.text_base)
                .wrap_anywhere()
                .selectable(true)
                .grow(1.0)
                .min_w(0.0),
        )
}

/// Plain monospaced output under a command block (stdout and stderr), muted, selectable.
pub fn trace_output(t: &ThemeTokens, output: impl Into<String>) -> El {
    text(output.into())
        .key("output")
        .dir(rune::Direction::Ltr)
        .font(trace_mono(t))
        .color(t.text_muted)
        .wrap_anywhere()
        .selectable(true)
        .w_full()
        .min_w(0.0)
}

/// Muted text inside a step's detail (a read's full path, a note), wrapping anywhere.
pub fn trace_detail_text(t: &ThemeTokens, s: impl Into<String>) -> El {
    text(s.into())
        .font(trace_font(t))
        .color(t.text_base)
        .wrap_anywhere()
        .selectable(true)
        .w_full()
        .min_w(0.0)
}

/// Shell syntax ranges for [`command_block`]: the word in command position is a function,
/// later words are strings (flags stay plain), `$VAR`s and `NAME=value` prefixes are variables,
/// `#` comments are comments. Pipes, `;`, `&&` and `||` start a new command.
pub fn shell_highlights(cmd: &str) -> Vec<Highlight> {
    let bytes = cmd.as_bytes();
    let len = bytes.len();
    let is_op = |b: u8| matches!(b, b'|' | b'&' | b';' | b'(' | b')');
    let mut out: Vec<Highlight> = Vec::new();
    let mut expect_command = true;
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            expect_command = true;
            i += 1;
            continue;
        }
        if b.is_ascii_whitespace() || b == b'\\' {
            i += 1;
            continue;
        }
        if b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            let end = bytes[i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(len, |n| i + n);
            out.push((i..end, Paint::Kind(Syntax::Comment)));
            i = end;
            continue;
        }
        if is_op(b) {
            while i < len && is_op(bytes[i]) {
                i += 1;
            }
            expect_command = true;
            continue;
        }
        if matches!(b, b'>' | b'<') {
            while i < len && matches!(bytes[i], b'>' | b'<' | b'&') {
                i += 1;
            }
            continue;
        }
        let start = i;
        let mut quoted = false;
        while i < len {
            let c = bytes[i];
            if c == b'\'' || c == b'"' {
                quoted = true;
                i += 1;
                while i < len && bytes[i] != c {
                    if c == b'"' && bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(len);
                continue;
            }
            if c.is_ascii_whitespace() || is_op(c) || matches!(c, b'>' | b'<') {
                break;
            }
            i += 1;
        }
        let word = &bytes[start..i];
        let assignment =
            !quoted && word.first().is_some_and(u8::is_ascii_alphabetic) && word.contains(&b'=');
        let kind = if expect_command && assignment {
            Some(Syntax::Variable)
        } else if expect_command {
            expect_command = false;
            Some(Syntax::Function)
        } else if word.first() == Some(&b'$') {
            Some(Syntax::Variable)
        } else if word.first() == Some(&b'-') && !quoted {
            None
        } else {
            Some(Syntax::String)
        };
        if let Some(kind) = kind {
            out.push((start..i, Paint::Kind(kind)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(cmd: &str) -> Vec<(&str, Syntax)> {
        shell_highlights(cmd)
            .into_iter()
            .map(|(r, p)| match p {
                Paint::Kind(k) => (&cmd[r], k),
                Paint::Color(_) => panic!("shell ranges are token kinds"),
            })
            .collect()
    }

    #[test]
    fn shell_highlights_mark_commands_arguments_and_skip_flags() {
        assert_eq!(
            kinds("ls -R /tmp/scratch | head -50; wc -l 'a b.rs'"),
            vec![
                ("ls", Syntax::Function),
                ("/tmp/scratch", Syntax::String),
                ("head", Syntax::Function),
                ("wc", Syntax::Function),
                ("'a b.rs'", Syntax::String),
            ]
        );
        assert_eq!(
            kinds("RUST_LOG=debug cargo test $PKG # run it"),
            vec![
                ("RUST_LOG=debug", Syntax::Variable),
                ("cargo", Syntax::Function),
                ("test", Syntax::String),
                ("$PKG", Syntax::Variable),
                ("# run it", Syntax::Comment),
            ]
        );
    }

    #[test]
    fn shell_highlights_stay_on_char_boundaries() {
        let cmd = "echo \"héllo \\é\" && grep -r ünïcode";
        for (range, _) in shell_highlights(cmd) {
            assert!(cmd.is_char_boundary(range.start) && cmd.is_char_boundary(range.end));
        }
    }

    #[test]
    fn trace_cells_align_chevrons_flush_right_and_scope_note_hover_to_header() {
        use rune::{Cx, Env, Runtime};

        fn view(_: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            col().w_full().padding(16.0).child(trace_card(
                &t,
                [
                    TraceNote::new(
                        text("Body prose line 1\nBody prose line 2").font(trace_font(&t)),
                    )
                    .open(true)
                    .label("Thinking")
                    .on_toggle(|_| {})
                    .build(&k, &t),
                    TraceStep::new("Code Mode")
                        .status("Failed", Tone::Danger)
                        .open(false)
                        .on_toggle(|_| {})
                        .build(&k, &t),
                    code_block(
                        &k,
                        &t,
                        "raw-payload:t1",
                        "Raw payload",
                        "json",
                        &"{\n  \"a\": \"line\"\n}\n".repeat(40),
                        240.0,
                        vec![],
                        None,
                    ),
                ],
            ))
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (640.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let note_chev = rt.presented("note-chevron").expect("note chevron").0;
        let step_chev = rt.presented("step-chevron").expect("step chevron").0;
        assert!(
            (note_chev[0] - step_chev[0]).abs() < 1.0,
            "note chevron ({note_chev:?}) and step chevron ({step_chev:?}) must align flush right"
        );
        let note_hdr = rt.presented("note-header").expect("note header").0;
        let note_body = rt.presented("note-body").expect("note body").0;
        assert!(
            note_body[1] >= note_hdr[1] + note_hdr[3] - 0.5,
            "open TraceNote header ({note_hdr:?}) must sit above non-interactive body ({note_body:?})"
        );
        let scroll_rect = rt.presented("raw-payload:t1:scroll").expect("raw scroll").0;
        let header_rect = rt.presented("raw-payload:t1:header").expect("raw header").0;
        assert!(
            scroll_rect[3] <= 240.5,
            "code_block scroll viewport must honor max_height, got {scroll_rect:?}"
        );
        assert!(
            scroll_rect[1] >= header_rect[1] + header_rect[3] - 0.5,
            "code_block header ({header_rect:?}) must stay outside scrollable body ({scroll_rect:?})"
        );
    }

    #[test]
    fn trace_note_animates_open_and_close_without_reparenting_note_body() {
        use rune::{Cx, Env, Runtime};

        fn view(s: &AppState, _: &mut Cx<AppState>) -> El {
            let (k, t) = crate::theme::build_kit(false, false, false);
            let motion = s.motion_tokens();
            let open = s.chat_ui.is_reasoning_open("n1", false);
            let content = if open {
                text("Line 1\nLine 2\nLine 3\nLine 4\nLine 5\nLine 6")
                    .font(trace_font(&t))
                    .wrap()
            } else {
                text("Line 1").font(trace_font(&t)).truncate()
            };
            col().w_full().padding(16.0).child(trace_card(
                &t,
                [TraceNote::new(content)
                    .open(open)
                    .label("Thinking")
                    .body_transition(
                        motion.disclosure_body_transition().hold_layout(),
                        MotionIntent::NONE,
                    )
                    .on_toggle(|s: &mut AppState| {
                        let cur = s.chat_ui.is_reasoning_open("n1", false);
                        s.chat_ui.toggle_reasoning("n1", cur);
                    })
                    .build(&k, &t)],
            ))
        }

        let mut rt = Runtime::new(
            AppState::default(),
            view,
            (640.0, 480.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        // Closed note uses `note-preview`, never `note-body`.
        assert!(rt.presented("note-preview").is_some());
        assert!(rt.presented("note-body").is_none());
        let closed_w = rt.presented("note-header").expect("header").0[2];

        // Open note: `note-body` enters smoothly at full width below `note-header` without
        // sliding up into `note-header`.
        rt.update(|s, _| s.chat_ui.toggle_reasoning("n1", false));
        let mut open_body_h = 0.0_f32;
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("note-body") {
                assert!(
                    (r[2] - closed_w).abs() < 1.5,
                    "note-body must not pinch horizontally during open: got {}, expected {closed_w}",
                    r[2]
                );
                open_body_h = r[3];
            }
            if let Some((hdr, _)) = rt.presented("note-header")
                && let Some((body, _)) = rt.presented("note-body")
            {
                assert!(
                    body[1] >= hdr[1] + hdr[3] - 0.1,
                    "note-body must stay flush below note-header on open: hdr={hdr:?} body={body:?}"
                );
            }
        }
        assert!(rt.presented("note-preview").is_none());
        assert!(open_body_h > 80.0);

        // Close note: `note-body` shrinks smoothly in flow while `note-preview` appears in header.
        rt.update(|s, _| s.chat_ui.toggle_reasoning("n1", true));
        let mut saw_shrink = false;
        for _ in 0..35 {
            rt.frame(1.0 / 60.0);
            if let Some((r, _)) = rt.presented("note-body") {
                assert!(
                    (r[2] - closed_w).abs() < 1.5,
                    "note-body must not pinch horizontally during close: got {}, expected {closed_w}",
                    r[2]
                );
                if r[3] < open_body_h - 5.0 && r[3] > 5.0 {
                    saw_shrink = true;
                }
            }
        }
        assert!(
            saw_shrink,
            "closing TraceNote must smoothly collapse note-body height"
        );
        assert!(
            rt.presented("note-body").is_none(),
            "closed TraceNote body must unmount"
        );
        assert!(rt.presented("note-preview").is_some());
    }
}
