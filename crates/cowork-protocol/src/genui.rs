//! Shared intermediate representation, safety bounds, and streaming JSON repair helpers for
//! Cowork's inline Generative UI (` ```ui `) system.
//!
//! Kept in `cowork-protocol` with zero extra dependencies so `cowork-visualization`,
//! `cowork-server`, `cowork-desktop`, and future clients share one contract.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Maximum UTF-8 byte length of a single ` ```ui ` source block.
pub const MAX_GENUI_SOURCE_BYTES: usize = 32 * 1024;
/// Maximum serialized UTF-8 byte length of persisted per-block hook state.
pub const MAX_GENUI_STATE_BYTES: usize = 16 * 1024;
/// Maximum serialized UTF-8 byte length returned from a single sandbox evaluation.
pub const MAX_GENUI_OUTPUT_BYTES: usize = 192 * 1024;
/// Maximum total nodes in a rendered UI tree.
pub const MAX_GENUI_NODES: usize = 512;
/// Maximum nesting depth of a rendered UI tree.
pub const MAX_GENUI_DEPTH: usize = 24;
/// Maximum number of registered interactive event handlers per rendered tree.
pub const MAX_GENUI_HANDLERS: usize = 256;
/// Maximum number of React-style hook slots per block instance.
pub const MAX_GENUI_HOOKS: usize = 128;
/// Maximum UTF-8 byte length of a single text leaf or prop string.
pub const MAX_GENUI_TEXT_BYTES: usize = 16 * 1024;
/// Maximum number of inline sanitized SVG elements rasterized per rendered tree.
pub const MAX_GENUI_SVGS: usize = 16;

/// Semantic theme snapshot injected into GenUI blocks as `theme` (and `dark`).
/// Values are sRGB hex strings derived from the active client theme tokens.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiTheme {
    pub dark: bool,
    pub bg: String,
    pub surface: String,
    pub well: String,
    pub border: String,
    pub text: String,
    pub muted: String,
    pub faint: String,
    pub accent: String,
    pub accent_soft: String,
    pub success: String,
    pub warning: String,
    pub danger: String,
    pub info: String,
    pub chart: [String; 6],
}

impl Default for UiTheme {
    fn default() -> Self {
        Self::light_default()
    }
}

impl UiTheme {
    /// Default light palette used by tests and headless harnesses when no host theme is supplied.
    pub fn light_default() -> Self {
        Self {
            dark: false,
            bg: "#ffffff".into(),
            surface: "#fafafa".into(),
            well: "#f4f4f5".into(),
            border: "#e4e4e7".into(),
            text: "#18181b".into(),
            muted: "#52525b".into(),
            faint: "#71717a".into(),
            accent: "#c25e2a".into(),
            accent_soft: "#f7e7dd".into(),
            success: "#047857".into(),
            warning: "#b45309".into(),
            danger: "#dc2626".into(),
            info: "#1d4ed8".into(),
            chart: [
                "#2563eb".into(),
                "#0d9488".into(),
                "#d97706".into(),
                "#9333ea".into(),
                "#e11d48".into(),
                "#64748b".into(),
            ],
        }
    }

    /// Default dark palette used by tests and headless harnesses when no host theme is supplied.
    pub fn dark_default() -> Self {
        Self {
            dark: true,
            bg: "#161618".into(),
            surface: "#1d1d21".into(),
            well: "#232327".into(),
            border: "#2f2f36".into(),
            text: "#ececef".into(),
            muted: "#a1a1aa".into(),
            faint: "#71717a".into(),
            accent: "#e07a47".into(),
            accent_soft: "#33221a".into(),
            success: "#34d399".into(),
            warning: "#fbbf24".into(),
            danger: "#f87171".into(),
            info: "#60a5fa".into(),
            chart: [
                "#60a5fa".into(),
                "#2dd4bf".into(),
                "#fbbf24".into(),
                "#c084fc".into(),
                "#fb7185".into(),
                "#94a3b8".into(),
            ],
        }
    }
}

