//! Shared contract, validation, bootstrap injection, and sizing helpers for `html_render` and
//! `html_preview` (matching t3code's inline HTML reply architecture).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const HTML_RENDER_TOOL_NAME: &str = "html_render";
pub const HTML_PREVIEW_TOOL_NAME: &str = "html_preview";
pub const HTML_TO_PDF_TOOL_NAME: &str = "html_to_pdf";

pub const HTML_RENDER_MAX_INLINE_CHARS: usize = 512_000;
pub const HTML_RENDER_MAX_TITLE_CHARS: usize = 200;
pub const HTML_RENDER_MAX_PAGE_BYTES: usize = 25 * 1024 * 1024;
pub const HTML_RENDER_MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

pub const HTML_RENDER_MIN_WIDTH: u32 = 240;
pub const HTML_RENDER_MAX_WIDTH: u32 = 1_600;
pub const HTML_RENDER_COLUMN_WIDTH: u32 = 728;

pub const HTML_RENDER_MIN_HEIGHT: u32 = 80;
pub const HTML_RENDER_MAX_HEIGHT: u32 = 2_000;
pub const HTML_RENDER_MAX_FIT_HEIGHT: u32 = 20_000;
pub const HTML_RENDER_MAX_CAPTURE_HEIGHT: u32 = 4_000;
pub const HTML_RENDER_MAX_HEIGHTS: usize = 24;

pub const HTML_RENDER_MEASURE_WIDTHS: &[u32] = &[320, 375, 430, 520, 640, 728, 860, 1000, 1144];

pub const HTML_RENDER_MAX_CONSOLE_MESSAGES: usize = 20;
pub const HTML_RENDER_MAX_CONSOLE_CHARS: usize = 500;

pub const HTML_RENDER_ROUTE_PREFIX: &str = "/cowork/html-render/";
pub const HTML_RENDER_TOKEN_PARAM: &str = "renderToken";
pub const HTML_RENDER_FULLSCREEN_PARAM: &str = "cowork-fullscreen";

pub const THEME_FRAGMENT_KEY: &str = "cowork-theme";
pub const CONTAIN_SCROLL_FRAGMENT_KEY: &str = "cowork-contain-scroll";

pub const HOST_CONTEXT_CHANGED_METHOD: &str = "ui/notifications/host-context-changed";
pub const OPEN_LINK_METHOD: &str = "ui/open-link";
pub const SIZE_CHANGED_METHOD: &str = "ui/notifications/size-changed";
pub const KEY_DOWN_METHOD: &str = "cowork/notifications/keydown";
pub const OPEN_IMAGE_METHOD: &str = "cowork/notifications/open-image";

pub const HTML_RENDER_THEME_GUIDE: &str = "\
Use theme CSS variables on :root, not fixed colors: \
--background, --foreground, --muted, --card, --popover, --secondary, --border, --ring, \
--primary, --accent, --destructive, --warning, --success, --info, --code-background, \
--chart-1 to --chart-6, --radius, --font-sans, --font-mono. \
Each fill has a matching -foreground for text on that solid fill (never pair -foreground with a \
tinted -surface). accent, destructive, warning, success, and info also provide -surface tints and \
high-contrast -surface-foreground text tokens (or use --foreground for neutral body text on a tint). \
The base sheet sets background, text, and font.";

pub const HTML_RENDER_LAYOUT_GUIDE: &str = "\
Frame width is reply width (728px desktop, ~360px phones), on the thread background. \
Leave html, body, and the outer element with no background color, no outer card, border, \
banner title, or side padding. This wins over any rule that sets a page background. \
Cowork adds an overridable 8px html gutter for selection rings and shadows. Use fluid widths; \
wrap wide tables in overflow-x:auto divs. \
A box that needs its own background gets 16px padding and var(--radius) corners. \
Give charts fixed pixel heights. \
Let content set height; vh or height:100% on html/body is rejected or loops.";

pub const HTML_RENDER_DEFAULT_SANS: &str =
    "-apple-system, BlinkMacSystemFont, \"Segoe UI\", system-ui, sans-serif";
pub const HTML_RENDER_DEFAULT_MONO: &str =
    "\"SF Mono\", \"SFMono-Regular\", Menlo, Consolas, \"Liberation Mono\", monospace";

pub const HTML_RENDER_BASE_CSS: &str = r#"html{box-sizing:border-box;padding:8px;background:var(--background);color:var(--foreground);font-family:var(--font-sans);font-size:14px;line-height:1.5;-webkit-font-smoothing:antialiased;-webkit-text-size-adjust:100%;scrollbar-width:none}html::-webkit-scrollbar{display:none}body{margin:0}code,kbd,pre,samp{font-family:var(--font-mono)}:where(:focus-visible){outline:2px solid var(--ring)}:focus-visible{outline-width:2px!important;outline-offset:-2px!important}:where(img:not(a[href] img,button img)){cursor:zoom-in}"#;

