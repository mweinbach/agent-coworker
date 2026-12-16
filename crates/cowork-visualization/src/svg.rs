//! Static chart dialect, not a browser: XML SVG shapes/text and local gradients,
//! optionally in a figure. Validate the entire document before invoking usvg.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use cowork_protocol::{
    VISUALIZATION_MAX_PIXELS, VISUALIZATION_MAX_PNG_BYTES, VISUALIZATION_MAX_SIDE,
};
use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
use resvg::{tiny_skia, usvg};
use svgtypes::{
    NumberListParser, PathParser, PathSegment, TransformListParser, TransformListToken,
};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const FONT: &str = "Noto Sans";
const GEOMETRY: f64 = 4096.0;

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut db = usvg::fontdb::Database::new();
    for bytes in [ttf_noto_sans::REGULAR, ttf_noto_sans::BOLD] {
        db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(bytes)));
    }
    db.set_serif_family(FONT);
    db.set_sans_serif_family(FONT);
    Arc::new(db)
});

pub(crate) fn rasterize(html: &str) -> Result<tiny_skia::Pixmap, String> {
    if html.len() > super::MAX_HTML_BYTES {
        return Err("Visualization markup exceeds 64 KiB".into());
    }
    if html.contains("<!DOCTYPE") {
        return Err("Document types are not supported".into());
    }
    let doc = Document::parse_with_options(
        html,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 1536,
        },
    )
    .map_err(|e| format!("Expected well-formed SVG or figure: {e}"))?;
    let root = doc.root_element();
    let svg = if root.has_tag_name("figure") {
        let mut charts = root.children().filter(|n| n.tag_name().name() == "svg");
        let chart = charts.next().ok_or("A figure must contain one SVG")?;
        if charts.next().is_some() {
            return Err("A figure must contain exactly one SVG".into());
        }
        chart
    } else if root.tag_name().name() == "svg" {
        root
    } else {
        return Err("Expected <svg> or <figure> containing one SVG".into());
    };
    let (w, h) = dimensions(svg)?;
    let mut budget = Budget::default();
    let mut ids = HashSet::new();
    let mut outer_css = String::new();
    for node in doc.descendants() {
        let tag = node.tag_name().name();
        let parent = node.parent_element().map(|n| n.tag_name().name());
        if node.is_pi() {
            return Err("XML processing instructions are not supported".into());
        }
        if let Some(text) = node.text().filter(|_| node.is_text()) {
            match parent {
                Some("text" | "tspan" | "title" | "desc") => {
                    budget.text += text.len();
                    if budget.text > 4096 {
                        return Err("Chart labels exceed 4096 bytes".into());
                    }
                }
                Some("style") => {}
                _ if text.trim().is_empty() => {}
                _ => return Err("Put visible content in SVG <text> elements".into()),
            }
        }
        if !node.is_element() {
            continue;
        }
        if node.ancestors().take(18).count() == 18 {
            return Err("Chart elements are too deeply nested".into());
        }
        if node
            .namespaces()
            .any(|ns| ns.name().is_some() || ns.uri() != SVG_NS)
            || (node == root && tag == "figure" && node.tag_name().namespace().is_some())
        {
            return Err("Only the default SVG namespace is supported".into());
        }
        if !allowed_element(tag, parent) {
            return Err(format!("Unsupported chart element or placement: <{tag}>"));
        }
        if let Some(id) = node.attribute("id")
            && !ids.insert(id)
        {
            return Err("SVG IDs must be unique".into());
        }
        for attr in node.attributes() {
            if attr.namespace().is_some() || !attribute(tag, attr.name(), attr.value(), &mut budget)
            {
                return Err(format!(
                    "Unsupported {tag} attribute or value: {}",
                    attr.name()
                ));
            }
        }
        if tag == "style" {
            // One text node: no comments/elements interleaved with CSS tokens.
            let css = node.text().unwrap_or_default();
            if node.children().count() != 1 || !stylesheet(css, &mut budget) {
                return Err("Invalid stylesheet: use simple tag, .class or #id rules and SVG paint/text properties".into());
            }
            if parent == Some("figure") {
                outer_css.push_str(css);
                outer_css.push('\n');
            }
        }
        if matches!(tag, "linearGradient" | "radialGradient")
            && node.children().filter(Node::is_element).count() > 32
        {
            return Err("A gradient can have at most 32 stops".into());
        }
    }

    // usvg expects namespaced SVG. Only the validated SVG subtree (never the
    // figure), and the validated figure stylesheet, cross the parser boundary.
    let raw = &html[svg.range()];
    let source = if svg.tag_name().namespace().is_none() {
        let rest = raw
            .strip_prefix("<svg")
            .ok_or("Expected unprefixed <svg>")?;
        Cow::Owned(format!(r#"<svg xmlns="{SVG_NS}"{rest}"#))
    } else {
        Cow::Borrowed(raw)
    };
    let options = usvg::Options {
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        fontdb: Arc::clone(&FONTS),
        font_family: FONT.into(),
        style_sheet: (!outer_css.is_empty()).then_some(outer_css),
        ..Default::default()
    };
    let tree = usvg::Tree::from_str(&source, &options).map_err(|e| format!("Invalid SVG: {e}"))?;
    if tree.size().width() != w as f32 || tree.size().height() != h as f32 {
        return Err("SVG viewport differs from its declared dimensions".into());
    }
    paint_budget(tree.root(), &mut 16_000_000.0)?;
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("Cannot allocate chart canvas")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

pub fn render(html: &str) -> Result<Vec<u8>, String> {
    encode(&rasterize(html)?)
}

pub(crate) fn encode(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>, String> {
    let png = pixmap
        .encode_png()
        .map_err(|e| format!("Cannot encode chart: {e}"))?;
    if png.len() > VISUALIZATION_MAX_PNG_BYTES {
        return Err(format!(
            "Rendered PNG exceeds {} KiB; simplify or resize the chart",
            VISUALIZATION_MAX_PNG_BYTES / 1024
        ));
    }
    Ok(png)
}

// Bound total raster work and the sum of all possible offscreen opacity layers,
// not just canvas size: many overlapping, individually valid shapes still cost.
fn paint_budget(group: &usvg::Group, remaining: &mut f64) -> Result<(), String> {
    for node in group.children() {
        if let usvg::Node::Path(path) = node
            && path.stroke().and_then(usvg::Stroke::dasharray).is_some()
        {
            // A path can repeatedly cross the same small box. The control polygon
            // bounds its length, and each dash or gap is at least one unit long.
            // Charge for the extra edges, including an allowance for closing paths.
            let length: f64 = path
                .data()
                .points()
                .windows(2)
                .map(|p| f64::from(p[0].distance(p[1])))
                .sum();
            *remaining -= 2.0 * length * 128.0;
        }
        if let usvg::Node::Text(text) = node {
            paint_budget(text.flattened(), remaining)?;
        }
        if let usvg::Node::Group(child) = node {
            paint_budget(child, remaining)?;
            if !child.should_isolate() {
                continue;
            }
        }
        let bbox = node.abs_stroke_bounding_box();
        *remaining -=
            (f64::from(bbox.width()).ceil() + 4.0) * (f64::from(bbox.height()).ceil() + 4.0);
        if !remaining.is_finite()
            || *remaining < 0.0
            || bbox.width() > 8192.0
            || bbox.height() > 8192.0
        {
            return Err(
                "Chart exceeds the rendering work limit; simplify its shapes or layers".into(),
            );
        }
    }
    Ok(())
}

fn dimensions(svg: Node<'_, '_>) -> Result<(u32, u32), String> {
    let view = svg
        .attribute("viewBox")
        .map(|value| {
            let mut numbers = NumberListParser::from(value);
            let mut next = || numbers.next().and_then(Result::ok).ok_or("Invalid viewBox");
            let rect = svgtypes::ViewBox::new(next()?, next()?, next()?, next()?);
            if numbers.next().is_some() {
                return Err("Expected four viewBox coordinates");
            }
            Ok(rect)
        })
        .transpose()?;
    let side = |v: &str| {
        px(v.trim())
            .parse::<svgtypes::Number>()
            .map(|v| v.0)
            .map_err(|_| "Expected SVG dimensions in pixels")
    };
    let (w, h) = match (svg.attribute("width"), svg.attribute("height"), view) {
        (Some(w), Some(h), _) => (side(w)?, side(h)?),
        (None, None, Some(v)) => (v.w, v.h),
        _ => return Err("Specify both width and height, or just viewBox".into()),
    };
    if ![w, h]
        .iter()
        .all(|v| (1.0..=f64::from(VISUALIZATION_MAX_SIDE)).contains(v) && v.fract() == 0.0)
        || w * h > f64::from(VISUALIZATION_MAX_PIXELS)
    {
        return Err(format!(
            "Use integer SVG dimensions up to {VISUALIZATION_MAX_SIDE} per side and {VISUALIZATION_MAX_PIXELS} total pixels"
        ));
    }
    if let Some(v) = view
        && (!coords(&[v.x, v.y, v.w, v.h]) || v.w < w / 8.0 || v.h < h / 8.0)
    {
        return Err("viewBox exceeds the coordinate or magnification limit".into());
    }
    Ok((w as u32, h as u32))
}

fn allowed_element(tag: &str, parent: Option<&str>) -> bool {
    match tag {
        "figure" => parent.is_none(),
        "svg" => matches!(parent, None | Some("figure")),
        "style" => matches!(parent, Some("figure" | "svg" | "defs")),
        "title" | "desc" | "defs" => parent == Some("svg"),
        "linearGradient" | "radialGradient" => parent == Some("defs"),
        "stop" => matches!(parent, Some("linearGradient" | "radialGradient")),
        "tspan" => matches!(parent, Some("text" | "tspan")),
        "g" | "text" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" | "path" => {
            matches!(parent, Some("svg" | "g"))
        }
        _ => false,
    }
}

#[derive(Default)]
struct Budget {
    segments: usize,
    css_work: usize,
    text: usize,
}

fn ident(value: &str) -> bool {
    value.len() <= 64
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn coords(values: &[f64]) -> bool {
    values.iter().all(|v| v.abs() <= GEOMETRY)
}

fn number(value: &str, min: f64, max: f64) -> bool {
    value
        .parse::<svgtypes::Number>()
        .is_ok_and(|n| (min..=max).contains(&n.0))
}

fn px(value: &str) -> &str {
    value.strip_suffix("px").unwrap_or(value)
}

fn attribute(tag: &str, name: &str, val: &str, budget: &mut Budget) -> bool {
    let val = val.trim();
    if tag == "figure" {
        return false;
    }
    if tag == "style" {
        return name == "type" && val == "text/css";
    }
    match (tag, name) {
        ("svg", "viewBox" | "height" | "width") => true, // checked by dimensions()
        ("svg", "role") => val == "img",
        ("svg", "aria-label") => val.len() <= 512,
        (_, "id") => ident(val),
        (_, "class") => !val.is_empty() && val.split_ascii_whitespace().all(ident),
        (_, "style") => declarations(val).is_some(),
        ("path", "d") => path(val, budget),
        ("polyline" | "polygon", "points") => {
            let mut count = 0;
            for n in NumberListParser::from(val) {
                count += 1;
                if count > 1024 || !n.is_ok_and(|n| n.abs() <= GEOMETRY) {
                    return false;
                }
            }
            budget.segments += count / 2;
            count >= 4 && count.is_multiple_of(2) && budget.segments <= 2048
        }
        (_, "transform")
            if matches!(
                tag,
                "g" | "text"
                    | "rect"
                    | "circle"
                    | "ellipse"
                    | "line"
                    | "path"
                    | "polyline"
                    | "polygon"
            ) =>
        {
            !val.is_empty()
                && TransformListParser::from(val).enumerate().all(|(i, op)| {
                    i < 8
                        && match op {
                            Ok(TransformListToken::Translate { tx, ty }) => coords(&[tx, ty]),
                            Ok(TransformListToken::Rotate { angle }) => angle.abs() <= 360.0,
                            _ => false,
                        }
                })
        }
        ("linearGradient" | "radialGradient", "gradientUnits") => {
            matches!(val, "userSpaceOnUse" | "objectBoundingBox")
        }
        ("linearGradient", "x1" | "y1" | "x2" | "y2")
        | ("radialGradient", "cx" | "cy" | "r" | "fx" | "fy") => val.strip_suffix('%').map_or_else(
            || number(val, -GEOMETRY, GEOMETRY),
            |p| number(p, 0.0, 100.0),
        ),
        ("stop", "offset") => val
            .strip_suffix('%')
            .map_or_else(|| number(val, 0.0, 1.0), |p| number(p, 0.0, 100.0)),
        ("rect", "width" | "height" | "rx" | "ry") | ("circle", "r") | ("ellipse", "rx" | "ry") => {
            number(px(val), 0.0, GEOMETRY)
        }
        ("rect" | "text" | "tspan", "x" | "y")
        | ("text" | "tspan", "dx" | "dy")
        | ("line", "x1" | "y1" | "x2" | "y2")
        | ("circle" | "ellipse", "cx" | "cy") => number(px(val), -GEOMETRY, GEOMETRY),
        _ => property(name, val),
    }
}

fn property(name: &str, val: &str) -> bool {
    if val.len() > 192 {
        return false;
    }
    match name {
        "fill" | "stroke" => {
            matches!(val, "none" | "currentColor")
                || val.parse::<svgtypes::Color>().is_ok()
                || val
                    .strip_prefix("url(#")
                    .and_then(|v| v.strip_suffix(')'))
                    .is_some_and(ident)
        }
        "color" | "stop-color" => val.parse::<svgtypes::Color>().is_ok(),
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" => number(val, 0.0, 1.0),
        "stroke-width" => number(px(val), 0.0, 64.0),
        "stroke-dasharray" => {
            let mut lengths = NumberListParser::from(val).peekable();
            val == "none"
                || (lengths.peek().is_some()
                    && lengths
                        .enumerate()
                        .all(|(i, n)| i < 16 && n.is_ok_and(|v| (1.0..=GEOMETRY).contains(&v))))
        }
        "stroke-linecap" => matches!(val, "round" | "square" | "butt"),
        "stroke-linejoin" => matches!(val, "round" | "miter" | "bevel"),
        "fill-rule" => matches!(val, "evenodd" | "nonzero"),
        "font-size" => number(px(val), 1.0, 160.0),
        "font-family" => val.split(',').all(|v| {
            let family = v.trim();
            let family = family
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .or_else(|| family.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
                .unwrap_or(family);
            !family.is_empty()
                && family
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-'))
        }),
        "font-weight" => matches!(
            val,
            "normal"
                | "bold"
                | "100"
                | "200"
                | "300"
                | "400"
                | "500"
                | "600"
                | "700"
                | "800"
                | "900"
        ),
        "text-anchor" => matches!(val, "start" | "middle" | "end"),
        "dominant-baseline" => matches!(
            val,
            "auto" | "alphabetic" | "middle" | "central" | "hanging"
        ),
        "letter-spacing" => number(px(val), -8.0, 32.0),
        _ => false,
    }
}

fn declarations(css: &str) -> Option<usize> {
    css.split(';')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .try_fold(0, |n, decl| {
            let (name, val) = decl.split_once(':')?;
            (n < 32 && property(name.trim(), val.trim())).then_some(n + 1)
        })
}

fn stylesheet(mut css: &str, budget: &mut Budget) -> bool {
    while !css.trim().is_empty() {
        let Some((selectors, rest)) = css.split_once('{') else {
            return false;
        };
        let Some((style, tail)) = rest.split_once('}') else {
            return false;
        };
        let Some(n) = declarations(style) else {
            return false;
        };
        for selector in selectors.split(',').map(str::trim) {
            // The CSS parser expands selector lists, then applies declarations
            // for each matching element. Bound the product, not just rule count.
            budget.css_work += n.max(1);
            if budget.css_work > 256
                || !ident(selector.strip_prefix(['.', '#']).unwrap_or(selector))
            {
                return false;
            }
        }
        css = tail;
    }
    true
}

// Validate raw arc radii *before* usvg's arc-to-cubic expansion. Bound relative
// travel too, so many small commands cannot move far outside the coordinate box.
fn path(data: &str, budget: &mut Budget) -> bool {
    use PathSegment::*;
    let mut travel = 0.0;
    let mut count = 0;
    for segment in PathParser::from(data) {
        let Ok(segment) = segment else {
            return false;
        };
        count += 1;
        budget.segments += 1;
        if count > 256 || budget.segments > 2048 {
            return false;
        }
        let (abs, delta, valid) = match segment {
            MoveTo { abs, x, y } | LineTo { abs, x, y } | SmoothQuadratic { abs, x, y } => {
                (abs, x.abs().max(y.abs()), coords(&[x, y]))
            }
            HorizontalLineTo { abs, x } => (abs, x.abs(), coords(&[x])),
            VerticalLineTo { abs, y } => (abs, y.abs(), coords(&[y])),
            CurveTo {
                abs,
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => (abs, x.abs().max(y.abs()), coords(&[x1, y1, x2, y2, x, y])),
            Quadratic { abs, x1, y1, x, y }
            | SmoothCurveTo {
                abs,
                x2: x1,
                y2: y1,
                x,
                y,
            } => (abs, x.abs().max(y.abs()), coords(&[x1, y1, x, y])),
            EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                x,
                y,
                ..
            } => (
                abs,
                x.abs().max(y.abs()),
                coords(&[rx, ry, x_axis_rotation, x, y])
                    && (rx == 0.0
                        || ry == 0.0
                        || (rx.min(ry) >= 0.01 && rx.max(ry) <= rx.min(ry) * 32.0)),
            ),
            ClosePath { .. } => continue,
        };
        if !abs {
            travel += delta;
        }
        if !valid || travel > GEOMETRY * 2.0 {
            return false;
        }
    }
    count > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figure_css_and_embedded_text_produce_visible_pixels() {
        let html = r##"<figure><style>.bar { fill: #1267ab; }</style><svg width="120" height="48">
          <style>.caption { font-size: 17px; font-weight: bold; }</style>
          <rect width="120" height="48" fill="white"/><rect class="bar" width="35" height="48"/>
          <text x="40" y="27" class="caption" style="fill:#000">Revenue</text></svg></figure>"##;
        let bytes = render(html).unwrap();
        let p = tiny_skia::Pixmap::decode_png(&bytes).unwrap();
        assert_eq!((p.width(), p.height()), (120, 48));
        let bar = p.pixel(5, 5).unwrap();
        assert_eq!(
            (bar.red(), bar.green(), bar.blue(), bar.alpha()),
            (18, 103, 171, 255)
        );
        let ink = (10..30)
            .flat_map(|y| (40..119).map(move |x| (x, y)))
            .filter(|&(x, y)| p.pixel(x, y).unwrap().red() < 64)
            .count();
        assert!(ink > 100, "missing chart label: only {ink} dark pixels");
        assert_eq!(bytes, render(html).unwrap());
    }

    #[test]
    fn dashed_budget_lines_render_from_css_and_attributes() {
        let html = r#"<svg width="60" height="24">
            <style>.budget { stroke: teal; stroke-width: 2; stroke-dasharray: 6 4; }</style>
            <line class="budget" x1="0" y1="6" x2="60" y2="6"/>
            <path d="M0 18H60" stroke="red" stroke-width="2" stroke-dasharray="6,4"/>
        </svg>"#;
        let pixels = tiny_skia::Pixmap::decode_png(&render(html).unwrap()).unwrap();
        for y in [6, 18] {
            assert_eq!(pixels.pixel(2, y).unwrap().alpha(), 255);
            assert_eq!(pixels.pixel(8, y).unwrap().alpha(), 0);
            assert_eq!(pixels.pixel(12, y).unwrap().alpha(), 255);
        }
        for invalid in [
            "",
            "0 0",
            "1 -1",
            "0.001 2",
            "2px 4%",
            "999999",
            "1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17",
        ] {
            assert!(render(&html.replace("6 4;", &format!("{invalid};"))).is_err());
        }
        let zigzag = "H4000H0".repeat(12);
        assert!(render(&html.replace("M0 18H60", &format!("M0 18{zigzag}"))).is_err());
    }

    #[test]
    fn viewbox_and_local_gradient_are_rasterized() {
        let html = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 24"><defs>
          <linearGradient id="fade"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>
          <path fill="url(#fade)" d="M0 0H48V24H0Z"/></svg>"##;
        let p = tiny_skia::Pixmap::decode_png(&render(html).unwrap()).unwrap();
        assert_eq!((p.width(), p.height()), (48, 24));
        assert!(p.pixel(2, 12).unwrap().red() > 200 && p.pixel(45, 12).unwrap().blue() > 200);
    }

    #[test]
    fn rejects_implicit_invalid_and_excessive_viewports() {
        for attr in [
            "",
            "width='4'",
            "width='0' height='8'",
            "width='4.5' height='8'",
            "width='20%' height='8'",
            "viewBox='0 0 -2 9'",
            "viewBox='0 0 2000 1'",
            "width='1500' height='1500'",
            "width='100' height='100' viewBox='0 0 0.001 0.001'",
        ] {
            assert!(render(&format!("<svg {attr}/> ")).is_err(), "{attr}");
        }
    }

    #[test]
    fn rejects_active_content_unsupported_css_and_excessive_geometry() {
        for inner in [
            "<script/>",
            "<image href='file:///secret'/>",
            "<foreignObject/>",
            "<use href='#shape'/>",
            "<rect onload='doIt()'/>",
            "<g xmlns:x='urn:x' x:href='p'/>",
            "<path style='fill:url(https://example.org)'/>",
            "<style>@import 'x';</style>",
            "<style>.bar {fill:red;filter:url(#bad)}</style>",
            "<style>@font-face {src:url(data:font/ttf;base64,x)}</style>",
            "<rect transform='scale(1e40)'/>",
            "<path d='M1 1A1e250 1 0 0 1 10 10'/>",
            "<path d='M1 1A0.000001 4000 0 0 1 120 120'/>",
        ] {
            assert!(
                render(&format!("<svg width='20' height='20'>{inner}</svg>")).is_err(),
                "{inner}"
            );
        }
        for html in [
            "<!DOCTYPE svg><svg width='1' height='1'/>",
            "<?xml-stylesheet href='file:///secret'?><svg width='1' height='1'/>",
            "<figure><svg width='1' height='1'/><script/></figure>",
        ] {
            assert!(render(html).is_err(), "{html}");
        }
        let overlays = "<rect width='1000' height='1000' fill='red'/>".repeat(32);
        assert!(render(&format!("<svg width='1000' height='1000'>{overlays}</svg>")).is_err());
    }
}
