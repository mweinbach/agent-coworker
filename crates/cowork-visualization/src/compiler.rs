//! Streaming-tolerant JSX/TSX compiler for inline GenUI (` ```ui `) blocks.
//!
//! Uses `oxc_parser`, `oxc_semantic`, `oxc_transformer` (classic JSX pragma `__h` / `__Frag`,
//! TypeScript stripping enabled), and `oxc_codegen`. Supports:
//! - Bare JSX (`<Card>...</Card>`)
//! - Script + trailing or interleaved JSX statements (with or without semicolons)
//! - Top-level `return (...)`
//! - `export default function App() { ... }` or a standalone `function App() { ... }`
//! - Streaming auto-closing of open JSX tags, expressions, and delimiters while `complete == false`

use std::path::Path;

use cowork_protocol::genui::{CompiledUiProgram, MAX_GENUI_SOURCE_BYTES};
use oxc_allocator::Allocator;
use oxc_ast::{
    AstKind,
    ast::{ImportDeclaration, ImportDeclarationSpecifier, Statement},
};
use oxc_codegen::Codegen;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType};
use oxc_transformer::{JsxRuntime, TransformOptions, Transformer};
use sha2::{Digest, Sha256};

/// Compiles a GenUI JSX/TSX block into a plain JavaScript module declaring `__CoworkGenUi`.
/// When `complete == false`, attempts to repair/auto-close the streaming prefix before compiling.
pub fn compile(source: &str, complete: bool) -> Result<CompiledUiProgram, String> {
    if source.len() > MAX_GENUI_SOURCE_BYTES {
        return Err(format!(
            "UI block exceeds {MAX_GENUI_SOURCE_BYTES} UTF-8 bytes"
        ));
    }
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err("UI block is empty".into());
    }
    let source_hash = data_encoding::HEXLOWER.encode(&Sha256::digest(source.as_bytes()));

    if complete {
        let code = compile_candidate(trimmed)?;
        return Ok(CompiledUiProgram {
            code,
            source_hash,
            complete: true,
        });
    }

    let mut last_err = String::from("Incomplete UI block");
    for candidate in repair_streaming_source(source) {
        let candidate = candidate.trim();
        if candidate.is_empty() {
            continue;
        }
        match compile_candidate(candidate) {
            Ok(code) => {
                return Ok(CompiledUiProgram {
                    code,
                    source_hash,
                    complete: false,
                });
            }
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Context {
    JsBrace,
    JsParen,
    JsBracket,
    JsxTag { name: String },
    JsxExpr { open_brace: usize },
    TemplateExpr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Js,
    JsxChildren,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Start,
    ExprOp,
    ExprEnd,
    KeywordExpr,
    Newline,
}

/// Generates progressively safer repaired JSX/TSX candidates for an in-flight streaming block.
pub fn repair_streaming_source(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<Context> = Vec::new();
    let mut mode = Mode::Js;
    let mut prev = TokenKind::Start;
    let mut last_safe_ends: Vec<(usize, Vec<Context>)> = Vec::new();

    // Active unfinished construct markers when EOF hits mid-token.
    let mut active_line_comment = false;
    let mut active_block_comment: Option<usize> = None;
    let mut active_string: Option<(u8, usize)> = None;
    let mut active_template: Option<usize> = None;
    let mut active_tag_open: Option<usize> = None;
    let mut active_tag_close: Option<usize> = None;

    // Remember the start offset and name of enclosing JSX start tags when scanning `{attr}` expressions.
    let mut tag_open_stack: Vec<(usize, String)> = Vec::new();
    let mut current_tag_name = String::new();
    let mut reading_tag_name = false;
    let mut attr_quote: Option<u8> = None;

    let mut in_template_text = false;
    let mut template_start_stack: Vec<usize> = Vec::new();

    // Where the unfinished start tag could be cut short and still show the rows it has so far:
    // the offset, and what closes the tag from there.
    let mut partial_tag: Option<(usize, &'static str)> = None;

    let push_safe = |ends: &mut Vec<(usize, Vec<Context>)>, pos: usize, st: &[Context]| {
        if ends.last().is_none_or(|(p, _)| *p != pos) {
            ends.push((pos, st.to_vec()));
            if ends.len() > 8 {
                ends.remove(0);
            }
        }
    };

    while i < len {
        let b = bytes[i];

        if active_line_comment {
            if b == b'\n' || b == b'\r' {
                active_line_comment = false;
                if mode == Mode::Js && prev == TokenKind::ExprEnd && is_stmt_boundary(&stack) {
                    push_safe(&mut last_safe_ends, i, &stack);
                }
            }
            i += 1;
            continue;
        }

        if active_block_comment.is_some() {
            if b == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                active_block_comment = None;
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }

        if let Some((q, _)) = active_string {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == q {
                active_string = None;
                prev = TokenKind::ExprEnd;
            }
            i += 1;
            continue;
        }

        if in_template_text {
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == b'`' {
                in_template_text = false;
                template_start_stack.pop();
                active_template = template_start_stack.last().copied();
                prev = TokenKind::ExprEnd;
                i += 1;
                continue;
            }
            if b == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                in_template_text = false;
                stack.push(Context::TemplateExpr);
                prev = TokenKind::ExprOp;
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }

        if active_tag_close.is_some() {
            if b == b'>' {
                active_tag_close = None;
                while let Some(top) = stack.pop() {
                    if matches!(top, Context::JsxTag { .. }) {
                        break;
                    }
                }
                mode = if matches!(stack.last(), Some(Context::JsxTag { .. })) {
                    Mode::JsxChildren
                } else {
                    Mode::Js
                };
                prev = TokenKind::ExprEnd;
                if mode == Mode::Js && is_stmt_boundary(&stack) {
                    push_safe(&mut last_safe_ends, i + 1, &stack);
                }
            }
            i += 1;
            continue;
        }

        if let Some(open_lt) = active_tag_open {
            if let Some(q) = attr_quote {
                if b == q {
                    attr_quote = None;
                }
                i += 1;
                continue;
            }
            if reading_tag_name {
                if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'$') {
                    current_tag_name.push(b as char);
                    i += 1;
                    continue;
                }
                reading_tag_name = false;
            }
            match b {
                b'"' | b'\'' => {
                    attr_quote = Some(b);
                    i += 1;
                }
                b'{' => {
                    if tag_open_stack.is_empty()
                        && partial_tag.is_some_and(|(pos, _)| pos < open_lt)
                    {
                        partial_tag = None;
                    }
                    tag_open_stack.push((open_lt, std::mem::take(&mut current_tag_name)));
                    active_tag_open = None;
                    stack.push(Context::JsxExpr { open_brace: i });
                    mode = Mode::Js;
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                b'/' if i + 1 < len && bytes[i + 1] == b'>' => {
                    active_tag_open = None;
                    current_tag_name.clear();
                    mode = if matches!(stack.last(), Some(Context::JsxTag { .. })) {
                        Mode::JsxChildren
                    } else {
                        Mode::Js
                    };
                    prev = TokenKind::ExprEnd;
                    if mode == Mode::Js && is_stmt_boundary(&stack) {
                        push_safe(&mut last_safe_ends, i + 2, &stack);
                    }
                    i += 2;
                }
                b'>' => {
                    let name = std::mem::take(&mut current_tag_name);
                    active_tag_open = None;
                    stack.push(Context::JsxTag { name });
                    mode = Mode::JsxChildren;
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            }
            continue;
        }

        match mode {
            Mode::JsxChildren => match b {
                b'<' if i + 1 < len && bytes[i + 1] == b'/' => {
                    active_tag_close = Some(i);
                    i += 2;
                }
                b'<' => {
                    active_tag_open = Some(i);
                    current_tag_name.clear();
                    reading_tag_name = true;
                    attr_quote = None;
                    i += 1;
                }
                b'{' => {
                    stack.push(Context::JsxExpr { open_brace: i });
                    mode = Mode::Js;
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                _ => {
                    i += 1;
                }
            },
            Mode::Js => match b {
                b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                    active_line_comment = true;
                    i += 2;
                }
                b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                    active_block_comment = Some(i);
                    i += 2;
                }
                b'/' if let Some(end) = regex_literal_end(src, i, prev) => {
                    prev = TokenKind::ExprEnd;
                    i = end;
                }
                b'"' | b'\'' => {
                    active_string = Some((b, i));
                    i += 1;
                }
                b'`' => {
                    in_template_text = true;
                    template_start_stack.push(i);
                    active_template = Some(i);
                    i += 1;
                }
                b'<' if can_start_jsx(prev, src, i) => {
                    active_tag_open = Some(i);
                    current_tag_name.clear();
                    reading_tag_name = true;
                    attr_quote = None;
                    i += 1;
                }
                b'{' => {
                    stack.push(Context::JsBrace);
                    prev = TokenKind::Start;
                    i += 1;
                }
                b'(' => {
                    stack.push(Context::JsParen);
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                b'[' => {
                    stack.push(Context::JsBracket);
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                b'}' => {
                    match stack.pop() {
                        Some(Context::JsxExpr { .. }) => {
                            if tag_open_stack.len() == 1 && partial_tag.is_some() {
                                partial_tag = Some((i + 1, " />"));
                            }
                            if let Some((open_lt, saved_name)) = tag_open_stack.pop() {
                                active_tag_open = Some(open_lt);
                                current_tag_name = saved_name;
                                reading_tag_name = false;
                            } else {
                                mode = Mode::JsxChildren;
                            }
                        }
                        Some(Context::TemplateExpr) => {
                            in_template_text = true;
                        }
                        Some(Context::JsBrace) => {
                            prev = TokenKind::ExprEnd;
                            if in_growing_list(src, &stack, &tag_open_stack) {
                                partial_tag = Some((i + 1, "]} />"));
                            }
                            if is_stmt_boundary(&stack) {
                                push_safe(&mut last_safe_ends, i + 1, &stack);
                            }
                        }
                        Some(other) => {
                            stack.push(other);
                            break;
                        }
                        None => break,
                    }
                    i += 1;
                }
                b')' => {
                    if matches!(stack.last(), Some(Context::JsParen)) {
                        stack.pop();
                        prev = TokenKind::ExprEnd;
                    }
                    i += 1;
                }
                b']' => {
                    if matches!(stack.last(), Some(Context::JsBracket)) {
                        stack.pop();
                        prev = TokenKind::ExprEnd;
                        if in_growing_list(src, &stack, &tag_open_stack) {
                            partial_tag = Some((i + 1, "]} />"));
                        }
                    }
                    i += 1;
                }
                b',' => {
                    if prev == TokenKind::ExprEnd && in_growing_list(src, &stack, &tag_open_stack) {
                        partial_tag = Some((i, "]} />"));
                    }
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                b';' => {
                    prev = TokenKind::Start;
                    if is_stmt_boundary(&stack) {
                        push_safe(&mut last_safe_ends, i + 1, &stack);
                    }
                    i += 1;
                }
                b'\n' | b'\r' => {
                    if prev == TokenKind::ExprEnd && is_stmt_boundary(&stack) {
                        push_safe(&mut last_safe_ends, i, &stack);
                    }
                    if !matches!(prev, TokenKind::ExprOp | TokenKind::KeywordExpr) {
                        prev = TokenKind::Newline;
                    }
                    i += 1;
                }
                b' ' | b'\t' | 0x0b | 0x0c => {
                    i += 1;
                }
                b'=' if i + 1 < len && bytes[i + 1] == b'>' => {
                    prev = TokenKind::ExprOp;
                    i += 2;
                }
                b'=' | b':' | b'?' | b'!' | b'&' | b'|' | b'+' | b'-' | b'*' | b'/' | b'%'
                | b'^' | b'~' | b'<' | b'>' => {
                    prev = TokenKind::ExprOp;
                    i += 1;
                }
                b if is_ident_start(b) => {
                    let start = i;
                    i += 1;
                    while i < len && is_ident_continue(bytes[i]) {
                        i += 1;
                    }
                    let word = &src[start..i];
                    prev = if matches!(
                        word,
                        "return"
                            | "case"
                            | "yield"
                            | "await"
                            | "of"
                            | "in"
                            | "else"
                            | "throw"
                            | "typeof"
                            | "void"
                            | "delete"
                            | "new"
                            | "default"
                    ) {
                        TokenKind::KeywordExpr
                    } else {
                        TokenKind::ExprEnd
                    };
                }
                b if b.is_ascii_digit() => {
                    i += 1;
                    while i < len
                        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_'))
                    {
                        i += 1;
                    }
                    prev = TokenKind::ExprEnd;
                }
                _ => {
                    i += 1;
                }
            },
        }
    }

    let mut out = Vec::new();
    let mut push_unique = |s: String| {
        if !s.trim().is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };

    // Determine primary truncation point when EOF ended inside an unfinished construct.
    let mut cut = len;
    let mut close_stack = stack.clone();
    let mut needs_newline = false;
    let mut skip_primary = false;

    if let Some(open_lt) = tag_open_stack
        .first()
        .map(|(pos, _)| *pos)
        .or(active_tag_open)
    {
        cut = open_lt;
        // Drop any Js/JsxExpr frames pushed inside the unfinished start tag.
        while let Some(top) = close_stack.last() {
            if matches!(top, Context::JsxTag { .. }) {
                break;
            }
            if let Context::JsxExpr { open_brace } = top
                && *open_brace < open_lt
            {
                break;
            }
            if tag_open_stack.is_empty() {
                break;
            }
            close_stack.pop();
        }
    } else if let Some(close_lt) = active_tag_close {
        cut = close_lt;
    } else if let Some(idx) = close_stack
        .iter()
        .rposition(|c| matches!(c, Context::JsxExpr { .. }))
        && mode == Mode::Js
    {
        if let Context::JsxExpr { open_brace } = close_stack[idx] {
            cut = open_brace;
            close_stack.truncate(idx);
        }
    } else if active_string.is_some() || active_template.is_some() {
        skip_primary = true;
    } else if let Some(c_start) = active_block_comment {
        if mode == Mode::Js && matches!(prev, TokenKind::ExprOp | TokenKind::KeywordExpr) {
            skip_primary = true;
        } else {
            cut = c_start;
        }
    } else if active_line_comment {
        if mode == Mode::Js && matches!(prev, TokenKind::ExprOp | TokenKind::KeywordExpr) {
            skip_primary = true;
        } else {
            needs_newline = true;
        }
    } else if mode == Mode::Js && matches!(prev, TokenKind::ExprOp | TokenKind::KeywordExpr) {
        skip_primary = true;
    }

    // A long list or code sample inside an unfinished tag is worth showing as it arrives.
    if let Some(open_lt) = tag_open_stack
        .first()
        .map(|(pos, _)| *pos)
        .or(active_tag_open)
    {
        if in_template_text
            && template_start_stack.len() == 1
            && in_growing_code(src, &stack, &tag_open_stack)
        {
            let text = src.trim_end_matches(['\\', '$']);
            if text.len() > template_start_stack[0] {
                partial_tag = Some((text.len(), "`} />"));
            }
        }
        if let Some((pos, closer)) = partial_tag.filter(|(pos, _)| *pos > open_lt) {
            let mut s = src[..pos].to_owned();
            s.push_str(closer);
            append_closers(&mut s, &close_stack);
            push_unique(s);
        }
    }

    if !skip_primary {
        if cut == len && needs_newline {
            let mut s = src.to_owned();
            s.push('\n');
            append_closers(&mut s, &close_stack);
            push_unique(s);
        } else {
            let mut s = src[..cut].to_owned();
            append_closers(&mut s, &close_stack);
            push_unique(s);
        }
    }

    // If trimming an unfinished expression inside JSX left a dangling outer JsxExpr, try dropping it too.
    if let Some(idx) = close_stack
        .iter()
        .rposition(|c| matches!(c, Context::JsxExpr { .. }))
        && let Context::JsxExpr { open_brace } = close_stack[idx]
    {
        let mut s = src[..open_brace].to_owned();
        append_closers(&mut s, &close_stack[..idx]);
        push_unique(s);
    }

    // Also try stepping back to recorded safe statement boundaries (e.g. partial `const [b, setB] = `).
    for (pos, st) in last_safe_ends.into_iter().rev() {
        let mut s = src[..pos].to_owned();
        append_closers(&mut s, &st);
        push_unique(s);
    }

    // Final safety candidate: raw source if not already listed.
    if active_string.is_none()
        && active_template.is_none()
        && active_block_comment.is_none()
        && stack.is_empty()
    {
        push_unique(src.to_owned());
    }

    out
}

/// The tag and attribute name whose `{expression}` value is being written directly at the top of
/// `stack`, given that `depth` more delimiters are open inside that value.
fn open_attribute<'a>(
    src: &'a str,
    stack: &[Context],
    tags: &'a [(usize, String)],
    depth: usize,
) -> Option<(&'a str, &'a str, usize)> {
    let [(open_lt, tag)] = tags else {
        return None;
    };
    let Context::JsxExpr { open_brace } = stack.get(stack.len().checked_sub(depth + 1)?)? else {
        return None;
    };
    if open_brace <= open_lt {
        return None;
    }
    let before = src[*open_lt..*open_brace].trim_end().strip_suffix('=')?;
    let start = before
        .rfind(|c: char| !c.is_ascii_alphanumeric())
        .map_or(0, |at| at + 1);
    Some((tag, &before[start..], *open_lt))
}

/// Whether the scanner sits directly inside the list of a component that reads well with only
/// its first entries, so the rows received so far can be shown.
fn in_growing_list(src: &str, stack: &[Context], tags: &[(usize, String)]) -> bool {
    if !matches!(stack.last(), Some(Context::JsBracket)) {
        return false;
    }
    let Some((tag, attr, open_lt)) = open_attribute(src, stack, tags, 1) else {
        return false;
    };
    match tag {
        // Rows written as plain lists mean nothing until the columns are known.
        "Table" | "DataTable" => {
            matches!(attr, "rows" | "data")
                && (src[open_lt..].contains("columns=")
                    || src[open_lt..]
                        .split_once(&format!("{attr}={{["))
                        .is_some_and(|(_, rows)| rows.trim_start().starts_with('{')))
        }
        "Timeline" | "Steps" | "Tree" | "FileTree" | "TreeView" | "Accordion" => {
            matches!(attr, "items" | "steps" | "events" | "nodes")
        }
        _ => false,
    }
}

/// Whether the scanner sits in a template string that is the whole text of a code or prose block.
fn in_growing_code(src: &str, stack: &[Context], tags: &[(usize, String)]) -> bool {
    open_attribute(src, stack, tags, 0).is_some_and(|(tag, attr, _)| {
        matches!(tag, "CodeBlock" | "Code" | "Pre" | "Terminal" | "Markdown")
            && matches!(attr, "code" | "source" | "value" | "content" | "text")
    })
}

fn is_stmt_boundary(stack: &[Context]) -> bool {
    stack.is_empty() || stack.iter().all(|c| matches!(c, Context::JsBrace))
}

fn append_closers(out: &mut String, stack: &[Context]) {
    for ctx in stack.iter().rev() {
        match ctx {
            Context::JsxTag { name } => {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            }
            Context::JsParen => out.push(')'),
            Context::JsBracket => out.push(']'),
            Context::JsBrace | Context::JsxExpr { .. } | Context::TemplateExpr => out.push('}'),
        }
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | b'$')
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')
}

fn is_known_lowercase_tag(name: &str) -> bool {
    matches!(
        name,
        "a" | "article"
            | "aside"
            | "b"
            | "blockquote"
            | "button"
            | "code"
            | "details"
            | "div"
            | "dl"
            | "em"
            | "fieldset"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "i"
            | "img"
            | "input"
            | "label"
            | "li"
            | "main"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "progress"
            | "section"
            | "select"
            | "small"
            | "span"
            | "strong"
            | "svg"
            | "table"
            | "textarea"
            | "ul"
    )
}

fn can_start_jsx(prev: TokenKind, src: &str, lt_pos: usize) -> bool {
    if !matches!(
        prev,
        TokenKind::Start | TokenKind::ExprOp | TokenKind::KeywordExpr | TokenKind::Newline
    ) {
        return false;
    }
    let rest = &src.as_bytes()[lt_pos + 1..];
    let Some(&first) = rest.first() else {
        return true;
    };
    if first == b'>' {
        return true;
    }
    if first.is_ascii_uppercase() {
        return true;
    }
    if first.is_ascii_lowercase() {
        let end = rest
            .iter()
            .take_while(|&&c| c.is_ascii_alphanumeric() || c == b'-')
            .count();
        let name = &src[lt_pos + 1..lt_pos + 1 + end];
        if prev == TokenKind::Newline {
            return is_known_lowercase_tag(name)
                && rest
                    .get(end)
                    .is_none_or(|&c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'));
        }
        return rest
            .get(end)
            .is_none_or(|&c| c.is_ascii_whitespace() || matches!(c, b'>' | b'/'));
    }
    false
}

/// Inserts explicit semicolons where a top-level JS statement or closed JSX element is followed
/// on a new line by a JSX tag (or another statement after a top-level JSX tag), preventing JS ASI
/// from parsing `useState(0)\n<Card />` as `useState(0) < Card`.
fn insert_jsx_semicolons(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len + 16);
    let mut i = 0usize;
    let mut stack: Vec<Context> = Vec::new();
    let mut mode = Mode::Js;
    let mut prev = TokenKind::Start;
    let mut active_tag_open = false;
    let mut tag_open_depth = 0usize;
    let mut active_tag_close = false;
    let mut attr_quote: Option<u8> = None;
    let mut in_template_text = false;

    while i < len {
        let b = bytes[i];
        if in_template_text {
            if b == b'\\' && i + 1 < len {
                let next_len = src[i + 1..].chars().next().map_or(0, char::len_utf8);
                let end = i + 1 + next_len;
                out.push_str(&src[i..end]);
                i = end;
                continue;
            }
            if b == b'`' {
                in_template_text = false;
                prev = TokenKind::ExprEnd;
                out.push('`');
                i += 1;
                continue;
            }
            if b == b'$' && i + 1 < len && bytes[i + 1] == b'{' {
                in_template_text = false;
                stack.push(Context::TemplateExpr);
                prev = TokenKind::ExprOp;
                out.push_str("${");
                i += 2;
                continue;
            }
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if active_tag_close {
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            if b == b'>' {
                active_tag_close = false;
                while let Some(top) = stack.pop() {
                    if matches!(top, Context::JsxTag { .. }) {
                        break;
                    }
                }
                mode = if matches!(stack.last(), Some(Context::JsxTag { .. })) {
                    Mode::JsxChildren
                } else {
                    Mode::Js
                };
                prev = TokenKind::ExprEnd;
                if mode == Mode::Js && is_stmt_boundary(&stack) {
                    maybe_insert_after_top_level_jsx(&src[i..], &mut out);
                }
            }
            continue;
        }
        if active_tag_open {
            if let Some(q) = attr_quote {
                if b == q {
                    attr_quote = None;
                }
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            match b {
                b'"' | b'\'' => {
                    attr_quote = Some(b);
                    out.push(b as char);
                    i += 1;
                }
                b'{' => {
                    tag_open_depth += 1;
                    active_tag_open = false;
                    stack.push(Context::JsxExpr { open_brace: i });
                    mode = Mode::Js;
                    prev = TokenKind::ExprOp;
                    out.push('{');
                    i += 1;
                }
                b'/' if i + 1 < len && bytes[i + 1] == b'>' => {
                    active_tag_open = false;
                    out.push_str("/>");
                    i += 2;
                    mode = if matches!(stack.last(), Some(Context::JsxTag { .. })) {
                        Mode::JsxChildren
                    } else {
                        Mode::Js
                    };
                    prev = TokenKind::ExprEnd;
                    if mode == Mode::Js && is_stmt_boundary(&stack) {
                        maybe_insert_after_top_level_jsx(&src[i..], &mut out);
                    }
                }
                b'>' => {
                    active_tag_open = false;
                    stack.push(Context::JsxTag {
                        name: String::new(),
                    });
                    mode = Mode::JsxChildren;
                    out.push('>');
                    i += 1;
                }
                _ => {
                    let ch = src[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            }
            continue;
        }
        match mode {
            Mode::JsxChildren => match b {
                b'<' if i + 1 < len && bytes[i + 1] == b'/' => {
                    active_tag_close = true;
                    out.push_str("</");
                    i += 2;
                }
                b'<' => {
                    active_tag_open = true;
                    out.push('<');
                    i += 1;
                }
                b'{' => {
                    stack.push(Context::JsxExpr { open_brace: i });
                    mode = Mode::Js;
                    prev = TokenKind::ExprOp;
                    out.push('{');
                    i += 1;
                }
                _ => {
                    let ch = src[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            },
            Mode::Js => match b {
                b'/' if i + 1 < len && bytes[i + 1] == b'/' => {
                    let end = src[i..].find('\n').map_or(len, |d| i + d);
                    // The separator has to go before the comment: after it, on the same line, it
                    // would be part of the comment.
                    if prev == TokenKind::ExprEnd
                        && is_stmt_boundary(&stack)
                        && next_line_starts_jsx(src, end)
                    {
                        out.push(';');
                        prev = TokenKind::Start;
                    }
                    out.push_str(&src[i..end]);
                    i = end;
                }
                b'/' if i + 1 < len && bytes[i + 1] == b'*' => {
                    let end = src[i + 2..].find("*/").map_or(len, |d| i + 2 + d + 2);
                    out.push_str(&src[i..end]);
                    i = end;
                }
                b'/' if let Some(end) = regex_literal_end(src, i, prev) => {
                    out.push_str(&src[i..end]);
                    prev = TokenKind::ExprEnd;
                    i = end;
                }
                b'"' | b'\'' => {
                    let q = b;
                    out.push(q as char);
                    i += 1;
                    while i < len {
                        let c = bytes[i];
                        if c == b'\\' && i + 1 < len {
                            let next_len = src[i + 1..].chars().next().map_or(0, char::len_utf8);
                            let end = i + 1 + next_len;
                            out.push_str(&src[i..end]);
                            i = end;
                            continue;
                        }
                        let ch = src[i..].chars().next().unwrap();
                        out.push(ch);
                        i += ch.len_utf8();
                        if c == q {
                            break;
                        }
                    }
                    prev = TokenKind::ExprEnd;
                }
                b'`' => {
                    in_template_text = true;
                    out.push('`');
                    i += 1;
                }
                b'<' if can_start_jsx(prev, src, i) => {
                    active_tag_open = true;
                    out.push('<');
                    i += 1;
                }
                b'{' => {
                    stack.push(Context::JsBrace);
                    prev = TokenKind::Start;
                    out.push('{');
                    i += 1;
                }
                b'(' => {
                    stack.push(Context::JsParen);
                    prev = TokenKind::ExprOp;
                    out.push('(');
                    i += 1;
                }
                b'[' => {
                    stack.push(Context::JsBracket);
                    prev = TokenKind::ExprOp;
                    out.push('[');
                    i += 1;
                }
                b'}' => {
                    match stack.pop() {
                        Some(Context::JsxExpr { .. }) => {
                            if tag_open_depth > 0 {
                                tag_open_depth -= 1;
                                active_tag_open = true;
                            } else {
                                mode = Mode::JsxChildren;
                            }
                        }
                        Some(Context::TemplateExpr) => in_template_text = true,
                        _ => prev = TokenKind::ExprEnd,
                    }
                    out.push('}');
                    i += 1;
                }
                b')' => {
                    if matches!(stack.last(), Some(Context::JsParen)) {
                        stack.pop();
                        prev = TokenKind::ExprEnd;
                    }
                    out.push(')');
                    i += 1;
                }
                b']' => {
                    if matches!(stack.last(), Some(Context::JsBracket)) {
                        stack.pop();
                        prev = TokenKind::ExprEnd;
                    }
                    out.push(']');
                    i += 1;
                }
                b';' => {
                    prev = TokenKind::Start;
                    out.push(';');
                    i += 1;
                }
                b'\n' => {
                    if prev == TokenKind::ExprEnd
                        && is_stmt_boundary(&stack)
                        && next_line_starts_jsx(src, i + 1)
                    {
                        out.push(';');
                    }
                    if !matches!(prev, TokenKind::ExprOp | TokenKind::KeywordExpr) {
                        prev = TokenKind::Newline;
                    }
                    out.push('\n');
                    i += 1;
                }
                b' ' | b'\t' | b'\r' => {
                    out.push(b as char);
                    i += 1;
                }
                b'=' if i + 1 < len && bytes[i + 1] == b'>' => {
                    prev = TokenKind::ExprOp;
                    out.push_str("=>");
                    i += 2;
                }
                b'=' | b',' | b':' | b'?' | b'!' | b'&' | b'|' | b'+' | b'-' | b'*' | b'/'
                | b'%' | b'^' | b'~' | b'<' | b'>' => {
                    prev = TokenKind::ExprOp;
                    out.push(b as char);
                    i += 1;
                }
                b if is_ident_start(b) => {
                    let start = i;
                    i += 1;
                    while i < len && is_ident_continue(bytes[i]) {
                        i += 1;
                    }
                    let word = &src[start..i];
                    out.push_str(word);
                    prev = if matches!(
                        word,
                        "return"
                            | "case"
                            | "yield"
                            | "await"
                            | "of"
                            | "in"
                            | "else"
                            | "throw"
                            | "typeof"
                            | "void"
                            | "delete"
                            | "new"
                            | "default"
                    ) {
                        TokenKind::KeywordExpr
                    } else {
                        TokenKind::ExprEnd
                    };
                }
                b if b.is_ascii_digit() => {
                    let start = i;
                    i += 1;
                    while i < len
                        && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_'))
                    {
                        i += 1;
                    }
                    out.push_str(&src[start..i]);
                    prev = TokenKind::ExprEnd;
                }
                _ => {
                    let ch = src[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                }
            },
        }
    }
    out
}

/// Whether the next token from `pos`, past whitespace and comments, opens a JSX element.
fn next_line_starts_jsx(src: &str, mut pos: usize) -> bool {
    let bytes = src.as_bytes();
    loop {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let rest = &bytes[pos..];
        if rest.starts_with(b"//") {
            pos += rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        } else if rest.starts_with(b"/*") {
            pos += rest[2..]
                .windows(2)
                .position(|pair| pair == b"*/")
                .map_or(rest.len(), |end| end + 4);
        } else {
            break;
        }
    }
    pos < bytes.len() && bytes[pos] == b'<' && can_start_jsx(TokenKind::Newline, src, pos)
}

/// Returns the offset just past the regular expression literal (flags included) that opens at
/// `pos`, or `None` when that slash is a division sign. Without this, a quote inside a pattern
/// such as `/'/g` reads as the start of a string that swallows the rest of the block.
fn regex_literal_end(src: &str, pos: usize, prev: TokenKind) -> Option<usize> {
    if prev == TokenKind::ExprEnd {
        return None;
    }
    let bytes = src.as_bytes();
    let mut in_class = false;
    let mut i = pos + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' | b'\r' => return None,
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => {
                i += 1;
                while i < bytes.len() && is_ident_continue(bytes[i]) {
                    i += 1;
                }
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Whether `pattern` repeats a group that itself repeats something and has no fixed character
/// to separate the rounds, such as `(a+)+` or `(\w+\s*)*`. The engine backtracks through every
/// split of the input and can't be interrupted while it does, so the time limit doesn't apply.
fn regex_may_backtrack_forever(pattern: &str) -> bool {
    #[derive(Default)]
    struct Group {
        repeats: bool,
        has_literal: bool,
    }
    let bytes = pattern.as_bytes();
    let unbounded_at = |i: usize| match bytes.get(i) {
        Some(b'*' | b'+') => true,
        Some(b'{') => {
            let body = &bytes[i + 1..];
            body.iter()
                .position(|&b| b == b'}')
                .is_some_and(|end| end > 1 && body[end - 1] == b',')
        }
        _ => false,
    };
    let mut stack = vec![Group::default()];
    let mut i = 0usize;
    while i < bytes.len() {
        let mut literal = false;
        match bytes[i] {
            b'(' => {
                stack.push(Group::default());
                i += 1;
                // Skip `?:`, `?=`, `?<name>` and the like: they aren't part of what's matched.
                if bytes.get(i) == Some(&b'?') {
                    i += 1;
                    if bytes.get(i) == Some(&b'<') && !matches!(bytes.get(i + 1), Some(b'=' | b'!'))
                    {
                        while i < bytes.len() && bytes[i] != b'>' {
                            i += 1;
                        }
                    }
                    i += 1;
                }
                continue;
            }
            b')' => {
                let group = if stack.len() > 1 {
                    stack.pop().unwrap_or_default()
                } else {
                    Group::default()
                };
                let repeated = unbounded_at(i + 1);
                if repeated && group.repeats && !group.has_literal {
                    return true;
                }
                if let Some(parent) = stack.last_mut() {
                    parent.repeats |= repeated || group.repeats;
                    parent.has_literal |=
                        group.has_literal && !matches!(bytes.get(i + 1), Some(b'*' | b'?' | b'{'));
                }
                i += 1;
                continue;
            }
            b'[' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b']' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
            }
            b'\\' => {
                i += 1;
                literal = bytes.get(i).is_some_and(u8::is_ascii_punctuation);
            }
            // A counted repeat: its digits aren't part of what's matched.
            b'{' => {
                while i < bytes.len() && bytes[i] != b'}' {
                    i += 1;
                }
            }
            b'*' | b'+' | b'?' | b'}' | b'|' | b'^' | b'$' | b'.' => {}
            _ => literal = true,
        }
        i += 1;
        if let Some(group) = stack.last_mut() {
            group.repeats |= unbounded_at(i);
            group.has_literal |=
                literal && !matches!(bytes.get(i), Some(b'*' | b'+' | b'?' | b'{'));
        }
    }
    false
}

fn maybe_insert_after_top_level_jsx(rest: &str, out: &mut String) {
    let trimmed = rest.trim_start();
    if trimmed.is_empty() || trimmed.starts_with(';') || trimmed.starts_with('}') {
        return;
    }
    if trimmed.starts_with('<') && can_start_jsx(TokenKind::Newline, trimmed, 0) {
        out.push(';');
        return;
    }
    if rest.contains('\n')
        && [
            "const ",
            "let ",
            "var ",
            "function ",
            "if ",
            "if(",
            "for ",
            "for(",
            "while ",
            "return",
            "export ",
        ]
        .iter()
        .any(|kw| trimmed.starts_with(kw))
    {
        out.push(';');
    }
}

fn compile_candidate(raw: &str) -> Result<String, String> {
    let normalized = insert_jsx_semicolons(raw);
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, &normalized, SourceType::tsx()).parse();

    if !parsed.diagnostics.is_empty() {
        let joined = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        // Allow top-level `return <...>` blocks (e.g. `const [n, setN] = useState(0); return <Text>{n}</Text>`).
        if joined.to_ascii_lowercase().contains("return") {
            let wrapped = format!(
                "function __CoworkGenUi(__props) {{\n\"use strict\";\nconst {{ dark, theme, width }} = __props;\n{normalized}\n}}"
            );
            return transpile_wrapped(&wrapped);
        }
        return Err(format!("UI syntax error: {joined}"));
    }

    if let Some(name) = parsed
        .module_record
        .requested_modules
        .keys()
        .find(|name| !is_react_module(name.as_str()))
    {
        return Err(format!(
            "UI blocks may not use imports (`{name}`): every component and hook is already in scope"
        ));
    }
    if !parsed.module_record.dynamic_imports.is_empty() {
        return Err("UI blocks may not use imports".into());
    }

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut has_default_export = false;
    let mut has_expr_stmt = false;
    let mut last_component_fn: Option<String> = None;

    for stmt in &parsed.program.body {
        check_disallowed_stmt(stmt)?;
        match stmt {
            Statement::ImportDeclaration(decl) => edits.push((
                decl.span.start as usize,
                decl.span.end as usize,
                react_import_bindings(decl),
            )),
            Statement::ExportDefaultDeclaration(decl) => {
                if has_default_export {
                    return Err("UI block may only have one default export".into());
                }
                has_default_export = true;
                let inner_span = decl.declaration.span();
                let inner_src = &normalized[inner_span.start as usize..inner_span.end as usize];
                let replacement = format!("const __default_export = ({inner_src});");
                edits.push((
                    decl.span.start as usize,
                    decl.span.end as usize,
                    replacement,
                ));
            }
            Statement::ExportFromDeclaration(_) => {
                return Err("UI blocks may not re-export from modules".into());
            }
            Statement::ExportDeclaration(decl) => {
                edits.push((
                    decl.span.start as usize,
                    decl.declaration.span().start as usize,
                    String::new(),
                ));
            }
            Statement::ExportNamedDeclaration(decl) => {
                edits.push((
                    decl.span.start as usize,
                    decl.span.end as usize,
                    String::new(),
                ));
            }
            Statement::FunctionDeclaration(func) => {
                if let Some(id) = &func.id {
                    let name = id.name.as_str();
                    if name.bytes().next().is_some_and(|b| b.is_ascii_uppercase()) {
                        last_component_fn = Some(name.to_owned());
                    }
                }
            }
            Statement::ExpressionStatement(expr_stmt) => {
                has_expr_stmt = true;
                let es = expr_stmt.expression.span();
                let expr_src = &normalized[es.start as usize..es.end as usize];
                edits.push((
                    expr_stmt.span.start as usize,
                    expr_stmt.span.end as usize,
                    format!("__emit(({expr_src}));"),
                ));
            }
            _ => {}
        }
    }

    edits.sort_by_key(|(start, _, _)| *start);
    let mut rewritten = String::with_capacity(normalized.len() + 128);
    let mut cursor = 0usize;
    for (start, end, repl) in edits {
        if start < cursor || end > normalized.len() {
            return Err("UI compiler internal span mismatch".into());
        }
        rewritten.push_str(&normalized[cursor..start]);
        rewritten.push_str(&repl);
        cursor = end;
    }
    rewritten.push_str(&normalized[cursor..]);

    let wrapped = if has_default_export {
        format!(
            "function __CoworkGenUi(__props) {{\n\"use strict\";\nconst {{ dark, theme, width }} = __props;\nconst __out = [];\nconst __emit = (v) => {{ if (__isRenderable(v)) __out.push(v); }};\n{rewritten}\nreturn typeof __default_export === \"function\" ? __h(__default_export, __props) : __default_export;\n}}"
        )
    } else if !has_expr_stmt && let Some(comp) = last_component_fn {
        format!(
            "function __CoworkGenUi(__props) {{\n\"use strict\";\nconst {{ dark, theme, width }} = __props;\n{rewritten}\nreturn __h({comp}, __props);\n}}"
        )
    } else {
        format!(
            "function __CoworkGenUi(__props) {{\n\"use strict\";\nconst {{ dark, theme, width }} = __props;\nconst __out = [];\nconst __emit = (v) => {{ if (__isRenderable(v)) __out.push(v); }};\n{rewritten}\nreturn __out.length === 1 ? __out[0] : __h(__Frag, null, ...__out);\n}}"
        )
    };

    transpile_wrapped(&wrapped)
}

fn is_react_module(name: &str) -> bool {
    matches!(
        name,
        "react" | "react-dom" | "react/jsx-runtime" | "react/jsx-dev-runtime"
    )
}

/// The hooks and `React` itself are already in scope, so a React import only has to leave behind
/// the names it would have introduced under another name.
fn react_import_bindings(decl: &ImportDeclaration<'_>) -> String {
    let mut out = String::new();
    if decl.import_kind.is_type() {
        return out;
    }
    for spec in decl.specifiers.iter().flatten() {
        let local = spec.local().name.as_str();
        let value = match spec {
            ImportDeclarationSpecifier::ImportSpecifier(named) => {
                let imported = named.imported.name();
                if named.import_kind.is_type() || imported.as_str() == local {
                    continue;
                }
                format!("React.{imported}")
            }
            ImportDeclarationSpecifier::ImportDefaultSpecifier(_)
            | ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => "React".to_owned(),
        };
        if local != value {
            out.push_str(&format!("const {local} = {value};"));
        }
    }
    out
}

fn check_disallowed_stmt(stmt: &Statement<'_>) -> Result<(), String> {
    match stmt {
        Statement::ExportAllDeclaration(_) | Statement::TSImportEqualsDeclaration(_) => {
            Err("UI blocks may not use imports".into())
        }
        Statement::WithStatement(_) => Err("UI blocks may not use `with`".into()),
        Statement::DebuggerStatement(_) => Err("UI blocks may not use `debugger`".into()),
        _ => Ok(()),
    }
}

fn transpile_wrapped(wrapped: &str) -> Result<String, String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, wrapped, SourceType::tsx()).parse();
    if !parsed.diagnostics.is_empty() {
        let joined = parsed
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("UI syntax error: {joined}"));
    }
    if !parsed.module_record.requested_modules.is_empty()
        || !parsed.module_record.dynamic_imports.is_empty()
    {
        return Err("UI blocks may not use imports".into());
    }
    let mut program = parsed.program;
    if program.body.len() != 1
        || !matches!(
            program.body.first(),
            Some(Statement::FunctionDeclaration(_))
        )
    {
        return Err("UI block may not break out of its wrapper function".into());
    }
    let semantic_ret = SemanticBuilder::new()
        .with_check_syntax_error(true)
        .with_enum_eval(true)
        .with_build_nodes(true)
        .build(&program);
    if !semantic_ret.diagnostics.is_empty() {
        let joined = semantic_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("UI semantic error: {joined}"));
    }
    for node in semantic_ret.semantic.nodes().iter() {
        if let AstKind::RegExpLiteral(literal) = node.kind()
            && regex_may_backtrack_forever(literal.regex.pattern.text.as_str())
        {
            return Err(format!(
                "UI blocks may not use a regular expression that repeats a repeated group, which can run forever: /{}/",
                literal.regex.pattern.text
            ));
        }
    }
    let scoping = semantic_ret.semantic.into_scoping();
    let mut opts = TransformOptions::default();
    opts.jsx.jsx_plugin = true;
    opts.jsx.runtime = JsxRuntime::Classic;
    opts.jsx.pragma = Some("__h".into());
    opts.jsx.pragma_frag = Some("__Frag".into());
    opts.jsx.use_built_ins = Some(true);
    opts.jsx.use_spread = Some(false);
    opts.jsx.development = false;
    opts.jsx.pure = false;
    opts.jsx.throw_if_namespace = true;

    let transform_ret = Transformer::new(&allocator, Path::new("genui.tsx"), &opts)
        .build_with_scoping(scoping, &mut program);
    if !transform_ret.diagnostics.is_empty() {
        let joined = transform_ret
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("UI transform error: {joined}"));
    }
    Ok(Codegen::new().build(&program).code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_jsx_semicolons_handles_escaped_multibyte_utf8() {
        let src = concat!(
            "const a = \"\\é\"\n",
            "const b = \"C:\\資料\"\n",
            "const c = '\\é'\n",
            "const d = `\\é`\n",
            "<Text>{a}{b}{c}{d}</Text>",
        );
        let normalized = insert_jsx_semicolons(src);
        assert!(normalized.contains("\"\\é\""));
        assert!(normalized.contains("\"C:\\資料\""));
        assert!(normalized.contains("'\\é'"));
        assert!(normalized.contains("`\\é`;"));
        assert!(compile(src, true).is_ok());
        assert!(compile(src, false).is_ok());
        assert_eq!(insert_jsx_semicolons("const s = \"\\"), "const s = \"\\");
        assert_eq!(insert_jsx_semicolons("`\\"), "`\\");
    }

    #[test]
    fn comments_and_regexes_before_jsx_do_not_break_semicolon_free_code() {
        for src in [
            "const a = 1 // one\n<Text>{a}</Text>",
            "const a = 1\n// the card\n<Text>{a}</Text>",
            "const a = 1\n/* the\n card */\n<Text>{a}</Text>",
            "const a = 1 // it's fine\n// <b>really</b>\n<Text>{a}</Text>",
            "const s = \"it's\".replace(/'/g, '')\n<Text>{s}</Text>",
            "const s = 'a/b'.split(/[/\"]/)\n<Text>{s.length / 2}</Text>",
            "const s = 'x'.replace(/\\//g, '-') // slash\n<Text>{s}</Text>",
            "const half = (4 + 2) / 2 / 1\n<Text>{half}</Text>",
        ] {
            compile(src, true).unwrap_or_else(|err| panic!("{src:?}: {err}"));
        }
        // A comment never swallows the separator.
        assert_eq!(
            insert_jsx_semicolons("const a = 1 // one\n<Text />"),
            "const a = 1 ;// one\n<Text />"
        );
    }

    #[test]
    fn html_form_and_table_tags_may_be_the_root_after_semicolon_free_code() {
        for tag in [
            "select",
            "table",
            "textarea",
            "pre",
            "blockquote",
            "dl",
            "figure",
        ] {
            let src = format!("const a = 1\n<{tag}>{{a}}</{tag}>");
            compile(&src, true).unwrap_or_else(|err| panic!("{tag}: {err}"));
        }
    }

    #[test]
    fn react_imports_are_dropped_and_other_imports_name_the_module() {
        for src in [
            "import React from 'react'\nconst [n] = React.useState(1)\n<Text>{n}</Text>",
            "import { useState } from \"react\";\nconst [n] = useState(1);\n<Text>{n}</Text>",
            "import R, { useState as useS, type FC } from 'react'\nconst [n] = useS(1)\n<Text>{n}</Text>",
        ] {
            let program = compile(src, true).unwrap_or_else(|err| panic!("{src:?}: {err}"));
            assert!(!program.code.contains("import"), "{}", program.code);
        }
        let renamed = compile(
            "import R, { useState as useS } from 'react'\n<Text>x</Text>",
            true,
        );
        let code = renamed.unwrap().code;
        assert!(code.contains("const R = React") && code.contains("useS = React.useState"));
        let err = compile("import { Bar } from 'recharts'\n<Bar />", true).unwrap_err();
        assert!(err.contains("imports") && err.contains("recharts"), "{err}");
    }

    #[test]
    fn regexes_that_can_backtrack_forever_are_refused() {
        for bad in [
            "(a+)+$",
            "^(\\w+\\s*)*$",
            "(?:[a-z]+)*x",
            "((\\d+)?)+",
            "(?<n>.*)+",
            "(a{2,})+",
        ] {
            assert!(regex_may_backtrack_forever(bad), "{bad}");
        }
        for fine in [
            "\\B(?=(\\d{3})+(?!\\d))",
            "(?:,\\d+)*",
            "([a-z]+\\.)+",
            "\\s+",
            "^[^@]+@[^@]+$",
            "(a|b)+",
            "(\\*\\*[^*]+\\*\\*|`[^`]+`)",
            "[(a+)+]*",
        ] {
            assert!(!regex_may_backtrack_forever(fine), "{fine}");
        }
        let err = compile("const ok = /(a+)+$/.test('aaa')\n<Text>{ok}</Text>", true).unwrap_err();
        assert!(err.contains("run forever"), "{err}");
    }

    #[test]
    fn unfinished_lists_and_code_samples_stream_what_has_arrived() {
        let first = |src: &str| {
            repair_streaming_source(src)
                .into_iter()
                .next()
                .unwrap_or_default()
        };
        assert_eq!(
            first("<Card>\n<Table columns={['A','B']} rows={[['a', 1], ['b', 2], ['c'"),
            "<Card>\n<Table columns={['A','B']} rows={[['a', 1], ['b', 2]]} /></Card>"
        );
        assert_eq!(
            first("<Table rows={[{ a: 1 }, { a: 2 }]} caption=\"To"),
            "<Table rows={[{ a: 1 }, { a: 2 }]} />"
        );
        assert_eq!(
            first("<Timeline items={[{ title: 'x' }, { title:"),
            "<Timeline items={[{ title: 'x' }]} />"
        );
        assert_eq!(
            first("<CodeBlock language=\"js\" code={`let a = 1;\nlet b = \\"),
            "<CodeBlock language=\"js\" code={`let a = 1;\nlet b = `} />"
        );
        for src in [
            // Rows without column names, a list still waiting for its first entry, and components
            // that would jump around half-drawn all wait for the tag to close.
            "<Card>\n<Table rows={[['a', 1], ['b'",
            "<Card>\n<Table columns={['A','B'",
            "<Card>\n<Chart type=\"bar\" labels={['a', 'b'",
        ] {
            assert_eq!(first(src), "<Card>\n</Card>", "{src}");
        }
        // A finished table does not leak into the next unfinished tag.
        let next = "<Card><Table rows={[{ a: 1 }]} /><Badge tone={";
        assert_eq!(first(next), "<Card><Table rows={[{ a: 1 }]} /></Card>");
    }

    #[test]
    fn repair_streaming_source_does_not_synthesize_empty_calls_mid_argument() {
        for partial in [
            "const tiers = { a: 1 }\nconst [tier, setTier] = useState('20-Core Laptop",
            "const tiers = { a: 1 }\nconst [tier, setTier] = useState(`20-Core",
            "const tiers = { a: 1 }\nconst [tier, setTier] = useState(",
            "const tiers = { a: 1 }\nconst [tier, setTier] = useState( // pending",
            "const tiers = { a: 1 }\nconst [tier, setTier] = useState('a', ",
            "const [tier, setTier] = useState('20-Core Laptop",
        ] {
            let candidates = repair_streaming_source(partial);
            assert!(
                candidates.iter().all(|c| !c.contains("useState()")),
                "unexpected empty useState() in {candidates:?} for {partial:?}"
            );
            assert!(
                candidates.iter().all(|c| !c.contains("useState('a', )")),
                "unexpected trailing-comma useState() in {candidates:?} for {partial:?}"
            );
        }
        // Prior complete statement is still retained when a following call is cut mid-string.
        let with_prior = "const [a, setA] = useState(false)\n<Checkbox checked={a} />\nconst [b, setB] = useState('open";
        let candidates = repair_streaming_source(with_prior);
        assert!(
            candidates
                .iter()
                .any(|c| c.contains("<Checkbox checked={a} />") && !c.contains("useState()")),
            "{candidates:?}"
        );
        // Complete `useState()` at rest is still accepted.
        assert!(compile("const [x, setX] = useState()\n<Text>{x}</Text>", true).is_ok());
    }
}
