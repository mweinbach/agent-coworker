//! Generative UI elements: agent-authored `ui` fenced blocks rendered as native Rune elements
//! inline in chat Markdown.
//!
//! A `ui` block can contain either:
//! 1. **Composable JSX/TSX** (default) evaluated inside the sandboxed worker with React
//!    hooks (`useState`, `useReducer`, `useMemo`, `useRef`), theme tokens (`theme`), inline
//!    `<Chart>` and `<svg>`, and streaming auto-close with state preserved across deltas.
//! 2. **Declarative JSON** (starting with `{`) for backward-compatible specs: `image`, `gallery`,
//!    `card`, `stats`, `callout`, `chart`, and `handoff`, including progressive partial-JSON
//!    rendering while streaming.
//!
//! Unknown or invalid settled specs degrade to an explanatory frame instead of breaking Markdown.

mod data;
pub(crate) mod handoff;
pub(crate) mod host;
mod viz;
mod widgets;

pub(super) use data::render_active_genui_popovers;
pub(crate) use host::GenUiHost;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use cowork_protocol::chart::Chart;
use cowork_protocol::genui::{UiNode, canonical_tag, repair_partial_json};
use rune::{El, Image, ImageCache, SurfaceFit, Tx, col, el, icon, row, text};
use rune_kit::{ControlSize, Kit};
use serde_json::Value;

use crate::actions::{Action, ChatAction};
use crate::state::{AppState, ThreadBusyPolicy};
use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, Tone};

use super::attachments::{
    decode_image_from_uri, fitted_image, fitted_image_width, image_placeholder,
};
use super::icons;
use super::image_preview::GalleryItem;
use super::interactive_chart;
#[cfg(test)]
use super::interactive_chart::Charts;
use super::markdown::{CopyHandler, CopyStateCheck, MarkdownHooks};

/// Maximum mutual recursion depth between Markdown rendering and nested GenUI `card`/`callout`
/// blocks, preventing pathological or stack-overflowing payloads.
pub const MAX_GENUI_RECURSION_DEPTH: usize = 4;

/// Borrow the original message. A streaming reply can revisit its completed fences
/// hundreds of times, including large JSON data URLs and already-rendered Markdown.
#[derive(Clone, Copy, Debug, Hash, PartialEq)]
pub enum UiSegment<'a> {
    Markdown(&'a str),
    Block { body: &'a str, complete: bool },
}

/// Fast prefilter shared by rendering and the feed's image-ready invalidation.
pub(super) fn may_have_ui_fence(src: &str) -> bool {
    src.match_indices("ui").any(|(i, _)| {
        let marker = src[..i].trim_end_matches([' ', '\t']);
        marker.ends_with("```") || marker.ends_with("~~~")
    })
}

fn fence_marker(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None; // Indented code, not a top-level fence.
    }
    let ch = *trimmed.as_bytes().first()?;
    if !matches!(ch, b'`' | b'~') {
        return None;
    }
    let len = trimmed.bytes().take_while(|&c| c == ch).count();
    (len >= 3).then(|| (ch, len, &trimmed[len..]))
}

/// Keep fences nested inside ordinary code verbatim. An unclosed UI block is a
/// placeholder while streaming, then reverts to its original Markdown at rest.
pub fn split_ui_blocks(src: &str, streaming: bool) -> Vec<UiSegment<'_>> {
    let mut out = Vec::new();
    let mut markdown_start = 0;
    let mut offset = 0;
    struct Fence {
        marker: u8,
        min_len: usize,
        // Only for UI, the byte offsets of the opening fence and its first body line.
        ui: Option<(usize, usize)>,
    }
    let mut open: Option<Fence> = None;

    for line in src.split_inclusive(['\n', '\r']) {
        let start = offset;
        offset += line.len();
        let Some((ch, len, rest)) = fence_marker(line) else {
            continue;
        };
        // A CRLF arrives as two parts. Skip the LF when starting the next slice.
        let after = offset + usize::from(line.ends_with('\r') && src[offset..].starts_with('\n'));
        if let Some(current) = &open {
            if current.marker == ch && len >= current.min_len && rest.trim().is_empty() {
                if let Some((fence, body)) = current.ui {
                    push_markdown(&mut out, &src[markdown_start..fence]);
                    out.push(UiSegment::Block {
                        body: &src[body..start],
                        complete: true,
                    });
                    markdown_start = after;
                }
                open = None;
            }
            continue;
        }
        let is_ui = rest.split_ascii_whitespace().next() == Some("ui");
        open = Some(Fence {
            marker: ch,
            min_len: len,
            ui: is_ui.then_some((start, after)),
        });
    }

    if streaming && let Some((fence, body)) = open.and_then(|o| o.ui) {
        push_markdown(&mut out, &src[markdown_start..fence]);
        out.push(UiSegment::Block {
            body: &src[body..],
            complete: false,
        });
    } else {
        push_markdown(&mut out, &src[markdown_start..]);
    }
    if out.is_empty() {
        out.push(UiSegment::Markdown(src));
    }
    out
}

fn push_markdown<'a>(out: &mut Vec<UiSegment<'a>>, md: &'a str) {
    if !md.trim().is_empty() {
        out.push(UiSegment::Markdown(md));
    }
}

pub(crate) fn spec_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn tone_for(name: Option<&str>) -> Tone {
    match name.unwrap_or_default().to_ascii_lowercase().as_str() {
        "danger" | "error" | "red" => Tone::Danger,
        "success" | "green" => Tone::Success,
        "warning" | "warn" | "yellow" | "amber" => Tone::Warning,
        "info" | "blue" => Tone::Info,
        _ => Tone::Accent,
    }
}

pub(super) fn tone_icon(tone: Tone) -> &'static rune::Icon {
    match tone {
        Tone::Danger => &icons::SHIELD_ALERT,
        Tone::Success => &icons::CHECK_CIRCLE,
        Tone::Warning => &icons::ALERT,
        Tone::Info => &icons::INFO,
        _ => &icons::SPARKLES,
    }
}

pub(super) fn title_icon(k: &Kit, t: &ThemeTokens, tone: Tone, glyph: &'static rune::Icon) -> El {
    el().size(34.0, 34.0)
        .radius(layout::RADIUS_MD)
        .fill(tone.fill(k, t))
        .items_center()
        .justify_center()
        .child(icon(glyph, 19.0).color(tone.ink(t)).a11y_hidden())
}

pub(super) fn image_cache_key(root: Option<&str>, src: &str) -> String {
    format!("{}\0{}", root.unwrap_or(""), src)
}

fn spec_f32(v: &Value, key: &str) -> Option<f32> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()).map(|x| x as f32),
        Value::String(s) => s.trim().parse::<f32>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

pub(crate) fn image_cell(
    t: &ThemeTokens,
    entry: &Value,
    root: Option<&str>,
    cache: Option<&ImageCache>,
    max_h: f32,
) -> El {
    image_cell_with_options(t, entry, root, cache, max_h, None, None)
}

pub(super) fn image_cell_with_options(
    t: &ThemeTokens,
    entry: &Value,
    root: Option<&str>,
    cache: Option<&ImageCache>,
    max_h: f32,
    preloaded: Option<Image>,
    gallery: Option<(Rc<[GalleryItem]>, usize)>,
) -> El {
    let alt = spec_str(entry, "alt");
    let caption = spec_str(entry, "caption");
    let label = alt.or(caption);
    let fit = match spec_str(entry, "fit")
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("cover" | "fill") => SurfaceFit::Fill,
        Some("stretch") => SurfaceFit::Stretch,
        _ => SurfaceFit::Fit,
    };
    let explicit_h = spec_f32(entry, "height").map(|h| h.clamp(48.0, 640.0));
    let effective_max_h = explicit_h.unwrap_or(max_h);
    let image = preloaded
        .or_else(|| spec_str(entry, "src").and_then(|src| decode_image_from_uri(src, root, cache)));
    let wrap_expandable = |surface: El, img: &Image, lbl: &str| match &gallery {
        Some((items, idx)) if items.len() > 1 => {
            super::image_preview::expandable_gallery(surface, Rc::clone(items), *idx, img, lbl)
        }
        _ => super::image_preview::expandable(surface, img, lbl),
    };
    let frame = if let Some(img) = &image
        && img.size().is_some()
        && fit != SurfaceFit::Fit
    {
        let h = explicit_h.unwrap_or_else(|| max_h.min(260.0));
        let picture = el()
            .w_full()
            .min_w(0.0)
            .h(h)
            .role("image")
            .label(label.unwrap_or("Image"))
            .radius(layout::RADIUS_LG)
            .clip_rounded(layout::RADIUS_LG)
            .pixels_fit(img.pixels(), fit);
        wrap_expandable(
            col()
                .w_full()
                .min_w(0.0)
                .radius(layout::RADIUS_LG)
                .clip_rounded(layout::RADIUS_LG)
                .child(picture),
            img,
            label.unwrap_or("image"),
        )
    } else if let Some(img) = &image
        && let Some(fitted_w) =
            fitted_image_width(img, layout::TRANSCRIPT_MAX_WIDTH, effective_max_h)
    {
        let picture = fitted_image(
            el().role("image")
                .label(label.unwrap_or("Image"))
                .radius(layout::RADIUS_LG)
                .clip_rounded(layout::RADIUS_LG),
            img,
            layout::TRANSCRIPT_MAX_WIDTH,
            effective_max_h,
        );
        let trigger = wrap_expandable(
            col()
                .w_full()
                .min_w(0.0)
                .max_w(fitted_w)
                .radius(layout::RADIUS_LG)
                .clip_rounded(layout::RADIUS_LG)
                .child(picture),
            img,
            label.unwrap_or("image"),
        );
        col().w_full().min_w(0.0).items_center().child(trigger)
    } else {
        let loading = image.as_ref().is_some_and(|img| !img.is_ready());
        let placeholder = image_placeholder(t, image, label);
        if loading {
            let h = explicit_h.unwrap_or_else(|| effective_max_h.clamp(80.0, 220.0));
            placeholder.min_h(h).items_center().justify_center()
        } else {
            placeholder
        }
    };
    col()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(frame)
        .children(caption.map(|cap| {
            text(cap.to_owned())
                .font(t.ui_small)
                .color(t.text_muted)
                .wrap_anywhere()
        }))
}

