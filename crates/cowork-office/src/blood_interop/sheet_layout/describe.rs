//! A workbook and the steps of a drawing as JSON, for both sides of the comparison.

use serde_json::{Map, Value as Json, json};

use crate::render::{Color, Fill, LineCap, LineJoin, Op, Path, Rect, Stroke, Transform};
use crate::sheets::charts::{Axis, Chart, Plot, PlotKind};
use crate::sheets::looks::CellLook;
use crate::sheets::model::{
    Borders, CellFill, CondKind, CondValue, Drawing, DrawingKind, LineStyle, PageSetup, Rgb, Sheet,
    Style, StyleChange, Value, Workbook, cell_name,
};
use crate::sheets::pivot::LineKind;
use crate::sheets::slicers::{Face, Slicer};

/// `value`, or nothing if it is the usual one.
fn unusual<T: PartialEq + serde::Serialize>(value: T, usual: T) -> Json {
    if value == usual {
        Json::Null
    } else {
        json!(value)
    }
}

/// Without what is not there, which the other side takes as the usual.
fn tidy(value: Json) -> Json {
    match value {
        Json::Object(all) => Json::Object(
            all.into_iter()
                .map(|(k, v)| (k, tidy(v)))
                .filter(|(_, v)| match v {
                    Json::Null | Json::Bool(false) => false,
                    Json::String(s) => !s.is_empty(),
                    Json::Array(a) => !a.is_empty(),
                    Json::Object(o) => !o.is_empty(),
                    _ => true,
                })
                .collect::<Map<_, _>>(),
        ),
        Json::Array(all) => Json::Array(all.into_iter().map(tidy).collect()),
        other => other,
    }
}

pub fn hex([r, g, b]: Rgb) -> String {
    format!("{r:02x}{g:02x}{b:02x}")
}

fn line(style: LineStyle) -> &'static str {
    let mut names = LineStyle::NAMES.iter();
    names.find(|n| n.1 == style).expect("a name").0
}

fn borders(b: &Borders) -> Json {
    let edge =
        |e: &Option<crate::sheets::model::Edge>| e.map(|e| json!([line(e.style), hex(e.color)]));
    json!({"left": edge(&b.left), "right": edge(&b.right), "top": edge(&b.top), "bottom": edge(&b.bottom), "up": edge(&b.diagonal_up), "down": edge(&b.diagonal_down)})
}

fn fill(fill: &CellFill) -> Json {
    match fill {
        CellFill::Solid(color) => json!(hex(*color)),
        CellFill::Gradient(degrees, stops) => {
            let stops: Vec<_> = stops.iter().map(|s| json!([s.0, hex(s.1)])).collect();
            json!({"degrees": degrees, "stops": stops})
        }
    }
}

fn font(f: &crate::sheets::model::Font) -> Json {
    json!({"name": *f.name, "size": unusual(f.size, 11.0), "bold": f.bold, "italic": f.italic, "underline": f.underline, "strike": f.strike, "script": unusual(f.script, 0), "color": f.color.map(hex)})
}

fn style(s: &Style) -> Json {
    let a = &s.align;
    json!({
        "font": font(&s.font), "fill": s.fill.as_ref().map(fill), "borders": borders(&s.borders), "format": unusual(&*s.number_format, "General"),
        "h": unusual(format!("{:?}", a.horizontal), "General".into()), "v": unusual(format!("{:?}", a.vertical), "Bottom".into()), "wrap": a.wrap, "shrink": a.shrink,
        "indent": unusual(a.indent, 0), "rotation": unusual(a.rotation, 0),
    })
}

fn change(c: &StyleChange) -> Json {
    // `false` is different from nothing here.
    let flag = |f: Option<bool>| f.map(u8::from);
    json!({
        "bold": flag(c.bold), "italic": flag(c.italic), "underline": flag(c.underline), "strike": flag(c.strike), "color": c.color.map(hex),
        "fill": c.fill.as_ref().map(fill), "borders": borders(&c.borders), "format": c.number_format.as_deref(),
    })
}

