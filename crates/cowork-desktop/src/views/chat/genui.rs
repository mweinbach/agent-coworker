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

use rune::{El, ImageCache, col, el, icon, row, text};
use rune_kit::Kit;
use serde_json::Value;

use crate::theme::{ThemeTokens, layout};
use crate::views::base::{self, Tone};

use super::attachments::{decode_image_from_uri, fitted_image, image_placeholder};
use super::icons;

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

fn tone_for(name: Option<&str>) -> Tone {
    match name.unwrap_or_default().to_ascii_lowercase().as_str() {
        "danger" | "error" | "red" => Tone::Danger,
        "success" | "green" => Tone::Success,
        "warning" | "warn" | "yellow" | "amber" => Tone::Warning,
        "info" | "blue" => Tone::Info,
        _ => Tone::Accent,
    }
}

fn tone_icon(tone: Tone) -> &'static rune::Icon {
    match tone {
        Tone::Danger => &icons::SHIELD_ALERT,
        Tone::Success => &icons::CHECK_CIRCLE,
        Tone::Warning => &icons::ALERT,
        Tone::Info => &icons::INFO,
        _ => &icons::SPARKLES,
    }
}

fn title_icon(k: &Kit, t: &ThemeTokens, tone: Tone, glyph: &'static rune::Icon) -> El {
    el().size(34.0, 34.0)
        .radius(layout::RADIUS_MD)
        .fill(tone.fill(k, t))
        .items_center()
        .justify_center()
        .child(icon(glyph, 19.0).color(tone.ink(t)).a11y_hidden())
}

fn image_cell(
    t: &ThemeTokens,
    entry: &Value,
    root: Option<&str>,
    cache: Option<&ImageCache>,
    max_h: f32,
) -> El {
    let alt = spec_str(entry, "alt");
    let caption = spec_str(entry, "caption").or(alt);
    let label = alt.or(caption);
    let image = spec_str(entry, "src").and_then(|src| decode_image_from_uri(src, root, cache));
    let frame = if let Some(img) = &image
        && img.size().is_some()
    {
        let picture = fitted_image(
            el().role("image").label(label.unwrap_or("Image")),
            img,
            layout::TRANSCRIPT_MAX_WIDTH,
            max_h,
        );
        let surface = col()
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_center()
            .fill(t.fill_soft)
            .radius(layout::RADIUS_LG)
            .clip_rounded(layout::RADIUS_LG)
            .child(picture);
        super::image_preview::expandable(surface, img, label.unwrap_or("image"))
    } else {
        image_placeholder(t, image, label)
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

/// Render a complete JSON element. The Markdown callback controls the recursion limit.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_ui_spec(
    k: &Kit,
    t: &ThemeTokens,
    spec: &Value,
    key: &str,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    cache: Option<&ImageCache>,
    render_md: &dyn Fn(&str, &str) -> El,
) -> El {
    let kind = spec_str(spec, "type").unwrap_or("").to_ascii_lowercase();
    match kind.as_str() {
        "handoff" => handoff::render(k, t, spec, key, workspace_id),
        "image" => image_cell(t, spec, workspace_path, cache, 480.0).key(format!("{key}:ui-image")),
        "gallery" => {
            let Some(images) = spec
                .get("images")
                .and_then(Value::as_array)
                .filter(|v| !v.is_empty())
            else {
                return ui_note(t, key, "No images in this gallery.");
            };
            // Let the actual transcript width decide when to wrap. The same message can
            // be mounted in a popout, a wide split view, or a narrow inspector.
            let width = if images.len() == 3 { 174.0 } else { 224.0 };
            let max_h = if images.len() == 1 { 420.0 } else { 240.0 };
            el().key(format!("{key}:ui-gallery"))
                .w_full()
                .auto_fit_columns(width)
                .gap(layout::SPACE_MD)
                .children(images.iter().enumerate().map(|(i, entry)| {
                    image_cell(t, entry, workspace_path, cache, max_h)
                        .key(format!("{key}:gallery:{i}"))
                        .justify_between()
                }))
        }
        "card" => card(k, t, spec, key, render_md),
        "stats" => stats(t, spec, key),
        "callout" => callout(k, t, spec, key, render_md),
        _ => ui_note(t, key, "This type of content isn’t supported."),
    }
}

fn ui_note(t: &ThemeTokens, key: &str, note: &str) -> El {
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

pub(super) fn render_ui_invalid(t: &ThemeTokens, key: &str, err: &serde_json::Error) -> El {
    ui_note(t, key, "Couldn’t display this preview.").help(format!(
        "Invalid UI data at line {}, column {}.",
        err.line(),
        err.column()
    ))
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
                col().w_full().child(render_ui_spec(
                    &k,
                    &t,
                    spec,
                    "demo",
                    None,
                    None,
                    None,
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
}
