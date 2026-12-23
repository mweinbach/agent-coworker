//! Fixtures for `blood/drawing_raster`: pages with their steps as JSON and as Rust draws them, and pictures as Rust reads
//! them.

use std::sync::Arc;

use serde_json::{Value, json};
use tiny_skia::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Transform};

use super::{expect, expect_json};
use crate::render::image::{ImageData, Recolor, picture_type};
use crate::render::{
    Color, Fill, GradientStop, Op, Page, RasterOptions, RasterPage, Rect, Stroke, bounds,
    encode_png, pattern, rasterize, symbols,
};

const AREA: &str = "raster";

/// Pictures of a scene, each written once.
#[derive(Default)]
struct Pictures(Vec<Arc<ImageData>>);

impl Pictures {
    fn place(&mut self, image: &Arc<ImageData>) -> usize {
        let known = self.0.iter().position(|known| known == image);
        known.unwrap_or_else(|| {
            self.0.push(image.clone());
            self.0.len() - 1
        })
    }
}

fn color(c: Color) -> Value {
    json!([c.r, c.g, c.b, c.a])
}

fn rect(r: Rect) -> Value {
    json!([r.x, r.y, r.w, r.h])
}

fn path(path: &Path) -> Value {
    let mut out = Vec::new();
    for segment in path.segments() {
        let (name, points) = match segment {
            PathSegment::MoveTo(p) => ("M", vec![p]),
            PathSegment::LineTo(p) => ("L", vec![p]),
            PathSegment::QuadTo(a, p) => ("Q", vec![a, p]),
            PathSegment::CubicTo(a, b, p) => ("C", vec![a, b, p]),
            PathSegment::Close => ("Z", vec![]),
        };
        out.push(json!(name));
        out.extend(points.iter().flat_map(|p| [json!(p.x), json!(p.y)]));
    }
    Value::Array(out)
}

fn stops(stops: &[GradientStop]) -> Value {
    stops
        .iter()
        .map(|s| json!([s.offset, s.color.r, s.color.g, s.color.b, s.color.a]))
        .collect()
}

fn fill(fill: &Fill, pictures: &mut Pictures) -> Value {
    match fill {
        Fill::Solid(c) => json!({ "solid": color(*c) }),
        Fill::Linear {
            from,
            to,
            stops: all,
        } => json!({ "linear": [from.0, from.1, to.0, to.1], "stops": stops(all) }),
        Fill::Radial {
            center,
            radius,
            stops: all,
        } => json!({ "radial": [center.0, center.1, radius], "stops": stops(all) }),
        Fill::Tile {
            image,
            tile,
            smooth,
        } => json!({ "tile": rect(*tile), "picture": pictures.place(image), "smooth": smooth }),
    }
}

fn stroke(s: &Stroke) -> Value {
    json!({
        "color": color(s.color),
        "width": s.width,
        "dash": s.dash,
        "cap": match s.cap { LineCap::Butt => "butt", LineCap::Round => "round", LineCap::Square => "square" },
        "join": match s.join { LineJoin::Round => "round", LineJoin::Bevel => "bevel", _ => "miter" },
    })
}

fn steps(ops: &[Op], pictures: &mut Pictures) -> Value {
    let one = |op: &Op| match op {
        Op::Path {
            path: p,
            fill: f,
            even_odd,
            stroke: s,
        } => json!({
            "path": path(p),
            "fill": f.as_ref().map(|f| fill(f, pictures)),
            "evenOdd": even_odd,
            "stroke": s.as_ref().map(stroke),
        }),
        Op::Image {
            image,
            rect: r,
            crop,
            opacity,
        } => json!({
            "picture": pictures.place(image),
            "rect": rect(*r),
            "crop": crop.map(rect),
            "opacity": opacity,
        }),
        Op::Group {
            transform: t,
            clip,
            opacity,
            ops,
        } => json!({
            "group": steps(ops, pictures),
            "transform": [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty],
            "clip": clip.as_ref().map(path),
            "opacity": opacity,
        }),
        Op::Shadow {
            ops,
            color: c,
            offset,
            blur,
        } => json!({
            "shadow": steps(ops, pictures),
            "color": color(*c),
            "offset": [offset.0, offset.1],
            "blur": blur,
        }),
        Op::Glyphs(_) | Op::Link { .. } => unreachable!("not in these scenes"),
    };
    ops.iter().map(one).collect()
}

