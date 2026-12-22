import { describe, expect, test } from "bun:test";
import {
  jsonRpcControlRequestSchemas,
  jsonRpcControlResultSchemas,
} from "../src/shared/jsonrpcControlSchemas";

const open = "cowork/workspace/office/open";
const save = "cowork/workspace/office/save";
const version = {
  modifiedAtMs: 1234.125,
  changeTimeMs: 1234.25,
  size: 10000,
  fingerprint: `sha256:${"a".repeat(64)}`,
};
const path = "Board review.docx";
const ranges = [{ start: 0, end: 5, bold: true }];

describe("Native Office editor protocol", () => {
  test("requires a version, scoped block IDs and supported fields", () => {
    const request = {
      path,
      expectedFileVersion: version,
      changes: [{ id: "w0-0", text: "Café meeting", ranges, style: "Heading1" }],
      saveAs: "Minutes.docx",
    };
    expect(jsonRpcControlRequestSchemas[open].parse({ path })).toEqual({ path });
    const whole = { path: "Plan.pptx", includeFile: true };
    expect(jsonRpcControlRequestSchemas[open].parse(whole)).toEqual(whole);
    const schema = jsonRpcControlRequestSchemas[save];
    expect(schema.parse(request)).toEqual(request);
    const deck = { path: "Plan.pptx", expectedFileVersion: version, changes: [], file: "UEsDBA==" };
    expect(schema.parse(deck)).toEqual(deck);
    for (const invalid of [
      { path, changes: [] },
      { ...request, changes: [{ id: "  ", text: "a" }] },
      { ...request, changes: [{ id: "w0-0", style: "Unknown" }] },
      { ...request, changes: [{ id: "w0-0", ranges: [{ start: -1, end: 5 }] }] },
      { ...request, saveAs: "   " },
      { ...request, slideOrder: [0, 0] },
      { ...request, arbitrary: true },
    ])
      expect(schema.safeParse(invalid).success).toBe(false);
  });

  test("a Word file can be sent whole", () => {
    const opening = { path, includeFile: true };
    expect(jsonRpcControlRequestSchemas[open].parse(opening)).toEqual(opening);
    const saving = { path, expectedFileVersion: version, changes: [], file: "UEsDBA==" };
    expect(jsonRpcControlRequestSchemas[save].parse(saving)).toEqual(saving);
    const opened = {
      ok: true,
      path,
      kind: "word",
      version,
      pageCount: 1,
      blocks: [],
      file: "UEsDBA==",
    };
    expect(jsonRpcControlResultSchemas[open].parse(opened)).toEqual(opened);
    expect(
      jsonRpcControlRequestSchemas[save].safeParse({ ...saving, includeFile: true }).success,
    ).toBe(false);
  });

  test("open and save return the same snapshot or a structured conflict", () => {
    const snapshot = {
      ok: true,
      path: "deck.pptx",
      kind: "slides",
      version,
      pageCount: 2,
      blocks: [
        {
          id: "s0-0",
          page: 0,
          label: "Title",
          text: "Café meeting",
          bold: false,
          italic: true,
          underline: false,
          ranges,
          rect: { x: 0.2, y: 0.1, width: 0.6, height: 0.3 },
        },
      ],
    };
    const conflict = {
      ok: false,
      error: { kind: "conflict", message: "The file changed on disk." },
    };
    for (const method of [open, save] as const) {
      const schema = jsonRpcControlResultSchemas[method];
      expect(schema.parse(snapshot)).toEqual(snapshot);
      const whole = { ...snapshot, blocks: [], file: "UEsDBA==" };
      expect(schema.parse(whole)).toEqual(whole);
      expect(schema.parse(conflict)).toEqual(conflict);
      expect(schema.safeParse({ ...snapshot, version: null }).success).toBe(false);
      expect(schema.safeParse({ ok: true, ...conflict.error }).success).toBe(false);
    }
  });
});
