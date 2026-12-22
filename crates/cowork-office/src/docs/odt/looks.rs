//! What the properties of a style say about text and paragraphs.

use std::collections::HashMap;
use std::sync::Arc;

use super::super::wml::{Border, Chars, Paint, Para, Shade, Tab, para_over, text_over};
use super::values::{Node, attr, border, border_space, elements, half_points, paint, share, twips};

const MAX_TABS: usize = 64;

/// The properties of a style, or of several put together.
#[derive(Debug, Clone, Default)]
pub struct Props {
    pub chars: Chars,
    /// The size as a share of the one it is based on.
    pub share: Option<f64>,
    pub para: Para,
    /// Counted from where the paragraph starts.
    pub tabs: Option<Vec<Tab>>,
    /// `page` or `column`.
    pub break_before: Option<&'static str>,
    pub break_after: Option<&'static str>,
    pub page_number: Option<u32>,
}

fn is_on(value: &str) -> bool {
    value == "true" || value == "always"
}

fn break_kind(value: &str) -> &'static str {
    match value {
        "page" => "page",
        "column" => "column",
        _ => "none",
    }
}

fn underline(style: &str, kind: &str, is_bold: bool) -> &'static str {
    match (style, kind == "double", is_bold) {
        ("none", ..) => "none",
        ("dotted", _, false) => "dotted",
        ("dotted", _, true) => "dottedHeavy",
        ("dash", _, false) => "dash",
        ("dash", _, true) => "dashedHeavy",
        ("long-dash", _, false) => "dashLong",
        ("long-dash", _, true) => "dashLongHeavy",
        ("dot-dash", _, false) => "dotDash",
        ("dot-dash", _, true) => "dashDotHeavy",
        ("dot-dot-dash", _, false) => "dotDotDash",
        ("dot-dot-dash", _, true) => "dashDotDotHeavy",
        ("wave", true, _) => "wavyDouble",
        ("wave", _, false) => "wave",
        ("wave", _, true) => "wavyHeavy",
        (_, true, _) => "double",
        (_, _, true) => "thick",
        _ => "single",
    }
}

impl Props {
    pub fn read(style: Node<'_>, fonts: &HashMap<&str, Arc<str>>) -> Self {
        let mut out = Self::default();
        for part in elements(style) {
            match part.tag_name().name() {
                "text-properties" => out.read_text(part, fonts),
                "paragraph-properties" => out.read_para(part),
                _ => {}
            }
        }
        out
    }

    /// These properties, with what they don't say from `under`.
    pub fn over(self, under: &Self) -> Self {
        let mut chars = text_over(self.chars, &under.chars);
        let mut rest = under.share;
        if let Some(share) = self.share {
            match under.chars.size {
                Some(size) => {
                    let size = (f64::from(size) * share).round().clamp(2.0, 3276.0);
                    chars.size = Some(size as u16);
                }
                None => rest = Some(share * under.share.unwrap_or(1.0)),
            }
        }
        Self {
            chars,
            share: rest,
            para: para_over(self.para, &under.para),
            tabs: self.tabs.or_else(|| under.tabs.clone()),
            break_before: self.break_before.or(under.break_before),
            break_after: self.break_after.or(under.break_after),
            page_number: self.page_number.or(under.page_number),
        }
    }

    fn read_text(&mut self, node: Node<'_>, fonts: &HashMap<&str, Arc<str>>) {
        let of = |name: &str| attr(node, name);
        let chars = &mut self.chars;
        let is_bold = |v: &str| v == "bold" || v.parse::<u32>().is_ok_and(|w| w >= 600);
        chars.bold = of("font-weight").map(is_bold);
        chars.bold_complex = of("font-weight-complex").map(is_bold);
        chars.italic = of("font-style").map(|v| v != "normal");
        chars.italic_complex = of("font-style-complex").map(|v| v != "normal");
        let font = |name: &str, family: &str| {
            let named = of(name).map(|n| fonts.get(n).cloned().unwrap_or_else(|| n.into()));
            named.or_else(|| font_family(of(family)?))
        };
        chars.fonts.latin = font("font-name", "font-family");
        chars.fonts.other.clone_from(&chars.fonts.latin);
        chars.fonts.east_asia = font("font-name-asian", "font-family-asian");
        chars.fonts.complex = font("font-name-complex", "font-family-complex");
        if let Some(size) = of("font-size") {
            self.share = share(size);
            chars.size = half_points(size);
        }
        chars.size_complex = of("font-size-complex").and_then(half_points);

        if let Some(style) = of("text-underline-style") {
            let is_wide = of("text-underline-width").is_some_and(|w| matches!(w, "bold" | "thick"));
            let kind = of("text-underline-type").unwrap_or_default();
            chars.underline = Some(match of("text-underline-mode") {
                Some("skip-white-space") if style == "solid" && !is_wide => "words",
                _ => underline(style, kind, is_wide),
            });
            chars.underline_color = of("text-underline-color").map(paint);
        }
        let line = of("text-line-through-style").or_else(|| of("text-line-through-type"));
        if let Some(line) = line {
            let is_double = of("text-line-through-type") == Some("double");
            chars.strike = Some(line != "none" && !is_double);
            chars.double_strike = Some(line != "none" && is_double);
        }
        if let Some(place) = of("text-position") {
            let mut parts = place.split_whitespace();
            let up = parts.next().unwrap_or_default();
            chars.vertical = Some(match up {
                "super" => "superscript",
                "sub" => "subscript",
                up => match share(up).unwrap_or(0.0) {
                    0.0 => "baseline",
                    up if up > 0.0 => "superscript",
                    _ => "subscript",
                },
            });
        }
        if let Some(color) = of("color") {
            chars.color = Some(paint(color));
        }
        if of("use-window-font-color") == Some("true") {
            chars.color = Some(Paint::Auto);
        }
        chars.shade = of("background-color").map(|v| Shade::solid(paint(v)));
        chars.hidden = of("display").map(|v| v == "none");
        chars.caps = of("text-transform").map(|v| v == "uppercase");
        chars.small_caps = of("font-variant").map(|v| v == "small-caps");
        chars.spacing = of("letter-spacing").map(|v| twips(v).unwrap_or(0));
        let scale = of("text-scale").and_then(share);
        chars.scale = scale.map(|s| (s * 100.0).round().clamp(1.0, 600.0) as u16);
        chars.kern = of("letter-kerning").map(|v| u16::from(is_on(v)));
        chars.outline = of("text-outline").map(is_on);
        chars.shadow = of("text-shadow").map(|v| v != "none");
        if let Some(relief) = of("font-relief") {
            chars.emboss = Some(relief == "embossed");
            chars.imprint = Some(relief == "engraved");
        }
        chars.border = of("border").map(border);
        if let Some(language) = of("language").filter(|l| *l != "none" && *l != "zxx") {
            let country = of("country").filter(|c| *c != "none");
            chars.language = Some(match country {
                Some(country) => format!("{language}-{country}").into(),
                None => language.into(),
            });
        }
    }

