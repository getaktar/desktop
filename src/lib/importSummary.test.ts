// The import summary's singular and plural forms. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { alreadyImportedText, importSummary } from "./importSummary.ts";

const english = (key: string, ...args: (string | number)[]) => args.reduce<string>((text, arg, index) => text.split(`{${index}}`).join(String(arg)), key);

test("each count takes its own form", () => {
  assert.equal(importSummary(english, 1, 0, 1), "Imported 1 file, 0 failed, 1 short link.");
  assert.equal(importSummary(english, 1, 2, 3), "Imported 1 file, 2 failed, 3 short links.");
  assert.equal(importSummary(english, 4, 1, 1), "Imported 4 files, 1 failed, 1 short link.");
  assert.equal(importSummary(english, 0, 0, 0), "Imported 0 files, 0 failed, 0 short links.");
  assert.equal(importSummary(english, 1200, 0, 0, (value) => value.toLocaleString("en")), "Imported 1,200 files, 0 failed, 0 short links.");
});

test("services without short links leave them out", () => {
  assert.equal(importSummary(english, 1, 0, null), "Imported 1 file, 0 failed.");
  assert.equal(importSummary(english, 7, 2, null), "Imported 7 files, 2 failed.");
});

test("files already imported are named only when there are some", () => {
  assert.equal(alreadyImportedText(english, 0), null);
  assert.equal(alreadyImportedText(english, 1), "1 was already imported.");
  assert.equal(alreadyImportedText(english, 3), "3 were already imported.");
  assert.equal(alreadyImportedText(english, 1200, (value) => value.toLocaleString("en")), "1,200 were already imported.");
});

test("every form is a key in the locale tables", async () => {
  const { readFileSync } = await import("node:fs");
  const table = JSON.parse(readFileSync(new URL("../locales/tr.json", import.meta.url), "utf8")) as Record<string, string>;
  const keys: string[] = [];
  const collect = (key: string) => {
    keys.push(key);
    return key;
  };
  for (const [a, b] of [[1, 1], [1, 2], [2, 1], [2, 2], [1, null], [2, null]]) importSummary(collect, a!, 0, b);
  for (const count of [1, 2]) alreadyImportedText(collect, count);
  for (const key of keys) assert.ok(table[key], key);
});
