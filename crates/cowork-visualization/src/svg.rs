//! Static SVG dialect, not a browser: XML SVG shapes/text, local gradients and
//! local filters, optionally wrapped in a figure or simple HTML document.
//! Validate the entire document before invoking usvg.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use resvg::usvg::roxmltree::{Document, Node, ParsingOptions};
use resvg::{tiny_skia, usvg};
use svgtypes::{
    NumberListParser, PathParser, PathSegment, TransformListParser, TransformListToken,
};

pub const VISUALIZATION_MAX_SIDE: u32 = 1600;
pub const VISUALIZATION_MAX_PIXELS: u32 = 1_200_000;
#[cfg(test)]
pub const VISUALIZATION_MAX_PNG_BYTES: usize = 700 * 1024;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const FONT: &str = "Noto Sans";
const GEOMETRY: f64 = 4096.0;
const MAX_FILTERS: usize = 16;
const MAX_FILTER_PRIMITIVES: usize = 16;
const MAX_MERGE_NODES: usize = 8;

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
    let mut budget = Budget::default();
    let mut outer_css = String::new();
    let markup = match unwrap_html_document(html, &mut budget)? {
        Some((svg_markup, html_css)) => {
            outer_css = html_css;
            Cow::Owned(svg_markup)
        }
        None => {
            if html.to_ascii_lowercase().contains("<!doctype") {
                return Err(
                    "Document types are not supported; pass pure <svg> markup without <!DOCTYPE>."
                        .into(),
                );
            }
            Cow::Borrowed(html)
        }
    };
    let doc = Document::parse_with_options(
        &markup,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 1536,
            ..ParsingOptions::default()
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
        return Err(
            "Expected an <svg> element (or a <figure> / HTML document containing one <svg>)".into(),
        );
    };
    let (w, h) = dimensions(svg)?;
    let mut ids = HashSet::new();
    let mut filter_ids = HashSet::new();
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
                        return Err("SVG text labels exceed 4096 bytes".into());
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
            return Err("SVG elements are too deeply nested".into());
        }
        if node
            .namespaces()
            .any(|ns| ns.name().is_some() || ns.uri() != SVG_NS)
            || (node == root && tag == "figure" && node.tag_name().namespace().is_some())
        {
            return Err("Only the default SVG namespace is supported".into());
        }
        if !allowed_element(tag, parent) {
            let placement = match parent {
                Some(p) => format!("parent: <{p}>"),
                None => "at document root".to_owned(),
            };
            return Err(format!(
                "Unsupported SVG element or placement: <{tag}> ({placement}). Allowed inside <svg>/<g>: shapes, <path>, <text>/<tspan>, <g>; inside <defs>: gradients, <style>, and <filter> with <feDropShadow>, <feGaussianBlur>, <feOffset>, <feMerge>/<feMergeNode>, <feFlood>, <feComposite>, <feColorMatrix>, or <feBlend>."
            ));
        }
        if let Some(id) = node.attribute("id") {
            if !ids.insert(id) {
                return Err("SVG IDs must be unique".into());
            }
            if tag == "filter" {
                filter_ids.insert(id);
            }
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
        if tag == "filter" {
            budget.filters += 1;
            if budget.filters > MAX_FILTERS {
                return Err(format!(
                    "At most {MAX_FILTERS} <filter> elements are allowed"
                ));
            }
            if node.children().filter(Node::is_element).count() > MAX_FILTER_PRIMITIVES {
                return Err(format!(
                    "A <filter> can have at most {MAX_FILTER_PRIMITIVES} primitives"
                ));
            }
        }
        if tag == "feMerge" && node.children().filter(Node::is_element).count() > MAX_MERGE_NODES {
            return Err(format!(
                "An <feMerge> can have at most {MAX_MERGE_NODES} <feMergeNode> children"
            ));
        }
        if tag == "feColorMatrix" && !valid_color_matrix(node) {
            return Err(
                "Invalid <feColorMatrix> type or values; use matrix (20 values), saturate (1 value in 0..=10), hueRotate (1 value in -360..=360), or luminanceToAlpha (no values)".into(),
            );
        }
    }
    for id in &budget.filter_refs {
        if !filter_ids.contains(id.as_str()) {
            return Err(format!(
                "Filter reference url(#{id}) does not match any <filter id=\"{id}\"> element"
            ));
        }
    }

    // usvg expects namespaced SVG. Only the validated SVG subtree (never the
    // figure or outer HTML), and the validated outer stylesheet, cross the parser boundary.
    let raw = &markup[svg.range()];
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
    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("Cannot allocate SVG canvas")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

#[cfg(test)]
pub fn render(html: &str) -> Result<Vec<u8>, String> {
    encode(&rasterize(html)?)
}

