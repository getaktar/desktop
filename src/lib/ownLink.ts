// The upload's own limited link (docs/aktar-edge.md in the Mac repo, E2):
// its Edge links answer and whether it was seen used up, for the Library
// and the panel, which each read it in their own window.

import { useEffect, useState } from "react";

import { api, type DestinationConfig, type EdgeRecordLinks, type UploadRecord } from "./api";
import { ownLinkLimited, ownLinkUsedUp, parseUsedUp, prunedUsedUp, USED_UP_STORAGE_KEY } from "./usedUp";

/** One `edge_record_links` call per record at a time: the Edge links
 * section and the link row ask together when the details open. */
const loading = new Map<string, Promise<EdgeRecordLinks>>();
export function recordLinks(recordId: string): Promise<EdgeRecordLinks> {
  let pending = loading.get(recordId);
  if (!pending) {
    pending = api.edgeRecordLinks(recordId).finally(() => loading.delete(recordId));
    loading.set(recordId, pending);
  }
  return pending;
}

/** Records whose own limited link was seen used up, for menus built on a
 * click (the row's and the side panel's More menu), which can't wait for an
 * answer: unknown keeps today's menu. Kept in localStorage, which every
 * window reads, so they stay used up after a relaunch (a used-up link never
 * opens again) until the record is deleted for good. */
let cache: { raw: string | null; ids: Set<string> } = { raw: null, ids: new Set() };

function storage(): Storage | null {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

function seenUsedUp(): Set<string> {
  const raw = storage()?.getItem(USED_UP_STORAGE_KEY) ?? null;
  if (raw !== cache.raw) cache = { raw, ids: new Set(parseUsedUp(raw)) };
  return cache.ids;
}

function keepUsedUp(ids: string[]) {
  try {
    storage()?.setItem(USED_UP_STORAGE_KEY, JSON.stringify(ids));
  } catch {
    // A full or missing store keeps this launch's answers only.
  }
}

/** Whether the record's own limited link was seen used up, in any window or an earlier launch. */
export function ownLinkSeenUsedUp(recordId: string): boolean {
  return seenUsedUp().has(recordId);
}

function markUsedUp(recordId: string) {
  const ids = seenUsedUp();
  if (!ids.has(recordId)) keepUsedUp([...ids, recordId]);
}

/** Drops the records that are gone from history (deleted for good). Call
 * with the whole history once it has loaded. */
export function forgetGoneUsedUp(records: readonly { id: string }[]) {
  const ids = [...seenUsedUp()];
  const kept = prunedUsedUp(ids, new Set(records.map((record) => record.id)));
  if (kept.length !== ids.length) keepUsedUp(kept);
}

/** Whether the upload's own limited link (Upload with a Download Limit) is
 * used up, from the same `GET limits` the Edge links read. False while
 * loading or without an answer, so the row stays as it is. */
export function useOwnLinkUsedUp(record: UploadRecord | null, destinations: DestinationConfig[], version = 0): boolean {
  const limited = !!record && ownLinkLimited(record, destinations);
  const id = record?.id ?? null;
  const [usedUp, setUsedUp] = useState<{ id: string; value: boolean } | null>(null);
  useEffect(() => {
    // Seen used up already: it stays so, no need to ask.
    if (!limited || !id || ownLinkSeenUsedUp(id)) return;
    let current = true;
    recordLinks(id)
      .then((links) => {
        // A used-up link never opens again, so a later answer doesn't undo it.
        const value = ownLinkUsedUp(links) || ownLinkSeenUsedUp(id);
        if (value) markUsedUp(id);
        if (current) setUsedUp({ id, value });
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [id, limited, version]);
  return limited && ((usedUp?.id === id && usedUp.value) || (!!id && ownLinkSeenUsedUp(id)));
}
