// The upload's own limited link (docs/aktar-edge.md in the Mac repo, E2):
// its Edge links answer and whether it was seen used up, for the Library
// and the panel, which each read it in their own window.

import { useEffect, useState } from "react";

import { api, type DestinationConfig, type EdgeRecordLinks, type UploadRecord } from "./api";
import { ownLinkLimited, ownLinkUsedUp } from "./usedUp";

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

/** Records whose own limited link was last seen used up, for menus built
 * on a click (the row's and the side panel's More menu), which can't wait
 * for an answer: unknown keeps today's menu. */
const seenUsedUp = new Set<string>();

/** Whether the record's own limited link was seen used up in this window (the Library details or the panel's recent row). */
export function ownLinkSeenUsedUp(recordId: string): boolean {
  return seenUsedUp.has(recordId);
}

/** Whether the upload's own limited link (Upload with a Download Limit) is
 * used up, from the same `GET limits` the Edge links read. False while
 * loading or without an answer, so the row stays as it is. */
export function useOwnLinkUsedUp(record: UploadRecord | null, destinations: DestinationConfig[], version = 0): boolean {
  const limited = !!record && ownLinkLimited(record, destinations);
  const id = record?.id ?? null;
  const [usedUp, setUsedUp] = useState<{ id: string; value: boolean } | null>(null);
  useEffect(() => {
    if (!limited || !id) return;
    let current = true;
    recordLinks(id)
      .then((links) => {
        const value = ownLinkUsedUp(links);
        if (value) seenUsedUp.add(id);
        else seenUsedUp.delete(id);
        if (current) setUsedUp({ id, value });
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [id, limited, version]);
  return limited && usedUp?.id === id && usedUp.value;
}