const DEFAULT_THEME_CSS: &str = ":root{color-scheme:dark;\
--background:#161618;--foreground:#ececef;--muted:#232327;--muted-foreground:#a1a1aa;\
--card:#1d1d21;--card-foreground:#ececef;--popover:#1f1f24;--popover-foreground:#ececef;\
--secondary:#26262b;--secondary-foreground:#ececef;--border:#2f2f36;--ring:#60a5fa;\
--primary:#ececef;--primary-foreground:#161618;--accent:#60a5fa;--accent-foreground:#0b1220;\
--accent-surface:rgba(96,165,250,0.14);--accent-surface-foreground:#93c5fd;\
--destructive:#f87171;--destructive-foreground:#1f0a0a;\
--destructive-surface:rgba(248,113,113,0.14);--destructive-surface-foreground:#fca5a5;\
--warning:#fbbf24;--warning-foreground:#1f1605;\
--warning-surface:rgba(251,191,36,0.14);--warning-surface-foreground:#fcd34d;\
--success:#10b981;--success-foreground:#052e16;\
--success-surface:rgba(16,185,129,0.14);--success-surface-foreground:#6ee7b7;\
--info:#3b82f6;--info-foreground:#0b1220;\
--info-surface:rgba(59,130,246,0.14);--info-surface-foreground:#93c5fd;\
--code-background:#1c1c20;--code-foreground:#e4e4e7;\
--chart-1:#60a5fa;--chart-2:#2dd4bf;--chart-3:#fbbf24;--chart-4:#c084fc;--chart-5:#fb7185;\
--chart-6:#a3e635;--radius:10px;\
--font-sans:-apple-system,BlinkMacSystemFont,\"Segoe UI\",system-ui,sans-serif;\
--font-mono:\"SF Mono\",\"SFMono-Regular\",Menlo,Consolas,\"Liberation Mono\",monospace}\
@media (prefers-color-scheme:light){:root{color-scheme:light;\
--background:#ffffff;--foreground:#18181b;--muted:#f4f4f5;--muted-foreground:#52525b;\
--card:#fafafa;--card-foreground:#18181b;--popover:#ffffff;--popover-foreground:#18181b;\
--secondary:#f4f4f5;--secondary-foreground:#18181b;--border:#e4e4e7;--ring:#2563eb;\
--primary:#18181b;--primary-foreground:#ffffff;--accent:#2563eb;--accent-foreground:#ffffff;\
--accent-surface:rgba(37,99,235,0.1);--accent-surface-foreground:#1d4ed8;\
--destructive:#dc2626;--destructive-foreground:#ffffff;\
--destructive-surface:rgba(220,38,38,0.1);--destructive-surface-foreground:#b91c1c;\
--warning:#d97706;--warning-foreground:#ffffff;\
--warning-surface:rgba(217,119,6,0.1);--warning-surface-foreground:#92400e;\
--success:#10b981;--success-foreground:#ffffff;\
--success-surface:rgba(16,185,129,0.1);--success-surface-foreground:#047857;\
--info:#3b82f6;--info-foreground:#ffffff;\
--info-surface:rgba(59,130,246,0.1);--info-surface-foreground:#1d4ed8;\
--code-background:#f4f4f5;--code-foreground:#18181b;\
--chart-1:#2563eb;--chart-2:#0d9488;--chart-3:#d97706;--chart-4:#9333ea;--chart-5:#e11d48;\
--chart-6:#65a30d}}";

pub const HTML_RENDER_ESCAPE_JS: &str = r#"(function(){if(window.parent===window)return;window.addEventListener("keydown",function(e){if(!e.isTrusted||e.key!=="Escape"||e.isComposing||e.repeat||document.fullscreenElement||document.querySelector(":modal"))return;function fwd(b){if(b!==e||e.defaultPrevented||e.cancelBubble)return;window.parent.postMessage({jsonrpc:"2.0",method:"cowork/notifications/keydown",params:{key:e.key,code:e.code}},"*")}window.addEventListener("keydown",fwd);setTimeout(function(){window.removeEventListener("keydown",fwd)})},true)})();"#;

pub fn escape_script_tag() -> String {
    format!("<script>{HTML_RENDER_ESCAPE_JS}</script>")
}

