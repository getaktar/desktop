/** A value that several views of a window show at once. */
export interface SharedValue<T> {
  /** For `useSyncExternalStore`: the value is loaded while anyone listens. */
  subscribe: (listener: () => void) => () => void;
  get: () => T;
  refresh: () => void;
}

/**
 * Loads a value once for everyone who shows it, one load at a time: what
 * changes while it loads is loaded right after, however often it changed.
 * `watch` calls `changed` whenever the value may be another one, until the
 * function it returns is called.
 */
export function sharedValue<T>(load: () => Promise<T>, watch: (changed: () => void) => () => void, initial: T): SharedValue<T> {
  const listeners = new Set<() => void>();
  let value = initial;
  let isLoading = false;
  let isStale = false;
  let stop = () => {};
  let timer: ReturnType<typeof setTimeout> | undefined;

  const refresh = () => {
    if (isLoading) {
      isStale = true;
      return;
    }
    isLoading = true;
    isStale = false;
    load()
      .then((next) => {
        if (listeners.size === 0) return;
        value = next;
        listeners.forEach((listener) => listener());
      })
      .catch(() => {})
      .finally(() => {
        isLoading = false;
        if (isStale && listeners.size > 0) refresh();
      });
  };

  // One change is often told two ways, one right after the other.
  const refreshSoon = () => {
    timer ??= setTimeout(() => {
      timer = undefined;
      if (listeners.size > 0) refresh();
    }, 10);
  };

  const subscribe = (listener: () => void) => {
    listeners.add(listener);
    if (listeners.size === 1) {
      stop = watch(refreshSoon);
      refresh();
    }
    return () => {
      listeners.delete(listener);
      if (listeners.size > 0) return;
      stop();
      value = initial;
    };
  };

  return { subscribe, get: () => value, refresh };
}

/** The same as data: what Rust sends is a new object each time, changed or
 * not. */
export function sameValue(a: unknown, b: unknown): boolean {
  return a === b || JSON.stringify(a) === JSON.stringify(b);
}

/** For `memo`: the same props, those in `data` compared by what they say
 * and not by being the same object. Each change to the history reads all of
 * it again, as new records: a row whose record says the same isn't
 * rendered. Never name a prop with functions in it. */
export function samePropsBut<P extends object>(...data: (keyof P)[]): (before: Readonly<P>, after: Readonly<P>) => boolean {
  return (before, after) => {
    const names = new Set([...Object.keys(before), ...Object.keys(after)]) as Set<keyof P>;
    // What's cheap to compare first: most often the record is what's left.
    for (const name of names) if (!data.includes(name) && !Object.is(before[name], after[name])) return false;
    return data.every((name) => sameValue(before[name], after[name]));
  };
}

/** `next` with the items (and the list itself) that didn't change since
 * `previous` being the same objects, so only what changed renders again. */
export function keepSameItems<T extends { id: string }>(previous: T[], next: T[]): T[] {
  const before = new Map(previous.map((item) => [item.id, item]));
  const kept = next.map((item) => {
    const old = before.get(item.id);
    return old && sameValue(old, item) ? old : item;
  });
  return sameList(previous, kept) ? previous : kept;
}

/** The same items in the same order. */
export function sameList<T>(a: T[], b: T[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}
