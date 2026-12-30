// Writes src/icon_paths.blood from the Lucide icons in ../../node_modules.
// Run `bun blood/desktop_kit/make-icons.mjs` after changing the list below.
// Lucide is ISC licensed. Rust draws the same family through Rune.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const NAMES =
  `activity align-center align-justify align-left align-right archive archive-restore arrow-down arrow-left
arrow-right arrow-up arrow-up-down asterisk badge-check baseline bell blocks bold book-open bot braces brain bug
cable calculator calendar chart-area chart-bar chart-column chart-line chart-pie chart-scatter check chevron-down
chevron-left chevron-right chevron-up chevrons-up-down circle circle-alert circle-check circle-dot circle-help
circle-dashed circle-plus circle-stop circle-x clipboard-paste clock cloud code columns-2 combine command compass contrast copy
corner-down-left cpu database decimals-arrow-left decimals-arrow-right diamond download ellipsis
ellipsis-vertical eraser external-link eye eye-off file file-archive file-audio file-code file-image file-json
file-pen file-plus file-search file-spreadsheet file-text file-video flag flask-conical folder folder-input folder-open
folder-plus folder-tree funnel gauge git-fork globe grid-2x2 grid-3x3 grip-vertical hard-drive hash heading
highlighter history image import inbox indent-decrease indent-increase info italic key keyboard layers
layout-grid layout-template lightbulb link list list-checks list-filter list-ordered list-todo loader-circle lock
log-out mail maximize-2 megaphone merge message-square message-square-plus mic minimize-2 minus monitor moon
mouse-pointer-2 network notebook-pen package paint-bucket paintbrush palette panel-left panel-right paperclip
pause pencil percent pilcrow pin pin-off pipette play plug plus power presentation puzzle qr-code quote redo-2
refresh-ccw rotate-ccw rotate-cw rows-2 ruler save scan-search scissors scroll-text search send server settings shapes shield-alert
share-2 sheet shield shield-check sigma sliders-horizontal smartphone sparkles split square square-check
square-pen square-terminal star sticky-note strikethrough subscript sun superscript table table-2
table-properties tag target terminal text-wrap timer trash-2 triangle-alert type underline undo-2 unlink unlock
upload user user-round user-round-cog users-round wand-sparkles wifi workflow wrench x zap zoom-in zoom-out`.split(
    /\s+/,
  );

/** Icons of the spreadsheet editor that Lucide doesn't have, as Rust draws them. */
const FRAME = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z";
const SHEET = {
  "sheet-labels": ["M6 21v-9", "M12 21v-6", "M18 21V11", "M4 7h4", "M10 10h4", "M16 6h4"],
  "sheet-look": [
    "M4 21v-7",
    "M4 10V3",
    "M12 21v-9",
    "M12 8V3",
    "M20 21v-5",
    "M20 12V3",
    "M1 14h6",
    "M9 8h6",
    "M17 16h6",
  ],
  "sheet-macro": [FRAME, "m9 8 6 4-6 4Z"],
  "sheet-merge": [FRAME, "M3 9h18", "M3 15h18", "M12 3v6", "M12 15v6"],
  "sheet-pivot": [FRAME, "M3 9h18", "M9 3v18", "m14 15 3-3v6"],
  "sheet-several": ["m3 17 2 2 4-4", "m3 7 2 2 4-4", "M13 6h8", "M13 12h8", "M13 18h8"],
};

