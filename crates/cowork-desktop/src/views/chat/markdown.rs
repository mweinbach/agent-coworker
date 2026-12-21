//! Desktop Markdown wrapper over `rune_kit::Markdown` plus citation chips and sources strip.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use rune::{
    Color, Cursor, El, Family, ImageCache, LinkPaint, Span, TextEdit, TextStyle, Tx, Waker, col,
    icon, memo, row, text,
};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Kit, Markdown, MarkdownStyle, ScrollBar, ScrollBarStyle,
    TableShrink,
};
use rune_markdown::{Event, Options, Parser, Tag, TagEnd};

use crate::actions::{Action, NativeAction, ShellAction};
use crate::state::AppState;
use crate::theme::ThemeTokens;

use super::attachments::{
    decode_image_from_uri, fitted_image, fitted_image_width, image_decode_generation,
    resolve_lexical_local_path, resolve_safe_local_path,
};
use super::genui::{self, GenUiHost, UiSegment};
use super::icons;
use super::math::{
    MathBlockSegment, MathChunk, MathParagraphKind, markdown_ends_with_list_item,
    markdown_starts_with_list_item, raster_generation, render_display_math_block,
    render_inline_math_paragraph, render_streaming_math_block, split_inline_math_chunks,
    split_math_blocks,
};
use super::model::{display_domain, format_source_display};
use super::state::CitationSource;

const CITATION_SCHEME: &str = "cowork-citation:";
const WORKSPACE_FILE_SCHEME: &str = "cowork-file:";

pub type CopyStateCheck = Rc<dyn Fn(&str) -> bool>;
pub type CopyHandler = Rc<dyn Fn(&mut AppState, String, &mut Tx)>;
pub type CitationClickHandler = Rc<dyn Fn(&mut AppState, usize, &mut Tx)>;
type CitationClickRef<'a> = &'a dyn Fn(&mut AppState, usize, &mut Tx);

/// Optional interactive hooks supplied by parent chat rows (copy feedback & inline citation popovers).
#[derive(Clone, Default)]
pub struct MarkdownHooks {
    pub(crate) charts: super::interactive_chart::Charts,
    pub(crate) genui: GenUiHost,
    pub(crate) genui_inputs: Rc<HashMap<String, TextEdit>>,
    pub(crate) genui_waker: Option<Waker>,
    pub(crate) genui_sync_eval: bool,
    /// Returns true when the given block copy key (`"{msg_key}:code:{idx}"`) recently copied.
    pub is_copied: Option<CopyStateCheck>,
    /// Currently active copied key, if any, used to scope block-level streaming memo invalidation.
    pub active_copied_key: Option<String>,
    /// Called after copying a code or mermaid source block.
    pub on_copy: Option<CopyHandler>,
    /// Called when clicking a `cowork-citation:<index>` link chip.
    pub on_citation_click: Option<CitationClickHandler>,
    /// Main-loop waker invoked when background KaTeX rasterization finishes.
    pub math_waker: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Effective oversampling scale factor (e.g. `(2.0 * ui_scale).clamp(2.0, 4.0)`).
    pub math_scale: Option<f32>,
}

fn markdown_body_font(k: &Kit, t: &ThemeTokens, compact: bool) -> TextStyle {
    if compact {
        TextStyle {
            line_height: 19.0,
            ..k.ty.text_small
        }
    } else {
        TextStyle {
            line_height: 22.4,
            ..t.body_lg
        }
    }
}

/// Derives `MarkdownStyle` aligned with cowork's Electron theme tokens and type scale.
pub fn markdown_style(
    k: &Kit,
    t: &ThemeTokens,
    compact: bool,
    text_width: Option<f32>,
) -> MarkdownStyle {
    let body = markdown_body_font(k, t, compact);
    let h1 = TextStyle {
        size: if compact { 15.0 } else { 18.0 },
        weight: 620.0,
        line_height: if compact { 21.0 } else { 25.0 },
        ..body
    };
    let h2 = TextStyle {
        size: if compact { 14.0 } else { 16.0 },
        weight: 600.0,
        line_height: if compact { 20.0 } else { 23.0 },
        ..body
    };
    let h3 = TextStyle {
        size: if compact { 13.0 } else { 14.5 },
        weight: 600.0,
        line_height: 21.0,
        ..body
    };

    let mut style = MarkdownStyle::from_kit(k)
        .text(t.text_base)
        .muted(t.text_muted)
        .link(t.accent)
        .link_hover(t.accent_hover)
        .inline_code_bg(t.code_bg)
        .inline_code_pad(1.5)
        .code_block(Color::TRANSPARENT, Color::TRANSPARENT)
        .code_block_padding(12.0, 10.0)
        .code_block_font(TextStyle {
            size: if compact { 12.0 } else { 12.5 },
            line_height: if compact { 18.0 } else { 19.0 },
            ..t.code
        })
        .code_margin(8.0, 12.0)
        .quote(t.border_strong, 2.5, 12.0, t.text_muted)
        .rule(t.border_muted)
        .table_row_hover(Some(t.hover))
        .table_column_rules(Some(t.border_muted))
        .table_shrink(TableShrink::WidestFirst)
        .body_font(body)
        .heading_font(1, h1)
        .heading_font(2, h2)
        .heading_font(3, h3)
        .selection(t.selection_bg)
        .diff(
            k.alpha(t.success, if t.dark { 0.14 } else { 0.12 }),
            k.alpha(t.danger, if t.dark { 0.14 } else { 0.12 }),
        )
        .diff_text_tint(0.45)
        .diff_hunk(t.text_muted)
        .diagram_surface(t.card_bg, t.border, t.elevated_bg);

    if let Some(w) = text_width {
        style = style.text_width(w);
    }
    style
}

/// Checks whether inline code looks like a workspace-relative or local path safe to preview.
pub fn resolve_workspace_code_link(raw_code: &str, base_path: Option<&str>) -> Option<String> {
    let token = raw_code.trim();
    if token.is_empty()
        || token.len() > 260
        || token.chars().any(char::is_whitespace)
        || token.contains("://")
        || token.starts_with('-')
    {
        return None;
    }

    let (path_only, _line_suffix) = strip_line_col_suffix(token);
    let looks_like_path = path_only.contains('/')
        || path_only.starts_with("./")
        || matches!(
            path_only
                .rsplit('.')
                .next()
                .map(|s| s.to_ascii_lowercase())
                .as_deref(),
            Some(
                "rs" | "ts"
                    | "tsx"
                    | "js"
                    | "jsx"
                    | "json"
                    | "toml"
                    | "md"
                    | "mdx"
                    | "py"
                    | "go"
                    | "css"
                    | "html"
                    | "yml"
                    | "yaml"
                    | "sh"
                    | "sql"
            )
        );
    if !looks_like_path {
        return None;
    }

    let resolved = resolve_lexical_local_path(path_only, base_path)?;
    Some(format!("{WORKSPACE_FILE_SCHEME}{}", resolved.display()))
}

fn strip_line_col_suffix(token: &str) -> (&str, Option<&str>) {
    if let Some((head, tail)) = token.rsplit_once(':')
        && !tail.is_empty()
        && tail.chars().all(|c| c.is_ascii_digit())
    {
        if let Some((head2, line)) = head.rsplit_once(':')
            && !line.is_empty()
            && line.chars().all(|c| c.is_ascii_digit())
        {
            return (head2, Some(line));
        }
        return (head, Some(tail));
    }
    (token, None)
}

/// Rewrites `[label](url)` links matching `citations` into `cowork-citation:<index>` pill targets
/// and strips unrendered provider citation PUA tokens (`\u{e200}cite...\u{e201}`) outside fences.
pub fn normalize_citation_links(src: &str, citations: &[CitationSource]) -> String {
    normalize_citation_links_cow(src, citations).into_owned()
}

fn normalize_citation_links_cow<'a>(src: &'a str, citations: &[CitationSource]) -> Cow<'a, str> {
    let has_pua_cite = src.contains('\u{e200}');
    if !has_pua_cite && (citations.is_empty() || !src.contains("](")) {
        return Cow::Borrowed(src);
    }

    let mut out = String::with_capacity(src.len());
    let mut in_fence = false;
    for segment in src.split_inclusive('\n') {
        let trimmed = segment.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push_str(segment);
            continue;
        }
        if in_fence {
            out.push_str(segment);
            continue;
        }
        let cleaned: Cow<'_, str> = if has_pua_cite && segment.contains('\u{e200}') {
            Cow::Owned(strip_pua_citation_tokens(segment))
        } else {
            Cow::Borrowed(segment)
        };
        if !citations.is_empty() && cleaned.contains("](") {
            out.push_str(&rewrite_line_citations(&cleaned, citations));
        } else {
            out.push_str(&cleaned);
        }
    }
    Cow::Owned(out)
}

fn strip_pua_citation_tokens(segment: &str) -> String {
    let mut result = String::with_capacity(segment.len());
    let mut rest = segment;
    while let Some(start) = rest.find('\u{e200}') {
        let after_marker = start + '\u{e200}'.len_utf8();
        if let Some(end_rel) = rest[after_marker..].find('\u{e201}')
            && rest[after_marker..].starts_with("cite")
        {
            let before = &rest[..start];
            result.push_str(before.trim_end_matches([' ', '\t']));
            let after = after_marker + end_rel + '\u{e201}'.len_utf8();
            rest = &rest[after..];
        } else {
            result.push_str(&rest[..after_marker]);
            rest = &rest[after_marker..];
        }
    }
    result.push_str(rest);
    result
}

fn rewrite_line_citations(line: &str, citations: &[CitationSource]) -> String {
    let mut result = String::with_capacity(line.len());
    let mut cursor = 0;
    while cursor < line.len() {
        let Some(rel_open) = line[cursor..].find('[') else {
            result.push_str(&line[cursor..]);
            break;
        };
        let open_idx = cursor + rel_open;
        result.push_str(&line[cursor..open_idx]);
        let rest = &line[open_idx..];
        if let Some(close_bracket) = rest.find("](") {
            let label = &rest[1..close_bracket];
            let after_paren = &rest[close_bracket + 2..];
            if !label.contains('\n')
                && !label.is_empty()
                && let Some(close_paren) = after_paren.find(')')
            {
                let url = after_paren[..close_paren].trim();
                if let Some(cit_idx) = citations.iter().position(|c| c.url == url) {
                    let chip_label = if label.trim().is_empty() {
                        display_domain(url)
                    } else {
                        label.trim().to_string()
                    };
                    result.push('[');
                    result.push_str(&chip_label);
                    result.push_str("](");
                    result.push_str(CITATION_SCHEME);
                    result.push_str(&cit_idx.to_string());
                    result.push(')');
                    cursor = open_idx + close_bracket + 2 + close_paren + 1;
                    continue;
                }
            }
        }
        result.push('[');
        cursor = open_idx + 1;
    }
    result
}

fn color_bits(c: Color) -> (u32, u32, u32, u32) {
    (c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits())
}

#[allow(clippy::too_many_arguments)]
fn markdown_context_signature(
    t: &ThemeTokens,
    compact: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<&Arc<ImageCache>>,
    hooks: &MarkdownHooks,
) -> u64 {
    let mut h = DefaultHasher::new();
    (
        t.dark,
        color_bits(t.text_base),
        color_bits(t.text_muted),
        color_bits(t.accent),
        color_bits(t.code_bg),
        color_bits(t.card_bg),
        color_bits(t.border_muted),
        color_bits(t.panel_bg),
        color_bits(t.selection_bg),
    )
        .hash(&mut h);
    (
        compact,
        reduce_motion,
        workspace_id,
        workspace_path,
        external_cache.map(|c| Arc::as_ptr(c) as usize),
        hooks.is_copied.is_some(),
        hooks.on_copy.is_some(),
        hooks.on_citation_click.is_some(),
        hooks.math_waker.is_some(),
        hooks.math_scale.map(f32::to_bits),
    )
        .hash(&mut h);
    citations.len().hash(&mut h);
    for c in citations {
        c.url.hash(&mut h);
        c.title.hash(&mut h);
    }
    h.finish()
}

