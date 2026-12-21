//! Sandboxed psychoscript runtime for compiled GenUI programs.
//!
//! Each evaluation runs inside a fresh psychoscript VM run with strict memory (12 MiB),
//! wall-clock (100 ms), value-depth, and serialized output (192 KiB) bounds, plus psychoscript's
//! built-in 512 KiB native stack guard and 10,000-frame call-depth limit. No module loader, DOM,
//! network, filesystem, timers, or Cowork bindings exist inside the realm; `eval` and dynamic
//! `Function` construction are unavailable, and remaining intrinsics/globals are hardened before
//! user code executes.
//!
//! Invoke on a background worker thread, never inside a Rune layout or drawing callback.

use std::collections::{BTreeMap, HashMap};

use cowork_protocol::genui::{
    CompiledUiProgram, MAX_GENUI_DEPTH, MAX_GENUI_HANDLERS, MAX_GENUI_HOOKS, MAX_GENUI_NODES,
    MAX_GENUI_OUTPUT_BYTES, MAX_GENUI_SVGS, MAX_GENUI_TEXT_BYTES, UiEvalResult, UiEvent, UiNode,
    UiStateSnapshot, UiTheme, canonical_tag, validate_state, validate_tree,
};
use psychoscript::{
    Data, DiagnosticKind, HostValue, Limits, MAX_VALUE_DEPTH_LIMIT, ProgramOptions, Runtime,
    Translate, TranslateFunctions, TranslatePromises,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::svg;

const STRIPPED_GLOBALS: &[&str] = &[
    "require",
    "URL",
    "URLSearchParams",
    "Headers",
    "Buffer",
    "TextEncoder",
    "TextDecoder",
    "atob",
    "btoa",
    "crypto",
    "structuredClone",
];

const MEMORY_LIMIT_BYTES: usize = 12 * 1024 * 1024;
const TIME_LIMIT_MS: u64 = 100;
const MAX_SVG_CACHE_ENTRIES: usize = 64;

/// Straight-alpha sRGB RGBA bitmap rasterized from a sanitized inline SVG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedSvg {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Complete output of one sandboxed GenUI evaluation, including any rasterized inline SVGs.
#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedUi {
    pub tree: UiNode,
    pub state: UiStateSnapshot,
    pub svgs: BTreeMap<String, Result<RenderedSvg, String>>,
}

/// Content hash used to key cached inline SVG rasterizations.
pub fn svg_markup_hash(markup: &str) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(markup.as_bytes()))
}

/// Returns `true` when `node` contains at least one non-whitespace text leaf or element.
pub fn has_visible_content(node: &UiNode) -> bool {
    match node {
        UiNode::Text { text } => !text.trim().is_empty(),
        UiNode::Element { .. } => true,
        UiNode::Fragment { children } => children.iter().any(has_visible_content),
    }
}

/// Evaluates `program` against `state` and optional `event` with no cross-call SVG cache.
pub fn evaluate(
    program: &CompiledUiProgram,
    state: &UiStateSnapshot,
    theme: &UiTheme,
    width: f32,
    event: Option<&UiEvent>,
) -> Result<EvaluatedUi, String> {
    let mut cache = HashMap::new();
    evaluate_with_svg_cache(program, state, theme, width, event, &mut cache)
}

/// Evaluates `program` against `state` and optional `event`, reusing cached SVG bitmaps by
/// content hash so unchanged inline `<svg>` diagrams are not re-rasterized on every interaction.
pub fn evaluate_with_svg_cache(
    program: &CompiledUiProgram,
    state: &UiStateSnapshot,
    theme: &UiTheme,
    width: f32,
    event: Option<&UiEvent>,
    svg_cache: &mut HashMap<String, RenderedSvg>,
) -> Result<EvaluatedUi, String> {
    validate_state(state)?;
    let clamped_width = if width.is_finite() {
        width.clamp(160.0, 2400.0)
    } else {
        720.0
    };
    let input = json!({
        "state": state,
        "theme": theme,
        "dark": theme.dark,
        "width": clamped_width,
        "event": event,
        "complete": program.complete,
    });

    let runtime = Runtime::make()
        .globals(|_run| {
            STRIPPED_GLOBALS
                .iter()
                .map(|&name| (name, HostValue::Undefined))
                .collect::<Vec<_>>()
        })
        .limits(Limits {
            timeout_ms: Some(TIME_LIMIT_MS),
            max_heap_bytes: Some(MEMORY_LIMIT_BYTES as u64),
            max_value_depth: Some(MAX_VALUE_DEPTH_LIMIT),
            ..Limits::default()
        })
        .translate(Translate {
            functions: TranslateFunctions::Drop,
            promises: TranslatePromises::Await,
        });
    let options = ProgramOptions::new().bindings([("__cowork_input", Data::from_json(&input))]);
    let harness = build_harness(&program.code);
    let outcome = runtime.execute_with(harness.as_str(), &options);
    let encoded = match outcome.result {
        Ok(Data::String(s)) => s.to_string_lossy().into_owned(),
        Ok(_) => return Err("UI runtime error: expected serialized JSON string output".into()),
        Err(diag) => {
            if matches!(
                diag.kind,
                DiagnosticKind::TimeoutExceeded
                    | DiagnosticKind::SliceExceeded
                    | DiagnosticKind::StepExceeded
            ) {
                return Err(format!(
                    "UI block exceeded its {TIME_LIMIT_MS} ms JavaScript time limit"
                ));
            }
            let message = diag.message_lossy();
            return Err(format!(
                "UI runtime error: {}",
                message.chars().take(256).collect::<String>()
            ));
        }
    };

    if encoded.len() > MAX_GENUI_OUTPUT_BYTES {
        return Err(format!(
            "UI output exceeds {MAX_GENUI_OUTPUT_BYTES} byte limit"
        ));
    }

    let result: UiEvalResult =
        serde_json::from_str(&encoded).map_err(|e| format!("Invalid UI output: {e}"))?;
    validate_tree(&result.tree)?;
    validate_state(&result.state)?;

    let mut svgs = BTreeMap::new();
    collect_and_rasterize_svgs(&result.tree, svg_cache, &mut svgs);

    Ok(EvaluatedUi {
        tree: result.tree,
        state: result.state,
        svgs,
    })
}

fn collect_and_rasterize_svgs(
    node: &UiNode,
    cache: &mut HashMap<String, RenderedSvg>,
    out: &mut BTreeMap<String, Result<RenderedSvg, String>>,
) {
    match node {
        UiNode::Text { .. } => {}
        UiNode::Fragment { children } => {
            for child in children {
                collect_and_rasterize_svgs(child, cache, out);
            }
        }
        UiNode::Element {
            tag,
            props,
            children,
            ..
        } => {
            if canonical_tag(tag) == "Svg"
                && out.len() < MAX_GENUI_SVGS
                && let Some(markup) = props.get("markup").and_then(Value::as_str)
            {
                let hash = svg_markup_hash(markup);
                if let std::collections::btree_map::Entry::Vacant(slot) = out.entry(hash) {
                    if let Some(cached) = cache.get(slot.key()) {
                        slot.insert(Ok(cached.clone()));
                    } else {
                        let rendered =
                            svg::rasterize_rgba(markup).map(|(width, height, rgba)| RenderedSvg {
                                width,
                                height,
                                rgba,
                            });
                        if let Ok(ok) = &rendered {
                            if cache.len() >= MAX_SVG_CACHE_ENTRIES
                                && let Some(evict) = cache.keys().next().cloned()
                            {
                                cache.remove(&evict);
                            }
                            cache.insert(slot.key().clone(), ok.clone());
                        }
                        slot.insert(rendered);
                    }
                }
            }
            for child in children {
                collect_and_rasterize_svgs(child, cache, out);
            }
        }
    }
}