/// Platform-neutral virtual UI node emitted by the sandboxed GenUI runtime.
/// Event handler IDs are stored in a dedicated map so untrusted data props cannot spoof handlers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum UiNode {
    Text {
        text: String,
    },
    Element {
        tag: String,
        #[serde(default)]
        key: String,
        #[serde(default)]
        props: Map<String, Value>,
        #[serde(default)]
        handlers: BTreeMap<String, String>,
        #[serde(default)]
        children: Vec<UiNode>,
    },
    Fragment {
        #[serde(default)]
        children: Vec<UiNode>,
    },
}

/// An interaction dispatched from a native renderer back into the sandboxed GenUI runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiEvent {
    pub handler: String,
    #[serde(default)]
    pub payload: Value,
}

/// Hook-slot state persisted in memory across streaming deltas, events, and theme switches.
/// Keys are deterministic `(component_path, hook_index)` identifiers produced by the runtime.
pub type UiStateSnapshot = BTreeMap<String, Value>;

/// Output produced by evaluating a compiled GenUI program against a state snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiEvalResult {
    pub tree: UiNode,
    #[serde(default)]
    pub state: UiStateSnapshot,
}

/// Compiled JavaScript program ready to execute inside the sandboxed runtime.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompiledUiProgram {
    pub code: String,
    pub source_hash: String,
    pub complete: bool,
}

/// Normalizes primitive aliases and familiar HTML tag names to canonical GenUI primitive names.
pub fn canonical_tag(raw: &str) -> &str {
    match raw {
        "Stack" | "VStack" | "Box" | "div" | "section" | "main" | "article" | "header"
        | "footer" | "aside" | "nav" | "form" => "Stack",
        "Row" | "HStack" => "Row",
        "Grid" => "Grid",
        "Card" => "Card",
        "Well" | "Surface" | "Panel" => "Well",
        "Divider" | "hr" => "Divider",
        "Connector" | "Arrow" => "Connector",
        "Spacer" => "Spacer",
        "Heading" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "Heading",
        "SectionHeader" | "SectionTitle" => "SectionHeader",
        "Text" | "p" | "span" | "label" | "small" | "strong" | "b" | "em" | "i" | "code" => "Text",
        "Markdown" => "Markdown",
        "Formula" | "Equation" | "Latex" | "MathBlock" => "Math",
        "Badge" | "Tag" | "Pill" => "Badge",
        "StatusDot" | "Status" => "StatusDot",
        "Icon" => "Icon",
        "Kbd" | "Shortcut" | "Keybind" | "kbd" => "Kbd",
        "Avatar" => "Avatar",
        "AvatarGroup" => "AvatarGroup",
        "Stat" | "Metric" => "Stat",
        "Callout" | "Alert" | "Banner" => "Callout",
        "EmptyState" | "Empty" => "EmptyState",
        "KeyValue" | "KV" => "KeyValue",
        "Progress" | "progress" | "Meter" => "Progress",
        "Gauge" | "Ring" | "ProgressRing" | "RadialProgress" => "Gauge",
        "Donut" | "Pie" => "Donut",
        "Sparkline" | "MiniChart" => "Sparkline",
        "Diff" => "Diff",
        "Table" | "DataTable" => "Table",
        "CodeBlock" | "Code" | "Pre" => "CodeBlock",
        "Terminal" | "Command" | "Shell" => "Terminal",
        "Timeline" => "Timeline",
        "Steps" | "StepIndicator" | "Wizard" => "Steps",
        "Tree" | "FileTree" | "TreeView" => "Tree",
        "Chart" => "Chart",
        "Mermaid" | "Diagram" => "Mermaid",
        "Svg" | "svg" => "Svg",
        "Image" | "img" => "Image",
        "QrCode" | "QR" => "QrCode",
        "Link" | "a" | "ExternalLink" => "Link",
        "Spinner" | "Loader" => "Spinner",
        "Skeleton" => "Skeleton",
        "Button" | "button" => "Button",
        "Checkbox" => "Checkbox",
        "Switch" | "Toggle" => "Switch",
        "Slider" => "Slider",
        "RangeSlider" | "Range" => "RangeSlider",
        "Segmented" => "Segmented",
        "RadioGroup" | "Radio" | "Radios" => "RadioGroup",
        "Select" | "Dropdown" => "Select",
        "Chips" | "ChipGroup" | "FilterChips" | "TagGroup" => "Chips",
        "Rating" | "Stars" => "Rating",
        "DatePicker" | "DateInput" | "DateField" => "DatePicker",
        "Calendar" => "Calendar",
        "Stepper" => "Stepper",
        "Input" | "TextInput" | "input" => "Input",
        "TextArea" | "Textarea" | "textarea" | "MultilineInput" => "TextArea",
        "Disclosure" | "Details" => "Disclosure",
        "Accordion" => "Accordion",
        "FileRow" => "FileRow",
        "Handoff" => "Handoff",
        other => other,
    }
}

