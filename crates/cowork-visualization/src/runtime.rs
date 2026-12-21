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
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::Duration;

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
/// How long past the time limit to wait for the engine to notice it, on a busy machine.
const OVERRUN_GRACE: Duration = Duration::from_millis(1500);
/// Deeply nested values overflow the default thread stack in debug builds before the engine's own
/// guard stops them.
const VM_STACK_BYTES: usize = 16 * 1024 * 1024;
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

    let encoded = run_harness(
        &program.source_hash,
        build_harness(&program.code),
        Data::from_json(&input),
    )?;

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

/// Runs a harness on a thread of its own and gives up on it when it overruns.
///
/// The engine checks its limits between steps, not inside a built-in, so a backtracking regular
/// expression or a huge `replaceAll` can go on long after the time limit. Such a thread can't be
/// stopped, only left behind: its block is remembered so that a resize or a click doesn't start
/// another one.
fn run_harness(source_hash: &str, harness: String, input: Data) -> Result<String, String> {
    static RUNAWAY: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let runaway = || RUNAWAY.lock().unwrap_or_else(PoisonError::into_inner);
    let too_slow = || format!("UI block exceeded its {TIME_LIMIT_MS} ms JavaScript time limit");
    if runaway().iter().any(|hash| hash == source_hash) {
        return Err(too_slow());
    }
    let (send, receive) = mpsc::channel();
    std::thread::Builder::new()
        .name("cowork-genui-vm".into())
        .stack_size(VM_STACK_BYTES)
        .spawn(move || {
            let _ = send.send(execute_harness(&harness, input));
        })
        .map_err(|err| format!("UI worker unavailable: {err}"))?;
    match receive.recv_timeout(Duration::from_millis(TIME_LIMIT_MS) + OVERRUN_GRACE) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            runaway().push(source_hash.to_owned());
            Err(too_slow())
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("UI worker stopped".into()),
    }
}

fn execute_harness(harness: &str, input: Data) -> Result<String, String> {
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
    let options = ProgramOptions::new().bindings([("__cowork_input", input)]);
    match runtime.execute_with(harness, &options).result {
        Ok(Data::String(s)) => Ok(s.to_string_lossy().into_owned()),
        Ok(_) => Err("UI runtime error: expected serialized JSON string output".into()),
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
            // The stack below the message lists wrapper lines that mean nothing to a reader.
            let message = diag.message_lossy();
            let message = message.split("\n    at ").next().unwrap_or_default();
            Err(format!(
                "UI runtime error: {}",
                message.chars().take(256).collect::<String>()
            ))
        }
    }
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
  Intl, structuredClone,
  globalThis, self, window, Function, Proxy, require, URL, URLSearchParams, Headers, Buffer, TextEncoder, TextDecoder, atob, btoa, crypto, __cowork_input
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
  __Intl, (value) => __clone(value),
  undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined, undefined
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

// The engine ships without locale data, so the usual formatting calls are implemented here:
// English names, with the separators of the most common other locales for numbers.
const __CURRENCY_SYMBOLS = __freeze({
  USD: "$", EUR: "€", GBP: "£", JPY: "¥", INR: "₹", KRW: "₩", CNY: "CN¥", CAD: "CA$", AUD: "A$",
  NZD: "NZ$", HKD: "HK$", TWD: "NT$", MXN: "MX$", BRL: "R$", ILS: "₪", VND: "₫",
});
const __UNIT_LABELS = __freeze({
  percent: "%", celsius: "°C", fahrenheit: "°F", degree: " deg", kilometer: " km", meter: " m",
  centimeter: " cm", millimeter: " mm", mile: " mi", foot: " ft", inch: " in", kilogram: " kg",
  gram: " g", pound: " lb", ounce: " oz", liter: " L", milliliter: " mL", byte: " byte",
  kilobyte: " kB", megabyte: " MB", gigabyte: " GB", terabyte: " TB", second: " sec",
  minute: " min", hour: " hr", day: " days", week: " wks", month: " mths", year: " yrs",
  millisecond: " ms", "kilometer-per-hour": " km/h", "mile-per-hour": " mph",
});
const __COMPACT_UNITS = [[1e12, "T", " trillion"], [1e9, "B", " billion"], [1e6, "M", " million"], [1e3, "K", " thousand"]];

function __localeTag(locales) {
  const raw = __isArray(locales) ? locales[0] : locales;
  return typeof raw === "string" ? raw : "en-US";
}