fn page(ops: Vec<Op>, background: Color) -> Page {
    Page {
        background,
        ops,
        ..Page::new(200.0, 150.0)
    }
}

fn expect_scene(name: &str, page: &Page, scale: f32) {
    let mut pictures = Pictures::default();
    let steps = steps(&page.ops, &mut pictures);
    for (i, picture) in pictures.0.iter().enumerate() {
        expect(AREA, &format!("scenes/{name}-{i}.png"), png(picture));
    }
    let area = bounds(&page.ops).map(rect);
    let scene = json!({
        "size": [page.width, page.height],
        "scale": scale,
        "background": color(page.background),
        "pictures": pictures.0.len(),
        "steps": steps,
        "bounds": area,
    });
    // One step in a line keeps the file small and the changes easy to see.
    expect(AREA, &format!("scenes/{name}.json"), format!("{scene}\n"));
    let options = RasterOptions {
        scale,
        max_side: 2000,
    };
    let drawn = rasterize(page, options).unwrap();
    expect(
        AREA,
        &format!("scenes/{name}.png"),
        encode_png(&drawn).unwrap(),
    );
}

fn png(image: &ImageData) -> Vec<u8> {
    let page = RasterPage {
        width: image.width,
        height: image.height,
        rgba: image.rgba.clone(),
    };
    encode_png(&page).unwrap()
}

fn drawn(build: impl FnOnce(&mut PathBuilder)) -> Path {
    let mut path = PathBuilder::new();
    build(&mut path);
    path.finish().unwrap()
}

fn star(x: f32, y: f32, size: f32) -> Path {
    drawn(|p| {
        for i in 0..5 {
            let angle = (i as f32 * 144.0 - 90.0).to_radians();
            let (px, py) = (x + size * angle.cos(), y + size * angle.sin());
            if i == 0 {
                p.move_to(px, py);
            } else {
                p.line_to(px, py);
            }
        }
        p.close();
    })
}

fn wave(x: f32, y: f32) -> Path {
    drawn(|p| {
        p.move_to(x, y);
        p.cubic_to(x + 10.0, y - 30.0, x + 25.0, y + 35.0, x + 35.0, y);
        p.quad_to(x + 45.0, y - 25.0, x + 50.0, y + 10.0);
        p.line_to(x + 40.0, y + 22.0);
    })
}

fn filled(path: Path, c: Color) -> Op {
    Op::Path {
        path,
        fill: Some(Fill::Solid(c)),
        even_odd: false,
        stroke: None,
    }
}

fn stroked(path: Path, stroke: Stroke) -> Op {
    Op::Path {
        path,
        fill: None,
        even_odd: false,
        stroke: Some(stroke),
    }
}

fn square(x: f32, y: f32, w: f32, h: f32) -> Path {
    Rect::new(x, y, w, h).to_path().unwrap()
}

fn group(transform: Transform, clip: Option<Path>, opacity: f32, ops: Vec<Op>) -> Op {
    Op::Group {
        transform,
        clip,
        opacity,
        ops,
    }
}

fn circle(x: f32, y: f32, r: f32) -> Path {
    drawn(|p| p.push_circle(x, y, r))
}

fn photo(width: u32, height: u32, see_through: bool) -> Arc<ImageData> {
    let rgba = (0..width * height)
        .flat_map(|i| {
            let (x, y) = (i % width, i / width);
            let alpha = if see_through {
                (x * 255 / width) as u8
            } else {
                255
            };
            let ring = (x * x + y * y) / (width + height);
            [
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                if ring % 8 < 4 { 220 } else { 60 },
                alpha,
            ]
        })
        .collect();
    Arc::new(ImageData {
        width,
        height,
        rgba,
    })
}

const BLUE: Color = Color::rgb(30, 90, 200);
const ORANGE: Color = Color::rgb(240, 120, 40);
const GREEN: Color = Color::rgb(20, 140, 80);