/// Validates node count, nesting depth, handler count, tag syntax, and string lengths.
pub fn validate_tree(root: &UiNode) -> Result<(), String> {
    struct Counts {
        nodes: usize,
        handlers: usize,
        svgs: usize,
    }
    fn walk(node: &UiNode, depth: usize, counts: &mut Counts) -> Result<(), String> {
        if depth > MAX_GENUI_DEPTH {
            return Err(format!(
                "UI tree exceeds maximum nesting depth of {MAX_GENUI_DEPTH}"
            ));
        }
        counts.nodes += 1;
        if counts.nodes > MAX_GENUI_NODES {
            return Err(format!(
                "UI tree exceeds maximum of {MAX_GENUI_NODES} nodes"
            ));
        }
        match node {
            UiNode::Text { text } => {
                if text.len() > MAX_GENUI_TEXT_BYTES {
                    return Err("UI text leaf exceeds size limit".into());
                }
            }
            UiNode::Fragment { children } => {
                for child in children {
                    walk(child, depth + 1, counts)?;
                }
            }
            UiNode::Element {
                tag,
                key,
                props,
                handlers,
                children,
            } => {
                if tag.is_empty()
                    || tag.len() > 64
                    || !tag
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                {
                    return Err("UI element has an invalid tag name".into());
                }
                if key.len() > 256 || key.contains(char::is_control) {
                    return Err("UI element key is invalid".into());
                }
                counts.handlers += handlers.len();
                if counts.handlers > MAX_GENUI_HANDLERS {
                    return Err(format!(
                        "UI tree exceeds maximum of {MAX_GENUI_HANDLERS} handlers"
                    ));
                }
                for (event_name, handler_id) in handlers {
                    if event_name.len() > 48
                        || handler_id.is_empty()
                        || handler_id.len() > 256
                        || handler_id.contains(char::is_control)
                    {
                        return Err("UI element handler reference is invalid".into());
                    }
                }
                let is_svg = canonical_tag(tag) == "Svg";
                if is_svg {
                    counts.svgs += 1;
                    if counts.svgs > MAX_GENUI_SVGS {
                        return Err(format!(
                            "UI tree exceeds maximum of {MAX_GENUI_SVGS} SVG elements"
                        ));
                    }
                }
                if props.len() > 64 {
                    return Err("UI element has too many props".into());
                }
                for (k, v) in props {
                    if k.len() > 64 || k.contains(char::is_control) {
                        return Err("UI element prop name is invalid".into());
                    }
                    // Allow SVG markup up to 64 KiB (enforced again by the SVG sanitizer).
                    let limit = if is_svg && k == "markup" {
                        64 * 1024
                    } else {
                        MAX_GENUI_TEXT_BYTES
                    };
                    if let Value::String(s) = v
                        && s.len() > limit
                    {
                        return Err(format!("UI prop `{k}` exceeds size limit"));
                    }
                }
                for child in children {
                    walk(child, depth + 1, counts)?;
                }
            }
        }
        Ok(())
    }
    let mut counts = Counts {
        nodes: 0,
        handlers: 0,
        svgs: 0,
    };
    walk(root, 0, &mut counts)
}

