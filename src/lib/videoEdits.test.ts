// The trim editor's edit list rules (src/lib/videoEdits.ts), the same
// cases as src-tauri/src/video_edit/edits.rs's tests. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  cut,
  gapAt,
  isAllMuted,
  isUnchanged,
  keptRanges,
  mute,
  muteAll,
  mutedKept,
  normalized,
  original,
  outputDuration,
  playable,
  restore,
  toOutput,
  toSource,
  trim,
  trimOf,
  withSpeed,
  type Edits,
} from "./videoEdits.ts";

test("kept ranges from trims and cuts", () => {
  assert.deepEqual(keptRanges(10, 0, 10, []), [[0, 10]]);
  assert.deepEqual(keptRanges(10, 1, 9, [[3, 4]]), [[1, 3], [4, 9]]);
  assert.deepEqual(keptRanges(10, 0, 10, [[2, 4], [3, 5], [9.5, 12]]), [[0, 2], [5, 9.5]]);
  assert.deepEqual(keptRanges(10, 0, 10, [[0, 2]]), [[2, 10]]);
  assert.deepEqual(keptRanges(10, 0, 10, [[0.01, 5]]), [[5, 10]]);
  assert.deepEqual(keptRanges(10, 2, 4, [[1, 5]]), []);
});

test("normalized reads leniently", () => {
  const edits = normalized({ ranges: [[5, 3], [8, 20]], speed: 3, muted: [[-1, 0.5]] }, 10);
  assert.deepEqual(edits, { version: 1, duration: 10, ranges: [[8, 10]], muted: [[0, 0.5]], speed: 1 });
  assert.deepEqual(normalized(null, 4).ranges, [[0, 4]]);
});

test("unchanged until something changes", () => {
  const edits = original(10);
  assert.ok(isUnchanged(edits));
  assert.ok(!isUnchanged(withSpeed(edits, 2)));
  assert.ok(!isUnchanged(trim(edits, 1, 10)));
  assert.ok(!isUnchanged(mute(edits, [2, 3])));
  // Muting what's cut changes nothing.
  const trimmed = trim(edits, 0, 8);
  assert.deepEqual(mutedKept(mute(trimmed, [8.5, 9])), []);
});

test("time mapping with speed", () => {
  const edits: Edits = { ...original(10), ranges: [[1, 3], [5, 9]], speed: 2 };
  assert.equal(outputDuration(edits), 3);
  assert.equal(toOutput(edits, 1), 0);
  assert.equal(toOutput(edits, 3), 1);
  assert.equal(toOutput(edits, 5), 1);
  assert.equal(toOutput(edits, 9), 3);
  assert.equal(toOutput(edits, 4), null);
  assert.equal(toSource(edits, 0), 1);
  assert.equal(toSource(edits, 1.5), 6);
  assert.equal(toSource(edits, 99), 9);
  for (const t of [1.2, 2.5, 5.5, 8.9]) assert.ok(Math.abs(toSource(edits, toOutput(edits, t)!) - t) < 1e-9);
});

test("trim keeps cuts, cut and restore", () => {
  let edits = cut(original(10), [4, 6]);
  assert.deepEqual(edits.ranges, [[0, 4], [6, 10]]);
  edits = trim(edits, 1, 9);
  assert.deepEqual(edits.ranges, [[1, 4], [6, 9]]);
  assert.deepEqual(trimOf(edits), [1, 9]);
  const gap = gapAt(edits, 5);
  assert.deepEqual(gap, [4, 6]);
  assert.equal(gapAt(edits, 3), null);
  assert.deepEqual(restore(edits, gap!).ranges, [[1, 9]]);
  // Cutting everything is refused.
  assert.deepEqual(cut(edits, [0, 10]), edits);
});

test("mute ranges and the whole video", () => {
  let edits = mute(original(10), [2, 4]);
  edits = mute(edits, [3, 5]);
  assert.deepEqual(edits.muted, [[2, 5]]);
  assert.deepEqual(mute(edits, [3, 4], false).muted, [[2, 3], [4, 5]]);
  assert.ok(!isAllMuted(edits));
  assert.ok(isAllMuted(muteAll(edits, true)));
  assert.deepEqual(muteAll(edits, false).muted, []);
});

test("playback skips cut parts", () => {
  const edits: Edits = { ...original(10), ranges: [[1, 3], [5, 9]] };
  assert.equal(playable(edits, 0), 1);
  assert.equal(playable(edits, 2), 2);
  assert.equal(playable(edits, 3.5), 5);
  assert.equal(playable(edits, 9), null);
});