fn card(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let title = spec_str(spec, "title");
    let subtitle = spec_str(spec, "subtitle");
    let body = spec_str(spec, "body");
    if title.is_none() && subtitle.is_none() && body.is_none() {
        return ui_note(t, key, "This card has no content.");
    }

    let mut content = col().key(format!("{key}:ui-card")).w_full().min_w(0.0);
    if title.is_some() || subtitle.is_some() {
        let tone = tone_for(spec_str(spec, "accent"));
        let labels = col()
            .grow(1.0)
            .min_w(0.0)
            .gap(2.0)
            .children(title.map(|s| {
                text(s.to_owned())
                    .role("heading")
                    .font(t.title)
                    .color(t.text_base)
                    .wrap_anywhere()
            }))
            .children(subtitle.map(|s| {
                text(s.to_owned())
                    .font(t.ui_small)
                    .color(t.text_muted)
                    .wrap_anywhere()
            }));
        content = content.child(
            row()
                .w_full()
                .items_center()
                .gap(layout::SPACE_MD)
                .px(layout::SPACE_LG)
                .py(layout::SPACE_MD)
                .child(title_icon(k, t, tone, tone_icon(tone)))
                .child(labels),
        );
        if body.is_some() {
            content = content.child(base::hairline(t));
        }
    }
    if let Some(body) = body {
        content = content.child(
            col()
                .w_full()
                .px(layout::SPACE_LG)
                .py(layout::SPACE_MD)
                .child(render_md(body, &format!("{key}:card-body"))),
        );
    }
    base::content_card(t, content)
}

fn metric_value(item: &Value) -> Option<String> {
    match item.get("value")? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(v) if !v.trim().is_empty() => Some(v.trim().to_owned()),
        _ => None,
    }
}

fn stats(t: &ThemeTokens, spec: &Value, key: &str) -> El {
    let mut cells = row()
        .key(format!("{key}:ui-stats"))
        .w_full()
        .flex_wrap()
        .gap(layout::SPACE_SM);
    let mut any = false;
    for (index, item) in spec
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let label = spec_str(item, "label");
        let value = metric_value(item);
        if value.is_none() && label.is_none() {
            continue;
        }
        any = true;
        let value = value.unwrap_or_else(|| "—".to_string());
        let number_style = if value.chars().count() > 12 {
            t.title
        } else {
            rune::TextStyle::new(24.0, 550.0).lh(30.0)
        };
        cells = cells.child(
            col()
                .key(format!("{key}:metric:{index}"))
                .grow(1.0)
                .min_w(138.0)
                .gap(3.0)
                .px(layout::SPACE_LG)
                .py(layout::SPACE_MD)
                .radius(layout::RADIUS_LG)
                .fill(t.fill_soft)
                .children(label.map(|s| {
                    text(s.to_owned())
                        .font(t.label)
                        .color(t.text_muted)
                        .wrap_anywhere()
                }))
                .child(
                    text(value)
                        .key("value")
                        .font(number_style)
                        .color(t.text_base)
                        .wrap_anywhere(),
                )
                .children(spec_str(item, "hint").map(|s| {
                    text(s.to_owned())
                        .font(t.caption)
                        .color(t.text_muted)
                        .wrap_anywhere()
                })),
        );
    }
    if any {
        cells
    } else {
        ui_note(t, key, "No metrics to display.")
    }
}

fn callout(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let kind = spec_str(spec, "kind").unwrap_or("info");
    let tone = tone_for(Some(kind));
    let glyph = if kind.eq_ignore_ascii_case("tip") || kind.eq_ignore_ascii_case("idea") {
        &icons::LIGHTBULB
    } else {
        tone_icon(tone)
    };
    let title = spec_str(spec, "title");
    let body = spec_str(spec, "body");
    if title.is_none() && body.is_none() {
        return ui_note(t, key, "This callout has no content.");
    }
    let labels = col()
        .min_w(0.0)
        .grow(1.0)
        .gap(layout::SPACE_XS)
        .children(title.map(|s| {
            text(s.to_owned())
                .role("heading")
                .font(t.title_sm)
                .color(t.text_base)
                .wrap_anywhere()
        }))
        .children(body.map(|md| render_md(md, &format!("{key}:callout-body"))));
    row()
        .key(format!("{key}:ui-callout"))
        .w_full()
        .items_start()
        .gap(layout::ROW_GAP)
        .px(layout::SPACE_LG)
        .py(layout::SPACE_MD)
        .radius(layout::RADIUS_LG)
        .fill(k.alpha(tone.ink(t), if t.dark { 0.115 } else { 0.075 }))
        .border(1.0, k.alpha(tone.ink(t), 0.18))
        .child(
            icon(glyph, layout::ROW_ICON)
                .color(tone.ink(t))
                .mt(1.0)
                .a11y_hidden(),
        )
        .child(labels)
}

fn parse_chart_spec(spec: &Value) -> Result<Chart, String> {
    let mut obj = spec
        .as_object()
        .cloned()
        .ok_or_else(|| "Chart spec must be a JSON object.".to_string())?;
    obj.remove("type");
    let chart: Chart = serde_json::from_value(Value::Object(obj)).map_err(|e| e.to_string())?;
    chart.validate()?;
    Ok(chart)
}

fn is_ready_partial_json(spec: &Value) -> bool {
    let Some(kind) = spec_str(spec, "type") else {
        return false;
    };
    match kind.to_ascii_lowercase().as_str() {
        "card" => {
            spec_str(spec, "title").is_some()
                || spec_str(spec, "subtitle").is_some()
                || spec_str(spec, "body").is_some()
        }
        "callout" => spec_str(spec, "title").is_some() || spec_str(spec, "body").is_some(),
        "handoff" => spec_str(spec, "title").is_some() || spec_str(spec, "summary").is_some(),
        "stats" => spec
            .get("items")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items
                    .iter()
                    .any(|item| spec_str(item, "label").is_some() || metric_value(item).is_some())
            }),
        "image" => spec_str(spec, "src").is_some(),
        "gallery" => spec
            .get("images")
            .and_then(Value::as_array)
            .is_some_and(|images| {
                images
                    .iter()
                    .any(|img| spec_str(img, "src").is_some() || spec_str(img, "caption").is_some())
            }),
        "chart" => parse_chart_spec(spec).is_ok(),
        _ => false,
    }
}

fn collect_tree_images(
    node: &UiNode,
    block_key: &str,
    visible: &mut Vec<(String, String, String)>,
    preload: &mut Vec<String>,
) {
    match node {
        UiNode::Text { .. } => {}
        UiNode::Fragment { children } => {
            for child in children {
                collect_tree_images(child, block_key, visible, preload);
            }
        }
        UiNode::Element {
            tag,
            key,
            props,
            children,
            ..
        } => {
            if canonical_tag(tag) == "Image"
                && let Some(src) = props
                    .get("src")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                let label = props
                    .get("alt")
                    .or_else(|| props.get("caption"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("image");
                visible.push((
                    format!("{block_key}:n:{key}"),
                    src.to_owned(),
                    label.to_owned(),
                ));
            }
            if let Some(arr) = props.get("preloadImages").and_then(Value::as_array) {
                for item in arr.iter().take(16) {
                    if let Some(src) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        preload.push(src.to_owned());
                    }
                }
            }
            for child in children {
                collect_tree_images(child, block_key, visible, preload);
            }
        }
    }
}

/// Render either a reactive JSX/TSX `ui` block or a legacy declarative JSON `ui` block, including
/// progressive streaming rendering for both formats.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_ui_block(
    k: &Kit,
    t: &ThemeTokens,
    body: &str,
    complete: bool,
    key: &str,
    hooks: &MarkdownHooks,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    cache: Option<&ImageCache>,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let trimmed = body.trim_start();
    if trimmed.is_empty() {
        return if complete {
            ui_note(t, key, "This preview is empty.")
        } else {
            render_ui_pending(t, key)
        };
    }

    if trimmed.starts_with('{') {
        if complete {
            return match serde_json::from_str::<Value>(body.trim()) {
                Ok(spec) => render_ui_spec_with_hooks(
                    k,
                    t,
                    &spec,
                    key,
                    workspace_id,
                    workspace_path,
                    cache,
                    hooks,
                    render_md,
                ),
                Err(err) => render_ui_invalid(k, t, key, &err, hooks),
            };
        }
        return match repair_partial_json(body).filter(is_ready_partial_json) {
            Some(spec) => render_ui_spec_with_hooks(
                k,
                t,
                &spec,
                key,
                workspace_id,
                workspace_path,
                cache,
                hooks,
                render_md,
            ),
            None => render_ui_pending(t, key),
        };
    }

    let ui_theme = widgets::ui_theme_from_tokens(k, t);
    match hooks.genui.sync_block(
        key,
        body,
        complete,
        &ui_theme,
        layout::TRANSCRIPT_MAX_WIDTH,
        hooks.genui_waker.as_ref(),
        hooks.genui_sync_eval && complete,
    ) {
        host::BlockSnapshot::Pending => render_ui_pending(t, key),
        host::BlockSnapshot::Ready {
            tree,
            svgs,
            streaming,
            error,
        } => {
            let mut visible_imgs = Vec::new();
            let mut preload_imgs = Vec::new();
            collect_tree_images(&tree, key, &mut visible_imgs, &mut preload_imgs);
            if cache.is_some()
                && (!visible_imgs.is_empty() || (!streaming && !preload_imgs.is_empty()))
            {
                let mut seen = HashSet::new();
                let mut to_retain = Vec::new();
                let mut push_src = |src: &str| {
                    let ck = image_cache_key(workspace_path, src);
                    if seen.insert(ck.clone()) {
                        to_retain.push((ck, src.to_owned()));
                    }
                };
                for (_, src, _) in &visible_imgs {
                    push_src(src);
                }
                if !streaming {
                    for src in &preload_imgs {
                        push_src(src);
                    }
                }
                hooks.genui.retain_images(key, &to_retain, |src| {
                    decode_image_from_uri(src, workspace_path, cache)
                });
            }
            let mut gallery_vec = Vec::new();
            let mut gallery_index_by_key = HashMap::new();
            if visible_imgs.len() >= 2 {
                for (el_key, src, label) in &visible_imgs {
                    let ck = image_cache_key(workspace_path, src);
                    let img = hooks
                        .genui
                        .retained_image(key, &ck)
                        .or_else(|| decode_image_from_uri(src, workspace_path, cache));
                    if let Some(image) = img
                        && image.size().is_some()
                    {
                        let idx = gallery_vec.len();
                        gallery_vec.push(GalleryItem {
                            image,
                            label: label.clone(),
                        });
                        gallery_index_by_key.insert(el_key.clone(), idx);
                    }
                }
            }
            let ctx = widgets::RenderCtx {
                k,
                t,
                block_key: key,
                host: &hooks.genui,
                workspace_id,
                workspace_path,
                cache,
                charts: &hooks.charts,
                svgs: &svgs,
                inputs: &hooks.genui_inputs,
                is_copied_fn: hooks.is_copied.clone(),
                on_copy: hooks.on_copy.clone(),
                open_select_key: hooks.genui.open_select_key(),
                open_date_key: hooks.genui.open_date_picker_key(),
                gallery_items: Rc::from(gallery_vec),
                gallery_index_by_key,
                render_md,
                streaming,
            };
            let view = widgets::render_tree(&ctx, &tree, streaming);
            match error {
                Some(err) => col()
                    .w_full()
                    .min_w(0.0)
                    .gap(layout::SPACE_SM)
                    .child(view)
                    .child(ctx.error_note(
                        key,
                        "Something in this view stopped working. This is how it last looked.",
                        &err,
                    )),
                None => view,
            }
        }
        host::BlockSnapshot::Error(err) => ui_error_note(
            k,
            t,
            key,
            "Couldn’t display this preview.",
            &err,
            &hooks.genui,
            hooks.is_copied.as_ref(),
            hooks.on_copy.as_ref(),
        ),
    }
}

