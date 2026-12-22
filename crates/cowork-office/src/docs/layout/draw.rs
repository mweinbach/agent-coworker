//! Pictures, shapes, and text boxes.

use std::sync::Arc;

use crate::render::image::ImageData;
use crate::render::text::{Align, LineHeight, ParagraphOptions, TextRun, TextStyle};
use crate::render::{Color, Fill, Op, Path, PathBuilder, Rect, Stroke, Transform};

use super::super::content::{CellAlign, Object, Para, Shape, ShapeKind};
use super::text::Context;
use super::{BoxKind, Engine, PlacedBox};

impl Engine<'_> {
    pub(super) fn paint_object(
        &mut self,
        para: &Arc<Para>,
        piece: usize,
        object: &Object,
        rect: Rect,
        context: &Context,
    ) {
        if !self.wanted(self.on) {
            return;
        }
        if self.options.places {
            let block = para.id.clone();
            let number = para.pieces[..piece]
                .iter()
                .filter(|p| matches!(p.kind, super::PieceKind::Object(_)))
                .count();
            self.sheet().boxes.push(PlacedBox {
                block,
                kind: BoxKind::Object(number),
                rect,
            });
        }
        if self.nesting > 8 {
            return;
        }
        self.nesting += 1;
        for shape in &object.shapes {
            let area = Rect::new(
                rect.x + shape.x,
                rect.y + shape.y,
                shape.width,
                shape.height,
            );
            let turned = shape.rotation % 360.0 != 0.0 || shape.flip != (false, false);
            if turned {
                let (cx, cy) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
                let flip = |on: bool| if on { -1.0 } else { 1.0 };
                let transform = Transform::from_translate(-cx, -cy)
                    .post_scale(flip(shape.flip.0), flip(shape.flip.1))
                    .post_rotate(shape.rotation)
                    .post_translate(cx, cy);
                self.grouped(transform, None, |engine| {
                    engine.paint_shape(shape, area, context);
                });
            } else {
                self.paint_shape(shape, area, context);
            }
        }
        self.nesting -= 1;
    }

    fn image(&mut self, part: &str) -> Option<Arc<ImageData>> {
        if let Some(done) = self.images.get(part) {
            return done.clone();
        }
        let decoded = self
            .docx
            .package
            .read(part)
            .and_then(|bytes| ImageData::decode(&bytes));
        let image = match decoded {
            Ok(image) => Some(Arc::new(image)),
            Err(_) => {
                let kind = part.rsplit('.').next().unwrap_or_default().to_uppercase();
                self.note(format!(
                    "A picture in {kind} format could not be drawn; a gray box stands in for it."
                ));
                None
            }
        };
        self.images.insert(part.to_owned(), image.clone());
        image
    }

    fn paint_shape(&mut self, shape: &Shape, area: Rect, context: &Context) {
        match &shape.kind {
            ShapeKind::Picture { part, crop } => {
                match part.as_deref().and_then(|p| self.image(p)) {
                    Some(image) => {
                        let [top, left, bottom, right] = *crop;
                        let crop = (*crop != [0.0; 4]).then(|| {
                            Rect::new(
                                left,
                                top,
                                (1.0 - left - right).max(0.01),
                                (1.0 - top - bottom).max(0.01),
                            )
                        });
                        self.ops().push(Op::Image {
                            image,
                            rect: area,
                            crop,
                            opacity: 1.0,
                        });
                    }
                    None => {
                        if part.is_none() {
                            self.note("A linked or missing picture is drawn as a gray box.");
                        }
                        self.paint_placeholder(area, "Picture");
                    }
                }
                if let Some((color, width)) = shape.line {
                    self.outline(area.to_path(), None, Some((color, width)));
                }
            }
            ShapeKind::Preset(name) => {
                let known = matches!(
                    name.as_str(),
                    "rect"
                        | "roundRect"
                        | "ellipse"
                        | "line"
                        | "straightConnector1"
                        | "triangle"
                        | "rtTriangle"
                        | "diamond"
                        | "rightArrow"
                        | "leftArrow"
                        | "flowChartProcess"
                        | "flowChartTerminator"
                        | "flowChartDecision"
                );
                if !known {
                    self.note(format!(
                        "A shape of type \"{name}\" is drawn as a rectangle."
                    ));
                }
                self.outline(preset_path(name, area), shape.fill, shape.line);
                self.paint_box_text(shape, area, context);
            }
            ShapeKind::Other("WordArt") => {
                self.note("WordArt, such as a watermark, is not drawn.");
            }
            ShapeKind::Other(kind) => {
                self.note(format!("A {kind} is drawn as a gray box."));
                let mut title = (*kind).to_owned();
                if let Some(first) = title.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                self.paint_placeholder(area, &title);
            }
        }
    }

    fn outline(&mut self, path: Option<Path>, fill: Option<Color>, line: Option<(Color, f32)>) {
        let Some(path) = path else {
            return;
        };
        if fill.is_none() && line.is_none() {
            return;
        }
        self.ops().push(Op::Path {
            path,
            fill: fill.map(Fill::Solid),
            even_odd: false,
            stroke: line.map(|(color, width)| Stroke::solid(color, width)),
        });
    }

    fn paint_box_text(&mut self, shape: &Shape, area: Rect, context: &Context) {
        if shape.text.is_empty() {
            return;
        }
        let [top, left, bottom, right] = shape.insets;
        let width = (area.w - left - right).max(4.0);
        let inner = Context {
            background: shape.fill.or(context.background),
            ..context.clone()
        };
        let strips = self.lay_blocks(&shape.text, width, &inner);
        let free = (area.h - top - bottom - strips.height).max(0.0);
        let down = match shape.text_align {
            CellAlign::Top => 0.0,
            CellAlign::Center => free / 2.0,
            CellAlign::Bottom => free,
        };
        self.paint_strips(&strips.list, area.x + left, area.y + top + down, &inner);
    }

    fn paint_placeholder(&mut self, area: Rect, label: &str) {
        self.outline(
            area.to_path(),
            Some(Color::rgb(242, 242, 242)),
            Some((Color::rgb(191, 191, 191), 0.75)),
        );
        if area.w < 40.0 || area.h < 16.0 {
            return;
        }
        let style = TextStyle {
            size: 9.0,
            color: Color::rgb(110, 110, 110),
            ..TextStyle::default()
        };
        let options = ParagraphOptions {
            width: area.w,
            align: Align::Center,
            line_height: LineHeight::Multiple(1.0),
            ..ParagraphOptions::default()
        };
        let runs = [TextRun::new(label, style)];
        let laid = self.cache.paragraph(self.book, &runs, &options);
        let y = area.y + (area.h - laid.height) / 2.0;
        laid.draw(area.x, y, self.ops());
    }
}

