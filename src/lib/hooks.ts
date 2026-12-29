import { listen, type EventCallback } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";

import {
  api,
  events,
  type DestinationConfig,
  type FileRequest,
  type Job,
  type LocalApiState,
  type PresetInfo,
  type Settings,
  type ShortLinkDefinition,
  type UpdateStatus,
  type UploadRecord,
  type WatchOverview,
} from "./api";
import { libraryApi, libraryEvents, type IndexStatus, type LibraryOverview } from "./library";
import { keepSameItems, sameList, sameValue, sharedValue, type SharedValue } from "./sharedValue";

/** Subscribes to a Rust event for the lifetime of the component. */
export function useTauriEvent<T>(name: string, handler: EventCallback<T>) {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;
  useEffect(() => {
    const unlisten = listen<T>(name, (event) => handlerRef.current(event));
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [name]);
}

/**
 * Loads a value from Rust and reloads it whenever one of `eventNames`
 * fires, so every window stays in sync with the app's state.
 */
export function useLive<T>(load: () => Promise<T>, eventNames: string[], initial: T): [T, () => void] {
  const [value, setValue] = useState<T>(initial);
  const loadRef = useRef(load);
  loadRef.current = load;
  const generation = useRef(0);

  const refresh = useCallback(() => {
    const current = ++generation.current;
    loadRef.current()
      .then((next) => {
        if (current === generation.current) setValue(next);
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    refresh();
    const stops = eventNames.map((name) => listen(name, refresh));
    return () => {
      stops.forEach((stop) => stop.then((unlisten) => unlisten()));
    };
  }, [refresh, eventNames.join("|")]);

  return [value, refresh];
}

/** A value from Rust, loaded again whenever one of `eventNames` fires. */
function sharedEvents<T>(load: () => Promise<T>, eventNames: string[], initial: T): SharedValue<T> {
  const watch = (changed: () => void) => {
    const stops = eventNames.map((name) => listen(name, changed));
    return () => stops.forEach((stop) => stop.then((unlisten) => unlisten()));
  };
  return sharedValue(load, watch, initial);
}

/** `useLive` for a value that several views of a window show at once and
 * that takes a while: they share one load (see `sharedValue`). */
export function sharedLive<T>(load: () => Promise<T>, eventNames: string[], initial: T): () => [T, () => void] {
  const shared = sharedEvents(load, eventNames, initial);
  return () => [useSyncExternalStore(shared.subscribe, shared.get), shared.refresh];
}

export const useDestinations = () =>
  useLive<DestinationConfig[]>(api.listDestinations, [events.destinationsChanged, events.languageChanged], []);

/** Every preset with its kind and capabilities; they don't change while
 * the app runs. Empty until they've loaded. */
export const usePresetInfos = () => useLive<PresetInfo[]>(api.storagePresets, [], [])[0];

const jobs: SharedValue<Job[]> = sharedEvents<Job[]>(
  () => api.listJobs().then((next) => keepSameItems(jobs.get(), next)),
  [events.jobsChanged],
  [],
);

/** The upload jobs. They change several times a second during an upload; a
 * job that didn't change stays the same object. */
export const useJobs = (): [Job[], () => void] => [useSyncExternalStore(jobs.subscribe, jobs.get), jobs.refresh];

/** The jobs `matches` picks: a new list only when one of those changed. */
function useJobsWhere(matches: (job: Job) => boolean): Job[] {
  const last = useRef<{ all: Job[]; picked: Job[] }>({ all: [], picked: [] });
  return useSyncExternalStore(jobs.subscribe, () => {
    const all = jobs.get();
    if (last.current.all !== all) {
      const picked = all.filter(matches);
      last.current = { all, picked: sameList(last.current.picked, picked) ? last.current.picked : picked };
    }
    return last.current.picked;
  });
}

const isActiveJob = (job: Job) => job.state.kind !== "succeeded" && job.state.kind !== "cancelled";
const isFailedJob = (job: Job) => job.state.kind === "failed";

/** The jobs still going, waiting or failed. */
export const useActiveJobs = () => useJobsWhere(isActiveJob);
export const useFailedJobs = () => useJobsWhere(isFailedJob);
/** Whether there's any of `useActiveJobs`, for a view that must not render
 * with every step of an upload. */
export const useHasActiveJobs = () => useSyncExternalStore(jobs.subscribe, () => jobs.get().some(isActiveJob));

export const useRequests = () => useLive<FileRequest[]>(api.listRequests, [events.requestsChanged], []);

/** The whole history, newest first. The panel shows a few: `useRecentUploads`. */
export const useHistory = sharedLive<UploadRecord[]>(() => api.listHistory(), [events.historyChanged, libraryEvents.libraryChanged], []);

/** The newest `limit` uploads. */
export const useRecentUploads = (limit: number) =>
  useLive<UploadRecord[]>(() => api.recentUploads(limit), [events.historyChanged, libraryEvents.libraryChanged], [])[0];

let lastOverview: LibraryOverview | null = null;

/** An overview whose lists are the last one's where nothing in them changed. */
function keepOverview(next: LibraryOverview): LibraryOverview {
  const last = lastOverview;
  if (last) {
    if (sameValue(last.tags, next.tags)) next.tags = last.tags;
    if (sameValue(last.collections, next.collections)) next.collections = last.collections;
    if (sameValue(last.galleries, next.galleries)) next.galleries = last.galleries;
  }
  return (lastOverview = next);
}

const emptyOverview: LibraryOverview = { tags: [], collections: [], galleries: [], starred: 0 };

/** Tags, collections, galleries and the starred count (the Library sidebar). */
export const useLibraryOverview = sharedLive<LibraryOverview>(
  () => libraryApi.overview().then(keepOverview),
  [libraryEvents.libraryChanged, events.historyChanged, events.destinationsChanged],
  emptyOverview,
);

export const useTextIndexStatus = () =>
  useLive<IndexStatus | null>(libraryApi.textIndexStatus, [libraryEvents.textIndexChanged, events.settingsChanged], null);

export const useSettings = () => useLive<Settings | null>(api.getSettings, [events.settingsChanged], null);

export const useLocalApi = () => useLive<LocalApiState | null>(api.localApiState, [events.localApiChanged], null);

export const useWatched = () =>
  useLive<WatchOverview | null>(api.watchedFolders, [events.watchedChanged, events.destinationsChanged], null);

export const useUpdateStatus = () => useLive<UpdateStatus>(api.updateStatus, [events.updateChanged], { kind: "idle" });

/** True while the user has text selected (a file name or link in a detail
 * pane), when Ctrl+C must copy that text rather than the selected item. */
export function hasTextSelection() {
  return (window.getSelection()?.toString() ?? "").length > 0;
}

/** Shows "Copied" (or similar) for a moment after an action. */
export function useFlag(duration = 1500): [boolean, () => void] {
  const [on, setOn] = useState(false);
  const timer = useRef<number | undefined>(undefined);
  const trigger = useCallback(() => {
    setOn(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setOn(false), duration);
  }, [duration]);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return [on, trigger];
}

/**
 * Click, Ctrl+click, and Shift+click selection over an ordered list of
 * IDs, like a File Explorer list.
 */
export function useSelection(ids: string[]) {
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const anchor = useRef<string | null>(null);

  // Drop IDs that disappeared (deleted, filtered out).
  useEffect(() => {
    setSelected((current) => {
      if (current.size === 0) return current;
      const there = new Set(ids);
      const next = new Set([...current].filter((id) => there.has(id)));
      return next.size === current.size ? current : next;
    });
  }, [ids]);

  const click = useCallback(
    (id: string, event: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) => {
      if (event.shiftKey && anchor.current && ids.includes(anchor.current)) {
        const [from, to] = [ids.indexOf(anchor.current), ids.indexOf(id)].sort((a, b) => a - b);
        setSelected(new Set(ids.slice(from, to + 1)));
        return;
      }
      anchor.current = id;
      if (event.ctrlKey || event.metaKey) {
        setSelected((current) => {
          const next = new Set(current);
          if (next.has(id)) next.delete(id);
          else next.add(id);
          return next;
        });
      } else {
        setSelected(new Set([id]));
      }
    },
    [ids],
  );

  /** Arrow key navigation; returns the newly selected ID. */
  const move = useCallback(
    (delta: number) => {
      if (ids.length === 0) return null;
      const current = anchor.current && ids.includes(anchor.current) ? ids.indexOf(anchor.current) : -1;
      const next = ids[Math.max(0, Math.min(ids.length - 1, current + delta))];
      anchor.current = next;
      setSelected(new Set([next]));
      return next;
    },
    [ids],
  );

  const set = useCallback((next: string[]) => {
    anchor.current = next[0] ?? null;
    setSelected(new Set(next));
  }, []);

  return { selected, click, move, set };
}

/**
 * How many rows of a long list to render: the first ones, then twice as many
 * each time before the end of them scrolls into view. Put `end` on an empty
 * element after the last row while there's more (`hasMore`); `scroller` is
 * the selector of what scrolls. Another `list` starts over.
 */
export function useGrowingCount(total: number, first: number, scroller: string, list: unknown = null) {
  const [count, setCount] = useState(first);
  const [shownList, setShownList] = useState(list);
  if (shownList !== list) {
    setShownList(list);
    setCount(first);
  }
  const hasMore = total > count;
  const [end, setEnd] = useState<HTMLElement | null>(null);
  useEffect(() => {
    if (!end) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) setCount((current) => current * 2);
      },
      { root: end.closest(scroller), rootMargin: "1500px 0px" },
    );
    observer.observe(end);
    return () => observer.disconnect();
    // Observed again after each addition: the end may still be in view.
  }, [end, count, scroller]);
  /** Renders the row at `index` too, and some after it. */
  const include = useCallback((index: number) => setCount((current) => (index < current ? current : index + first)), [first]);
  return { count, hasMore, end: setEnd, include };
}