function __digits(raw, fallback) {
  const n = Number(raw);
  return raw === undefined || !Number.isFinite(n) ? fallback : Math.min(20, Math.max(0, Math.floor(n)));
}

function __formatNumber(value, locales, options) {
  const o = options && typeof options === "object" ? options : {};
  let n = Number(value);
  if (Number.isNaN(n)) return "NaN";
  const negative = n < 0;
  n = Math.abs(n);
  const lang = __localeTag(locales).toLowerCase().split("-")[0];
  const dotGroups = ["de", "es", "it", "pt", "nl", "id", "tr", "da", "el"].includes(lang);
  const spaceGroups = ["fr", "ru", "pl", "uk", "cs", "sv", "nb", "no", "fi", "hu"].includes(lang);
  const decimal = dotGroups || spaceGroups ? "," : ".";
  const group = dotGroups ? "." : (spaceGroups ? " " : ",");
  const percent = o.style === "percent";
  const currency = o.style === "currency" ? String(o.currency || "USD").toUpperCase() : "";
  if (percent) n *= 100;
  const compact = o.notation === "compact";
  let suffix = "";
  if (compact && Number.isFinite(n)) {
    for (const [size, short, long] of __COMPACT_UNITS) {
      // 999,950 reads as 1M, not 1000K.
      if (n >= size * 0.9995 && (n >= size || size > 1e3)) {
        n /= size;
        suffix = o.compactDisplay === "long" ? long : short;
        break;
      }
    }
  }
  const usual = currency ? (["JPY", "KRW", "VND"].includes(currency) ? 0 : 2) : (percent ? 0 : 3);
  let min = __digits(o.minimumFractionDigits, undefined);
  let max = __digits(o.maximumFractionDigits, undefined);
  if (compact && min === undefined && max === undefined) {
    min = 0;
    max = n < 99.5 && Math.round(n * 10) / 10 < 10 ? 1 : 0;
  }
  if (min === undefined) min = currency ? Math.min(usual, max === undefined ? usual : max) : 0;
  if (max === undefined) max = Math.max(usual, min);
  if (min > max) min = max;
  let body;
  if (!Number.isFinite(n)) {
    body = "∞";
  } else {
    const significant = __digits(o.maximumSignificantDigits, 0);
    if (significant > 0) {
      n = Number(n.toPrecision(significant));
      min = 0;
      max = 20;
      body = String(n).includes("e") ? n.toFixed(0) : String(n);
    } else {
      body = n < 1e21 ? n.toFixed(max) : String(n);
    }
    let [whole, fraction = ""] = body.split(".");
    while (fraction.length > min && fraction.endsWith("0")) fraction = fraction.slice(0, -1);
    whole = whole.padStart(__digits(o.minimumIntegerDigits, 1), "0");
    if (o.useGrouping !== false && !whole.includes("e")) {
      whole = whole.replace(/\B(?=(\d{3})+(?!\d))/g, group);
    }
    body = fraction ? whole + decimal + fraction : whole;
  }
  body += suffix;
  if (percent) body += spaceGroups || dotGroups ? " %" : "%";
  if (o.style === "unit") {
    const unit = String(o.unit || "");
    body += __own.call(__UNIT_LABELS, unit) ? __UNIT_LABELS[unit] : " " + unit;
  }
  if (currency) {
    let symbol = __own.call(__CURRENCY_SYMBOLS, currency) ? __CURRENCY_SYMBOLS[currency] : currency + " ";
    if (o.currencyDisplay === "code") symbol = currency + " ";
    else if (o.currencyDisplay === "narrowSymbol") symbol = symbol.replace(/^[A-Z]+(?=[^A-Z\s])/, "");
    if (dotGroups || spaceGroups) body += " " + symbol.trim();
    else body = symbol + body;
  }
  const zero = !/[1-9∞]/.test(body);
  const display = o.signDisplay;
  if (negative && !zero && display !== "never") {
    return o.currencySign === "accounting" ? "(" + body + ")" : "-" + body;
  }
  if (!negative && (display === "always" || (display === "exceptZero" && !zero))) return "+" + body;
  return body;
}

const __MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const __WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