/// Render a complete JSON element. The Markdown callback controls the recursion limit.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn render_ui_spec(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    cache: Option<&ImageCache>,
    charts: &Charts,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let hooks = MarkdownHooks {
        charts: charts.clone(),
        ..Default::default()
    };
    render_ui_spec_with_hooks(
        k,
        t,
        spec,
        key,
        workspace_id,
        workspace_path,
        cache,
        &hooks,
        render_md,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_ui_spec_with_hooks(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    cache: Option<&ImageCache>,
    hooks: &MarkdownHooks,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let kind = spec_str(spec, "type").unwrap_or("").to_ascii_lowercase();
    match kind.as_str() {
        "handoff" => handoff::render(k, t, spec, key, workspace_id),
        "chart" => match parse_chart_spec(spec) {
            Ok(chart) => interactive_chart::view(t, Rc::new(chart), key, &hooks.charts, None)
                .key(format!("{key}:ui-chart")),
            Err(err) => ui_error_note(
                k,
                t,
                key,
                "Couldn’t display this chart.",
                &err,
                &hooks.genui,
                hooks.is_copied.as_ref(),
                hooks.on_copy.as_ref(),
            ),
        },
        "image" => image_cell(t, spec, workspace_path, cache, 480.0).key(format!("{key}:ui-image")),
        "gallery" => {
            let Some(images) = spec
                .get("images")
                .and_then(Value::as_array)
                .filter(|v| !v.is_empty())
            else {
                return ui_note(t, key, "No images in this gallery.");
            };
            let decoded: Vec<Option<Image>> = images
                .iter()
                .map(|entry| {
                    spec_str(entry, "src")
                        .and_then(|src| decode_image_from_uri(src, workspace_path, cache))
                })
                .collect();
            let mut gallery_items = Vec::new();
            let mut slot_to_gallery: Vec<Option<usize>> = vec![None; images.len()];
            for (i, (entry, img_opt)) in images.iter().zip(&decoded).enumerate() {
                if let Some(img) = img_opt
                    && img.size().is_some()
                {
                    let label = spec_str(entry, "alt")
                        .or_else(|| spec_str(entry, "caption"))
                        .unwrap_or("image");
                    slot_to_gallery[i] = Some(gallery_items.len());
                    gallery_items.push(GalleryItem {
                        image: img.clone(),
                        label: label.to_owned(),
                    });
                }
            }
            let gallery_rc: Rc<[GalleryItem]> = Rc::from(gallery_items);
            // Let the actual transcript width decide when to wrap. The same message can
            // be mounted in a popout, a wide split view, or a narrow inspector.
            let width = if images.len() == 3 { 174.0 } else { 224.0 };
            let max_h = if images.len() == 1 { 420.0 } else { 240.0 };
            el().key(format!("{key}:ui-gallery"))
                .w_full()
                .auto_fit_columns(width)
                .gap(layout::SPACE_MD)
                .children(
                    images
                        .iter()
                        .zip(decoded)
                        .enumerate()
                        .map(|(i, (entry, preloaded))| {
                            let gallery =
                                slot_to_gallery[i].map(|idx| (Rc::clone(&gallery_rc), idx));
                            image_cell_with_options(
                                t,
                                entry,
                                workspace_path,
                                cache,
                                max_h,
                                preloaded,
                                gallery,
                            )
                            .key(format!("{key}:gallery:{i}"))
                            .justify_between()
                        }),
                )
        }
        "card" => card(k, t, spec, key, render_md),
        "stats" => stats(t, spec, key),
        "callout" => callout(k, t, spec, key, render_md),
        _ => ui_note(t, key, "This type of content isn’t supported."),
    }
}

pub(super) fn ui_note(t: &ThemeTokens, key: &str, note: &str) -> El {
    row()
        .key(format!("{key}:ui-note"))
        .w_full()
        .items_center()
        .gap(layout::SPACE_SM)
        .padding(layout::SPACE_MD)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.warning))
        .child(
            text(note.to_owned())
                .font(t.ui_small)
                .color(t.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Puts `prompt` in the composer for the user to read and send. Anything already typed there stays,
/// with the prompt below it.
fn prefill_prompt(s: &mut AppState, tx: &mut Tx, prompt: &str) {
    let key = s.composer_key();
    let typed = s.composer_edit.text.trim_end();
    let text = if typed.trim().is_empty() || typed == prompt {
        prompt.to_owned()
    } else {
        format!("{typed}\n\n{prompt}")
    };
    s.dispatch(Action::Chat(ChatAction::SetComposerDraftText { key, text }));
    s.composer_edit.focused = true;
    tx.focus("composer-input", false);
}

/// Sends `prompt` to the open chat as the user's own message.
///
/// The text comes from the model, so it only goes out on a press, always shows up in the chat as
/// written, and never runs a slash command. When it can't go out right now, or would take a
/// half-written message with it, it lands in the composer instead.
fn send_prompt(s: &mut AppState, tx: &mut Tx, prompt: &str) {
    let prompt = prompt.trim();
    let key = s.composer_key();
    let thread_id = s.nav.current().active_thread_id.clone();
    let ready = thread_id.as_ref().is_some_and(|id| {
        s.threads.iter().any(|t| &t.id == id && !t.draft)
            && s.thread_runtime_by_id.get(id).is_some_and(|rt| {
                !rt.streaming
                    && rt.pending_turn_count == 0
                    && !rt.sending_composer_message()
                    && !rt.usage_hard_cap_reached
                    && !rt.attachment_ingesting
                    && rt.read_only_notice.is_none()
                    && rt.source_task.is_none()
            })
    });
    let composing = !s.composer_edit.text.trim().is_empty()
        || s.composer_drafts
            .get(&key)
            .is_some_and(|draft| !draft.attachments.is_empty());
    if !ready || composing || prompt.starts_with('/') {
        prefill_prompt(s, tx, prompt);
        return;
    }
    s.dispatch(Action::Chat(ChatAction::SendMessage {
        thread_id,
        text: prompt.to_owned(),
        busy_policy: ThreadBusyPolicy::default(),
        attachments: Vec::new(),
        references: Vec::new(),
    }));
}

/// What "Ask to fix" says to the model about a block that failed with `detail`.
fn fix_request(detail: &str) -> String {
    let detail: String = detail.chars().take(600).collect();
    format!(
        "The interactive view you sent (a `ui` block) failed with this error:\n\n> {}\n\nPlease fix it and send the corrected version.",
        detail.replace('\n', "\n> ")
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn ui_error_note(
    k: &Kit,
    t: &ThemeTokens,
    key: &str,
    note: &str,
    detail: &str,
    host: &GenUiHost,
    is_copied: Option<&CopyStateCheck>,
    on_copy: Option<&CopyHandler>,
) -> El {
    let detail_trimmed = detail.trim();
    if detail_trimmed.is_empty() {
        return ui_note(t, key, note);
    }
    let note_key = format!("{key}:ui-note");
    let expanded = host.is_error_expanded(&note_key);
    let copy_key = format!("{note_key}:copy");
    let copied = is_copied.is_some_and(|f| f(&copy_key));
    let toggle_key = note_key.clone();
    let details_btn = base::quiet_button(if expanded { "Hide details" } else { "Details" })
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState, _tx: &mut Tx| {
            s.chat_ui.genui.toggle_error_expanded(&toggle_key);
        })
        .build(k)
        .key(format!("{note_key}:details"));
    let payload = detail_trimmed.to_owned();
    let ck = copy_key.clone();
    let on_copy_cb = on_copy.cloned();
    let copy_btn = base::quiet_button(if copied { "Copied" } else { "Copy" })
        .control_size(ControlSize::Small)
        .icon(if copied { k.glyph.check } else { k.glyph.copy })
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            tx.copy(payload.clone());
            if let Some(cb) = &on_copy_cb {
                cb(s, ck.clone(), tx);
            } else {
                s.chat_ui.mark_copied(ck.clone(), s.now_secs);
            }
        })
        .build(k)
        .key(copy_key);
    let request = fix_request(detail_trimmed);
    let fix_btn = base::quiet_button("Ask to fix")
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut AppState, tx: &mut Tx| send_prompt(s, tx, &request))
        .build(k)
        .key(format!("{note_key}:fix"));
    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(layout::SPACE_SM)
        .pl(layout::SPACE_MD)
        .pr(layout::SPACE_SM)
        .py(layout::SPACE_SM)
        .help(detail_trimmed.to_owned())
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.warning))
        .child(
            text(note.to_owned())
                .font(t.ui_small)
                .color(t.text_muted)
                .grow(1.0)
                .min_w(0.0)
                .wrap_anywhere(),
        )
        .child(fix_btn)
        .child(details_btn)
        .child(copy_btn);
    let mut box_el = col()
        .key(note_key)
        .w_full()
        .min_w(0.0)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .child(header);
    if expanded {
        box_el = box_el.child(base::hairline(t)).child(
            col()
                .w_full()
                .min_w(0.0)
                .px(layout::SPACE_MD)
                .py(layout::SPACE_SM)
                .child(
                    text(detail_trimmed.to_owned())
                        .font(t.code)
                        .color(t.text_muted)
                        .selectable(true)
                        .wrap_anywhere(),
                ),
        );
    }
    box_el
}

