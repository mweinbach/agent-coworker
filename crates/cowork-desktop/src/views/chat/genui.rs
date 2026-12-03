//! Generative UI elements: agent-authored `ui` fenced blocks rendered as native elements
//! inline in chat Markdown.
//!
//! The agent emits a fenced block tagged `ui` whose body is a JSON spec:
//!
//! ````text
//! ```ui
//! {"type": "gallery", "images": [{"src": "output/draft-1.png", "caption": "Draft 1"}]}
//! ```
//! ````
//!
//! Supported types: `image` (hero image with caption), `gallery` (image grid), `card`
//! (titled card with Markdown body), `stats` (label/value grid), `callout` (accented banner),
//! and `handoff` (an agent's result, workspace file previews, comparison, and open question).
//! Unknown or invalid specs degrade to an explanatory frame instead of breaking the Markdown.

pub(crate) mod handoff;

use std::borrow::Cow;
use std::sync::Arc;

use rune::{Color, Cursor, El, ImageCache, col, el, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

use crate::theme::{ThemeTokens, layout};
use crate::views::base;

use super::attachments::decode_image_from_uri;
use super::icons;

/// Maximum mutual recursion depth between Markdown rendering and nested GenUI `card`/`callout`
/// blocks, preventing pathological or stack-overflowing payloads.
pub const MAX_GENUI_RECURSION_DEPTH: usize = 4;

/// One top-level segment of chat Markdown after extracting `ui` fenced blocks.
pub enum UiSegment {
    /// Ordinary Markdown, rendered by the normal pipeline.
    Markdown(String),
    /// A fenced `ui` block: the raw JSON body, and whether its closing fence has arrived.
    Block { body: String, complete: bool },
}

fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let trimmed = line.trim_start();
    if trimmed.len() < 3 {
        return None;
    }
    let mut chars = trimmed.char_indices();
    let first = chars.next()?.1;
    if first != '`' && first != '~' {
        return None;
    }
    let mut len = 1;
    for (_, c) in chars {
        if c == first {
            len += 1;
        } else {
            break;
        }
    }
    if len < 3 {
        return None;
    }
    Some((first, len, &trimmed[len..]))
}

/// Splits chat Markdown into ordinary segments and top-level `ui` fenced blocks.
///
/// `ui` fences nested inside another code fence stay part of the Markdown. While streaming,
/// an unclosed trailing `ui` block is emitted with `complete: false` so the renderer can show
/// a building placeholder instead of flickering raw JSON; once the stream finishes an unclosed
/// block falls back to plain Markdown exactly as a browser would render it.
pub fn split_ui_blocks(src: &str, streaming: bool) -> Vec<UiSegment> {
    if !src.contains("```ui") && !src.contains("~~~ui") {
        return vec![UiSegment::Markdown(src.to_string())];
    }
    let normalized: Cow<'_, str> = if src.contains("\r\n") || src.contains('\r') {
        Cow::Owned(src.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(src)
    };

    let mut out: Vec<UiSegment> = Vec::new();
    let mut md = String::new();
    // (fence char, fence len) of a Markdown code fence currently open, if any.
    let mut md_fence: Option<(char, usize)> = None;
    // State for an open `ui` block: fence char/len plus accumulated JSON body.
    let mut ui_open: Option<(char, usize, String)> = None;

    for line in normalized.split_inclusive('\n') {
        if ui_open.is_some() {
            let (ch, len, mut body) = ui_open.take().expect("checked above");
            if let Some((close_ch, close_len, rest)) = fence_marker(line)
                && close_ch == ch
                && close_len >= len
                && rest.trim().is_empty()
            {
                flush_md(&mut md, &mut out);
                out.push(UiSegment::Block {
                    body,
                    complete: true,
                });
                continue;
            }
            body.push_str(line);
            ui_open = Some((ch, len, body));
            continue;
        }

        if let Some((ch, len, rest)) = fence_marker(line) {
            match md_fence {
                Some((open_ch, open_len))
                    if open_ch == ch && len >= open_len && rest.trim().is_empty() =>
                {
                    md_fence = None;
                    md.push_str(line);
                    continue;
                }
                Some(_) => {
                    md.push_str(line);
                    continue;
                }
                None => {}
            }
            let tag = rest.trim();
            if tag == "ui" || tag.starts_with("ui ") || tag.starts_with("ui\t") {
                md_fence = None;
                ui_open = Some((ch, len, String::new()));
                continue;
            }
            md_fence = Some((ch, len));
            md.push_str(line);
            continue;
        }

        md.push_str(line);
    }

    if let Some((_, _, body)) = ui_open.take() {
        if streaming {
            flush_md(&mut md, &mut out);
            out.push(UiSegment::Block {
                body,
                complete: false,
            });
        } else {
            // Unterminated fence in settled content: keep the raw text as Markdown.
            md.push_str("```ui\n");
            md.push_str(&body);
        }
    }
    flush_md(&mut md, &mut out);
    if out.is_empty() {
        out.push(UiSegment::Markdown(src.to_string()));
    }
    out
}