/** Outlines that the presentation editor draws itself. */
const SLIDES = {
  "slides-align-center": "M4 6h16M7 12h10M6 18h12",
  "slides-align-left": "M4 6h16M4 12h10M4 18h13",
  "slides-align-right": "M4 6h16M10 12h10M7 18h13",
  "slides-down": "M12 5v14M6 13l6 6 6-6",
  "slides-fill": "m11 3-8 8 7 7 8-8-7-7M5 11h12M20 15s-2 2.5-2 4a2 2 0 0 0 4 0c0-1.5-2-4-2-4z",
  "slides-layers": "m12 3 9 5-9 5-9-5 9-5M3 13l9 5 9-5",
  "slides-motion":
    "m14 4 2.2 5.3L21.5 11.5l-5.3 2.2L14 19l-2.2-5.3-5.3-2.2 5.3-2.2L14 4M3 5h3M2 17h4",
  "slides-outline":
    "M8 4H6a2 2 0 0 0-2 2v2M16 4h2a2 2 0 0 1 2 2v2M8 20H6a2 2 0 0 1-2-2v-2M16 20h2a2 2 0 0 0 2-2v-2M11 4h2M11 20h2M4 11v2M20 11v2",
  "slides-play": "M7 4.5v15l12-7.5z",
  "slides-stop":
    "M7.5 6h9A1.5 1.5 0 0 1 18 7.5v9a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 6 16.5v-9A1.5 1.5 0 0 1 7.5 6z",
  "slides-text-color": "m7 15 5-12 5 12M9 11h6M5 20h14",
  "slides-up": "M12 19V5M6 11l6-6 6 6",
};

const here = dirname(fileURLToPath(import.meta.url));
const lucide = join(here, "../../node_modules/lucide-react");
const version = JSON.parse(readFileSync(join(lucide, "package.json"), "utf8")).version;

/** Quadratic segments as [x0, y0, cx, cy, x1, y1]. A straight line repeats its start as the control point. */
function outline(d) {
  const tokens = d.match(/[a-zA-Z]|-?(?:\d*\.\d+|\d+)(?:e-?\d+)?/g);
  const out = [];
  let i = 0;
  let cmd = "";
  let [x, y, sx, sy, px, py] = [0, 0, 0, 0, 0, 0];
  let before = "";
  const line = (a, b) => {
    if (a !== x || b !== y) out.push([x, y, x, y, a, b]);
    [x, y] = [a, b];
  };
  const quadratic = (ax, ay, ex, ey) => {
    out.push([x, y, ax, ay, ex, ey]);
    [px, py] = [ax, ay];
    [x, y] = [ex, ey];
  };
  const cubic = (ax, ay, bx, by, ex, ey) => {
    const at = (t) => {
      const u = 1 - t;
      const mix = (a, b, c, e) =>
        u * u * u * a + 3 * u * u * t * b + 3 * u * t * t * c + t * t * t * e;
      const slope = (a, b, c, e) => 3 * u * u * (b - a) + 6 * u * t * (c - b) + 3 * t * t * (e - c);
      return [mix(x, ax, bx, ex), mix(y, ay, by, ey), slope(x, ax, bx, ex), slope(y, ay, by, ey)];
    };
    const steps = 3;
    for (let n = 0; n < steps; n++) {
      const [p, q, r, s] = at(n / steps);
      const [v, w] = at((n + 1) / steps);
      const third = 1 / steps / 2;
      out.push([p, q, p + r * third, q + s * third, v, w]);
    }
    [px, py] = [bx, by];
    [x, y] = [ex, ey];
  };
  // The endpoint form of an SVG arc, from the specification's appendix.
  const arc = (r1, r2, turn, large, sweep, ex, ey) => {
    if (ex === x && ey === y) return;
    const phi = (turn * Math.PI) / 180;
    const [c, s] = [Math.cos(phi), Math.sin(phi)];
    const [hx, hy] = [(x - ex) / 2, (y - ey) / 2];
    const [ux, uy] = [c * hx + s * hy, -s * hx + c * hy];
    let [rx, ry] = [Math.abs(r1), Math.abs(r2)];
    const grow = (ux * ux) / (rx * rx) + (uy * uy) / (ry * ry);
    if (grow > 1) [rx, ry] = [rx * Math.sqrt(grow), ry * Math.sqrt(grow)];
    const over = rx * rx * ry * ry - rx * rx * uy * uy - ry * ry * ux * ux;
    const k =
      (large === sweep ? -1 : 1) *
      Math.sqrt(Math.max(0, over / (rx * rx * uy * uy + ry * ry * ux * ux)));
    const [ox, oy] = [(k * rx * uy) / ry, (-k * ry * ux) / rx];
    const [mx, my] = [c * ox - s * oy + (x + ex) / 2, s * ox + c * oy + (y + ey) / 2];
    const a0 = Math.atan2((uy - oy) / ry, (ux - ox) / rx);
    let da = Math.atan2((-uy - oy) / ry, (-ux - ox) / rx) - a0;
    if (sweep && da < 0) da += 2 * Math.PI;
    if (!sweep && da > 0) da -= 2 * Math.PI;
    const n = Math.max(1, Math.ceil(Math.abs(da) / (Math.PI / 4) - 1e-6));
    const on = (a, k) => {
      const [p, q] = [rx * Math.cos(a) * k, ry * Math.sin(a) * k];
      return [c * p - s * q + mx, s * p + c * q + my];
    };
    for (let j = 0; j < n; j++) {
      const a = a0 + (da * j) / n;
      const b = a0 + (da * (j + 1)) / n;
      out.push([...on(a, 1), ...on((a + b) / 2, 1 / Math.cos((b - a) / 2)), ...on(b, 1)]);
    }
    [x, y] = [ex, ey];
  };
  while (i < tokens.length) {
    if (/[a-zA-Z]/.test(tokens[i])) cmd = tokens[i++];
    const rel = cmd === cmd.toLowerCase();
    const num = () => {
      const v = Number(tokens[i++]);
      if (!Number.isFinite(v)) throw new Error(`Bad number in ${d}`);
      return v;
    };
    const X = () => num() + (rel ? x : 0);
    const Y = () => num() + (rel ? y : 0);
    // Flags may be written without a separator ("0 01-2").
    const flag = () => {
      const t = tokens[i];
      if (t.length > 1 && (t[0] === "0" || t[0] === "1")) {
        tokens[i] = t.slice(1);
        return t[0] === "1";
      }
      i++;
      return t === "1";
    };
    const now = cmd.toLowerCase();
    if (now === "m") {
      [x, y] = [X(), Y()];
      [sx, sy] = [x, y];
      cmd = rel ? "l" : "L";
    } else if (now === "l") line(X(), Y());
    else if (now === "h") line(X(), y);
    else if (now === "v") line(x, Y());
    else if (now === "z") line(sx, sy);
    else if (now === "c") cubic(X(), Y(), X(), Y(), X(), Y());
    else if (now === "s") {
      const smooth = before === "c" || before === "s";
      cubic(smooth ? 2 * x - px : x, smooth ? 2 * y - py : y, X(), Y(), X(), Y());
    } else if (now === "q") quadratic(X(), Y(), X(), Y());
    else if (now === "t") {
      const smooth = before === "q" || before === "t";
      quadratic(smooth ? 2 * x - px : x, smooth ? 2 * y - py : y, X(), Y());
    } else if (now === "a") arc(num(), num(), num(), flag(), flag(), X(), Y());
    else throw new Error(`Unsupported path command ${cmd} in ${d}`);
    before = now;
  }
  return out;
}