fn limit(v: &CondValue) -> Json {
    match v {
        CondValue::Min => json!(["min"]),
        CondValue::Max => json!(["max"]),
        CondValue::Number(n) => json!(["number", n]),
        CondValue::Percent(n) => json!(["percent", n]),
        CondValue::Percentile(n) => json!(["percentile", n]),
        CondValue::Formula(f) => json!(["formula", f]),
    }
}

fn rule(kind: &CondKind) -> Json {
    match kind {
        CondKind::CellIs(op, formulas) => json!(["cell", op, formulas]),
        CondKind::Expression(f) => json!(["formula", f]),
        CondKind::ColorScale(points) => {
            let points: Vec<_> = points
                .iter()
                .map(|p| json!([limit(&p.0), hex(p.1)]))
                .collect();
            json!(["scale", points])
        }
        CondKind::DataBar {
            low,
            high,
            color,
            show_value,
        } => json!(["bar", limit(low), limit(high), hex(*color), show_value]),
        CondKind::IconSet {
            name,
            thresholds,
            reverse,
            show_value,
        } => {
            let limits: Vec<_> = thresholds.iter().map(limit).collect();
            json!(["icons", name, limits, reverse, show_value])
        }
        CondKind::Top {
            rank,
            percent,
            bottom,
        } => json!(["top", rank, percent, bottom]),
        CondKind::AboveAverage {
            above,
            or_equal,
            deviations,
        } => json!(["average", above, or_equal, deviations]),
        CondKind::Duplicates { unique } => json!(["duplicates", unique]),
        CondKind::Text(op, text) => json!(["text", op, text]),
        CondKind::Blanks(is) => json!(["blanks", is]),
        CondKind::Errors(is) => json!(["errors", is]),
        CondKind::Other(name) => json!(["other", name]),
    }
}

fn axis(a: &Axis) -> Json {
    json!({"title": a.title, "min": a.min, "max": a.max, "step": a.step, "log": a.log, "format": a.format, "hidden": a.hidden, "bare": a.bare, "gridlines": a.gridlines, "reversed": a.reversed})
}

fn plot(p: &Plot) -> Json {
    let kind = match p.kind {
        PlotKind::Column(s) => json!(["column", format!("{s:?}")]),
        PlotKind::Bar(s) => json!(["bar", format!("{s:?}")]),
        PlotKind::Line(s) => json!(["line", format!("{s:?}")]),
        PlotKind::Area(s) => json!(["area", format!("{s:?}")]),
        PlotKind::Pie(hole) => json!(["pie", hole]),
        PlotKind::Scatter(lines) => json!(["scatter", lines]),
    };
    let series: Vec<_> = (p.series.iter())
        .map(|s| {
            let points: Vec<_> = s.point_colors.iter().map(|p| json!([p.0, hex(p.1)])).collect();
            json!({
                "name": s.name, "name_ref": s.name_ref, "categories": s.categories, "categories_ref": s.categories_ref, "xs": s.xs, "values": s.values,
                "values_ref": s.values_ref, "format": s.format, "color": s.color.map(hex), "points": points, "markers": s.markers, "smooth": s.smooth,
                "width": s.width, "labels": s.labels, "percent_labels": s.percent_labels,
            })
        })
        .collect();
    json!({"kind": kind, "series": series, "secondary": p.secondary, "gap": p.gap})
}

pub fn chart(c: &Chart) -> Json {
    tidy(json!({
        "title": c.title, "plots": c.plots.iter().map(plot).collect::<Vec<_>>(), "legend": c.legend.map(|l| format!("{l:?}")),
        "category_axis": axis(&c.category_axis), "value_axis": axis(&c.value_axis), "second_axis": axis(&c.second_axis), "missing": c.missing,
    }))
}

