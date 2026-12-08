// The editor's document model against the shared vectors
// (docs/capture-editor-vectors.json, a copy of the Mac repo's): parse,
// re-serialise with unknown items and keys kept, drawn ids, the export
// canvas and step renumbering. Run with `pnpm test` (Node's own test
// runner, which reads TypeScript directly).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { canvasOf, deleteItem, drawnItemIds, parseDocument, type CaptureDocument } from "./captureDocument.ts";

interface Case {
  name: string;
  document: unknown;
  expect: {
    canvas: { width: number; height: number; contentX: number; contentY: number };
    drawnItemIds?: string[];
    stepNumbersAfterDeleting?: { id: string; numbers: Record<string, number> };
  };
}

const vectors = JSON.parse(readFileSync(new URL("../../docs/capture-editor-vectors.json", import.meta.url), "utf8")) as { cases: Case[] };

function parsed(value: unknown): CaptureDocument {
  const document = parseDocument(structuredClone(value));
  assert.ok(document);
  return document;
}

test("every vector round-trips with unknown items and keys kept", () => {
  for (const vector of vectors.cases) {
    const written = JSON.parse(JSON.stringify(parsed(vector.document)));
    assert.deepEqual(written, vector.document, vector.name);
  }
});

test("every vector has its canvas", () => {
  for (const vector of vectors.cases) {
    assert.deepEqual(canvasOf(parsed(vector.document)), vector.expect.canvas, vector.name);
  }
});

test("only known items are drawn, in array order", () => {
  for (const vector of vectors.cases) {
    if (!vector.expect.drawnItemIds) continue;
    assert.deepEqual(drawnItemIds(parsed(vector.document)), vector.expect.drawnItemIds, vector.name);
  }
});

test("deleting a step renumbers the rest", () => {
  for (const vector of vectors.cases) {
    const expected = vector.expect.stepNumbersAfterDeleting;
    if (!expected) continue;
    const after = deleteItem(parsed(vector.document), expected.id);
    assert.ok(!after.items.some((item) => item.id === expected.id));
    for (const [id, number] of Object.entries(expected.numbers)) {
      assert.equal(after.items.find((item) => item.id === id)?.number, number, id);
    }
    // The unknown item is still there, untouched.
    assert.ok(after.items.some((item) => (item.type as string) === "future-shape"));
  }
});

test("other formats aren't documents", () => {
  assert.equal(parseDocument({ format: "something-else", version: 1, image: {}, items: [] }), null);
  assert.equal(parseDocument([1, 2]), null);
});

test("pixelate and blur leave none of the original pixels", async () => {
  const { gaussianBlur, pixelate, pixelBox } = await import("./captureRender.ts");
  // A checkerboard of black and white pixels: text-like detail.
  const width = 36;
  const height = 24;
  const original = new Uint8ClampedArray(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const value = (x + y) % 2 === 0 ? 0 : 255;
      original.set([value, value, value, 255], (y * width + x) * 4);
    }
  }
  const blocks = original.slice();
  pixelate(blocks, width, height, 12);
  // Every 12 px block is one color: the average.
  for (let index = 0; index < blocks.length; index += 4) assert.equal(blocks[index], 128);
  const blurred = original.slice();
  gaussianBlur(blurred, width, height, 12);
  for (let index = 0; index < blurred.length; index += 4) {
    assert.ok(Math.abs(blurred[index] - 127.5) < 20, `pixel ${index / 4} is ${blurred[index]}`);
  }
  // The box covers every pixel it touches.
  assert.deepEqual(pixelBox({ x: 1.5, y: 2.2, width: 3, height: 3 }, 100, 100), { x: 1, y: 2, width: 4, height: 4 });
  assert.equal(pixelBox({ x: 200, y: 0, width: 3, height: 3 }, 100, 100), null);
});