#[test]
fn shapes() {
    let turned = Transform::from_row(0.8, 0.3, -0.2, 0.9, 120.0, 60.0);
    let ops = vec![
        filled(square(4.3, 5.6, 30.5, 20.25), BLUE),
        filled(square(40.0, 5.0, 0.4, 40.0), Color::BLACK),
        filled(star(70.0, 30.0, 25.0), GREEN),
        Op::Path {
            path: star(125.0, 30.0, 25.0),
            fill: Some(Fill::Solid(ORANGE)),
            even_odd: true,
            stroke: Some(Stroke::solid(Color::BLACK, 0.7)),
        },
        filled(circle(170.0, 30.0, 22.0), BLUE.with_alpha(0.4)),
        filled(circle(180.0, 40.0, 12.5), ORANGE.with_alpha(0.7)),
        filled(wave(10.0, 80.0), GREEN),
        filled(circle(30.0, 125.0, 1.2), Color::BLACK),
        group(
            turned,
            None,
            1.0,
            vec![
                filled(square(0.0, 0.0, 50.0, 30.0), BLUE),
                filled(wave(0.0, 50.0), ORANGE),
            ],
        ),
    ];
    expect_scene("shapes", &page(ops, Color::WHITE), 1.5);
}

#[test]
fn lines() {
    let mut ops = Vec::new();
    let caps = [LineCap::Butt, LineCap::Round, LineCap::Square];
    let joins = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel];
    for (i, (cap, join)) in caps.into_iter().zip(joins).enumerate() {
        let x = 10.0 + 62.0 * i as f32;
        let line = Stroke {
            cap,
            join,
            ..Stroke::solid(BLUE, 6.0)
        };
        let zig = drawn(|p| {
            p.move_to(x, 30.0);
            p.line_to(x + 12.0, 8.0);
            p.line_to(x + 24.0, 30.0);
            p.line_to(x + 29.0, 8.0);
            p.line_to(x + 46.0, 12.0);
        });
        ops.push(stroked(zig, line.clone()));
        ops.push(stroked(wave(x, 50.0), line.clone()));
        let dashed = Stroke {
            dash: vec![7.0, 5.0],
            width: 3.0,
            ..line
        };
        ops.push(stroked(wave(x, 80.0), dashed.clone()));
        ops.push(stroked(square(x, 104.0, 40.0, 14.0), dashed));
    }
    for (i, width) in [0.0, 0.2, 0.5, 0.8, 1.5].into_iter().enumerate() {
        let y = 126.0 + 4.5 * i as f32;
        let line = drawn(|p| {
            p.move_to(10.0, y);
            p.line_to(80.0, y);
            p.line_to(120.0, y - 4.0);
            p.line_to(125.0, y + 3.0);
        });
        ops.push(stroked(line, Stroke::solid(Color::BLACK, width)));
    }
    let flat = Transform::from_row(3.0, 0.0, 0.0, 0.5, 130.0, 124.0);
    ops.push(group(
        flat,
        None,
        1.0,
        vec![stroked(
            circle(10.0, 22.0, 8.0),
            Stroke {
                dash: vec![6.0, 2.0],
                ..Stroke::solid(ORANGE, 2.5)
            },
        )],
    ));
    expect_scene("lines", &page(ops, Color::WHITE), 1.5);
}

