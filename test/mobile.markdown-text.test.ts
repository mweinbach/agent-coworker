import { describe, expect, test } from "bun:test";

import {
  parseRichBlocks,
  type RichBlock,
} from "../apps/mobile/src/components/thread/markdownParser";

describe("mobile markdown parser", () => {
  test("shows a tagged list of sources as sources, and leaves code alone", () => {
    const list = "<sources>\n- [Reference](https://example.com)\n</sources>";
    expect(parseRichBlocks(`Done.\n${list}`)).toEqual([
      { type: "paragraph", content: "Done." },
      { type: "sources", items: [{ label: "Reference", href: "https://example.com" }] },
    ]);
    expect(parseRichBlocks(`\`\`\`xml\n${list}\n\`\`\``)).toEqual([
      { type: "code", language: "xml", content: `${list}\n` },
    ]);
  });

  test("keeps prose mixed into a Sources section instead of discarding it", () => {
    const text = [
      "Before the sources.",
      "Sources:",
      "[Reference](https://example.com/reference)",
      "Do not deploy yet.",
      "[Second reference](https://example.com/second)",
    ].join("\n");

    expect(parseRichBlocks(text)).toEqual([{ type: "paragraph", content: text }]);
  });

  test("does not duplicate the prelude when a Sources section has no recognized links", () => {
    const text = "Before the sources.\nSources\nReferences are not available yet.";

    expect(parseRichBlocks(text)).toEqual([{ type: "paragraph", content: text }]);
  });

  test("preserves unsupported source links rather than silently dropping them", () => {
    const text = "Sources\n[Reference](https://example.com)\n[Local notes](file:///notes.txt)";

    expect(parseRichBlocks(text)).toEqual([{ type: "paragraph", content: text }]);
  });

  test("converts a complete source list and includes its prelude only once", () => {
    expect(
      parseRichBlocks("Before the sources.\nSources\n- [Reference](https://example.com)"),
    ).toEqual([
      { type: "paragraph", content: "Before the sources." },
      { type: "sources", items: [{ label: "Reference", href: "https://example.com" }] },
    ]);
  });

  test("parses standalone `---` lines as horizontal-rule blocks (not paragraphs)", () => {
    const blocks = parseRichBlocks(["first", "", "---", "", "second"].join("\n"));
    expect(blocks).toEqual([
      { type: "paragraph", content: "first" },
      { type: "horizontal-rule" },
      { type: "paragraph", content: "second" },
    ]);
  });

  test("treats multiple `---` separators as distinct horizontal-rule blocks", () => {
    const text = ["a", "", "---", "", "b", "", "---", "", "c"].join("\n");
    const blocks = parseRichBlocks(text);
    expect(blocks).toEqual([
      { type: "paragraph", content: "a" },
      { type: "horizontal-rule" },
      { type: "paragraph", content: "b" },
      { type: "horizontal-rule" },
      { type: "paragraph", content: "c" },
    ]);
  });

  test("recognizes `***` and `___` as horizontal rules", () => {
    expect(parseRichBlocks("***")).toEqual([{ type: "horizontal-rule" }]);
    expect(parseRichBlocks("___")).toEqual([{ type: "horizontal-rule" }]);
    expect(parseRichBlocks("- - -")).toEqual([{ type: "horizontal-rule" }]);
    expect(parseRichBlocks("* * *")).toEqual([{ type: "horizontal-rule" }]);
  });

  test("does not match `--` (too short) or `---x` (trailing content) as a horizontal rule", () => {
    expect(parseRichBlocks("--")).toEqual([{ type: "paragraph", content: "--" }]);
    expect(parseRichBlocks("---x")).toEqual([{ type: "paragraph", content: "---x" }]);
    expect(parseRichBlocks("x---")).toEqual([{ type: "paragraph", content: "x---" }]);
  });

  test("does not treat `---` inside a multi-line paragraph as a rule", () => {
    const blocks = parseRichBlocks(["before", "---", "after"].join("\n"));
    expect(blocks).toEqual([
      {
        type: "paragraph",
        content: ["before", "---", "after"].join("\n"),
      },
    ]);
  });

  test("preserves inline em-dash text like `text---more` as a paragraph", () => {
    const blocks = parseRichBlocks("Some text---more text here");
    expect(blocks).toEqual([{ type: "paragraph", content: "Some text---more text here" }]);
  });

  test("keeps code blocks intact and does not coerce `---` inside code into a rule", () => {
    const text = "Intro\n\n```\n---\nstill-code\n```\n\nOutro";
    const blocks = parseRichBlocks(text);
    expect(blocks.map((block: RichBlock) => block.type)).toEqual([
      "paragraph",
      "code",
      "paragraph",
    ]);
  });

  test.each([
    ["a plain fence", "```ui\n<Card />\n```"],
    ["a tilde fence", "~~~ui\n<Card />\n~~~"],
    ["a longer closing fence", "````ui\n<Card />\n`````"],
    ["an info string", "```ui title\n<Card />\n```"],
    ["a space before the tag", "``` ui\n<Card />\n```"],
    ["an indented fence", "   ```ui\n<Card />\n  ```  "],
    ["CRLF line endings", "```ui\r\n<Card />\r\n```\r\n"],
  ])("parses a ui block from %s", (_name, fence) => {
    const ui: RichBlock = { type: "ui", source: "<Card />", complete: true };
    expect(parseRichBlocks(fence)).toEqual([ui]);
    expect(parseRichBlocks(`Before\n${fence}\n\nAfter`)).toEqual([
      { type: "paragraph", content: "Before" },
      ui,
      { type: "paragraph", content: "After" },
    ]);
  });

  test("keeps an unclosed ui fence as an incomplete block", () => {
    expect(parseRichBlocks("Intro\n\n```ui")).toEqual([
      { type: "paragraph", content: "Intro" },
      { type: "ui", source: "", complete: false },
    ]);
    expect(parseRichBlocks("~~~ui\n<Card>\n```")).toEqual([
      { type: "ui", source: "<Card>\n```", complete: false },
    ]);
  });

  test("a shorter or tagged marker inside a ui block does not close it", () => {
    const source = "<Markdown>\n```ts\n1\n```\n</Markdown>";
    expect(parseRichBlocks(`\`\`\`\`ui\n${source}\n\`\`\`\``)).toEqual([
      { type: "ui", source, complete: true },
    ]);
  });

  test("does not promote other tags or nested examples to ui blocks", () => {
    for (const text of [
      "```uikit\nx\n```",
      "```tsx\nui\n```",
      "~~~md\n```ui\n<Card />\n```\n~~~",
      "    ```ui\n<Card />",
      "```ui``` is the tag",
    ]) {
      expect(parseRichBlocks(text).some((block) => block.type === "ui")).toBe(false);
    }
  });

  test("handles a message that previously triggered duplicate React keys for `paragraph:---`", () => {
    const text = [
      "first paragraph",
      "",
      "---",
      "",
      "middle paragraph",
      "",
      "---",
      "",
      "trailing paragraph",
    ].join("\n");
    const blocks = parseRichBlocks(text);
    expect(blocks.filter((block) => block.type === "horizontal-rule")).toHaveLength(2);
    expect(blocks.filter((block) => block.type === "paragraph")).toHaveLength(3);
  });
});