fn md_leading_spaces_up_to_3(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' {
        i += 1;
        if i > 3 {
            return None;
        }
    }
    if bytes.get(i) == Some(&b'\t') {
        return None;
    }
    Some(&s[i..])
}

fn md_strip_list_marker(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
        .or_else(|| trimmed.strip_prefix("-\t"))
        .or_else(|| trimmed.strip_prefix("*\t"))
        .or_else(|| trimmed.strip_prefix("+\t"))
    {
        return Some(rest);
    }
    if matches!(trimmed, "-" | "*" | "+") {
        return Some("");
    }
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=9).contains(&digits) {
        let after = &trimmed.as_bytes()[digits..];
        if let Some(&delim) = after.first()
            && (delim == b'.' || delim == b')')
        {
            return match after.get(1) {
                None => Some(""),
                Some(b' ' | b'\t') => Some(&trimmed[digits + 2..]),
                _ => None,
            };
        }
    }
    None
}

/// Strips CommonMark blockquote (`>`) and list-item (`- `, `1. `) container prefixes together with
/// valid leading indentation. Returns `None` for top-level 4+ space indented code lines outside
/// lists/blockquotes so indented code blocks are not misclassified as fences or reference defs.
fn md_strip_containers(stripped: &str, in_list: bool) -> Option<(&str, bool)> {
    let mut cur = stripped;
    let mut in_container = in_list;
    loop {
        if let Some(after_sp) = md_leading_spaces_up_to_3(cur)
            && let Some(after_gt) = after_sp.strip_prefix('>')
        {
            cur = after_gt.strip_prefix(' ').unwrap_or(after_gt);
            in_container = true;
            continue;
        }
        let trimmed_sp = if in_container {
            cur.trim_start_matches([' ', '\t'])
        } else {
            md_leading_spaces_up_to_3(cur)?
        };
        if let Some(after_marker) = md_strip_list_marker(trimmed_sp) {
            cur = after_marker;
            in_container = true;
            continue;
        }
        return Some((trimmed_sp, in_container));
    }
}

fn md_fence_opener(stripped: &str, in_list: bool) -> Option<(u8, usize, bool)> {
    let (rest, in_container) = md_strip_containers(stripped, in_list)?;
    let bytes = rest.as_bytes();
    let ch = *bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == ch).count();
    if count < 3 {
        return None;
    }
    if ch == b'`' && bytes[count..].contains(&b'`') {
        return None;
    }
    Some((ch, count, in_container))
}

fn md_fence_closer(stripped: &str, ch: u8, min_len: usize, in_container: bool) -> bool {
    let mut cur = stripped;
    while let Some(after_sp) = md_leading_spaces_up_to_3(cur)
        && let Some(after_gt) = after_sp.strip_prefix('>')
    {
        cur = after_gt.strip_prefix(' ').unwrap_or(after_gt);
    }
    let rest = if in_container {
        cur.trim_start_matches([' ', '\t'])
    } else {
        match md_leading_spaces_up_to_3(cur) {
            Some(r) => r,
            None => return false,
        }
    };
    let bytes = rest.as_bytes();
    let count = bytes.iter().take_while(|&&b| b == ch).count();
    count >= min_len && bytes[count..].iter().all(|&b| b == b' ' || b == b'\t')
}

fn md_is_display_math_fence(stripped: &str, in_list: bool) -> bool {
    let Some((rest, _)) = md_strip_containers(stripped, in_list) else {
        return false;
    };
    let Some(after) = rest.strip_prefix("$$") else {
        return false;
    };
    after.bytes().all(|b| b == b' ' || b == b'\t')
}

fn md_is_list_item(stripped: &str) -> bool {
    let trimmed = stripped.trim_start_matches(' ');
    md_strip_list_marker(trimmed).is_some()
}

fn md_is_quote_line(stripped: &str) -> bool {
    md_leading_spaces_up_to_3(stripped).is_some_and(|rest| rest.starts_with('>'))
}

fn md_has_link_ref_def(lines: &[(usize, &str)]) -> bool {
    let mut scan_fence: Option<(u8, usize, bool)> = None;
    let mut scan_in_list = false;
    let mut scan_after_blank = false;
    let mut open_ref_label = false;

    for &(_, line) in lines {
        let stripped = line.trim_end_matches(['\n', '\r']);
        let is_blank = stripped.bytes().all(|b| b == b' ' || b == b'\t');
        if let Some((ch, min_len, in_container)) = scan_fence {
            if md_fence_closer(stripped, ch, min_len, in_container) {
                scan_fence = None;
            }
            continue;
        }
        if is_blank {
            scan_after_blank = true;
            open_ref_label = false;
            continue;
        }
        if scan_after_blank
            && !stripped.starts_with("  ")
            && !stripped.starts_with('\t')
            && !md_is_list_item(stripped)
        {
            scan_in_list = false;
        }
        scan_after_blank = false;
        if md_is_list_item(stripped) {
            scan_in_list = true;
        }
        if let Some(open) = md_fence_opener(stripped, scan_in_list) {
            scan_fence = Some(open);
            open_ref_label = false;
            continue;
        }
        let Some((rest, _)) = md_strip_containers(stripped, scan_in_list) else {
            open_ref_label = false;
            continue;
        };
        if rest.starts_with('[') {
            if rest.contains("]:") {
                return true;
            }
            open_ref_label = !rest.contains(']');
        } else if open_ref_label {
            if rest.contains("]:") {
                return true;
            }
            if rest.contains(']') {
                open_ref_label = false;
            }
        }
    }
    false
}

/// Splits Markdown into stable top-level byte ranges `(start, end)` at blank lines outside open
/// code fences, display math blocks, loose lists, blockquotes, and indented continuations.
/// Keeps documents containing reference link/footnote definitions (`[id]: ...`) intact as one range.
pub(super) fn split_markdown_block_ranges(src: &str) -> Vec<(usize, usize)> {
    if src.is_empty() {
        return Vec::new();
    }
    if !src.contains('\n') {
        return vec![(0, src.len())];
    }

    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for line in src.split_inclusive('\n') {
        lines.push((offset, line));
        offset += line.len();
    }

    // If the document contains reference-style link or footnote definitions outside fences,
    // keep it intact so cross-block references resolve.
    if md_has_link_ref_def(&lines) {
        return vec![(0, src.len())];
    }

    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut fence: Option<(u8, usize, bool)> = None;
    let mut in_display_math = false;
    let mut block_start: Option<usize> = None;
    let mut block_end = 0usize;
    let mut in_list = false;
    let mut in_quote = false;

    for (idx, &(line_start, line)) in lines.iter().enumerate() {
        let stripped = line.trim_end_matches(['\n', '\r']);
        let is_blank = stripped.bytes().all(|b| b == b' ' || b == b'\t');

        if let Some((ch, min_len, in_container)) = fence {
            if block_start.is_none() {
                block_start = Some(line_start);
            }
            block_end = line_start + line.len();
            if md_fence_closer(stripped, ch, min_len, in_container) {
                fence = None;
            }
            continue;
        }

        if in_display_math {
            if block_start.is_none() {
                block_start = Some(line_start);
            }
            block_end = line_start + line.len();
            if md_is_display_math_fence(stripped, in_list) {
                in_display_math = false;
            }
            continue;
        }

        if is_blank {
            if let Some(start) = block_start {
                let next_non_blank = lines[idx + 1..].iter().find_map(|&(_, next_line)| {
                    let s = next_line.trim_end_matches(['\n', '\r']);
                    (!s.bytes().all(|b| b == b' ' || b == b'\t')).then_some(s)
                });
                if let Some(next_s) = next_non_blank {
                    let indented_cont = next_s.starts_with("  ") || next_s.starts_with('\t');
                    let list_cont = in_list && (md_is_list_item(next_s) || indented_cont);
                    let quote_cont = in_quote && md_is_quote_line(next_s);
                    if !indented_cont && !list_cont && !quote_cont {
                        let slice = src[start..block_end].trim_end_matches(['\n', '\r']);
                        if !slice.is_empty() {
                            blocks.push((start, start + slice.len()));
                        }
                        block_start = None;
                        in_list = false;
                        in_quote = false;
                    }
                }
            }
            continue;
        }

        if block_start.is_none() {
            block_start = Some(line_start);
            in_list = md_is_list_item(stripped);
            in_quote = md_is_quote_line(stripped);
        } else {
            if md_is_list_item(stripped) {
                in_list = true;
            }
            if md_is_quote_line(stripped) {
                in_quote = true;
            }
        }

        if let Some(open) = md_fence_opener(stripped, in_list) {
            fence = Some(open);
        } else if md_is_display_math_fence(stripped, in_list) {
            in_display_math = true;
        }
        block_end = line_start + line.len();
    }

    if let Some(start) = block_start {
        let tail = &src[start..];
        if !tail.trim().is_empty() {
            blocks.push((start, src.len()));
        }
    }

    if blocks.is_empty() {
        vec![(0, src.len())]
    } else {
        blocks
    }
}