/// Validates hook-slot count and serialized state byte budget.
pub fn validate_state(state: &UiStateSnapshot) -> Result<(), String> {
    if state.len() > MAX_GENUI_HOOKS {
        return Err(format!(
            "UI state exceeds maximum of {MAX_GENUI_HOOKS} hook slots"
        ));
    }
    for key in state.keys() {
        if key.is_empty() || key.len() > 256 || key.contains(char::is_control) {
            return Err("UI state slot key is invalid".into());
        }
    }
    let bytes = serde_json::to_vec(state).map_err(|e| format!("Invalid UI state: {e}"))?;
    if bytes.len() > MAX_GENUI_STATE_BYTES {
        return Err(format!(
            "UI state exceeds {MAX_GENUI_STATE_BYTES} byte limit"
        ));
    }
    Ok(())
}

/// Best-effort completion for an incomplete streaming JSON ` ```ui ` object so declarative
/// blocks can render progressively before their closing fence arrives.
pub fn repair_partial_json(src: &str) -> Option<Value> {
    let trimmed = src.trim_start();
    if !trimmed.starts_with('{') || trimmed.len() > MAX_GENUI_SOURCE_BYTES {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return v.is_object().then_some(v);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Frame {
        Obj,
        Arr,
    }

    let mut stack = Vec::new();
    let mut in_string = false;
    let mut escape = false;
    let mut string_start = 0usize;
    let bytes = trimmed.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => {
                    in_string = true;
                    string_start = i;
                }
                b'{' => stack.push(Frame::Obj),
                b'[' => stack.push(Frame::Arr),
                b'}' if stack.pop() != Some(Frame::Obj) => return None,
                b']' if stack.pop() != Some(Frame::Arr) => return None,
                _ => {}
            }
        }
        i += 1;
    }

    // Build a candidate by cleanly closing an active string or stripping an incomplete tail token.
    let mut body = trimmed.to_owned();
    if in_string {
        // Strip a dangling backslash or incomplete \uXXXX escape at EOF.
        if escape {
            body.pop();
        } else if let Some(u_pos) = body[string_start..].rfind("\\u") {
            let tail_len = body.len() - (string_start + u_pos + 2);
            if tail_len < 4
                && body[string_start + u_pos + 2..]
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit())
            {
                body.truncate(string_start + u_pos);
            }
        }
        body.push('"');
    }

    // Try closing directly, and if that fails (e.g. dangling key, colon, comma, or partial
    // literal like `tru` or `12.`), strip back to the previous `,`, `{`, or `[` boundary.
    let close_all = |mut prefix: String| -> Option<Value> {
        let trimmed_end = prefix.trim_end_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        prefix.truncate(trimmed_end.len());
        // If we ended on `"key":` with no value, remove the incomplete key: pair.
        if prefix.ends_with(':') {
            prefix.pop();
            let before_colon = prefix.trim_end();
            if before_colon.ends_with('"') {
                prefix.truncate(before_colon.len());
                if let Some(open_q) = find_opening_quote(&prefix) {
                    prefix.truncate(open_q);
                }
            }
            let cleaned = prefix.trim_end_matches(|c: char| c.is_ascii_whitespace() || c == ',');
            prefix.truncate(cleaned.len());
        }
        // Recompute unclosed delimiters for the potentially trimmed prefix.
        let mut open = Vec::new();
        let mut str_mode = false;
        let mut esc = false;
        for b in prefix.bytes() {
            if str_mode {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    str_mode = false;
                }
            } else {
                match b {
                    b'"' => str_mode = true,
                    b'{' => open.push('}'),
                    b'[' => open.push(']'),
                    b'}' | b']' => {
                        open.pop()?;
                    }
                    _ => {}
                }
            }
        }
        if str_mode {
            prefix.push('"');
        }
        for ch in open.into_iter().rev() {
            prefix.push(ch);
        }
        serde_json::from_str::<Value>(&prefix)
            .ok()
            .filter(Value::is_object)
    };

    if let Some(v) = close_all(body.clone()) {
        return Some(v);
    }

    // Fallback: step back across the last unquoted `,`, `{`, or `[` (up to 4 boundaries).
    let mut cut = body.len();
    for _ in 0..4 {
        let Some(pos) = last_unquoted_delimiter(&body[..cut]) else {
            break;
        };
        let delim = body.as_bytes()[pos];
        let next_end = if delim == b',' { pos } else { pos + 1 };
        if next_end == 0 {
            break;
        }
        if let Some(v) = close_all(body[..next_end].to_owned()) {
            return Some(v);
        }
        cut = pos;
    }
    None
}