#[test]
fn gradients() {
    let stop = |offset, color| GradientStop { offset, color };
    let two = vec![stop(0.0, BLUE), stop(1.0, ORANGE)];
    let many = vec![
        stop(0.1, Color::rgb(255, 0, 0)),
        stop(0.3, Color::rgb(255, 255, 0)),
        stop(0.5, GREEN),
        stop(0.5, Color::WHITE),
        stop(0.9, BLUE.with_alpha(0.2)),
    ];
    let linear = |area: (f32, f32, f32, f32), from, to, stops: &Vec<GradientStop>| Op::Path {
        path: square(area.0, area.1, area.2, area.3),
        fill: Some(Fill::Linear {
            from,
            to,
            stops: stops.clone(),
        }),
        even_odd: false,
        stroke: None,
    };
    let radial = |x: f32, y: f32, r: f32, stops: &Vec<GradientStop>| Op::Path {
        path: circle(x, y, 24.0),
        fill: Some(Fill::Radial {
            center: (x, y),
            radius: r,
            stops: stops.clone(),
        }),
        even_odd: false,
        stroke: None,
    };
    let ops = vec![
        linear((5.0, 5.0, 60.0, 40.0), (5.0, 5.0), (65.0, 5.0), &two),
        linear((70.0, 5.0, 60.0, 40.0), (70.0, 45.0), (70.0, 5.0), &many),
        linear(
            (135.0, 5.0, 60.0, 40.0),
            (145.0, 15.0),
            (175.0, 40.0),
            &many,
        ),
        radial(30.0, 75.0, 24.0, &two),
        radial(85.0, 75.0, 20.0, &many),
        linear(
            (120.0, 55.0, 30.0, 30.0),
            (130.0, 60.0),
            (130.0, 60.0),
            &two,
        ),
        linear(
            (160.0, 55.0, 30.0, 30.0),
            (0.0, 0.0),
            (9.0, 9.0),
            &two[..1].to_vec(),
        ),
        group(
            Transform::from_row(1.2, 0.4, -0.3, 0.6, 60.0, 90.0),
            None,
            1.0,
            vec![
                linear((0.0, 0.0, 50.0, 40.0), (0.0, 0.0), (50.0, 40.0), &many),
                radial(80.0, 0.0, 24.0, &two),
            ],
        ),
    ];
    expect_scene("gradients", &page(ops, Color::WHITE), 1.5);
}

#[test]
fn pictures() {
    let (photo, glass, small) = (
        photo(120, 90, false),
        photo(48, 48, true),
        photo(6, 5, false),
    );
    let shown = |image: &Arc<ImageData>, r: (f32, f32, f32, f32), crop, opacity| Op::Image {
        image: image.clone(),
        rect: Rect::new(r.0, r.1, r.2, r.3),
        crop,
        opacity,
    };
    let half = Some(Rect::new(0.5, 0.25, 0.5, 0.5));
    let tiled = |area: (f32, f32, f32, f32), fill| Op::Path {
        path: square(area.0, area.1, area.2, area.3),
        fill,
        even_odd: false,
        stroke: None,
    };
    let ops = vec![
        shown(&photo, (4.0, 4.0, 60.0, 45.0), None, 1.0),
        shown(&photo, (68.5, 4.3, 25.0, 18.0), None, 1.0),
        shown(&photo, (68.0, 26.0, 40.0, 24.0), half, 1.0),
        shown(&glass, (112.0, 4.0, 32.0, 32.0), None, 1.0),
        shown(&glass, (150.0, 4.0, 45.0, 40.0), None, 0.5),
        shown(&small, (4.0, 55.0, 60.0, 40.0), None, 1.0),
        group(
            Transform::from_translate(90.0, 55.0).pre_concat(Transform::from_rotate(25.0)),
            None,
            1.0,
            vec![shown(&photo, (0.0, 0.0, 50.0, 36.0), None, 0.8)],
        ),
        tiled(
            (4.0, 105.0, 50.0, 40.0),
            pattern::fill("dkUpDiag", BLUE, Color::WHITE),
        ),
        tiled(
            (60.0, 115.0, 50.0, 30.0),
            pattern::fill("pct25", ORANGE, Color::WHITE),
        ),
        tiled(
            (130.0, 100.0, 65.0, 46.0),
            Some(Fill::Tile {
                image: photo.clone(),
                tile: Rect::new(135.0, 104.0, 24.0, 18.0),
                smooth: true,
            }),
        ),
    ];
    expect_scene("pictures", &page(ops, Color::WHITE), 1.5);
}

