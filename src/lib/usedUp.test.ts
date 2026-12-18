// The used-up state of an upload's own limited link. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { goesToTrash, ownLinkLimited, ownLinkUsedUp, parseUsedUp, prunedUsedUp, splitWithoutUsedUp, withoutUsedUp } from "./usedUp.ts";

const destinations = [
  { id: "r2", edge: { url: "https://files.example.com", mode: "route" } },
  { id: "b2", edge: null },
];

test("only a limited key on a destination with Edge asks for its limit", () => {
  assert.equal(ownLinkLimited({ destinationId: "r2", objectKey: "aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/a.png" }, destinations), true);
  assert.equal(ownLinkLimited({ destinationId: "r2", objectKey: "2026/a.png" }, destinations), false);
  assert.equal(ownLinkLimited({ destinationId: "r2", objectKey: "2026/aktar-limited/a.png" }, destinations), false);
  assert.equal(ownLinkLimited({ destinationId: "b2", objectKey: "aktar-limited/x/a.png" }, destinations), false);
  assert.equal(ownLinkLimited({ destinationId: "removed", objectKey: "aktar-limited/x/a.png" }, destinations), false);
});

test("the row says Used up only when the limit says so", () => {
  assert.equal(ownLinkUsedUp({ own: { state: "usedUp" } }), true);
  assert.equal(ownLinkUsedUp({ own: { state: "open" } }), false);
  // Unknown, loading or no answer keep today's row.
  assert.equal(ownLinkUsedUp({ own: { state: "unknown" } }), false);
  assert.equal(ownLinkUsedUp({ own: null }), false);
  assert.equal(ownLinkUsedUp(null), false);
  assert.equal(ownLinkUsedUp(undefined), false);
});

test("bulk copy skips only the records known to be used up", () => {
  const records = [{ id: "a" }, { id: "b" }, { id: "c" }];
  const seen = new Set(["b"]);
  assert.deepEqual(withoutUsedUp(records, (id) => seen.has(id)), [{ id: "a" }, { id: "c" }]);
  assert.deepEqual(withoutUsedUp(records, () => false), records);
  assert.deepEqual(withoutUsedUp(records, () => true), []);
});

test("a limited upload is deleted for good, not moved to the trash", () => {
  const withTrash = [{ id: "r2" }, { id: "b2", trash: false }];
  assert.equal(goesToTrash({ destinationId: "r2", objectKey: "2026/a.png" }, withTrash), true);
  assert.equal(goesToTrash({ destinationId: "r2", objectKey: "aktar-limited/b7Hc2Jk9LmN4pQ6rS8tU0v/a.png" }, withTrash), false);
  assert.equal(goesToTrash({ destinationId: "b2", objectKey: "2026/a.png" }, withTrash), false);
  assert.equal(goesToTrash({ destinationId: "removed", objectKey: "2026/a.png" }, withTrash), false);
});

test("the used-up list reads back what was kept and drops records deleted for good", () => {
  assert.deepEqual(parseUsedUp(JSON.stringify(["a", "b"])), ["a", "b"]);
  assert.deepEqual(parseUsedUp(null), []);
  assert.deepEqual(parseUsedUp("not json"), []);
  assert.deepEqual(parseUsedUp(JSON.stringify({ a: 1 })), []);
  assert.deepEqual(parseUsedUp(JSON.stringify(["a", 2, null])), ["a"]);
  assert.deepEqual(prunedUsedUp(["a", "b", "c"], new Set(["a", "c", "d"])), ["a", "c"]);
});

test("Download as ZIP skips records known to be used up, as Used up", () => {
  const split = { eligible: ["a", "b", "c"], ineligible: [{ id: "d", name: "d.png", reason: "encrypted" }], reasons: [{ reason: "encrypted", message: "Encrypted", count: 1 }], bytes: 30 };
  const seen = (id: string) => id === "a" || id === "c";
  const result = splitWithoutUsedUp(split, seen, "Used up");
  assert.deepEqual(result.eligible, ["b"]);
  assert.deepEqual(
    result.ineligible.map((item) => [item.id, item.reason]),
    [["d", "encrypted"], ["a", "usedUp"], ["c", "usedUp"]],
  );
  assert.deepEqual(result.reasons, [{ reason: "usedUp", message: "Used up", count: 2 }, { reason: "encrypted", message: "Encrypted", count: 1 }]);
  assert.equal(result.bytes, 30);
  // None known: the split is left as it is.
  assert.equal(splitWithoutUsedUp(split, () => false, "Used up"), split);
});