function __formatDate(value, options, defaults) {
  const d = value === undefined ? new Date() : (value instanceof Date ? value : new Date(value));
  if (Number.isNaN(d.getTime())) return "Invalid Date";
  let o = options && typeof options === "object" ? options : {};
  const utc = o.timeZone === "UTC" || o.timeZone === "GMT";
  const get = (part) => (utc ? d["getUTC" + part]() : d["get" + part]());
  const hour12 = o.hour12 !== undefined ? Boolean(o.hour12) : !(o.hourCycle === "h23" || o.hourCycle === "h24");
  let joiner = ", ";
  if (o.dateStyle || o.timeStyle) {
    const styled = {};
    if (o.dateStyle === "full") styled.weekday = "long";
    if (o.dateStyle) {
      styled.day = "numeric";
      styled.year = o.dateStyle === "short" ? "2-digit" : "numeric";
      styled.month = o.dateStyle === "short" ? "numeric" : (o.dateStyle === "medium" ? "short" : "long");
      if (o.dateStyle === "full" || o.dateStyle === "long") joiner = " at ";
    }
    if (o.timeStyle) {
      styled.hour = "numeric";
      styled.minute = "2-digit";
      if (o.timeStyle !== "short") styled.second = "2-digit";
    }
    o = styled;
  } else if (!["weekday", "year", "month", "day", "hour", "minute", "second"].some((k) => o[k] !== undefined)) {
    o = {};
    if (defaults !== "time") { o.year = "numeric"; o.month = "numeric"; o.day = "numeric"; }
    if (defaults !== "date") { o.hour = "numeric"; o.minute = "2-digit"; o.second = "2-digit"; }
  } else if (defaults === "time" && o.hour === undefined && o.minute === undefined && o.second === undefined) {
    o = __assign({}, o, { hour: "numeric", minute: "2-digit", second: "2-digit" });
  }
  const pad = (n) => String(n).padStart(2, "0");
  const weekday = o.weekday ? (o.weekday === "long" ? __WEEKDAYS[get("Day")] : __WEEKDAYS[get("Day")].slice(0, o.weekday === "narrow" ? 1 : 3)) : "";
  const year = o.year ? (o.year === "2-digit" ? pad(get("FullYear") % 100) : String(get("FullYear"))) : "";
  const day = o.day ? (o.day === "2-digit" ? pad(get("Date")) : String(get("Date"))) : "";
  let date = "";
  if (o.month === "long" || o.month === "short" || o.month === "narrow") {
    const name = __MONTHS[get("Month")];
    const month = o.month === "long" ? name : name.slice(0, o.month === "narrow" ? 1 : 3);
    date = day ? month + " " + day : month;
    if (year) date += (day ? ", " : " ") + year;
  } else {
    const month = o.month ? (o.month === "2-digit" ? pad(get("Month") + 1) : String(get("Month") + 1)) : "";
    date = [month, day, year].filter(Boolean).join("/");
  }
  if (weekday) date = date ? weekday + ", " + date : weekday;
  let time = "";
  if (o.hour !== undefined || o.minute !== undefined || o.second !== undefined) {
    const h = get("Hours");
    const parts = [];
    if (o.hour !== undefined) {
      const shown = hour12 ? (h % 12 || 12) : h;
      parts.push(o.hour === "2-digit" || !hour12 ? pad(shown) : String(shown));
    }
    if (o.minute !== undefined) parts.push(parts.length || o.second !== undefined ? pad(get("Minutes")) : String(get("Minutes")));
    if (o.second !== undefined) parts.push(parts.length ? pad(get("Seconds")) : String(get("Seconds")));
    time = parts.join(":");
    if (o.hour !== undefined && hour12) time += h < 12 ? " AM" : " PM";
  }
  return date && time ? date + joiner + time : date || time;
}

function __defineMethod(proto, name, value) {
  __defineProperty(proto, name, { value, writable: true, configurable: true, enumerable: false });
}
__defineMethod(Number.prototype, "toLocaleString", function (locales, options) { return __formatNumber(this, locales, options); });
__defineMethod(BigInt.prototype, "toLocaleString", function (locales, options) { return __formatNumber(this, locales, options); });
__defineMethod(Date.prototype, "toLocaleString", function (_locales, options) { return __formatDate(this, options, "all"); });
__defineMethod(Date.prototype, "toLocaleDateString", function (_locales, options) { return __formatDate(this, options, "date"); });
__defineMethod(Date.prototype, "toLocaleTimeString", function (_locales, options) { return __formatDate(this, options, "time"); });