const circle = (cx, cy, rx, ry) =>
  `M${cx - rx} ${cy}A${rx} ${ry} 0 0 1 ${cx + rx} ${cy}A${rx} ${ry} 0 0 1 ${cx - rx} ${cy}`;

function shape([tag, a]) {
  const n = (k, other = 0) => Number(a[k] ?? other);
  if (tag === "path") return outline(a.d);
  if (tag === "line") return [[n("x1"), n("y1"), n("x1"), n("y1"), n("x2"), n("y2")]];
  if (tag === "circle") return outline(circle(n("cx"), n("cy"), n("r"), n("r")));
  if (tag === "ellipse") return outline(circle(n("cx"), n("cy"), n("rx"), n("ry")));
  if (tag === "polyline" || tag === "polygon")
    return outline(`M${a.points}${tag === "polygon" ? "z" : ""}`);
  if (tag === "rect") {
    const [x, y, w, h] = [n("x"), n("y"), n("width"), n("height")];
    const r = n("rx", n("ry"));
    if (!r) return outline(`M${x} ${y}h${w}v${h}h${-w}z`);
    const turn = (dx, dy) => `a${r} ${r} 0 0 1 ${dx} ${dy}`;
    return outline(
      `M${x + r} ${y}h${w - 2 * r}${turn(r, r)}v${h - 2 * r}${turn(-r, r)}h${2 * r - w}${turn(-r, -r)}v${2 * r - h}${turn(r, -r)}z`,
    );
  }
  throw new Error(`Unsupported element ${tag}`);
}