fn build_harness(compiled_code: &str) -> String {
    let limits = format!(
        "const MAX_NODES={MAX_GENUI_NODES},MAX_DEPTH={MAX_GENUI_DEPTH},MAX_HANDLERS={MAX_GENUI_HANDLERS},MAX_HOOKS={MAX_GENUI_HOOKS},MAX_TEXT={MAX_GENUI_TEXT_BYTES},MAX_SIDE={},MAX_PIXELS={};",
        svg::VISUALIZATION_MAX_SIDE,
        svg::VISUALIZATION_MAX_PIXELS,
    );
    format!(
        r#"return (function(__input) {{
"use strict";
const __stringify = JSON.stringify;
{limits}
{RUNTIME_JS}
const __userFactory = (function(
  __h, __Frag, __isRenderable, Fragment, React,
  useState, useReducer, useMemo, useCallback, useRef, useId, useEffect, useLayoutEffect,
  Stack, VStack, Box, Row, HStack, Grid, Card, Well, Surface, Panel, Divider, Connector, Arrow, Spacer,
  Heading, SectionHeader, SectionTitle, Text, Markdown, Formula, Equation, Latex, MathBlock,
  Badge, Tag, Pill, StatusDot, Status, Icon, Kbd, Shortcut, Keybind, Avatar, AvatarGroup,
  Stat, Metric, Callout, Alert, Banner, EmptyState, Empty,
  KeyValue, KV, Progress, Meter, Gauge, Ring, ProgressRing, RadialProgress, Donut, Pie, Sparkline, MiniChart,
  Diff, Table, DataTable, CodeBlock, Code, Pre, Terminal, Command, Shell, Timeline, Steps, StepIndicator, Wizard, Tree, FileTree, TreeView,
  Chart, Mermaid, Diagram, Flow, Svg, Image, QrCode, QR, Link, ExternalLink, Spinner, Loader, Skeleton,
  Button, Checkbox, Switch, Toggle, Slider, RangeSlider, Range, Segmented, RadioGroup, Radio, Radios,
  Select, Dropdown, Chips, ChipGroup, FilterChips, TagGroup, Rating, Stars, DatePicker, DateInput, DateField, Calendar,
  Stepper, Input, TextInput, TextArea, Textarea, MultilineInput,
  Disclosure, Details, Accordion, AccordionItem, Tabs, Tab, FileRow, Handoff, List,
  globalThis, self, window, Function, Proxy, require, URL, URLSearchParams, Headers, Buffer, TextEncoder, TextDecoder, atob, btoa, crypto, structuredClone, __cowork_input
) {{
  "use strict";
  {compiled_code}
  return __CoworkGenUi;
}});
__harden();
const __rootFn = __userFactory(
  __h, __Frag, __isRenderable, __Frag, React,
  useState, useReducer, useMemo, useCallback, useRef, useId, useEffect, useLayoutEffect,
  "Stack", "Stack", "Stack", "Row", "Row", "Grid", Card, "Well", "Well", "Well", "Divider", "Connector", "Connector", "Spacer",
  "Heading", "SectionHeader", "SectionHeader", "Text", "Markdown", "Math", "Math", "Math", "Math",
  "Badge", "Badge", "Badge", "StatusDot", "StatusDot", "Icon", "Kbd", "Kbd", "Kbd", "Avatar", "AvatarGroup",
  "Stat", "Stat", "Callout", "Callout", "Callout", "EmptyState", "EmptyState",
  "KeyValue", "KeyValue", "Progress", "Progress", "Gauge", "Gauge", "Gauge", "Gauge", "Donut", "Donut", "Sparkline", "Sparkline",
  "Diff", Table, Table, "CodeBlock", "CodeBlock", "CodeBlock", "Terminal", "Terminal", "Terminal", "Timeline", Steps, Steps, Steps, Tree, Tree, Tree,
  "Chart", "Mermaid", "Mermaid", Flow, "Svg", "Image", "QrCode", "QrCode", "Link", "Link", "Spinner", "Spinner", "Skeleton",
  "Button", "Checkbox", "Switch", "Switch", "Slider", RangeSlider, RangeSlider, "Segmented", RadioGroup, RadioGroup, RadioGroup,
  Select, Select, Chips, Chips, Chips, Chips, Rating, Rating, DatePicker, DatePicker, DatePicker, Calendar,
  "Stepper", "Input", "Input", "TextArea", "TextArea", "TextArea",
  Disclosure, Disclosure, Accordion, AccordionItem, Tabs, Tab, "FileRow", "Handoff", List,
  undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined
);
return __stringify(__run(__rootFn, __input));
}})(__cowork_input);"#
    )
}

const RUNTIME_JS: &str = r##"
const __own = Object.prototype.hasOwnProperty;
const __keys = Object.keys;
const __isArray = Array.isArray;
const __create = Object.create;
const __assign = Object.assign;
const __freeze = Object.freeze;
const __defineProperty = Object.defineProperty;
const __getProto = Object.getPrototypeOf;
// Unforgeable identity sentinels (psychoscript does not allow calling `Symbol(...)`).
const __EL = __freeze(__create(null));
const __Frag = __freeze(__create(null));

function __harden() {
  try { delete globalThis.eval; } catch (_) {}
  try { __defineProperty(globalThis, "eval", { value: undefined, writable: false, configurable: false }); } catch (_) {}
  try { __defineProperty(globalThis, "Function", { value: undefined, writable: false, configurable: false }); } catch (_) {}
  try {
    for (const sample of [
      function(){},
      async function(){},
      function*(){},
      async function*(){},
    ]) {
      const proto = __getProto(sample);
      if (!proto) continue;
      const ctor = proto.constructor;
      try {
        __defineProperty(proto, "constructor", { value: undefined, writable: false, configurable: false });
      } catch (_) {}
      if (ctor && ctor.prototype) {
        try {
          __defineProperty(ctor.prototype, "constructor", { value: undefined, writable: false, configurable: false });
        } catch (_) {}
      }
    }
  } catch (_) {}
  for (const obj of [
    Object.prototype,
    Array.prototype,
    String.prototype,
    Number.prototype,
    Boolean.prototype,
    RegExp.prototype,
    Date.prototype,
    Math,
    JSON,
  ]) {
    try { __freeze(obj); } catch (_) {}
  }
}

function __flatten(items, out) {
  for (let i = 0; i < items.length; i++) {
    const c = items[i];
    if (c === null || c === undefined || typeof c === "boolean") continue;
    if (__isArray(c)) {
      __flatten(c, out);
    } else {
      out.push(c);
    }
  }
  return out;
}

function __h(type, props) {
  const raw = [];
  for (let i = 2; i < arguments.length; i++) raw.push(arguments[i]);
  const children = __flatten(raw, []);
  const cleanProps = props ? __assign(__create(null), props) : __create(null);
  return { $$typeof: __EL, type, props: cleanProps, children };
}

function __isRenderable(v) {
  if (!v) return false;
  if (v.$$typeof === __EL) return true;
  if (__isArray(v)) {
    for (let i = 0; i < v.length; i++) {
      if (__isRenderable(v[i])) return true;
    }
  }
  return false;
}

let __hooks = __create(null);
let __persisted = __create(null);
let __activeTheme = __create(null);
let __hookCount = 0;
let __currentPath = "0";
let __currentHookIdx = 0;
let __rendering = false;
let __dirty = false;
let __handlers = __create(null);
let __handlerCount = 0;
let __nodeCount = 0;

function __sanitizeValue(val, depth) {
  if (depth > 16) return null;
  if (val === null || val === undefined) return null;
  const t = typeof val;
  if (t === "boolean") return val;
  if (t === "number") return Number.isFinite(val) ? val : null;
  if (t === "string") return val.length > MAX_TEXT ? val.slice(0, MAX_TEXT) : val;
  if (t === "bigint") return String(val);
  if (t !== "object") return null;
  if (__isArray(val)) {
    const arr = [];
    const n = Math.min(val.length, 256);
    for (let i = 0; i < n; i++) arr.push(__sanitizeValue(val[i], depth + 1));
    return arr;
  }
  const out = {};
  const ks = __keys(val);
  const n = Math.min(ks.length, 64);
  for (let i = 0; i < n; i++) {
    const k = ks[i];
    if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
    const v = val[k];
    if (v === undefined || typeof v === "function" || typeof v === "symbol") continue;
    out[k] = __sanitizeValue(v, depth + 1);
  }
  return out;
}

function __nextSlot(explicitKey) {
  if (!__rendering) throw new Error("Hooks may only be called during render");
  const idx = __currentHookIdx++;
  if (typeof explicitKey === "string" && explicitKey.length > 0 && explicitKey.length <= 64) {
    return __currentPath + "$" + explicitKey;
  }
  return __currentPath + "#" + idx;
}

function __setSlot(slot, value, persist) {
  if (!__own.call(__hooks, slot)) {
    if (__hookCount >= MAX_HOOKS) throw new Error("Too many UI state slots");
    __hookCount++;
  }
  __hooks[slot] = value;
  if (persist) __persisted[slot] = true;
}

function useState(initial, explicitKey) {
  const slot = __nextSlot(explicitKey);
  if (!__own.call(__hooks, slot)) {
    const initVal = typeof initial === "function" ? initial() : initial;
    __setSlot(slot, __sanitizeValue(initVal, 0), false);
  }
  const setter = (next) => {
    if (__rendering) return;
    const prev = __hooks[slot];
    const resolved = typeof next === "function" ? next(prev) : next;
    const clean = __sanitizeValue(resolved, 0);
    if (!Object.is(prev, clean) && JSON.stringify(prev) !== JSON.stringify(clean)) {
      __setSlot(slot, clean, true);
      __dirty = true;
    }
  };
  return [__hooks[slot], setter];
}

function useReducer(reducer, initialArg, init) {
  const [state, setState] = useState(() => (typeof init === "function" ? init(initialArg) : initialArg));
  const dispatch = (action) => setState((prev) => reducer(prev, action));
  return [state, dispatch];
}

function useMemo(factory) {
  __nextSlot();
  return typeof factory === "function" ? factory() : undefined;
}

function useCallback(fn) {
  __nextSlot();
  return fn;
}

function useRef(initial) {
  const slot = __nextSlot();
  if (!__own.call(__hooks, slot)) {
    __setSlot(slot, __sanitizeValue(initial, 0), false);
  }
  const ref = {};
  __defineProperty(ref, "current", {
    enumerable: true,
    get() { return __hooks[slot]; },
    set(v) { __setSlot(slot, __sanitizeValue(v, 0), !__rendering); },
  });
  return ref;
}

function useId() {
  return __nextSlot() + ":id";
}

function useEffect() {}
function useLayoutEffect() {}

const React = __freeze({
  createElement: __h,
  Fragment: __Frag,
  useState,
  useReducer,
  useMemo,
  useCallback,
  useRef,
  useId,
  useEffect,
  useLayoutEffect,
});

function Tab() { return null; }

