// Writes src/icon_paths.blood from the Lucide icons in ../../node_modules.
// Run `bun blood/desktop/make-icons.mjs` after changing the list below.
// Lucide is ISC licensed. Rust draws the same family through Rune.
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const NAMES =
  `activity align-center align-justify align-left align-right archive archive-restore arrow-down arrow-left
arrow-right arrow-up arrow-up-down asterisk badge-check baseline bell blocks bold book-open bot braces brain bug
cable calculator calendar chart-area chart-bar chart-column chart-line chart-pie chart-scatter check chevron-down
chevron-left chevron-right chevron-up chevrons-up-down circle circle-alert circle-check circle-dot circle-help
circle-plus circle-stop circle-x clipboard-paste clock cloud code columns-2 combine command compass contrast copy
corner-down-left cpu database decimals-arrow-left decimals-arrow-right diamond download ellipsis
ellipsis-vertical eraser external-link eye eye-off file file-archive file-audio file-code file-image file-json
file-pen file-plus file-search file-spreadsheet file-text file-video flag folder folder-input folder-open
folder-plus folder-tree funnel gauge git-fork globe grid-2x2 grid-3x3 grip-vertical hard-drive hash heading
highlighter history image import inbox indent-decrease indent-increase info italic key keyboard layers
layout-grid layout-template lightbulb link list list-checks list-filter list-ordered list-todo loader-circle lock
log-out mail maximize-2 megaphone merge message-square message-square-plus mic minimize-2 minus monitor moon
mouse-pointer-2 network notebook-pen package paint-bucket paintbrush palette panel-left panel-right paperclip
pause pencil percent pilcrow pin pin-off pipette play plug plus power presentation puzzle qr-code quote redo-2
refresh-ccw rotate-ccw rows-2 ruler save scan-search scissors scroll-text search send server settings shapes
share-2 sheet shield shield-check sigma sliders-horizontal smartphone sparkles split square square-check
square-pen square-terminal star sticky-note strikethrough subscript sun superscript table table-2
table-properties tag target terminal text-wrap timer trash-2 triangle-alert type underline undo-2 unlink unlock
upload user user-round user-round-cog users-round wand-sparkles workflow wrench x zap zoom-in zoom-out`.split(
    /\s+/,
  );

/** Outlines that the presentation editor draws itself. */
const OWN = {
  "slides-align-center": "M4 6h16M7 12h10M6 18h12",
  "slides-align-left": "M4 6h16M4 12h10M4 18h13",
  "slides-align-right": "M4 6h16M10 12h10M7 18h13",
  "slides-file":
    "M5.475 4.5h13.05a2.1 2.1 0 0 1 2.1 2.1v7.05a2.1 2.1 0 0 1-2.1 2.1H5.475a2.1 2.1 0 0 1-2.1-2.1V6.6a2.1 2.1 0 0 1 2.1-2.1M12 15.75v4.125M8.25 19.875h7.5M7.8 11.7V9.6M12 11.7V7.8M16.2 11.7v-1.35",
  "slides-fill": "m11 3-8 8 7 7 8-8-7-7M5 11h12M20 15s-2 2.5-2 4a2 2 0 0 0 4 0c0-1.5-2-4-2-4z",
  "slides-layers": "m12 3 9 5-9 5-9-5 9-5M3 13l9 5 9-5",
  "slides-motion":
    "m14 4 2.2 5.3L21.5 11.5l-5.3 2.2L14 19l-2.2-5.3-5.3-2.2 5.3-2.2L14 4M3 5h3M2 17h4",
  "slides-outline":
    "M8 4H6a2 2 0 0 0-2 2v2M16 4h2a2 2 0 0 1 2 2v2M8 20H6a2 2 0 0 1-2-2v-2M16 20h2a2 2 0 0 0 2-2v-2M11 4h2M11 20h2M4 11v2M20 11v2",
  "slides-play": "M7 4.5v15l12-7.5z",
  "slides-text-color": "m7 15 5-12 5 12M9 11h6M5 20h14",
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

const fixed = (v) => {
  const s = (Math.round(v * 100) / 100 + 0).toFixed(2).replace(/0$/, "");
  return s.endsWith(".") ? `${s}0` : s;
};

let source = `/// Outlines of the interface icons on a 24-unit grid, from Lucide ${version} (ISC licence).
/// Generated by \`bun blood/desktop/make-icons.mjs\`. Change the list there.
/// Every six numbers are a start, a control point and an end. A straight line
/// repeats its start as the control point.
namespace desktop

`;
const cases = [];
for (const name of [...NAMES, ...Object.keys(OWN)]) add(name, await outlineOf(name));

async function outlineOf(name) {
  if (OWN[name]) return outline(OWN[name]);
  const file = join(lucide, "dist/esm/icons", `${name}.mjs`);
  // A renamed icon keeps its old name as a file that only re-exports the new one.
  const moved = readFileSync(file, "utf8").match(/^export \{ default \} from '(.+)';/m);
  const { __iconNode } = await import(moved ? join(dirname(file), moved[1]) : file);
  return __iconNode.flatMap(shape);
}

function add(name, parts) {
  if (parts.length > 80) throw new Error(`${name} has too many segments`);
  const id = name.replaceAll("-", "_").toUpperCase();
  const values = parts.flat().map(fixed);
  source += `priv const ICON_${id}: [f32; ${values.length}] = [\n`;
  for (let i = 0; i < values.length; i += 18)
    source += `    ${values.slice(i, i + 18).join(", ")},\n`;
  source += "]\n";
  cases.push(`        "${name}" => trace_outline(mut c,ICON_${id},size,ink)`);
}
source += `
/// Draw \`name\` in a square canvas. A name outside the list draws nothing.
fn trace_icon(name: str, mut c: ui.canvas.Ctx, size: f32, ink: ui.Color) {
    match name {
${cases.join("\n")}
        _ => {}
    }
}

const ICON_NAMES: str = "${[...NAMES, ...Object.keys(OWN)].join(" ")}"
`;
writeFileSync(join(here, "src/icon_paths.blood"), source);
console.log(`${cases.length} icons`);
