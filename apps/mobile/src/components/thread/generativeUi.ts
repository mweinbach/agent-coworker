/**
 * Read-only view model for assistant `ui` fences. The desktop app runs these blocks natively;
 * mobile renders the simple JSON specs and summarizes everything else. Source is only ever read as
 * text here, never evaluated.
 */

export type GenerativeUiTone = "accent" | "info" | "success" | "warning" | "danger";

type FileReference = { path: string | null; label: string };

export type GenerativeUiView =
  | {
      kind: "card";
      title: string | null;
      subtitle: string | null;
      body: string | null;
      tone: GenerativeUiTone;
    }
  | { kind: "stats"; items: Array<{ label: string | null; value: string; hint: string | null }> }
  | {
      kind: "callout";
      title: string | null;
      body: string | null;
      tone: GenerativeUiTone;
      tip: boolean;
    }
  | {
      kind: "handoff";
      title: string;
      summary: string;
      artifact: FileReference | null;
      comparison: Array<{ criterion: string; values: Array<{ option: string; value: string }> }>;
      sources: FileReference[];
      question: string | null;
      hasDesktopPreview: boolean;
    }
  | { kind: "summary"; title: string; lines: string[]; note: string };

const MAX_SCAN_LENGTH = 32 * 1024;
const MAX_JSX_DEPTH = 64;
const MAX_SUMMARY_LINES = 6;
const MAX_SUMMARY_LINE_LENGTH = 160;

const INTERACTIVE_NOTE = "Interactive in the desktop app.";
const VIEW_NOTE = "Open this chat in the desktop app to see it.";
const UNREADABLE_NOTE = "This view could not be read.";
const UNFINISHED_NOTE = "This view was not finished.";

export function parseGenerativeUi(source: string, complete: boolean): GenerativeUiView {
  const trimmed = source.trim();
  if (!trimmed) {
    return summary("Empty view", [], complete ? "This view has no content." : UNFINISHED_NOTE);
  }
  if (!trimmed.startsWith("{")) {
    const { title, lines } = summarizeJsx(trimmed);
    return summary(
      title ?? "Interactive view",
      lines,
      complete ? INTERACTIVE_NOTE : UNFINISHED_NOTE,
    );
  }

  let spec: unknown;
  try {
    spec = JSON.parse(trimmed);
  } catch {
    return summary("View", [], complete ? UNREADABLE_NOTE : UNFINISHED_NOTE);
  }
  return isRecord(spec) ? viewFromSpec(spec) : summary("View", [], UNREADABLE_NOTE);
}

function summary(title: string, lines: string[], note: string): GenerativeUiView {
  return { kind: "summary", title: clip(title), lines: tidyLines(lines, title), note };
}

// ---------------------------------------------------------------------------
// JSON specs (shapes: crates/cowork-desktop/src/views/chat/genui.rs and genui/handoff.rs)
// ---------------------------------------------------------------------------

type Spec = Record<string, unknown>;

function isRecord(value: unknown): value is Spec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function str(spec: unknown, key: string): string | null {
  const value = isRecord(spec) ? spec[key] : null;
  return typeof value === "string" ? value.trim() || null : null;
}

function list(spec: Spec, key: string): unknown[] {
  const value = spec[key];
  return Array.isArray(value) ? value : [];
}

function present(values: Array<string | null>): string[] {
  return values.filter((value) => value !== null);
}

function toneFor(name: string | null): GenerativeUiTone {
  switch (name?.toLowerCase()) {
    case "danger":
    case "error":
    case "red":
      return "danger";
    case "success":
    case "green":
      return "success";
    case "warning":
    case "warn":
    case "yellow":
    case "amber":
      return "warning";
    case "info":
    case "blue":
      return "info";
    default:
      return "accent";
  }
}