fn find_opening_quote(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.last() != Some(&b'"') {
        return None;
    }
    let mut i = bytes.len().checked_sub(2)?;
    loop {
        if bytes[i] == b'"' {
            let mut slashes = 0usize;
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                slashes += 1;
                j -= 1;
            }
            if slashes.is_multiple_of(2) {
                return Some(i);
            }
        }
        if i == 0 {
            return None;
        }
        i -= 1;
    }
}

fn last_unquoted_delimiter(s: &str) -> Option<usize> {
    let mut in_string = false;
    let mut escape = false;
    let mut last = None;
    for (i, b) in s.bytes().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b',' | b'{' | b'[' => last = Some(i),
                _ => {}
            }
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn repair_partial_json_streams_objects_and_drops_incomplete_tail_entries() {
        assert_eq!(repair_partial_json("{"), Some(json!({})));
        assert_eq!(repair_partial_json("{\"ty"), Some(json!({})));
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"title\":\"Hel"),
            Some(json!({"type": "card", "title": "Hel"}))
        );
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"title\":\"Hi\",\"bo"),
            Some(json!({"type": "card", "title": "Hi"}))
        );
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"title\":\"Hi\",\"body\":"),
            Some(json!({"type": "card", "title": "Hi"}))
        );
        assert_eq!(
            repair_partial_json(
                "{\"type\":\"stats\",\"items\":[{\"label\":\"P95\",\"value\":182},{\"lab"
            ),
            Some(json!({"type": "stats", "items": [{"label": "P95", "value": 182}, {}]}))
        );
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"title\":\"escaped \\"),
            Some(json!({"type": "card", "title": "escaped "}))
        );
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"title\":\"uni \\u00"),
            Some(json!({"type": "card", "title": "uni "}))
        );
        assert_eq!(
            repair_partial_json("{\"type\":\"card\",\"ok\":tr"),
            Some(json!({"type": "card"}))
        );
        assert!(repair_partial_json("<Card />").is_none());
    }

    #[test]
    fn validate_tree_enforces_depth_nodes_and_tag_syntax() {
        let ok = UiNode::Element {
            tag: "Card".into(),
            key: "0".into(),
            props: Map::new(),
            handlers: BTreeMap::new(),
            children: vec![UiNode::Text { text: "hi".into() }],
        };
        assert!(validate_tree(&ok).is_ok());

        let bad_tag = UiNode::Element {
            tag: "<script>".into(),
            key: String::new(),
            props: Map::new(),
            handlers: BTreeMap::new(),
            children: Vec::new(),
        };
        assert!(validate_tree(&bad_tag).is_err());

        let mut deep = UiNode::Text {
            text: "leaf".into(),
        };
        for _ in 0..=MAX_GENUI_DEPTH {
            deep = UiNode::Element {
                tag: "Stack".into(),
                key: String::new(),
                props: Map::new(),
                handlers: BTreeMap::new(),
                children: vec![deep],
            };
        }
        assert!(validate_tree(&deep).is_err());
    }
}
