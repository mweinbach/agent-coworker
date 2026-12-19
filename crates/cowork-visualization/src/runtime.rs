//! Sandboxed QuickJS runtime for compiled GenUI programs.
//!
//! Each evaluation runs inside a fresh QuickJS `Runtime` with strict memory (12 MiB), stack
//! (512 KiB), wall-clock (100 ms), and serialized output (192 KiB) bounds. No module loader,
//! DOM, network, filesystem, timers, or Cowork bindings exist inside the realm; `eval` and
//! dynamic `Function` construction are neutralized before user code executes.
//!
//! Invoke on a background worker thread, never inside a Rune layout or drawing callback.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use cowork_protocol::genui::{
    CompiledUiProgram, MAX_GENUI_DEPTH, MAX_GENUI_HANDLERS, MAX_GENUI_HOOKS, MAX_GENUI_NODES,
    MAX_GENUI_OUTPUT_BYTES, MAX_GENUI_SVGS, MAX_GENUI_TEXT_BYTES, UiEvalResult, UiEvent, UiNode,
    UiStateSnapshot, UiTheme, canonical_tag, validate_state, validate_tree,
};
use rquickjs::{Context, Function, Runtime};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::svg;

const MEMORY_LIMIT_BYTES: usize = 12 * 1024 * 1024;
const MAX_STACK_BYTES: usize = 512 * 1024;
const TIME_LIMIT: Duration = Duration::from_millis(100);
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
    hex::encode(Sha256::digest(markup.as_bytes()))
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
    let input_json = serde_json::to_string(&input).map_err(|e| format!("Invalid UI input: {e}"))?;

    let runtime = Runtime::new().map_err(|e| e.to_string())?;
    runtime.set_memory_limit(MEMORY_LIMIT_BYTES);
    runtime.set_max_stack_size(MAX_STACK_BYTES);
    let deadline = Instant::now() + TIME_LIMIT;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = Context::full(&runtime).map_err(|e| e.to_string())?;

    let harness = build_harness(&program.code);
    let encoded = context.with(|ctx| {
        let run = || -> rquickjs::Result<String> {
            let entry: Function = ctx.eval(harness)?;
            let parsed = ctx.json_parse(input_json)?;
            let result: rquickjs::Value = entry.call((parsed,))?;
            ctx.json_stringify(result)?
                .ok_or(rquickjs::Error::Unknown)?
                .to_string()
        };
        run().map_err(|err| {
            if Instant::now() >= deadline {
                return "UI block exceeded its 100 ms JavaScript time limit".into();
            }
            let message = ctx
                .catch()
                .as_exception()
                .and_then(|e| e.message())
                .unwrap_or_else(|| err.to_string());
            format!(
                "UI runtime error: {}",
                message.chars().take(256).collect::<String>()
            )
        })
    })?;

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
        r#"(function(__input) {{
"use strict";
{limits}
{RUNTIME_JS}
const __userFactory = (function(
  __h, __Frag, __isRenderable, Fragment, React,
  useState, useReducer, useMemo, useCallback, useRef, useId, useEffect, useLayoutEffect,
  Stack, VStack, Box, Row, HStack, Grid, Card, Well, Surface, Panel, Divider, Connector, Arrow, Spacer,
  Heading, Text, Markdown, Badge, Tag, Pill, Stat, Metric, Callout, Alert, Banner,
  KeyValue, KV, Progress, Diff, Chart, Mermaid, Diagram, Flow, Svg, Image,
  Button, Checkbox, Switch, Toggle, Slider, Segmented, Stepper, Input, TextInput,
  Disclosure, Details, Accordion, Tabs, Tab, FileRow, Handoff, List,
  globalThis, self, window, Function, Proxy
) {{
  "use strict";
  {compiled_code}
  return __CoworkGenUi;
}});
__harden();
const __rootFn = __userFactory(
  __h, __Frag, __isRenderable, __Frag, React,
  useState, useReducer, useMemo, useCallback, useRef, useId, useEffect, useLayoutEffect,
  "Stack", "Stack", "Stack", "Row", "Row", "Grid", "Card", "Well", "Well", "Well", "Divider", "Connector", "Connector", "Spacer",
  "Heading", "Text", "Markdown", "Badge", "Badge", "Badge", "Stat", "Stat", "Callout", "Callout", "Callout",
  "KeyValue", "KeyValue", "Progress", "Diff", "Chart", "Mermaid", "Mermaid", Flow, "Svg", "Image",
  "Button", "Checkbox", "Switch", "Switch", "Slider", "Segmented", "Stepper", "Input", "Input",
  Disclosure, Disclosure, Disclosure, Tabs, Tab, "FileRow", "Handoff", List,
  undefined, undefined, undefined, undefined, undefined
);
return __run(__rootFn, __input);
}})"#
    )
}

const RUNTIME_JS: &str = r##"
const __EL = Symbol("cowork.el");
const __Frag = Symbol("cowork.frag");
const __own = Object.prototype.hasOwnProperty;
const __keys = Object.keys;
const __isArray = Array.isArray;
const __create = Object.create;
const __assign = Object.assign;
const __freeze = Object.freeze;
const __defineProperty = Object.defineProperty;
const __getProto = Object.getPrototypeOf;

function __harden() {
  try { delete globalThis.eval; } catch (_) {}
  try { __defineProperty(globalThis, "eval", { value: undefined, writable: false, configurable: false }); } catch (_) {}
  try { __defineProperty(globalThis, "Function", { value: undefined, writable: false, configurable: false }); } catch (_) {}
  try {
    const fnCtor = __getProto(function(){}).constructor;
    if (fnCtor && fnCtor.prototype) {
      __defineProperty(fnCtor.prototype, "constructor", { value: undefined, writable: false, configurable: false });
    }
    const asyncCtor = __getProto(async function(){}).constructor;
    if (asyncCtor && asyncCtor.prototype) {
      __defineProperty(asyncCtor.prototype, "constructor", { value: undefined, writable: false, configurable: false });
    }
    const genCtor = __getProto(function*(){}).constructor;
    if (genCtor && genCtor.prototype) {
      __defineProperty(genCtor.prototype, "constructor", { value: undefined, writable: false, configurable: false });
    }
    const asyncGenCtor = __getProto(async function*(){}).constructor;
    if (asyncGenCtor && asyncGenCtor.prototype) {
      __defineProperty(asyncGenCtor.prototype, "constructor", { value: undefined, writable: false, configurable: false });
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
  const chosen = tabEls.find((t, i) => options[i].value === active) || tabEls[0];
  return __h(
    "Stack",
    { gap: props?.gap ?? "md" },
    __h("Segmented", { options, value: active, onChange, label: props?.label ?? "Tabs", tabs: true }),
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
  onSubmit: true,
  onStep: true,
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
}