/** The Rust desktop's own drawings for its sidebar, title bar and file types, as SVG bodies on a 16-unit grid. */
const page = `<path d="M9.5 2H4.25C3.56 2 3 2.56 3 3.25V12.75C3 13.44 3.56 14 4.25 14H11.75C12.44 14 13 13.44 13 12.75V5.5L9.5 2Z"/><path d="M9.5 2V5.5H13"/>`;
const folder = `<path d="M2 4.5C2 3.67 2.67 3 3.5 3H6.4L7.7 4.5H12.5C13.33 4.5 14 5.17 14 6V11.5C14 12.33 13.33 13 12.5 13H3.5C2.67 13 2 12.33 2 11.5V4.5Z"/>`;
const OWN = {
  "side-search": `<circle cx="7" cy="7" r="4.25"/><path d="M10.2 10.2L13.5 13.5"/>`,
  "side-folder": folder,
  "side-folder-plus": `${folder}<path d="M8 7.25V10.75M6.25 9H9.75"/>`,
  "side-folder-open": `<path d="M1.5 13.5V3.5H6L7.5 5H13.5V7.5"/><path d="M1.5 13.5L3.5 7.5H15L13 13.5H1.5Z"/>`,
  "side-chat": `<path d="M3 4.2C3 3.54 3.54 3 4.2 3H11.8C12.46 3 13 3.54 13 4.2V9.8C13 10.46 12.46 11 11.8 11H6.2L3.5 13.2V11H4.2C3.54 11 3 10.46 3 9.8V4.2Z"/>`,
  "side-settings": `<circle cx="8" cy="8" r="2.2"/><path d="M8 2.2V3.6M8 12.4V13.8M2.2 8H3.6M12.4 8H13.8M3.9 3.9L4.9 4.9M11.1 11.1L12.1 12.1M12.1 3.9L11.1 4.9M4.9 11.1L3.9 12.1"/>`,
  "side-plugins": `<path d="M6 2.5V5.5M10 2.5V5.5M4.5 5.5H11.5V8.2C11.5 10.1 9.9 11.5 8 11.5C6.1 11.5 4.5 10.1 4.5 8.2V5.5ZM8 11.5V13.75"/>`,
  "side-back": `<path d="M9.75 4L5.75 8L9.75 12"/>`,
  "side-forward": `<path d="M6.25 4L10.25 8L6.25 12"/>`,
  "side-refresh": `<path d="M12.8 6.4A5 5 0 1 0 12.3 10.7M12.8 3.2V6.4H9.6"/>`,
  "side-alert": `<path d="M8 2.6L13.7 12.8H2.3L8 2.6Z"/><path d="M8 6.3V9.1M8 11.1H8.01"/>`,
  "side-sparkles": `<path d="M8 2.2L9.2 6L13 7.2L9.2 8.4L8 12.2L6.8 8.4L3 7.2L6.8 6L8 2.2ZM12.5 11L13 12.4L14.4 12.9L13 13.4L12.5 14.8L12 13.4L10.6 12.9L12 12.4L12.5 11Z"/>`,
  "side-popout": `<rect x="2.5" y="4.5" width="9" height="9" rx="1.6"/><path d="M7.5 8.5L13.2 2.8M10 2.5H13.5V6"/>`,
  "side-left": `<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M6 3.5V12.5"/>`,
  "side-right": `<rect x="2" y="3" width="12" height="10" rx="2"/><path d="M10 3.5V12.5"/>`,
  "type-file": page,
  "type-text": `<path d="M4 2.5H9.5L12.5 5.5V13.5H4V2.5Z"/><path d="M9.5 2.5V5.5H12.5M6 8.2H10.5M6 10.6H9.2"/>`,
  "type-image": `<rect x="2.25" y="2.75" width="11.5" height="10.5" rx="1.8"/><circle cx="5.75" cy="6.1" r="1.05"/><path d="M2.6 11.4L5.9 8.2L8.4 10.6L10.3 8.9L13.4 11.8"/>`,
  "type-drawing": `<path d="M4.2 11.8C4.2 7.2 7.2 4.2 11.8 4.2"/><rect x="2.5" y="10.5" width="2.8" height="2.8" rx="0.6"/><rect x="10.7" y="2.7" width="2.8" height="2.8" rx="0.6"/><circle cx="4.2" cy="4.2" r="1.1"/><path d="M11.6 10.1L13.2 13.2L10.1 11.6L11.6 10.1Z"/>`,
  "type-pdf": `${page}<path d="M5.6 10.4V8.4H6.5C6.95 8.4 7.2 8.65 7.2 9.05C7.2 9.45 6.95 9.7 6.5 9.7H5.6M8.3 10.4V8.4H9.0C9.55 8.4 9.95 8.8 9.95 9.4C9.95 10.0 9.55 10.4 9.0 10.4H8.3"/>`,
  "type-doc": `${page}<path d="M5.3 7.7L6.35 11.4L7.95 8.4L9.55 11.4L10.6 7.7"/>`,
  "type-sheet": `${page}<rect x="5.1" y="7.5" width="5.8" height="4.2" rx="0.5"/><path d="M5.2 9.6H10.8M8 7.6V11.6"/>`,
  "type-slides": `<rect x="2.25" y="3" width="11.5" height="7.5" rx="1.4"/><path d="M8 10.5V13.25M5.5 13.25H10.5"/><path d="M5.2 7.8V6.4M8 7.8V5.2M10.8 7.8V6.9"/>`,
  "type-code": `${page}<path d="M6.8 8.0L5.1 9.6L6.8 11.2M9.2 8.0L10.9 9.6L9.2 11.2"/>`,
  "type-json": `${page}<path d="M6.6 7.7C5.9 7.7 5.8 8.2 5.8 8.6C5.8 9.0 5.5 9.4 5.1 9.5C5.5 9.6 5.8 10.0 5.8 10.4C5.8 10.8 5.9 11.3 6.6 11.3M9.4 7.7C10.1 7.7 10.2 8.2 10.2 8.6C10.2 9.0 10.5 9.4 10.9 9.5C10.5 9.6 10.2 10.0 10.2 10.4C10.2 10.8 10.1 11.3 9.4 11.3"/>`,
  "type-markdown": `${page}<path d="M5.4 11.1V7.9L7.0 9.8L8.6 7.9V11.1M10.4 7.9V10.9M9.6 10.1L10.4 10.9L11.2 10.1"/>`,
  "type-archive": `${page}<path d="M6.8 5.2H7.9M6.1 6.9H7.2M6.8 8.6H7.9"/><rect x="5.9" y="10.0" width="2.2" height="2.2" rx="0.5"/>`,
  "type-audio": `${page}<path d="M7.6 10.6V7.5L10.3 6.9V9.9"/><circle cx="6.7" cy="10.8" r="0.95"/><circle cx="9.4" cy="10.1" r="0.95"/>`,
  "type-video": `${page}<path d="M6.6 7.5L10.2 9.6L6.6 11.7V7.5Z"/>`,
  "type-database": `<ellipse cx="8" cy="4.25" rx="4.75" ry="1.75"/><path d="M3.25 4.25V11.75C3.25 12.72 5.38 13.5 8 13.5C10.62 13.5 12.75 12.72 12.75 11.75V4.25"/><path d="M3.25 8C3.25 8.97 5.38 9.75 8 9.75C10.62 9.75 12.75 8.97 12.75 8"/>`,
};