const BOOTSTRAP_JS: &str = r##"(function(){
var THEME_KEY="cowork-theme";
var CONTAIN_KEY="cowork-contain-scroll";
function applyTheme(sheet,theme){
  if(!theme||!theme.variables||typeof theme.variables!=="object")return;
  var scheme=theme.appearance==="light"?"light":"dark";
  var css=":root{color-scheme:"+scheme+";";
  var keys=Object.keys(theme.variables);
  for(var i=0;i<keys.length;i++){
    var name=keys[i];
    if(/^--[a-z0-9-]+$/.test(name)){
      css+=name+":"+String(theme.variables[name]).replace(/[;{}<>]/g,"")+";";
    }
  }
  sheet.textContent=css+"}";
}
function installTheme(sheet){
  var m=new RegExp("[#&]"+THEME_KEY+"=([^&]*)").exec(location.hash);
  if(m){
    try{
      applyTheme(sheet,JSON.parse(decodeURIComponent(m[1])));
      history.replaceState(history.state,"",location.pathname+location.search);
    }catch(_){}
  }
  window.addEventListener("message",function(ev){
    var d=ev.data;
    if(d&&d.jsonrpc==="2.0"&&d.method==="ui/notifications/host-context-changed"&&d.params&&d.params.styles){
      applyTheme(sheet,{appearance:d.params.theme,variables:d.params.styles.variables});
    }
  });
}
function containedScrollIntoView(arg){
  var opts=(arg&&typeof arg==="object")?arg:{block:arg===false?"nearest":"start"};
  var p=this.parentElement;
  while(p&&p!==document.documentElement&&p!==document.body){
    var cs=getComputedStyle(p);
    var oy=cs.overflowY,ox=cs.overflowX;
    var sy=(oy==="auto"||oy==="scroll"||oy==="overlay")&&p.scrollHeight>p.clientHeight+1;
    var sx=(ox==="auto"||ox==="scroll"||ox==="overlay")&&p.scrollWidth>p.clientWidth+1;
    if(sy||sx){
      var er=this.getBoundingClientRect(),pr=p.getBoundingClientRect();
      if(sy){
        if(er.top<pr.top)p.scrollTop-=pr.top-er.top;
        else if(er.bottom>pr.bottom)p.scrollTop+=er.bottom-pr.bottom;
        else if(opts.block==="center")p.scrollTop+=(er.top+er.bottom)/2-(pr.top+pr.bottom)/2;
      }
      if(sx){
        if(er.left<pr.left)p.scrollLeft-=pr.left-er.left;
        else if(er.right>pr.right)p.scrollLeft+=er.right-pr.right;
      }
    }
    p=p.parentElement;
  }
}
function listenForLinks(){
  var nextId=0;
  document.addEventListener("click",function(ev){
    if(!ev.isTrusted)return;
    var path=ev.composedPath?ev.composedPath():[ev.target];
    var link=null;
    for(var i=0;i<path.length;i++){
      if(path[i]&&path[i].matches&&path[i].matches("a[href]")){link=path[i];break;}
    }
    if(!link)return;
    var url;
    try{url=new URL(link.getAttribute("href"),document.baseURI);}catch(_){return;}
    if(!/^https?:$/.test(url.protocol)||url.href.split("#")[0]===location.href.split("#")[0])return;
    if(window.parent===window){
      link.setAttribute("target","_blank");
      link.setAttribute("rel","noopener");
      return;
    }
    ev.preventDefault();
    window.parent.postMessage({
      jsonrpc:"2.0",
      id:"cowork-link-"+(++nextId),
      method:"ui/open-link",
      params:{url:url.href,metaKey:!!ev.metaKey,ctrlKey:!!ev.ctrlKey}
    },"*");
  },true);
}
function listenForImages(){
  document.addEventListener("click",function(ev){
    if(!ev.isTrusted||ev.defaultPrevented||ev.button!==0)return;
    var target=ev.target;
    if(!target||target.tagName!=="IMG")return;
    if(target.closest("a[href],button"))return;
    var src=target.currentSrc||target.getAttribute("src")||"";
    if(!src)return;
    if(!/^https?:\/\//i.test(src)&&!/^data:image\//i.test(src))return;
    window.parent.postMessage({
      jsonrpc:"2.0",
      method:"cowork/notifications/open-image",
      params:{src:src,alt:target.getAttribute("alt")||""}
    },"*");
  });
}
function reportHeight(){
  var lastHeight;
  function measure(){
    var root=document.documentElement;
    if(!root)return;
    var h=Math.ceil(root.scrollHeight>root.clientHeight?root.scrollHeight:root.getBoundingClientRect().height);
    if(h===lastHeight||h<=0)return;
    lastHeight=h;
    window.parent.postMessage({jsonrpc:"2.0",method:"ui/notifications/size-changed",params:{height:h}},"*");
  }
  var ro=window.ResizeObserver&&new ResizeObserver(measure);
  if(ro&&document.documentElement)ro.observe(document.documentElement);
  document.addEventListener("DOMContentLoaded",function(){
    if(ro&&document.body)ro.observe(document.body);
    measure();
  });
  window.addEventListener("load",measure);
  if(document.fonts&&document.fonts.ready)document.fonts.ready.then(measure,function(){});
}
var sheet=document.getElementById("cowork-theme");
if(sheet){
  var contain=new RegExp("[#&]"+CONTAIN_KEY+"(?:&|$)").test(location.hash);
  installTheme(sheet);
  listenForLinks();
  document.addEventListener("click",function(ev){
    if(!ev.isTrusted)return;
    var path=ev.composedPath?ev.composedPath():[ev.target];
    var ctrl=path[0]&&path[0].closest&&path[0].closest("label,a[href],button,input,select,textarea");
    if(ctrl&&ctrl.tagName==="LABEL"&&ctrl.control&&document.activeElement!==ctrl.control){
      try{ctrl.control.focus({preventScroll:true});}catch(_){}
    }
  },true);
  if(window.parent!==window){
    if(contain)Element.prototype.scrollIntoView=containedScrollIntoView;
    reportHeight();
    listenForImages();
  }
}
})();"##;

/// Reference emitted in `html_render` tool output and rendered inline above the assistant reply.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HtmlRenderRef {
    pub attachment_id: String,
    pub title: String,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heights: Option<Vec<[u32; 2]>>,
}

/// Validates an HTML render attachment ID: 16..=128 safe ASCII characters ending with `-html`.
pub fn is_valid_attachment_id(id: &str) -> bool {
    (16..=128).contains(&id.len())
        && id.ends_with("-html")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Normalizes a direct or bridged MCP tool name to check whether it is `html_render`.
pub fn is_html_render_tool_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case(HTML_RENDER_TOOL_NAME) {
        return true;
    }
    let tail = trimmed.rsplit("__").next().unwrap_or(trimmed);
    tail.eq_ignore_ascii_case(HTML_RENDER_TOOL_NAME)
        || tail.eq_ignore_ascii_case("cowork_html_render")
}

/// Normalizes a direct or bridged MCP tool name to check whether it is `html_preview`.
pub fn is_html_preview_tool_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.eq_ignore_ascii_case(HTML_PREVIEW_TOOL_NAME) {
        return true;
    }
    let tail = trimmed.rsplit("__").next().unwrap_or(trimmed);
    tail.eq_ignore_ascii_case(HTML_PREVIEW_TOOL_NAME)
        || tail.eq_ignore_ascii_case("cowork_html_preview")
}

/// Extracts and validates an [`HtmlRenderRef`] from a completed `html_render` tool output.
///
/// Handles raw JSON objects (`{ "htmlRender": ... }`), JSON-encoded strings (as returned over
/// MCP / Codex dynamic bridges), and `parts` / `content` wrappers containing text items.
pub fn extract_html_render_ref(tool_name: &str, output: Option<&Value>) -> Option<HtmlRenderRef> {
    if !is_html_render_tool_name(tool_name) {
        return None;
    }
    parse_ref_from_value(output?, 0)
}

fn parse_ref_from_value(val: &Value, depth: u8) -> Option<HtmlRenderRef> {
    if depth > 3 {
        return None;
    }
    match val {
        Value::Object(map) => {
            if let Some(raw_ref) = map.get("htmlRender")
                && let Some(parsed) = validate_ref_value(raw_ref)
            {
                return Some(parsed);
            }
            for key in ["structuredContent", "result", "output"] {
                if let Some(nested) = map.get(key)
                    && let Some(parsed) = parse_ref_from_value(nested, depth + 1)
                {
                    return Some(parsed);
                }
            }
            for key in ["content", "parts"] {
                if let Some(Value::Array(items)) = map.get(key) {
                    for item in items {
                        if let Some(text) = item.get("text").and_then(Value::as_str)
                            && let Some(parsed) = parse_ref_from_json_str(text, depth + 1)
                        {
                            return Some(parsed);
                        }
                    }
                }
            }
            None
        }
        Value::String(s) => parse_ref_from_json_str(s, depth + 1),
        _ => None,
    }
}