function viewFromSpec(spec: Spec): GenerativeUiView {
  const title = str(spec, "title");
  const body = str(spec, "body");

  switch (str(spec, "type")?.toLowerCase()) {
    case "card": {
      const subtitle = str(spec, "subtitle");
      if (!title && !subtitle && !body) return summary("Card", [], "This card has no content.");
      return { kind: "card", title, subtitle, body, tone: toneFor(str(spec, "accent")) };
    }
    case "callout": {
      if (!title && !body) return summary("Callout", [], "This callout has no content.");
      const kind = str(spec, "kind")?.toLowerCase() ?? "info";
      const tip = kind === "tip" || kind === "idea";
      return { kind: "callout", title, body, tone: toneFor(kind), tip };
    }
    case "stats": {
      const items = list(spec, "items").flatMap((item) => {
        const label = str(item, "label");
        const value = metricValue(item);
        if (!label && !value) return [];
        return [{ label, value: value ?? "—", hint: str(item, "hint") }];
      });
      return items.length > 0
        ? { kind: "stats", items }
        : summary("Metrics", [], "No metrics to display.");
    }
    case "handoff":
      return handoffView(spec);
    case "chart":
      return summary(title ?? "Chart", chartLines(spec), INTERACTIVE_NOTE);
    case "image":
      return summary(
        str(spec, "caption") ?? str(spec, "alt") ?? "Image",
        present([str(spec, "alt")]),
        VIEW_NOTE,
      );
    case "gallery": {
      const images = list(spec, "images");
      const count = images.length === 1 ? "1 image" : `${images.length} images`;
      const captions = images.map((image) => str(image, "caption") ?? str(image, "alt"));
      return summary(title ?? "Image gallery", [count, ...present(captions)], VIEW_NOTE);
    }
    default:
      return summary(
        title ?? "View",
        present([str(spec, "subtitle"), str(spec, "summary"), body]),
        VIEW_NOTE,
      );
  }
}

function metricValue(item: unknown): string | null {
  const value = isRecord(item) ? item.value : null;
  return typeof value === "number" ? String(value) : str(item, "value");
}

function fileReference(file: unknown): FileReference {
  const path = str(file, "path");
  return { path, label: str(file, "label") ?? path ?? "File reference" };
}

function handoffView(spec: Spec): GenerativeUiView {
  const options = list(spec, "options");
  const [left, right] = options.map((option) => (typeof option === "string" ? option.trim() : ""));
  const comparison =
    options.length === 2 && left && right
      ? list(spec, "comparison").flatMap((row) => {
          const criterion = str(row, "criterion");
          if (!criterion) return [];
          return [
            {
              criterion,
              values: [
                { option: left, value: str(row, "left") ?? "Not provided" },
                { option: right, value: str(row, "right") ?? "Not provided" },
              ],
            },
          ];
        })
      : [];
  return {
    kind: "handoff",
    title: str(spec, "title") ?? "Untitled handoff",
    summary: str(spec, "summary") ?? "No summary provided.",
    artifact: isRecord(spec.artifact) ? fileReference(spec.artifact) : null,
    comparison,
    sources: list(spec, "sources").map(fileReference),
    question: str(spec, "question"),
    hasDesktopPreview: isRecord(spec.image) || isRecord(spec.chart),
  };
}

function chartLines(spec: Spec): string[] {
  const labels = list(spec, "labels").map(String);
  const unit = str(spec, "unit");
  const heading = `${str(spec, "kind") ?? "bar"} chart${unit ? ` in ${unit}` : ""}`;
  const series = list(spec, "series").flatMap((entry) => {
    const name = str(entry, "name");
    const values = isRecord(entry)
      ? list(entry, "values").filter((value) => typeof value === "number")
      : [];
    if (!name || values.length === 0) return [];
    const points =
      values.length <= 6 && labels.length === values.length
        ? values.map((value, index) => `${labels[index]} ${value}`).join(", ")
        : `${values.length} values from ${values.reduce((a, b) => Math.min(a, b))} to ${values.reduce((a, b) => Math.max(a, b))}`;
    return [`${name}: ${points}`];
  });
  return [heading.charAt(0).toUpperCase() + heading.slice(1), ...series];
}

// ---------------------------------------------------------------------------
// JSX summary: a small tokenizer that keeps literal props and text only
// ---------------------------------------------------------------------------

type JsxNode = {
  tag: string;
  props: Map<string, string>;
  children: Array<string | JsxNode>;
  /** Has a computed child, so its literal text alone would read as a broken sentence. */
  dynamic: boolean;
  /** Written inside an expression, so it may never render or may repeat. */
  conditional: boolean;
};