/// Splits streaming Markdown into stable top-level blocks so settled prefix blocks can be
/// memoized while only the active tail re-parses per delta.
fn split_streaming_markdown_blocks(src: &str) -> Vec<&str> {
    split_markdown_block_ranges(src)
        .into_iter()
        .map(|(start, end)| &src[start..end])
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn render_plain_markdown(
    k: &Kit,
    t: &ThemeTokens,
    normalized: Cow<'_, str>,
    key_prefix: &str,
    compact: bool,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: &MarkdownHooks,
) -> El {
    if streaming {
        let blocks = split_streaming_markdown_blocks(&normalized);
        if blocks.len() > 1 {
            let ctx_sig = markdown_context_signature(
                t,
                compact,
                reduce_motion,
                workspace_id,
                workspace_path,
                citations,
                external_cache.as_ref(),
                hooks,
            );
            let last_idx = blocks.len() - 1;
            let mut stack = col()
                .key(format!("{key_prefix}:stream-blocks"))
                .w_full()
                .gap(if compact { 6.0 } else { 10.0 });
            for (idx, block_str) in blocks.into_iter().enumerate() {
                let block_key = format!("{key_prefix}:sb:{idx}");
                if idx < last_idx {
                    let scoped_copied = hooks
                        .active_copied_key
                        .as_deref()
                        .filter(|ck| ck.starts_with(&block_key));
                    let img_gen = if block_str.contains("![") {
                        image_decode_generation()
                    } else {
                        0
                    };
                    let mut h = DefaultHasher::new();
                    (ctx_sig, block_str, scoped_copied, img_gen).hash(&mut h);
                    let ver = h.finish();
                    let block_el = memo(block_key.as_str(), ver, || {
                        col().w_full().child(desktop_markdown_chunk(
                            k,
                            t,
                            block_str.to_owned(),
                            &block_key,
                            compact,
                            false,
                            reduce_motion,
                            workspace_id,
                            workspace_path,
                            citations,
                            external_cache.clone(),
                            hooks,
                        ))
                    });
                    stack = stack.child(block_el);
                } else {
                    let tail_el =
                        col()
                            .key(block_key.as_str())
                            .w_full()
                            .child(desktop_markdown_chunk(
                                k,
                                t,
                                block_str.to_owned(),
                                &block_key,
                                compact,
                                true,
                                reduce_motion,
                                workspace_id,
                                workspace_path,
                                citations,
                                external_cache.clone(),
                                hooks,
                            ));
                    stack = stack.child(tail_el);
                }
            }
            return stack;
        }
    }

    desktop_markdown_chunk(
        k,
        t,
        normalized.into_owned(),
        key_prefix,
        compact,
        streaming,
        reduce_motion,
        workspace_id,
        workspace_path,
        citations,
        external_cache,
        hooks,
    )
}

enum PreparedMathBlock {
    DisplayMath(String),
    StreamingMath(String),
    Chunks(Vec<MathChunk>),
}

/// Renders assistant, reasoning, or tool Markdown with syntax-highlighted code copy headers,
/// native Mermaid diagram frames, workspace path links, external URL confirmation, and citation chips.
#[allow(clippy::too_many_arguments)]
pub fn desktop_markdown(
    k: &Kit,
    t: &ThemeTokens,
    src: &str,
    key_prefix: &str,
    compact: bool,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: MarkdownHooks,
) -> El {
    desktop_markdown_with_depth(
        k,
        t,
        src,
        key_prefix,
        compact,
        streaming,
        reduce_motion,
        workspace_id,
        workspace_path,
        citations,
        external_cache,
        hooks,
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn desktop_markdown_with_depth(
    k: &Kit,
    t: &ThemeTokens,
    src: &str,
    key_prefix: &str,
    compact: bool,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: MarkdownHooks,
    genui_depth: usize,
) -> El {
    if genui_depth < genui::MAX_GENUI_RECURSION_DEPTH && genui::may_have_ui_fence(src) {
        let segments = genui::split_ui_blocks(src, streaming);
        if segments
            .iter()
            .any(|seg| matches!(seg, UiSegment::Block { .. }))
        {
            // A closed block and the prose before it can stay mounted as more
            // deltas arrive. At rest, feed.rs already caches the entire row.
            let context = streaming.then(|| {
                markdown_context_signature(
                    t,
                    compact,
                    reduce_motion,
                    workspace_id,
                    workspace_path,
                    citations,
                    external_cache.as_ref(),
                    &hooks,
                )
            });
            let mut stack = col().key(format!("{key_prefix}:ui-root")).w_full();
            let count = segments.len();
            for (idx, seg) in segments.into_iter().enumerate() {
                let seg_key = format!("{key_prefix}:ui:{idx}");
                let (prose, complete) = match seg {
                    UiSegment::Markdown(md) => (Some(md), idx + 1 < count),
                    UiSegment::Block { complete, .. } => (None, complete),
                };
                let gap = segment_gap(idx, prose, compact);
                let render = || match seg {
                    UiSegment::Markdown(md) => desktop_markdown_with_depth(
                        k,
                        t,
                        md,
                        &seg_key,
                        compact,
                        streaming && !complete,
                        reduce_motion,
                        workspace_id,
                        workspace_path,
                        citations,
                        external_cache.clone(),
                        hooks.clone(),
                        genui::MAX_GENUI_RECURSION_DEPTH,
                    ),
                    UiSegment::Block { body, complete } => {
                        let render_md = |md: &str, key: &str| {
                            desktop_markdown_with_depth(
                                k,
                                t,
                                md,
                                key,
                                compact,
                                false,
                                reduce_motion,
                                workspace_id,
                                workspace_path,
                                citations,
                                external_cache.clone(),
                                hooks.clone(),
                                genui_depth + 1,
                            )
                        };
                        genui::render_ui_block(
                            k,
                            t,
                            body,
                            complete,
                            &seg_key,
                            &hooks,
                            workspace_id,
                            workspace_path,
                            external_cache.as_deref(),
                            &render_md,
                        )
                    }
                };
                let el = if let Some(ctx) = context.filter(|_| complete) {
                    let copied = hooks
                        .active_copied_key
                        .as_deref()
                        .filter(|key| key.starts_with(&seg_key));
                    let genui_rev = matches!(seg, UiSegment::Block { .. })
                        .then_some(hooks.genui.revision)
                        .unwrap_or(0);
                    let version = (
                        ctx,
                        genui_depth,
                        seg,
                        copied,
                        image_decode_generation(),
                        raster_generation(),
                        hooks.charts.revision,
                        genui_rev,
                    );
                    // Give memo its own wrapper. Card and image keys belong to controls
                    // inside it, including the target that regains focus after zoom.
                    memo(format!("{seg_key}:complete"), version, || {
                        col().w_full().mt(gap).child(render())
                    })
                } else {
                    render().mt(gap)
                };
                stack = stack.child(el);
            }
            return stack;
        }
    }
    desktop_markdown_body(
        k,
        t,
        src,
        key_prefix,
        compact,
        streaming,
        reduce_motion,
        workspace_id,
        workspace_path,
        citations,
        external_cache,
        &hooks,
    )
}

/// Space above segment `idx` of a Markdown answer split around GenUI blocks. Each Markdown segment renders as its own document, which drops a leading heading's top
/// margin; without restoring it, a heading after a card sits as close to the card as to its own
/// content. Values match rune-kit's default heading margins (28 / 24 / 20 above H1 / H2 / H3+).
fn segment_gap(idx: usize, md: Option<&str>, compact: bool) -> f32 {
    if idx == 0 {
        return 0.0;
    }
    match md.and_then(leading_heading_level) {
        Some(1) => 28.0,
        Some(2) => 24.0,
        Some(_) => 20.0,
        None if compact => 6.0,
        None => 10.0,
    }
}

/// The level of an ATX heading (`# ` to `###### `) on the first non-blank line, if any.
fn leading_heading_level(md: &str) -> Option<u8> {
    let line = md.lines().find(|l| !l.trim().is_empty())?;
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let level = rest.bytes().take_while(|&b| b == b'#').count();
    let after = &rest[level..];
    ((1..=6).contains(&level) && (after.is_empty() || after.starts_with([' ', '\t'])))
        .then_some(level as u8)
}

#[allow(clippy::too_many_arguments)]
fn desktop_markdown_body(
    k: &Kit,
    t: &ThemeTokens,
    src: &str,
    key_prefix: &str,
    compact: bool,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: &MarkdownHooks,
) -> El {
    let normalized = normalize_citation_links_cow(src, citations);
    if normalized.contains("$$") {
        let block_segments = split_math_blocks(&normalized, streaming);
        let prepared_blocks: Option<Vec<PreparedMathBlock>> = if block_segments.len() == 1
            && let MathBlockSegment::Markdown(md) = &block_segments[0]
        {
            let chunks = split_inline_math_chunks(md, streaming);
            if matches!(chunks.as_slice(), [MathChunk::Markdown(inner)] if inner == md) {
                None
            } else {
                Some(vec![PreparedMathBlock::Chunks(chunks)])
            }
        } else {
            Some(
                block_segments
                    .into_iter()
                    .map(|seg| match seg {
                        MathBlockSegment::DisplayMath(tex) => PreparedMathBlock::DisplayMath(tex),
                        MathBlockSegment::StreamingMath(tex) => {
                            PreparedMathBlock::StreamingMath(tex)
                        }
                        MathBlockSegment::Markdown(md) => {
                            PreparedMathBlock::Chunks(split_inline_math_chunks(&md, streaming))
                        }
                    })
                    .collect(),
            )
        };

        if let Some(prepared_blocks) = prepared_blocks {
            let ctx_sig = streaming.then(|| {
                markdown_context_signature(
                    t,
                    compact,
                    reduce_motion,
                    workspace_id,
                    workspace_path,
                    citations,
                    external_cache.as_ref(),
                    hooks,
                )
            });
            let raster_gen = if streaming { raster_generation() } else { 0 };
            let ws_id_cb = workspace_id.map(str::to_owned);
            let ws_path_cb = workspace_path.map(str::to_owned);
            let on_cit_cb = hooks.on_citation_click.clone();
            let on_link = move |s: &mut AppState, url: String, tx: &mut Tx| {
                dispatch_link_action(
                    s,
                    &url,
                    ws_id_cb.as_deref(),
                    ws_path_cb.as_deref(),
                    on_cit_cb.as_deref(),
                    Some(tx),
                );
            };
            let mut children = Vec::new();
            let block_gap = if compact { 6.0 } else { 10.0 };
            let mut prev_ended_list = false;
            let mut push_child = |el: El, starts_list: bool, ends_list: bool| {
                let el = if children.is_empty() {
                    el
                } else if prev_ended_list && starts_list {
                    el.mt(4.0)
                } else {
                    el.mt(block_gap)
                };
                children.push(el);
                prev_ended_list = ends_list;
            };

            let last_b = prepared_blocks.len().saturating_sub(1);
            for (b_idx, block) in prepared_blocks.into_iter().enumerate() {
                match block {
                    PreparedMathBlock::DisplayMath(tex) => {
                        let block_key = format!("{key_prefix}:math:{b_idx}");
                        let node = if let Some(csig) = ctx_sig {
                            let mut h = DefaultHasher::new();
                            (csig, &tex, raster_gen).hash(&mut h);
                            memo(block_key.as_str(), h.finish(), || {
                                render_display_math_block(
                                    k,
                                    t,
                                    &tex,
                                    compact,
                                    hooks.math_scale,
                                    hooks.math_waker.as_ref(),
                                    &block_key,
                                )
                            })
                        } else {
                            render_display_math_block(
                                k,
                                t,
                                &tex,
                                compact,
                                hooks.math_scale,
                                hooks.math_waker.as_ref(),
                                &block_key,
                            )
                        };
                        push_child(node, false, false);
                    }
                    PreparedMathBlock::StreamingMath(tex) => {
                        push_child(
                            render_streaming_math_block(
                                k,
                                t,
                                &tex,
                                &format!("{key_prefix}:smath:{b_idx}"),
                            ),
                            false,
                            false,
                        );
                    }
                    PreparedMathBlock::Chunks(chunks) => {
                        let last_c = chunks.len().saturating_sub(1);
                        for (c_idx, chunk) in chunks.into_iter().enumerate() {
                            let is_settled = streaming && (b_idx < last_b || c_idx < last_c);
                            match chunk {
                                MathChunk::Markdown(sub_md) => {
                                    if sub_md.trim().is_empty() {
                                        continue;
                                    }
                                    let starts_list = markdown_starts_with_list_item(&sub_md);
                                    let ends_list = markdown_ends_with_list_item(&sub_md);
                                    let chunk_key = format!("{key_prefix}:mc:{b_idx}:{c_idx}");
                                    let node = if is_settled && let Some(csig) = ctx_sig {
                                        let scoped_copied = hooks
                                            .active_copied_key
                                            .as_deref()
                                            .filter(|ck| ck.starts_with(&chunk_key));
                                        let img_gen = if sub_md.contains("![") {
                                            image_decode_generation()
                                        } else {
                                            0
                                        };
                                        let mut h = DefaultHasher::new();
                                        (csig, &sub_md, scoped_copied, img_gen).hash(&mut h);
                                        memo(chunk_key.as_str(), h.finish(), || {
                                            col().w_full().child(desktop_markdown_chunk(
                                                k,
                                                t,
                                                sub_md.clone(),
                                                &chunk_key,
                                                compact,
                                                false,
                                                reduce_motion,
                                                workspace_id,
                                                workspace_path,
                                                citations,
                                                external_cache.clone(),
                                                hooks,
                                            ))
                                        })
                                    } else {
                                        render_plain_markdown(
                                            k,
                                            t,
                                            Cow::Owned(sub_md),
                                            &chunk_key,
                                            compact,
                                            streaming,
                                            reduce_motion,
                                            workspace_id,
                                            workspace_path,
                                            citations,
                                            external_cache.clone(),
                                            hooks,
                                        )
                                    };
                                    push_child(node, starts_list, ends_list);
                                }
                                MathChunk::IndentedMarkdown {
                                    indent_level,
                                    markdown: sub_md,
                                    ..
                                } => {
                                    if sub_md.trim().is_empty() {
                                        continue;
                                    }
                                    let chunk_key = format!("{key_prefix}:imc:{b_idx}:{c_idx}");
                                    let chunk_el = if is_settled && let Some(csig) = ctx_sig {
                                        let scoped_copied = hooks
                                            .active_copied_key
                                            .as_deref()
                                            .filter(|ck| ck.starts_with(&chunk_key));
                                        let img_gen = if sub_md.contains("![") {
                                            image_decode_generation()
                                        } else {
                                            0
                                        };
                                        let mut h = DefaultHasher::new();
                                        (csig, &sub_md, scoped_copied, img_gen).hash(&mut h);
                                        memo(chunk_key.as_str(), h.finish(), || {
                                            col().w_full().child(desktop_markdown_chunk(
                                                k,
                                                t,
                                                sub_md.clone(),
                                                &chunk_key,
                                                compact,
                                                false,
                                                reduce_motion,
                                                workspace_id,
                                                workspace_path,
                                                citations,
                                                external_cache.clone(),
                                                hooks,
                                            ))
                                        })
                                    } else {
                                        desktop_markdown_chunk(
                                            k,
                                            t,
                                            sub_md,
                                            &chunk_key,
                                            compact,
                                            streaming,
                                            reduce_motion,
                                            workspace_id,
                                            workspace_path,
                                            citations,
                                            external_cache.clone(),
                                            hooks,
                                        )
                                    };
                                    push_child(
                                        col()
                                            .key(format!("{key_prefix}:imw:{b_idx}:{c_idx}"))
                                            .w_full()
                                            .pl((indent_level as f32) * 32.0)
                                            .child(chunk_el),
                                        true,
                                        true,
                                    );
                                }
                                MathChunk::InlineMathParagraph { kind, spans } => {
                                    let is_list =
                                        matches!(kind, MathParagraphKind::ListItem { .. });
                                    let imp_key = format!("{key_prefix}:imp:{b_idx}:{c_idx}");
                                    let node = if is_settled && let Some(csig) = ctx_sig {
                                        let mut h = DefaultHasher::new();
                                        (csig, &kind, &spans, raster_gen).hash(&mut h);
                                        let imp_memo_key = match kind {
                                            MathParagraphKind::Paragraph => {
                                                format!("{imp_key}:flow")
                                            }
                                            _ => imp_key.clone(),
                                        };
                                        memo(imp_memo_key.as_str(), h.finish(), || {
                                            render_inline_math_paragraph(
                                                k,
                                                t,
                                                &kind,
                                                &spans,
                                                compact,
                                                hooks.math_scale,
                                                hooks.math_waker.as_ref(),
                                                &imp_key,
                                                &on_link,
                                            )
                                        })
                                    } else {
                                        render_inline_math_paragraph(
                                            k,
                                            t,
                                            &kind,
                                            &spans,
                                            compact,
                                            hooks.math_scale,
                                            hooks.math_waker.as_ref(),
                                            &imp_key,
                                            &on_link,
                                        )
                                    };
                                    push_child(node, is_list, is_list);
                                }
                            }
                        }
                    }
                }
            }
            return col()
                .key(format!("{key_prefix}:math-root"))
                .w_full()
                .children(children);
        }
    }

    render_plain_markdown(
        k,
        t,
        normalized,
        key_prefix,
        compact,
        streaming,
        reduce_motion,
        workspace_id,
        workspace_path,
        citations,
        external_cache,
        hooks,
    )
}

enum SourceBlock<'a> {
    Code(Option<&'a str>),
    Diff,
    Diagram,
}

/// The same header and copy action for code, diffs and Mermaid diagrams.
/// Rune owns each frame callback, so share one kit and set of handlers per document.
struct SourceFrames {
    kit: Kit,
    tokens: ThemeTokens,
    key_prefix: String,
    is_copied: Option<CopyStateCheck>,
    on_copy: Option<CopyHandler>,
}

impl SourceFrames {
    fn build(&self, card: El, kind: SourceBlock<'_>, index: usize, source: &str) -> El {
        let k = &self.kit;
        let t = &self.tokens;
        let (name, label, action, font, fill) = match kind {
            SourceBlock::Code(language) => (
                "code",
                language
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("code"),
                "Copy",
                k.ty.mono,
                t.code_bg,
            ),
            SourceBlock::Diff => ("diff", "diff", "Copy", k.ty.mono, t.code_bg),
            SourceBlock::Diagram => (
                "diagram",
                "Diagram",
                "Copy source",
                k.ty.small_medium,
                t.card_bg,
            ),
        };
        let key = format!("{}:{name}:{index}", self.key_prefix);
        let copied = self.is_copied.as_ref().is_some_and(|f| f(&key));
        let on_copy = self.on_copy.clone();
        let copy_key = key.clone();
        let source = source.to_owned();
        let copy = Button::new(if copied { "Copied" } else { action })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .icon(if copied { k.glyph.check } else { k.glyph.copy })
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                tx.copy(source.clone());
                if let Some(cb) = &on_copy {
                    cb(s, copy_key.clone(), tx);
                }
            })
            .build(k)
            .key(format!("{key}:copy"));
        let header = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .pl(12.0)
            .pr(6.0)
            .py(4.0)
            .child(
                text(label.to_owned())
                    .font(font)
                    .color(t.text_muted)
                    .min_w(0.0)
                    .grow(1.0)
                    .shrink()
                    .truncate(),
            )
            .child(copy);
        col()
            .key(key)
            .w_full()
            .min_w(0.0)
            .radius(crate::theme::layout::RADIUS_MD)
            .fill(fill)
            .border(1.0, t.border_muted)
            .border_layout()
            .clip_rounded(crate::theme::layout::RADIUS_MD)
            .child(header)
            .child(rune::el().w_full().h(1.0).fill(t.border_muted))
            .child(card)
    }
}

const TABLE_PAD_X: f32 = 10.0;
const TABLE_BORDER_TOTAL: f32 = 2.0;
const DEFAULT_TABLE_MIN_COL: f32 = 120.0;
const READABLE_COL_CONTENT_FLOOR: f32 = 72.0;
const TABLE_INLINE_CODE_SCALE: f32 = 0.9;
const TABLE_INLINE_CODE_WEIGHT: f32 = 400.0;
const TABLE_STRONG_WEIGHT: f32 = 670.0;
const TABLE_INLINE_CODE_PAD: f32 = 1.5;
const TABLE_EDGE_FADE: f32 = 24.0;

#[derive(Debug, PartialEq)]
enum TableSegment<'a> {
    Markdown(&'a str),
    Table(&'a str),
}

struct TableSplit<'a> {
    segments: Vec<TableSegment<'a>>,
    has_nested_table: bool,
}

fn md_table_options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Splits top-level GFM tables out of a Markdown chunk so each table can wrap prose within the
/// chat column's actual width while still scrolling horizontally when genuinely wider than the
/// viewport, without disabling horizontal scrolling on fenced code blocks in the same document.
fn split_table_segments(src: &str) -> Option<TableSplit<'_>> {
    if !src.contains('|') {
        return None;
    }

    let mut segments = Vec::new();
    let mut container_depth = 0usize;
    let mut table_start: Option<usize> = None;
    let mut has_nested_table = false;
    let mut has_top_level_table = false;
    let mut last = 0usize;

    for (event, range) in Parser::new_ext(src, md_table_options()).into_offset_iter() {
        match event {
            Event::Start(Tag::BlockQuote(_) | Tag::List(_) | Tag::Item) => {
                container_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_) | TagEnd::List(_) | TagEnd::Item) => {
                container_depth = container_depth.saturating_sub(1);
            }
            Event::Start(Tag::Table(_)) => {
                if container_depth == 0 {
                    table_start = Some(range.start);
                    has_top_level_table = true;
                } else {
                    has_nested_table = true;
                }
            }
            Event::End(TagEnd::Table) => {
                if container_depth == 0
                    && let Some(start) = table_start.take()
                {
                    let before = src[last..start].trim_matches(['\n', '\r']);
                    if !before.is_empty() {
                        segments.push(TableSegment::Markdown(before));
                    }
                    let table_end = range.end.max(start);
                    let table_src = src[start..table_end].trim_end_matches(['\n', '\r']);
                    if !table_src.is_empty() {
                        segments.push(TableSegment::Table(table_src));
                    }
                    last = table_end;
                }
            }
            _ => {}
        }
    }

    if !has_top_level_table && !has_nested_table {
        return None;
    }
    if has_top_level_table {
        let tail = src[last..].trim_matches(['\n', '\r']);
        if !tail.is_empty() {
            segments.push(TableSegment::Markdown(tail));
        }
    }
    Some(TableSplit {
        segments,
        has_nested_table,
    })
}