pub fn slicer(s: &Slicer) -> Json {
    let face = match &s.face {
        Face::Buttons(b) => {
            let items: Vec<_> = b
                .items
                .iter()
                .map(|i| json!([i.text, i.chosen, i.empty]))
                .collect();
            json!({"columns": b.columns, "row_height": b.row_height, "items": items})
        }
        Face::Timeline(t) => {
            json!({"level": format!("{:?}", t.level), "chosen": t.chosen, "first": t.first, "end": t.end, "scroll": t.scroll})
        }
    };
    tidy(
        json!({"name": s.name, "caption": s.caption, "shows_caption": s.shows_caption, "style": s.style, "face": face}),
    )
}

fn drawing(d: &Drawing) -> Json {
    let point = |p: &crate::sheets::model::AnchorPoint| json!([p.row, p.col, p.dx, p.dy]);
    let kind = match &d.kind {
        DrawingKind::Picture { part, crop } => json!({"picture": part, "crop": crop}),
        DrawingKind::Chart(c) => json!({"chart": chart(c)}),
        DrawingKind::Slicer(s) => json!({"slicer": slicer(s)}),
        DrawingKind::Other(what) => json!({"other": what}),
        DrawingKind::Shape(s) => json!({"shape": {
            "outline": s.outline, "handles": s.handles, "is_text_box": s.is_text_box, "is_line": s.is_line, "text": s.text, "font": s.font, "size": s.size,
            "bold": s.bold, "italic": s.italic, "underline": s.underline, "color": s.color.map(hex), "align": format!("{:?}", s.align),
            "is_centered": s.is_centered, "is_at_bottom": s.is_at_bottom, "fill": s.fill.map(hex), "transparency": s.transparency, "line": s.line.map(hex),
            "weight": s.weight, "dash": s.dash, "arrow_at_start": s.arrows[0], "arrow_at_end": s.arrows[1],
        }}),
    };
    let setup = &d.setup;
    json!({
        "name": d.name, "start": point(&d.anchor.from), "end": d.anchor.to.as_ref().map(point), "size": d.anchor.size, "kind": kind,
        "rotation": setup.rotation, "flip_across": setup.flips[0], "flip_down": setup.flips[1], "link": setup.link.as_ref().map(|l| &l.0),
    })
}