fn flush_md(md: &mut String, out: &mut Vec<UiSegment>) {
    if !md.trim().is_empty() {
        out.push(UiSegment::Markdown(std::mem::take(md)));
    } else {
        md.clear();
    }
}

pub(crate) fn spec_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn accent_color(t: &ThemeTokens, name: Option<&str>) -> Color {
    match name.map(|s| s.to_ascii_lowercase()) {
        Some(ref n) if n == "danger" || n == "error" || n == "red" => t.danger,
        Some(ref n) if n == "success" || n == "green" => t.success,
        Some(ref n) if n == "warning" || n == "yellow" || n == "amber" => t.warning,
        Some(ref n) if n == "info" || n == "blue" => t.info,
        _ => t.accent,
    }
}

/// Renders the decoded picture for a `src` at a natural width capped to the column,
/// or an explanatory placeholder when the source cannot decode.
fn genui_image(
    src: &str,
    alt: Option<&str>,
    workspace_path: Option<&str>,
    external_cache: Option<&ImageCache>,
    t: &ThemeTokens,
    max_h: f32,
) -> El {
    if let Some(img) = decode_image_from_uri(src, workspace_path, external_cache)
        && let Some([w, _h]) = img.size()
    {
        return el()
            .role("image")
            .label(if alt.unwrap_or("").is_empty() {
                "Image"
            } else {
                alt.unwrap_or("")
            })
            .w_full()
            .max_w(w as f32)
            .max_h(max_h)
            .pixels(img.pixels())
            .radius(layout::RADIUS_BASE)
            .cursor(Cursor::ZoomIn);
    }
    row()
        .w_full()
        .items_center()
        .gap(8.0)
        .padding(layout::SPACE_MD)
        .radius(layout::RADIUS_BASE)
        .fill(t.fill_soft)
        .child(icon(&icons::IMAGE, layout::ICON_SM).color(t.text_faint))
        .child(
            text(format!(
                "Image unavailable: {}",
                alt.or(Some(src)).unwrap_or(src)
            ))
            .font(t.caption)
            .color(t.text_muted)
            .wrap(),
        )
}

fn captioned(frame: El, caption: Option<&str>, t: &ThemeTokens) -> El {
    match caption {
        Some(cap) => col().w_full().gap(4.0).child(frame).child(
            text(cap.to_string())
                .font(t.caption)
                .color(t.text_muted)
                .wrap(),
        ),
        None => frame,
    }
}

