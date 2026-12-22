//! How the built-in pivot table styles look, in the parts that Excel's gallery shows.

use super::{LineKind, Pivot};
use crate::sheets::model::{CellFill, Edge, LineStyle, Rgb, StyleChange, Theme};
use crate::sheets::styles::tint;

const WHITE: Rgb = [255, 255, 255];

#[derive(Default, Clone, Copy)]
struct Part {
    fill: Option<Rgb>,
    text: Option<Rgb>,
    bold: bool,
    top: Option<Edge>,
    bottom: Option<Edge>,
}

impl Part {
    fn change(self) -> StyleChange {
        let mut change = StyleChange {
            fill: self.fill.map(CellFill::Solid),
            color: self.text,
            bold: self.bold.then_some(true),
            ..StyleChange::default()
        };
        change.borders.top = self.top;
        change.borders.bottom = self.bottom;
        change
    }
}

#[derive(Default)]
pub struct PivotParts {
    header: Part,
    /// The filters above the table.
    page: Part,
    /// The rows of the outermost field, and of those inside of it.
    outer: Part,
    inner: Part,
    body: Part,
    stripe: Option<Rgb>,
    total: Part,
}

/// The family, the group of seven in it, and the color of a style.
fn split(name: &str) -> Option<(&str, usize, usize)> {
    let name = name.strip_prefix("PivotStyle")?;
    let digits = name.find(|c: char| c.is_ascii_digit())?;
    let number: usize = name[digits..].parse().ok()?;
    let number = number.checked_sub(1).filter(|n| *n < 28)?;
    let family = &name[..digits];
    matches!(family, "Light" | "Medium" | "Dark").then_some((family, number / 7, number % 7))
}

pub fn is_known(name: &str) -> bool {
    split(name).is_some()
}

impl PivotParts {
    pub fn named(name: &str, theme: &Theme) -> Option<Self> {
        let (family, kind, color) = split(name)?;
        let dark = theme.colors[1];
        let accent = if color == 0 {
            dark
        } else {
            theme.colors[3 + color]
        };
        let shade = |amount: f64| {
            if color == 0 {
                // Tints of black: a share of white between the two.
                tint(WHITE, -(1.0 - amount) * 0.75)
            } else {
                tint(accent, amount)
            }
        };
        let line = |style: LineStyle, color: Rgb| Some(Edge { style, color });
        let bold = Part {
            bold: true,
            ..Part::default()
        };
        let filled = Part {
            fill: Some(accent),
            text: Some(WHITE),
            ..bold
        };
        let soft = Part {
            fill: Some(shade(0.8)),
            ..bold
        };
        Some(match (family, kind) {
            ("Light", 0 | 1) => {
                let edge = line(LineStyle::Thin, accent);
                Self {
                    header: Part {
                        bottom: edge,
                        ..bold
                    },
                    outer: if kind == 0 {
                        bold
                    } else {
                        Part {
                            bottom: edge,
                            ..bold
                        }
                    },
                    inner: bold,
                    stripe: Some(shade(0.8)),
                    total: Part { top: edge, ..bold },
                    ..Self::default()
                }
            }
            ("Light", _) => Self {
                header: Part {
                    bottom: line(LineStyle::Thin, shade(0.4)),
                    ..soft
                },
                page: Part {
                    bold: false,
                    ..soft
                },
                outer: bold,
                inner: bold,
                stripe: Some(shade(0.9)),
                total: Part {
                    top: line(LineStyle::Thin, shade(0.4)),
                    ..soft
                },
                ..Self::default()
            },
            ("Medium", 0) => Self {
                header: filled,
                outer: soft,
                inner: bold,
                stripe: Some(shade(0.8)),
                total: Part {
                    top: line(LineStyle::Double, accent),
                    ..bold
                },
                ..Self::default()
            },
            ("Medium", 1 | 3) => Self {
                header: filled,
                body: Part {
                    fill: Some(shade(0.8)),
                    ..Part::default()
                },
                outer: Part {
                    fill: Some(shade(0.6)),
                    ..bold
                },
                inner: soft,
                stripe: Some(shade(0.6)),
                total: Part {
                    fill: Some(shade(0.4)),
                    ..bold
                },
                ..Self::default()
            },
            ("Medium", _) => Self {
                header: Part {
                    fill: Some(dark),
                    ..filled
                },
                outer: filled,
                inner: soft,
                stripe: Some(shade(0.8)),
                total: Part {
                    fill: Some(dark),
                    ..filled
                },
                ..Self::default()
            },
            _ => {
                let deep = |amount: f64| tint(accent, -amount);
                let white = |fill: Rgb| Part {
                    fill: Some(fill),
                    text: Some(WHITE),
                    ..Part::default()
                };
                let body = if color == 0 { shade(0.35) } else { deep(0.25) };
                Self {
                    header: Part {
                        bold: true,
                        ..white(if color == 0 { dark } else { deep(0.5) })
                    },
                    body: white(body),
                    outer: Part {
                        bold: true,
                        ..white(accent)
                    },
                    inner: Part {
                        bold: true,
                        ..white(body)
                    },
                    stripe: Some(accent),
                    total: Part {
                        bold: true,
                        ..white(if color == 0 { dark } else { deep(0.5) })
                    },
                    ..Self::default()
                }
            }
        })
    }

    /// What the style changes for a cell of the pivot table.
    pub fn at(&self, pivot: &Pivot, row: u32, col: u32) -> StyleChange {
        if !pivot.area.contains(row, col) {
            return self.page.change();
        }
        let style = &pivot.style;
        let down = row - pivot.area.top;
        let right = col - pivot.area.left;
        if down < pivot.first_data_row {
            return if style.column_headers {
                self.header.change()
            } else {
                self.body.change()
            };
        }
        let line = pivot.row_lines.get((down - pivot.first_data_row) as usize);
        let Some(line) = line else {
            return self.body.change();
        };
        let is_header = line.kind == LineKind::Item && line.path.len() < pivot.rows.len();
        let part = match line.kind {
            LineKind::Grand => self.total,
            _ if !style.row_headers && right < pivot.first_data_col => self.body,
            LineKind::Subtotal(_) if line.path.len() == 1 => self.outer,
            LineKind::Subtotal(_) => self.inner,
            _ if is_header && line.path.len() == 1 => self.outer,
            _ if is_header => self.inner,
            _ => {
                let stripes = (style.row_stripes
                    && (down - pivot.first_data_row).is_multiple_of(2))
                    || (style.column_stripes
                        && right >= pivot.first_data_col
                        && (right - pivot.first_data_col).is_multiple_of(2));
                Part {
                    fill: self.stripe.filter(|_| stripes).or(self.body.fill),
                    ..self.body
                }
            }
        };
        part.change()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_style_has_a_look() {
        for family in ["Light", "Medium", "Dark"] {
            for number in 1..=28 {
                let name = format!("PivotStyle{family}{number}");
                assert!(
                    PivotParts::named(&name, &Theme::default()).is_some(),
                    "{name}"
                );
            }
        }
        for bad in [
            "PivotStyleLight0",
            "PivotStyleLight29",
            "PivotStyleé1",
            "Light16",
            "",
        ] {
            assert!(!is_known(bad), "{bad}");
        }
    }
}