fn sheet(s: &Sheet) -> Json {
    let rows: Vec<_> = (s.rows.iter())
        .map(|(at, r)| {
            let cells: Vec<_> = (r.cells.iter())
                .map(|(col, c)| {
                    let value = match &c.value {
                        Value::Empty => Json::Null,
                        Value::Number(n) => json!(n),
                        Value::Text(t) => json!(**t),
                        Value::Bool(b) => json!(b),
                        Value::Error(e) => json!([e.as_str()]),
                    };
                    let mut cell = vec![json!(col), value, json!(c.style)];
                    if c.formula.is_some() || c.extra.is_some() {
                        let extra = c.extra.as_deref();
                        let rich: Vec<_> = (c.rich().iter())
                            .map(|r| json!({"text": r.text, "font": r.font.as_ref().map(font)}))
                            .collect();
                        cell.push(json!({"formula": c.formula.as_deref(), "rich": rich, "shown": extra.and_then(|e| e.shown.as_ref())}));
                    }
                    Json::Array(cell)
                })
                .collect();
            json!({"at": at, "height": r.height, "hidden": r.hidden, "style": r.style, "cells": cells})
        })
        .collect();
    let columns: Vec<_> = (s.columns.iter())
        .map(|c| json!({"first": c.first, "last": c.last, "width": c.width, "hidden": c.hidden, "style": c.style}))
        .collect();
    let tables: Vec<_> = (s.tables.iter())
        .map(|t| {
            json!({
                "name": t.name, "area": t.area.to_string(), "header_rows": t.header_rows, "totals_rows": t.totals_rows, "style": t.style,
                "row_stripes": t.row_stripes, "col_stripes": t.col_stripes, "first_column": t.first_column, "last_column": t.last_column,
                "shows_filter": t.shows_filter,
            })
        })
        .collect();
    let pivots: Vec<_> = (s.pivots.iter())
        .map(|p| {
            let lines: Vec<_> = (p.row_lines.iter())
                .map(|l| {
                    let kind = match l.kind {
                        LineKind::Item => "item",
                        LineKind::Subtotal(_) => "subtotal",
                        LineKind::Grand => "grand",
                        LineKind::Blank => "blank",
                    };
                    json!([kind, l.path.len()])
                })
                .collect();
            json!({
                "area": p.area.to_string(), "first_data_row": p.first_data_row, "first_data_col": p.first_data_col, "levels": p.rows.len(), "pages": p.pages.len(),
                "wrap": p.page_wrap, "across": p.page_across, "style": p.style.name.as_deref(), "row_headers": p.style.row_headers, "column_headers": p.style.column_headers,
                "row_stripes": p.style.row_stripes, "column_stripes": p.style.column_stripes, "lines": lines,
            })
        })
        .collect();
    let rules: Vec<_> = (s.conditional.iter())
        .map(|r| {
            let areas: Vec<_> = r.areas.iter().map(ToString::to_string).collect();
            json!({"areas": areas, "kind": rule(&r.kind), "priority": r.priority, "stop": r.stop, "change": change(&r.change)})
        })
        .collect();
    let comments: Vec<_> = (s.comments.iter())
        .map(|c| json!({"row": c.row, "col": c.col, "author": c.author, "text": c.text, "is_shown": c.is_shown, "size": c.size}))
        .collect();
    let p = &s.page;
    let page = json!({
        "landscape": p.landscape, "paper": p.paper, "scale": p.scale, "fit": p.fit, "margins": p.margins, "edges": p.edges, "gridlines": p.gridlines,
        "headings": p.headings, "center_horizontally": p.center_horizontally, "center_vertically": p.center_vertically,
        "over_then_down": p.over_then_down, "black_and_white": p.black_and_white, "draft": p.draft, "first_page": p.first_page,
        "row_breaks": p.row_breaks, "col_breaks": p.col_breaks, "header": p.header, "footer": p.footer,
    });
    json!({
        "name": s.name, "visibility": format!("{:?}", s.visibility), "rows": rows, "columns": columns, "width": s.default_col_width,
        "height": s.default_row_height, "merges": s.merges.iter().map(ToString::to_string).collect::<Vec<_>>(), "hide_gridlines": s.hide_gridlines,
        "right_to_left": s.right_to_left, "auto_filter": s.auto_filter.map(|a| a.to_string()), "tables": tables, "pivots": pivots, "rules": rules,
        "drawings": s.drawings.iter().map(drawing).collect::<Vec<_>>(), "comments": comments,
        "links": s.links.iter().map(|l| json!([l.0.to_string(), l.1])).collect::<Vec<_>>(),
        "hide_zeros": s.view.hide_zeros, "show_formulas": s.view.show_formulas, "hide_headings": s.view.hide_headings,
        "page": if *p == PageSetup::default() { Json::Null } else { page },
    })
}

pub fn workbook(book: &Workbook) -> Json {
    let names: Vec<_> = (book.names.iter())
        .map(|n| json!({"name": n.name, "sheet": n.sheet, "formula": n.formula}))
        .collect();
    tidy(json!({
        "date1904": book.date1904, "active": book.active, "styles": book.styles.iter().map(style).collect::<Vec<_>>(), "names": names,
        "colors": book.theme.colors.map(hex), "major_font": *book.theme.major_font, "minor_font": *book.theme.minor_font, "notes": book.notes,
        "sheets": book.sheets.iter().map(sheet).collect::<Vec<_>>(),
    }))
}

/// The only font that is the same everywhere.
pub const BUNDLED_FAMILY: &str = "Noto Sans";