/** The Rust Word editor's own drawing for its changes, on the grid of Lucide. */
const WORD = {
  "word-break": ["M6 3v5h12V3M6 21v-5h12v5M3 12h3M10 12h4M18 12h3"],
  "word-review": ["M4 6h10M4 11h6M4 16h5M13 19l1-3.5L20.5 9 23 11.5 16.5 18z"],
  "word-table": ["M4 5h16v14H4zM4 10h16M4 14.5h16M10 10v9M15 10v9"],
};

/** The elements of an SVG body in the form Lucide lists them. */
const elements = (body) =>
  [...body.matchAll(/<(\w+) ([^>]*)\/>/g)].map(([, tag, rest]) => [
    tag,
    Object.fromEntries([...rest.matchAll(/([\w-]+)="([^"]*)"/g)].map(([, k, v]) => [k, v])),
  ]);

const fixed = (v) => {
  const s = (Math.round(v * 100) / 100 + 0).toFixed(2).replace(/0$/, "");
  return s.endsWith(".") ? `${s}0` : s;
};

let source = `/// Outlines of the interface icons on a 24-unit grid, from Lucide ${version} (ISC licence)
/// and, for "side-", "type-" and "word-", from the Rust desktop.
/// Generated by \`bun blood/desktop_kit/make-icons.mjs\`. Change the list there.
/// Every seven numbers are a start, a control point, an end and the length. A straight
/// line repeats its start as the control point.
namespace desktop

`;
/** The length of a segment as `ui` measures it: in eight straight pieces. */
const long = ([x0, y0, cx, cy, x1, y1]) => {
  if (x0 === cx && y0 === cy) return Math.hypot(x1 - x0, y1 - y0);
  let sum = 0;
  let last = [x0, y0];
  for (let i = 1; i <= 8; i++) {
    const t = i / 8;
    const u = 1 - t;
    const at = [u * u * x0 + 2 * u * t * cx + t * t * x1, u * u * y0 + 2 * u * t * cy + t * t * y1];
    sum += Math.hypot(at[0] - last[0], at[1] - last[1]);
    last = at;
  }
  return sum;
};
const cases = [];
/** Rust strokes these three thinner. */
const THIN = ["side-folder-open", "side-left", "side-right"];
function add(name, parts) {
  if (parts.length > 80) throw new Error(`${name} has too many segments`);
  const id = name.replaceAll("-", "_").toUpperCase();
  const values = parts.flatMap((part) => [...part, long(part)]).map(fixed);
  source += `priv const ICON_${id}: [f32; ${values.length}] = [\n`;
  for (let i = 0; i < values.length; i += 14)
    source += `    ${values.slice(i, i + 14).join(", ")},\n`;
  source += "]\n";
  cases.push(
    `        "${name}" => trace_outline(mut d,ICON_${id},size,ink${THIN.includes(name) ? ",1.5" : ""})`,
  );
}
for (const name of NAMES) {
  const file = join(lucide, "dist/esm/icons", `${name}.mjs`);
  // A renamed icon keeps its old name as a file that only re-exports the new one.
  const moved = readFileSync(file, "utf8").match(/^export \{ default \} from '(.+)';/m);
  const { __iconNode } = await import(moved ? join(dirname(file), moved[1]) : file);
  add(name, __iconNode.flatMap(shape));
}
for (const [name, body] of Object.entries(OWN))
  add(
    name,
    elements(body)
      .flatMap(shape)
      .map((part) => part.map((v) => v * 1.5)),
  );
for (const [name, lines] of Object.entries(SHEET)) add(name, lines.flatMap(outline));
for (const [name, path] of Object.entries(SLIDES)) add(name, outline(path));
for (const [name, lines] of Object.entries(WORD)) add(name, lines.flatMap(outline));
const ALL = [
  ...NAMES,
  ...Object.keys(OWN),
  ...Object.keys(SHEET),
  ...Object.keys(SLIDES),
  ...Object.keys(WORD),
];
source += `
/// The strokes of \`name\` in a square. A name outside the list has none.
fn trace_icon(name: str, mut d: ui.engine.Decl, size: f32, ink: ui.Color) {
    match name {
${cases.join("\n")}
        _ => {}
    }
}

const ICON_NAMES: str = "${ALL.join(" ")}"
`;
writeFileSync(join(here, "src/icon_paths.blood"), source);
console.log(`${ALL.length} icons`);
