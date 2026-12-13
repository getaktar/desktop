// Library previews of uploads on a destination with Aktar Edge read the
// bucket, never the public link. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { edgeDestinationIds, publicReadURL, readsSigned, SignedLinks } from "./ownReads.ts";

const destinations = [
  { id: "r2", edge: { url: "https://files.example.com", mode: "route" } },
  { id: "b2", edge: null },
  { id: "webdav" },
];

test("only destinations with Edge are read through presigned links", () => {
  const ids = edgeDestinationIds(destinations);
  assert.deepEqual([...ids], ["r2"]);
  assert.equal(readsSigned({ destinationId: "r2" }, ids), true);
  assert.equal(readsSigned({ destinationId: "b2" }, ids), false);
  assert.equal(readsSigned({ destinationId: "webdav" }, ids), false);
  assert.equal(readsSigned({ destinationId: "removed" }, ids), false);
});

test("the public link is read only without Edge", () => {
  const ids = edgeDestinationIds(destinations);
  assert.equal(publicReadURL({ destinationId: "r2", publicUrl: "https://files.example.com/a.png" }, ids), null);
  assert.equal(publicReadURL({ destinationId: "b2", publicUrl: "https://f.example.org/a.png" }, ids), "https://f.example.org/a.png");
});

test("presigned links are reused for 50 minutes", () => {
  const links = new SignedLinks();
  assert.equal(links.get("a", 0), null);
  links.set("a", "https://bucket.example/a?X-Amz-Signature=1", 1000);
  assert.equal(links.get("a", 1000 + 49 * 60 * 1000), "https://bucket.example/a?X-Amz-Signature=1");
  assert.equal(links.get("a", 1000 + 50 * 60 * 1000), null);
  assert.equal(links.get("a", 1000), null);
});
