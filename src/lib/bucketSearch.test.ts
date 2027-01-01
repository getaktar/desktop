import assert from "node:assert/strict";
import { test } from "node:test";

import { BucketIndex, fold, foldersContaining, MAX_SEARCH_RESULTS } from "./bucketSearch.ts";

const object = (key: string) => ({ key });
const keys = (list: { key: string }[]) => list.map((item) => item.key);

test("folds case and accents", () => {
  assert.equal(fold("Ésume\u0301 ÖZET"), "esume ozet");
});

test("finds names, not paths, and the folders on the way", () => {
  const index = new BucketIndex<{ key: string }>("");
  index.add([object("photos/2026/Café.png"), object("cafe-old/readme.md"), object("top.txt")]);
  const matches = index.find("cafe");
  assert.deepEqual(keys(matches.results), ["photos/2026/Café.png"]);
  assert.deepEqual(matches.folderResults, ["cafe-old/"]);
  assert.equal(matches.scanned, 3);
  assert.deepEqual(index.find("2026").folderResults, ["photos/2026/"]);
  assert.deepEqual(foldersContaining("a/b/c.png", "a/"), ["a/b/"]);
});

test("page by page finds the same as all at once", () => {
  const all = Array.from({ length: 3000 }, (_, n) => object(`d${n % 7}/x${n % 3}/File-${n}.png`));
  const paged = new BucketIndex<{ key: string }>("");
  let last = paged.find("file-1");
  for (let at = 0; at < all.length; at += 1000) {
    paged.add(all.slice(at, at + 1000), [`z${at}/`]);
    last = paged.find("file-1");
  }
  const whole = new BucketIndex<{ key: string }>("");
  whole.add(all, ["z0/", "z1000/", "z2000/"]);
  assert.deepEqual(last, whole.find("file-1"));
  assert.deepEqual(paged.find("x1"), whole.find("x1"));
  // Another search and back.
  assert.deepEqual(paged.find("file-1"), last);
});

test("the lists stay the same while nothing is added to them", () => {
  const index = new BucketIndex<{ key: string }>("");
  index.add([object("a.png")]);
  const before = index.find("a");
  index.add([object("b.txt")]);
  const after = index.find("a");
  assert.equal(after.results, before.results);
  assert.equal(after.folderResults, before.folderResults);
  assert.equal(after.scanned, 2);
  // What a page adds isn't put into the list that's being shown.
  index.add([object("aa.png")]);
  assert.deepEqual(keys(index.find("a").results), ["a.png", "aa.png"]);
  assert.deepEqual(keys(before.results), ["a.png"]);
});

test("stops at the most results it shows, and fills up after a removal", () => {
  const index = new BucketIndex<{ key: string }>("");
  index.add(Array.from({ length: MAX_SEARCH_RESULTS + 5 }, (_, n) => object(`${n}.png`)));
  assert.equal(index.find("png").results.length, MAX_SEARCH_RESULTS);
  index.remove("0.png");
  const { results } = index.find("png");
  assert.equal(results.length, MAX_SEARCH_RESULTS);
  assert.equal(results[0].key, "1.png");
});

test("puts an upload in place of the object with its key", () => {
  const index = new BucketIndex<{ key: string; size: number }>("in/");
  index.add([{ key: "in/a.png", size: 1 }, { key: "in/b.png", size: 1 }]);
  index.find("png");
  index.put({ key: "in/a.png", size: 2 });
  assert.deepEqual(index.find("png").results, [{ key: "in/b.png", size: 1 }, { key: "in/a.png", size: 2 }]);
  index.put({ key: "in/new/c.png", size: 3 });
  assert.deepEqual(index.find("new").folderResults, ["in/new/"]);
  assert.equal(index.size, 3);
});