pub(super) fn render_ui_pending(t: &ThemeTokens, key: &str) -> El {
    row()
        .key(format!("{key}:ui-building"))
        .w_full()
        .items_center()
        .gap(layout::SPACE_SM)
        .padding(layout::SPACE_MD)
        .radius(layout::RADIUS_LG)
        .fill(t.fill_soft)
        .child(icon(&icons::SPARKLES, layout::ICON_SM).color(t.accent))
        .child(
            text("Preparing preview…")
                .font(t.ui_small)
                .color(t.text_muted),
        )
}

pub(super) fn render_ui_invalid(
    k: &Kit,
    t: &ThemeTokens,
    key: &str,
    err: &serde_json::Error,
    hooks: &MarkdownHooks,
) -> El {
    let detail = format!(
        "Invalid UI data at line {}, column {}.",
        err.line(),
        err.column()
    );
    ui_error_note(
        k,
        t,
        key,
        "Couldn’t display this preview.",
        &detail,
        &hooks.genui,
        hooks.is_copied.as_ref(),
        hooks.on_copy.as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};
    use serde_json::json;

    fn render(spec: Value, width: f32) -> Runtime<Value> {
        let mut rt = Runtime::new(
            spec,
            |spec, _: &mut Cx<Value>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                let charts = Charts::default();
                col().w_full().child(render_ui_spec(
                    &k,
                    &t,
                    spec,
                    "demo",
                    None,
                    None,
                    None,
                    &charts,
                    &|md, _| text(md.to_owned()).font(t.body).wrap_anywhere(),
                ))
            },
            (width, 1240.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt
    }

    #[test]
    fn stats_show_numeric_zero_and_fractional_values_and_reflow_without_clipping() {
        let spec = json!({"type":"stats","items":[
            {"label":"Retry count", "value":0},
            {"label":"Average", "value":2.75, "hint":"milliseconds"},
            {"label":"Long uninterrupted value", "value":"abcdefghijklmnopqrstuvwxyz0123456789"},
            null,
        ]});
        for width in [220.0, 300.0, 768.0] {
            let rt = render(spec.clone(), width);
            let all = rt.elements();
            for value in ["0", "2.75", "abcdefghijklmnopqrstuvwxyz0123456789"] {
                let entry = all
                    .iter()
                    .find(|el| el.text.as_deref() == Some(value))
                    .unwrap();
                let [x, _, w, h] = entry.rect;
                assert!(
                    x >= 0.0 && x + w <= width + 0.5 && h >= 20.0,
                    "{width} {value} {:?}",
                    entry.rect
                );
            }
            assert!(rt.find("demo:metric:3").is_none());
            let a = rt.presented("demo:metric:0").unwrap().0;
            let b = rt.presented("demo:metric:1").unwrap().0;
            assert_eq!(a[1] == b[1], width >= 300.0);
        }
    }

    #[test]
    fn gallery_wraps_at_the_available_width_and_preserves_captions_on_failure() {
        let spec = json!({"type":"gallery","images":[
            {"src":"data:image/png;base64,bad-payload", "caption":"One"},
            {"caption":"Two"}, {"caption":"Three"}
        ]});
        for width in [212.0, 310.0, 768.0] {
            let rt = render(spec.clone(), width);
            let cells =
                [0, 1, 2].map(|idx| rt.presented(&format!("demo:gallery:{idx}")).unwrap().0);
            assert_eq!(cells[0][1] == cells[2][1], width >= 768.0, "{cells:?}");
            for [x, _, w, h] in cells {
                assert!(
                    x >= 0.0 && x + w <= width + 0.5 && h > 38.0,
                    "{width}: {cells:?}"
                );
            }
            let all = rt.elements();
            assert!(all.iter().any(|e| e.text.as_deref() == Some("Three")));
            assert!(
                !all.iter()
                    .any(|e| e.text.as_deref().is_some_and(|s| s.contains("bad-payload")))
            );
        }
    }

    #[test]
    fn invalid_or_empty_elements_are_visible_without_echoing_the_payload() {
        for spec in [
            json!({"type":"data:image/private"}),
            json!({"type":"stats","items":[{}]}),
            json!({"type":"callout"}),
            json!({"type":"card"}),
        ] {
            let rt = render(spec, 280.0);
            assert!(rt.find("demo:ui-note").is_some());
            assert!(
                rt.elements()
                    .iter()
                    .all(|e| e.text.as_deref().is_none_or(|v| !v.contains("data:image")))
            );
        }
    }

    fn kinds(segments: &[UiSegment]) -> Vec<String> {
        segments
            .iter()
            .map(|seg| match seg {
                UiSegment::Markdown(md) => format!("md:{}", md.len()),
                UiSegment::Block { complete, .. } => format!("ui:{complete}"),
            })
            .collect()
    }

    #[test]
    fn plain_markdown_stays_single_segment() {
        let segs = split_ui_blocks("hello **world**\n\n```rust\nfn x() {}\n```\n", false);
        assert_eq!(segs.len(), 1);
        assert!(matches!(&segs[0], UiSegment::Markdown(md) if md.contains("fn x")));
    }

    #[test]
    fn complete_ui_block_is_extracted_between_markdown() {
        let src = "before\n\n```ui\n{\"type\":\"stats\",\"items\":[]}\n```\n\nafter\n";
        let segs = split_ui_blocks(src, false);
        assert_eq!(
            kinds(&segs)
                .iter()
                .filter(|k| k.starts_with("ui:true"))
                .count(),
            1
        );
        let ui = segs
            .iter()
            .find_map(|seg| match seg {
                UiSegment::Block { body, complete } if *complete => Some(*body),
                _ => None,
            })
            .expect("ui block");
        assert!(ui.contains("\"type\""));
        assert!(
            !ui.contains("```"),
            "fence lines must not leak into the body"
        );
        let md_count = segs
            .iter()
            .filter(|seg| matches!(seg, UiSegment::Markdown(_)))
            .count();
        assert_eq!(md_count, 2);
    }

    #[test]
    fn streaming_unclosed_ui_block_is_incomplete() {
        let src = "intro\n\n```ui\n{\"type\":\"gal";
        let segs = split_ui_blocks(src, true);
        assert!(segs.iter().any(|seg| matches!(
            seg,
            UiSegment::Block {
                complete: false,
                ..
            }
        )));
    }

    #[test]
    fn settled_unclosed_ui_block_falls_back_to_markdown() {
        let src = "intro\n\n```ui\n{\"type\":\"gal";
        let segs = split_ui_blocks(src, false);
        assert!(
            !segs
                .iter()
                .any(|seg| matches!(seg, UiSegment::Block { .. }))
        );
        assert!(segs.iter().all(|seg| matches!(seg, UiSegment::Markdown(_))));
    }

    #[test]
    fn ui_fence_inside_another_code_fence_is_not_extracted() {
        let src = "```markdown\n```ui\n{\"type\":\"x\"}\n```\n```\n";
        let segs = split_ui_blocks(src, false);
        assert!(
            !segs
                .iter()
                .any(|seg| matches!(seg, UiSegment::Block { .. }))
        );
    }

    #[test]
    fn tilde_ui_fence_is_extracted() {
        let src = "~~~ui\n{\"type\":\"stats\",\"items\":[]}\n~~~\n";
        let segs = split_ui_blocks(src, false);
        assert!(
            segs.iter()
                .any(|seg| matches!(seg, UiSegment::Block { complete: true, .. }))
        );
    }

    #[test]
    fn json_containing_fence_like_text_stays_inside_block() {
        let src =
            "```ui\n{\"type\":\"card\",\"title\":\"a b\",\"body\":\"no fence here\"}\n```\ntail\n";
        let segs = split_ui_blocks(src, false);
        let ui = segs
            .iter()
            .find_map(|seg| match seg {
                UiSegment::Block { body, complete } if *complete => Some(*body),
                _ => None,
            })
            .expect("ui block");
        let parsed: serde_json::Value = serde_json::from_str(ui.trim()).expect("valid json");
        assert_eq!(parsed["type"], "card");
    }

    #[test]
    fn ui_fences_preserve_message_slices_and_original_line_endings() {
        for nl in ["\r\n", "\r", "\n"] {
            let intro = format!("確認 🔎{nl}");
            let body = format!("{{\"title\":\"café\"}}{nl}");
            let src = format!("{intro}  ~~~~ ui summary{nl}{body}~~~~~{nl}Résumé");
            let segs = split_ui_blocks(&src, true);
            assert_eq!(
                segs,
                [
                    UiSegment::Markdown(&intro),
                    UiSegment::Block {
                        body: &body,
                        complete: true
                    },
                    UiSegment::Markdown("Résumé"),
                ]
            );
            let open = format!("{intro}  ~~~~ ui summary{nl}{body}");
            assert_eq!(split_ui_blocks(&open, false), [UiSegment::Markdown(&open)]);
            assert_eq!(
                split_ui_blocks(&open, true),
                [
                    UiSegment::Markdown(&intro),
                    UiSegment::Block {
                        body: &body,
                        complete: false
                    },
                ]
            );
        }
    }

    #[test]
    fn indented_ui_examples_remain_code() {
        for indent in ["    ", "\t"] {
            let example = format!("{indent}~~~ui\n{indent}{{}}\n{indent}~~~");
            assert_eq!(
                split_ui_blocks(&example, true),
                [UiSegment::Markdown(&example)]
            );
        }
    }

    #[test]
    fn multiple_ui_blocks_keep_order() {
        let src = "```ui\n{\"type\":\"stats\",\"items\":[]}\n```\nmid\n```ui\n{\"type\":\"card\",\"title\":\"t\",\"body\":\"b\"}\n```\n";
        let segs = split_ui_blocks(src, false);
        let ui_count = segs
            .iter()
            .filter(|seg| matches!(seg, UiSegment::Block { complete: true, .. }))
            .count();
        assert_eq!(ui_count, 2);
    }

    fn render_block(
        body: &str,
        complete: bool,
        hooks: MarkdownHooks,
    ) -> Runtime<(String, bool, MarkdownHooks)> {
        let mut rt = Runtime::new(
            (body.to_owned(), complete, hooks),
            |(body, complete, hooks), _: &mut Cx<(String, bool, MarkdownHooks)>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                col().w_full().child(render_ui_block(
                    &k,
                    &t,
                    body,
                    *complete,
                    "blk",
                    hooks,
                    None,
                    None,
                    None,
                    &|md, _| text(md.to_owned()).font(t.body).wrap_anywhere(),
                ))
            },
            (720.0, 900.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        rt
    }

    fn texts<S: 'static>(rt: &Runtime<S>) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.text)
            .collect()
    }

    #[test]
    fn partial_json_streams_progressively_and_stays_pending_until_populated() {
        for partial in [
            "",
            "   ",
            "{",
            "{\"ty",
            "{\"type\":\"card\"",
            "{\"type\":\"card\",\"title\":\"\"",
        ] {
            let rt = render_block(partial, false, MarkdownHooks::default());
            assert!(
                rt.find("blk:ui-building").is_some(),
                "expected pending for {partial:?}, got {:?}",
                texts(&rt)
            );
        }

        let card_partial = render_block(
            "{\"type\":\"card\",\"title\":\"Quarterly plan\",\"body\":\"Shipped",
            false,
            MarkdownHooks::default(),
        );
        let card_texts = texts(&card_partial);
        assert!(
            card_texts.iter().any(|t| t == "Quarterly plan"),
            "{card_texts:?}"
        );
        assert!(card_partial.find("blk:ui-building").is_none());

        let stats_partial = render_block(
            "{\"type\":\"stats\",\"items\":[{\"label\":\"Latency\",\"value\":\"182 ms\"},{\"label\":",
            false,
            MarkdownHooks::default(),
        );
        let stat_texts = texts(&stats_partial);
        assert!(stat_texts.iter().any(|t| t == "182 ms"), "{stat_texts:?}");
    }

    #[test]
    fn json_chart_spec_renders_and_rejects_invalid_payloads() {
        let valid = json!({
            "type": "chart",
            "title": "Daily builds",
            "kind": "bar",
            "labels": ["Mon", "Tue"],
            "series": [{"name": "CI", "values": [12, 18]}],
        });
        let rt = render(valid, 640.0);
        assert!(rt.find("demo:ui-chart").is_some());
        assert!(rt.find("demo:ui-note").is_none());

        let invalid = json!({
            "type": "chart",
            "title": "Broken",
            "labels": ["Mon"],
            "series": [{"name": "CI", "values": [1, 2]}],
        });
        let bad = render(invalid, 640.0);
        assert!(bad.find("demo:ui-note").is_some());
    }

    fn wait_for_text(rt: &mut Runtime<crate::state::AppState>, needle: &str) {
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
            if texts(rt).iter().any(|t| t.contains(needle)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for {needle:?}; saw {:?}", texts(rt));
    }

    fn wait_for_label(rt: &mut Runtime<crate::state::AppState>, prefix: &str) -> [f32; 4] {
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
            if let Some(el) = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.label.as_deref().is_some_and(|l| l.starts_with(prefix)))
            {
                return el.rect;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("timed out waiting for label {prefix:?}");
    }

    fn click_rect(rt: &mut Runtime<crate::state::AppState>, [x, y, w, h]: [f32; 4]) {
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        rt.pointer_move(cx, cy);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn reactive_jsx_streams_preserves_state_across_deltas_and_theme_and_idles_cleanly() {
        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.desktop_settings.theme = crate::theme::ThemePreference::Light;
        s.system_dark_override = Some(false);

        let partial_src = concat!(
            "```ui\n",
            "const [a, setA] = useState(false)\n",
            "<Stack gap=\"sm\">\n",
            "  <Checkbox label=\"Run smoke test\" checked={a} onChange={setA} />\n",
            "  <Text>{a ? \"Smoke: DONE\" : \"Smoke: TODO\"}</Text>\n",
        );
        let set_msg = |state: &mut crate::state::AppState, content: &str, streaming: bool| {
            state
                .thread_runtime_by_id
                .get_mut("release-check")
                .unwrap()
                .replace_feed(vec![crate::state::FeedItem::Message {
                    id: "m1".into(),
                    role: crate::state::FeedMessageRole::Assistant,
                    content: content.to_owned(),
                    client_message_id: None,
                    attachments: Vec::new(),
                    references: Vec::new(),
                    citations: Vec::new(),
                    streaming,
                    timestamp_ms: 1,
                }]);
        };
        set_msg(&mut s, partial_src, true);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 1400.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);
        rt.on_key = Some(crate::handle_key);

        wait_for_text(&mut rt, "Smoke: TODO");
        let cb_rect = wait_for_label(&mut rt, "Run smoke test");
        click_rect(&mut rt, cb_rect);
        wait_for_text(&mut rt, "Smoke: DONE");

        let settled_src = concat!(
            "```ui\n",
            "const [a, setA] = useState(false)\n",
            "<Stack gap=\"sm\">\n",
            "  <Checkbox label=\"Run smoke test\" checked={a} onChange={setA} />\n",
            "  <Text>{a ? \"Smoke: DONE\" : \"Smoke: TODO\"}</Text>\n",
            "</Stack>\n",
            "const [count, setCount] = useState(2)\n",
            "const [pct, setPct] = useState(40)\n",
            "<Stack gap=\"sm\">\n",
            "  <Stepper label=\"Batches\" value={count} min={1} max={10} onChange={setCount} />\n",
            "  <Slider label=\"Share\" value={pct} min={0} max={100} onChange={setPct} />\n",
            "  <Text>{`Batch total: ${count * 10}`}</Text>\n",
            "  <Tabs defaultValue=\"one\">\n",
            "    <Tab label=\"One\" value=\"one\"><Text>Tab body one</Text></Tab>\n",
            "    <Tab label=\"Two\" value=\"two\"><Text>Tab body two</Text></Tab>\n",
            "  </Tabs>\n",
            "  <Disclosure title=\"More notes\"><Text>Hidden detail</Text></Disclosure>\n",
            "  <Chart title=\"Trend\" kind=\"bar\" labels={[\"A\",\"B\"]} series={[{\"name\":\"S\",\"values\":[1,2]}]} />\n",
            "  <svg viewBox=\"0 0 120 40\" width={120} height={40} alt=\"Mode swatch\"><rect x=\"0\" y=\"0\" width=\"120\" height=\"40\" fill={theme.accent} /></svg>\n",
            "</Stack>\n",
            "```\n",
        );
        set_msg(&mut rt.state, settled_src, false);
        rt.invalidate();

        wait_for_text(&mut rt, "Batch total: 20");
        wait_for_text(&mut rt, "Tab body one");
        wait_for_label(&mut rt, "Mode swatch");
        wait_for_label(&mut rt, "Trend, B");
        assert!(texts(&rt).iter().any(|t| t.contains("Smoke: DONE")));

        let inc_rect = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.text.as_deref() == Some("+"))
            .expect("stepper plus button")
            .rect;
        click_rect(&mut rt, inc_rect);
        wait_for_text(&mut rt, "Batch total: 30");

        let tab_two = wait_for_label(&mut rt, "Two");
        click_rect(&mut rt, tab_two);
        wait_for_text(&mut rt, "Tab body two");

        let disc = wait_for_label(&mut rt, "More notes");
        click_rect(&mut rt, disc);
        wait_for_text(&mut rt, "Hidden detail");

        rt.state.desktop_settings.theme = crate::theme::ThemePreference::Dark;
        rt.state.system_dark_override = Some(true);
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        wait_for_text(&mut rt, "Batch total: 30");
        assert!(texts(&rt).iter().any(|t| t.contains("Smoke: DONE")));
        assert!(texts(&rt).iter().any(|t| t.contains("Tab body two")));
        assert!(texts(&rt).iter().any(|t| t.contains("Hidden detail")));

        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        let rev_before = rt.state.chat_ui.genui.revision;
        let mut tx = rune::Tx::default();
        for i in 0..5 {
            assert!(
                !crate::poll_app(&mut rt.state, 10.0 + i as f64 * 0.016, &mut tx),
                "expected zero idle commits after GenUI settled"
            );
        }
        assert_eq!(rt.state.chat_ui.genui.revision, rev_before);
    }

    #[test]
    fn reactive_jsx_recovers_after_mid_string_use_state_and_renders_styled_svg() {
        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.desktop_settings.theme = crate::theme::ThemePreference::Light;
        s.system_dark_override = Some(false);

        let set_msg = |state: &mut crate::state::AppState, content: &str, streaming: bool| {
            state
                .thread_runtime_by_id
                .get_mut("release-check")
                .unwrap()
                .replace_feed(vec![crate::state::FeedItem::Message {
                    id: "m1".into(),
                    role: crate::state::FeedMessageRole::Assistant,
                    content: content.to_owned(),
                    client_message_id: None,
                    attachments: Vec::new(),
                    references: Vec::new(),
                    citations: Vec::new(),
                    streaming,
                    timestamp_ms: 1,
                }]);
        };
        let partial = concat!(
            "```ui\n",
            "const tiers = { '20-Core Laptop': { badge: 'Sweet Spot' } }\n",
            "const [tier, setTier] = useState('20-Core Laptop",
        );
        set_msg(&mut s, partial, true);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 900.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);
        for _ in 0..20 {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        let settled = concat!(
            "```ui\n",
            "const tiers = { '20-Core Laptop': { badge: 'Sweet Spot' } }\n",
            "const [tier, setTier] = useState('20-Core Laptop')\n",
            "const t = tiers[tier]\n",
            "<Card title=\"Silicon\" badge={t.badge}>\n",
            "  <svg viewBox=\"0 0 200 80\" width={200} height={80} alt=\"Arch diagram\" style={{ width: '100%', height: 'auto', display: 'block' }}>\n",
            "    <rect x=\"0\" y=\"0\" width=\"200\" height=\"80\" fill={theme.surface} />\n",
            "  </svg>\n",
            "</Card>\n",
            "```\n",
        );
        set_msg(&mut rt.state, settled, false);
        rt.invalidate();

        wait_for_text(&mut rt, "Sweet Spot");
        wait_for_label(&mut rt, "Arch diagram");
    }

    #[test]
    fn reactive_jsx_renders_flow_mermaid_and_interactive_layout_diagrams_and_idles() {
        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.desktop_settings.theme = crate::theme::ThemePreference::Light;
        s.system_dark_override = Some(false);

        let src = concat!(
            "```ui\n",
            "const [focus, setFocus] = useState('cpu')\n",
            "<Stack gap=\"md\">\n",
            "  <Well title=\"N1X PACKAGE\" dashed>\n",
            "    <Row wrap={false} gap=\"sm\" align=\"stretch\">\n",
            "      <Well title=\"Grace CPU\" surface=\"panel\" grow border active={focus === 'cpu'} dimmed={focus !== 'cpu'} onClick={() => setFocus('cpu')}>\n",
            "        <Text size=\"sm\">20-core Arm</Text>\n",
            "      </Well>\n",
            "      <Connector direction=\"both\" label=\"NVLink-C2C\" tone=\"accent\" />\n",
            "      <Well title=\"Blackwell GPU\" surface=\"panel\" grow border active={focus === 'gpu'} dimmed={focus !== 'gpu'} onClick={() => setFocus('gpu')}>\n",
            "        <Text size=\"sm\">6,144 CUDA cores</Text>\n",
            "      </Well>\n",
            "    </Row>\n",
            "    <Connector direction=\"down\" dashed label=\"300 GB/s\" />\n",
            "    <Text size=\"sm\">{`Selected: ${focus}`}</Text>\n",
            "  </Well>\n",
            "  <Flow\n",
            "    direction=\"LR\"\n",
            "    caption=\"Flow view\"\n",
            "    groups={[{ id: 'pkg', label: 'Package (3 nm)' }]}\n",
            "    nodes={[\n",
            "      { id: 'cpu', group: 'pkg', title: 'Grace (20c)', tone: 'accent', active: focus === 'cpu' },\n",
            "      { id: 'mem', title: 'Unified RAM', shape: 'cylinder', dimmed: focus === 'cpu' },\n",
            "    ]}\n",
            "    edges={[{ from: 'cpu', to: 'mem', label: 'LPDDR5X', bidirectional: true }]}\n",
            "  />\n",
            "  <Mermaid alt=\"Block view\" code={`block-beta\\n  columns 2\\n  a[\"NPU\"] b[\"Media\"]`} />\n",
            "  <Mermaid code=\"kanban\\n  unsupported\" />\n",
            "</Stack>\n",
            "```\n",
        );
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m1".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: src.to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 1400.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);

        wait_for_text(&mut rt, "Selected: cpu");
        wait_for_text(&mut rt, "NVLink-C2C");
        wait_for_text(&mut rt, "300 GB/s");
        wait_for_text(&mut rt, "Flow view");
        wait_for_text(&mut rt, "Grace (20c)");
        wait_for_text(&mut rt, "Unified RAM");
        wait_for_text(&mut rt, "Couldn’t render this diagram.");
        wait_for_label(&mut rt, "Block view");

        let gpu_rect = wait_for_label(&mut rt, "Blackwell GPU");
        click_rect(&mut rt, gpu_rect);
        wait_for_text(&mut rt, "Selected: gpu");

        for _ in 0..8 {
            rt.frame(1.0 / 60.0);
        }
        let rev_before = rt.state.chat_ui.genui.revision;
        let mut tx = rune::Tx::default();
        for i in 0..5 {
            assert!(
                !crate::poll_app(&mut rt.state, 10.0 + i as f64 * 0.016, &mut tx),
                "expected zero idle commits after non-SVG diagrams settled"
            );
        }
        assert_eq!(rt.state.chat_ui.genui.revision, rev_before);
    }

    #[test]
    fn image_cell_hugs_fitted_image_without_pillarbox_backdrop_or_side_hit_target() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("chip.png");
        rune::render::write_png(&file, 200, 200, &vec![24; 200 * 200 * 4]).unwrap();

        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.workspaces[0].path = dir.path().to_string_lossy().into_owned();
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m-img".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: "```ui\n<Image src=\"chip.png\" alt=\"Die\" caption=\"Superchip\" maxHeight={200} />\n```\n".into(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 900.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);

        let img_rect = wait_for_label(&mut rt, "Die");
        let btn_rect = wait_for_label(&mut rt, "Enlarge Die");
        assert!(
            (img_rect[2] - 200.0).abs() <= 1.0 && (img_rect[3] - 200.0).abs() <= 1.0,
            "unexpected image rect: {img_rect:?}"
        );
        assert!(
            (btn_rect[0] - img_rect[0]).abs() <= 1.0
                && (btn_rect[2] - img_rect[2]).abs() <= 1.0
                && (btn_rect[3] - img_rect[3]).abs() <= 1.0,
            "expandable hit target must hug the image: btn={btn_rect:?} img={img_rect:?}"
        );
        // No full-width filled pillarbox container matching the image band height.
        let has_pillarbox = rt.elements().into_iter().any(|e| {
            !e.exiting
                && (e.rect[1] - img_rect[1]).abs() <= 2.0
                && (e.rect[3] - img_rect[3]).abs() <= 2.0
                && e.rect[2] > img_rect[2] + 40.0
                && e.effective_fill.is_some_and(|c| c.a > 0.01)
        });
        assert!(!has_pillarbox, "unexpected pillarbox backdrop behind image");

        // Hovering and clicking empty margin to the left of the image must not show ZoomIn or open preview.
        let margin_x = img_rect[0] - 60.0;
        let mid_y = img_rect[1] + img_rect[3] * 0.5;
        rt.pointer_move(margin_x, mid_y);
        rt.frame(1.0 / 60.0);
        assert_ne!(rt.cursor(), rune::Cursor::ZoomIn);
        click_rect(&mut rt, [margin_x - 2.0, mid_y - 2.0, 4.0, 4.0]);
        assert!(!rt.state.chat_ui.image_viewer.is_open());

        // Clicking inside the image itself shows ZoomIn and opens the preview.
        let mid_x = img_rect[0] + img_rect[2] * 0.5;
        rt.pointer_move(mid_x, mid_y);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.cursor(), rune::Cursor::ZoomIn);
        click_rect(&mut rt, img_rect);
        assert!(rt.state.chat_ui.image_viewer.is_open());
    }

    #[test]
    fn genui_polish_primitives_and_error_details_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let a_path = dir.path().join("a.png");
        let b_path = dir.path().join("b.png");
        rune::render::write_png(&a_path, 300, 150, &vec![40; 300 * 150 * 4]).unwrap();
        rune::render::write_png(&b_path, 150, 300, &vec![90; 150 * 300 * 4]).unwrap();

        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.desktop_settings.theme = crate::theme::ThemePreference::Light;
        s.system_dark_override = Some(false);
        s.workspaces[0].path = dir.path().to_string_lossy().into_owned();
        let src = concat!(
            "```ui\n",
            "const [pickedRow, setPickedRow] = useState('none')\n",
            "const [env, setEnv] = useState('dev')\n",
            "const [tags, setTags] = useState(['fast'])\n",
            "const snippet = \"```md\\nhello\\n```\"\n",
            "<Stack gap=\"md\">\n",
            "  <Segmented label=\"Mode\" options={['One', 'Two']} value=\"One\" />\n",
            "  <Tabs defaultValue=\"t1\">\n",
            "    <Tab label=\"First\" value=\"t1\"><Image src=\"a.png\" alt=\"HiddenAltOnly\" fit=\"cover\" height={120} /></Tab>\n",
            "    <Tab label=\"Second\" value=\"t2\"><Image src=\"b.png\" alt=\"SecondImg\" caption=\"VisibleCap\" /></Tab>\n",
            "  </Tabs>\n",
            "  <Grid cols={2} minColWidth={120}>\n",
            "    <Text>G0</Text><Text>G1</Text><Text>G2</Text><Text>G3</Text>\n",
            "  </Grid>\n",
            "  <Text>Hello <strong>bold</strong> <em>ital</em> <code>fn()</code> <Text tone=\"danger\">err</Text></Text>\n",
            "  <KeyValue label=\"Endpoint\" value=\"https://example.com/very/long/path/that/should/wrap/cleanly/without/overflowing\" />\n",
            "  <Card title=\"Deploy\" badge=\"Ready\" badgeTone=\"success\">\n",
            "    <Stat label=\"Errors\" value=\"3\" tone=\"danger\" />\n",
            "    <Progress label=\"Mix\" segments={[{ value: 60, tone: 'success', label: 'Pass' }, { value: 40, tone: 'danger', label: 'Fail' }]} showValue />\n",
            "  </Card>\n",
            "  <Chart kind=\"horizontal\" labels={['API', 'DB']} series={[{ name: 'ms', values: [42, 18] }]} />\n",
            "  <Table sortable compact\n",
            "    columns={[{ key: 'name', label: 'Service' }, { key: 'ms', label: 'Latency', numeric: true }]}\n",
            "    rows={[\n",
            "      { name: 'Slow', ms: 90, onClick: (r) => setPickedRow('clicked:' + r.name) },\n",
            "      { name: 'Fast', ms: 10, onClick: (r) => setPickedRow('clicked:' + r.name) },\n",
            "    ]} />\n",
            "  <Text>{pickedRow}</Text>\n",
            "  <CodeBlock code={snippet} language=\"markdown\" title=\"fence.md\" />\n",
            "  <Select label=\"Target\" options={['dev', 'staging', 'prod']} value={env} onChange={setEnv} />\n",
            "  <Text>{'env:' + env}</Text>\n",
            "  <Chips label=\"Filters\" options={['fast', 'safe', 'tiny']} value={tags} onChange={setTags} />\n",
            "  <Text>{'tags:' + tags.join(',')}</Text>\n",
            "  <Row>\n",
            "    <Button copy=\"copied-value\">Copy token</Button>\n",
            "    <Button prompt=\"Explain latency spikes\">Follow up</Button>\n",
            "  </Row>\n",
            "  <Chart title=\"Bad\" labels={['OnlyOne']} series={[{ name: 'S', values: [1, 2] }]} />\n",
            "</Stack>\n",
            "```\n",
        );
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m-new".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: src.to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 2600.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);
        rt.on_key = Some(crate::handle_key);

        wait_for_text(&mut rt, "fence.md");
        let all_texts = texts(&rt);
        // Segmented shows explicit label; Tabs hides default "Tabs" label.
        assert!(all_texts.iter().any(|t| t == "Mode"), "{all_texts:?}");
        assert!(!all_texts.iter().any(|t| t == "Tabs"), "{all_texts:?}");
        // Image caption is explicit-only (alt must not render as visible caption text).
        assert!(!all_texts.iter().any(|t| t == "HiddenAltOnly"));
        // Cover image uses explicit height=120.
        let cover_rect = wait_for_label(&mut rt, "HiddenAltOnly");
        assert!((cover_rect[3] - 120.0).abs() <= 1.0, "{cover_rect:?}");
        // Grid cols={2} caps columns at 2: G0 and G1 on row 1, G2 on row 2.
        let rect_of = |rt: &Runtime<crate::state::AppState>, needle: &str| {
            rt.elements()
                .into_iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some(needle))
                .unwrap_or_else(|| panic!("missing {needle}"))
                .rect
        };
        let g0 = rect_of(&rt, "G0");
        let g1 = rect_of(&rt, "G1");
        let g2 = rect_of(&rt, "G2");
        assert!((g0[1] - g1[1]).abs() <= 1.0, "G0={g0:?} G1={g1:?}");
        assert!(g2[1] > g0[1] + 5.0, "G2 should wrap onto row 2: {g2:?}");
        // Inline formatted text retains combined content without splitting into separate elements.
        assert!(
            all_texts.iter().any(|t| t == "Hello bold ital fn() err"),
            "{all_texts:?}"
        );
        // Chart without title does not emit a literal "Chart" heading.
        assert!(
            !rt.elements()
                .iter()
                .any(|e| !e.exiting && e.role == "heading" && e.text.as_deref() == Some("Chart"))
        );
        // Long KeyValue value wraps within the transcript instead of overflowing the viewport.
        let kv_rect = rect_of(
            &rt,
            "https://example.com/very/long/path/that/should/wrap/cleanly/without/overflowing",
        );
        assert!(
            kv_rect[3] >= 28.0 && kv_rect[0] + kv_rect[2] <= 1160.0,
            "{kv_rect:?}"
        );
        // Multi-segment progress legend rendered.
        assert!(all_texts.iter().any(|t| t == "Pass"));
        assert!(all_texts.iter().any(|t| t == "Fail"));
        // CodeBlock preserves literal triple backticks without fence collision.
        assert!(all_texts.iter().any(|t| t.contains("```md")));

        // Table sort by Latency ascending puts Fast before Slow, and clicking Fast fires its row.onClick.
        let sort_rect = wait_for_label(&mut rt, "Latency — Sort ascending");
        click_rect(&mut rt, sort_rect);
        wait_for_label(&mut rt, "Latency — Sort descending");
        let fast_r = rect_of(&rt, "Fast");
        let slow_r = rect_of(&rt, "Slow");
        assert!(fast_r[1] < slow_r[1], "fast={fast_r:?} slow={slow_r:?}");
        click_rect(&mut rt, fast_r);
        wait_for_text(&mut rt, "clicked:Fast");

        // Select opens popover overlay and updates value.
        let sel_rect = wait_for_label(&mut rt, "Target");
        click_rect(&mut rt, sel_rect);
        let prod_rect = wait_for_label(&mut rt, "prod");
        click_rect(&mut rt, prod_rect);
        wait_for_text(&mut rt, "env:prod");

        // Chips toggles multi-select value.
        let safe_rect = wait_for_label(&mut rt, "safe");
        click_rect(&mut rt, safe_rect);
        wait_for_text(&mut rt, "tags:fast,safe");

        // Button prompt prefills the composer draft.
        let follow_rect = wait_for_label(&mut rt, "Follow up");
        click_rect(&mut rt, follow_rect);
        let draft_key = rt.state.composer_key();
        assert_eq!(
            rt.state.composer_drafts[&draft_key].text,
            "Explain latency spikes"
        );

        // Button copy records copy feedback and flips its label to "Copied".
        let copy_rect = wait_for_label(&mut rt, "Copy token");
        click_rect(&mut rt, copy_rect);
        wait_for_text(&mut rt, "Copied");

        // Error banner expands details on click.
        let details_rect = wait_for_label(&mut rt, "Details");
        click_rect(&mut rt, details_rect);
        wait_for_text(&mut rt, "one value per label");
    }

    fn chat_with_reply(src: &str) -> Runtime<crate::state::AppState> {
        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m-ui".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: format!("```ui\n{src}\n```\n"),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);
        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 900.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);
        rt.on_key = Some(crate::handle_key);
        rt
    }

    fn sent_messages(rt: &Runtime<crate::state::AppState>) -> Vec<String> {
        rt.state.thread_runtime_by_id["release-check"]
            .feed
            .iter()
            .filter_map(|item| match item {
                crate::state::FeedItem::Message {
                    role: crate::state::FeedMessageRole::User,
                    content,
                    ..
                } => Some(content.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_failing_handler_keeps_the_view_and_offers_a_fix() {
        let mut rt = chat_with_reply(concat!(
            "const [n, setN] = useState(0)\n",
            "<Stack>\n",
            "  <Text>{'count ' + n}</Text>\n",
            "  <Button onClick={() => setN(n + 1)}>Count up</Button>\n",
            "  <Button onClick={() => missing.call()}>Break</Button>\n",
            "</Stack>",
        ));
        let add = wait_for_label(&mut rt, "Count up");
        click_rect(&mut rt, add);
        wait_for_text(&mut rt, "count 1");
        let broken = wait_for_label(&mut rt, "Break");
        click_rect(&mut rt, broken);
        wait_for_text(&mut rt, "stopped working");
        // The view stays, still works, and a working click clears the notice.
        assert!(texts(&rt).iter().any(|t| t == "count 1"));
        let add = wait_for_label(&mut rt, "Count up");
        click_rect(&mut rt, add);
        wait_for_text(&mut rt, "count 2");
        assert!(!texts(&rt).iter().any(|t| t.contains("stopped working")));

        let broken = wait_for_label(&mut rt, "Break");
        click_rect(&mut rt, broken);
        let fix = wait_for_label(&mut rt, "Ask to fix");
        // Text already in the composer is kept, and nothing is sent around it.
        rt.state.composer_edit = rune::TextEdit::new("half a thought");
        click_rect(&mut rt, fix);
        let draft = rt.state.composer_edit.text.clone();
        assert!(
            draft.starts_with("half a thought\n\n") && draft.contains("missing"),
            "{draft}"
        );
        assert!(sent_messages(&rt).is_empty());
    }

    #[test]
    fn a_send_button_posts_its_answer_but_never_a_command_or_over_a_draft() {
        let src = concat!(
            "const [day, setDay] = useState('Mon')\n",
            "<Stack>\n",
            "  <Button onClick={() => setDay('Tue')}>Tuesday</Button>\n",
            "  <Text>{'day ' + day}</Text>\n",
            "  <Button prompt={`Book ${day}`} send>Book it</Button>\n",
            "  <Button prompt=\"/clear\" send>Tidy up</Button>\n",
            "</Stack>",
        );
        let mut rt = chat_with_reply(src);
        let tue = wait_for_label(&mut rt, "Tuesday");
        click_rect(&mut rt, tue);
        wait_for_text(&mut rt, "day Tue");

        let command = wait_for_label(&mut rt, "Tidy up");
        click_rect(&mut rt, command);
        assert!(sent_messages(&rt).is_empty());
        assert_eq!(rt.state.composer_edit.text, "/clear");

        rt.state.composer_edit = rune::TextEdit::new("");
        let book = wait_for_label(&mut rt, "Book it");
        click_rect(&mut rt, book);
        assert_eq!(sent_messages(&rt), ["Book Tue"]);
        assert_eq!(rt.state.composer_edit.text, "");
    }

    #[test]
    fn tabs_preload_and_retain_hidden_tab_images_when_live_cache_is_active() {
        let dir = tempfile::tempdir().unwrap();
        rune::render::write_png(&dir.path().join("a.png"), 40, 40, &vec![20; 40 * 40 * 4]).unwrap();
        rune::render::write_png(&dir.path().join("b.png"), 40, 40, &vec![80; 40 * 40 * 4]).unwrap();

        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.services.waker = Some(std::sync::Arc::new(|| {}));
        s.workspaces[0].path = dir.path().to_string_lossy().into_owned();
        let src = concat!(
            "```ui\n",
            "<Tabs defaultValue=\"t1\">\n",
            "  <Tab label=\"First\" value=\"t1\"><Image src=\"a.png\" alt=\"ImgA\" /></Tab>\n",
            "  <Tab label=\"Second\" value=\"t2\"><Image src=\"b.png\" alt=\"ImgB\" /></Tab>\n",
            "</Tabs>\n",
            "```\n",
        );
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m-tabs-img".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: src.to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);

        let mut rt = Runtime::new(s, crate::root_view, (900.0, 700.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);

        wait_for_label(&mut rt, "First");
        let root = dir.path().to_string_lossy().into_owned();
        let block_key = "msg:m-tabs-img:ui:0";
        let key_a = image_cache_key(Some(&root), "a.png");
        let key_b = image_cache_key(Some(&root), "b.png");
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
            if rt
                .state
                .chat_ui
                .genui
                .retained_image(block_key, &key_a)
                .is_some()
                && rt
                    .state
                    .chat_ui
                    .genui
                    .retained_image(block_key, &key_b)
                    .is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            rt.state
                .chat_ui
                .genui
                .retained_image(block_key, &key_a)
                .is_some(),
            "visible tab image should be retained"
        );
        assert!(
            rt.state
                .chat_ui
                .genui
                .retained_image(block_key, &key_b)
                .is_some(),
            "hidden tab image should be preloaded and retained"
        );
    }

    #[test]
    fn genui_extended_primitives_overlays_and_svg_zoom_work_end_to_end() {
        let mut s = crate::state::AppState::default();
        crate::scene_insights(&mut s);
        s.onboarding.completed = true;
        s.desktop_settings.reduce_motion = true;
        s.desktop_settings.theme = crate::theme::ThemePreference::Light;
        s.system_dark_override = Some(false);
        let src = concat!(
            "```ui\n",
            "const [plan, setPlan] = useState('pro')\n",
            "const [stars, setStars] = useState(2)\n",
            "const [step, setStep] = useState(0)\n",
            "const [date, setDate] = useState('2026-12-20')\n",
            "const [env, setEnv] = useState('dev')\n",
            "<Stack gap=\"md\">\n",
            "  <SectionHeader title=\"Overview\" description=\"Live metrics\" badge=\"v2\" />\n",
            "  <Row gap=\"sm\">\n",
            "    <StatusDot tone=\"success\" label=\"Healthy\" tooltip=\"All checks passing\" />\n",
            "    <Badge dot tone=\"info\">Streaming</Badge>\n",
            "    <Badge count>12</Badge>\n",
            "    <Icon name=\"sparkles\" />\n",
            "    <Kbd keys=\"cmd+k\" />\n",
            "    <Avatar name=\"Ada Lovelace\" tone=\"accent\" status=\"online\" />\n",
            "    <AvatarGroup items={['Ada Lovelace', 'Grace Hopper', 'Alan Turing']} max={2} />\n",
            "    <Spinner size={14} label=\"Syncing\" />\n",
            "  </Row>\n",
            "  <Skeleton lines={2} width={180} />\n",
            "  <Card title=\"Collapsible section\" icon=\"wrench\" collapsible defaultOpen={false}>\n",
            "    <Text>Inside collapsible body</Text>\n",
            "  </Card>\n",
            "  <Stat label=\"Throughput\" value=\"1.4k/s\" icon=\"signal\" tone=\"success\" sparkline={[10, 14, 12, 18, 22]} />\n",
            "  <Row gap=\"md\">\n",
            "    <Sparkline values={[2, 5, 3, 8, 6]} kind=\"bar\" width={120} height={32} label=\"Mini bars\" />\n",
            "    <Gauge value={75} label=\"Quota\" tone=\"accent\" />\n",
            "    <Donut segments={[{ value: 60, label: 'Compute', tone: 'accent' }, { value: 40, label: 'Storage', tone: 'info' }]} centerValue=\"$100\" centerLabel=\"Total\" />\n",
            "  </Row>\n",
            "  <Chart kind=\"stacked\" labels={['Q1', 'Q2']} series={[{ name: 'A', values: [10, 20] }, { name: 'B', values: [5, 15] }]} />\n",
            "  <Table searchable copyCsv pageSize={2} columns={['name']} rows={[{ name: 'Alpha' }, { name: 'Beta' }, { name: 'Gamma' }]} />\n",
            "  <CodeBlock code={`let x = 1;\\nlet y = 2;`} language=\"rust\" lineNumbers />\n",
            "  <Terminal command=\"cargo test\" output=\"ok 42 passed\" exitCode={0} />\n",
            "  <Timeline items={[{ title: 'Deploy', time: '10:00', status: 'done', description: 'Rolled out' }, { title: 'Verify', status: 'active' }]} />\n",
            "  <Steps items={['Draft', 'Review', 'Ship']} current={step} onChange={setStep} />\n",
            "  <Text>{'step:' + step}</Text>\n",
            "  <Accordion items={[{ id: 'a', title: 'First Q', content: 'Answer A', defaultOpen: true }, { id: 'b', title: 'Second Q', content: 'Answer B' }]} />\n",
            "  <Tree items={[{ id: 'src', label: 'src', children: [{ id: 'lib', label: 'lib.rs' }] }]} />\n",
            "  <RadioGroup label=\"Plan\" options={['free', 'pro']} value={plan} onChange={setPlan} />\n",
            "  <RangeSlider label=\"Budget\" min={0} max={500} defaultValue={[50, 250]} unit=\"USD\" />\n",
            "  <TextArea label=\"Notes\" placeholder=\"Write here\" rows={2} />\n",
            "  <Rating label=\"Score\" value={stars} onChange={setStars} showValue />\n",
            "  <Text>{'stars:' + stars}</Text>\n",
            "  <DatePicker label=\"Launch\" value={date} onChange={setDate} />\n",
            "  <Text>{'date:' + date}</Text>\n",
            "  <Select label=\"Cluster\" options={['dev', 'staging', 'prod']} value={env} onChange={setEnv} />\n",
            "  <Text>{'cluster:' + env}</Text>\n",
            "  <QrCode value=\"https://example.com\" size={96} caption=\"Scan me\" />\n",
            "  <EmptyState title=\"No alerts\" subtitle=\"All quiet\" icon=\"check-circle\" />\n",
            "  <Row gap=\"sm\">\n",
            "    <Link href=\"https://example.com/docs\">Read docs</Link>\n",
            "    <Button href=\"https://example.com/status\">Status</Button>\n",
            "  </Row>\n",
            "  <svg viewBox=\"0 0 120 60\" width={120} height={60} alt=\"Zoom diagram\"><rect x=\"0\" y=\"0\" width=\"120\" height=\"60\" fill={theme.accent} /></svg>\n",
            "</Stack>\n",
            "```\n",
        );
        s.thread_runtime_by_id
            .get_mut("release-check")
            .unwrap()
            .replace_feed(vec![crate::state::FeedItem::Message {
                id: "m-ext".into(),
                role: crate::state::FeedMessageRole::Assistant,
                content: src.to_owned(),
                client_message_id: None,
                attachments: Vec::new(),
                references: Vec::new(),
                citations: Vec::new(),
                streaming: false,
                timestamp_ms: 1,
            }]);

        let mut rt = Runtime::new(s, crate::root_view, (1160.0, 4200.0), Env::new(false, 1.0));
        rt.poll = Some(crate::poll_app);
        rt.on_key = Some(crate::handle_key);

        wait_for_text(&mut rt, "Scan me");
        let all = texts(&rt);
        assert!(all.iter().any(|t| t == "AL"));
        assert!(all.iter().any(|t| t == "+1"));
        assert!(all.iter().any(|t| t == "$100"));
        assert!(all.iter().any(|t| t == "Compute"));
        assert!(all.iter().any(|t| t == "exit 0"));
        assert!(all.iter().any(|t| t == "cargo test"));
        assert!(all.iter().any(|t| t == "Answer A"));
        assert!(!all.iter().any(|t| t == "Answer B"));
        assert!(!all.iter().any(|t| t == "Inside collapsible body"));
        assert!(!all.iter().any(|t| t == "lib.rs"));
        assert!(all.iter().any(|t| t == "1–2 of 3"));
        assert!(all.iter().any(|t| t == "Alpha"));
        assert!(!all.iter().any(|t| t == "Gamma"));

        // Table pagination advances to page 2 showing Gamma.
        let next_page = wait_for_label(&mut rt, "Next");
        click_rect(&mut rt, next_page);
        wait_for_text(&mut rt, "Gamma");

        // Table Copy CSV triggers copy feedback.
        let csv_btn = wait_for_label(&mut rt, "Copy CSV");
        click_rect(&mut rt, csv_btn);
        wait_for_text(&mut rt, "Copied");

        // Collapsible Card opens when clicking header.
        let card_toggle = wait_for_label(&mut rt, "Collapsible section");
        click_rect(&mut rt, card_toggle);
        wait_for_text(&mut rt, "Inside collapsible body");

        // Accordion switches exclusively from First Q to Second Q.
        let acc_b = wait_for_label(&mut rt, "Second Q");
        click_rect(&mut rt, acc_b);
        wait_for_text(&mut rt, "Answer B");
        assert!(!texts(&rt).iter().any(|t| t == "Answer A"));

        // Tree expands folder to reveal lib.rs.
        let tree_root = wait_for_label(&mut rt, "src");
        click_rect(&mut rt, tree_root);
        wait_for_text(&mut rt, "lib.rs");

        // Steps switches to step 2 (index 1).
        let step_2 = wait_for_label(&mut rt, "Step 2: Review");
        click_rect(&mut rt, step_2);
        wait_for_text(&mut rt, "step:1");

        // Rating updates to 4 stars.
        let star_4 = wait_for_label(&mut rt, "4 of 5 stars");
        click_rect(&mut rt, star_4);
        wait_for_text(&mut rt, "stars:4");

        // DatePicker opens popover and picks 2026-12-25.
        let date_btn = wait_for_label(&mut rt, "Launch");
        click_rect(&mut rt, date_btn);
        let day_25 = wait_for_label(&mut rt, "2026-12-25");
        click_rect(&mut rt, day_25);
        wait_for_text(&mut rt, "date:2026-12-25");

        // Select keyboard navigation: open Cluster, press Down twice (dev -> staging -> prod), Enter.
        let sel_btn = wait_for_label(&mut rt, "Cluster");
        click_rect(&mut rt, sel_btn);
        rt.key(rune::KeyEvent::from(rune::Key::Down));
        rt.frame(1.0 / 60.0);
        rt.key(rune::KeyEvent::from(rune::Key::Down));
        rt.frame(1.0 / 60.0);
        rt.key(rune::KeyEvent::from(rune::Key::Enter));
        wait_for_text(&mut rt, "cluster:prod");

        // Inline SVG opens in zoom/pan lightbox when clicked, and closes on Escape.
        let svg_btn = wait_for_label(&mut rt, "Enlarge Zoom diagram");
        click_rect(&mut rt, svg_btn);
        assert!(rt.state.chat_ui.image_viewer.is_open());
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.chat_ui.image_viewer.is_open());

        // CodeBlock with lineNumbers renders the 2-line gutter.
        assert!(texts(&rt).iter().any(|t| t == "1\n2"));

        // External Link opens the external URL confirmation flow instead of navigating directly.
        let link_btn = wait_for_label(&mut rt, "Read docs");
        click_rect(&mut rt, link_btn);
        assert_eq!(
            rt.state.pending_external_url.as_deref(),
            Some("https://example.com/docs")
        );
    }
}