#[test]
fn groups() {
    let full = |c| filled(square(0.0, 0.0, 200.0, 150.0), c);
    let diamond = |x: f32, y: f32| {
        drawn(|p| {
            p.move_to(x, y - 25.0);
            p.line_to(x + 25.0, y);
            p.line_to(x, y + 25.0);
            p.line_to(x - 25.0, y);
            p.close();
        })
    };
    let here = Transform::identity();
    let ops = vec![
        group(here, Some(diamond(30.0, 30.0)), 1.0, vec![full(BLUE)]),
        group(
            here,
            Some(square(60.5, 5.5, 45.0, 45.0)),
            0.5,
            vec![
                filled(star(80.0, 28.0, 24.0), GREEN),
                filled(circle(90.0, 28.0, 16.0), ORANGE),
            ],
        ),
        group(
            here,
            Some(circle(140.0, 30.0, 24.0)),
            1.0,
            vec![group(
                here,
                Some(diamond(150.0, 35.0)),
                0.7,
                vec![full(ORANGE), filled(star(145.0, 32.0, 20.0), BLUE)],
            )],
        ),
        group(
            Transform::from_translate(40.0, 70.0).pre_concat(Transform::from_rotate(20.0)),
            Some(square(0.0, 0.0, 50.0, 40.0)),
            1.0,
            vec![
                filled(square(-50.0, -50.0, 200.0, 200.0), GREEN),
                stroked(wave(-5.0, 20.0), Stroke::solid(Color::WHITE, 4.0)),
            ],
        ),
        group(
            here,
            Some(square(110.0, 75.0, 60.0, 60.0)),
            1.0,
            vec![group(
                here,
                Some(square(130.0, 60.0, 60.0, 60.0)),
                1.0,
                vec![full(BLUE)],
            )],
        ),
    ];
    expect_scene("groups", &page(ops, Color::rgb(250, 248, 240)), 1.5);
}

#[test]
fn shadows() {
    let shadow = |ops: &[Op], c, offset, blur| Op::Shadow {
        ops: ops.to_vec(),
        color: c,
        offset,
        blur,
    };
    let card = [filled(square(15.0, 12.0, 45.0, 30.0), Color::WHITE)];
    let star = [filled(star(100.0, 30.0, 22.0), ORANGE)];
    let ring = [stroked(circle(160.0, 30.0, 18.0), Stroke::solid(BLUE, 5.0))];
    let wide = [filled(square(30.0, 80.0, 60.0, 40.0), GREEN)];
    let mut ops = vec![
        shadow(&card, Color::BLACK.with_alpha(0.5), (3.0, 3.0), 6.0),
        shadow(&star, Color::BLACK.with_alpha(0.7), (5.0, 4.0), 0.0),
        shadow(&ring, Color::rgb(255, 40, 40), (0.0, 0.0), 9.0),
        shadow(&wide, Color::BLACK.with_alpha(0.6), (6.0, 6.0), 22.0),
    ];
    ops.extend([card, star, ring, wide].into_iter().flatten());
    ops.push(group(
        Transform::from_translate(110.0, 70.0),
        Some(square(0.0, 0.0, 70.0, 70.0)),
        0.9,
        vec![shadow(
            &[filled(circle(40.0, 40.0, 25.0), BLUE)],
            BLUE,
            (4.0, 8.0),
            14.0,
        )],
    ));
    expect_scene("shadows", &page(ops, Color::WHITE), 1.5);
}

#[test]
fn see_through_pages() {
    let ops = vec![
        filled(circle(60.0, 60.0, 40.0), BLUE.with_alpha(0.5)),
        filled(square(60.0, 60.0, 80.0, 60.0), ORANGE.with_alpha(0.3)),
        stroked(wave(100.0, 40.0), Stroke::solid(GREEN, 5.0)),
    ];
    let nothing = Color::WHITE.with_alpha(0.0);
    expect_scene("see-through", &page(ops, nothing), 1.0);
}