function __collectStaticImages(node, out, seen, depth) {
  if (!node || depth > 12 || out.length >= 16) return;
  if (__isArray(node)) {
    for (let i = 0; i < node.length && out.length < 16; i++) {
      __collectStaticImages(node[i], out, seen, depth + 1);
    }
    return;
  }
  if (node.$$typeof !== __EL) return;
  if (node.type === "Image" || node.type === "img") {
    const src = node.props && typeof node.props.src === "string" ? node.props.src.trim() : "";
    if (src && src.length <= MAX_TEXT && !__own.call(seen, src)) {
      seen[src] = true;
      out.push(src);
    }
    return;
  }
  if (typeof node.type === "function") {
    if (node.children && node.children.length) {
      __collectStaticImages(node.children, out, seen, depth + 1);
    }
    return;
  }
  if (node.children && node.children.length) {
    __collectStaticImages(node.children, out, seen, depth + 1);
  }
}

function Tabs(props) {
  const raw = props && props.children !== undefined
    ? (__isArray(props.children) ? props.children : [props.children])
    : [];
  const flat = __flatten(raw, []);
  const tabEls = flat.filter((c) => c && c.$$typeof === __EL && c.type === Tab);
  if (tabEls.length === 0) {
    const rest = __assign({}, props);
    delete rest.children;
    rest.tabs = true;
    return __h("Segmented", rest);
  }
  const options = tabEls.map((t, i) => ({
    label: String(t.props.label ?? t.props.title ?? ("Tab " + (i + 1))),
    value: String(t.props.value ?? t.props.label ?? t.props.title ?? i),
  }));
  const controlled = props && props.value !== undefined && props.value !== null;
  const fallbackVal = String(props?.defaultValue ?? options[0].value);
  const [inner, setInner] = useState(fallbackVal);
  const active = controlled ? String(props.value) : String(inner ?? fallbackVal);
  const onChange = (next) => {
    const s = String(next);
    if (!controlled) setInner(s);
    if (props && typeof props.onChange === "function") props.onChange(s);
  };
  let chosenIdx = options.findIndex((o) => o.value === active);
  if (chosenIdx < 0) chosenIdx = 0;
  const chosen = tabEls[chosenIdx];
  const preloadImages = [];
  const seen = __create(null);
  for (let i = 0; i < tabEls.length; i++) {
    if (i !== chosenIdx) {
      __collectStaticImages(tabEls[i].children, preloadImages, seen, 0);
    }
  }
  const stackProps = { gap: props?.gap ?? "md" };
  if (preloadImages.length > 0) stackProps.preloadImages = preloadImages;
  const hasExplicitLabel = Boolean(props && typeof props.label === "string" && props.label.trim());
  return __h(
    "Stack",
    stackProps,
    __h("Segmented", { options, value: active, onChange, label: hasExplicitLabel ? props.label : "Tabs", hideLabel: !hasExplicitLabel, tabs: true }),
    ...(chosen.children || [])
  );
}

function Disclosure(props) {
  const controlled = props && props.open !== undefined;
  const [inner, setInner] = useState(Boolean(props?.defaultOpen));
  const open = controlled ? Boolean(props.open) : Boolean(inner);
  const onToggle = (next) => {
    const b = Boolean(next);
    if (!controlled) setInner(b);
    if (props && typeof props.onToggle === "function") props.onToggle(b);
    else if (props && typeof props.onChange === "function") props.onChange(b);
  };
  const rest = __assign({}, props);
  const children = rest.children !== undefined
    ? (__isArray(rest.children) ? rest.children : [rest.children])
    : [];
  delete rest.children;
  delete rest.defaultOpen;
  rest.open = open;
  rest.onToggle = onToggle;
  return __h("Disclosure", rest, ...children);
}

function List(props) {
  const rest = __assign({}, props);
  const children = rest.children !== undefined
    ? (__isArray(rest.children) ? rest.children : [rest.children])
    : [];
  delete rest.children;
  if (rest.gap === undefined) rest.gap = "xs";
  return __h("Stack", rest, ...children);
}

