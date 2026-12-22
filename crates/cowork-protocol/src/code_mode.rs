//! Shared identifiers and best-effort static script call extraction for harness `codeMode`.
//!
//! Nested tool calls executed inside `codeMode` are projected as regular `toolCall` items using a
//! deterministic child call key (`<parentKey>:codeMode:<childCallId>`) so the strict JSON-RPC
//! `toolCall` wire schema stays unchanged while clients can link nested calls back to their
//! parent `codeMode` wrapper. For historical transcripts recorded before runtime emission (and
//! while a `codeMode` call's arguments are still streaming), [`extract_code_mode_calls`] recovers
//! `tools.<name>(...)` invocations and their statically literal inputs.

use serde_json::{Map, Value, json};

/// Delimiter separating a parent `codeMode` call key/item ID from a nested execution call ID.
pub const CODE_MODE_CHILD_KEY_MARKER: &str = ":codeMode:";

/// Matches `CodeModeLimits::default().max_calls` so static parsing stays strictly bounded.
const MAX_PARSED_CALLS: usize = 64;
/// Maximum nesting depth for template literals and literal objects/arrays.
const MAX_PARSE_DEPTH: usize = 64;

/// Returns `true` for harness `codeMode` tool names (`codeMode` / `code_mode`).
pub fn is_code_mode_tool_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("codemode") || name.eq_ignore_ascii_case("code_mode")
}

/// Returns `true` for long-running cell polling tool names (`codeModeWait` / `code_mode_wait`).
pub fn is_code_mode_wait_tool_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("codemodewait") || name.eq_ignore_ascii_case("code_mode_wait")
}

/// Builds the `StreamEvent` tool key for a nested call executed inside `parent_key`.
pub fn code_mode_child_call_key(parent_key: &str, child_call_id: &str) -> String {
    format!("{parent_key}{CODE_MODE_CHILD_KEY_MARKER}{child_call_id}")
}

/// Returns the parent `codeMode` projected item ID when `item_id` was emitted from inside one.
pub fn code_mode_parent_item_id(item_id: &str) -> Option<&str> {
    item_id
        .rsplit_once(CODE_MODE_CHILD_KEY_MARKER)
        .filter(|(parent, child)| !parent.is_empty() && !child.is_empty())
        .map(|(parent, _)| parent)
}

/// Returns the parent `codeMode` item ID when `item_id` is a nested child, else `item_id` itself.
pub fn code_mode_root_item_id(item_id: &str) -> &str {
    code_mode_parent_item_id(item_id).unwrap_or(item_id)
}

/// One `tools.*(...)` invocation statically extracted from a `codeMode` JavaScript/TypeScript body.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCodeModeCall {
    pub tool_name: String,
    pub input: Value,
}

