import { invoke } from "@tauri-apps/api/core";

import { events } from "./api";
import { sharedLive } from "./hooks";
import { sameValue } from "./sharedValue";

/** Link health (docs/checks-and-extras.md in the Mac repo, part 2): the
 * shared links' last known states, kept by src-tauri/src/link_health.rs. */
export type LinkHealthState =
  | "ok"
  | "not-found"
  | "forbidden"
  | "server-error"
  | "unreachable"
  | "certificate"
  | "short-link-broken"
  | "expiring"
  | "unchanged";

export interface LinkHealthEntry {
  state: LinkHealthState;
  broken: boolean;
  /** "Not found", "Certificate expired", ... */
  label: string;
  checkedAt: number;
  /** Unix milliseconds: first seen broken in a row of broken runs. */
  brokenSince?: number | null;
  /** Set aside with Ignore (Broken Links page), and when. */
  ignoredAt?: number | null;
}

export interface LinkHealthOverview {
  entries: Record<string, LinkHealthEntry>;
  running: boolean;
  done: number;
  total: number;
  lastRun: number | null;
}

export const linkHealthEvents = { changed: "link-health-changed" };

export const linkHealthApi = {
  overview: () => invoke<LinkHealthOverview>("link_health_overview"),
  /** Check Links Now: how many stopped working in this run. */
  checkNow: () => invoke<number>("check_links_now"),
  forget: (ids: string[]) => invoke<void>("link_health_forget", { ids }),
  /** Ignore, or Stop Ignoring. */
  setIgnored: (ids: string[], ignored: boolean) => invoke<void>("link_health_ignore", { ids, ignored }),
};

const EMPTY: LinkHealthOverview = { entries: {}, running: false, done: 0, total: 0, lastRun: null };

let last = EMPTY;

/** The entries that didn't change stay the same objects, and so do all of
 * them together: a check tells its progress after every link. */
function keepEntries(next: LinkHealthOverview): LinkHealthOverview {
  const before = last.entries;
  const ids = Object.keys(next.entries);
  let changed = ids.length !== Object.keys(before).length;
  for (const id of ids) {
    if (before[id] && sameValue(before[id], next.entries[id])) next.entries[id] = before[id];
    else changed = true;
  }
  if (!changed) next.entries = before;
  return (last = next);
}

const useSharedLinkHealth = sharedLive<LinkHealthOverview>(
  () => linkHealthApi.overview().then(keepEntries),
  [linkHealthEvents.changed, events.languageChanged],
  EMPTY,
);

export const useLinkHealth = () => useSharedLinkHealth()[0];