type ScanContext =
  | { kind: "js"; braces: number; owner: JsxNode | null }
  | { kind: "template"; owner: JsxNode | null }
  | { kind: "children"; owner: JsxNode };

const HEADING_TAGS = new Set(["Heading", "h1", "h2", "h3", "h4", "h5", "h6"]);
const TEXT_TAGS = new Set([
  ...HEADING_TAGS,
  "Text",
  "Markdown",
  "p",
  "span",
  "label",
  "small",
  "strong",
  "b",
  "em",
  "i",
  "code",
  "li",
]);
/** Children of these are code, drawing instructions, or actions rather than readable content. */
const OPAQUE_TAGS = new Set([
  "svg",
  "Svg",
  "style",
  "CodeBlock",
  "Code",
  "Pre",
  "Terminal",
  "Command",
  "Shell",
  "Mermaid",
  "Diagram",
  "Formula",
  "Equation",
  "Latex",
  "Button",
  "button",
]);
const VOID_TAGS = new Set(["br", "hr", "img", "input"]);

const LITERAL_EXPRESSION =
  /\{\s*(?:"((?:[^"\\\n]|\\.)*)"|'((?:[^'\\\n]|\\.)*)'|`((?:[^`\\$]|\\.)*)`|(-?\d+(?:\.\d+)?))\s*\}/y;
const TAG_NAME = /[A-Za-z][\w$.:-]*/y;
const ATTRIBUTE_NAME = /[A-Za-z_$][\w$:.-]*/y;
const WHITESPACE = /\s*/y;

function matchAt(pattern: RegExp, source: string, index: number): RegExpExecArray | null {
  pattern.lastIndex = index;
  return pattern.exec(source);
}

function skipWhitespace(source: string, index: number): number {
  return index + (matchAt(WHITESPACE, source, index)?.[0].length ?? 0);
}

/** End of the comment or quoted string at `index`, or null when neither starts there. */
function skipQuotedOrComment(source: string, index: number): number | null {
  const char = source[index];
  if (char === "/" && source[index + 1] === "/") {
    const end = source.indexOf("\n", index);
    return end < 0 ? source.length : end;
  }
  if (char === "/" && source[index + 1] === "*") {
    const end = source.indexOf("*/", index + 2);
    return end < 0 ? source.length : end + 2;
  }
  if (char !== '"' && char !== "'") return null;
  for (let i = index + 1; i < source.length && source[i] !== "\n"; i += 1) {
    if (source[i] === "\\") i += 1;
    else if (source[i] === char) return i + 1;
  }
  // An apostrophe in prose rather than a string.
  return index + 1;
}

/** Index after the brace that closes the one at `index`, or -1 when it never closes. */
function skipExpression(source: string, index: number): number {
  const stack: Array<"brace" | "template"> = [];
  let i = index;
  while (i < source.length) {
    const char = source[i];
    if (stack.at(-1) === "template") {
      if (char === "\\") i += 1;
      else if (char === "`") stack.pop();
      else if (char === "$" && source[i + 1] === "{") {
        stack.push("brace");
        i += 1;
      }
      i += 1;
      continue;
    }
    const skipped = skipQuotedOrComment(source, i);
    if (skipped !== null) {
      i = skipped;
      continue;
    }
    if (char === "`") stack.push("template");
    else if (char === "{") stack.push("brace");
    else if (char === "}") {
      stack.pop();
      if (stack.length === 0) return i + 1;
    }
    i += 1;
  }
  return -1;
}

function literalExpression(source: string, index: number): { value: string; end: number } | null {
  const match = matchAt(LITERAL_EXPRESSION, source, index);
  if (!match) return null;
  const text = match[1] ?? match[2] ?? match[3];
  return { value: text === undefined ? match[4] : unescapeJs(text), end: index + match[0].length };
}

function unescapeJs(text: string): string {
  return text.replace(/\\(?:u([0-9a-fA-F]{4})|([\s\S]))/g, (_match, hex, char) => {
    if (hex) return String.fromCharCode(Number.parseInt(hex, 16));
    return char === "n" || char === "t" || char === "r" || char === "\n" ? " " : char;
  });
}

const ENTITIES: Record<string, string> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: " ",
};