/** The built-in link shorteners (the shared short-link-providers.json),
 * read once; null until they're there. */
let shortLinkProviders: ShortLinkDefinition[] | null = null;
export function useShortLinkProviders(): ShortLinkDefinition[] | null {
  const [providers, setProviders] = useState(shortLinkProviders);
  useEffect(() => {
    if (providers) return;
    let current = true;
    api
      .shortLinkProviders()
      .then((result) => {
        shortLinkProviders = result.providers;
        if (current) setProviders(result.providers);
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [providers]);
  return providers;
}

/** The system's "reduce motion" (Windows: Animation effects off; Linux:
 * GTK animations off), which the webview reports as
 * `prefers-reduced-motion`. */
export function useReducedMotion(): boolean {
  const query = "(prefers-reduced-motion: reduce)";
  const [reduced, setReduced] = useState(() => window.matchMedia(query).matches);
  useEffect(() => {
    const list = window.matchMedia(query);
    const change = () => setReduced(list.matches);
    list.addEventListener("change", change);
    return () => list.removeEventListener("change", change);
  }, []);
  return reduced;
}

/** A progress fraction in 4% steps when motion is reduced, so the bar
 * jumps less often instead of gliding. */
export function steppedProgress(fraction: number, reduced: boolean): number {
  return reduced ? Math.floor(fraction * 25) / 25 : fraction;
}