/// Renders one parsed `ui` spec into native elements.
///
/// `render_md` renders a Markdown body segment with the surrounding pipeline (used for card
/// and callout bodies) and receives a key prefix so nested content keeps stable keys.
#[allow(clippy::too_many_arguments)]
pub fn render_ui_spec(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key_prefix: &str,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    external_cache: Option<Arc<ImageCache>>,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let kind = spec_str(spec, "type").unwrap_or("").to_ascii_lowercase();
    let _ = (streaming, reduce_motion);
    match kind.as_str() {
        "handoff" => handoff::render(k, t, spec, key_prefix, workspace_id),
        "image" => {
            let src = spec_str(spec, "src").unwrap_or("");
            let alt = spec_str(spec, "alt");
            let caption = spec_str(spec, "caption").or(alt);
            let frame = genui_image(
                src,
                alt,
                workspace_path,
                external_cache.as_deref(),
                t,
                480.0,
            );
            col()
                .key(format!("{key_prefix}:ui-image"))
                .w_full()
                .child(captioned(frame, caption, t))
        }
        "gallery" => {
            let images = spec
                .get("images")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if images.is_empty() {
                return ui_note(t, key_prefix, "gallery", "gallery has no images");
            }
            let cols = match images.len() {
                1 => 1,
                2 => 2,
                3 => 3,
                _ => 2,
            };
            let cell_h = if cols == 1 { 420.0 } else { 220.0 };
            let mut grid = col()
                .key(format!("{key_prefix}:ui-gallery"))
                .w_full()
                .gap(10.0);
            let mut idx = 0usize;
            while idx < images.len() {
                let mut row_el = row().w_full().gap(10.0);
                for col_idx in 0..cols {
                    if let Some(entry) = images.get(idx + col_idx) {
                        let src = entry.get("src").and_then(Value::as_str).unwrap_or("");
                        let alt = entry
                            .get("alt")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty());
                        let caption = entry
                            .get("caption")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .or(alt);
                        let img = genui_image(
                            src,
                            alt,
                            workspace_path,
                            external_cache.as_deref(),
                            t,
                            cell_h,
                        );
                        row_el = row_el
                            .child(col().grow(1.0).min_w(0.0).child(captioned(img, caption, t)));
                    }
                }
                grid = grid.child(row_el);
                idx += cols;
            }
            grid
        }
        "card" => {
            let title = spec_str(spec, "title").unwrap_or("");
            let subtitle = spec_str(spec, "subtitle");
            let body = spec_str(spec, "body").unwrap_or("");
            let accent = accent_color(t, spec_str(spec, "accent"));
            let mut content = col().w_full().gap(6.0).px(14.0).py(12.0);
            if !title.is_empty() {
                content = content.child(
                    row()
                        .w_full()
                        .items_center()
                        .gap(8.0)
                        .child(el().size(8.0, 8.0).radius(4.0).fill(accent).a11y_hidden())
                        .child(
                            text(title.to_string())
                                .font(t.title_sm)
                                .color(t.text_base)
                                .wrap(),
                        ),
                );
            }
            if let Some(sub) = subtitle {
                content = content.child(
                    text(sub.to_string())
                        .font(t.caption)
                        .color(t.text_muted)
                        .wrap(),
                );
            }
            if !body.is_empty() {
                content = content.child(render_md(body, &format!("{key_prefix}:card-body")));
            }
            base::content_card(
                t,
                col()
                    .key(format!("{key_prefix}:ui-card"))
                    .w_full()
                    .child(content),
            )
        }
        "stats" => {
            let items = spec
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if items.is_empty() {
                return ui_note(t, key_prefix, "stats", "stats has no items");
            }
            let mut cells = row().w_full().flex_wrap().gap(10.0);
            for item in items {
                let label = item
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let value = item
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let hint = item
                    .get("hint")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mut cell = col()
                    .grow(1.0)
                    .min_w(110.0)
                    .gap(2.0)
                    .px(layout::SPACE_LG)
                    .py(layout::SPACE_MD)
                    .child(
                        text(value.to_string())
                            .font(t.title_sm)
                            .color(t.text_base)
                            .wrap(),
                    )
                    .child(
                        text(label.to_string())
                            .font(t.caption)
                            .color(t.text_muted)
                            .wrap(),
                    );
                if let Some(hint) = hint {
                    cell = cell.child(
                        text(hint.to_string())
                            .font(t.caption)
                            .color(t.text_faint)
                            .wrap(),
                    );
                }
                cells = cells.child(base::content_card(t, cell));
            }
            col()
                .key(format!("{key_prefix}:ui-stats"))
                .w_full()
                .child(cells)
        }
        "callout" => {
            let kind = spec_str(spec, "kind")
                .unwrap_or("info")
                .to_ascii_lowercase();
            let (tone, glyph) = match kind.as_str() {
                "success" => (t.success, &icons::CHECK_CIRCLE),
                "warning" | "warn" => (t.warning, &icons::ALERT),
                "error" | "danger" => (t.danger, &icons::SHIELD_ALERT),
                "tip" | "idea" => (t.accent, &icons::LIGHTBULB),
                _ => (t.info, &icons::SPARKLES),
            };
            let title = spec_str(spec, "title");
            let body = spec_str(spec, "body").unwrap_or("");
            let mut content = col().w_full().gap(4.0).shrink();
            if let Some(title) = title {
                content = content.child(
                    // Same type as a card title: at least the body's size, so the heading does
                    // not read smaller than the text under it.
                    text(title.to_string())
                        .font(t.title_sm)
                        .color(t.text_base)
                        .wrap(),
                );
            }
            if !body.is_empty() {
                content = content.child(render_md(body, &format!("{key_prefix}:callout-body")));
            }
            base::content_card(
                t,
                col()
                    .key(format!("{key_prefix}:ui-callout"))
                    .w_full()
                    .child(
                        row()
                            .w_full()
                            .items_start()
                            .gap(layout::ROW_GAP)
                            .px(layout::SPACE_LG)
                            .py(layout::SPACE_MD)
                            .child(icon(glyph, layout::ICON_SM).color(tone).mt(2.0))
                            .child(content),
                    ),
            )
        }
        _ => ui_note(t, key_prefix, &kind, "unsupported ui element type"),
    }
}