function decodeEntities(text: string): string {
  return text.replace(/&(?:#(\d{1,7})|([a-z]+));/g, (match, code, name) => {
    if (name) return Object.hasOwn(ENTITIES, name) ? ENTITIES[name] : match;
    const point = Number(code);
    return point > 0 && point <= 0x10ffff ? String.fromCodePoint(point) : match;
  });
}

/** Distinguish `<Card` from `a <b` and `useState<string>` in script position. */
function startsJsx(source: string, index: number): boolean {
  if (!/[A-Za-z>]/.test(source[index + 1] ?? "")) return false;
  let previous = index - 1;
  let newline = false;
  while (previous >= 0 && /\s/.test(source[previous])) {
    newline ||= source[previous] === "\n";
    previous -= 1;
  }
  if (previous < 0 || newline || !/[\w$)\]"'`]/.test(source[previous])) return true;
  const before = source.slice(Math.max(0, previous - 8), previous + 1);
  return /(?:^|[^\w$.])(?:return|case|default|yield|await|else)$/.test(before);
}

type OpenTag = { tag: string; props: Map<string, string>; selfClosing: boolean };

/** Parse the opening tag at `index`. `next` is where scanning resumes, or -1 at end of input. */
function readOpenTag(source: string, index: number): { open: OpenTag | null; next: number } {
  const name = matchAt(TAG_NAME, source, index + 1)?.[0] ?? "";
  const props = new Map<string, string>();
  let i = index + 1 + name.length;
  while (i < source.length) {
    i = skipWhitespace(source, i);
    if (source.startsWith("/>", i)) {
      return { open: { tag: name, props, selfClosing: true }, next: i + 2 };
    }
    if (source[i] === ">") {
      const selfClosing = VOID_TAGS.has(name);
      return { open: { tag: name, props, selfClosing }, next: i + 1 };
    }
    if (source[i] === "{") {
      i = skipExpression(source, i);
      if (i < 0) break;
      continue;
    }
    const attribute = matchAt(ATTRIBUTE_NAME, source, i)?.[0];
    if (!attribute) return { open: null, next: Math.max(i, index + 1) };
    i = skipWhitespace(source, i + attribute.length);
    if (source[i] !== "=") continue;
    i = skipWhitespace(source, i + 1);
    const quote = source[i];
    if (quote === '"' || quote === "'") {
      const end = source.indexOf(quote, i + 1);
      if (end < 0) break;
      props.set(attribute, decodeEntities(source.slice(i + 1, end)));
      i = end + 1;
    } else if (quote === "{") {
      const literal = literalExpression(source, i);
      if (literal) props.set(attribute, literal.value);
      i = literal?.end ?? skipExpression(source, i);
      if (i < 0) break;
    } else {
      return { open: null, next: i };
    }
  }
  return { open: null, next: -1 };
}

function scanJsx(source: string): JsxNode[] {
  const roots: JsxNode[] = [];
  const stack: ScanContext[] = [{ kind: "js", braces: 0, owner: null }];
  let i = 0;

  while (i < source.length && stack.length <= MAX_JSX_DEPTH) {
    const context = stack.at(-1);
    if (!context) break;
    const char = source[i];

    if (context.kind === "template") {
      if (char === "\\") i += 1;
      else if (char === "`") stack.pop();
      else if (char === "$" && source[i + 1] === "{") {
        stack.push({ kind: "js", braces: 0, owner: context.owner });
        i += 1;
      }
      i += 1;
      continue;
    }

    if (context.kind === "children") {
      const { owner } = context;
      if (source.startsWith("</", i)) {
        const end = source.indexOf(">", i);
        if (end < 0) break;
        stack.pop();
        i = end + 1;
        continue;
      }
      if (char === "{") {
        const literal = literalExpression(source, i);
        if (literal) {
          owner.children.push(literal.value);
          i = literal.end;
          continue;
        }
        const body = skipWhitespace(source, i + 1);
        if (!source.startsWith("/*", body)) owner.dynamic = true;
        stack.push({ kind: "js", braces: 0, owner });
        i += 1;
        continue;
      }
      if (char !== "<" || !/[A-Za-z>]/.test(source[i + 1] ?? "")) {
        let end = i + 1;
        while (end < source.length && source[end] !== "<" && source[end] !== "{") end += 1;
        owner.children.push(decodeEntities(source.slice(i, end)));
        i = end;
        continue;
      }
    } else {
      const skipped = skipQuotedOrComment(source, i);
      if (skipped !== null) {
        i = skipped;
        continue;
      }
      if (char !== "<" || !startsJsx(source, i)) {
        if (char === "`") stack.push({ kind: "template", owner: context.owner });
        else if (char === "{") context.braces += 1;
        else if (char === "}") {
          if (context.braces > 0) context.braces -= 1;
          else if (stack.length > 1) stack.pop();
        }
        i += 1;
        continue;
      }
    }

    const { open, next } = readOpenTag(source, i);
    if (next < 0) break;
    i = next;
    if (!open) continue;
    const node: JsxNode = {
      tag: open.tag,
      props: open.props,
      children: [],
      dynamic: false,
      conditional: context.kind === "js" && context.owner !== null,
    };
    if (context.owner) context.owner.children.push(node);
    else roots.push(node);
    if (!open.selfClosing) stack.push({ kind: "children", owner: node });
  }
  return roots;
}