/// Gives a table that directly follows a line of text a blank line of its own.
///
/// GFM lets a table interrupt a paragraph, and models write it that way all the time ("Here are
/// the results:" and then the table), but the parser only starts one at the top of a block and
/// would show the rows as text full of pipes.
fn separate_tables(src: String) -> String {
    if !src.contains('|') || !src.contains('-') {
        return src;
    }
    let cells = |line: &str| {
        let line = line.trim();
        let line = line.strip_prefix('|').unwrap_or(line);
        let line = line
            .strip_suffix('|')
            .filter(|rest| !rest.ends_with('\\'))
            .unwrap_or(line);
        1 + line
            .char_indices()
            .filter(|&(i, c)| c == '|' && !line[..i].ends_with('\\'))
            .count()
    };
    let is_delimiter = |line: &str| {
        let line = line.trim();
        line.contains('|')
            && line.trim_matches('|').split('|').all(|cell| {
                let cell = cell.trim();
                let cell = cell.strip_prefix(':').unwrap_or(cell);
                let cell = cell.strip_suffix(':').unwrap_or(cell);
                !cell.is_empty() && cell.bytes().all(|b| b == b'-')
            })
    };

    let lines: Vec<&str> = src.split_inclusive('\n').collect();
    let mut breaks = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    let mut in_table = false;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |c| trimmed.chars().take_while(|x| *x == c).count());
        if let Some((open, len)) = fence {
            if marker == Some(open) && run >= len && trimmed.chars().all(|c| c == open) {
                fence = None;
            }
            continue;
        }
        if let Some(c) = marker
            && run >= 3
        {
            fence = Some((c, run));
            in_table = false;
            continue;
        }
        if trimmed.is_empty() {
            in_table = false;
            continue;
        }
        // A quoted table needs its marker on the blank line too; leave those alone.
        if in_table || !trimmed.contains('|') || trimmed.starts_with('>') {
            continue;
        }
        let Some(next) = lines.get(i + 1) else {
            continue;
        };
        if is_delimiter(next) && cells(next) == cells(trimmed) {
            in_table = true;
            if i > 0 && !lines[i - 1].trim().is_empty() {
                breaks.push(i);
            }
        }
    }
    if breaks.is_empty() {
        return src;
    }
    let mut out = String::with_capacity(src.len() + breaks.len());
    for (i, line) in lines.iter().enumerate() {
        if breaks.contains(&i) {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

fn table_has_ref_def(src: &str) -> bool {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for line in src.split_inclusive('\n') {
        lines.push((offset, line));
        offset += line.len();
    }
    md_has_link_ref_def(&lines)
}

fn measure_table_cell_widths(
    cell_text: &str,
    spans: &[Span],
    span_styles: &[rune::text::SpanStyle],
    font: TextStyle,
    code_pad: f32,
) -> (f32, f32) {
    if cell_text.is_empty() {
        return (0.0, 0.0);
    }
    let (min_w, max_w) = if span_styles.is_empty() {
        rune::text::content_widths(cell_text, spans, font)
    } else {
        rune::text::content_widths_styled(
            cell_text,
            spans,
            span_styles,
            font,
            rune::text::RichLayoutOptions::default(),
        )
    };
    (min_w + code_pad + 0.01, max_w + code_pad + 0.01)
}

/// Computes `(min_table_width, col_min_cap)` for a GFM table so prose columns wrap down to a
/// readable floor while long unbreakable words/code tokens and wide multi-column tables stay
/// intact inside a horizontal scroll container instead of clipping.
fn measure_table_widths(table_src: &str, body_font: TextStyle, streaming: bool) -> (f32, f32) {
    let tnum = |f: TextStyle| {
        if f.features.is_empty() {
            TextStyle {
                features: "'tnum' 1",
                ..f
            }
        } else {
            f
        }
    };
    let head_font = tnum(TextStyle {
        weight: TABLE_STRONG_WEIGHT,
        ..body_font
    });
    let row_font = tnum(body_font);

    let mut head_cells: Vec<(f32, f32)> = Vec::new();
    let mut body_rows: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut current_row: Vec<(f32, f32)> = Vec::new();
    let mut in_head = false;
    let mut in_cell = false;
    let mut cell_text = String::new();
    let mut spans: Vec<Span> = Vec::new();
    let mut span_styles: Vec<rune::text::SpanStyle> = Vec::new();
    let mut strong_start: Option<usize> = None;
    let mut em_start: Option<usize> = None;
    let mut code_pad = 0.0_f32;
    let mut col_count = 0usize;

    for event in Parser::new_ext(table_src, md_table_options()) {
        match event {
            Event::Start(Tag::TableHead) => {
                in_head = true;
                current_row.clear();
            }
            Event::End(TagEnd::TableHead) => {
                col_count = col_count.max(current_row.len());
                head_cells = std::mem::take(&mut current_row);
                in_head = false;
            }
            Event::Start(Tag::TableRow) => {
                current_row.clear();
            }
            Event::End(TagEnd::TableRow) => {
                col_count = col_count.max(current_row.len());
                body_rows.push(std::mem::take(&mut current_row));
            }
            Event::Start(Tag::TableCell) => {
                in_cell = true;
                cell_text.clear();
                spans.clear();
                span_styles.clear();
                strong_start = None;
                em_start = None;
                code_pad = 0.0;
            }
            Event::End(TagEnd::TableCell) => {
                let font = if in_head { head_font } else { row_font };
                current_row.push(measure_table_cell_widths(
                    &cell_text,
                    &spans,
                    &span_styles,
                    font,
                    code_pad,
                ));
                in_cell = false;
            }
            Event::Start(Tag::Strong) if in_cell => {
                strong_start = Some(cell_text.len());
            }
            Event::End(TagEnd::Strong) if in_cell => {
                if let Some(start) = strong_start.take()
                    && cell_text.len() > start
                {
                    spans.push(Span::new(start, cell_text.len()).weight(TABLE_STRONG_WEIGHT));
                }
            }
            Event::Start(Tag::Emphasis) if in_cell => {
                em_start = Some(cell_text.len());
            }
            Event::End(TagEnd::Emphasis) if in_cell => {
                if let Some(start) = em_start.take()
                    && cell_text.len() > start
                {
                    spans.push(Span::new(start, cell_text.len()).italic());
                }
            }
            Event::Text(s) if in_cell => {
                cell_text.push_str(&s);
            }
            Event::Code(s) if in_cell => {
                let start = cell_text.len();
                cell_text.push_str(&s);
                let end = cell_text.len();
                if end > start {
                    let font_size = if in_head {
                        head_font.size
                    } else {
                        row_font.size
                    };
                    spans.push(
                        Span::new(start, end)
                            .size(font_size * TABLE_INLINE_CODE_SCALE)
                            .weight(TABLE_INLINE_CODE_WEIGHT),
                    );
                    span_styles.push(rune::text::SpanStyle::new(start, end).family(Family::Mono));
                    code_pad += 2.0 * TABLE_INLINE_CODE_PAD;
                }
            }
            Event::SoftBreak | Event::HardBreak if in_cell => {
                cell_text.push(' ');
            }
            _ => {}
        }
    }

    if col_count == 0 {
        return (0.0, DEFAULT_TABLE_MIN_COL);
    }

    let settled_rows = if streaming && !table_src.ends_with('\n') && body_rows.len() > 1 {
        &body_rows[..body_rows.len() - 1]
    } else {
        &body_rows[..]
    };

    let mut fit = vec![0.0_f32; col_count];
    let mut nat = vec![0.0_f32; col_count];
    for (j, &(min_w, max_w)) in head_cells.iter().enumerate() {
        fit[j] = fit[j].max(min_w);
        nat[j] = nat[j].max(max_w);
    }
    for row_cells in settled_rows {
        for (j, &(min_w, max_w)) in row_cells.iter().enumerate() {
            fit[j] = fit[j].max(min_w);
            nat[j] = nat[j].max(max_w);
        }
    }

    let col_min_cap = fit
        .iter()
        .copied()
        .fold(0.0_f32, f32::max)
        .max(DEFAULT_TABLE_MIN_COL);
    let content_floor_sum: f32 = fit
        .iter()
        .zip(&nat)
        .map(|(&min_w, &max_w)| min_w.max(max_w.min(READABLE_COL_CONTENT_FLOOR)))
        .sum();
    let min_table_w =
        (content_floor_sum + (col_count as f32) * (2.0 * TABLE_PAD_X) + TABLE_BORDER_TOTAL).ceil();
    (min_table_w, col_min_cap)
}

fn table_scroll_bar_style(k: &Kit, t: &ThemeTokens) -> ScrollBarStyle {
    ScrollBarStyle::from_kit(k)
        .horizontal()
        .always_visible()
        .width(4.0)
        .hover_width(6.0)
        .track_inset(4.0)
        .thumb(t.border_strong)
        .thumb_hover(t.text_muted)
}

#[allow(clippy::too_many_arguments)]
fn build_markdown_el(
    k: &Kit,
    t: &ThemeTokens,
    src: String,
    style: MarkdownStyle,
    key_prefix: &str,
    streaming: bool,
    scroll_wide: bool,
    wrap_anywhere: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: &MarkdownHooks,
    attach_source_frames: bool,
) -> El {
    let ws_id_link = workspace_id.map(Rc::<str>::from);
    let ws_path_link = workspace_path.map(Rc::<str>::from);
    let ws_id_img = ws_id_link.clone();
    let ws_path_img = ws_path_link.clone();
    let ws_path_img_decode = ws_path_link.clone();
    let ws_path_code = ws_path_link.clone();
    let citations_help = if !citations.is_empty() && src.contains(CITATION_SCHEME) {
        citations.to_vec()
    } else {
        Vec::new()
    };
    let on_citation_click = hooks.on_citation_click.clone();

    let chip_bg = k.alpha(t.elevated_bg, 0.9);
    let chip_hover_bg = t.hover;
    let chip_border = t.border;
    let chip_fg = t.text_muted;
    let chip_hover_fg = t.text_base;
    let accent = t.accent;

    // Rune's Markdown renderer discards a pending or failed picture when it draws the
    // alt text. Retain those handles on this document until it is rebuilt or unmounted.
    let pending =
        (external_cache.is_some() && src.contains("![")).then(|| Rc::new(RefCell::new(Vec::new())));
    let pending_images = pending.clone();

    let md = Markdown::new(src)
        .style(style)
        .streaming(streaming)
        .reveal(if streaming {
            crate::motion::MotionTokens::resolve(
                crate::motion::MotionStyle::default(),
                reduce_motion,
            )
            .streaming_reveal_secs()
        } else {
            0.0
        })
        .selectable(true)
        .scroll_wide(scroll_wide)
        .wrap_anywhere(wrap_anywhere)
        .code_link(t.accent, move |inline_code| {
            resolve_workspace_code_link(inline_code, ws_path_code.as_deref())
        })
        .link_style(move |dest| {
            if dest.starts_with(CITATION_SCHEME) {
                Some((
                    Span::new(0, 0)
                        .color(chip_fg)
                        .bg(chip_bg, 5.0)
                        .size(11.5)
                        .weight(500.0),
                    LinkPaint::new()
                        .color(chip_hover_fg)
                        .bg(chip_hover_bg)
                        .ring(accent, 1.0),
                ))
            } else {
                None
            }
        })
        .link_ring(move |dest| {
            if dest.starts_with(CITATION_SCHEME) {
                Some((chip_border, 1.0))
            } else {
                None
            }
        })
        .link_help(move |dest| {
            if let Some(rest) = dest.strip_prefix(CITATION_SCHEME)
                && let Ok(idx) = rest.parse::<usize>()
                && let Some(source) = citations_help.get(idx)
            {
                let display = format_source_display(
                    &source.url,
                    source.title.as_deref(),
                    source.domain.as_deref(),
                );
                return Some(if display.is_redirect {
                    display.tooltip
                } else if let Some(domain) = display.secondary {
                    format!("{} — {domain}", display.primary)
                } else {
                    display.tooltip
                });
            }
            dest.strip_prefix(WORKSPACE_FILE_SCHEME)
                .map(|p| p.to_string())
                .or_else(|| Some(dest.to_string()))
        })
        .missing_image(rune_kit::MissingImage::AltText)
        .images(move |img_src| {
            let image = decode_image_from_uri(
                img_src,
                ws_path_img_decode.as_deref(),
                external_cache.as_deref(),
            )?;
            if let Some(images) = &pending_images
                && image.size().is_none()
            {
                images.borrow_mut().push(image.clone());
            }
            Some(image)
        })
        .image_frame(move |img_el, frame| {
            let styled = fitted_image(
                img_el,
                frame.image,
                crate::theme::layout::TRANSCRIPT_MAX_WIDTH,
                420.0,
            )
            .radius(crate::theme::layout::RADIUS_MD)
            .clip_rounded(crate::theme::layout::RADIUS_MD);
            let can_open = !frame.src.trim_start().starts_with("data:")
                && (is_allowed_external_url(frame.src)
                    || resolve_safe_workspace_file_link(frame.src, ws_path_img.as_deref())
                        .is_some()
                    || resolve_safe_local_path(frame.src, ws_path_img.as_deref()).is_some());
            if !can_open {
                let label = if frame.alt.trim().is_empty() {
                    "image"
                } else {
                    frame.alt
                };
                let trigger = if let Some(fitted_w) = fitted_image_width(
                    frame.image,
                    crate::theme::layout::TRANSCRIPT_MAX_WIDTH,
                    420.0,
                ) {
                    col()
                        .w_full()
                        .min_w(0.0)
                        .max_w(fitted_w)
                        .radius(crate::theme::layout::RADIUS_MD)
                        .clip_rounded(crate::theme::layout::RADIUS_MD)
                        .child(styled)
                } else {
                    styled
                };
                return col().w_full().min_w(0.0).items_center().child(
                    super::image_preview::expandable(trigger, frame.image, label),
                );
            }
            let src_open = frame.src.to_string();
            let ws_id = ws_id_img.clone();
            let ws_path = ws_path_img.clone();
            styled
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut AppState| {
                    dispatch_link_action(
                        s,
                        &src_open,
                        ws_id.as_deref(),
                        ws_path.as_deref(),
                        None,
                        None,
                    );
                })
        })
        .on_link_tx(move |s: &mut AppState, url, tx| {
            dispatch_link_action(
                s,
                url,
                ws_id_link.as_deref(),
                ws_path_link.as_deref(),
                on_citation_click.as_deref(),
                Some(tx),
            );
        });
    let md = if attach_source_frames {
        let frames = Rc::new(SourceFrames {
            kit: k.clone(),
            tokens: *t,
            key_prefix: key_prefix.to_owned(),
            is_copied: hooks.is_copied.clone(),
            on_copy: hooks.on_copy.clone(),
        });
        let code = frames.clone();
        let diff = frames.clone();
        md.code_frame(move |card, frame| {
            code.build(
                card,
                SourceBlock::Code(frame.language),
                frame.index,
                frame.source,
            )
        })
        .diff_frame(move |card, frame| {
            diff.build(card, SourceBlock::Diff, frame.index, frame.source)
        })
        .diagram_frame(move |card, frame| {
            frames.build(card, SourceBlock::Diagram, frame.index, frame.source)
        })
    } else {
        md
    };

    let doc = md.build(k);
    if let Some(pending) = pending
        && !pending.borrow().is_empty()
    {
        return doc.data(pending.take());
    }
    doc
}

#[allow(clippy::too_many_arguments)]
fn desktop_markdown_chunk(
    k: &Kit,
    t: &ThemeTokens,
    normalized: String,
    key_prefix: &str,
    compact: bool,
    streaming: bool,
    reduce_motion: bool,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    citations: &[CitationSource],
    external_cache: Option<Arc<ImageCache>>,
    hooks: &MarkdownHooks,
) -> El {
    let normalized = separate_tables(normalized);
    let style = markdown_style(k, t, compact, None);
    let body_font = markdown_body_font(k, t, compact);

    // Ordinary paragraphs have neither a fence nor indentation for a code block.
    let may_have_source = normalized.contains("```")
        || normalized.contains("~~~")
        || normalized.contains("    ")
        || normalized.contains('\t');

    if let Some(split) = split_table_segments(&normalized) {
        let has_ref_def = table_has_ref_def(&normalized);
        if !has_ref_def && !split.segments.is_empty() {
            let count = split.segments.len();
            let render_segment = |idx: usize, seg: TableSegment<'_>, prev_was_table: bool| {
                let seg_key = format!("{key_prefix}:tbl:{idx}");
                match seg {
                    TableSegment::Markdown(md_src) => {
                        let gap = if idx == 0 {
                            0.0
                        } else if prev_was_table {
                            match leading_heading_level(md_src) {
                                Some(1) => 28.0,
                                Some(2) => 24.0,
                                Some(_) => 20.0,
                                None if compact => 10.0,
                                None => 16.0,
                            }
                        } else {
                            segment_gap(idx, Some(md_src), compact)
                        };
                        let seg_scroll_wide = !(split.has_nested_table && !may_have_source);
                        build_markdown_el(
                            k,
                            t,
                            md_src.to_owned(),
                            style.clone(),
                            &seg_key,
                            streaming && idx + 1 == count,
                            seg_scroll_wide,
                            !seg_scroll_wide,
                            reduce_motion,
                            workspace_id,
                            workspace_path,
                            citations,
                            external_cache.clone(),
                            hooks,
                            may_have_source,
                        )
                        .mt(gap)
                    }
                    TableSegment::Table(table_src) => {
                        let gap = if idx == 0 {
                            0.0
                        } else if compact {
                            8.0
                        } else {
                            12.0
                        };
                        let (min_table_w, col_min_cap) = measure_table_widths(
                            table_src,
                            body_font,
                            streaming && idx + 1 == count,
                        );
                        let table_style = style
                            .clone()
                            .table_shrink(TableShrink::WidestFirst)
                            .table_min_column(col_min_cap);
                        let table_el = build_markdown_el(
                            k,
                            t,
                            table_src.to_owned(),
                            table_style,
                            &seg_key,
                            streaming && idx + 1 == count,
                            false,
                            false,
                            reduce_motion,
                            workspace_id,
                            workspace_path,
                            citations,
                            external_cache.clone(),
                            hooks,
                            false,
                        );
                        col()
                            .key(format!("{seg_key}:scroll"))
                            .w_full()
                            .min_w(0.0)
                            .scroll_x()
                            .scroll_edge_fade(TABLE_EDGE_FADE)
                            // Avoid `w_full()` (`percent(1.0)`) on the direct child of `scroll_x()`,
                            // which Rune rewrites to `max_content` in `unwrapped_width`. Using
                            // `w_frac` keeps the child tied to the viewport width so prose wraps,
                            // while `min_w(min_table_w)` overflows into horizontal scroll when the
                            // table is genuinely wider than the viewport.
                            .child(col().w_frac(0.999999).min_w(min_table_w).child(table_el))
                            .scroll_bar_styled(table_scroll_bar_style(k, t))
                            .mt(gap)
                    }
                }
            };

            let mut iter = split.segments.into_iter();
            if count == 1
                && let Some(seg) = iter.next()
            {
                return render_segment(0, seg, false);
            }

            let mut stack = col()
                .key(format!("{key_prefix}:tables"))
                .w_full()
                .min_w(0.0);
            let mut prev_was_table = false;
            for (idx, seg) in iter.enumerate() {
                let is_table = matches!(seg, TableSegment::Table(_));
                stack = stack.child(render_segment(idx, seg, prev_was_table));
                prev_was_table = is_table;
            }
            return stack;
        }

        // Fallback for nested tables or documents with link reference definitions when no code
        // blocks require horizontal scrolling.
        if !may_have_source {
            return build_markdown_el(
                k,
                t,
                normalized,
                style,
                key_prefix,
                streaming,
                false,
                true,
                reduce_motion,
                workspace_id,
                workspace_path,
                citations,
                external_cache,
                hooks,
                false,
            );
        }
    }

    build_markdown_el(
        k,
        t,
        normalized,
        style,
        key_prefix,
        streaming,
        true,
        false,
        reduce_motion,
        workspace_id,
        workspace_path,
        citations,
        external_cache,
        hooks,
        may_have_source,
    )
}

