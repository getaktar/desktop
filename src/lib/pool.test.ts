import assert from "node:assert/strict";
import { test } from "node:test";

import { runPool } from "./pool.ts";

/** Work that ends when the test says so. */
function controlled() {
  const started: string[] = [];
  const ends = new Map<string, { ok: () => void; fail: (error: Error) => void }>();
  const work = (item: string) =>
    new Promise<void>((resolve, reject) => {
      started.push(item);
      ends.set(item, { ok: resolve, fail: reject });
    });
  const settle = () => new Promise<void>((resolve) => setImmediate(resolve));
  return { started, work, settle, ok: (item: string) => ends.get(item)!.ok(), fail: (item: string) => ends.get(item)!.fail(new Error(`no ${item}`)) };
}

test("runs at most the limit at a time, and starts one as another ends", async () => {
  const { started, work, settle, ok } = controlled();
  const run = runPool(["a", "b", "c", "d"], 2, work);
  assert.deepEqual(started, ["a", "b"]);
  ok("b");
  await settle();
  assert.deepEqual(started, ["a", "b", "c"]);
  ok("a");
  ok("c");
  await settle();
  ok("d");
  assert.deepEqual(await run, { done: ["a", "b", "c", "d"], failed: [], notStarted: [] });
});

test("starts nothing after a failure, waits for the running ones and says what happened to each", async () => {
  const { started, work, settle, ok, fail } = controlled();
  let finished = false;
  const run = runPool(["a", "b", "c", "d", "e"], 3, work).finally(() => (finished = true));
  fail("b");
  await settle();
  assert.deepEqual(started, ["a", "b", "c"]);
  assert.equal(finished, false);
  ok("a");
  fail("c");
  const result = await run;
  assert.deepEqual(result.done, ["a"]);
  assert.deepEqual(
    result.failed.map(({ item, error }) => [item, (error as Error).message]),
    [
      ["b", "no b"],
      ["c", "no c"],
    ],
  );
  assert.deepEqual(result.notStarted, ["d", "e"]);
  assert.deepEqual(started, ["a", "b", "c"]);
});

test("does nothing without items", async () => {
  assert.deepEqual(await runPool([], 4, () => Promise.reject(new Error("called"))), { done: [], failed: [], notStarted: [] });
});