fn parse_ref_from_json_str(s: &str, depth: u8) -> Option<HtmlRenderRef> {
    let trimmed = s.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    parse_ref_from_value(&parsed, depth)
}

fn validate_ref_value(val: &Value) -> Option<HtmlRenderRef> {
    let obj = val.as_object()?;
    let attachment_id = obj.get("attachmentId")?.as_str()?;
    if !is_valid_attachment_id(attachment_id) {
        return None;
    }
    let title = obj.get("title")?.as_str()?.trim();
    if title.is_empty() || title.chars().count() > HTML_RENDER_MAX_TITLE_CHARS {
        return None;
    }
    let height_f = obj.get("height")?.as_f64()?;
    if !height_f.is_finite() {
        return None;
    }
    let height = (height_f.round() as i64)
        .clamp(HTML_RENDER_MIN_HEIGHT as i64, HTML_RENDER_MAX_HEIGHT as i64)
        as u32;
    let heights = obj
        .get("heights")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut pairs: Vec<[u32; 2]> = arr
                .iter()
                .take(HTML_RENDER_MAX_HEIGHTS)
                .filter_map(|entry| {
                    let pair = entry.as_array()?;
                    if pair.len() != 2 {
                        return None;
                    }
                    let w = pair[0].as_u64()?;
                    let h = pair[1].as_u64()?;
                    if w == 0 || h == 0 || w > 10_000 || h > HTML_RENDER_MAX_FIT_HEIGHT as u64 {
                        return None;
                    }
                    Some([w as u32, h as u32])
                })
                .collect();
            pairs.sort_by_key(|p| p[0]);
            pairs.dedup_by_key(|p| p[0]);
            pairs
        })
        .filter(|v| !v.is_empty());
    Some(HtmlRenderRef {
        attachment_id: attachment_id.to_owned(),
        title: title.to_owned(),
        height,
        heights,
    })
}

/// Computes the display height for an inline HTML render at `width`.
///
/// Before live `ResizeObserver` reports arrive, picks the taller neighboring breakpoint from
/// server-measured `heights` (falling back to `reference.height`), clamped to `80..=2000`.
/// Once live `content_height` is known, clamps to `80..=20_000`.
pub fn frame_height(reference: &HtmlRenderRef, width: f32, content_height: Option<f32>) -> f32 {
    if let Some(live) = content_height.filter(|h| h.is_finite() && *h > 0.0) {
        return live.ceil().clamp(
            HTML_RENDER_MIN_HEIGHT as f32,
            HTML_RENDER_MAX_FIT_HEIGHT as f32,
        );
    }
    let estimated = if let Some(heights) = reference.heights.as_deref()
        && !heights.is_empty()
        && width.is_finite()
        && width > 0.0
    {
        let w = width.round() as u32;
        if w <= heights[0][0] {
            heights[0][1]
        } else if let Some(last) = heights.last()
            && w >= last[0]
        {
            last[1]
        } else {
            let mut picked = reference.height;
            for pair in heights.windows(2) {
                let [w0, h0] = pair[0];
                let [w1, h1] = pair[1];
                if w >= w0 && w <= w1 {
                    picked = if w == w0 {
                        h0
                    } else if w == w1 {
                        h1
                    } else {
                        h0.max(h1)
                    };
                    break;
                }
            }
            picked
        }
    } else {
        reference.height
    };
    (estimated as f32).clamp(HTML_RENDER_MIN_HEIGHT as f32, HTML_RENDER_MAX_HEIGHT as f32)
}

/// Guards against infinite iframe growth/shrink oscillation. If reported heights reverse direction
/// 4 or more times within 1 second, holds the taller of the last two values for the frame's life.
#[derive(Clone, Debug, Default)]
pub struct HeightFollower {
    previous: Option<f32>,
    direction: i8,
    flips: Vec<f64>,
    held: Option<f32>,
}

impl HeightFollower {
    pub fn record(&mut self, reported: f32, now_secs: f64) -> f32 {
        let clamped = reported.ceil().clamp(
            HTML_RENDER_MIN_HEIGHT as f32,
            HTML_RENDER_MAX_FIT_HEIGHT as f32,
        );
        if let Some(held) = self.held {
            return held;
        }
        if let Some(prev) = self.previous {
            let dir: i8 = if clamped > prev + 0.5 {
                1
            } else if clamped < prev - 0.5 {
                -1
            } else {
                0
            };
            if dir != 0 {
                if self.direction != 0 && dir != self.direction {
                    self.flips.retain(|&t| now_secs - t <= 1.0);
                    self.flips.push(now_secs);
                    if self.flips.len() >= 4 {
                        let lock = prev.max(clamped);
                        self.held = Some(lock);
                        self.previous = Some(lock);
                        return lock;
                    }
                }
                self.direction = dir;
            }
        }
        self.previous = Some(clamped);
        clamped
    }
}

/// Returns `true` if `html` (after optional UTF-8 BOM and whitespace) begins with
/// `<!doctype html` or `<html`.
pub fn starts_with_html_document(html: &str) -> bool {
    let trimmed = html.strip_prefix('\u{feff}').unwrap_or(html).trim_start();
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 14 && bytes[..14].eq_ignore_ascii_case(b"<!doctype html") {
        return bytes
            .get(14)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>');
    }
    if bytes.len() >= 5 && bytes[..5].eq_ignore_ascii_case(b"<html") {
        return bytes
            .get(5)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/');
    }
    false
}