    fn read_para(&mut self, node: Node<'_>) {
        let of = |name: &str| attr(node, name);
        let length = |name: &str| of(name).and_then(twips);
        let para = &mut self.para;
        let all = length("margin");
        para.left = length("margin-left").or(all);
        para.right = length("margin-right").or(all);
        para.before = length("margin-top").or(all);
        para.after = length("margin-bottom").or(all);
        para.first = length("text-indent");
        if of("auto-text-indent") == Some("true") {
            // As wide as one letter of usual text.
            para.first = Some(240);
        }
        if let Some(height) = of("line-height") {
            para.line = match (share(height), twips(height)) {
                (Some(share), _) => Some(((share * 240.0).round() as i32, "auto")),
                (_, Some(height)) => Some((height, "exact")),
                _ => Some((240, "auto")),
            };
        } else if let Some(height) = length("line-height-at-least") {
            para.line = Some((height, "atLeast"));
        }
        para.align = of("text-align").map(|v| match v {
            "center" => "center",
            "justify" => "both",
            "end" | "right" => "right",
            _ => "left",
        });
        para.keep_lines = of("keep-together").map(is_on);
        para.keep_next = of("keep-with-next").map(is_on);
        let lines = of("widows").or_else(|| of("orphans"));
        para.widow_control = lines.map(|v| v.parse::<u32>().is_ok_and(|n| n > 1));
        para.contextual = of("contextual-spacing").map(is_on);
        para.no_line_numbers = of("number-lines").map(|v| v == "false");
        para.shade = of("background-color").map(|v| Shade::solid(paint(v)));
        para.rtl = of("writing-mode")
            .filter(|v| *v != "page")
            .map(|v| v.starts_with("rl"));
        // The format has the start of the line where Word has the left.
        if para.rtl == Some(true) {
            para.align = match of("text-align") {
                Some("left") => Some("right"),
                Some("right") => Some("left"),
                _ => para.align,
            };
        }
        self.break_before = of("break-before").map(break_kind);
        self.break_after = of("break-after").map(break_kind);
        self.page_number = of("page-number").and_then(|v| v.parse().ok());
        let edges = &mut para.borders;
        let sides = [
            (&mut edges.top, "border-top", "padding-top"),
            (&mut edges.left, "border-left", "padding-left"),
            (&mut edges.bottom, "border-bottom", "padding-bottom"),
            (&mut edges.right, "border-right", "padding-right"),
        ];
        for (edge, name, padding) in sides {
            let line = of(name).or_else(|| of("border")).map(border);
            let space = of(padding).or_else(|| of("padding")).and_then(border_space);
            *edge = line.map(|line| Border {
                space: space.unwrap_or(0),
                ..line
            });
        }
        if let Some(stops) = super::values::child(node, "tab-stops") {
            let stops = elements(stops).take(MAX_TABS).filter_map(tab);
            self.tabs = Some(stops.collect());
        }
    }

    /// The paragraph with its tabs counted from the margin of the page.
    pub fn whole_para(&self, tabs_from_margin: bool) -> Para {
        let mut para = self.para.clone();
        let from = match tabs_from_margin {
            true => 0,
            false => para.left.unwrap_or(0),
        };
        let tabs = self.tabs.iter().flatten();
        para.tabs = tabs
            .map(|t| Tab {
                position: t.position.saturating_add(from),
                ..*t
            })
            .collect();
        para
    }
}

/// The first font of a list of them.
pub fn font_family(raw: &str) -> Option<Arc<str>> {
    let first = raw.split(',').next()?.trim().trim_matches(['\'', '"']);
    (!first.is_empty()).then(|| first.into())
}

fn tab(stop: Node<'_>) -> Option<Tab> {
    let leader = attr(stop, "leader-style").unwrap_or("none");
    let sign = attr(stop, "leader-text").unwrap_or_default();
    Some(Tab {
        position: twips(attr(stop, "position")?)?,
        align: match attr(stop, "type") {
            Some("center") => "center",
            Some("right") => "right",
            Some("char") => "decimal",
            _ => "left",
        },
        leader: match (leader, sign) {
            ("none", _) => "none",
            (_, "-") => "hyphen",
            (_, "_") => "underscore",
            (_, "\u{b7}") => "middleDot",
            ("solid", "") => "underscore",
            _ => "dot",
        },
    })
}
