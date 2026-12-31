import { normalizeInlineLinkHref } from "@/features/cowork/inlineMarkdown";

type CodeBlockData = { type: "code"; language: string; content: string };
type UiBlockData = { type: "ui"; source: string; complete: boolean };

export type RichBlock =
  | { type: "paragraph"; content: string }
  | { type: "heading"; level: number; content: string }
  | { type: "bullet-list"; items: string[] }
  | { type: "numbered-list"; items: string[] }
  | { type: "sources"; items: Array<{ label: string; href: string }> }
  | { type: "horizontal-rule" }
  | CodeBlockData
  | UiBlockData;

const HORIZONTAL_RULE_PATTERN = /^[ \t]*([-*_])[ \t]*(?:\1[ \t]*){2,}$/;

function extractLinkFromLine(line: string): { label: string; href: string } | null {
  const markdownMatch = line.match(/^\s*[-*•]?\s*\[([^\]]+)\]\(([^)]+)\)\s*$/);
  if (markdownMatch) {
    const href = normalizeInlineLinkHref(markdownMatch[2]);
    if (href) {
      return { label: markdownMatch[1], href };
    }
  }

  const urlMatch = line.match(/^\s*[-*•]?\s*((?:https?:\/\/|www\.)[^\s]+)\s*$/i);
  if (urlMatch) {
    const href = normalizeInlineLinkHref(urlMatch[1]);
    if (href) {
      return { label: urlMatch[1], href };
    }
  }

  return null;
}

const FENCE_PATTERN = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const UI_FENCE_HINT = /(?:```|~~~)[ \t]*ui(?![^\s])/;

/**
 * Pull `ui` fences out before the ordinary Markdown pass, following the desktop splitter
 * (`split_ui_blocks` in genui.rs): a `ui` fence nested inside another fence stays verbatim, and
 * only a bare marker at least as long as the opener closes a block.
 */
function splitUiBlocks(text: string): Array<{ type: "text"; content: string } | UiBlockData> {
  if (!UI_FENCE_HINT.test(text)) return [{ type: "text", content: text }];

  const blocks: Array<{ type: "text"; content: string } | UiBlockData> = [];
  let open: { marker: string; length: number; ui: boolean } | null = null;
  let pending: string[] = [];
  const flushText = () => {
    if (pending.length > 0) blocks.push({ type: "text", content: pending.join("\n") });
    pending = [];
  };

  for (const line of text.split("\n")) {
    const match = FENCE_PATTERN.exec(line);
    const marker = match?.[1] ?? "";
    const info = match?.[2] ?? "";

    if (open) {
      const closes = marker[0] === open.marker && marker.length >= open.length && !info.trim();
      if (!closes) {
        pending.push(line);
        continue;
      }
      if (open.ui) {
        blocks.push({ type: "ui", source: pending.join("\n"), complete: true });
        pending = [];
      } else {
        pending.push(line);
      }
      open = null;
      continue;
    }

    // An info string after backticks cannot contain a backtick: that is inline code.
    if (!match || (marker[0] === "`" && info.includes("`"))) {
      pending.push(line);
      continue;
    }
    open = { marker: marker[0], length: marker.length, ui: info.trim().split(/\s+/)[0] === "ui" };
    if (open.ui) {
      flushText();
    } else {
      pending.push(line);
    }
  }

  if (open?.ui) {
    blocks.push({ type: "ui", source: pending.join("\n"), complete: false });
  } else {
    flushText();
  }
  return blocks;
}

function parseCodeBlocks(text: string): Array<{ type: "text"; content: string } | CodeBlockData> {
  const blocks: Array<{ type: "text"; content: string } | CodeBlockData> = [];
  const codeBlockRegex = /```(\w*)\n([\s\S]*?)```/g;
  let lastIndex = 0;
  let match = codeBlockRegex.exec(text);
  while (match !== null) {
    if (match.index > lastIndex) {
      blocks.push({ type: "text", content: text.slice(lastIndex, match.index) });
    }
    blocks.push({ type: "code", language: match[1] || "", content: match[2] });
    lastIndex = match.index + match[0].length;
    match = codeBlockRegex.exec(text);
  }

  if (lastIndex < text.length) {
    const remaining = text.slice(lastIndex);
    const unclosedMatch = remaining.match(/^(?:([\s\S]*?)\n)?```(\w*)\n([\s\S]*)$/);
    if (unclosedMatch) {
      if (unclosedMatch[1]) {
        blocks.push({ type: "text", content: unclosedMatch[1] });
      }
      blocks.push({
        type: "code",
        language: unclosedMatch[2] || "",
        content: unclosedMatch[3] ?? "",
      });
    } else {
      blocks.push({ type: "text", content: remaining });
    }
  }

  return blocks;
}

