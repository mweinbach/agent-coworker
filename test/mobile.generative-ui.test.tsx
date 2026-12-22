import { afterAll, beforeAll, describe, expect, mock, test } from "bun:test";
import path from "node:path";
import { act, createElement, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import { setupJsdom } from "./helpers/jsdomHarness";

function mockLocalModule(alias: string, relativePath: string, factory: () => unknown) {
  mock.module(alias, factory);
  const resolved = path.resolve(relativePath);
  mock.module(resolved, factory);
  mock.module(`${resolved}.ts`, factory);
  mock.module(`${resolved}.tsx`, factory);
}

const nativeHost =
  (tag: "div" | "span" | "button") =>
  ({ children, accessibilityLabel, accessibilityRole, accessibilityState, onPress }: any) =>
    createElement(
      tag,
      {
        "aria-label": accessibilityLabel,
        "aria-expanded": accessibilityState?.expanded,
        "aria-busy": accessibilityState?.busy,
        "data-role": accessibilityRole,
        onClick: onPress,
      },
      children as ReactNode,
    );
mockLocalModule("react-native", "apps/mobile/node_modules/react-native", () => ({
  ActivityIndicator: () => null,
  Linking: {},
  Pressable: nativeHost("button"),
  Text: nativeHost("span"),
  View: nativeHost("div"),
}));
mockLocalModule("@/components/ui/sf-symbol", "apps/mobile/src/components/ui/sf-symbol", () => ({
  SFSymbol: () => null,
}));
mockLocalModule(
  "@/components/thread/sources-carousel",
  "apps/mobile/src/components/thread/sources-carousel",
  () => ({ SourcesCarousel: () => null }),
);
mockLocalModule(
  "@/features/accessibility/mobile-accessibility",
  "apps/mobile/src/features/accessibility/mobile-accessibility",
  () => ({ MAX_DYNAMIC_TYPE_MULTIPLIER: 2, minimumTouchTarget: () => 48 }),
);
mockLocalModule("@/theme/use-app-theme", "apps/mobile/src/theme/use-app-theme", () => ({
  useAppTheme: () => ({}),
}));

const { parseGenerativeUi } = await import("../apps/mobile/src/components/thread/generativeUi");
const { MarkdownText } = await import("../apps/mobile/src/components/thread/markdown-text");

function summarize(source: string, complete = true) {
  const view = parseGenerativeUi(source, complete);
  if (view.kind !== "summary") throw new Error(`expected a summary, got ${view.kind}`);
  return view;
}

describe("generative UI JSON specs", () => {
  test("reads cards, callouts and stats like the desktop renderer", () => {
    expect(
      parseGenerativeUi('{"type":"Card","title":" Plan ","body":"**Go**","accent":"green"}', true),
    ).toEqual({ kind: "card", title: "Plan", subtitle: null, body: "**Go**", tone: "success" });
    expect(parseGenerativeUi('{"type":"callout","kind":"tip","body":"Try it"}', true)).toEqual({
      kind: "callout",
      title: null,
      body: "Try it",
      tone: "accent",
      tip: true,
    });
    expect(
      parseGenerativeUi(
        '{"type":"stats","items":[{"label":"Users","value":12,"hint":"+2"},{"label":"Rate"},{},null]}',
        true,
      ),
    ).toEqual({
      kind: "stats",
      items: [
        { label: "Users", value: "12", hint: "+2" },
        { label: "Rate", value: "—", hint: null },
      ],
    });
  });

  test("reads a handoff and tolerates malformed optional fields", () => {
    expect(
      parseGenerativeUi(
        JSON.stringify({
          type: "handoff",
          title: "Proposal",
          summary: "Finch is faster.",
          artifact: { path: "Comparison.csv", label: "Open comparison" },
          options: ["Alder", "Finch"],
          comparison: [{ criterion: "First cut", left: "10 days" }, { left: "orphan" }],
          sources: [{ path: "Alder.txt" }],
          question: "Worth it?",
        }),
        true,
      ),
    ).toEqual({
      kind: "handoff",
      title: "Proposal",
      summary: "Finch is faster.",
      artifact: { path: "Comparison.csv", label: "Open comparison" },
      comparison: [
        {
          criterion: "First cut",
          values: [
            { option: "Alder", value: "10 days" },
            { option: "Finch", value: "Not provided" },
          ],
        },
      ],
      sources: [{ path: "Alder.txt", label: "Alder.txt" }],
      question: "Worth it?",
      hasDesktopPreview: false,
    });
    expect(
      parseGenerativeUi('{"type":"handoff","options":"x","comparison":3,"sources":{}}', true),
    ).toMatchObject({ kind: "handoff", title: "Untitled handoff", comparison: [], sources: [] });
  });

  test("summarizes charts, images and galleries in text", () => {
    expect(
      summarize(
        '{"type":"chart","title":"Sales","kind":"line","unit":"%","labels":["Q1","Q2"],"series":[{"name":"A","values":[1,2.5]}]}',
      ),
    ).toMatchObject({ title: "Sales", lines: ["Line chart in %", "A: Q1 1, Q2 2.5"] });
    expect(
      summarize('{"type":"image","src":"a.png","caption":"Roof","alt":"Red roof"}'),
    ).toMatchObject({ title: "Roof", lines: ["Red roof"] });
    expect(
      summarize(
        '{"type":"gallery","images":[{"src":"a","caption":"One"},{"src":"b","alt":"Two"}]}',
      ),
    ).toMatchObject({ title: "Image gallery", lines: ["2 images", "One", "Two"] });
  });

  test("explains empty, unknown and invalid specs", () => {
    expect(summarize("  ").note).toBe("This view has no content.");
    expect(summarize('{"type":"card"}').note).toBe("This card has no content.");
    expect(summarize('{"type":"card",').note).toBe("This view could not be read.");
    expect(summarize('{"type":"card",', false).note).toBe("This view was not finished.");
    expect(summarize('{"type":"orbit","title":"Orbit","body":"Around"}')).toMatchObject({
      title: "Orbit",
      lines: ["Around"],
    });
  });
});

describe("generative UI JSX summary", () => {
  test("extracts literal titles, labels and text, and skips computed values", () => {
    const view = summarize(`
      const [servings, setServings] = useState<number>(4)
      const total = servings < 3 ? "few" : 'many' // <Card title="Comment">
      <Card title="Pancakes &amp; syrup" subtitle={'Serves a crowd'} badge={\`\${total}\`} icon={<Icon name="x" />}>
        <Slider label="Servings" value={servings} onChange={(v) => { if (v > 1) setServings(v) }} />
        <KeyValue label="Flour" value={\`\${servings * 35} g\`} />
        <KeyValue label="Oven" value={"180 C"} hint="fan" />
        <Text>Mix <strong>gently</strong>, don't beat.</Text>
        <Text>Total: {total}</Text>
        {/* <Text>Commented out</Text> */}
        {servings > 6 && <Callout title="Big batch">Use two pans</Callout>}
        <Button onClick={() => setServings(1)}>Reset</Button>
      </Card>`);
    expect(view).toEqual({
      kind: "summary",
      title: "Pancakes & syrup",
      lines: [
        "Serves a crowd",
        "Servings",
        "Flour",
        "Oven: 180 C (fan)",
        "Mix gently, don't beat.",
      ],
      note: "Interactive in the desktop app.",
    });
  });

  test("falls back to headings, conditional titles, then a generic title", () => {
    expect(summarize("<Stack><Heading level={2}>Route map</Heading></Stack>").title).toBe(
      "Route map",
    );
    expect(summarize('<Stack>{ready ? <Card title="Results" /> : null}</Stack>')).toMatchObject({
      title: "Results",
      lines: [],
    });
    expect(summarize("<Card title={name}><svg><text>axis</text></svg></Card>")).toMatchObject({
      title: "Interactive view",
      lines: [],
    });
  });

  test("never evaluates source", () => {
    (globalThis as any).generativeUiEvaluated = false;
    summarize("{globalThis.generativeUiEvaluated = true}");
    summarize(
      "globalThis.generativeUiEvaluated = true\n<Card title={(globalThis.generativeUiEvaluated = true)} />",
    );
    expect((globalThis as any).generativeUiEvaluated).toBe(false);
    delete (globalThis as any).generativeUiEvaluated;
  });

  test("stays bounded and safe on truncated or hostile input", () => {
    const full =
      '<Card title="A" b={{c: `x${"}"}`}}><Text>Hi {"there"} &#99999999; {f(`${<B/>}`)}</Text></Card>';
    for (let end = 1; end <= full.length; end += 1) {
      expect(() => summarize(full.slice(0, end), false)).not.toThrow();
    }
    const started = performance.now();
    for (const unit of ["<a ", "<a>", "{", "`${", "<a b={", "'", "<Text>x</Text>", "&", "< "]) {
      const view = summarize(`<Card title="T">${unit.repeat(60_000)}`);
      expect(view.lines.length).toBeLessThanOrEqual(6);
    }
    expect(performance.now() - started).toBeLessThan(2_000);
    expect(summarize(`<Text>${"long ".repeat(200)}</Text>`).lines[0]?.length).toBeLessThanOrEqual(
      160,
    );
  });
});

describe("generative UI in mobile Markdown", () => {
  let harness: ReturnType<typeof setupJsdom>;
  beforeAll(() => {
    harness = setupJsdom();
  });
  afterAll(() => {
    harness.restore();
    mock.restore();
  });

  async function withMarkdown(
    props: { text: string; streaming?: boolean },
    check: (container: HTMLElement, update: (next: typeof props) => Promise<void>) => Promise<void>,
  ) {
    const container = document.createElement("div");
    const root = createRoot(container);
    const update = (next: typeof props) =>
      act(async () => root.render(createElement(MarkdownText, next)));
    await update(props);
    try {
      await check(container, update);
    } finally {
      await act(async () => root.unmount());
    }
  }

  test("shows progress while streaming, then settles even if the fence never closed", async () => {
    const text = 'Intro\n\n```ui\n<Card title="Trip plan">';
    await withMarkdown({ text, streaming: true }, async (container, update) => {
      expect(container.querySelector('[aria-label="Building interactive view"]')).not.toBeNull();
      expect(container.textContent).not.toContain("<Card");

      await update({ text, streaming: false });
      expect(container.querySelector('[aria-label="Building interactive view"]')).toBeNull();
      expect(container.textContent).toContain("Trip plan");
      expect(container.textContent).toContain("This view was not finished.");

      await update({ text: `${text}</Card>\n\`\`\``, streaming: true });
      expect(container.textContent).toContain("Interactive in the desktop app.");
    });
  });

  test("keeps JSX source collapsed until View source is pressed", async () => {
    await withMarkdown({ text: '```ui\n<Card title="Trip plan" />\n```' }, async (container) => {
      const toggle = container.querySelector("button");
      expect(toggle?.getAttribute("aria-label")).toBe("View source for Trip plan");
      expect(toggle?.getAttribute("aria-expanded")).toBe("false");
      expect(container.textContent).not.toContain("<Card");

      await act(async () => toggle?.click());
      expect(toggle?.getAttribute("aria-expanded")).toBe("true");
      expect(toggle?.getAttribute("aria-label")).toBe("Hide source for Trip plan");
      expect(container.textContent).toContain('<Card title="Trip plan" />');
    });
  });

  test("renders JSON specs natively, with Markdown card bodies", async () => {
    const card = '{"type":"card","title":"Release","body":"Ship **today**"}';
    const stats = '{"type":"stats","items":[{"label":"Tests","value":42,"hint":"all green"}]}';
    const text = `\`\`\`ui\n${card}\n\`\`\`\n\n~~~ui\n${stats}\n~~~`;
    await withMarkdown({ text }, async (container) => {
      expect(container.textContent).toContain("ReleaseShip today");
      expect(container.querySelector('[data-role="header"]')?.textContent).toBe("Release");
      expect(container.querySelector('[aria-label="Tests, 42, all green"]')).not.toBeNull();
      expect(container.querySelector("button")).toBeNull();
      expect(container.textContent).not.toContain('"type"');
    });
  });

  test("stops nesting ui cards at a fixed depth", async () => {
    let body = "deepest";
    for (let depth = 0; depth < 6; depth += 1) {
      body = `~~~ui\n${JSON.stringify({ type: "card", title: `Level ${depth}`, body })}\n~~~`;
    }
    await withMarkdown({ text: body }, async (container) => {
      expect(container.querySelectorAll('[data-role="header"]')).toHaveLength(3);
      expect(container.textContent).toContain('"type":"card"');
    });
  });
});