// Classes, because the engine only allows `new` on those.
const __Intl = __freeze({
  NumberFormat: class {
    constructor(locales, options) {
      this.format = (n) => __formatNumber(n, locales, options);
      this.resolvedOptions = () => ({ locale: __localeTag(locales) });
    }
  },
  DateTimeFormat: class {
    constructor(locales, options) {
      this.format = (d) => __formatDate(d, options, "date");
      this.resolvedOptions = () => ({ locale: __localeTag(locales) });
    }
  },
  PluralRules: class {
    constructor(_locales, options) {
      const ordinal = Boolean(options && options.type === "ordinal");
      this.select = (raw) => {
        const n = Math.abs(Number(raw));
        if (!ordinal) return n === 1 ? "one" : "other";
        if (n % 100 >= 11 && n % 100 <= 13) return "other";
        return ["other", "one", "two", "few"][n % 10] || "other";
      };
    }
  },
  RelativeTimeFormat: class {
    constructor(_locales, options) {
      this.format = (raw, unitRaw) => {
        const n = Number(raw);
        const unit = String(unitRaw).replace(/s$/, "");
        if (options && options.numeric === "auto") {
          if (unit === "day" && (n === 0 || n === 1 || n === -1)) return ["yesterday", "today", "tomorrow"][n + 1];
          if (n === 0) return unit === "second" ? "now" : "this " + unit;
          if (n === 1 || n === -1) {
            if (["week", "month", "quarter", "year"].includes(unit)) return (n > 0 ? "next " : "last ") + unit;
          }
        }
        const count = __formatNumber(Math.abs(n)) + " " + unit + (Math.abs(n) === 1 ? "" : "s");
        return n < 0 || Object.is(n, -0) ? count + " ago" : "in " + count;
      };
    }
  },
  ListFormat: class {
    constructor(_locales, options) {
      const word = options && options.type === "disjunction" ? "or" : "and";
      this.format = (raw) => {
        const items = [...raw].map(String);
        if (items.length < 2) return items.join("");
        if (items.length === 2) return items[0] + " " + word + " " + items[1];
        return items.slice(0, -1).join(", ") + ", " + word + " " + items[items.length - 1];
      };
    }
  },
});

// Handlers receive the new value itself, but most React code reads it from an event. Answering
// both means "e.target.value", "e.target.checked" and a plain value all work.
for (const proto of [String.prototype, Number.prototype, Boolean.prototype, Array.prototype]) {
  for (const name of ["target", "currentTarget"]) {
    __defineProperty(proto, name, {
      configurable: true,
      enumerable: false,
      get() {
        const value = this.valueOf();
        return { value, checked: value, valueAsNumber: Number(value) };
      },
    });
  }
  __defineMethod(proto, "preventDefault", function () {});
  __defineMethod(proto, "stopPropagation", function () {});
}

function __clickEvent() {
  const target = { value: null, checked: false };
  return { type: "click", target, currentTarget: target, preventDefault() {}, stopPropagation() {} };
}

function __clone(value, seen) {
  if (value === null || typeof value !== "object") {
    if (typeof value === "function") throw new TypeError("structuredClone can't copy a function");
    return value;
  }
  const known = seen instanceof Map ? seen : new Map();
  if (known.has(value)) return known.get(value);
  if (value instanceof Date) return new Date(value.getTime());
  if (value instanceof Map) {
    const out = new Map();
    known.set(value, out);
    for (const [k, v] of value) out.set(__clone(k, known), __clone(v, known));
    return out;
  }
  if (value instanceof Set) {
    const out = new Set();
    known.set(value, out);
    for (const v of value) out.add(__clone(v, known));
    return out;
  }
  const out = __isArray(value) ? [] : {};
  known.set(value, out);
  for (const k of __keys(value)) out[k] = __clone(value[k], known);
  return out;
}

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
    BigInt.prototype,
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

// Plain HTML the model reaches for out of habit, mapped onto the closest native component.
const __HTML_ALIASES = __freeze({
  figure: "Stack", fieldset: "Stack", hgroup: "Stack", address: "Stack", summary: "strong", legend: "strong",
  dt: "strong", caption: "small", figcaption: "small", blockquote: "Well", samp: "code", var: "em",
  mark: "span", u: "span", s: "span", del: "span", ins: "span", sub: "span", sup: "span", time: "span",
  abbr: "span", cite: "em", q: "span", dfn: "span",
});
const __INLINE_TAGS = __freeze({
  a: true, abbr: true, b: true, cite: true, code: true, del: true, dfn: true, em: true, i: true, ins: true,
  kbd: true, label: true, mark: true, p: true, q: true, s: true, samp: true, small: true, span: true,
  strong: true, sub: true, sup: true, time: true, u: true, var: true, Text: true, Kbd: true,
});