fn demultiply_pixmap(pixmap: tiny_skia::Pixmap) -> (u32, u32, Vec<u8>) {
    let (w, h) = (pixmap.width(), pixmap.height());
    let mut pixels = pixmap.take();
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                *c = ((u16::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    (w, h, pixels)
}

/// Validates and rasterizes an SVG document into straight-alpha sRGB RGBA pixels.
/// `resvg` produces premultiplied pixels; Rune expects straight alpha.
pub fn rasterize_rgba(html: &str) -> Result<(u32, u32, Vec<u8>), String> {
    Ok(demultiply_pixmap(rasterize(html)?))
}

#[cfg(test)]
pub(crate) fn encode(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>, String> {
    let png = pixmap
        .encode_png()
        .map_err(|e| format!("Cannot encode SVG: {e}"))?;
    if png.len() > VISUALIZATION_MAX_PNG_BYTES {
        return Err(format!(
            "Rendered PNG exceeds {} KiB; simplify or resize the visualization",
            VISUALIZATION_MAX_PNG_BYTES / 1024
        ));
    }
    Ok(png)
}

/// Explicit font face metadata for [`FontSvgRasterizer`], used when bundled font files
/// (such as KaTeX's) have OS/2 style flags that cannot be read directly by `fontdb`.
#[derive(Clone, Debug)]
pub struct EmbeddedFontFace {
    pub family: String,
    pub post_script_name: String,
    pub data: &'static [u8],
    pub bold: bool,
    pub italic: bool,
}

/// Cached `usvg`/`fontdb` rasterizer for trusted locally generated SVG markup (such as
/// `katex-native::svg::to_svg` output), sharing this crate's `resvg` version.
pub struct FontSvgRasterizer {
    fontdb: Arc<usvg::fontdb::Database>,
}

impl FontSvgRasterizer {
    /// Registers each embedded font face under its explicit family and style metadata.
    pub fn new(faces: impl IntoIterator<Item = EmbeddedFontFace>) -> Self {
        use usvg::fontdb;

        let mut db = fontdb::Database::new();
        for face in faces {
            db.push_face_info(fontdb::FaceInfo {
                id: fontdb::ID::dummy(),
                source: fontdb::Source::Binary(Arc::new(face.data)),
                index: 0,
                families: vec![(face.family, fontdb::Language::English_UnitedStates)],
                post_script_name: face.post_script_name,
                style: if face.italic {
                    fontdb::Style::Italic
                } else {
                    fontdb::Style::Normal
                },
                weight: if face.bold {
                    fontdb::Weight::BOLD
                } else {
                    fontdb::Weight::NORMAL
                },
                stretch: fontdb::Stretch::Normal,
                monospaced: false,
            });
        }
        Self {
            fontdb: Arc::new(db),
        }
    }

    /// Rasterizes `svg_source` into straight-alpha sRGB RGBA `(width, height, rgba)`,
    /// returning `None` if parsing fails or the resulting canvas is empty.
    pub fn rasterize_rgba(&self, svg_source: &str) -> Option<(u32, u32, Vec<u8>)> {
        let options = usvg::Options {
            resources_dir: None,
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            fontdb: Arc::clone(&self.fontdb),
            ..Default::default()
        };
        let tree = usvg::Tree::from_str(svg_source, &options).ok()?;
        let size = tree.size().to_int_size();
        let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height())?;
        resvg::render(&tree, tiny_skia::Transform::default(), &mut pixmap.as_mut());
        Some(demultiply_pixmap(pixmap))
    }
}

// Bound total raster work and the sum of all possible offscreen opacity/filter layers,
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
        let (mut bw, mut bh) = node
            .abs_stroke_bounding_box()
            .map_or((0.0, 0.0), |bbox| (bbox.width(), bbox.height()));
        let mut multiplier = 1.0;
        if let usvg::Node::Group(child) = node {
            paint_budget(child, remaining)?;
            if !child.should_isolate() {
                continue;
            }
            if !child.filters().is_empty() {
                (bw, bh) = child
                    .abs_layer_bounding_box()
                    .map_or((0.0, 0.0), |layer| (layer.width(), layer.height()));
                let filter_work: usize = child
                    .filters()
                    .iter()
                    .map(|f| f.primitives().len().saturating_mul(2) + 2)
                    .sum();
                multiplier += filter_work as f64;
            }
        }
        *remaining -= (f64::from(bw).ceil() + 4.0) * (f64::from(bh).ceil() + 4.0) * multiplier;
        if !remaining.is_finite() || *remaining < 0.0 || bw > 8192.0 || bh > 8192.0 {
            return Err(
                "SVG exceeds the rendering work limit; simplify its shapes, filters, or layers"
                    .into(),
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
        "linearGradient" | "radialGradient" | "filter" => parent == Some("defs"),
        "stop" => matches!(parent, Some("linearGradient" | "radialGradient")),
        "feDropShadow" | "feGaussianBlur" | "feOffset" | "feMerge" | "feFlood" | "feComposite"
        | "feColorMatrix" | "feBlend" => parent == Some("filter"),
        "feMergeNode" => parent == Some("feMerge"),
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
    filters: usize,
    filter_refs: Vec<String>,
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

fn local_url(value: &str) -> Option<&str> {
    value
        .strip_prefix("url(#")
        .and_then(|v| v.strip_suffix(')'))
        .filter(|id| ident(id))
}

fn filter_input(value: &str) -> bool {
    !matches!(
        value,
        "BackgroundImage" | "BackgroundAlpha" | "FillPaint" | "StrokePaint"
    ) && ident(value)
}

fn filter_coord(value: &str, min_pct: f64, max_pct: f64, min_abs: f64, max_abs: f64) -> bool {
    value.strip_suffix('%').map_or_else(
        || number(value, min_abs, max_abs),
        |p| number(p, min_pct, max_pct),
    )
}

fn std_deviation(value: &str) -> bool {
    let mut count = 0;
    for n in NumberListParser::from(value) {
        count += 1;
        if count > 2 || !n.is_ok_and(|v| (0.0..=64.0).contains(&v)) {
            return false;
        }
    }
    count >= 1
}

fn is_filter_primitive(tag: &str) -> bool {
    matches!(
        tag,
        "feDropShadow"
            | "feGaussianBlur"
            | "feOffset"
            | "feMerge"
            | "feFlood"
            | "feComposite"
            | "feColorMatrix"
            | "feBlend"
    )
}

fn valid_color_matrix(node: Node<'_, '_>) -> bool {
    let kind = node.attribute("type").map(str::trim);
    let raw_values = node.attribute("values").map(str::trim);
    let parse_values = |raw: &str, min: f64, max: f64| -> Option<usize> {
        let mut count = 0;
        for n in NumberListParser::from(raw) {
            count += 1;
            if count > 20 || !n.is_ok_and(|v| (min..=max).contains(&v)) {
                return None;
            }
        }
        Some(count)
    };
    match kind {
        None | Some("matrix") => {
            raw_values.is_some_and(|raw| parse_values(raw, -100.0, 100.0) == Some(20))
        }
        Some("saturate") => raw_values.is_none_or(|raw| parse_values(raw, 0.0, 10.0) == Some(1)),
        Some("hueRotate") => {
            raw_values.is_none_or(|raw| parse_values(raw, -360.0, 360.0) == Some(1))
        }
        Some("luminanceToAlpha") => raw_values.is_none_or(str::is_empty),
        _ => false,
    }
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
        (_, "style") => declarations(val, Some(budget)).is_some(),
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
        ("linearGradient" | "radialGradient", "gradientUnits")
        | ("filter", "filterUnits" | "primitiveUnits") => {
            matches!(val, "userSpaceOnUse" | "objectBoundingBox")
        }
        ("linearGradient", "x1" | "y1" | "x2" | "y2")
        | ("radialGradient", "cx" | "cy" | "r" | "fx" | "fy") => val.strip_suffix('%').map_or_else(
            || number(val, -GEOMETRY, GEOMETRY),
            |p| number(p, 0.0, 100.0),
        ),
        (t, "x" | "y") if t == "filter" || is_filter_primitive(t) => {
            filter_coord(val, -200.0, 200.0, -GEOMETRY, GEOMETRY)
        }
        (t, "width" | "height") if t == "filter" || is_filter_primitive(t) => {
            filter_coord(val, 0.0, 400.0, 0.0, GEOMETRY)
        }
        (t, "result") if is_filter_primitive(t) => ident(val),
        (
            "feDropShadow" | "feGaussianBlur" | "feOffset" | "feComposite" | "feColorMatrix"
            | "feBlend" | "feMergeNode",
            "in",
        )
        | ("feComposite" | "feBlend", "in2") => filter_input(val),
        ("feDropShadow" | "feGaussianBlur", "stdDeviation") => std_deviation(val),
        ("feDropShadow" | "feOffset", "dx" | "dy") => number(val, -GEOMETRY, GEOMETRY),
        ("feComposite", "operator") => {
            matches!(val, "over" | "in" | "out" | "atop" | "xor" | "arithmetic")
        }
        ("feComposite", "k1" | "k2" | "k3" | "k4") => number(val, -100.0, 100.0),
        ("feColorMatrix", "type") => {
            matches!(
                val,
                "matrix" | "saturate" | "hueRotate" | "luminanceToAlpha"
            )
        }
        ("feColorMatrix", "values") => {
            let mut count = 0;
            for n in NumberListParser::from(val) {
                count += 1;
                if count > 20 || !n.is_ok_and(|v| (-100.0..=100.0).contains(&v)) {
                    return false;
                }
            }
            true
        }
        ("feBlend", "mode") => matches!(
            val,
            "normal"
                | "multiply"
                | "screen"
                | "overlay"
                | "darken"
                | "lighten"
                | "color-dodge"
                | "color-burn"
                | "hard-light"
                | "soft-light"
                | "difference"
                | "exclusion"
                | "hue"
                | "saturation"
                | "color"
                | "luminosity"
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
        _ => {
            if name == "filter"
                && let Some(id) = local_url(val)
            {
                budget.filter_refs.push(id.to_owned());
                return true;
            }
            property(name, val)
        }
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
                || local_url(val).is_some()
        }
        "filter" => val == "none" || local_url(val).is_some(),
        "color" | "stop-color" | "flood-color" => val.parse::<svgtypes::Color>().is_ok(),
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" | "flood-opacity" => {
            number(val, 0.0, 1.0)
        }
        "color-interpolation-filters" => matches!(val, "sRGB" | "linearRGB"),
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

fn declarations(css: &str, mut budget: Option<&mut Budget>) -> Option<usize> {
    css.split(';')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .try_fold(0, |n, decl| {
            let (name, val) = decl.split_once(':')?;
            let (name, val) = (name.trim(), val.trim());
            if n >= 32 || !property(name, val) {
                return None;
            }
            if name == "filter"
                && let Some(id) = local_url(val)
                && let Some(budget) = budget.as_deref_mut()
            {
                budget.filter_refs.push(id.to_owned());
            }
            Some(n + 1)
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
        let Some(n) = declarations(style, Some(budget)) else {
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

// Gracefully unwrap a full HTML document (optionally starting with a bare
// `<!DOCTYPE html>`) that contains a single `<svg>` and optional safe `<style>`.
// Rejects scripts, active/external elements, DTD subsets, event handlers, and
// external URLs instead of silently dropping them.
fn unwrap_html_document(
    input: &str,
    budget: &mut Budget,
) -> Result<Option<(String, String)>, String> {
    let bytes = input.as_bytes();
    let mut pos = skip_ws(bytes, 0);
    let mut saw_doctype_html = false;
    if starts_with_ignore_ascii_case(&bytes[pos..], b"<!doctype") {
        let after_kw = pos + b"<!doctype".len();
        let ws_end = skip_ws(bytes, after_kw);
        if ws_end == after_kw || !starts_with_ignore_ascii_case(&bytes[ws_end..], b"html") {
            return Err(
                "Document types are not supported; pass pure <svg> markup without <!DOCTYPE>."
                    .into(),
            );
        }
        let name_end = ws_end + b"html".len();
        let close = skip_ws(bytes, name_end);
        if bytes.get(close) != Some(&b'>') {
            return Err(
                "Document types are not supported; pass pure <svg> markup without <!DOCTYPE>."
                    .into(),
            );
        }
        saw_doctype_html = true;
        pos = skip_ws_and_comments(bytes, close + 1)?;
    }
    if !starts_with_tag_ignore_case(&bytes[pos..], b"html") {
        if saw_doctype_html {
            return Err(
                "Document types are not supported; pass pure <svg> markup without <!DOCTYPE>."
                    .into(),
            );
        }
        return Ok(None);
    }

    let mut svg_range: Option<(usize, usize)> = None;
    let mut collected_css = String::new();
    let mut i = pos;
    while i < bytes.len() {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = i + rel_lt;
        if starts_with_ignore_ascii_case(&bytes[lt..], b"<!--") {
            let Some(end) = find_subslice(&bytes[lt + 4..], b"-->") else {
                return Err("Unclosed HTML comment".into());
            };
            i = lt + 4 + end + 3;
            continue;
        }
        if bytes.get(lt + 1) == Some(&b'?') {
            return Err("XML processing instructions are not supported".into());
        }
        if bytes.get(lt + 1) == Some(&b'!') {
            return Err(
                "Document types are not supported; pass pure <svg> markup without <!DOCTYPE>."
                    .into(),
            );
        }
        if bytes.get(lt + 1) == Some(&b'/') {
            let Some((end, _)) = find_tag_end(bytes, lt + 2) else {
                return Err("Unclosed HTML closing tag".into());
            };
            i = end;
            continue;
        }
        let name_start = lt + 1;
        let name_end = read_tag_name_end(bytes, name_start);
        if name_end == name_start {
            i = lt + 1;
            continue;
        }
        let raw_tag = &input[name_start..name_end];
        let tag = raw_tag.to_ascii_lowercase();
        let Some((tag_end, self_closing)) = find_tag_end(bytes, name_end) else {
            return Err(format!("Unclosed <{tag}> tag in HTML document"));
        };

        if tag == "svg" {
            if raw_tag != "svg" {
                return Err("SVG tags must be lowercase <svg>".into());
            }
            if svg_range.is_some() {
                return Err("The HTML document must contain exactly one <svg> element.".into());
            }
            let svg_end = if self_closing {
                tag_end
            } else {
                find_svg_end(bytes, tag_end)?
            };
            svg_range = Some((lt, svg_end));
            i = svg_end;
            continue;
        }

        if tag == "script" {
            return Err(
                "HTML <script> elements are not supported in inline SVG markup. Pass pure <svg> without scripts."
                    .into(),
            );
        }
        if matches!(
            tag.as_str(),
            "iframe"
                | "object"
                | "embed"
                | "applet"
                | "link"
                | "img"
                | "video"
                | "audio"
                | "source"
                | "track"
                | "canvas"
                | "form"
                | "input"
                | "button"
                | "select"
                | "textarea"
                | "base"
                | "noscript"
                | "template"
                | "foreignobject"
        ) {
            return Err(format!(
                "HTML <{tag}> elements are not supported in inline SVG markup; external resources, active elements, and arbitrary HTML pages are blocked. Pass pure <svg> markup instead."
            ));
        }
        if !matches!(
            tag.as_str(),
            "html"
                | "head"
                | "title"
                | "meta"
                | "style"
                | "body"
                | "main"
                | "section"
                | "article"
                | "header"
                | "footer"
                | "div"
                | "figure"
                | "figcaption"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "p"
                | "span"
        ) {
            return Err(format!(
                "Unsupported HTML element <{tag}> in inline SVG markup. Pass pure <svg> markup (or a wrapper containing only layout tags, optional <style>, and a single <svg>)."
            ));
        }

        let attr_end = if self_closing {
            tag_end.saturating_sub(2)
        } else {
            tag_end - 1
        };
        validate_outer_html_attrs(&tag, &input[name_end..attr_end])?;

        if tag == "style" {
            if self_closing {
                i = tag_end;
                continue;
            }
            let (content_end, after_close) = find_raw_close_tag(bytes, tag_end, b"style")
                .ok_or("Unclosed <style> element in HTML document")?;
            collected_css.push_str(&input[tag_end..content_end]);
            collected_css.push('\n');
            i = after_close;
            continue;
        }
        if tag == "title" {
            if self_closing {
                i = tag_end;
                continue;
            }
            let (_, after_close) = find_raw_close_tag(bytes, tag_end, b"title")
                .ok_or("Unclosed <title> element in HTML document")?;
            i = after_close;
            continue;
        }

        i = tag_end;
    }

    let Some((svg_start, svg_end)) = svg_range else {
        return Err(
            "The document does not contain an <svg> element. Pass a single <svg> element (or use <Chart> for line/bar charts)."
                .into(),
        );
    };
    let filtered_css = if collected_css.trim().is_empty() {
        String::new()
    } else {
        let css = filter_outer_html_css(&collected_css)?;
        if !css.is_empty() && !stylesheet(&css, budget) {
            return Err("Invalid stylesheet: use simple tag, .class or #id rules and SVG paint/text properties".into());
        }
        css
    };
    Ok(Some((input[svg_start..svg_end].to_owned(), filtered_css)))
}

fn validate_outer_html_attrs(tag: &str, raw: &str) -> Result<(), String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        i = skip_ws(bytes, i);
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = raw[name_start..i].to_ascii_lowercase();
        i = skip_ws(bytes, i);
        let value = if bytes.get(i) == Some(&b'=') {
            i = skip_ws(bytes, i + 1);
            match bytes.get(i).copied() {
                Some(quote @ (b'"' | b'\'')) => {
                    let start = i + 1;
                    let Some(rel_end) = bytes[start..].iter().position(|&b| b == quote) else {
                        return Err(format!("Unclosed attribute value on HTML <{tag}>: {name}"));
                    };
                    i = start + rel_end + 1;
                    &raw[start..start + rel_end]
                }
                Some(_) => {
                    let start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    &raw[start..i]
                }
                None => "",
            }
        } else {
            ""
        };
        let lower_val = value.to_ascii_lowercase();
        let allowed_name = match tag {
            "style" => name == "type" && lower_val.trim() == "text/css",
            "meta" => match name.as_str() {
                "charset" => true,
                "name" => matches!(
                    lower_val.trim(),
                    "viewport" | "description" | "color-scheme"
                ),
                "content" => true,
                _ => false,
            },
            _ => matches!(
                name.as_str(),
                "lang" | "dir" | "id" | "class" | "style" | "role" | "aria-label"
            ),
        };
        if !allowed_name || has_forbidden_html_value(&lower_val) {
            return Err(format!(
                "Unsupported attribute or value on HTML <{tag}>: {name}"
            ));
        }
    }
    Ok(())
}

fn has_forbidden_html_value(lower_val: &str) -> bool {
    [
        "http://",
        "https://",
        "file://",
        "data:",
        "javascript:",
        "vbscript:",
        "expression(",
        "url(",
    ]
    .iter()
    .any(|needle| lower_val.contains(needle))
}

fn filter_outer_html_css(raw: &str) -> Result<String, String> {
    let stripped = strip_css_comments(raw)?;
    if stripped.contains('\\') {
        return Err("CSS escape sequences are not supported in SVG stylesheets.".into());
    }
    if stripped.contains('@') {
        return Err(
            "CSS at-rules such as @import and @font-face are not supported in SVG stylesheets."
                .into(),
        );
    }
    let lower = stripped.to_ascii_lowercase();
    if [
        "expression(",
        "javascript:",
        "vbscript:",
        "http://",
        "https://",
        "file://",
        "data:",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return Err(
            "External URLs or active expressions are not supported in SVG stylesheets.".into(),
        );
    }
    let mut scan = stripped.as_str();
    while let Some(pos) = scan.to_ascii_lowercase().find("url(") {
        let after = &scan[pos + 3..];
        let Some(close) = after.find(')') else {
            return Err(
                "External or non-local url() references are not supported in SVG stylesheets."
                    .into(),
            );
        };
        let candidate = format!("url{}", &after[..=close]);
        if local_url(&candidate).is_none() {
            return Err(
                "External or non-local url() references are not supported in SVG stylesheets."
                    .into(),
            );
        }
        scan = &after[close + 1..];
    }

    let mut out = String::new();
    let mut rest = stripped.as_str();
    while !rest.trim().is_empty() {
        let Some((selectors, tail)) = rest.split_once('{') else {
            return Err("Invalid stylesheet: use simple tag, .class or #id rules and SVG paint/text properties".into());
        };
        let Some((body, after)) = tail.split_once('}') else {
            return Err("Invalid stylesheet: use simple tag, .class or #id rules and SVG paint/text properties".into());
        };
        let kept_selectors: Vec<&str> = selectors
            .split(',')
            .map(str::trim)
            .filter(|sel| {
                matches!(
                    *sel,
                    "svg"
                        | "g"
                        | "text"
                        | "tspan"
                        | "rect"
                        | "circle"
                        | "ellipse"
                        | "line"
                        | "polyline"
                        | "polygon"
                        | "path"
                ) || sel.strip_prefix(['.', '#']).is_some_and(ident)
            })
            .collect();
        if !kept_selectors.is_empty() {
            let kept_decls: Vec<&str> = body
                .split(';')
                .map(str::trim)
                .filter(|decl| !decl.is_empty())
                .filter(|decl| {
                    decl.split_once(':')
                        .is_some_and(|(name, val)| property(name.trim(), val.trim()))
                })
                .collect();
            if !kept_decls.is_empty() {
                out.push_str(&kept_selectors.join(", "));
                out.push_str(" { ");
                out.push_str(&kept_decls.join("; "));
                out.push_str(" }\n");
            }
        }
        rest = after;
    }
    Ok(out)
}

fn strip_css_comments(input: &str) -> Result<String, String> {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("*/") else {
            return Err("Unclosed CSS comment in <style>".into());
        };
        out.push(' ');
        rest = &after_open[end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn skip_ws_and_comments(bytes: &[u8], mut i: usize) -> Result<usize, String> {
    loop {
        i = skip_ws(bytes, i);
        if starts_with_ignore_ascii_case(&bytes[i..], b"<!--") {
            let Some(end) = find_subslice(&bytes[i + 4..], b"-->") else {
                return Err("Unclosed HTML comment".into());
            };
            i = i + 4 + end + 3;
        } else {
            return Ok(i);
        }
    }
}

fn starts_with_ignore_ascii_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn starts_with_tag_ignore_case(haystack: &[u8], tag: &[u8]) -> bool {
    haystack.first() == Some(&b'<')
        && starts_with_ignore_ascii_case(&haystack[1..], tag)
        && haystack
            .get(1 + tag.len())
            .is_some_and(|&b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

fn read_tag_name_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_' | b':'))
    {
        i += 1;
    }
    i
}

fn find_tag_end(bytes: &[u8], mut i: usize) -> Option<(usize, bool)> {
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => {
                let mut prev = i;
                while prev > 0 && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                let self_closing = prev > 0 && bytes[prev - 1] == b'/';
                return Some((i + 1, self_closing));
            }
            None => {}
        }
        i += 1;
    }
    None
}

fn find_raw_close_tag(bytes: &[u8], start: usize, tag: &[u8]) -> Option<(usize, usize)> {
    let mut i = start;
    while i < bytes.len() {
        let rel = bytes[i..].iter().position(|&b| b == b'<')?;
        let lt = i + rel;
        if bytes.get(lt + 1) == Some(&b'/') && starts_with_ignore_ascii_case(&bytes[lt + 2..], tag)
        {
            let after_name = lt + 2 + tag.len();
            let close = skip_ws(bytes, after_name);
            if bytes.get(close) == Some(&b'>') {
                return Some((lt, close + 1));
            }
        }
        i = lt + 1;
    }
    None
}

fn find_svg_end(bytes: &[u8], start: usize) -> Result<usize, String> {
    let mut depth = 1usize;
    let mut i = start;
    while i < bytes.len() {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let lt = i + rel;
        if starts_with_ignore_ascii_case(&bytes[lt..], b"<!--") {
            let Some(end) = find_subslice(&bytes[lt + 4..], b"-->") else {
                return Err("Unclosed comment in <svg> element".into());
            };
            i = lt + 4 + end + 3;
            continue;
        }
        if starts_with_ignore_ascii_case(&bytes[lt..], b"<![CDATA[") {
            let Some(end) = find_subslice(&bytes[lt + 9..], b"]]>") else {
                return Err("Unclosed CDATA section in <svg> element".into());
            };
            i = lt + 9 + end + 3;
            continue;
        }
        if bytes.get(lt + 1) == Some(&b'/')
            && starts_with_ignore_ascii_case(&bytes[lt + 2..], b"svg")
        {
            let after_name = lt + 5;
            let close = skip_ws(bytes, after_name);
            if bytes.get(close) == Some(&b'>') {
                depth -= 1;
                if depth == 0 {
                    return Ok(close + 1);
                }
                i = close + 1;
                continue;
            }
        }
        if starts_with_tag_ignore_case(&bytes[lt..], b"svg") {
            let Some((end, self_closing)) = find_tag_end(bytes, lt + 4) else {
                return Err("Unclosed <svg> tag in HTML document".into());
            };
            if !self_closing {
                depth += 1;
            }
            i = end;
            continue;
        }
        if bytes.get(lt + 1).is_some_and(u8::is_ascii_alphabetic)
            && let Some((end, _)) = find_tag_end(bytes, lt + 1)
        {
            i = end;
            continue;
        }
        i = lt + 1;
    }
    Err("Unclosed <svg> element in HTML document".into())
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
            "<!DOCTYPE html><svg width='1' height='1'/>",
            "<!DOCTYPE html [<!ENTITY xxe SYSTEM 'file:///etc/passwd'>]><html><body><svg width='1' height='1'/></body></html>",
            "<!DOCTYPE html SYSTEM 'https://example.org/a.dtd'><html><body><svg width='1' height='1'/></body></html>",
            "<?xml-stylesheet href='file:///secret'?><svg width='1' height='1'/>",
            "<figure><svg width='1' height='1'/><script/></figure>",
        ] {
            assert!(render(html).is_err(), "{html}");
        }
        let overlays = "<rect width='1000' height='1000' fill='red'/>".repeat(32);
        assert!(render(&format!("<svg width='1000' height='1000'>{overlays}</svg>")).is_err());
    }

    #[test]
    fn unwraps_html_document_with_svg_and_safe_styles() {
        let html = r##"<!DOCTYPE html>
        <html lang="en">
        <head>
          <meta charset="UTF-8">
          <meta name="viewport" content="width=device-width, initial-scale=1.0">
          <title>Architecture Diagram</title>
          <style>
            /* Layout styles ignored safely */
            body { margin: 0; background: #f8fafc; display: flex; }
            .card { fill: #1267ab; box-shadow: 0 2px 4px #000; }
            .label { font-size: 16px; font-weight: bold; fill: #ffffff; }
          </style>
        </head>
        <body>
          <div class="wrapper" style="padding: 16px; text-align: center;">
            <svg width="120" height="48" viewBox="0 0 120 48">
              <rect class="card" x="0" y="0" width="120" height="48"/>
              <text class="label" x="12" y="30">Hello</text>
            </svg>
          </div>
        </body>
        </html>"##;
        let p = tiny_skia::Pixmap::decode_png(&render(html).unwrap()).unwrap();
        assert_eq!((p.width(), p.height()), (120, 48));
        let bg = p.pixel(2, 2).unwrap();
        assert_eq!(
            (bg.red(), bg.green(), bg.blue(), bg.alpha()),
            (18, 103, 171, 255)
        );
        // Without <!DOCTYPE html>
        let no_doctype = r##"<html><body><svg width="40" height="20"><rect width="40" height="20" fill="#0d9488"/></svg></body></html>"##;
        let p2 = tiny_skia::Pixmap::decode_png(&render(no_doctype).unwrap()).unwrap();
        assert_eq!((p2.width(), p2.height()), (40, 20));
    }

    #[test]
    fn rejects_html_documents_without_svg_or_with_unsafe_content() {
        let missing_svg =
            render("<!DOCTYPE html><html><body><div>Hello world</div></body></html>").unwrap_err();
        assert!(missing_svg.contains("<svg>"), "{missing_svg}");
        assert!(missing_svg.contains("does not contain"), "{missing_svg}");
        assert!(missing_svg.contains("<Chart>"), "{missing_svg}");

        let script_err = render(
            "<!DOCTYPE html><html><body><svg width='20' height='20'/><script>alert(1)</script></body></html>",
        )
        .unwrap_err();
        assert!(script_err.contains("<script>"), "{script_err}");

        for bad in [
            "<!DOCTYPE html><html><body><!-- <svg width='10' height='10'/> --></body></html>",
            "<!DOCTYPE html><html><body><svg width='10' height='10'/><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><script>alert(1)</script></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><link rel='stylesheet' href='https://example.org/a.css'></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><meta http-equiv='refresh' content='0;url=https://example.org'></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body onload='alert(1)'><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body><div style='background:url(https://example.org/bg.png)'><svg width='10' height='10'/></div></body></html>",
            "<!DOCTYPE html><html><body><iframe src='https://example.org'></iframe><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body><img src='https://example.org/x.png'><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body><object data='x'></object><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body><embed src='x'><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>@import 'https://example.org/a.css';</style></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>@font-face { src: url(data:font/ttf;base64,x); }</style></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>body { background: url(https://example.org/x.png); }</style></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>.a { fill: url(https://example.org/x); }</style></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>.a { \\66 ill: red; }</style></head><body><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><head><style>.a { filter: url(#missing); }</style></head><body><svg width='10' height='10'><rect class='a' width='10' height='10'/></svg></body></html>",
            "<!DOCTYPE html><html><body><?xml-stylesheet href='file:///secret'?><svg width='10' height='10'/></body></html>",
            "<!DOCTYPE html><html><body><svg width='10' height='10'><script/></svg></body></html>",
            "<!DOCTYPE html><html><body><svg width='10' height='10' onload='alert(1)'/></body></html>",
        ] {
            assert!(render(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn renders_safe_local_filters_including_drop_shadow() {
        let shadow_svg = r##"<svg width="100" height="80" viewBox="0 0 100 80">
          <defs>
            <filter id="shadow" x="-20%" y="-20%" width="150%" height="150%">
              <feDropShadow dx="6" dy="6" stdDeviation="2" flood-color="#000000" flood-opacity="0.6"/>
            </filter>
          </defs>
          <rect width="100" height="80" fill="#ffffff"/>
          <rect x="20" y="20" width="40" height="30" rx="4" fill="#2563eb" filter="url(#shadow)"/>
        </svg>"##;
        let p = tiny_skia::Pixmap::decode_png(&render(shadow_svg).unwrap()).unwrap();
        // Outside the rect, offset toward (+6, +6), shadow should darken the white background.
        let shadow_px = p.pixel(63, 53).unwrap();
        assert!(
            shadow_px.red() < 230 && shadow_px.green() < 230 && shadow_px.blue() < 230,
            "expected drop shadow darkening, got {shadow_px:?}"
        );
        // Far away from the rect stays white.
        let bg_px = p.pixel(4, 4).unwrap();
        assert_eq!((bg_px.red(), bg_px.green(), bg_px.blue()), (255, 255, 255));

        // Exercise remaining allowed filter primitives and forward reference + CSS filter rule.
        let primitives_svg = r##"<svg width="120" height="80">
          <style>.filtered { filter: url(#combo); }</style>
          <rect class="filtered" x="20" y="15" width="40" height="30" fill="#dc2626"/>
          <defs>
            <filter id="combo" x="-30%" y="-30%" width="180%" height="180%" color-interpolation-filters="sRGB">
              <feGaussianBlur in="SourceAlpha" stdDeviation="2 2" result="blur"/>
              <feOffset in="blur" dx="4" dy="4" result="shifted"/>
              <feFlood flood-color="#0f172a" flood-opacity="0.5" result="tint"/>
              <feComposite in="tint" in2="shifted" operator="in" result="shadow"/>
              <feColorMatrix in="SourceGraphic" type="saturate" values="0.8" result="muted"/>
              <feBlend in="muted" in2="SourceGraphic" mode="normal" result="blended"/>
              <feMerge>
                <feMergeNode in="shadow"/>
                <feMergeNode in="blended"/>
              </feMerge>
            </filter>
          </defs>
        </svg>"##;
        let p2 = tiny_skia::Pixmap::decode_png(&render(primitives_svg).unwrap()).unwrap();
        assert_eq!((p2.width(), p2.height()), (120, 80));
        assert!(p2.pixel(62, 47).unwrap().alpha() > 0);
    }

    #[test]
    fn rejects_unsafe_invalid_and_expensive_filters() {
        let many_filters = (0..17)
            .map(|i| format!("<filter id='f{i}'><feGaussianBlur stdDeviation='1'/></filter>"))
            .collect::<String>();
        let many_primitives = "<feOffset dx='1' dy='1'/>".repeat(17);
        let many_merge_nodes = "<feMergeNode in='SourceGraphic'/>".repeat(9);
        for svg in [
            "<svg width='40' height='40'><defs><filter id='f'><feDropShadow stdDeviation='500'/></filter></defs><rect width='10' height='10' filter='url(#f)'/></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feGaussianBlur stdDeviation='-1'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feImage href='#x'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feTurbulence baseFrequency='0.05'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feDisplacementMap scale='10'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feConvolveMatrix kernelMatrix='1 0 0 0 1 0 0 0 1'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feMorphology operator='dilate' radius='2'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='a'><feOffset dx='1'/></filter><filter id='b' href='#a'/></defs></svg>".to_owned(),
            "<svg width='40' height='40'><filter id='f'><feOffset dx='1'/></filter></svg>".to_owned(),
            "<svg width='40' height='40'><rect width='10' height='10' filter='url(#missing)'/></svg>".to_owned(),
            "<svg width='40' height='40'><defs><linearGradient id='g'><stop offset='0' stop-color='red'/></linearGradient></defs><rect width='10' height='10' filter='url(#g)'/></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feColorMatrix type='matrix' values='1 2 3'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feColorMatrix type='matrix' values='1000 0 0 0 0 0 1 0 0 0 0 0 1 0 0 0 0 0 1 0'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feColorMatrix type='luminanceToAlpha' values='1'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feComposite operator='arithmetic' k1='500'/></filter></defs></svg>".to_owned(),
            "<svg width='40' height='40'><defs><filter id='f'><feGaussianBlur in='BackgroundImage' stdDeviation='1'/></filter></defs></svg>".to_owned(),
            format!("<svg width='40' height='40'><defs>{many_filters}</defs></svg>"),
            format!("<svg width='40' height='40'><defs><filter id='f'>{many_primitives}</filter></defs></svg>"),
            format!("<svg width='40' height='40'><defs><filter id='f'><feMerge>{many_merge_nodes}</feMerge></filter></defs></svg>"),
            "<svg width='100' height='100'><defs><filter id='f' filterUnits='userSpaceOnUse' x='0' y='0' width='4096' height='4096'><feGaussianBlur stdDeviation='4'/></filter></defs><rect x='10' y='10' width='20' height='20' filter='url(#f)'/></svg>".to_owned(),
        ] {
            assert!(render(&svg).is_err(), "{svg}");
        }
    }

    #[test]
    fn error_wording_refers_to_svg_and_lists_allowed_elements() {
        let err = render("<svg width='20' height='20'><foreignObject/></svg>").unwrap_err();
        assert!(
            err.starts_with("Unsupported SVG element or placement: <foreignObject>"),
            "{err}"
        );
        assert!(err.contains("<feDropShadow>"), "{err}");
        assert!(!err.contains("Unsupported chart element"), "{err}");
    }
}