/// Scans `<style>`, inline `style=""` attributes, and `<script>` blocks for viewport-height units
/// (`vh`, `svh`, `lvh`, `dvh`, `vb`, `svb`, `lvb`, `dvb`, `vmax`, `svmax`, `lvmax`, `dvmax`)
/// that cause auto-sizing iframes to grow endlessly.
pub fn find_viewport_height_unit(html: &str) -> Option<String> {
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            i = find_comment_end(bytes, i + 4);
            continue;
        }
        let name_start = i + 1;
        if name_start >= bytes.len() || !bytes[name_start].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let mut name_end = name_start;
        while name_end < bytes.len()
            && (bytes[name_end].is_ascii_alphanumeric() || bytes[name_end] == b'-')
        {
            name_end += 1;
        }
        let tag_name = &bytes[name_start..name_end];
        let tag_end = find_tag_close(bytes, name_end);
        let attrs = &html[name_end..tag_end.min(bytes.len())];
        if let Some(found) = scan_style_attributes(attrs) {
            return Some(found);
        }
        let after_tag = if tag_end < bytes.len() {
            tag_end + 1
        } else {
            bytes.len()
        };
        if tag_name.eq_ignore_ascii_case(b"style") {
            let (body, next) = read_raw_text_element(html, after_tag, b"style");
            if let Some(found) = scan_css_for_vh(body) {
                return Some(found);
            }
            i = next;
        } else if tag_name.eq_ignore_ascii_case(b"script") {
            let (body, next) = read_raw_text_element(html, after_tag, b"script");
            if let Some(found) = scan_script_for_vh(body) {
                return Some(found);
            }
            i = next;
        } else {
            i = after_tag;
        }
    }
    None
}

fn find_comment_end(bytes: &[u8], mut i: usize) -> usize {
    if bytes.get(i) == Some(&b'>') {
        return i + 1;
    }
    if bytes[i..].starts_with(b"->") {
        return i + 2;
    }
    while i + 2 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'-' {
            if bytes[i + 2] == b'>' {
                return i + 3;
            }
            if bytes.get(i + 2) == Some(&b'!') && bytes.get(i + 3) == Some(&b'>') {
                return i + 4;
            }
        }
        i += 1;
    }
    bytes.len()
}

fn find_tag_close(bytes: &[u8], mut i: usize) -> usize {
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return i;
                }
            }
        }
        i += 1;
    }
    bytes.len()
}

fn read_raw_text_element<'a>(html: &'a str, start: usize, tag: &[u8]) -> (&'a str, usize) {
    let bytes = html.as_bytes();
    let mut i = start;
    while i + 2 + tag.len() < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tag.len()].eq_ignore_ascii_case(tag)
        {
            let mut j = i + 2 + tag.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) == Some(&b'>') {
                return (&html[start..i], j + 1);
            }
        }
        i += 1;
    }
    (&html[start..], bytes.len())
}

fn scan_style_attributes(attrs: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = &bytes[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val = if let Some(&q @ (b'"' | b'\'')) = bytes.get(i) {
            i += 1;
            let vs = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let slice = &attrs[vs..i];
            if i < bytes.len() {
                i += 1;
            }
            slice
        } else {
            let vs = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            &attrs[vs..i]
        };
        if name.eq_ignore_ascii_case(b"style") {
            let decoded = decode_basic_entities(val);
            if let Some(found) = scan_css_for_vh(&decoded) {
                return Some(found);
            }
        }
    }
    None
}

fn decode_basic_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel) = s[i + 1..].find(';')
            && rel <= 10
        {
            let entity = &s[i + 1..i + 1 + rel];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                i += rel + 2;
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Consumes the body of a CSS backslash escape starting immediately after `\`, optionally pushing
/// the decoded character to `out`, and returns the byte index after the escape.
fn consume_css_escape(css: &str, mut i: usize, out: Option<&mut String>) -> usize {
    let bytes = css.as_bytes();
    if i >= bytes.len() {
        return bytes.len();
    }
    if bytes[i].is_ascii_hexdigit() {
        let hex_start = i;
        let hex_end = (i + 6).min(bytes.len());
        while i < hex_end && bytes[i].is_ascii_hexdigit() {
            i += 1;
        }
        let code = u32::from_str_radix(&css[hex_start..i], 16).unwrap_or(0);
        if bytes[i..].starts_with(b"\r\n") {
            i += 2;
        } else if matches!(bytes.get(i), Some(b' ' | b'\t' | b'\n' | b'\r' | b'\x0C')) {
            i += 1;
        }
        if let Some(buf) = out {
            let ch = char::from_u32(code)
                .filter(|&c| c != '\0')
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            buf.push(ch);
        }
        return i;
    }
    if bytes[i..].starts_with(b"\r\n") {
        return i + 2;
    }
    if matches!(bytes[i], b'\n' | b'\r' | b'\x0C') {
        return i + 1;
    }
    let ch = css[i..].chars().next().unwrap();
    if let Some(buf) = out {
        buf.push(ch);
    }
    i + ch.len_utf8()
}

/// Decodes CSS backslash escapes (`\<1-6 hex digits>` with optional single trailing whitespace,
/// escaped newlines, and `\<char>`) into UTF-8 characters.
fn decode_css_escapes(css: &str) -> String {
    if !css.contains('\\') {
        return css.to_owned();
    }
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = consume_css_escape(css, i + 1, Some(&mut out));
            continue;
        }
        let ch = css[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scan_css_segment_for_vh(seg: &str) -> Option<String> {
    let decoded;
    let text = if seg.contains('\\') {
        decoded = decode_css_escapes(seg);
        decoded.as_str()
    } else {
        seg
    };
    for i in 0..text.len() {
        if let Some((found, _)) = match_vh_dimension(text, i, false) {
            return Some(found);
        }
    }
    None
}

fn scan_css_for_vh(css: &str) -> Option<String> {
    let bytes = css.as_bytes();
    let mut i = 0;
    let mut seg_start = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"/*") {
            if let Some(found) = scan_css_segment_for_vh(&css[seg_start..i]) {
                return Some(found);
            }
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            seg_start = i;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            if let Some(found) = scan_css_segment_for_vh(&css[seg_start..i]) {
                return Some(found);
            }
            i = skip_quoted(bytes, i).0;
            seg_start = i;
            continue;
        }
        if bytes[i] == b'\\' {
            i = consume_css_escape(css, i + 1, None);
            continue;
        }
        if i + 4 <= bytes.len()
            && bytes[i..i + 4].eq_ignore_ascii_case(b"url(")
            && (i == 0 || !is_ident_char(bytes[i - 1]))
        {
            if let Some(found) = scan_css_segment_for_vh(&css[seg_start..i]) {
                return Some(found);
            }
            i = skip_url_call(bytes, i + 4);
            seg_start = i;
            continue;
        }
        i += 1;
    }
    scan_css_segment_for_vh(&css[seg_start..])
}

fn scan_script_for_vh(js: &str) -> Option<String> {
    let bytes = js.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' || bytes[i] == b'`' {
            let (end, closed) = skip_quoted(bytes, i);
            let inner_end = if closed { end - 1 } else { end };
            let inner = &js[i + 1..inner_end];
            if let Some(found) = scan_string_literal_for_vh(inner) {
                return Some(found);
            }
            i = end;
            continue;
        }
        i += 1;
    }
    None
}