/// How a cell looks, but for its text.
pub fn look(l: &CellLook) -> Json {
    let icon = l.icon.map(|i| format!("{:?} {}", i.shape, hex(i.color)));
    let mut own = style(&l.style);
    own["bar"] = json!(
        l.bar
            .map(|b| json!([round(b.start), round(b.end), hex(b.color)]))
    );
    own["icon"] = json!(icon);
    own["text_color"] = json!(l.text.color.map(hex));
    own["filler"] = json!(l.text.fill.map(|f| (f.0, u32::from(f.1))));
    tidy(own)
}

/// Every cell with a look, by the look.
pub fn looks(all: impl Iterator<Item = (u32, u32, CellLook)>) -> Json {
    let mut groups: Vec<(Json, String)> = Vec::new();
    let mut texts = Map::new();
    for (row, col, own) in all {
        let name = cell_name(row, col);
        if !own.text.text.is_empty() {
            texts.insert(name.clone(), json!(own.text.text));
        }
        let own = look(&own);
        match groups.iter_mut().find(|g| g.0 == own) {
            Some(group) => {
                group.1.push(' ');
                group.1.push_str(&name);
            }
            None => groups.push((own, name)),
        }
    }
    json!({"groups": groups, "texts": texts})
}

pub fn round(x: f32) -> f64 {
    let x = (f64::from(x) * 100.0).round() / 100.0;
    if x == 0.0 { 0.0 } else { x }
}

type Bounds = [f32; 4];

/// The steps without groups, in the space of the page.
#[derive(Default)]
struct Flat {
    steps: Vec<Json>,
}

fn rgba(c: Color) -> String {
    let Color { r, g, b, a } = c;
    if a == 255 {
        hex([r, g, b])
    } else {
        format!("{}{a:02x}", hex([r, g, b]))
    }
}

fn at(t: Transform, x: f32, y: f32) -> (f32, f32) {
    let mut p = tiny_skia::Point::from_xy(x, y);
    t.map_point(&mut p);
    (p.x, p.y)
}

fn bounds(t: Transform, path: &Path) -> Bounds {
    let r = path.bounds();
    let corners = [
        (r.left(), r.top()),
        (r.right(), r.top()),
        (r.left(), r.bottom()),
        (r.right(), r.bottom()),
    ];
    let mut out = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (x, y) in corners {
        let (x, y) = at(t, x, y);
        out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
    }
    out
}

fn stops(all: &[crate::render::GradientStop]) -> Vec<Json> {
    all.iter()
        .map(|s| json!([round(s.offset), rgba(s.color)]))
        .collect()
}

fn scale_of(t: Transform) -> f32 {
    t.sx.hypot(t.ky)
}

fn paint(fill: &Fill, t: Transform) -> Json {
    match fill {
        Fill::Solid(c) => json!(rgba(*c)),
        Fill::Linear {
            from,
            to,
            stops: all,
        } => {
            let (from, to) = (at(t, from.0, from.1), at(t, to.0, to.1));
            json!([
                "linear",
                round(from.0),
                round(from.1),
                round(to.0),
                round(to.1),
                stops(all)
            ])
        }
        Fill::Radial {
            center,
            radius,
            stops: all,
        } => {
            let center = at(t, center.0, center.1);
            json!([
                "radial",
                round(center.0),
                round(center.1),
                round(radius * scale_of(t)),
                stops(all)
            ])
        }
        Fill::Tile { .. } => json!(["tile"]),
    }
}

fn pen(s: &Stroke, t: Transform) -> Json {
    let scale = scale_of(t);
    let dash: Vec<_> = s.dash.iter().map(|d| round(d * scale)).collect();
    let mut pen = vec![json!(rgba(s.color)), json!(round(s.width * scale))];
    if !dash.is_empty() || s.cap != LineCap::Butt || s.join != LineJoin::Miter {
        pen.extend([json!(dash), json!(format!("{:?} {:?}", s.cap, s.join))]);
    }
    json!(pen)
}