function Select(props) {
  const p = props || {};
  const controlled = p.value !== undefined;
  const fallback = p.defaultValue !== undefined ? p.defaultValue : null;
  const [inner, setInner] = useState(fallback);
  const value = controlled ? p.value : inner;
  const onChange = (next) => {
    if (!controlled) setInner(next);
    if (typeof p.onChange === "function") p.onChange(next);
    else if (typeof p.onSelect === "function") p.onSelect(next);
    else if (typeof p.onPick === "function") p.onPick(next);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  rest.value = value;
  rest.onChange = onChange;
  return __h("Select", rest);
}

function Chips(props) {
  const p = props || {};
  const controlled = p.value !== undefined;
  const seed = controlled ? p.value : p.defaultValue;
  const multiple = p.multiple !== undefined
    ? Boolean(p.multiple)
    : !(typeof seed === "string" || typeof seed === "number");
  const fallback = p.defaultValue !== undefined ? p.defaultValue : (multiple ? [] : null);
  const [inner, setInner] = useState(fallback);
  const value = controlled ? p.value : inner;
  const onChange = (next) => {
    if (!controlled) setInner(next);
    if (typeof p.onChange === "function") p.onChange(next);
    else if (typeof p.onSelect === "function") p.onSelect(next);
    else if (typeof p.onPick === "function") p.onPick(next);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  rest.multiple = multiple;
  rest.value = value;
  rest.onChange = onChange;
  return __h("Chips", rest);
}

function __CollapsibleCard(props) {
  const p = props || {};
  const controlled = p.open !== undefined;
  const [inner, setInner] = useState(p.defaultOpen !== undefined ? Boolean(p.defaultOpen) : true);
  const open = controlled ? Boolean(p.open) : Boolean(inner);
  const onToggle = (next) => {
    const b = Boolean(next);
    if (!controlled) setInner(b);
    if (typeof p.onToggle === "function") p.onToggle(b);
    else if (typeof p.onChange === "function") p.onChange(b);
  };
  const rest = __assign({}, p);
  const children = rest.children !== undefined
    ? (__isArray(rest.children) ? rest.children : [rest.children])
    : [];
  delete rest.children;
  delete rest.defaultOpen;
  rest.collapsible = true;
  rest.open = open;
  rest.onToggle = onToggle;
  return __h("Card", rest, ...children);
}

function Card(props) {
  const p = props || {};
  const children = p.children !== undefined
    ? (__isArray(p.children) ? p.children : [p.children])
    : [];
  if (p.collapsible || p.open !== undefined) {
    return __h(__CollapsibleCard, p, ...children);
  }
  const rest = __assign({}, p);
  delete rest.children;
  return __h("Card", rest, ...children);
}

function AccordionItem() { return null; }

function __AccordionGroup(props) {
  const p = props || {};
  const rawItems = p.__items || [];
  const multiple = Boolean(p.multiple);
  const normalizeOpen = (val) => {
    if (__isArray(val)) return val.map(String);
    if (val === null || val === undefined || val === false) return [];
    return [String(val)];
  };
  const controlled = p.open !== undefined || p.value !== undefined;
  const seed = p.defaultOpen !== undefined ? p.defaultOpen : p.defaultValue;
  const initial = seed !== undefined
    ? normalizeOpen(seed)
    : rawItems.filter((it) => it.defaultOpen).map((it) => it.id);
  const [inner, setInner] = useState(multiple ? initial : initial.slice(0, 1));
  const active = controlled
    ? normalizeOpen(p.open !== undefined ? p.open : p.value)
    : (__isArray(inner) ? inner.map(String) : []);
  const onToggle = (id) => {
    const key = String(id);
    const isOpen = active.includes(key);
    let next;
    if (multiple) {
      next = isOpen ? active.filter((x) => x !== key) : active.concat([key]);
    } else {
      next = isOpen ? [] : [key];
    }
    if (!controlled) setInner(next);
    if (typeof p.onToggle === "function") p.onToggle(multiple ? next : (next[0] ?? null));
    else if (typeof p.onChange === "function") p.onChange(multiple ? next : (next[0] ?? null));
  };
  const rendered = rawItems.map((it) => {
    const open = active.includes(it.id);
    const itemProps = {
      key: it.id,
      title: it.title,
      subtitle: it.subtitle,
      badge: it.badge,
      badgeTone: it.badgeTone,
      open,
      grouped: true,
      onToggle: () => onToggle(it.id),
    };
    const kids = it.children && it.children.length
      ? it.children
      : (it.content !== undefined && it.content !== null ? [__h("Markdown", { content: String(it.content) })] : []);
    return __h("Disclosure", itemProps, ...kids);
  });
  return __h("Accordion", { multiple }, ...rendered);
}

function Accordion(props) {
  const p = props || {};
  const raw = p.children !== undefined
    ? (__isArray(p.children) ? p.children : [p.children])
    : [];
  const flat = __flatten(raw, []);
  if (__isArray(p.items)) {
    const items = p.items
      .filter((it) => it && typeof it === "object")
      .slice(0, 32)
      .map((it, i) => ({
        id: String(it.id ?? it.value ?? i),
        title: String(it.title ?? it.label ?? ("Section " + (i + 1))),
        subtitle: it.subtitle !== undefined ? String(it.subtitle) : undefined,
        badge: it.badge !== undefined ? String(it.badge) : undefined,
        badgeTone: it.badgeTone !== undefined ? String(it.badgeTone) : undefined,
        defaultOpen: Boolean(it.defaultOpen),
        content: it.content !== undefined ? it.content : it.body,
        children: [],
      }));
    const next = __assign({}, p, { __items: items });
    delete next.children;
    delete next.items;
    return __h(__AccordionGroup, next);
  }
  const slotEls = flat.filter((c) => c && c.$$typeof === __EL && (c.type === AccordionItem || c.type === Disclosure || c.type === "Disclosure" || c.type === "AccordionItem"));
  const hasAccordionItem = slotEls.some((c) => c.type === AccordionItem || c.type === "AccordionItem");
  if ((hasAccordionItem || slotEls.length >= 2) && p.title === undefined) {
    const items = slotEls.slice(0, 32).map((c, i) => ({
      id: String(c.props?.id ?? c.props?.value ?? i),
      title: String(c.props?.title ?? c.props?.label ?? ("Section " + (i + 1))),
      subtitle: c.props?.subtitle !== undefined ? String(c.props.subtitle) : undefined,
      badge: c.props?.badge !== undefined ? String(c.props.badge) : undefined,
      badgeTone: c.props?.badgeTone !== undefined ? String(c.props.badgeTone) : undefined,
      defaultOpen: Boolean(c.props?.defaultOpen || c.props?.open),
      content: c.props?.content ?? c.props?.body,
      children: c.children || [],
    }));
    const next = __assign({}, p, { __items: items });
    delete next.children;
    return __h(__AccordionGroup, next);
  }
  return __h(Disclosure, p, ...flat);
}

function RadioGroup(props) {
  const p = props || {};
  const controlled = p.value !== undefined;
  const fallback = p.defaultValue !== undefined ? p.defaultValue : null;
  const [inner, setInner] = useState(fallback);
  const value = controlled ? p.value : inner;
  const onChange = (next) => {
    if (!controlled) setInner(next);
    if (typeof p.onChange === "function") p.onChange(next);
    else if (typeof p.onSelect === "function") p.onSelect(next);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  rest.value = value;
  rest.onChange = onChange;
  return __h("RadioGroup", rest);
}

function RangeSlider(props) {
  const p = props || {};
  const min = Number.isFinite(Number(p.min)) ? Number(p.min) : 0;
  const max = Number.isFinite(Number(p.max)) ? Number(p.max) : 100;
  const controlled = __isArray(p.value) && p.value.length >= 2;
  const fallback = __isArray(p.defaultValue) && p.defaultValue.length >= 2
    ? [Number(p.defaultValue[0]), Number(p.defaultValue[1])]
    : [min, max];
  const [inner, setInner] = useState(fallback);
  const value = controlled ? [Number(p.value[0]), Number(p.value[1])] : (__isArray(inner) && inner.length >= 2 ? inner : fallback);
  const onChange = (next) => {
    if (!__isArray(next) || next.length < 2) return;
    const pair = [Number(next[0]), Number(next[1])];
    if (!controlled) setInner(pair);
    if (typeof p.onChange === "function") p.onChange(pair);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  rest.value = value;
  rest.onChange = onChange;
  return __h("RangeSlider", rest);
}

function Rating(props) {
  const p = props || {};
  const controlled = p.value !== undefined;
  const fallback = Number.isFinite(Number(p.defaultValue)) ? Number(p.defaultValue) : 0;
  const [inner, setInner] = useState(fallback);
  const value = controlled ? Number(p.value) : Number(inner);
  const readOnly = p.readOnly !== undefined
    ? Boolean(p.readOnly)
    : (controlled && typeof p.onChange !== "function" && typeof p.onSelect !== "function");
  const onChange = (next) => {
    if (readOnly) return;
    const n = Number(next);
    if (!controlled) setInner(n);
    if (typeof p.onChange === "function") p.onChange(n);
    else if (typeof p.onSelect === "function") p.onSelect(n);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  rest.value = Number.isFinite(value) ? value : 0;
  rest.readOnly = readOnly;
  if (!readOnly) rest.onChange = onChange;
  return __h("Rating", rest);
}

function __dateMonthOf(raw) {
  if (typeof raw !== "string") return null;
  const m = /^(\d{4})-(\d{2})(?:-\d{2})?/.exec(raw.trim());
  if (!m) return null;
  const mo = Number(m[2]);
  if (mo < 1 || mo > 12) return null;
  return m[1] + "-" + m[2];
}

function __DateControl(props, defaultInline) {
  const p = props || {};
  const controlled = p.value !== undefined;
  const fallback = typeof p.defaultValue === "string" ? p.defaultValue : null;
  const [inner, setInner] = useState(fallback);
  const value = controlled ? (p.value ?? null) : inner;
  const initMonth = __dateMonthOf(value) || __dateMonthOf(p.defaultMonth) || __dateMonthOf(p.month) || null;
  const [viewMonth, setViewMonth] = useState(initMonth);
  const onChange = (next) => {
    const v = typeof next === "string" ? next : null;
    if (!controlled) setInner(v);
    const mo = __dateMonthOf(v);
    if (mo) setViewMonth(mo);
    if (typeof p.onChange === "function") p.onChange(v);
    else if (typeof p.onSelect === "function") p.onSelect(v);
  };
  const onNavigate = (nextMonth) => {
    const mo = __dateMonthOf(nextMonth);
    if (mo) {
      setViewMonth(mo);
      if (typeof p.onNavigate === "function") p.onNavigate(mo);
    }
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultValue;
  delete rest.defaultMonth;
  rest.value = value;
  rest.viewMonth = __dateMonthOf(p.month) || viewMonth || __dateMonthOf(value);
  rest.inline = p.inline !== undefined ? Boolean(p.inline) : defaultInline;
  rest.onChange = onChange;
  rest.onNavigate = onNavigate;
  return __h(defaultInline ? "Calendar" : "DatePicker", rest);
}

function DatePicker(props) { return __DateControl(props, false); }
function Calendar(props) { return __DateControl(props, true); }

function Steps(props) {
  const p = props || {};
  const controlled = p.current !== undefined;
  const fallback = Number.isFinite(Number(p.defaultCurrent)) ? Number(p.defaultCurrent) : 0;
  const [inner, setInner] = useState(fallback);
  const current = controlled ? Number(p.current) : Number(inner);
  const interactive = Boolean(p.clickable || typeof p.onChange === "function" || typeof p.onSelect === "function" || p.defaultCurrent !== undefined);
  const onChange = (idx) => {
    const n = Number(idx);
    if (!Number.isFinite(n)) return;
    if (!controlled) setInner(n);
    if (typeof p.onChange === "function") p.onChange(n);
    else if (typeof p.onSelect === "function") p.onSelect(n);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultCurrent;
  rest.current = Number.isFinite(current) ? current : 0;
  if (interactive) rest.onChange = onChange;
  return __h("Steps", rest);
}

function __collectTreeExpanded(nodes, prefix, expandAll, out, depth) {
  if (!__isArray(nodes) || depth > 8) return;
  for (let i = 0; i < nodes.length && out.length < 128; i++) {
    const n = nodes[i];
    if (!n || typeof n !== "object") continue;
    const id = String(n.id !== undefined ? n.id : (prefix ? prefix + "." + i : i));
    const kids = __isArray(n.children) ? n.children : [];
    if (kids.length > 0 && (expandAll || n.defaultOpen)) out.push(id);
    if (kids.length > 0) __collectTreeExpanded(kids, id, expandAll, out, depth + 1);
  }
}

function Tree(props) {
  const p = props || {};
  const items = __isArray(p.items) ? p.items : (__isArray(p.nodes) ? p.nodes : []);
  const controlledExp = __isArray(p.expanded);
  const initExp = () => {
    if (__isArray(p.defaultExpanded)) return p.defaultExpanded.map(String);
    const out = [];
    __collectTreeExpanded(items, "", p.defaultExpanded === true || p.defaultExpanded === "all", out, 0);
    return out;
  };
  const [innerExp, setInnerExp] = useState(initExp);
  const expanded = controlledExp ? p.expanded.map(String) : (__isArray(innerExp) ? innerExp.map(String) : []);
  const controlledSel = p.selected !== undefined;
  const [innerSel, setInnerSel] = useState(p.defaultSelected ?? null);
  const selected = controlledSel ? p.selected : innerSel;
  const onToggle = (id) => {
    const key = String(id);
    const next = expanded.includes(key) ? expanded.filter((x) => x !== key) : expanded.concat([key]);
    if (!controlledExp) setInnerExp(next);
    if (typeof p.onToggle === "function") p.onToggle(key, !expanded.includes(key), next);
  };
  const onSelect = (payload) => {
    const id = payload && typeof payload === "object" ? payload.id : payload;
    if (!controlledSel) setInnerSel(id ?? null);
    if (typeof p.onSelect === "function") p.onSelect(payload);
    else if (typeof p.onChange === "function") p.onChange(id ?? null);
  };
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultExpanded;
  delete rest.defaultSelected;
  rest.items = items;
  rest.expanded = expanded;
  rest.selected = selected;
  rest.onToggle = onToggle;
  rest.onSelect = onSelect;
  return __h("Tree", rest);
}

function Table(props) {
  const p = props || {};
  const controlled = p.sortKey !== undefined || p.sortDir !== undefined;
  const initKey = typeof p.defaultSort === "string" ? p.defaultSort : null;
  const initDir = p.defaultSortDir === "desc" ? "desc" : "asc";
  const [inner, setInner] = useState({ key: initKey, dir: initDir });
  const [innerQuery, setInnerQuery] = useState(typeof p.defaultQuery === "string" ? p.defaultQuery : "");
  const [innerPage, setInnerPage] = useState(0);
  const sortKey = controlled ? (p.sortKey ?? null) : (inner && inner.key !== undefined ? inner.key : initKey);
  const sortDir = controlled ? (p.sortDir === "desc" ? "desc" : "asc") : (inner && inner.dir === "desc" ? "desc" : "asc");
  const controlledQuery = p.query !== undefined;
  const query = controlledQuery ? String(p.query ?? "") : String(innerQuery ?? "");
  const controlledPage = p.page !== undefined;
  const page = controlledPage ? Math.max(0, Math.floor(Number(p.page) || 0)) : Math.max(0, Math.floor(Number(innerPage) || 0));
  const onSort = (colKey) => {
    const k = typeof colKey === "string" ? colKey : null;
    let next;
    if (!k) next = { key: null, dir: "asc" };
    else if (sortKey !== k) next = { key: k, dir: "asc" };
    else if (sortDir === "asc") next = { key: k, dir: "desc" };
    else next = { key: null, dir: "asc" };
    if (!controlled) setInner(next);
    if (!controlledPage) setInnerPage(0);
    if (typeof p.onSort === "function") p.onSort(next.key, next.dir);
  };
  const onSearch = (nextQ) => {
    const s = typeof nextQ === "string" ? nextQ : "";
    if (!controlledQuery) setInnerQuery(s);
    if (!controlledPage) setInnerPage(0);
    if (typeof p.onSearch === "function") p.onSearch(s);
  };
  const onPage = (nextP) => {
    const n = Math.max(0, Math.floor(Number(nextP) || 0));
    if (!controlledPage) setInnerPage(n);
    if (typeof p.onPage === "function") p.onPage(n);
  };
  const rowClicks = [];
  let hasRowClick = typeof p.onRowClick === "function" || typeof p.onRowPress === "function";
  if (__isArray(p.rows)) {
    for (let i = 0; i < p.rows.length; i++) {
      const r = p.rows[i];
      if (r && typeof r === "object") {
        const fn = typeof r.onClick === "function" ? r.onClick : (typeof r.onPress === "function" ? r.onPress : null);
        if (fn) {
          rowClicks[i] = fn;
          hasRowClick = true;
        }
      }
    }
  }
  const rest = __assign({}, p);
  delete rest.children;
  delete rest.defaultSort;
  delete rest.defaultSortDir;
  delete rest.defaultQuery;
  rest.sortKey = sortKey;
  rest.sortDir = sortDir;
  rest.query = query;
  rest.page = page;
  if (p.sortable || (__isArray(p.columns) && p.columns.some((c) => c && typeof c === "object" && c.sortable)) || typeof p.onSort === "function") {
    rest.onSort = onSort;
  }
  if (p.searchable || controlledQuery || typeof p.onSearch === "function") {
    rest.onSearch = onSearch;
  }
  if ((Number(p.pageSize) || 0) > 0 || controlledPage || typeof p.onPage === "function") {
    rest.onPage = onPage;
  }
  if (hasRowClick) {
    rest.onRowClick = (idx) => {
      const i = typeof idx === "number" ? idx : Number(idx);
      const rawRow = __isArray(p.rows) && i >= 0 && i < p.rows.length ? p.rows[i] : undefined;
      if (typeof rowClicks[i] === "function") rowClicks[i](rawRow, i);
      if (typeof p.onRowClick === "function") p.onRowClick(rawRow, i);
      else if (typeof p.onRowPress === "function") p.onRowPress(rawRow, i);
    };
  }
  return __h("Table", rest);
}

const __HEX_COLOR = /^#[0-9a-fA-F]{3,8}$/;
const __FLOW_DIRS = __freeze({ TB: "TB", TD: "TD", BT: "BT", LR: "LR", RL: "RL" });
const __FLOW_TONES = __freeze({
  accent: "accent",
  primary: "accent",
  info: "info",
  blue: "info",
  success: "success",
  green: "success",
  warning: "warning",
  warn: "warning",
  amber: "warning",
  danger: "danger",
  error: "danger",
  red: "danger",
});

const __FLOW_ENTITIES = __freeze({
  "&": "&amp;",
  "#": "#35;",
  '"': "#quot;",
  ";": "#59;",
  "<": "&lt;",
  ">": "&gt;",
});

function __flowEscape(raw) {
  return String(raw)
    .replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]/g, "")
    .replace(/[&#";<>]/g, (ch) => __FLOW_ENTITIES[ch])
    .replace(/`+/g, "'")
    .replace(/\r\n|\r|\n/g, "<br/>");
}

function __themeHex(key) {
  const v = __activeTheme && __activeTheme[key];
  return typeof v === "string" && __HEX_COLOR.test(v) ? v : null;
}

function __flowTone(raw) {
  if (typeof raw !== "string") return null;
  const k = raw.trim().toLowerCase();
  return __own.call(__FLOW_TONES, k) ? __FLOW_TONES[k] : null;
}

function __flowNodeExpr(safeId, node) {
  const title = node.title !== undefined && node.title !== null
    ? String(node.title)
    : (node.label !== undefined && node.label !== null ? String(node.label) : node.rawId);
  const sub = node.subtitle !== undefined && node.subtitle !== null
    ? String(node.subtitle)
    : (node.detail !== undefined && node.detail !== null ? String(node.detail) : "");
  const text = sub.trim() ? __flowEscape(title) + "<br/>" + __flowEscape(sub) : __flowEscape(title);
  const q = '"' + text + '"';
  const shape = typeof node.shape === "string" ? node.shape.trim().toLowerCase() : "rect";
  if (shape === "rounded" || shape === "round") return safeId + "(" + q + ")";
  if (shape === "stadium" || shape === "pill") return safeId + "([" + q + "])";
  if (shape === "cylinder" || shape === "db" || shape === "database") return safeId + "[(" + q + ")]";
  if (shape === "diamond" || shape === "decision") return safeId + "{" + q + "}";
  if (shape === "circle") return safeId + "((" + q + "))";
  if (shape === "hexagon" || shape === "hex") return safeId + "{{" + q + "}}";
  return safeId + "[" + q + "]";
}

function Flow(props) {
  const p = props || {};
  const rawDir = typeof p.direction === "string" ? p.direction.trim().toUpperCase() : "TB";
  const dir = __own.call(__FLOW_DIRS, rawDir) ? __FLOW_DIRS[rawDir] : "TB";
  const rawGroups = __isArray(p.groups) ? p.groups : [];
  const rawNodes = __isArray(p.nodes) ? p.nodes : [];
  const rawEdges = __isArray(p.edges) ? p.edges : [];

  const groups = [];
  const groupIds = __create(null);
  for (let i = 0; i < rawGroups.length && groups.length < 32; i++) {
    const g = rawGroups[i];
    if (!g || typeof g !== "object") continue;
    const rawId = g.id !== undefined && g.id !== null ? String(g.id).trim() : "";
    if (!rawId || __own.call(groupIds, rawId)) continue;
    const safeId = "g" + groups.length;
    groupIds[rawId] = safeId;
    const label = g.label !== undefined && g.label !== null
      ? String(g.label)
      : (g.title !== undefined && g.title !== null ? String(g.title) : rawId);
    groups.push({ rawId, safeId, label, members: [] });
  }

  const nodes = [];
  const nodeIds = __create(null);
  const addNode = (item) => {
    if (nodes.length >= 128) return null;
    const obj = typeof item === "string" || typeof item === "number"
      ? { id: String(item), title: String(item) }
      : item;
    if (!obj || typeof obj !== "object") return null;
    const hasId = obj.id !== undefined && obj.id !== null && String(obj.id).trim() !== "";
    const rawId = hasId ? String(obj.id).trim() : ("_n" + nodes.length);
    if (__own.call(nodeIds, rawId)) return nodeIds[rawId];
    const safeId = "n" + nodes.length;
    nodeIds[rawId] = safeId;
    const groupRaw = obj.group !== undefined && obj.group !== null ? String(obj.group).trim() : "";
    const rec = {
      rawId,
      safeId,
      title: obj.title,
      label: obj.label,
      subtitle: obj.subtitle,
      detail: obj.detail,
      shape: obj.shape,
      group: __own.call(groupIds, groupRaw) ? groupRaw : null,
      tone: obj.tone,
      dimmed: Boolean(obj.dimmed),
      active: Boolean(obj.active),
    };
    nodes.push(rec);
    return safeId;
  };
  for (let i = 0; i < rawNodes.length; i++) addNode(rawNodes[i]);

  const ungrouped = [];
  const groupByRaw = __create(null);
  for (let i = 0; i < groups.length; i++) groupByRaw[groups[i].rawId] = groups[i];
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i];
    if (n.group) groupByRaw[n.group].members.push(n);
    else ungrouped.push(n);
  }

  const lines = ["flowchart " + dir];
  const classDefs = __create(null);
  const classLines = [];
  const ensureClass = (name, spec) => {
    if (!__own.call(classDefs, name)) {
      classDefs[name] = true;
      classLines.push("  classDef " + name + " " + spec);
    }
    return name;
  };
  const classForNode = (n) => {
    if (n.dimmed) {
      const fill = __themeHex("well");
      const stroke = __themeHex("border");
      const color = __themeHex("faint");
      const parts = [];
      if (fill) parts.push("fill:" + fill);
      if (stroke) parts.push("stroke:" + stroke);
      if (color) parts.push("color:" + color);
      return parts.length ? ensureClass("f_dim", parts.join(",")) : null;
    }
    let tone = __flowTone(n.tone);
    if (n.active && !tone) tone = "accent";
    if (!tone) return null;
    const stroke = __themeHex(tone);
    if (!stroke) return null;
    const parts = ["fill:" + stroke, "stroke:" + stroke];
    if (n.active) parts.push("stroke-width:2px");
    return ensureClass("f_" + tone + (n.active ? "_a" : ""), parts.join(","));
  };
  const emitNode = (n, indent) => {
    const cls = classForNode(n);
    lines.push(indent + __flowNodeExpr(n.safeId, n) + (cls ? ":::" + cls : ""));
  };

  for (let i = 0; i < groups.length; i++) {
    const g = groups[i];
    if (g.members.length === 0) continue;
    lines.push("  subgraph " + g.safeId + ' ["' + __flowEscape(g.label) + '"]');
    for (let j = 0; j < g.members.length; j++) emitNode(g.members[j], "    ");
    lines.push("  end");
  }
  for (let i = 0; i < ungrouped.length; i++) emitNode(ungrouped[i], "  ");

  const resolveEndpoint = (raw) => {
    if (raw === undefined || raw === null) return null;
    const s = String(raw).trim();
    if (!s) return null;
    if (__own.call(nodeIds, s)) return nodeIds[s];
    if (__own.call(groupIds, s) && groupByRaw[s].members.length > 0) return groupIds[s];
    const safeId = addNode(s);
    if (!safeId) return null;
    emitNode(nodes[nodes.length - 1], "  ");
    return safeId;
  };

  let edgeIdx = 0;
  const linkLines = [];
  for (let i = 0; i < rawEdges.length && edgeIdx < 256; i++) {
    const e = rawEdges[i];
    if (!e || typeof e !== "object") continue;
    const from = resolveEndpoint(e.from !== undefined ? e.from : e.source);
    const to = resolveEndpoint(e.to !== undefined ? e.to : e.target);
    if (!from || !to) continue;
    const bidi = Boolean(e.bidirectional);
    const endArrow = e.arrow !== false || bidi;
    const style = typeof e.style === "string" ? e.style.trim().toLowerCase() : "";
    const dashed = Boolean(e.dashed) || style === "dashed" || style === "dotted";
    const thick = !dashed && (Boolean(e.thick) || style === "thick");
    const prefix = bidi ? "<" : "";
    const op = dashed
      ? (endArrow ? "-.->" : "-.-")
      : thick
      ? (endArrow ? "==>" : "===")
      : (endArrow ? "-->" : "---");
    const rawLabel = e.label !== undefined && e.label !== null ? String(e.label).trim() : "";
    const lbl = rawLabel ? '|"' + __flowEscape(rawLabel) + '"|' : "";
    lines.push("  " + from + " " + prefix + op + lbl + " " + to);
    if (e.dimmed) {
      const stroke = __themeHex("border");
      if (stroke) linkLines.push("  linkStyle " + edgeIdx + " stroke:" + stroke + ",stroke-width:1px");
    } else {
      const et = __flowTone(e.tone);
      const stroke = et ? __themeHex(et) : null;
      if (stroke) linkLines.push("  linkStyle " + edgeIdx + " stroke:" + stroke + ",stroke-width:" + (thick ? "2.5px" : "2px"));
    }
    edgeIdx++;
  }

  for (let i = 0; i < classLines.length; i++) lines.push(classLines[i]);
  for (let i = 0; i < linkLines.length; i++) lines.push(linkLines[i]);

  const outProps = { code: nodes.length > 0 ? lines.join("\n") : "" };
  if (typeof p.caption === "string") outProps.caption = p.caption;
  if (typeof p.alt === "string") outProps.alt = p.alt;
  if (p.maxWidth !== undefined) outProps.maxWidth = p.maxWidth;
  return __h("Mermaid", outProps);
}

const SVG_PRESERVE_CASE = __freeze({
  viewBox: "viewBox",
  preserveAspectRatio: "preserveAspectRatio",
  gradientUnits: "gradientUnits",
  gradientTransform: "gradientTransform",
  spreadMethod: "spreadMethod",
  stdDeviation: "stdDeviation",
  filterUnits: "filterUnits",
  primitiveUnits: "primitiveUnits",
  colorInterpolationFilters: "color-interpolation-filters",
  refX: "refX",
  refY: "refY",
  markerWidth: "markerWidth",
  markerHeight: "markerHeight",
  pathLength: "pathLength",
  textLength: "textLength",
  lengthAdjust: "lengthAdjust",
  startOffset: "startOffset",
  className: "class",
});

function __svgAttrName(name) {
  if (__own.call(SVG_PRESERVE_CASE, name)) return SVG_PRESERVE_CASE[name];
  return name.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
}

function __escapeXml(str) {
  return String(str)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

// Native `render_svg` owns outer responsive sizing and spacing, so inert HTML
// box-layout declarations on the root `<svg>` are stripped before strict SVG
// sanitization. Declarations with suspicious CSS tokens stay intact so `svg.rs`
// rejects them explicitly.
const SVG_ROOT_IGNORED_STYLE = __freeze({
  width: true,
  height: true,
  "min-width": true,
  "max-width": true,
  "min-height": true,
  "max-height": true,
  display: true,
  margin: true,
  "margin-top": true,
  "margin-right": true,
  "margin-bottom": true,
  "margin-left": true,
  padding: true,
  "padding-top": true,
  "padding-right": true,
  "padding-bottom": true,
  "padding-left": true,
  "box-sizing": true,
  flex: true,
  "flex-grow": true,
  "flex-shrink": true,
  "flex-basis": true,
  "align-self": true,
  "justify-self": true,
  "vertical-align": true,
  overflow: true,
  "overflow-x": true,
  "overflow-y": true,
  "border-radius": true,
});
const __UNSAFE_CSS_VALUE = /url\s*\(|expression\s*\(|javascript\s*:|vbscript\s*:|https?\s*:|file\s*:|data\s*:|\/\*|[\x00-\x1f\x7f;\\@{}]/i;

function __isIgnoredSvgStyle(prop, val, isRoot) {
  if (!isRoot || !__own.call(SVG_ROOT_IGNORED_STYLE, prop)) return false;
  return !__UNSAFE_CSS_VALUE.test(val);
}

function __styleToCss(style, isRoot) {
  const parts = [];
  if (typeof style === "string") {
    const decls = style.split(";");
    for (let i = 0; i < decls.length; i++) {
      const raw = decls[i].trim();
      if (!raw) continue;
      const colon = raw.indexOf(":");
      if (colon === -1) {
        parts.push(raw);
        continue;
      }
      const prop = raw.slice(0, colon).trim().toLowerCase();
      const val = raw.slice(colon + 1).trim();
      if (__isIgnoredSvgStyle(prop, val, isRoot)) continue;
      parts.push(raw);
    }
    return parts.join(";");
  }
  if (!style || typeof style !== "object") return "";
  for (const k of __keys(style)) {
    const v = style[k];
    if (v === null || v === undefined || typeof v === "function" || typeof v === "symbol") continue;
    const prop = k.replace(/[A-Z]/g, (m) => "-" + m.toLowerCase());
    const val = String(v).trim();
    if (__isIgnoredSvgStyle(prop, val, isRoot)) continue;
    parts.push(prop + ":" + val);
  }
  return parts.join(";");
}

function __serializeSvgNode(el, depth, isRoot, scaledDims) {
  if (depth > 24) throw new Error("SVG nesting too deep");
  if (el === null || el === undefined || typeof el === "boolean") return "";
  if (typeof el === "string" || typeof el === "number") return __escapeXml(el);
  if (__isArray(el)) return el.map((c) => __serializeSvgNode(c, depth, false, null)).join("");
  if (el.$$typeof !== __EL) return "";
  if (el.type === __Frag) return __serializeSvgNode(el.children, depth, false, null);
  if (typeof el.type === "function") {
    const callProps = __assign({}, el.props, {
      children: el.children.length === 1 ? el.children[0] : el.children,
    });
    return __serializeSvgNode(el.type(callProps), depth + 1, isRoot, scaledDims);
  }
  const tag = isRoot ? "svg" : String(el.type);
  if (!/^[A-Za-z][A-Za-z0-9:_-]*$/.test(tag)) return "";
  let attrs = isRoot ? ' xmlns="http://www.w3.org/2000/svg"' : "";
  const props = el.props || {};
  let hasWidth = false;
  let hasHeight = false;
  for (const k of __keys(props)) {
    if (k === "key" || k === "children" || k === "caption" || k === "alt" || k === "xmlns") continue;
    const v = props[k];
    if (v === null || v === undefined || typeof v === "function" || typeof v === "symbol") continue;
    if (k.startsWith("on") && k.length > 2 && k[2] >= "A" && k[2] <= "Z") continue;
    if (isRoot && k === "width" && scaledDims) { hasWidth = true; continue; }
    if (isRoot && k === "height" && scaledDims) { hasHeight = true; continue; }
    if (k === "style") {
      const css = __styleToCss(v, isRoot);
      if (css) attrs += ' style="' + __escapeXml(css) + '"';
      continue;
    }
    const attrName = __svgAttrName(k);
    if (!/^[A-Za-z_:][A-Za-z0-9:._-]*$/.test(attrName)) continue;
    attrs += " " + attrName + '="' + __escapeXml(v) + '"';
  }
  if (isRoot && scaledDims) {
    attrs += ' width="' + scaledDims.rw + '" height="' + scaledDims.rh + '"';
    if (!props.viewBox && scaledDims.vb) {
      attrs += ' viewBox="' + scaledDims.vb + '"';
    }
  } else if (isRoot && !hasWidth && !hasHeight && props.viewBox) {
    // Keep viewBox as supplied; svg.rs resolves dimensions from it.
  }
  const inner = __serializeSvgNode(el.children, depth + 1, false, null);
  if (!inner) return "<" + tag + attrs + "/>";
  return "<" + tag + attrs + ">" + inner + "</" + tag + ">";
}

function __computeSvgDims(props) {
  let lw = Number(props.width);
  let lh = Number(props.height);
  let vb = typeof props.viewBox === "string" ? props.viewBox.trim() : "";
  if (vb) {
    const nums = vb.split(/[\s,]+/).map(Number);
    if (nums.length === 4 && nums.every(Number.isFinite) && nums[2] > 0 && nums[3] > 0) {
      if (!(lw > 0)) lw = nums[2];
      if (!(lh > 0)) lh = nums[3];
    } else {
      vb = "";
    }
  }
  if (!(lw > 0) || !(lh > 0)) return null;
  if (!vb) vb = "0 0 " + lw + " " + lh;
  // Oversample up to 2x for crisp HiDPI rendering while respecting MAX_SIDE and MAX_PIXELS.
  let scale = lw <= 760 && lh <= 760 ? 2 : 1;
  while (scale > 1 && (Math.round(lw * scale) > MAX_SIDE || Math.round(lh * scale) > MAX_SIDE || Math.round(lw * scale) * Math.round(lh * scale) > MAX_PIXELS)) {
    scale -= 0.25;
  }
  const rw = Math.max(1, Math.min(MAX_SIDE, Math.round(lw * scale)));
  const rh = Math.max(1, Math.min(MAX_SIDE, Math.round(lh * scale)));
  return { lw, lh, rw, rh, vb };
}

function __safeKeySegment(raw, fallback) {
  if (raw === null || raw === undefined) return String(fallback);
  const s = String(raw).replace(/[^A-Za-z0-9_-]/g, "_").slice(0, 40);
  return s ? "k_" + s : String(fallback);
}

const HANDLER_PROPS = __freeze({
  onClick: true,
  onPress: true,
  onChange: true,
  onToggle: true,
  onSelect: true,
  onPick: true,
  onSubmit: true,
  onStep: true,
  onSort: true,
  onRowClick: true,
  onRowPress: true,
  onSearch: true,
  onPage: true,
  onNavigate: true,
});

function __renderNode(node, path, depth) {
  if (depth > MAX_DEPTH) throw new Error("UI nesting depth exceeded");
  if (node === null || node === undefined || typeof node === "boolean") return null;
  if (typeof node === "string" || typeof node === "number" || typeof node === "bigint") {
    const s = String(node);
    __nodeCount++;
    if (__nodeCount > MAX_NODES) throw new Error("UI node limit exceeded");
    return { kind: "text", text: s.length > MAX_TEXT ? s.slice(0, MAX_TEXT) : s };
  }
  if (__isArray(node)) {
    const children = [];
    for (let i = 0; i < node.length; i++) {
      const child = node[i];
      const seg = child && child.$$typeof === __EL && child.props && child.props.key !== undefined
        ? __safeKeySegment(child.props.key, i)
        : String(i);
      const rendered = __renderNode(child, path + "." + seg, depth + 1);
      if (rendered) children.push(rendered);
    }
    __nodeCount++;
    if (__nodeCount > MAX_NODES) throw new Error("UI node limit exceeded");
    return { kind: "fragment", children };
  }
  if (node.$$typeof !== __EL) return null;

  if (node.type === __Frag) {
    return __renderNode(node.children, path, depth);
  }

  if (typeof node.type === "function") {
    const prevPath = __currentPath;
    const prevIdx = __currentHookIdx;
    __currentPath = path;
    __currentHookIdx = 0;
    const callProps = __assign({}, node.props);
    if (node.children.length === 1) callProps.children = node.children[0];
    else if (node.children.length > 1) callProps.children = node.children;
    else if (callProps.children === undefined) callProps.children = [];
    let out;
    try {
      out = node.type(callProps);
    } finally {
      __currentPath = prevPath;
      __currentHookIdx = prevIdx;
    }
    return __renderNode(out, path + ".c", depth + 1);
  }

  const rawTag = String(node.type);
  if (rawTag === "svg" || (rawTag === "Svg" && typeof node.props.markup !== "string")) {
    const dims = __computeSvgDims(node.props);
    const markup = __serializeSvgNode(node, 0, true, dims);
    __nodeCount++;
    if (__nodeCount > MAX_NODES) throw new Error("UI node limit exceeded");
    const props = { markup };
    if (dims) {
      props.width = dims.lw;
      props.height = dims.lh;
    }
    if (typeof node.props.caption === "string") props.caption = node.props.caption;
    if (typeof node.props.alt === "string") props.alt = node.props.alt;
    return { kind: "element", tag: "Svg", key: path, props, handlers: {}, children: [] };
  }

  if (rawTag === "ul" || rawTag === "ol") {
    const items = node.children.map((c, i) => {
      const marker = rawTag === "ol" ? (i + 1) + "." : "•";
      if (c && c.$$typeof === __EL && c.type === "li") {
        return __h("Row", { align: "start", gap: "sm", wrap: false }, __h("Text", { muted: true }, marker), __h("Stack", { gap: "xs", grow: 1 }, ...(c.children || [])));
      }
      return c;
    });
    return __renderNode(__h("Stack", { gap: "xs" }, ...items), path, depth);
  }

  const props = {};
  const handlers = {};
  const ks = __keys(node.props);
  let tag = rawTag;
  if (rawTag === "input") {
    const t = String(node.props.type || "text").toLowerCase();
    if (t === "checkbox") tag = "Checkbox";
    else if (t === "range") tag = "Slider";
    else tag = "Input";
  }
  for (let i = 0; i < ks.length; i++) {
    const k = ks[i];
    if (k === "key" || k === "children") continue;
    const v = node.props[k];
    if (v === undefined || typeof v === "symbol") continue;
    if (typeof v === "function") {
      if (__own.call(HANDLER_PROPS, k)) {
        if (__handlerCount >= MAX_HANDLERS) throw new Error("UI handler limit exceeded");
        const id = path + ":" + k;
        __handlers[id] = v;
        handlers[k] = id;
        __handlerCount++;
      }
      continue;
    }
    if (rawTag === "Svg" && k === "markup" && typeof v === "string") {
      if (v.length > 65536) throw new Error("SVG markup exceeds 64 KiB");
      props[k] = v;
      continue;
    }
    props[k] = __sanitizeValue(v, 0);
  }

  const children = [];
  for (let i = 0; i < node.children.length; i++) {
    const child = node.children[i];
    const seg = child && child.$$typeof === __EL && child.props && child.props.key !== undefined
      ? __safeKeySegment(child.props.key, i)
      : String(i);
    const rendered = __renderNode(child, path + "." + seg, depth + 1);
    if (rendered) children.push(rendered);
  }

  __nodeCount++;
  if (__nodeCount > MAX_NODES) throw new Error("UI node limit exceeded");
  return { kind: "element", tag, key: path, props, handlers, children };
}

function __renderPass(rootFn, props) {
  __handlers = __create(null);
  __handlerCount = 0;
  __nodeCount = 0;
  __rendering = true;
  let tree;
  try {
    tree = __renderNode(__h(rootFn, props), "0", 0);
  } finally {
    __rendering = false;
  }
  return tree || { kind: "fragment", children: [] };
}

function __run(rootFn, input) {
  __hooks = __create(null);
  __persisted = __create(null);
  __hookCount = 0;
  const persistDefaults = Boolean(input && input.complete);
  if (input && input.state && typeof input.state === "object") {
    const ks = __keys(input.state);
    for (let i = 0; i < ks.length && i < MAX_HOOKS; i++) {
      const k = ks[i];
      if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
      __hooks[k] = __sanitizeValue(input.state[k], 0);
      __persisted[k] = true;
      __hookCount++;
    }
  }
  const props = __freeze({
    dark: Boolean(input && input.dark),
    theme: __freeze(__assign({}, (input && input.theme) || {})),
    width: Number(input && input.width) || 720,
  });
  __activeTheme = props.theme;
  __dirty = false;
  let tree = __renderPass(rootFn, props);
  if (input && input.event && typeof input.event.handler === "string") {
    const fn = __own.call(__handlers, input.event.handler) ? __handlers[input.event.handler] : null;
    if (typeof fn === "function") {
      __dirty = false;
      fn(input.event.payload);
      if (__dirty) {
        tree = __renderPass(rootFn, props);
      }
    }
  }
  const outState = {};
  for (const k of __keys(__hooks)) {
    if (persistDefaults || __own.call(__persisted, k)) {
      outState[k] = __hooks[k];
    }
  }
  return { tree, state: outState };
}
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harden_neutralizes_async_generator_function_constructor() {
        let src = concat!(
            "const t1 = typeof Object.getPrototypeOf(async function*(){}).constructor;\n",
            "const t2 = typeof (async function*(){}).constructor;\n",
            "<Text>{t1}:{t2}</Text>",
        );
        let program = crate::compiler::compile(src, true).expect("compile");
        let evaluated = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            720.0,
            None,
        )
        .expect("evaluate");
        match evaluated.tree {
            UiNode::Element { children, .. } => {
                let rendered: String = children
                    .into_iter()
                    .filter_map(|child| match child {
                        UiNode::Text { text } => Some(text),
                        _ => None,
                    })
                    .collect();
                assert_eq!(rendered, "undefined:undefined");
            }
            other => panic!("expected Text element, got {other:?}"),
        }
    }

    fn find_element<'a>(node: &'a UiNode, tag: &str) -> Option<&'a UiNode> {
        match node {
            UiNode::Element {
                tag: t, children, ..
            } => {
                if t == tag {
                    return Some(node);
                }
                children.iter().find_map(|c| find_element(c, tag))
            }
            UiNode::Fragment { children } => children.iter().find_map(|c| find_element(c, tag)),
            UiNode::Text { .. } => None,
        }
    }

    #[test]
    fn table_composite_cycles_sort_and_forwards_row_onclick() {
        let src = concat!(
            "const [picked, setPicked] = useState('none')\n",
            "const rows = [\n",
            "  { name: 'Beta', score: 20, onClick: (r) => setPicked('row:' + r.name) },\n",
            "  { name: 'Alpha', score: 10, onClick: (r) => setPicked('row:' + r.name) },\n",
            "]\n",
            "<Stack>\n",
            "  <Table columns={['name', 'score']} rows={rows} sortable />\n",
            "  <Text>{picked}</Text>\n",
            "</Stack>\n",
        );
        let program = crate::compiler::compile(src, true).expect("compile");
        let first = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            720.0,
            None,
        )
        .expect("eval");
        let (on_sort, on_row_click) = match find_element(&first.tree, "Table").expect("Table") {
            UiNode::Element { handlers, .. } => (
                handlers.get("onSort").expect("onSort").clone(),
                handlers.get("onRowClick").expect("onRowClick").clone(),
            ),
            _ => unreachable!(),
        };
        let asc = evaluate(
            &program,
            &first.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: on_sort.clone(),
                payload: json!("score"),
            }),
        )
        .expect("asc");
        if let UiNode::Element { props, .. } = find_element(&asc.tree, "Table").unwrap() {
            assert_eq!(props.get("sortKey"), Some(&json!("score")));
            assert_eq!(props.get("sortDir"), Some(&json!("asc")));
        }
        let desc = evaluate(
            &program,
            &asc.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: on_sort.clone(),
                payload: json!("score"),
            }),
        )
        .expect("desc");
        if let UiNode::Element { props, .. } = find_element(&desc.tree, "Table").unwrap() {
            assert_eq!(props.get("sortDir"), Some(&json!("desc")));
        }
        let cleared = evaluate(
            &program,
            &desc.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: on_sort,
                payload: json!("score"),
            }),
        )
        .expect("clear");
        if let UiNode::Element { props, .. } = find_element(&cleared.tree, "Table").unwrap() {
            assert_eq!(props.get("sortKey"), Some(&Value::Null));
        }
        let clicked = evaluate(
            &program,
            &cleared.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: on_row_click,
                payload: json!(1),
            }),
        )
        .expect("row click");
        assert!(format!("{:?}", clicked.tree).contains("row:Alpha"));
    }

    #[test]
    fn tabs_collect_inactive_images_and_hide_default_label() {
        let src = concat!(
            "<Tabs defaultValue=\"a\">\n",
            "  <Tab label=\"A\" value=\"a\"><Image src=\"a.png\" /></Tab>\n",
            "  <Tab label=\"B\" value=\"b\"><Image src=\"b.png\" /><Image src=\"c.png\" /></Tab>\n",
            "</Tabs>\n",
        );
        let program = crate::compiler::compile(src, true).expect("compile");
        let eval = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            720.0,
            None,
        )
        .expect("eval");
        if let UiNode::Element { props, .. } = find_element(&eval.tree, "Stack").unwrap() {
            assert_eq!(props.get("preloadImages"), Some(&json!(["b.png", "c.png"])));
        }
        if let UiNode::Element { props, .. } = find_element(&eval.tree, "Segmented").unwrap() {
            assert_eq!(props.get("hideLabel"), Some(&json!(true)));
        }
    }

    #[test]
    fn select_and_chips_composites_support_uncontrolled_state() {
        let src = concat!(
            "<Stack>\n",
            "  <Select options={['one', 'two']} defaultValue=\"one\" />\n",
            "  <Chips options={['a', 'b', 'c']} defaultValue={['a']} />\n",
            "  <Chips options={['x', 'y']} defaultValue=\"x\" />\n",
            "</Stack>\n",
        );
        let program = crate::compiler::compile(src, true).expect("compile");
        let eval = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            720.0,
            None,
        )
        .expect("eval");
        let (sel_h, chips_multi_h) = match &eval.tree {
            UiNode::Element { children, .. } => {
                let s = match &children[0] {
                    UiNode::Element { handlers, .. } => handlers["onChange"].clone(),
                    _ => panic!(),
                };
                let c = match &children[1] {
                    UiNode::Element {
                        props, handlers, ..
                    } => {
                        assert_eq!(props.get("multiple"), Some(&json!(true)));
                        handlers["onChange"].clone()
                    }
                    _ => panic!(),
                };
                if let UiNode::Element { props, .. } = &children[2] {
                    assert_eq!(props.get("multiple"), Some(&json!(false)));
                }
                (s, c)
            }
            _ => panic!(),
        };
        let after_sel = evaluate(
            &program,
            &eval.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: sel_h,
                payload: json!("two"),
            }),
        )
        .unwrap();
        let after_chips = evaluate(
            &program,
            &after_sel.state,
            &UiTheme::light_default(),
            720.0,
            Some(&UiEvent {
                handler: chips_multi_h,
                payload: json!(["a", "c"]),
            }),
        )
        .unwrap();
        if let UiNode::Element { props, .. } = find_element(&after_chips.tree, "Select").unwrap() {
            assert_eq!(props.get("value"), Some(&json!("two")));
        }
        if let UiNode::Element { props, .. } = find_element(&after_chips.tree, "Chips").unwrap() {
            assert_eq!(props.get("value"), Some(&json!(["a", "c"])));
        }
    }

    #[test]
    fn extended_composites_work_and_js_math_is_not_shadowed() {
        let src = concat!(
            "const m = Math.round(3.7)\n",
            "<Stack>\n",
            "  <Text>{'math:' + m}</Text>\n",
            "  <Formula code=\"E = mc^2\" />\n",
            "  <Card title=\"Foldable\" collapsible defaultOpen={false}><Text>Hidden</Text></Card>\n",
            "  <RadioGroup options={['a', 'b']} defaultValue=\"a\" />\n",
            "  <RangeSlider min={0} max={100} defaultValue={[10, 80]} />\n",
            "  <Rating defaultValue={3} />\n",
            "  <DatePicker defaultValue=\"2026-12-20\" />\n",
            "  <Calendar defaultValue=\"2026-12-20\" />\n",
            "  <Steps items={['One', 'Two', 'Three']} defaultCurrent={1} />\n",
            "  <Accordion items={[{ id: 's1', title: 'S1', content: 'Body 1', defaultOpen: true }, { id: 's2', title: 'S2', content: 'Body 2' }]} />\n",
            "  <Tree items={[{ id: 'root', label: 'src', children: [{ id: 'f1', label: 'main.rs' }] }]} />\n",
            "  <Table columns={['name']} rows={[{ name: 'A' }, { name: 'B' }]} searchable pageSize={1} />\n",
            "</Stack>\n",
        );
        let program = crate::compiler::compile(src, true).expect("compile");
        let eval = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            720.0,
            None,
        )
        .expect("eval");
        let dbg = format!("{:?}", eval.tree);
        assert!(dbg.contains("math:4"), "{dbg}");
        assert!(find_element(&eval.tree, "Math").is_some());
        if let UiNode::Element { props, .. } = find_element(&eval.tree, "Card").unwrap() {
            assert_eq!(props.get("open"), Some(&json!(false)));
            assert_eq!(props.get("collapsible"), Some(&json!(true)));
        }
        if let UiNode::Element { props, .. } = find_element(&eval.tree, "Calendar").unwrap() {
            assert_eq!(props.get("inline"), Some(&json!(true)));
        }
        if let UiNode::Element { props, .. } = find_element(&eval.tree, "DatePicker").unwrap() {
            assert_eq!(props.get("inline"), Some(&json!(false)));
            assert_eq!(props.get("viewMonth"), Some(&json!("2026-12")));
        }
        if let UiNode::Element { handlers, .. } = find_element(&eval.tree, "Table").unwrap() {
            assert!(handlers.contains_key("onSearch"));
            assert!(handlers.contains_key("onPage"));
        }
    }

    #[test]
    fn stripped_globals_are_undefined() {
        let src = r#"
<Text>{[
  typeof crypto,
  typeof TextEncoder,
  typeof TextDecoder,
  typeof structuredClone,
  typeof require,
  typeof URL,
  typeof URLSearchParams,
  typeof Headers,
  typeof Buffer,
  typeof atob,
  typeof btoa,
  typeof globalThis,
].join(",")}</Text>
"#;
        let program = crate::compiler::compile(src, true).expect("compile");
        let eval = evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            480.0,
            None,
        )
        .expect("eval");
        let expected = std::iter::repeat_n("undefined", 12)
            .collect::<Vec<_>>()
            .join(",");
        let dbg = format!("{:?}", eval.tree);
        assert!(dbg.contains(&expected), "{dbg}");
    }
}