fn scan_string_literal_for_vh(s: &str) -> Option<String> {
    if s.contains("data:") || s.contains("://") {
        // Avoid tripping on base64 payloads or opaque URL tokens.
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if i + 4 <= bytes.len()
            && bytes[i..i + 4].eq_ignore_ascii_case(b"url(")
            && (i == 0 || !is_ident_char(bytes[i - 1]))
        {
            i = skip_url_call(bytes, i + 4);
            continue;
        }
        if let Some((found, _)) = match_vh_dimension(s, i, true) {
            return Some(found);
        }
        i += 1;
    }
    None
}

fn skip_quoted(bytes: &[u8], start: usize) -> (usize, bool) {
    let q = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == q {
            return (i + 1, true);
        }
        i += 1;
    }
    (bytes.len(), false)
}

fn skip_url_call(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            i = skip_quoted(bytes, i).0;
            continue;
        }
        if bytes[i] == b')' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_vh_dimension(s: &str, start: usize, in_js_string: bool) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let b = *bytes.get(start)?;
    if !(b.is_ascii_digit() || (b == b'.' && bytes.get(start + 1).is_some_and(u8::is_ascii_digit)))
    {
        return None;
    }
    if start > 0 {
        let prev = bytes[start - 1];
        if is_ident_char(prev) || prev == b'#' {
            return None;
        }
        if in_js_string && matches!(prev, b'/' | b'?' | b'&' | b'=' | b'+') {
            return None;
        }
    }
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    let rest = &bytes[i..];
    const UNITS: &[&[u8]] = &[
        b"svmax", b"lvmax", b"dvmax", b"vmax", b"svh", b"lvh", b"dvh", b"svb", b"lvb", b"dvb",
        b"vh", b"vb",
    ];
    for unit in UNITS {
        if rest.len() >= unit.len() && rest[..unit.len()].eq_ignore_ascii_case(unit) {
            let end = i + unit.len();
            if bytes
                .get(end)
                .is_none_or(|&next| !is_ident_char(next) && next != b'-')
            {
                return Some((s[start..end].to_owned(), end));
            }
        }
    }
    None
}

/// Injects charset/viewport meta tags, default theme stylesheet, base stylesheet, and bridge
/// bootstrap into an HTML document without corrupting comments or raw-text tags.
pub fn inject_bootstrap(html: &str) -> String {
    let scan = blank_non_markup(html);
    let markup = bootstrap_markup(&scan);
    if let Some(at) = find_open_tag_end(&scan, b"head") {
        let mut out = String::with_capacity(html.len() + markup.len());
        out.push_str(&html[..at]);
        out.push_str(&markup);
        out.push_str(&html[at..]);
        return out;
    }
    if let Some(at) = find_open_tag_end(&scan, b"html") {
        let mut out = String::with_capacity(html.len() + markup.len() + 13);
        out.push_str(&html[..at]);
        out.push_str("<head>");
        out.push_str(&markup);
        out.push_str("</head>");
        out.push_str(&html[at..]);
        return out;
    }
    if let Some(at) = find_leading_doctype_end(html) {
        let mut out = String::with_capacity(html.len() + markup.len() + 13);
        out.push_str(&html[..at]);
        out.push_str("<head>");
        out.push_str(&markup);
        out.push_str("</head>");
        out.push_str(&html[at..]);
        return out;
    }
    format!("<!doctype html><head>{markup}</head>{html}")
}

fn bootstrap_markup(scan: &str) -> String {
    let head_slice = &scan[..scan.floor_char_boundary(scan.len().min(4096))];
    let mut out = String::with_capacity(
        DEFAULT_THEME_CSS.len()
            + HTML_RENDER_BASE_CSS.len()
            + BOOTSTRAP_JS.len()
            + HTML_RENDER_ESCAPE_JS.len()
            + 256,
    );
    if !has_meta_charset(head_slice) {
        out.push_str("<meta charset=\"utf-8\">");
    }
    if !has_meta_viewport(scan) {
        out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">");
    }
    out.push_str("<style id=\"cowork-theme\">");
    out.push_str(DEFAULT_THEME_CSS);
    out.push_str("</style><style>");
    out.push_str(HTML_RENDER_BASE_CSS);
    out.push_str("</style><script>");
    out.push_str(BOOTSTRAP_JS);
    out.push_str(HTML_RENDER_ESCAPE_JS);
    out.push_str("</script>");
    out
}