impl Flat {
    fn add(&mut self, ops: &[Op], t: Transform, clip: Option<Bounds>, opacity: f32) {
        for op in ops {
            let mut step = match op {
                Op::Group {
                    transform,
                    clip: own,
                    opacity: part,
                    ops,
                } => {
                    let t = t.pre_concat(*transform);
                    let own = own.as_ref().map(|c| bounds(t, c));
                    let clip = match (clip, own) {
                        (Some(a), Some(b)) => Some([
                            a[0].max(b[0]),
                            a[1].max(b[1]),
                            a[2].min(b[2]),
                            a[3].min(b[3]),
                        ]),
                        (a, b) => a.or(b),
                    };
                    self.add(ops, t, clip, opacity * part);
                    continue;
                }
                Op::Path {
                    fill: None,
                    stroke: None,
                    ..
                } => continue,
                Op::Path {
                    path, fill, stroke, ..
                } => {
                    let mut kinds = String::new();
                    let mut places = Vec::new();
                    let mut put = |x: f32, y: f32| {
                        let (x, y) = at(t, x, y);
                        places.extend([round(x), round(y)]);
                    };
                    for segment in path.segments() {
                        use tiny_skia::PathSegment as S;
                        kinds.push(match segment {
                            S::MoveTo(p) => {
                                put(p.x, p.y);
                                'M'
                            }
                            S::LineTo(p) => {
                                put(p.x, p.y);
                                'L'
                            }
                            S::QuadTo(a, p) => {
                                put(a.x, a.y);
                                put(p.x, p.y);
                                'Q'
                            }
                            S::CubicTo(a, b, p) => {
                                put(a.x, a.y);
                                put(b.x, b.y);
                                put(p.x, p.y);
                                'C'
                            }
                            S::Close => 'Z',
                        });
                    }
                    json!({"path": kinds, "at": places, "fill": fill.as_ref().map(|f| paint(f, t)), "stroke": stroke.as_ref().map(|s| pen(s, t))})
                }
                Op::Glyphs(run) => {
                    let (x, y) = at(t, run.x, run.y);
                    // Fonts of this computer are different from those of others.
                    if run.face.family == BUNDLED_FAMILY {
                        let ids = run.glyphs.iter().fold(run.glyphs.len() as u32, |sum, g| {
                            sum.wrapping_mul(31).wrapping_add(g.id)
                        });
                        let turn = unusual([round(t.sx), round(t.ky)], [1.0, 0.0]);
                        json!({"text": run.text, "at": [round(x), round(y), round(run.width), round(run.size)], "color": rgba(run.color), "ids": ids, "turn": turn, "fakes": run.face.fake_bold || run.face.fake_italic})
                    } else {
                        json!({"text": run.text, "color": rgba(run.color)})
                    }
                }
                Op::Image { rect, crop, .. } => {
                    let area = Rect::new(rect.x, rect.y, rect.w, rect.h).to_path();
                    let Some(area) = area else { continue };
                    json!({"image": bounds(t, &area).map(round), "crop": crop.map(|c| [c.x, c.y, c.w, c.h].map(round))})
                }
                Op::Shadow { .. } => json!({"shadow": 1}),
                Op::Link { rect, url } => {
                    let Some(area) = rect.to_path() else { continue };
                    json!({"link": url, "at": bounds(t, &area).map(round)})
                }
            };
            if opacity < 0.999 {
                step["opacity"] = json!(round(opacity));
            }
            if let Some(clip) = clip {
                step["clip"] = json!(clip.map(round));
            }
            self.steps.push(tidy(step));
        }
    }
}

pub fn steps(ops: &[Op]) -> Vec<Json> {
    let mut flat = Flat::default();
    flat.add(ops, Transform::identity(), None, 1.0);
    flat.steps
}