#[test]
fn patterns() {
    let names = [
        "pct5",
        "pct10",
        "pct20",
        "pct25",
        "pct30",
        "pct40",
        "pct50",
        "pct60",
        "pct70",
        "pct75",
        "pct80",
        "pct90",
        "pct0",
        "pct100",
        "pct250",
        "pctx",
        "pct",
        "ltHorz",
        "ltVert",
        "ltDnDiag",
        "ltUpDiag",
        "dkHorz",
        "dkVert",
        "dkDnDiag",
        "dkUpDiag",
        "narHorz",
        "narVert",
        "wdDnDiag",
        "wdUpDiag",
        "dashHorz",
        "dashVert",
        "dashDnDiag",
        "dashUpDiag",
        "smGrid",
        "lgGrid",
        "dotGrid",
        "smCheck",
        "lgCheck",
        "openDmnd",
        "dotDmnd",
        "solidDmnd",
        "smConfetti",
        "lgConfetti",
        "horzBrick",
        "diagBrick",
        "plaid",
        "sphere",
        "weave",
        "divot",
        "shingle",
        "wave",
        "trellis",
        "zigZag",
        "gray0625",
        "gray125",
        "lightGray",
        "mediumGray",
        "darkGray",
        "horz",
        "horzStripe",
        "vert",
        "vertStripe",
        "lightHorizontal",
        "thinHorzStripe",
        "lightVertical",
        "thinVertStripe",
        "darkHorizontal",
        "darkVertical",
        "cross",
        "horzCross",
        "lightGrid",
        "thinHorzCross",
        "darkGrid",
        "dnDiag",
        "reverseDiagStripe",
        "upDiag",
        "diagStripe",
        "lightDown",
        "thinReverseDiagStripe",
        "lightUp",
        "thinDiagStripe",
        "darkDown",
        "darkUp",
        "diagCross",
        "lightTrellis",
        "thinDiagCross",
        "darkTrellis",
        "nope",
        "",
    ];
    let made: Vec<_> = names
        .into_iter()
        .map(|name| {
            let bits = pattern::fill(name, Color::BLACK, Color::WHITE).map(|fill| {
                let Fill::Tile { image, .. } = fill else {
                    unreachable!("patterns are tiles")
                };
                image
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| if p[0] == 0 { '#' } else { '.' })
                    .collect::<String>()
            });
            let closest = bits.as_ref().and_then(|bits| {
                let bits: Vec<_> = bits.chars().map(|c| c == '#').collect();
                pattern::closest(bits.as_slice().try_into().unwrap())
            });
            json!({ "name": name, "bits": bits, "closest": closest })
        })
        .collect();
    expect_json(AREA, "patterns.json", &made);
}

#[test]
fn symbol_fonts() {
    let mut made = serde_json::Map::new();
    for family in [
        "Symbol",
        "Wingdings",
        "Wingdings 2",
        "Webdings",
        " symbol ",
        "Arial",
    ] {
        let codes = (0..=0xffu32)
            .chain(0xf000..=0xf0ff)
            .chain([0x100, 0xf100, 0x1f600]);
        let known: Vec<_> = codes
            .filter_map(|code| {
                let c = symbols::unicode(family, char::from_u32(code)?)?;
                Some([code, u32::from(c)])
            })
            .flatten()
            .collect();
        // In one line.
        made.insert(family.into(), json!(json!(known).to_string()));
    }
    expect_json(AREA, "symbols.json", &made);
}

#[test]
fn recoloring() {
    let picture = photo(16, 12, true);
    expect(AREA, "colors/picture.png", png(&picture));
    let changes = [
        ("gray", Recolor::Grayscale),
        ("black-white", Recolor::BlackAndWhite(0.5)),
        ("duotone", Recolor::Duotone(Color::rgb(10, 20, 30), ORANGE)),
        (
            "washout",
            Recolor::Luminance {
                brightness: 0.7,
                contrast: -0.7,
            },
        ),
        (
            "hard",
            Recolor::Luminance {
                brightness: -0.1,
                contrast: 0.6,
            },
        ),
    ];
    for (name, change) in changes {
        expect(
            AREA,
            &format!("colors/{name}.png"),
            png(&picture.recolored(&change)),
        );
    }
    let hidden = picture.without_color(Color::rgb(120, 100, 220));
    expect(AREA, "colors/hidden.png", png(&hidden));
}

/// Pictures that Pillow wrote from made-up pixels, as Rust reads them.
#[test]
fn formats() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/interop/raster/formats");
    let mut names: Vec<_> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.ends_with(".json"))
        .collect();
    names.sort();
    let made: Vec<_> = names
        .iter()
        .map(|name| {
            let bytes = std::fs::read(folder.join(name)).unwrap();
            let decoded = ImageData::decode(&bytes).ok();
            // A few pixels say enough, and don't take much room.
            let pixels = decoded.as_ref().map(|image| {
                let step = (image.width * image.height / 40).max(1) as usize;
                let some = image.rgba.as_chunks::<4>().0.iter().step_by(step).flatten();
                json!(some.collect::<Vec<_>>()).to_string()
            });
            json!({
                "name": name,
                "type": picture_type(&bytes).map(|t| [t.0, t.1]),
                "size": decoded.map(|image| [image.width, image.height]),
                "pixels": pixels,
            })
        })
        .collect();
    expect_json(AREA, "formats/read.json", &made);
}