fn preset_path(name: &str, area: Rect) -> Option<Path> {
    let Rect { x, y, w, h } = area;
    let polygon = |points: &[(f32, f32)]| {
        let mut path = PathBuilder::new();
        for (i, (px, py)) in points.iter().enumerate() {
            let (px, py) = (x + px * w, y + py * h);
            if i == 0 {
                path.move_to(px, py);
            } else {
                path.line_to(px, py);
            }
        }
        path.close();
        path.finish()
    };
    match name {
        "ellipse" => {
            let rect = tiny_skia::Rect::from_xywh(x, y, w, h)?;
            PathBuilder::from_oval(rect)
        }
        "line" | "straightConnector1" => {
            let mut path = PathBuilder::new();
            path.move_to(x, y);
            path.line_to(x + w, y + h);
            path.finish()
        }
        "roundRect" | "flowChartTerminator" => {
            let r = w.min(h) * if name == "roundRect" { 0.1667 } else { 0.5 };
            let k = r * 0.4477;
            let mut path = PathBuilder::new();
            path.move_to(x + r, y);
            path.line_to(x + w - r, y);
            path.cubic_to(x + w - k, y, x + w, y + k, x + w, y + r);
            path.line_to(x + w, y + h - r);
            path.cubic_to(x + w, y + h - k, x + w - k, y + h, x + w - r, y + h);
            path.line_to(x + r, y + h);
            path.cubic_to(x + k, y + h, x, y + h - k, x, y + h - r);
            path.line_to(x, y + r);
            path.cubic_to(x, y + k, x + k, y, x + r, y);
            path.close();
            path.finish()
        }
        "triangle" => polygon(&[(0.5, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "rtTriangle" => polygon(&[(0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]),
        "diamond" | "flowChartDecision" => {
            polygon(&[(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)])
        }
        "rightArrow" | "leftArrow" => {
            let head = (h / 2.0 / w.max(1.0)).min(1.0);
            let points = [
                (0.0, 0.25),
                (1.0 - head, 0.25),
                (1.0 - head, 0.0),
                (1.0, 0.5),
                (1.0 - head, 1.0),
                (1.0 - head, 0.75),
                (0.0, 0.75),
            ];
            if name == "rightArrow" {
                polygon(&points)
            } else {
                polygon(&points.map(|(px, py)| (1.0 - px, py)))
            }
        }
        _ => area.to_path(),
    }
}
