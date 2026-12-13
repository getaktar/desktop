// A dialog's form inside the destination form: its submit must not save the
// destination (React bubbles submits through portals). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { dialogSubmit, isOwnSubmit } from "./forms.ts";

interface FakeEvent {
  target: unknown;
  currentTarget: unknown;
  defaultPrevented: boolean;
  stopped: boolean;
  preventDefault(): void;
  stopPropagation(): void;
}

/** Bubbles a submit from `path[0]` up the React tree like React does,
 * calling each element's handler until one stops propagation. */
function bubble(path: { element: object; onSubmit: (event: FakeEvent) => void }[]): FakeEvent {
  const event: FakeEvent = {
    target: path[0].element,
    currentTarget: null,
    defaultPrevented: false,
    stopped: false,
    preventDefault() {
      this.defaultPrevented = true;
    },
    stopPropagation() {
      this.stopped = true;
    },
  };
  for (const { element, onSubmit } of path) {
    event.currentTarget = element;
    onSubmit(event);
    if (event.stopped) break;
  }
  return event;
}

function outerForm(saves: string[]) {
  return {
    element: { name: "destination form" },
    onSubmit: (event: FakeEvent) => {
      event.preventDefault();
      if (isOwnSubmit(event)) saves.push("saved");
    },
  };
}

test("a dialog's submit runs its own handler and never reaches the outer form", () => {
  const calls: string[] = [];
  const saves: string[] = [];
  const event = bubble([{ element: { name: "edge sheet" }, onSubmit: dialogSubmit(() => void calls.push("continue")) }, outerForm(saves)]);
  assert.deepEqual(calls, ["continue"]);
  assert.deepEqual(saves, []);
  assert.equal(event.defaultPrevented, true);
  assert.equal(event.stopped, true);
});

test("the outer form ignores a submit from a nested form that doesn't stop it", () => {
  const saves: string[] = [];
  bubble([{ element: { name: "old style sheet" }, onSubmit: (event) => event.preventDefault() }, outerForm(saves)]);
  assert.deepEqual(saves, []);
});

test("the outer form still saves on its own submit", () => {
  const saves: string[] = [];
  bubble([outerForm(saves)]);
  assert.deepEqual(saves, ["saved"]);
});

test("async dialog handlers stop the event before they await", async () => {
  let resolved = false;
  const event = bubble([
    {
      element: {},
      onSubmit: dialogSubmit(async () => {
        await Promise.resolve();
        resolved = true;
      }),
    },
  ]);
  assert.equal(event.stopped, true);
  assert.equal(resolved, false);
  await Promise.resolve();
  await Promise.resolve();
  assert.equal(resolved, true);
});