pub(super) fn is_allowed_external_url(raw: &str) -> bool {
    url::Url::parse(raw.trim()).is_ok_and(|u| matches!(u.scheme(), "http" | "https" | "mailto"))
}

fn resolve_safe_workspace_file_link(
    url: &str,
    workspace_path: Option<&str>,
) -> Option<std::path::PathBuf> {
    let raw_file = url.strip_prefix(WORKSPACE_FILE_SCHEME)?;
    resolve_safe_local_path(raw_file, workspace_path)
}

fn dispatch_link_action(
    s: &mut AppState,
    url: &str,
    workspace_id: Option<&str>,
    workspace_path: Option<&str>,
    on_citation: Option<CitationClickRef<'_>>,
    tx: Option<&mut Tx>,
) {
    if let Some(rest) = url.strip_prefix(CITATION_SCHEME) {
        if let Ok(idx) = rest.parse::<usize>()
            && let (Some(cb), Some(tx)) = (on_citation, tx)
        {
            cb(s, idx, tx);
        }
        return;
    }

    if url.starts_with(WORKSPACE_FILE_SCHEME) {
        if let (Some(ws_id), Some(safe_path)) = (
            workspace_id,
            resolve_safe_workspace_file_link(url, workspace_path),
        ) {
            s.dispatch(Action::Native(NativeAction::LoadFilePreview {
                workspace_id: ws_id.to_string(),
                path: safe_path.to_string_lossy().into_owned(),
            }));
        }
        return;
    }

    if let Some(local_path) = resolve_safe_local_path(url, workspace_path)
        && let Some(ws_id) = workspace_id
    {
        s.dispatch(Action::Native(NativeAction::LoadFilePreview {
            workspace_id: ws_id.to_string(),
            path: local_path.to_string_lossy().into_owned(),
        }));
        return;
    }

    if is_allowed_external_url(url) {
        s.dispatch(Action::Shell(ShellAction::RequestExternalUrl(
            url.trim().to_string(),
        )));
    }
}