/** Literal text of an inline subtree, or null when part of it is computed. */
function literalText(node: JsxNode): string | null {
  if (node.dynamic) return null;
  let text = "";
  for (const child of node.children) {
    const part = typeof child === "string" ? child : literalText(child);
    if (part === null) return null;
    text += part;
  }
  return text;
}

function isInlineText(node: JsxNode): boolean {
  if (TEXT_TAGS.has(node.tag)) return true;
  return (
    node.children.some((child) => typeof child === "string" && child.trim() !== "") &&
    node.children.every((child) => typeof child === "string" || TEXT_TAGS.has(child.tag))
  );
}

function propLines(node: JsxNode): string[] {
  const { props } = node;
  const label = props.get("label")?.trim();
  const value = (props.get("valueText") ?? props.get("value"))?.trim();
  const hint = props.get("hint")?.trim();
  const labelled = label && value ? `${label}: ${value}${hint ? ` (${hint})` : ""}` : label;
  return [
    props.get("title"),
    props.get("subtitle"),
    props.get("description"),
    labelled,
    props.get("body"),
    props.get("content"),
    props.get("caption") ?? props.get("alt"),
  ].filter((line) => line !== undefined);
}

function summarizeJsx(source: string): { title: string | null; lines: string[] } {
  const lines: string[] = [];
  let title: string | null = null;
  let conditionalTitle: string | null = null;

  const visit = (node: JsxNode, conditional: boolean) => {
    const text = isInlineText(node) && !OPAQUE_TAGS.has(node.tag) ? literalText(node) : null;
    const heading = clean(
      node.props.get("title") ?? (HEADING_TAGS.has(node.tag) ? text : null) ?? "",
    );
    if (heading && conditional) conditionalTitle ??= heading;
    if (!conditional) {
      if (heading) title ??= heading;
      lines.push(...propLines(node));
      if (text) lines.push(text);
    }
    if (text !== null || OPAQUE_TAGS.has(node.tag)) return;
    for (const child of node.children) {
      if (typeof child !== "string") visit(child, conditional || child.conditional);
    }
  };
  for (const root of scanJsx(source.slice(0, MAX_SCAN_LENGTH))) visit(root, false);
  return { title: title ?? conditionalTitle, lines };
}

// ---------------------------------------------------------------------------
// Text tidying
// ---------------------------------------------------------------------------

function clean(text: string): string {
  return text
    .replace(/\*\*|`/g, "")
    .replace(/\s+/g, " ")
    .trim();
}

function clip(text: string): string {
  const cleaned = clean(text);
  if (cleaned.length <= MAX_SUMMARY_LINE_LENGTH) return cleaned;
  return `${Array.from(cleaned)
    .slice(0, MAX_SUMMARY_LINE_LENGTH - 1)
    .join("")
    .trimEnd()}…`;
}

function tidyLines(lines: string[], title: string): string[] {
  const seen = new Set(["", clip(title)]);
  const tidy: string[] = [];
  for (const line of lines) {
    const text = clip(line);
    if (seen.has(text)) continue;
    seen.add(text);
    tidy.push(text);
    if (tidy.length === MAX_SUMMARY_LINES) break;
  }
  return tidy;
}
