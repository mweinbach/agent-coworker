//! How the formatting of styles, and of what uses them, adds up.
//!
//! A .docx says at each place only what differs from the style there, so that a change of the
//! style shows. The `beyond` functions find that difference between two complete formattings.

use std::sync::Arc;

use super::props::{Border, Chars, Edges, Fonts, Paint, Para, Shade, Tab};

/// Text is 12 points unless a file says otherwise.
const USUAL_SIZE: u16 = 24;

/// `own`, with what it doesn't say from `under`.
pub fn text_over(own: Chars, under: &Chars) -> Chars {
    macro_rules! fill {
        ($($field:ident),+) => {
            Chars { $($field: own.$field.or_else(|| under.$field.clone()),)+ fonts: Fonts {
                latin: own.fonts.latin.or_else(|| under.fonts.latin.clone()),
                other: own.fonts.other.or_else(|| under.fonts.other.clone()),
                east_asia: own.fonts.east_asia.or_else(|| under.fonts.east_asia.clone()),
                complex: own.fonts.complex.or_else(|| under.fonts.complex.clone()),
            } }
        };
    }
    fill!(
        style,
        bold,
        bold_complex,
        italic,
        italic_complex,
        caps,
        small_caps,
        strike,
        double_strike,
        outline,
        shadow,
        emboss,
        imprint,
        hidden,
        color,
        spacing,
        scale,
        kern,
        raised,
        size,
        size_complex,
        highlight,
        underline,
        underline_color,
        border,
        shade,
        vertical,
        rtl,
        language
    )
}

/// `own`, with what it doesn't say from `under`. An own set of tabs stands for all of them.
pub fn para_over(own: Para, under: &Para) -> Para {
    macro_rules! fill {
        ($($field:ident),+) => {
            Para {
                $($field: own.$field.or_else(|| under.$field.clone()),)+
                borders: Edges {
                    top: own.borders.top.or(under.borders.top),
                    left: own.borders.left.or(under.borders.left),
                    bottom: own.borders.bottom.or(under.borders.bottom),
                    right: own.borders.right.or(under.borders.right),
                    inside_h: own.borders.inside_h.or(under.borders.inside_h),
                    inside_v: None,
                },
                tabs: if own.tabs.is_empty() { under.tabs.clone() } else { own.tabs },
            }
        };
    }
    fill!(
        style,
        keep_next,
        keep_lines,
        page_break_before,
        frame,
        widow_control,
        list,
        no_line_numbers,
        shade,
        no_hyphens,
        rtl,
        before,
        after,
        before_auto,
        after_auto,
        line,
        left,
        right,
        first,
        contextual,
        align,
        outline,
        mirror
    )
}

/// What `own` says that the styles under it don't. `style` is the paragraph style and `run` the
/// character style.
pub fn text_beyond(own: &Chars, style: &Chars, run: Option<&Chars>) -> Chars {
    let off = Chars {
        bold: Some(false),
        bold_complex: Some(false),
        italic: Some(false),
        italic_complex: Some(false),
        caps: Some(false),
        small_caps: Some(false),
        strike: Some(false),
        double_strike: Some(false),
        outline: Some(false),
        shadow: Some(false),
        emboss: Some(false),
        imprint: Some(false),
        hidden: Some(false),
        rtl: Some(false),
        color: Some(Paint::Auto),
        spacing: Some(0),
        scale: Some(100),
        kern: Some(0),
        raised: Some(0),
        size: Some(USUAL_SIZE),
        highlight: Some("none"),
        underline: Some("none"),
        border: Some(Border::NONE),
        shade: Some(Shade::solid(Paint::Auto)),
        vertical: Some("baseline"),
        ..Chars::default()
    };
    let none = Chars::default();
    let run = run.unwrap_or(&none);
    let mut out = Chars::default();
    // Switches of the two styles cancel each other out.
    macro_rules! switches {
        ($($field:ident),+) => { $(
            let both = style.$field.unwrap_or(false) ^ run.$field.unwrap_or(false);
            if own.$field.unwrap_or(false) != both {
                out.$field = own.$field.or(off.$field);
            }
        )+ };
    }
    macro_rules! values {
        ($($field:ident).+; $($more:tt)*) => {
            let under = run.$($field).+.clone().or_else(|| style.$($field).+.clone());
            let value = own.$($field).+.clone().or_else(|| off.$($field).+.clone());
            if value != under.or_else(|| off.$($field).+.clone()) {
                out.$($field).+ = value;
            }
            values!($($more)*);
        };
        () => {};
    }
    switches!(
        bold,
        bold_complex,
        italic,
        italic_complex,
        caps,
        small_caps,
        strike,
        outline,
        shadow,
        emboss,
        imprint,
        hidden
    );
    values!(
        fonts.latin; fonts.other; fonts.east_asia; fonts.complex; double_strike; rtl; color;
        spacing; scale; kern; raised; size; size_complex; highlight; underline; underline_color;
        border; shade; vertical; language;
    );
    out
}

fn edges_beyond(own: &Edges, under: &Edges) -> Edges {
    let one = |own: Option<Border>, under: Option<Border>| {
        let own = own.unwrap_or(Border::NONE);
        (own != under.unwrap_or(Border::NONE)).then_some(own)
    };
    Edges {
        top: one(own.top, under.top),
        left: one(own.left, under.left),
        bottom: one(own.bottom, under.bottom),
        right: one(own.right, under.right),
        inside_h: one(own.inside_h, under.inside_h),
        inside_v: None,
    }
}

/// What `own` says that its style doesn't.
pub fn para_beyond(own: &Para, style: &Para) -> Para {
    let off = Para {
        keep_next: Some(false),
        keep_lines: Some(false),
        page_break_before: Some(false),
        no_line_numbers: Some(false),
        shade: Some(Shade::solid(Paint::Auto)),
        no_hyphens: Some(false),
        rtl: Some(false),
        before: Some(0),
        after: Some(0),
        before_auto: Some(false),
        after_auto: Some(false),
        line: Some((240, "auto")),
        left: Some(0),
        right: Some(0),
        first: Some(0),
        contextual: Some(false),
        align: Some("left"),
        outline: Some(9),
        list: Some((0, 0)),
        ..Para::default()
    };
    let mut out = Para {
        frame: own.frame.clone(),
        borders: edges_beyond(&own.borders, &style.borders),
        ..Para::default()
    };
    macro_rules! values {
        ($($field:ident),+) => { $(
            let value = own.$field.or(off.$field);
            if value != style.$field.or(off.$field) {
                out.$field = value;
            }
        )+ };
    }
    values!(
        keep_next,
        keep_lines,
        page_break_before,
        widow_control,
        list,
        no_line_numbers,
        shade,
        no_hyphens,
        rtl,
        before,
        after,
        before_auto,
        after_auto,
        line,
        left,
        right,
        first,
        contextual,
        align,
        outline
    );
    if own.tabs != style.tabs {
        out.tabs.clone_from(&own.tabs);
        for tab in &style.tabs {
            if !own.tabs.iter().any(|t| t.position == tab.position) {
                out.tabs.push(Tab {
                    align: "clear",
                    leader: "none",
                    ..*tab
                });
            }
        }
    }
    out
}

/// The formatting of text that nothing says more about.
pub fn usual(font: Option<Arc<str>>) -> Chars {
    Chars {
        fonts: font.map(|f| Fonts::all(&f)).unwrap_or_default(),
        size: Some(USUAL_SIZE),
        ..Chars::default()
    }
}