function parseTextSections(text: string): RichBlock[] {
  const sections = text.split(/\n{2,}/);
  const blocks: RichBlock[] = [];

  for (const section of sections) {
    const trimmed = section.trim();
    if (!trimmed) continue;

    const lines = trimmed.split("\n").map((line) => line.trimEnd());
    const nonEmptyLines = lines.filter((line) => line.trim().length > 0);
    if (nonEmptyLines.length === 0) continue;

    if (
      nonEmptyLines.length === 1 &&
      HORIZONTAL_RULE_PATTERN.test(nonEmptyLines[0]?.trim() ?? "")
    ) {
      blocks.push({ type: "horizontal-rule" });
      continue;
    }

    const firstLine = nonEmptyLines[0]?.trim() ?? "";
    const sourcesStartIndex = nonEmptyLines.findIndex((line) => /^sources:?$/i.test(line.trim()));
    if (sourcesStartIndex >= 0) {
      const sourceItems = nonEmptyLines
        .slice(sourcesStartIndex + 1)
        .map((line) => extractLinkFromLine(line));
      // Only replace complete source lists. Mixed prose and unsupported links
      // must remain visible in the original paragraph.
      if (sourceItems.length > 0 && sourceItems.every((item) => item !== null)) {
        if (sourcesStartIndex > 0) {
          blocks.push({
            type: "paragraph",
            content: nonEmptyLines.slice(0, sourcesStartIndex).join("\n"),
          });
        }
        blocks.push({ type: "sources", items: sourceItems });
        continue;
      }
    }

    const headingMatch = firstLine.match(/^(#{1,6})\s+(.+)$/);
    if (headingMatch && nonEmptyLines.length === 1) {
      blocks.push({
        type: "heading",
        level: headingMatch[1].length,
        content: headingMatch[2],
      });
      continue;
    }

    const isBulletList = nonEmptyLines.every((line) => /^[-*•]\s+/.test(line.trim()));
    if (isBulletList) {
      blocks.push({
        type: "bullet-list",
        items: nonEmptyLines.map((line) => line.trim().replace(/^[-*•]\s+/, "")),
      });
      continue;
    }

    const isNumberedList = nonEmptyLines.every((line) => /^\d+\.\s+/.test(line.trim()));
    if (isNumberedList) {
      blocks.push({
        type: "numbered-list",
        items: nonEmptyLines.map((line) => line.trim().replace(/^\d+\.\s+/, "")),
      });
      continue;
    }

    blocks.push({ type: "paragraph", content: trimmed });
  }

  return blocks;
}

/** Replies of the Blood server name their web pages between `<sources>` tags. */
function withPlainSources(text: string): string {
  return text
    .replace(/^[ \t]*<sources>[ \t]*$/gm, "\nSources:")
    .replace(/^[ \t]*<\/sources>[ \t]*$/gm, "");
}

export function parseRichBlocks(text: string): RichBlock[] {
  const richBlocks: RichBlock[] = [];

  for (const segment of splitUiBlocks(text.replace(/\r\n?/g, "\n"))) {
    if (segment.type === "ui") {
      richBlocks.push(segment);
      continue;
    }
    for (const block of parseCodeBlocks(segment.content)) {
      if (block.type === "code") {
        richBlocks.push(block);
        continue;
      }
      richBlocks.push(...parseTextSections(withPlainSources(block.content)));
    }
  }

  return richBlocks;
}