/** The text of inline content, or null when it holds something text can't stand in for. */
function __inlineText(node) {
  if (node === null || node === undefined || typeof node === "boolean") return "";
  if (typeof node !== "object") return String(node);
  if (__isArray(node)) {
    let out = "";
    for (const child of node) {
      const part = __inlineText(child);
      if (part === null) return null;
      out += part;
    }
    return out;
  }
  if (node.$$typeof !== __EL) return null;
  if (node.type === "br") return "\n";
  if (node.type === __Frag || (typeof node.type === "string" && __own.call(__INLINE_TAGS, node.type))) {
    return __inlineText(node.children);
  }
  return null;
}

function __isTag(node, name) {
  return Boolean(node) && node.$$typeof === __EL && node.type === name;
}

function __htmlSelect(node) {
  const options = [];
  let placeholder = node.props.placeholder;
  let initial;
  const walk = (items) => {
    for (const item of items) {
      if (__isTag(item, "optgroup") || (item && item.$$typeof === __EL && item.type === __Frag)) {
        walk(item.children);
      } else if (__isTag(item, "option")) {
        const label = item.props.label !== undefined ? String(item.props.label) : (__inlineText(item.children) || "");
        const value = item.props.value !== undefined ? item.props.value : label;
        // An empty first option is how HTML spells a placeholder.
        if (value === "" && options.length === 0 && placeholder === undefined) {
          placeholder = label;
          continue;
        }
        if (item.props.selected || initial === undefined) initial = item.props.selected ? value : initial;
        options.push({ label, value, disabled: Boolean(item.props.disabled) });
      }
    }
  };
  walk(node.children);
  const props = __assign({}, node.props, { options });
  if (placeholder !== undefined) props.placeholder = placeholder;
  if (props.value === undefined && props.defaultValue === undefined) {
    if (initial !== undefined) props.defaultValue = initial;
    else if (placeholder === undefined && options.length) props.defaultValue = options[0].value;
  }
  return __h(Select, props);
}

function __htmlTable(node) {
  const head = [];
  const body = [];
  let caption = null;
  const walk = (items, inHead) => {
    for (const item of items) {
      if (!item || item.$$typeof !== __EL) continue;
      if (item.type === "thead") walk(item.children, true);
      else if (item.type === "tbody" || item.type === "tfoot" || item.type === __Frag) walk(item.children, inHead);
      else if (item.type === "caption") caption = item;
      else if (item.type === "tr") {
        const cells = item.children.filter((c) => __isTag(c, "td") || __isTag(c, "th"));
        const isHead = inHead || (head.length === 0 && body.length === 0 && cells.length > 0 && cells.every((c) => c.type === "th"));
        (isHead ? head : body).push(cells);
      }
    }
  };
  walk(node.children, false);
  const wide = (cell) => Number(cell.props.colSpan ?? cell.props.colspan ?? 1) > 1 || Number(cell.props.rowSpan ?? cell.props.rowspan ?? 1) > 1;
  const alignOf = (cell) => cell && (cell.props.align || (cell.props.style && cell.props.style.textAlign));
  const toCell = (cell) => {
    if (wide(cell)) return null;
    const only = cell.children.length === 1 ? cell.children[0] : null;
    if (only && only.$$typeof === __EL && only.type === "Badge") {
      const label = only.props.label !== undefined ? String(only.props.label) : __inlineText(only.children);
      return label === null ? null : { text: label, tone: only.props.tone, badge: true };
    }
    return __inlineText(cell.children);
  };
  const labels = head.length === 1 ? head[0].map(toCell) : [];
  const rows = body.map((cells) => cells.map(toCell));
  const flat = labels.length > 0 && labels.every((l) => typeof l === "string") && rows.every((r) => r.every((c) => c !== null));
  if (flat) {
    const columns = labels.map((label, i) => ({ key: String(i), label: label.trim() || " ", align: alignOf(head[0][i]) || alignOf(body[0] && body[0][i]) }));
    const table = __h("Table", { columns, rows });
    return caption ? __h("Stack", { gap: "xs" }, table, __h("small", { muted: true }, ...caption.children)) : table;
  }
  const line = (cells, strong) => __h(
    "Row",
    { align: "start", gap: "md", wrap: false },
    ...cells.map((c) => __h("Stack", { gap: "xs", grow: 1 }, ...(strong ? [__h("strong", null, ...c.children)] : c.children)))
  );
  const lines = head.map((cells) => line(cells, true)).concat(body.map((cells) => line(cells, false)));
  if (caption) lines.push(__h("small", { muted: true }, ...caption.children));
  return __h("Stack", { gap: "sm" }, ...lines);
}