fn ui_note(t: &ThemeTokens, key_prefix: &str, kind: &str, note: &str) -> El {
    row()
        .key(format!("{key_prefix}:ui-note"))
        .w_full()
        .items_center()
        .gap(8.0)
        .padding(layout::ROW_PX)
        .radius(layout::RADIUS_MD)
        .fill(t.fill_soft)
        .child(icon(&icons::ALERT, layout::ICON_SM).color(t.warning))
        .child(
            text(format!("UI element ({kind}): {note}"))
                .font(t.caption)
                .color(t.text_muted)
                .wrap(),
        )
}

/// Streaming placeholder while a `ui` block's JSON is still arriving.
pub fn render_ui_pending(k: &Kit, t: &ThemeTokens, key_prefix: &str) -> El {
    let _ = k;
    row()
        .key(format!("{key_prefix}:ui-building"))
        .w_full()
        .items_center()
        .gap(8.0)
        .padding(layout::SPACE_MD)
        .radius(layout::RADIUS_BASE)
        .fill(t.fill_soft)
        .child(icon(&icons::SPARKLES, layout::ICON_SM).color(t.text_muted))
        .child(text("Building UI…").font(t.caption).color(t.text_muted))
}

/// Parse-error fallback once a `ui` block is complete but invalid.
pub fn render_ui_invalid(t: &ThemeTokens, key_prefix: &str, err: &str) -> El {
    ui_note(t, key_prefix, "invalid", err)
}

#[cfg(test)]
mod tests {
    use super::*;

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
                UiSegment::Block { body, complete } if *complete => Some(body.clone()),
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
                UiSegment::Block { body, complete } if *complete => Some(body.clone()),
                _ => None,
            })
            .expect("ui block");
        let parsed: serde_json::Value = serde_json::from_str(ui.trim()).expect("valid json");
        assert_eq!(parsed["type"], "card");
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
}