/// Renders the subtle hover-row `Sources` chip placed beside `Copy` to open the Sources sidebar.
pub fn citation_sources_trigger(
    k: &Kit,
    t: &ThemeTokens,
    count: usize,
    anchor_key: String,
    expanded: bool,
    cached_favicons: Vec<(String, rune::Image)>,
    on_toggle: impl Fn(&mut AppState) + 'static,
) -> Option<El> {
    if count == 0 {
        return None;
    }

    let label = format!("Sources & Plugins · {count}");
    let fg = if expanded { t.text_base } else { t.text_faint };
    let rest_fill = if expanded {
        t.pressed
    } else {
        rune::Color::TRANSPARENT
    };

    let mut chip = k.interactive_with(
        row()
            .key(anchor_key)
            .items_center()
            .gap(5.0)
            .px(6.0)
            .py(3.0)
            .radius(crate::theme::layout::RADIUS_SM)
            .fill(rest_fill)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .role("button")
            .label(label.clone())
            .help("Open sources & plugins in sidebar")
            .on_press(on_toggle),
        t.hover,
        t.pressed,
    );

    if cached_favicons.is_empty() {
        chip = chip.child(icon(&icons::GLOBE, 12.0).color(fg));
    } else {
        let mut stack = row().items_center();
        for (i, (domain, img)) in cached_favicons.into_iter().take(3).enumerate() {
            let mut tile = super::favicons::favicon_tile(k, t, &domain, 14.0, Some(img))
                .border(1.0, t.panel_bg);
            if i > 0 {
                tile = tile.ml(-4.0);
            }
            stack = stack.child(tile);
        }
        chip = chip.child(stack);
    }

    Some(chip.child(text(label).font(k.ty.small_medium).color(fg)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_markdown_and_gallery_keep_decodes_alive_and_preserve_portrait_ratio() {
        use rune::{Cx, Env, Runtime};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tall.png");
        rune::render::write_png(&path, 256, 1024, &vec![235; 256 * 1024 * 4]).unwrap();
        for (doc, streaming) in [
            ("![Portrait](tall.png)", false),
            (
                "```ui\n{\"type\":\"gallery\",\"images\":[{\"src\":\"tall.png\",\"alt\":\"Portrait\"}]}\n```",
                false,
            ),
            (
                "~~~ ui\n{\"type\":\"gallery\",\"images\":[{\"src\":\"tall.png\",\"alt\":\"Portrait\"}]}\n~~~\n\nNext",
                true,
            ),
        ] {
            let (send, recv) = std::sync::mpsc::channel();
            let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let _ = send.send(());
            });
            let cache = super::super::attachments::shared_waker_image_cache(Some(&wake)).unwrap();
            let root = dir.path().to_str().unwrap().to_owned();
            let mut rt = Runtime::new(
                (doc, root.clone(), cache.clone(), streaming),
                |s, _: &mut Cx<(&str, String, Arc<ImageCache>, bool)>| {
                    let (k, t) = crate::theme::build_kit(false, false, false);
                    col().w_full().child(desktop_markdown(
                        &k,
                        &t,
                        s.0,
                        "portrait",
                        false,
                        s.3,
                        true,
                        Some("ws"),
                        Some(&s.1),
                        &[],
                        Some(s.2.clone()),
                        MarkdownHooks::default(),
                    ))
                },
                (540.0, 900.0),
                Env::new(false, 1.0),
            );
            rt.frame(0.0);
            recv.recv_timeout(std::time::Duration::from_secs(5))
                .expect("visible image must wake the view");
            let next = decode_image_from_uri("tall.png", Some(&root), Some(&cache)).unwrap();
            assert_eq!(
                next.size(),
                Some([256, 1024]),
                "decode was cancelled: {doc}"
            );
            rt.invalidate();
            rt.frame(0.1);
            rt.settle_all();
            rt.frame(0.2);
            let picture = rt
                .elements()
                .into_iter()
                .find(|e| e.role == "image" && e.label.as_deref() == Some("Portrait"))
                .expect("rendered portrait");
            let [_, _, w, h] = picture.rect;
            assert!(
                h > 0.0 && h <= 420.0 && (4.0 * w - h).abs() <= 1.0,
                "{doc}: {w} x {h}"
            );
        }
    }

    #[test]
    fn format_source_display_hides_grounding_redirect_host_and_dedupes_domains() {
        let redirect = crate::views::chat::model::format_source_display(
            "https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQExampleToken",
            Some("9to5google.com"),
            None,
        );
        assert!(redirect.is_redirect);
        assert_eq!(redirect.primary, "9to5google.com");
        assert_eq!(redirect.secondary, None);
        assert!(!redirect.tooltip.contains("vertexaisearch"));

        let redirect_with_title = crate::views::chat::model::format_source_display(
            "https://vertexaisearch.cloud.google.com/grounding-api-redirect/AUZIYQExampleToken",
            Some("Gemini release notes"),
            Some("9to5google.com"),
        );
        assert_eq!(redirect_with_title.primary, "Gemini release notes");
        assert_eq!(
            redirect_with_title.secondary.as_deref(),
            Some("9to5google.com")
        );

        let titled = crate::views::chat::model::format_source_display(
            "https://www.docs.rs/tokio",
            Some("Tokio Docs"),
            None,
        );
        assert!(!titled.is_redirect);
        assert_eq!(titled.primary, "Tokio Docs");
        assert_eq!(titled.secondary.as_deref(), Some("docs.rs"));

        let bare = crate::views::chat::model::format_source_display(
            "https://www.example.com/post",
            Some("example.com"),
            None,
        );
        assert_eq!(bare.primary, "example.com");
        assert_eq!(bare.secondary, None);
    }

    #[test]
    fn normalize_citation_links_rewrites_matching_urls_outside_fences() {
        let citations = vec![CitationSource {
            url: "https://docs.example.com/guide".to_string(),
            title: Some("Example Guide".to_string()),
            domain: None,
        }];
        let input = "See [docs](https://docs.example.com/guide).\n```md\n[code](https://docs.example.com/guide)\n```";
        let normalized = normalize_citation_links(input, &citations);
        assert!(normalized.contains("[docs](cowork-citation:0)"));
        assert!(normalized.contains("[code](https://docs.example.com/guide)"));
    }

    #[test]
    fn resolve_workspace_code_link_accepts_relative_and_rejects_escapes() {
        let root = std::env::temp_dir().join("demo repo");
        let base = root.to_str();
        let expected = root.join("src").join("main.rs");
        assert_eq!(
            resolve_workspace_code_link("src/main.rs:42", base),
            Some(format!("cowork-file:{}", expected.display()))
        );
        assert_eq!(resolve_workspace_code_link("../../etc/passwd", base), None);
        assert_eq!(
            resolve_workspace_code_link("https://example.com/a.rs", base),
            None
        );
    }

    #[test]
    fn allowed_external_urls_restrict_schemes_to_http_https_mailto() {
        assert!(is_allowed_external_url("https://example.com/docs"));
        assert!(is_allowed_external_url("http://example.com"));
        assert!(is_allowed_external_url("mailto:support@example.com"));
        assert!(!is_allowed_external_url("data:image/png;base64,AAAA"));
        assert!(!is_allowed_external_url("file:///etc/passwd"));
        assert!(!is_allowed_external_url("javascript:alert(1)"));
    }

    #[test]
    fn workspace_file_links_require_safe_workspace_containment() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = cowork_config::canonicalize_sync(tmp.path());
        let repo = dir.join("demo repo");
        let main = repo.join("src").join("main.rs");
        std::fs::create_dir_all(main.parent().unwrap()).unwrap();
        std::fs::write(&main, "fn main() {}").unwrap();
        let base = repo.to_str();
        let link = resolve_workspace_code_link("src/main.rs:42", base).unwrap();
        assert_eq!(resolve_safe_workspace_file_link(&link, base), Some(main));
        let outside = format!("cowork-file:{}", dir.join("other.rs").display());
        assert_eq!(resolve_safe_workspace_file_link(&outside, base), None);
        assert_eq!(
            resolve_safe_workspace_file_link("cowork-file:../../other.rs", base),
            None
        );
        assert_eq!(resolve_safe_workspace_file_link(&link, None), None);
    }

    #[test]
    fn split_streaming_markdown_blocks_preserves_fences_lists_and_ref_links() {
        let doc = "Intro para.\n\n```rust\nfn a() {\n\n    1\n}\n```\n\n- one\n\n- two\n\nTail";
        let blocks = split_streaming_markdown_blocks(doc);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0], "Intro para.");
        assert!(blocks[1].starts_with("```rust") && blocks[1].ends_with("```"));
        assert!(blocks[2].contains("- one") && blocks[2].contains("- two"));
        assert_eq!(blocks[3], "Tail");

        let ref_doc = "See [docs][ref].\n\n[ref]: https://example.com\n";
        assert_eq!(split_streaming_markdown_blocks(ref_doc), vec![ref_doc]);

        // List-item-line and 4-space list-nested code fences must not split mid-fence.
        let list_fence = "Intro\n\n- ```rust\n  fn a() {}\n\nfn b() {}\n  ```\n\nTail";
        let lf_blocks = split_streaming_markdown_blocks(list_fence);
        assert_eq!(lf_blocks.len(), 3);
        assert_eq!(lf_blocks[0], "Intro");
        assert!(lf_blocks[1].contains("fn a()") && lf_blocks[1].contains("fn b()"));
        assert_eq!(lf_blocks[2], "Tail");

        let nested_fence = "10. Steps:\n\n    ```rust\n    fn a() {}\n\nfn b() {}\n    ```\n\nDone";
        let nf_blocks = split_streaming_markdown_blocks(nested_fence);
        assert_eq!(nf_blocks.len(), 2);
        assert!(nf_blocks[0].contains("fn a()") && nf_blocks[0].contains("fn b()"));
        assert_eq!(nf_blocks[1], "Done");

        // Indented, blockquoted, and multi-line link reference definitions keep doc whole.
        let multi_ref = "See [multi\nline].\n\n[multi\nline]: https://example.com\n";
        assert_eq!(split_streaming_markdown_blocks(multi_ref), vec![multi_ref]);

        let quoted_ref = "> [r]: https://example.com\n\nSee [docs][r].\n";
        assert_eq!(
            split_streaming_markdown_blocks(quoted_ref),
            vec![quoted_ref]
        );

        let list_ref = "- item\n\n    [r]: https://example.com\n\nSee [docs][r].\n";
        assert_eq!(split_streaming_markdown_blocks(list_ref), vec![list_ref]);
    }

    #[test]
    fn narrow_source_frames_keep_copy_actions_inside_their_headers() {
        use rune::{Cx, Env, Runtime};
        let long_language = "language".repeat(12);
        for (doc, kind) in [
            (format!("~~~{long_language}\nlet message = 1;\n~~~"), "code"),
            ("    indented source\n".to_owned(), "code"),
            ("```diff\n-removed\n+added\n```".to_owned(), "diff"),
            (
                "```mermaid\nflowchart LR\nA --> B\n```".to_owned(),
                "diagram",
            ),
        ] {
            let mut rt = Runtime::new(
                doc,
                |s, _: &mut Cx<String>| {
                    let (k, t) = crate::theme::build_kit(true, false, false);
                    col().w_full().child(desktop_markdown(
                        &k,
                        &t,
                        s,
                        "snippet",
                        true,
                        false,
                        true,
                        None,
                        None,
                        &[],
                        None,
                        MarkdownHooks::default(),
                    ))
                },
                (248.0, 520.0),
                Env::new(true, 1.5),
            );
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.016);
            let key = format!("snippet:{kind}:0:copy");
            let [x, _, w, h] = rt
                .presented(&key)
                .unwrap_or_else(|| panic!("missing {key} in {}", rt.state))
                .0;
            assert!(
                x >= 0.0 && x + w <= 248.5 && w > 40.0 && h >= 20.0,
                "{kind}: copy at {x} ({w} x {h})"
            );
        }
    }

    #[test]
    fn streaming_ui_updates_the_tail_copy_feedback_and_replaced_cards() {
        use rune::{Cx, Env, Runtime};
        #[derive(Default)]
        struct Reply {
            body: String,
            copied: Option<String>,
            done: bool,
        }
        let mut rt = Runtime::new(
            Reply {
                body: "~~~ ui\n".to_owned(),
                ..Default::default()
            },
            |s, _: &mut Cx<Reply>| {
                let (k, t) = crate::theme::build_kit(false, false, false);
                let copied = s.copied.clone();
                let hooks = MarkdownHooks {
                    is_copied: Some(Rc::new(move |key| copied.as_deref() == Some(key))),
                    active_copied_key: s.copied.clone(),
                    ..Default::default()
                };
                desktop_markdown(
                    &k,
                    &t,
                    &s.body,
                    "reply",
                    false,
                    !s.done,
                    true,
                    None,
                    None,
                    &[],
                    None,
                    hooks,
                )
            },
            (480.0, 750.0),
            Env::new(false, 1.0),
        );
        let refresh = |rt: &mut Runtime<Reply>| {
            rt.invalidate();
            rt.frame(0.0);
            rt.settle_all();
            rt.frame(0.016);
            rt.elements()
                .into_iter()
                .filter(|e| !e.exiting)
                .filter_map(|e| e.text)
                .collect::<Vec<_>>()
        };
        assert!(
            refresh(&mut rt)
                .iter()
                .any(|t| t.contains("Preparing preview"))
        );
        let card = serde_json::json!({
            "type": "card", "title": "Draft", "body": "```rust\nfn ready() {}\n```"
        });
        rt.state.body.push_str(&format!("{card}\n~~~\n\nProgress"));
        let displayed = refresh(&mut rt);
        assert!(displayed.iter().any(|t| t == "Draft"));
        assert!(rt.find("reply:ui:0:complete").is_some());
        rt.state.body.push_str(" continues");
        let updated = refresh(&mut rt);
        assert!(updated.iter().any(|t| t == "Progress continues"));
        assert!(updated.iter().any(|t| t == "Copy"));
        rt.state.copied = Some("reply:ui:0:card-body:code:0".into());
        assert!(refresh(&mut rt).iter().any(|t| t == "Copied"));
        rt.state.body = rt.state.body.replace("Draft", "Ready");
        let replaced = refresh(&mut rt);
        assert!(replaced.iter().any(|t| t == "Ready"));
        assert!(!replaced.iter().any(|t| t == "Draft"));
        rt.state.done = true;
        assert!(refresh(&mut rt).iter().any(|t| t == "Ready"));
        assert!(rt.find("reply:ui:0:complete").is_none());
    }

    #[test]
    fn desktop_markdown_caps_mutual_genui_card_recursion_depth() {
        let mut inner = "leaf".to_string();
        for depth in 0..12 {
            let spec = serde_json::json!({
                "type": "card",
                "title": format!("Level {depth}"),
                "body": inner,
            });
            inner = format!("```ui\n{spec}\n```");
        }
        let (kit, tokens) = crate::theme::build_kit(false, false, false);
        let _el = desktop_markdown(
            &kit,
            &tokens,
            &inner,
            "deep-genui",
            false,
            false,
            true,
            None,
            None,
            &[],
            None,
            MarkdownHooks::default(),
        );
    }

    fn render_table_runtime(doc: &str, width: f32, dark: bool) -> rune::Runtime<(String, bool)> {
        use rune::{Cx, Env, Runtime};
        let mut rt = Runtime::new(
            (doc.to_owned(), dark),
            |s, _: &mut Cx<(String, bool)>| {
                let (k, t) = crate::theme::build_kit(s.1, false, false);
                col().w_full().child(desktop_markdown(
                    &k,
                    &t,
                    &s.0,
                    "tbl-test",
                    false,
                    false,
                    true,
                    None,
                    None,
                    &[],
                    None,
                    MarkdownHooks::default(),
                ))
            },
            (width, 900.0),
            Env::new(dark, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.016);
        rt
    }

    #[test]
    fn three_column_prose_table_wraps_within_chat_width_without_clipping() {
        let doc = concat!(
            "Here is the breakdown:\n\n",
            "| Layer | Responsibility | What \"Good\" Looks Like |\n",
            "| :--- | :---: | ---: |\n",
            "| **Sandbox** | Process and filesystem isolation | Isolated local VM/container with explicit read-only mounts and clear egress controls |\n",
            "| **Permissions** | Runtime approval boundaries | Least-privilege by construction with concise, human-readable prompts for risky actions |\n",
            "| **Memory** | Context isolation | Separate working contexts per thread and task so stale notes never pollute active runs |\n",
            "| **Tools** | External integration | Standardized tool protocol with typed schemas, retries, and clean error reporting |\n",
            "| **Orchestration** | Multi-agent planning | A coordinator decomposes work cleanly and verifies each subagent result before merging |\n\n",
            "## Next Steps\n\n",
            "Keep checking boundaries."
        );

        for (width, dark) in [(768.0, false), (768.0, true), (520.0, true)] {
            let rt = render_table_runtime(doc, width, dark);
            let elements = rt.elements();
            let table = elements
                .iter()
                .find(|e| e.role == "table")
                .unwrap_or_else(|| panic!("missing table at width={width} dark={dark}"));
            assert!(
                table.rect[0] >= -0.5 && table.rect[0] + table.rect[2] <= width + 0.5,
                "table overflows width={width} dark={dark}: {:?}",
                table.rect
            );

            let scroll_vp = elements
                .iter()
                .find(|e| e.key.as_deref() == Some("tbl-test:tbl:1:scroll"))
                .expect("table scroll viewport");
            assert_eq!(scroll_vp.scroll_axes, [true, false]);
            let overflow_x = table.rect[2] - scroll_vp.rect[2];
            assert!(
                overflow_x <= 0.5,
                "3-column prose table should wrap instead of scrolling at width={width} dark={dark}: overflow_x={overflow_x}, table={:?}, vp={:?}",
                table.rect,
                scroll_vp.rect
            );

            let header = elements
                .iter()
                .find(|e| e.role == "columnheader" && e.key.as_deref() == Some("c2"))
                .expect("third column header");
            let body_cell = elements
                .iter()
                .find(|e| {
                    e.role == "cell" && e.key.as_deref() == Some("c2") && e.rect[1] > header.rect[1]
                })
                .expect("third column body cell");
            assert!(
                body_cell.rect[0] + body_cell.rect[2] <= width + 0.5,
                "col 3 clipped at width={width} dark={dark}: {:?}",
                body_cell.rect
            );
            assert!(
                (body_cell.visible[2] - body_cell.rect[2]).abs() <= 0.5,
                "col 3 should be fully visible at width={width} dark={dark}: visible={:?} rect={:?}",
                body_cell.visible,
                body_cell.rect
            );
            assert!(
                body_cell.rect[3] > header.rect[3] * 1.35,
                "col 3 prose should wrap across lines at width={width} dark={dark}: body={:?} header={:?}",
                body_cell.rect,
                header.rect
            );

            // Alignment is preserved across header/body cells and heading gap follows the table.
            let c0_hdr_text = elements
                .iter()
                .find(|e| e.text.as_deref() == Some("Layer"))
                .expect("col 0 header text");
            let c0_hdr = elements
                .iter()
                .find(|e| e.role == "columnheader" && e.key.as_deref() == Some("c0"))
                .expect("col 0 header");
            let c1_hdr_text = elements
                .iter()
                .find(|e| e.text.as_deref() == Some("Responsibility"))
                .expect("col 1 header text");
            let c1_hdr = elements
                .iter()
                .find(|e| e.role == "columnheader" && e.key.as_deref() == Some("c1"))
                .expect("col 1 header");
            let c2_hdr_text = elements
                .iter()
                .find(|e| e.text.as_deref() == Some("What \"Good\" Looks Like"))
                .expect("col 2 header text");
            let left_gap = c0_hdr_text.rect[0] - c0_hdr.rect[0];
            assert!(
                (left_gap - TABLE_PAD_X).abs() <= 1.0,
                "left-aligned col 0 should hug left padding: {left_gap}"
            );
            let center_left = c1_hdr_text.rect[0] - c1_hdr.rect[0];
            let center_right =
                (c1_hdr.rect[0] + c1_hdr.rect[2]) - (c1_hdr_text.rect[0] + c1_hdr_text.rect[2]);
            assert!(
                (center_left - center_right).abs() <= 2.0,
                "center-aligned col 1 should be balanced: left={center_left} right={center_right}"
            );
            let right_gap =
                (header.rect[0] + header.rect[2]) - (c2_hdr_text.rect[0] + c2_hdr_text.rect[2]);
            assert!(
                (right_gap - TABLE_PAD_X).abs() <= 1.0,
                "right-aligned col 2 should hug right padding: {right_gap}"
            );
            assert!(
                elements
                    .iter()
                    .any(|e| e.text.as_deref() == Some("Next Steps"))
            );
        }

        // Dynamic viewport resize re-wraps without stale fixed width state.
        let mut rt = render_table_runtime(doc, 768.0, false);
        rt.set_viewport((480.0, 900.0), 1.0);
        rt.frame(0.016);
        rt.settle_all();
        rt.frame(0.032);
        let resized_els = rt.elements();
        let resized_tbl = resized_els
            .iter()
            .find(|e| e.role == "table")
            .expect("resized table");
        assert!(
            resized_tbl.rect[2] <= 480.5,
            "table re-wraps when viewport shrinks to 480: {:?}",
            resized_tbl.rect
        );
    }

    #[test]
    fn five_column_prose_table_fits_inside_chat_column_without_clipping() {
        let doc = concat!(
            "| Area | Owner | Status | Priority | Summary |\n",
            "| --- | --- | --- | --- | --- |\n",
            "| Sandbox | Core | Ready | High | Runs commands in an isolated environment with explicit mounts |\n",
            "| Tooling | Infra | Active | Medium | Exposes typed schemas and clear diagnostics for each call |\n"
        );
        let rt = render_table_runtime(doc, 768.0, true);
        let els = rt.elements();
        let tbl = els
            .iter()
            .find(|e| e.role == "table")
            .expect("5-column table");
        assert!(
            tbl.rect[2] <= 768.5,
            "5-column prose table should wrap inside 768px chat column: {:?}",
            tbl.rect
        );
        let last_cell = els
            .iter()
            .find(|e| e.role == "cell" && e.key.as_deref() == Some("c4"))
            .expect("5th column cell");
        assert!(
            last_cell.rect[0] + last_cell.rect[2] <= 768.5
                && (last_cell.visible[2] - last_cell.rect[2]).abs() <= 1.0,
            "5th column cell should not clip: rect={:?} visible={:?}",
            last_cell.rect,
            last_cell.visible
        );
    }

    #[test]
    fn wide_table_and_unbreakable_code_token_scroll_horizontally() {
        let eight_col = concat!(
            "| Col One | Col Two | Col Three | Col Four | Col Five | Col Six | Col Seven | Col Eight |\n",
            "| --- | --- | --- | --- | --- | --- | --- | --- |\n",
            "| Alpha value | Beta value | Gamma value | Delta value | Epsilon value | Zeta value | Eta value | Theta value |\n"
        );
        let rt_wide = render_table_runtime(eight_col, 600.0, true);
        let wide_els = rt_wide.elements();
        let wide_vp = wide_els
            .iter()
            .find(|e| e.key.as_deref() == Some("tbl-test:tbl:0:scroll"))
            .expect("wide table scroll viewport");
        let wide_tbl = wide_els
            .iter()
            .find(|e| e.role == "table")
            .expect("wide table");
        assert_eq!(wide_vp.scroll_axes, [true, false]);
        assert!(
            wide_vp.rect[2] <= 600.5,
            "viewport stays bounded: {:?}",
            wide_vp.rect
        );
        assert!(
            wide_tbl.rect[2] > 650.0,
            "8-column table preserves readable width and overflows viewport: {:?}",
            wide_tbl.rect
        );
        let thumb = wide_els
            .iter()
            .find(|e| e.key.as_deref() == Some("thumb"))
            .expect("horizontal scrollbar thumb");
        assert!(
            thumb.rect[2] > 10.0 && thumb.opacity > 0.5,
            "overflowing wide table shows horizontal scrollbar thumb: rect={:?} opacity={}",
            thumb.rect,
            thumb.opacity
        );

        let long_token = "very_long_namespace::extremely_long_configuration_identifier_without_breaks_1234567890";
        let code_doc = format!(
            "| Key | Notes | Symbol |\n| --- | --- | --- |\n| `a` | Short note | `{long_token}` |\n"
        );
        let rt_code = render_table_runtime(&code_doc, 480.0, false);
        let code_els = rt_code.elements();
        let code_vp = code_els
            .iter()
            .find(|e| e.key.as_deref() == Some("tbl-test:tbl:0:scroll"))
            .expect("code table scroll viewport");
        let code_tbl = code_els
            .iter()
            .find(|e| e.role == "table")
            .expect("code table");
        assert_eq!(code_vp.scroll_axes, [true, false]);
        assert!(
            code_vp.rect[2] <= 480.5 && code_tbl.rect[2] > 500.0,
            "unbreakable code token scrolls instead of hard clipping: vp={:?} tbl={:?}",
            code_vp.rect,
            code_tbl.rect
        );
        let sym_cell = code_els
            .iter()
            .find(|e| e.role == "cell" && e.key.as_deref() == Some("c2"))
            .expect("symbol cell");
        assert!(
            sym_cell.rect[2] > 300.0,
            "symbol column keeps room for the unbreakable token: {:?}",
            sym_cell.rect
        );
    }

    #[test]
    fn small_table_and_code_block_coexist_cleanly() {
        let doc = concat!(
            "| Key | Val |\n",
            "| --- | --- |\n",
            "| *mode* | **fast** |\n\n",
            "```rust\n",
            "let very_long_line = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\";\n",
            "```\n"
        );
        let rt = render_table_runtime(doc, 768.0, false);
        let els = rt.elements();
        let tbl = els.iter().find(|e| e.role == "table").expect("small table");
        assert!(
            tbl.rect[2] < 300.0,
            "small table stays compact: {:?}",
            tbl.rect
        );
        let vp = els
            .iter()
            .find(|e| e.key.as_deref() == Some("tbl-test:tbl:0:scroll"))
            .expect("small table viewport");
        assert!(
            tbl.rect[2] <= vp.rect[2] + 0.5,
            "small table does not overflow viewport: tbl={:?} vp={:?}",
            tbl.rect,
            vp.rect
        );
        assert!(
            els.iter()
                .any(|e| e.key.as_deref() == Some("tbl-test:tbl:1:code:0:copy")),
            "fenced code block keeps its copy header beside a split table"
        );
    }

    #[test]
    fn a_table_may_directly_follow_text() {
        let table = "| A | B |\n|---|:-:|\n| 1 | 2 |";
        let src = separate_tables(format!("Intro\nHere it is:\n{table}\n\nOutro"));
        let split = split_table_segments(&src).expect("table detected");
        assert_eq!(
            split.segments,
            vec![
                TableSegment::Markdown("Intro\nHere it is:"),
                TableSegment::Table(table),
                TableSegment::Markdown("Outro"),
            ]
        );
        let bare = separate_tables("Results\nA | B\n--- | ---\n1 | 2".into());
        assert_eq!(bare, "Results\n\nA | B\n--- | ---\n1 | 2");
        let listed = separate_tables("- Item\n  | A | B |\n  | --- | --- |\n  | 1 | 2 |\n".into());
        assert!(split_table_segments(&listed).is_some_and(|split| split.has_nested_table));

        for unchanged in [
            format!("Intro\n\n{table}"),
            table.to_owned(),
            format!("```md\nIntro\n{table}\n```"),
            format!("~~~\n```\nIntro\n{table}\n~~~"),
            format!("{table}\n|---|---|\n| 3 | 4 |"),
            "a | b\nc | d".to_owned(),
            "Either a | b | c\n--- | ---".to_owned(),
            "Heading | x\n---".to_owned(),
        ] {
            assert_eq!(separate_tables(unchanged.clone()), unchanged);
        }
    }

    #[test]
    fn split_table_segments_handles_top_level_and_nested_tables() {
        let nested = "- Item\n\n  | A | B |\n  | --- | --- |\n  | 1 | 2 |\n";
        let split_nested = split_table_segments(nested).expect("nested table detected");
        assert!(split_nested.has_nested_table);
        assert!(split_nested.segments.is_empty());

        let doc = "Intro\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nOutro";
        let split = split_table_segments(doc).expect("top-level table detected");
        assert!(!split.has_nested_table);
        assert_eq!(split.segments.len(), 3);
        assert_eq!(split.segments[0], TableSegment::Markdown("Intro"));
        assert_eq!(
            split.segments[1],
            TableSegment::Table("| A | B |\n| --- | --- |\n| 1 | 2 |")
        );
        assert_eq!(split.segments[2], TableSegment::Markdown("Outro"));

        let fenced = "```md\n| not | a | table |\n| --- | --- | --- |\n| 1 | 2 | 3 |\n```";
        assert!(split_table_segments(fenced).is_none());
    }
}