function __htmlElement(node) {
  switch (node.type) {
    case "select": return __htmlSelect(node);
    case "table": return __htmlTable(node);
    case "pre": {
      const inner = node.children.find((c) => __isTag(c, "code"));
      const lang = /language-([\w-]+)/.exec(String((inner || node).props.className || ""));
      const code = __inlineText(node.children);
      return code === null ? null : __h("CodeBlock", { code, language: lang ? lang[1] : undefined });
    }
    case "details": {
      const summary = node.children.find((c) => __isTag(c, "summary"));
      const title = (summary && __inlineText(summary.children)) || "Details";
      return __h(
        Disclosure,
        { title, defaultOpen: Boolean(node.props.open || node.props.defaultOpen) },
        ...node.children.filter((c) => c !== summary)
      );
    }
    case "dl": {
      const items = __flatten(node.children.map((c) => (__isTag(c, "div") ? c.children : c)), []);
      const out = [];
      for (let i = 0; i < items.length; i++) {
        const next = items[i + 1];
        const label = __isTag(items[i], "dt") ? __inlineText(items[i].children) : null;
        const value = __isTag(next, "dd") ? __inlineText(next.children) : null;
        if (label !== null && value !== null) {
          out.push(__h("KeyValue", { label, value }));
          i++;
        } else {
          out.push(__isTag(items[i], "dd") ? __h("Stack", { gap: "xs" }, ...items[i].children) : items[i]);
        }
      }
      return __h("Stack", { gap: "xs" }, ...out);
    }
    default: return null;
  }
}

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

  if (rawTag === "br") return { kind: "text", text: "\n" };
  const native = __htmlElement(node);
  if (native) return __renderNode(native, path, depth);

  const props = {};
  const handlers = {};
  const ks = __keys(node.props);
  let tag = __own.call(__HTML_ALIASES, rawTag) ? __HTML_ALIASES[rawTag] : rawTag;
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
      const payload = input.event.payload;
      const bare = payload === null || payload === undefined;
      fn(bare && /:on(Click|Press|Submit)$/.test(input.event.handler) ? __clickEvent() : payload);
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
        let expected = std::iter::repeat_n("undefined", 11)
            .collect::<Vec<_>>()
            .join(",");
        let dbg = format!("{:?}", eval.tree);
        assert!(dbg.contains(&expected), "{dbg}");
    }

    fn eval_event(src: &str, event: Option<(&str, Value)>) -> UiNode {
        let program = crate::compiler::compile(src, true).unwrap_or_else(|e| panic!("{src}: {e}"));
        let event = event.map(|(handler, payload)| UiEvent {
            handler: handler.to_owned(),
            payload,
        });
        evaluate(
            &program,
            &UiStateSnapshot::new(),
            &UiTheme::light_default(),
            480.0,
            event.as_ref(),
        )
        .unwrap_or_else(|e| panic!("{src}: {e}"))
        .tree
    }

    fn text_of(node: &UiNode) -> String {
        match node {
            UiNode::Text { text } => text.clone(),
            UiNode::Fragment { children } | UiNode::Element { children, .. } => {
                children.iter().map(text_of).collect()
            }
        }
    }

    fn assert_js(cases: &[(&str, &str)]) {
        for (expr, expected) in cases {
            let tree = eval_event(&format!("<Text>{{{expr}}}</Text>"), None);
            assert_eq!(text_of(&tree), *expected, "{expr}");
        }
    }

    #[test]
    fn numbers_format_like_a_browser() {
        assert_js(&[
            ("(1234567.891).toLocaleString()", "1,234,567.891"),
            ("(0).toLocaleString()", "0"),
            ("(-1234.5).toLocaleString('en-US')", "-1,234.5"),
            (
                "(1234.5).toLocaleString('en-US', { style: 'currency', currency: 'USD' })",
                "$1,234.50",
            ),
            (
                "(-1234.5).toLocaleString(undefined, { style: 'currency', currency: 'USD', maximumFractionDigits: 0 })",
                "-$1,235",
            ),
            (
                "(1234.5).toLocaleString('de-DE', { style: 'currency', currency: 'EUR' })",
                "1.234,50 €",
            ),
            (
                "(5000).toLocaleString('ja-JP', { style: 'currency', currency: 'JPY' })",
                "¥5,000",
            ),
            (
                "(0.256).toLocaleString('en-US', { style: 'percent' })",
                "26%",
            ),
            (
                "(0.256).toLocaleString('en-US', { style: 'percent', minimumFractionDigits: 1 })",
                "25.6%",
            ),
            (
                "(3).toLocaleString('en-US', { minimumFractionDigits: 2 })",
                "3.00",
            ),
            (
                "(1234.5678).toLocaleString('en-US', { maximumFractionDigits: 1 })",
                "1,234.6",
            ),
            (
                "(1234567).toLocaleString('en-US', { notation: 'compact' })",
                "1.2M",
            ),
            (
                "(999950).toLocaleString('en-US', { notation: 'compact' })",
                "1M",
            ),
            (
                "(15300).toLocaleString('en-US', { notation: 'compact' })",
                "15K",
            ),
            (
                "(950).toLocaleString('en-US', { notation: 'compact' })",
                "950",
            ),
            (
                "new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', notation: 'compact' }).format(2500000)",
                "$2.5M",
            ),
            (
                "new Intl.NumberFormat('en-US', { signDisplay: 'always' }).format(5)",
                "+5",
            ),
            (
                "new Intl.NumberFormat('en-US', { style: 'unit', unit: 'kilometer' }).format(12)",
                "12 km",
            ),
            (
                "[1,2,3,11,22].map((n) => new Intl.PluralRules('en', { type: 'ordinal' }).select(n)).join()",
                "one,two,few,other,two",
            ),
            (
                "new Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(-1, 'day')",
                "yesterday",
            ),
            (
                "new Intl.ListFormat('en').format(['a', 'b', 'c'])",
                "a, b, and c",
            ),
        ]);
    }

    #[test]
    fn dates_format_like_a_browser() {
        let at = "new Date(2026, 11, 5, 15, 4, 9)";
        for (call, expected) in [
            ("toLocaleDateString()", "12/5/2026"),
            ("toLocaleTimeString()", "3:04:09 PM"),
            ("toLocaleString()", "12/5/2026, 3:04:09 PM"),
            (
                "toLocaleDateString('en-US', { month: 'short', day: 'numeric' })",
                "Dec 5",
            ),
            (
                "toLocaleDateString('en-US', { weekday: 'long', month: 'long', day: 'numeric', year: 'numeric' })",
                "Saturday, December 5, 2026",
            ),
            (
                "toLocaleDateString('en-US', { month: 'long', year: 'numeric' })",
                "December 2026",
            ),
            (
                "toLocaleDateString('en-US', { dateStyle: 'medium' })",
                "Dec 5, 2026",
            ),
            (
                "toLocaleTimeString('en-US', { hour: 'numeric', minute: '2-digit' })",
                "3:04 PM",
            ),
            (
                "toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', hour12: false })",
                "15:04",
            ),
        ] {
            assert_js(&[(&format!("{at}.{call}"), expected)]);
        }
        assert_js(&[
            (
                "new Date('2026-12-05T23:30:00Z').toLocaleDateString('en-US', { timeZone: 'UTC', weekday: 'short' })",
                "Sat",
            ),
            ("new Date('nope').toLocaleDateString()", "Invalid Date"),
            (
                "new Intl.DateTimeFormat('en-US', { month: 'short' }).format(new Date(2026, 0, 2))",
                "Jan",
            ),
        ]);
    }

    #[test]
    fn handlers_may_read_the_value_or_a_dom_style_event() {
        let cases = [
            ("Input", "(v) => set(v)", json!("hi"), "hi"),
            (
                "Input",
                "(e) => { e.preventDefault(); set(e.target.value) }",
                json!("hi"),
                "hi",
            ),
            (
                "Slider",
                "(e) => set(Number(e.target.value) + 1)",
                json!(7),
                "8",
            ),
            (
                "Checkbox",
                "(e) => set(String(e.target.checked))",
                json!(true),
                "true",
            ),
            (
                "Checkbox",
                "(e) => set(String(e.currentTarget.checked))",
                json!(false),
                "false",
            ),
        ];
        for (tag, handler, payload, expected) in cases {
            let src = format!(
                "const [x, set] = useState('')\n<Stack><{tag} onChange={{{handler}}} /><Text>{{x}}</Text></Stack>"
            );
            let tree = eval_event(&src, Some(("0.c.0:onChange", payload)));
            assert_eq!(text_of(&tree), expected, "{src}");
        }
        let click = "const [n, set] = useState(0)\n<Button onClick={(e) => { e.stopPropagation(); set(n + 1) }}>{n}</Button>";
        assert_eq!(
            text_of(&eval_event(click, Some(("0.c:onClick", Value::Null)))),
            "1"
        );
    }

    #[test]
    fn plain_html_becomes_native_components() {
        let element = |src: &str| match eval_event(src, None) {
            UiNode::Element {
                tag,
                props,
                children,
                ..
            } => (tag, Value::Object(props), children),
            other => panic!("{src}: {other:?}"),
        };
        let (tag, props, _) = element(
            "<table><thead><tr><th>Name</th><th align=\"right\">Qty</th></tr></thead><tbody><tr><td><strong>A</strong> x</td><td>{2}</td></tr><tr><td>B</td><td><Badge tone=\"success\">ok</Badge></td></tr></tbody></table>",
        );
        assert_eq!(tag, "Table");
        assert_eq!(
            props["columns"][1],
            json!({ "key": "1", "label": "Qty", "align": "right" })
        );
        assert_eq!(props["rows"][0], json!(["A x", "2"]));
        assert_eq!(
            props["rows"][1][1],
            json!({ "text": "ok", "tone": "success", "badge": true })
        );

        // A cell with a control in it can't be plain text, so the rows are laid out instead.
        let (tag, _, children) =
            element("<table><tr><td>A</td><td><Button>Go</Button></td></tr></table>");
        assert_eq!((tag.as_str(), children.len()), ("Stack", 1));

        let (tag, props, _) = element(
            "<select><option value=\"\">Pick one</option><option value=\"a\">Alpha</option><option selected>Beta</option></select>",
        );
        assert_eq!(tag, "Select");
        assert_eq!(props["placeholder"], "Pick one");
        assert_eq!(props["value"], "Beta");
        assert_eq!(
            props["options"][0],
            json!({ "label": "Alpha", "value": "a", "disabled": false })
        );

        let (tag, props, _) =
            element("<pre><code className=\"language-js\">{`let a = 1`}</code></pre>");
        assert_eq!(
            (tag.as_str(), &props["code"], &props["language"]),
            ("CodeBlock", &json!("let a = 1"), &json!("js"))
        );
        let (tag, props, _) = element("<details><summary>More</summary><p>Text</p></details>");
        assert_eq!(
            (tag.as_str(), &props["title"], &props["open"]),
            ("Disclosure", &json!("More"), &json!(false))
        );
    }

    #[test]
    fn structured_clone_copies_deeply() {
        assert_js(&[(
            "(() => { const a = { n: [1, { b: 2 }] }; const c = structuredClone(a); c.n[1].b = 3; return a.n[1].b + ',' + c.n[1].b })()",
            "2,3",
        )]);
    }

    #[test]
    fn a_builtin_that_overruns_is_abandoned_and_not_started_again() {
        // About three seconds of work inside one call, so nothing is left running afterwards.
        let src =
            "const s = 'a'.repeat(1e5).replaceAll('a', 'b'.repeat(4000))\n<Text>{s.length}</Text>";
        let program = crate::compiler::compile(src, true).expect("compile");
        let run = || {
            let started = std::time::Instant::now();
            let result = evaluate(
                &program,
                &UiStateSnapshot::new(),
                &UiTheme::light_default(),
                480.0,
                None,
            );
            (result, started.elapsed())
        };
        let (first, _) = run();
        // A fast machine may finish the call and stop at the engine's own check instead.
        let Err(err) = first else { return };
        assert!(err.contains("time limit") || err.contains("emory"), "{err}");
        if err.contains("time limit") {
            assert!(run().1 < Duration::from_millis(TIME_LIMIT_MS + 1500));
        }
    }
}