fn has_meta_charset(scan: &str) -> bool {
    let bytes = scan.as_bytes();
    let mut i = 0;
    while i + 6 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 5].eq_ignore_ascii_case(b"meta")
            && bytes[i + 5].is_ascii_whitespace()
        {
            let end = find_tag_close(bytes, i + 5);
            if scan[i + 5..end.min(bytes.len())]
                .to_ascii_lowercase()
                .contains("charset")
            {
                return true;
            }
            i = end.saturating_add(1);
            continue;
        }
        i += 1;
    }
    false
}

fn has_meta_viewport(scan: &str) -> bool {
    let bytes = scan.as_bytes();
    let mut i = 0;
    while i + 6 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 5].eq_ignore_ascii_case(b"meta")
            && bytes[i + 5].is_ascii_whitespace()
        {
            let end = find_tag_close(bytes, i + 5);
            let attrs = &scan[i + 5..end.min(bytes.len())].to_ascii_lowercase();
            if attrs.contains("name=\"viewport\"")
                || attrs.contains("name='viewport'")
                || attrs.contains("name=viewport")
            {
                return true;
            }
            i = end.saturating_add(1);
            continue;
        }
        i += 1;
    }
    false
}

fn find_open_tag_end(scan: &str, tag: &[u8]) -> Option<usize> {
    let bytes = scan.as_bytes();
    let mut i = 0;
    while i + 1 + tag.len() < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 1 + tag.len()].eq_ignore_ascii_case(tag)
            && bytes
                .get(i + 1 + tag.len())
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
        {
            let end = find_tag_close(bytes, i + 1 + tag.len());
            if end < bytes.len() {
                return Some(end + 1);
            }
        }
        i += 1;
    }
    None
}

fn find_leading_doctype_end(html: &str) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = 0;
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        i = 3;
    }
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i + 9 <= bytes.len() && bytes[i..i + 9].eq_ignore_ascii_case(b"<!doctype") {
        let end = find_tag_close(bytes, i + 9);
        if end < bytes.len() {
            return Some(end + 1);
        }
    }
    None
}