/// Extracts `tools.<name>(...)`, `tools["<name>"](...)`, `tools.call(...)`, and
/// `tools.search(...)` invocations from a `codeMode` script body, in source order.
///
/// Comments, strings, regex literals, template literal text, and property accesses such as
/// `foo.tools.bar()` are skipped. Template literal interpolations (`${...}`) and nested calls
/// inside arguments are scanned recursively. Dynamic/non-literal argument fields are omitted
/// rather than guessed.
pub fn extract_code_mode_calls(source: &str) -> Vec<ParsedCodeModeCall> {
    if !source.contains("tools") {
        return Vec::new();
    }
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    scan_calls(&chars, 0, &mut out);
    out
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_part(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

fn is_object_prototype_method(name: &str) -> bool {
    matches!(
        name,
        "toString"
            | "toLocaleString"
            | "valueOf"
            | "hasOwnProperty"
            | "isPrototypeOf"
            | "propertyIsEnumerable"
            | "constructor"
    )
}

fn keyword_allows_regex(ident: &str) -> bool {
    matches!(
        ident,
        "return"
            | "typeof"
            | "void"
            | "delete"
            | "throw"
            | "new"
            | "in"
            | "instanceof"
            | "case"
            | "await"
            | "yield"
            | "of"
            | "else"
            | "do"
    )
}

fn single_string_parameter(tool_name: &str) -> &'static str {
    match tool_name.to_ascii_lowercase().as_str() {
        "bash" | "exec_command" | "shell_command" => "command",
        "read" | "read_file" | "readfile" => "filePath",
        "websearch" | "web_search" | "toolsearch" | "tool_search" => "query",
        "webfetch" | "web_fetch" => "url",
        "glob" | "grep" | "find" => "pattern",
        "skill" => "skillName",
        "ask" | "askuserquestion" | "ask_user_question" => "question",
        "spawnagent" | "spawn_agent" => "message",
        "closeagent" | "close_agent" | "inspectagent" | "inspect_agent" | "resumeagent"
        | "resume_agent" | "waitforagent" | "wait_for_agent" => "agentId",
        _ => "input",
    }
}

fn skip_line_comment(s: &[char], start: usize) -> usize {
    let mut i = start + 2;
    while i < s.len() && s[i] != '\n' {
        i += 1;
    }
    if i < s.len() { i + 1 } else { i }
}

fn skip_block_comment(s: &[char], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < s.len() {
        if s[i] == '*' && s[i + 1] == '/' {
            return i + 2;
        }
        i += 1;
    }
    s.len()
}

fn skip_trivia(s: &[char], mut i: usize) -> usize {
    while i < s.len() {
        if s[i].is_whitespace() {
            i += 1;
        } else if s[i] == '/' && s.get(i + 1) == Some(&'/') {
            i = skip_line_comment(s, i);
        } else if s[i] == '/' && s.get(i + 1) == Some(&'*') {
            i = skip_block_comment(s, i);
        } else {
            break;
        }
    }
    i
}

fn skip_regex_literal(s: &[char], start: usize) -> usize {
    let mut i = start + 1;
    let mut in_class = false;
    while i < s.len() {
        let c = s[i];
        if c == '\\' {
            i = (i + 2).min(s.len());
            continue;
        }
        if c == '\n' || c == '\r' {
            return i;
        }
        if c == '[' {
            in_class = true;
        } else if c == ']' {
            in_class = false;
        } else if c == '/' && !in_class {
            i += 1;
            while i < s.len() && s[i].is_ascii_alphabetic() {
                i += 1;
            }
            return i;
        }
        i += 1;
    }
    s.len()
}

fn parse_hex_digits(s: &[char], start: usize, count: usize) -> Option<(u32, usize)> {
    if start + count > s.len() {
        return None;
    }
    let mut val = 0u32;
    for &ch in &s[start..start + count] {
        val = (val << 4) | ch.to_digit(16)?;
    }
    Some((val, start + count))
}

fn parse_escape(s: &[char], backslash: usize, out: &mut String) -> usize {
    let Some(&esc) = s.get(backslash + 1) else {
        return s.len();
    };
    match esc {
        'n' => {
            out.push('\n');
            backslash + 2
        }
        'r' => {
            out.push('\r');
            backslash + 2
        }
        't' => {
            out.push('\t');
            backslash + 2
        }
        'b' => {
            out.push('\u{0008}');
            backslash + 2
        }
        'f' => {
            out.push('\u{000C}');
            backslash + 2
        }
        'v' => {
            out.push('\u{000B}');
            backslash + 2
        }
        '0' => {
            out.push('\0');
            backslash + 2
        }
        '\\' | '"' | '\'' | '`' | '$' => {
            out.push(esc);
            backslash + 2
        }
        '\n' => backslash + 2,
        '\r' => {
            if s.get(backslash + 2) == Some(&'\n') {
                backslash + 3
            } else {
                backslash + 2
            }
        }
        'x' => {
            if let Some((code, next)) = parse_hex_digits(s, backslash + 2, 2)
                && let Some(ch) = char::from_u32(code)
            {
                out.push(ch);
                next
            } else {
                out.push('x');
                backslash + 2
            }
        }
        'u' => {
            if s.get(backslash + 2) == Some(&'{') {
                let mut i = backslash + 3;
                let mut val = 0u32;
                let mut digits = 0usize;
                let mut ok = true;
                while i < s.len() && s[i] != '}' {
                    if let Some(d) = s[i].to_digit(16)
                        && digits < 6
                    {
                        val = (val << 4) | d;
                        digits += 1;
                    } else {
                        ok = false;
                        break;
                    }
                    i += 1;
                }
                if ok
                    && digits > 0
                    && s.get(i) == Some(&'}')
                    && let Some(ch) = char::from_u32(val)
                {
                    out.push(ch);
                    return i + 1;
                }
                out.push('u');
                backslash + 2
            } else if let Some((code, next)) = parse_hex_digits(s, backslash + 2, 4) {
                if (0xD800..=0xDBFF).contains(&code)
                    && s.get(next) == Some(&'\\')
                    && s.get(next + 1) == Some(&'u')
                    && let Some((low, after_low)) = parse_hex_digits(s, next + 2, 4)
                    && (0xDC00..=0xDFFF).contains(&low)
                {
                    let combined = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
                    if let Some(ch) = char::from_u32(combined) {
                        out.push(ch);
                        return after_low;
                    }
                }
                if let Some(ch) = char::from_u32(code) {
                    out.push(ch);
                }
                next
            } else {
                out.push('u');
                backslash + 2
            }
        }
        other => {
            out.push(other);
            backslash + 2
        }
    }
}

/// Parses a complete `'...'` or `"..."` literal, returning `(unescaped, next_index)`.
fn read_quoted_string(s: &[char], start: usize) -> Option<(String, usize)> {
    let quote = *s.get(start).filter(|&&c| c == '"' || c == '\'')?;
    let mut i = start + 1;
    let mut out = String::new();
    while i < s.len() {
        let c = s[i];
        if c == '\\' {
            i = parse_escape(s, i, &mut out);
            continue;
        }
        if c == quote {
            return Some((out, i + 1));
        }
        out.push(c);
        i += 1;
    }
    None
}

fn skip_quoted(s: &[char], start: usize, quote: char) -> usize {
    let mut i = start + 1;
    while i < s.len() {
        if s[i] == '\\' {
            i = (i + 2).min(s.len());
            continue;
        }
        if s[i] == quote {
            return i + 1;
        }
        i += 1;
    }
    s.len()
}

/// Parses a complete interpolation-free template literal `` `...` ``.
fn read_static_template(s: &[char], start: usize) -> Option<(String, usize)> {
    if s.get(start) != Some(&'`') {
        return None;
    }
    let mut i = start + 1;
    let mut out = String::new();
    while i < s.len() {
        let c = s[i];
        if c == '\\' {
            i = parse_escape(s, i, &mut out);
            continue;
        }
        if c == '`' {
            return Some((out, i + 1));
        }
        if c == '$' && s.get(i + 1) == Some(&'{') {
            return None;
        }
        out.push(c);
        i += 1;
    }
    None
}

fn read_string_like(s: &[char], start: usize) -> Option<(String, usize)> {
    match s.get(start)? {
        '"' | '\'' => read_quoted_string(s, start),
        '`' => read_static_template(s, start),
        _ => None,
    }
}

fn find_template_interpolation_end(s: &[char], start: usize, depth: usize) -> Option<usize> {
    if depth >= MAX_PARSE_DEPTH {
        return None;
    }
    let mut i = start;
    let mut brace_depth = 1usize;
    let mut can_start_regex = true;
    while i < s.len() {
        let c = s[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            i = skip_quoted(s, i, c);
            can_start_regex = false;
            continue;
        }
        if c == '`' {
            i = skip_template_literal(s, i, depth + 1, &mut |_| {});
            can_start_regex = false;
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'/') {
            i = skip_line_comment(s, i);
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'*') {
            i = skip_block_comment(s, i);
            continue;
        }
        if c == '/' && can_start_regex {
            i = skip_regex_literal(s, i);
            can_start_regex = false;
            continue;
        }
        if is_ident_start(c) {
            let (ident, end) = read_identifier(s, i).expect("ident start checked");
            can_start_regex = keyword_allows_regex(&ident);
            i = end;
            continue;
        }
        if c == '{' {
            brace_depth += 1;
            can_start_regex = true;
        } else if c == '}' {
            brace_depth -= 1;
            if brace_depth == 0 {
                return Some(i);
            }
            can_start_regex = true;
        } else {
            can_start_regex = !(c.is_ascii_digit() || c == ')' || c == ']');
        }
        i += 1;
    }
    None
}

fn skip_template_literal(
    s: &[char],
    start: usize,
    depth: usize,
    on_interpolation: &mut dyn FnMut(&[char]),
) -> usize {
    if depth >= MAX_PARSE_DEPTH {
        return s.len();
    }
    let mut i = start + 1;
    while i < s.len() {
        if s[i] == '\\' {
            i = (i + 2).min(s.len());
            continue;
        }
        if s[i] == '`' {
            return i + 1;
        }
        if s[i] == '$' && s.get(i + 1) == Some(&'{') {
            let expr_start = i + 2;
            let Some(expr_end) = find_template_interpolation_end(s, expr_start, depth + 1) else {
                return s.len();
            };
            on_interpolation(&s[expr_start..expr_end]);
            i = expr_end + 1;
            continue;
        }
        i += 1;
    }
    s.len()
}

fn read_identifier(s: &[char], start: usize) -> Option<(String, usize)> {
    let first = *s.get(start)?;
    if !is_ident_start(first) {
        return None;
    }
    let mut end = start + 1;
    while end < s.len() && is_ident_part(s[end]) {
        end += 1;
    }
    Some((s[start..end].iter().collect(), end))
}

fn read_bracket_property(s: &[char], start: usize) -> Option<(String, usize)> {
    let i = skip_trivia(s, start + 1);
    let (value, after_str) = read_string_like(s, i)?;
    let close = skip_trivia(s, after_str);
    (s.get(close) == Some(&']')).then_some((value, close + 1))
}

fn skip_number(s: &[char], start: usize) -> usize {
    let mut i = start;
    while i < s.len()
        && (s[i].is_ascii_alphanumeric()
            || s[i] == '_'
            || (s[i] == '.' && s.get(i + 1).is_some_and(char::is_ascii_digit)))
    {
        i += 1;
    }
    i
}

/// Parses a static JSON number literal (with optional leading `-`), returning `None` for hex,
/// numeric separators, or trailing identifier chars.
fn read_number(s: &[char], start: usize) -> Option<(Value, usize)> {
    let mut i = start;
    if s.get(i) == Some(&'-') {
        i += 1;
    }
    if !s.get(i).is_some_and(char::is_ascii_digit) {
        return None;
    }
    while i < s.len() && s[i].is_ascii_digit() {
        i += 1;
    }
    if s.get(i) == Some(&'.') && s.get(i + 1).is_some_and(char::is_ascii_digit) {
        i += 1;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
    }
    if matches!(s.get(i), Some('e' | 'E')) {
        let exp_start = i;
        i += 1;
        if matches!(s.get(i), Some('+' | '-')) {
            i += 1;
        }
        let digit_start = i;
        while i < s.len() && s[i].is_ascii_digit() {
            i += 1;
        }
        if i == digit_start {
            i = exp_start;
        }
    }
    if s.get(i).is_some_and(|c| is_ident_part(*c) || *c == '.') {
        return None;
    }
    let raw: String = s[start..i].iter().collect();
    let num: serde_json::Number = raw.parse().ok()?;
    Some((Value::Number(num), i))
}

fn is_value_boundary(s: &[char], i: usize, stops: &[char]) -> bool {
    let next = skip_trivia(s, i);
    s.get(next).is_none_or(|c| stops.contains(c))
}

/// Advances to the next top-level `,` or `closing` delimiter (or EOF), respecting strings,
/// comments, regexes, template literals, and nested `()`, `[]`, `{}`.
fn skip_expression_until(s: &[char], mut i: usize, closing: char, depth: usize) -> usize {
    if depth >= MAX_PARSE_DEPTH {
        return s.len();
    }
    let mut parens = 0usize;
    let mut brackets = 0usize;
    let mut braces = 0usize;
    let mut can_start_regex = true;
    while i < s.len() {
        let c = s[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if parens == 0 && brackets == 0 && braces == 0 && (c == ',' || c == closing) {
            return i;
        }
        if c == '"' || c == '\'' {
            i = skip_quoted(s, i, c);
            can_start_regex = false;
            continue;
        }
        if c == '`' {
            i = skip_template_literal(s, i, depth + 1, &mut |_| {});
            can_start_regex = false;
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'/') {
            i = skip_line_comment(s, i);
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'*') {
            i = skip_block_comment(s, i);
            continue;
        }
        if c == '/' && can_start_regex {
            i = skip_regex_literal(s, i);
            can_start_regex = false;
            continue;
        }
        if is_ident_start(c) {
            let (ident, end) = read_identifier(s, i).expect("ident start checked");
            can_start_regex = keyword_allows_regex(&ident);
            i = end;
            continue;
        }
        match c {
            '(' => {
                parens += 1;
                can_start_regex = true;
            }
            ')' => {
                parens = parens.saturating_sub(1);
                can_start_regex = false;
            }
            '[' => {
                brackets += 1;
                can_start_regex = true;
            }
            ']' => {
                brackets = brackets.saturating_sub(1);
                can_start_regex = false;
            }
            '{' => {
                braces += 1;
                can_start_regex = true;
            }
            '}' => {
                braces = braces.saturating_sub(1);
                can_start_regex = true;
            }
            _ => {
                can_start_regex = !c.is_ascii_digit();
            }
        }
        i += 1;
    }
    s.len()
}

fn read_object_literal(s: &[char], start: usize, depth: usize) -> Option<(Value, usize)> {
    if depth >= MAX_PARSE_DEPTH || s.get(start) != Some(&'{') {
        return None;
    }
    let mut map = Map::new();
    let mut i = skip_trivia(s, start + 1);
    while i < s.len() {
        if s[i] == '}' {
            return Some((Value::Object(map), i + 1));
        }
        if s[i] == ',' {
            i = skip_trivia(s, i + 1);
            continue;
        }
        let key_parsed = match s[i] {
            '"' | '\'' => read_quoted_string(s, i),
            '`' => read_static_template(s, i),
            c if is_ident_start(c) => read_identifier(s, i),
            _ => None,
        };
        if let Some((key, after_key)) = key_parsed {
            let colon = skip_trivia(s, after_key);
            if s.get(colon) == Some(&':') {
                let val_start = skip_trivia(s, colon + 1);
                if let Some((val, after_val)) =
                    read_static_value(s, val_start, depth + 1, &[',', '}'])
                {
                    map.insert(key, val);
                    i = skip_trivia(s, after_val);
                    if s.get(i) == Some(&',') {
                        i = skip_trivia(s, i + 1);
                    }
                    continue;
                }
                i = skip_expression_until(s, val_start, '}', depth + 1);
                continue;
            }
        }
        i = skip_expression_until(s, i, '}', depth + 1);
    }
    // Truncated mid-stream object literal: keep whatever complete entries were already parsed.
    Some((Value::Object(map), s.len()))
}

fn read_array_literal(s: &[char], start: usize, depth: usize) -> Option<(Value, usize)> {
    if depth >= MAX_PARSE_DEPTH || s.get(start) != Some(&'[') {
        return None;
    }
    let mut items = Vec::new();
    let mut i = skip_trivia(s, start + 1);
    while i < s.len() {
        if s[i] == ']' {
            return Some((Value::Array(items), i + 1));
        }
        if s[i] == ',' {
            i = skip_trivia(s, i + 1);
            continue;
        }
        let (val, after_val) = read_static_value(s, i, depth + 1, &[',', ']'])?;
        items.push(val);
        i = skip_trivia(s, after_val);
        if s.get(i) == Some(&',') {
            i = skip_trivia(s, i + 1);
        }
    }
    None
}

fn read_static_value(
    s: &[char],
    start: usize,
    depth: usize,
    stops: &[char],
) -> Option<(Value, usize)> {
    if depth >= MAX_PARSE_DEPTH {
        return None;
    }
    let i = skip_trivia(s, start);
    let &ch = s.get(i)?;
    let (val, end) = match ch {
        '"' | '\'' | '`' => {
            let (text, next) = read_string_like(s, i)?;
            (Value::String(text), next)
        }
        '{' => read_object_literal(s, i, depth + 1)?,
        '[' => read_array_literal(s, i, depth + 1)?,
        '-' | '0'..='9' => {
            let (num, next) = read_number(s, i)?;
            // Avoid emitting an incomplete trailing digit sequence when a chunk ends mid-number.
            if !stops.is_empty() && next == s.len() {
                return None;
            }
            (num, next)
        }
        c if is_ident_start(c) => {
            let (ident, next) = read_identifier(s, i)?;
            let val = match ident.as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                "null" => Value::Null,
                _ => return None,
            };
            (val, next)
        }
        _ => return None,
    };
    is_value_boundary(s, end, stops).then_some((val, end))
}

fn parse_call_input(tool_name: &str, s: &[char], arg_start: usize) -> Value {
    let i = skip_trivia(s, arg_start);
    if i >= s.len() || s[i] == ')' {
        return Value::Object(Map::new());
    }
    if s[i] == '{' {
        return read_object_literal(s, i, 0)
            .filter(|(_, end)| is_value_boundary(s, *end, &[',', ')']))
            .map_or_else(|| Value::Object(Map::new()), |(v, _)| v);
    }
    if let Some((text, end)) = read_string_like(s, i)
        && is_value_boundary(s, end, &[',', ')'])
    {
        return json!({ single_string_parameter(tool_name): text });
    }
    Value::Object(Map::new())
}

fn parse_tools_invocation(
    member: &str,
    s: &[char],
    after_paren: usize,
) -> Option<ParsedCodeModeCall> {
    if is_object_prototype_method(member) {
        return None;
    }
    match member {
        "call" => {
            let i = skip_trivia(s, after_paren);
            let (name, after_name) = read_string_like(s, i)?;
            if name.trim().is_empty() || is_code_mode_tool_name(&name) {
                return None;
            }
            let sep = skip_trivia(s, after_name);
            let input = if s.get(sep) == Some(&',') {
                parse_call_input(&name, s, sep + 1)
            } else {
                Value::Object(Map::new())
            };
            Some(ParsedCodeModeCall {
                tool_name: name,
                input,
            })
        }
        "search" => Some(ParsedCodeModeCall {
            tool_name: "toolSearch".to_owned(),
            input: parse_call_input("toolSearch", s, after_paren),
        }),
        other if is_code_mode_tool_name(other) => None,
        other => Some(ParsedCodeModeCall {
            tool_name: other.to_owned(),
            input: parse_call_input(other, s, after_paren),
        }),
    }
}

fn scan_calls(s: &[char], depth: usize, out: &mut Vec<ParsedCodeModeCall>) {
    if depth >= MAX_PARSE_DEPTH || out.len() >= MAX_PARSED_CALLS {
        return;
    }
    let mut i = 0usize;
    let mut can_start_regex = true;
    let mut prev_was_dot = false;
    while i < s.len() && out.len() < MAX_PARSED_CALLS {
        let c = s[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            i = skip_quoted(s, i, c);
            can_start_regex = false;
            prev_was_dot = false;
            continue;
        }
        if c == '`' {
            i = skip_template_literal(s, i, depth + 1, &mut |expr| {
                scan_calls(expr, depth + 1, out);
            });
            can_start_regex = false;
            prev_was_dot = false;
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'/') {
            i = skip_line_comment(s, i);
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'*') {
            i = skip_block_comment(s, i);
            continue;
        }
        if c == '/' && can_start_regex {
            i = skip_regex_literal(s, i);
            can_start_regex = false;
            prev_was_dot = false;
            continue;
        }
        if c.is_ascii_digit() {
            i = skip_number(s, i);
            can_start_regex = false;
            prev_was_dot = false;
            continue;
        }
        if let Some((ident, end)) = read_identifier(s, i) {
            i = end;
            let is_root_tools = ident == "tools" && !prev_was_dot;
            prev_was_dot = false;
            can_start_regex = keyword_allows_regex(&ident);
            if !is_root_tools {
                continue;
            }
            let mut cursor = skip_trivia(s, i);
            match (s.get(cursor), s.get(cursor + 1)) {
                (Some('?'), Some('.')) => cursor += 2,
                (Some('.'), _) => cursor += 1,
                (Some('['), _) => {}
                _ => continue,
            }
            let property = if s.get(cursor) == Some(&'[') {
                read_bracket_property(s, cursor)
            } else {
                read_identifier(s, skip_trivia(s, cursor))
            };
            let Some((member, prop_end)) = property.filter(|(name, _)| !name.is_empty()) else {
                continue;
            };
            let paren = skip_trivia(s, prop_end);
            if s.get(paren) != Some(&'(') {
                continue;
            }
            if let Some(call) = parse_tools_invocation(&member, s, paren + 1) {
                out.push(call);
            }
            // Continue inside the argument list so nested `tools.*` calls are also discovered.
            i = paren + 1;
            can_start_regex = true;
            prev_was_dot = false;
            continue;
        }
        if c == '.' {
            prev_was_dot = true;
            can_start_regex = false;
        } else if c == '?' && s.get(i + 1) == Some(&'.') {
            i += 2;
            prev_was_dot = true;
            can_start_regex = false;
            continue;
        } else {
            prev_was_dot = false;
            can_start_regex = !matches!(c, ')' | ']');
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_key_and_parent_id_round_trip() {
        let key = code_mode_child_call_key("call_1", "u-1");
        assert_eq!(key, "call_1:codeMode:u-1");
        let item_id = format!("toolCall:t1:{key}");
        assert_eq!(
            code_mode_parent_item_id(&item_id),
            Some("toolCall:t1:call_1")
        );
        assert_eq!(code_mode_root_item_id(&item_id), "toolCall:t1:call_1");
        assert_eq!(code_mode_parent_item_id("toolCall:t1:call_1"), None);
        assert_eq!(
            code_mode_root_item_id("toolCall:t1:call_1"),
            "toolCall:t1:call_1"
        );
        assert_eq!(code_mode_parent_item_id(":codeMode:u-1"), None);
        assert_eq!(
            code_mode_parent_item_id("toolCall:t1:call_1:codeMode:"),
            None
        );
    }

    #[test]
    fn extracts_windows_read_call_with_regex_and_comments() {
        let src = r#"
const raw = await tools.read({ filePath: "C:\\Users\\maxw6\\Documents\\Reports\\.cowork\\.cowork-scratchpad\\codeMode-call_17396528638166435099.json", offset: 1, limit: 1000 });
// Strip read tool's line prefix: tools.bash("ignored")
const cleaned = String(raw).split("\n").map(l => l.replace(/^\d+:\s?'/, "")).join("\n");
/* tools.webFetch("ignored") */
const note = "tools.write('ignored')";
const other = obj.tools.edit({ filePath: "ignored" });
return JSON.parse(cleaned);
"#;
        let calls = extract_code_mode_calls(src);
        assert_eq!(
            calls,
            vec![ParsedCodeModeCall {
                tool_name: "read".into(),
                input: json!({
                    "filePath": r"C:\Users\maxw6\Documents\Reports\.cowork\.cowork-scratchpad\codeMode-call_17396528638166435099.json",
                    "offset": 1,
                    "limit": 1000,
                }),
            }]
        );
    }

    #[test]
    fn extracts_direct_bracket_shorthand_call_and_search_forms() {
        let src = r#"
const s = await tools.search("perplexity");
const s2 = await tools.search({ namespace: "github", query: "issue", limit: 5 });
const r = await tools.call("read", { filePath: "README.md" });
const b = await tools.bash("git status --short");
const m = await tools["mcp__github__search_code"]({ query: "foo" });
const [w1, w2] = await Promise.all([
  tools.webSearch({ query: "lutnick nvidia", maxResults: 3 }),
  tools?.webFetch({ url: `https://example.com/${await tools.glob("*.md")}`, raw: true }),
]);
"#;
        let calls = extract_code_mode_calls(src);
        assert_eq!(
            calls,
            vec![
                ParsedCodeModeCall {
                    tool_name: "toolSearch".into(),
                    input: json!({ "query": "perplexity" }),
                },
                ParsedCodeModeCall {
                    tool_name: "toolSearch".into(),
                    input: json!({ "namespace": "github", "query": "issue", "limit": 5 }),
                },
                ParsedCodeModeCall {
                    tool_name: "read".into(),
                    input: json!({ "filePath": "README.md" }),
                },
                ParsedCodeModeCall {
                    tool_name: "bash".into(),
                    input: json!({ "command": "git status --short" }),
                },
                ParsedCodeModeCall {
                    tool_name: "mcp__github__search_code".into(),
                    input: json!({ "query": "foo" }),
                },
                ParsedCodeModeCall {
                    tool_name: "webSearch".into(),
                    input: json!({ "query": "lutnick nvidia", "maxResults": 3 }),
                },
                ParsedCodeModeCall {
                    tool_name: "webFetch".into(),
                    input: json!({ "raw": true }),
                },
                ParsedCodeModeCall {
                    tool_name: "glob".into(),
                    input: json!({ "pattern": "*.md" }),
                },
            ]
        );
    }

    #[test]
    fn skips_dynamic_expressions_and_handles_partial_streaming_input() {
        let dynamic = r#"await tools.read({ filePath: dir + "/a.rs", offset: 10, limit });"#;
        assert_eq!(
            extract_code_mode_calls(dynamic),
            vec![ParsedCodeModeCall {
                tool_name: "read".into(),
                input: json!({ "offset": 10 }),
            }]
        );

        let partial = r#"const r = await tools.read({ filePath: "notes.md", offset: 12"#;
        assert_eq!(
            extract_code_mode_calls(partial),
            vec![ParsedCodeModeCall {
                tool_name: "read".into(),
                input: json!({ "filePath": "notes.md" }),
            }]
        );
    }

    #[test]
    fn ignores_pure_js_and_object_prototype_methods() {
        assert!(extract_code_mode_calls("const answer = 42;\nreturn answer;").is_empty());
        assert!(extract_code_mode_calls("return tools.toString();").is_empty());
        assert!(extract_code_mode_calls("await tools.call(dynamicName, {});").is_empty());
    }
}
