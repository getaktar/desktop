import assert from "node:assert/strict";
import { test } from "node:test";

import { keepSameItems, samePropsBut, sameValue, sharedValue } from "./sharedValue.ts";

const wait = (milliseconds: number) => new Promise((done) => setTimeout(done, milliseconds));

/** Counts loads, each done when `finish` is called. */
function source() {
  let loads = 0;
  let watchers = 0;
  let changed = () => {};
  const waiting: (() => void)[] = [];
  const shared = sharedValue<number>(
    () => {
      const load = ++loads;
      return new Promise((done) => waiting.push(() => done(load)));
    },
    (tell) => {
      watchers++;
      changed = tell;
      return () => {
        watchers--;
      };
    },
    0,
  );
  return {
    shared,
    loads: () => loads,
    watchers: () => watchers,
    change: () => changed(),
    finish: async () => {
      waiting.splice(0).forEach((done) => done());
      await wait(0);
    },
  };
}

test("every view gets the one load", async () => {
  const { shared, loads, watchers, finish } = source();
  let told = 0;
  const leave = [1, 2, 3].map(() => shared.subscribe(() => told++));
  assert.equal(loads(), 1);
  assert.equal(watchers(), 1);
  assert.equal(shared.get(), 0);
  await finish();
  assert.equal(shared.get(), 1);
  assert.equal(told, 3);
  leave[0]();
  leave[1]();
  assert.equal(watchers(), 1);
  leave[2]();
  assert.equal(watchers(), 0);
  // Not kept while nobody shows it, and loaded again for the next one.
  assert.equal(shared.get(), 0);
  shared.subscribe(() => {});
  assert.equal(loads(), 2);
});

test("many changes are one more load", async () => {
  const { shared, loads, change, finish } = source();
  shared.subscribe(() => {});
  await finish();
  change();
  change();
  await wait(20);
  assert.equal(loads(), 2);
  // While that one runs: one more after it, not one each.
  for (let i = 0; i < 5; i++) {
    change();
    await wait(12);
  }
  assert.equal(loads(), 2);
  await finish();
  assert.equal(shared.get(), 2);
  assert.equal(loads(), 3);
  await finish();
  assert.equal(shared.get(), 3);
  assert.equal(loads(), 3);
});

test("a load that fails keeps the value", async () => {
  let fails = false;
  const shared = sharedValue<string>(
    () => (fails ? Promise.reject(new Error("no")) : Promise.resolve("a")),
    () => () => {},
    "",
  );
  shared.subscribe(() => {});
  await wait(0);
  assert.equal(shared.get(), "a");
  fails = true;
  shared.refresh();
  await wait(0);
  assert.equal(shared.get(), "a");
  fails = false;
  shared.refresh();
  await wait(0);
  assert.equal(shared.get(), "a");
});

test("what didn't change stays the same object", () => {
  const before = [{ id: "a", at: { progress: 1 } }, { id: "b", at: { progress: 1 } }];
  const changed = keepSameItems(before, [{ id: "a", at: { progress: 1 } }, { id: "b", at: { progress: 2 } }]);
  assert.equal(changed[0], before[0]);
  assert.notEqual(changed[1], before[1]);
  assert.equal(changed[1].at.progress, 2);
  assert.equal(keepSameItems(before, structuredClone(before)), before);
});

test("another order, or an item gone, is another list", () => {
  const before = [{ id: "a" }, { id: "b" }];
  assert.deepEqual(keepSameItems(before, [{ id: "b" }, { id: "a" }]), [{ id: "b" }, { id: "a" }]);
  assert.deepEqual(keepSameItems(before, [{ id: "b" }]), [{ id: "b" }]);
  assert.ok(sameValue({ tags: ["x"] }, { tags: ["x"] }));
  assert.ok(!sameValue({ tags: ["x"] }, { tags: ["y"] }));
});

test("memo props: the data by what it says, the rest by being the same", () => {
  const same = samePropsBut<{ record: object; selected: boolean; actions: object; views?: object }>("record", "views");
  const actions = { click: () => {} };
  const props = { record: { id: "1", tagIds: ["a"] }, selected: false, actions };
  // The history read again: another object that says the same.
  assert.ok(same(props, { ...props, record: { id: "1", tagIds: ["a"] } }));
  // A star, a tag or a thumbnail is in the record.
  assert.ok(!same(props, { ...props, record: { id: "1", tagIds: ["a", "b"] } }));
  assert.ok(!same(props, { ...props, record: { id: "1", tagIds: ["a"], starredAt: 5 } }));
  assert.ok(!same(props, { ...props, record: { id: "1", tagIds: ["a"], thumbnailPath: "x" } }));
  assert.ok(!same(props, { ...props, selected: true }));
  // Other functions look the same as data, so they never count as such.
  assert.ok(!same(props, { ...props, actions: { click: () => {} } }));
  assert.ok(!same(props, { ...props, views: { views: 1 } }));
  assert.ok(!same({ ...props, views: { views: 1 } }, props));
  assert.ok(same({ ...props, views: { views: 1 } }, { ...props, views: { views: 1 } }));
});