/// Blanks HTML comments and raw-text elements with spaces while preserving exact byte offsets.
fn blank_non_markup(html: &str) -> String {
    const RAW_TAGS: &[&[u8]] = &[
        b"script",
        b"style",
        b"textarea",
        b"title",
        b"xmp",
        b"iframe",
        b"noembed",
        b"noframes",
        b"noscript",
    ];
    let bytes = html.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            let end = find_comment_end(bytes, i + 4);
            out[i..end].fill(b' ');
            i = end;
            continue;
        }
        if i + 10 <= bytes.len()
            && bytes[i + 1..i + 10].eq_ignore_ascii_case(b"plaintext")
            && bytes
                .get(i + 10)
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>')
        {
            out[i..].fill(b' ');
            break;
        }
        let mut matched = false;
        for tag in RAW_TAGS {
            if i + 1 + tag.len() <= bytes.len()
                && bytes[i + 1..i + 1 + tag.len()].eq_ignore_ascii_case(tag)
                && bytes
                    .get(i + 1 + tag.len())
                    .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
            {
                let tag_end = find_tag_close(bytes, i + 1 + tag.len());
                let after = (tag_end + 1).min(bytes.len());
                let (_, next) = read_raw_text_element(html, after, tag);
                out[i..next].fill(b' ');
                i = next;
                matched = true;
                break;
            }
        }
        if !matched {
            i += 1;
        }
    }
    // SAFETY: We only replaced whole ASCII-delimited comment/raw-text spans with ASCII spaces
    // (0x20), never splitting a multi-byte UTF-8 sequence.
    String::from_utf8(out).expect("blanking preserves UTF-8 boundaries")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_attachment_ids() {
        assert!(is_valid_attachment_id(
            "hr-0123456789abcdef0123456789abcdef-html"
        ));
        assert!(!is_valid_attachment_id("../escape-html"));
        assert!(!is_valid_attachment_id("short-html"));
        assert!(!is_valid_attachment_id(
            "hr-0123456789abcdef0123456789abcdef.png"
        ));
        assert!(!is_valid_attachment_id(
            "hr-0123456789abcdef0123456789abcdef-html/x"
        ));
    }

    #[test]
    fn extracts_ref_from_direct_string_and_mcp_parts() {
        let id = "hr-0123456789abcdef0123456789abcdef-html";
        let payload = json!({
            "htmlRender": {
                "attachmentId": id,
                "title": "Revenue",
                "height": 420,
                "heights": [[728, 420], [360, 610]]
            },
            "message": "Shown"
        });
        let r1 = extract_html_render_ref("html_render", Some(&payload)).unwrap();
        assert_eq!(r1.attachment_id, id);
        assert_eq!(r1.heights, Some(vec![[360, 610], [728, 420]]));

        let r2 = extract_html_render_ref(
            "mcp__cowork__html_render",
            Some(&Value::String(payload.to_string())),
        )
        .unwrap();
        assert_eq!(r2, r1);

        let wrapped = json!({ "content": [{ "type": "text", "text": payload.to_string() }] });
        let r3 = extract_html_render_ref("cowork__html_render", Some(&wrapped)).unwrap();
        assert_eq!(r3, r1);

        assert!(extract_html_render_ref("other_tool", Some(&payload)).is_none());
    }

    #[test]
    fn height_follower_locks_on_oscillation() {
        let mut f = HeightFollower::default();
        assert_eq!(f.record(300.0, 0.0), 300.0);
        assert_eq!(f.record(400.0, 0.1), 400.0);
        assert_eq!(f.record(300.0, 0.2), 300.0); // flip 1
        assert_eq!(f.record(400.0, 0.3), 400.0); // flip 2
        assert_eq!(f.record(300.0, 0.4), 300.0); // flip 3
        assert_eq!(f.record(400.0, 0.5), 400.0); // flip 4 -> locks to 400
        assert_eq!(f.record(250.0, 2.0), 400.0);
    }

    #[test]
    fn rejects_viewport_height_units_but_ignores_comments_and_urls() {
        assert_eq!(
            find_viewport_height_unit("<style>body { min-height: 100vh; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit("<div style=\"height: 50dvh\"></div>").as_deref(),
            Some("50dvh")
        );
        assert_eq!(
            find_viewport_height_unit("<div style=\"height: 50&#x76;h\"></div>").as_deref(),
            Some("50vh")
        );
        assert_eq!(
            find_viewport_height_unit("<script>el.style.height = '80svh';</script>").as_deref(),
            Some("80svh")
        );
        assert_eq!(
            find_viewport_height_unit("<!-- 100vh --><p>100vh text</p>"),
            None
        );
        assert_eq!(
            find_viewport_height_unit(
                "<style>/* 100vh */ .a { content: '100vh'; background: url(https://x/100vh.png); height: 320px; }</style>"
            ),
            None
        );
        assert_eq!(
            find_viewport_height_unit(
                "<script>// 100vh\nconst u = 'https://cdn.example/100vh.js';</script>"
            ),
            None
        );
    }

    #[test]
    fn injects_bootstrap_inside_real_head_not_comment() {
        let html = "<!doctype html><!-- <head> --><html><head><title>Hi</title></head><body>ok</body></html>";
        let out = inject_bootstrap(html);
        let comment_pos = out.find("<!-- <head> -->").unwrap();
        let real_head = out.find("<html><head>").unwrap();
        let theme_pos = out.find("id=\"cowork-theme\"").unwrap();
        assert!(theme_pos > real_head && real_head > comment_pos);
        assert!(out.contains("meta charset=\"utf-8\""));
        assert!(out.contains("name=\"viewport\""));
        assert!(!BOOTSTRAP_JS.contains("</script>"));
    }

    #[test]
    fn frame_height_picks_taller_neighbor_and_clamps() {
        let r = HtmlRenderRef {
            attachment_id: "hr-0123456789abcdef0123456789abcdef-html".into(),
            title: "T".into(),
            height: 300,
            heights: Some(vec![[360, 600], [728, 350], [1000, 300]]),
        };
        assert_eq!(frame_height(&r, 728.0, None), 350.0);
        assert_eq!(frame_height(&r, 500.0, None), 600.0);
        assert_eq!(frame_height(&r, 200.0, None), 600.0);
        assert_eq!(frame_height(&r, 500.0, Some(2500.0)), 2500.0);
        assert_eq!(frame_height(&r, 500.0, Some(10.0)), 80.0);
    }

    #[test]
    fn starts_with_html_document_checks_doctype_or_html() {
        assert!(starts_with_html_document("<!DOCTYPE html><html></html>"));
        assert!(starts_with_html_document("  <html lang=\"en\"></html>"));
        assert!(!starts_with_html_document("<div>fragment</div>"));
    }

    #[test]
    fn handles_multibyte_utf8_at_charset_boundary_and_unclosed_quotes() {
        let prefix = "<html><p data-x=\"";
        let pad = "a".repeat(4095 - prefix.len());
        let html = format!("{prefix}{pad}é\"></p></html>");
        assert!(!html.is_char_boundary(4096));
        let out = inject_bootstrap(&html);
        assert!(out.contains("meta charset=\"utf-8\""));

        assert_eq!(
            find_viewport_height_unit("<script>const s = \"café</script>"),
            None
        );
        assert_eq!(
            find_viewport_height_unit("<script>const s = \"100vh café</script>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit("<script>const s = \"café\\\"</script>"),
            None
        );
        assert_eq!(
            find_viewport_height_unit("<script>const s = \"\\</script>"),
            None
        );
    }

    #[test]
    fn rejects_css_escaped_viewport_height_units_and_handles_utf8() {
        assert_eq!(
            find_viewport_height_unit(r"<style>body { height: 100\76 h; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit(r#"<div style="min-height: 100\76 h"></div>"#).as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit(r#"<div style="min-height: 100&#x5c;76 h"></div>"#)
                .as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit("<style>body { height: 100\\76\r\nh; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit(r"<style>body { height: 100\000076h; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit(r"<style>body { height: 100\vh; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit("<style>.\\\"x { height: 100\\76 h; }</style>").as_deref(),
            Some("100vh")
        );
        assert_eq!(
            find_viewport_height_unit(
                "<style>/* 100\\76 h */ .café { content: \"100\\76 h\"; background: url(data:image/svg+xml,100\\76 h); }</style>"
            ),
            None
        );
        assert_eq!(
            find_viewport_height_unit(
                r"<style>body { height: 100\0 h; width: 100\d800 h; max-width: 100\110000 h; }</style>"
            ),
            None
        );
        assert_eq!(
            find_viewport_height_unit("<style>body { height: 100/*x*/vh; }</style>"),
            None
        );
        assert_eq!(
            find_viewport_height_unit("<style>.café\\é { content: \"\\é\"; } \\</style>"),
            None
        );
        assert_eq!(
            decode_css_escapes(r"\0 \d800 \110000 "),
            "\u{FFFD}\u{FFFD}\u{FFFD}"
        );
        assert_eq!(decode_css_escapes("a\\\nb\\\r\nc"), "abc");
        assert_eq!(decode_css_escapes(r"100\76  h"), "100v h");
        assert_eq!(decode_css_escapes("café\\é\\"), "caféé");
    }

    #[test]
    fn default_theme_defines_surface_and_surface_foreground_for_all_semantic_tokens() {
        for role in ["accent", "destructive", "warning", "success", "info"] {
            for suffix in ["", "-foreground", "-surface", "-surface-foreground"] {
                let needle = format!("--{role}{suffix}:");
                assert_eq!(
                    DEFAULT_THEME_CSS.matches(&needle).count(),
                    2,
                    "expected dark and light definitions for {needle}"
                );
            }
        }
        assert!(HTML_RENDER_THEME_GUIDE.contains("-surface-foreground"));
        assert!(HTML_RENDER_THEME_GUIDE.contains("never pair -foreground with a tinted -surface"));
    }
}
