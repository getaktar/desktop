import assert from "node:assert/strict";
import { test } from "node:test";

import { emptyNote, noteFilename, noteHasChanges } from "./note.ts";

test("names a note's file", () => {
  // The same table as the Mac app's NoteDraftTests.
  const cases: [string, string, boolean, string][] = [
    ["", "# Release notes\n\nHello", false, "Release notes.md"],
    ["", "\n\n- [ ] Buy milk", false, "[ ] Buy milk.md"],
    ["", "Plain words here.", true, "Plain words here.txt"],
    ["", "", false, "note.md"],
    ["", "```\n", false, "note.md"],
    ["Plan", "x", false, "Plan.md"],
    ["Plan v1.2", "x", false, "Plan v1.2.md"],
    ["deploy.sh", "x", false, "deploy.sh"],
    ["Notes.MD", "x", true, "Notes.MD"],
    ["a/b:c", "x", false, "a b c.md"],
    [".md", "x", false, "md.md"],
    ["", "word ".repeat(40), false, `${"word ".repeat(12).trim()}.md`],
  ];
  for (const [name, text, plain, expected] of cases) assert.equal(noteFilename({ name, text, format: plain ? "plain" : "markdown" }), expected);
});

test("knows whether there's something new to share", () => {
  assert.equal(noteHasChanges(emptyNote()), false);
  assert.equal(noteHasChanges({ ...emptyNote(), text: " \n" }), false);
  assert.equal(noteHasChanges({ ...emptyNote(), text: "a" }), true);
  assert.equal(noteHasChanges({ ...emptyNote(), text: "a", sharedText: "a" }), false);
});
