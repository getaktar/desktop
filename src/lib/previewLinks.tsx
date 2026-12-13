import { listen } from "@tauri-apps/api/event";
import { useEffect, useState, useSyncExternalStore } from "react";

import { api, events, type UploadRecord } from "./api";
import { edgeDestinationIds, readsSigned, SignedLinks } from "./ownReads";

// The Library's own reads of uploads on a destination with Aktar Edge go
// to the bucket through presigned links (see ownReads.ts).

/** Which destinations have Edge; null until they've loaded, when nothing
 * is read from a public link yet (it might pass Edge). */
let edgeIds: ReadonlySet<string> | null = null;
const listeners = new Set<() => void>();
let watching = false;

function load() {
  api
    .listDestinations()
    .then((destinations) => {
      edgeIds = edgeDestinationIds(destinations);
      listeners.forEach((listener) => listener());
    })
    .catch(() => {});
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  if (!watching) {
    watching = true;
    load();
    void listen(events.destinationsChanged, load);
  }
  return () => listeners.delete(listener);
}

/** Whether the app reads this upload through a presigned link: true, or
 * null while the destinations are still loading. */
export function useReadsSigned(record: { destinationId: string } | null): boolean | null {
  const ids = useSyncExternalStore(subscribe, () => edgeIds);
  if (!record) return false;
  return ids ? readsSigned(record, ids) : null;
}

const links = new SignedLinks();

/** A presigned link to the upload, straight to the bucket (fresh after a
 * Replace File), or null when none can be made. */
export async function signedReadLink(record: UploadRecord): Promise<string | null> {
  const key = `${record.id}:${record.replacedAt ?? ""}`;
  const cached = links.get(key, Date.now());
  if (cached) return cached;
  try {
    const url = await api.recordPreviewLink(record.id);
    links.set(key, url, Date.now());
    return url;
  } catch {
    return null;
  }
}

/** Where the app loads an upload's preview from: `publicURL` without
 * Edge, else a presigned link once it's made. Not `ready` until it knows. */
export function useReadURL(record: UploadRecord, publicURL: string): { url: string | null; ready: boolean } {
  const signed = useReadsSigned(record);
  const [state, setState] = useState<{ key: string; url: string | null } | null>(null);
  const key = `${record.id}:${record.replacedAt ?? ""}`;
  useEffect(() => {
    if (!signed) return;
    let current = true;
    void signedReadLink(record).then((url) => current && setState({ key, url }));
    return () => {
      current = false;
    };
    // The record's id and version say which file it is.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signed, key]);
  if (signed === null) return { url: null, ready: false };
  if (!signed) return { url: publicURL, ready: true };
  return state?.key === key ? { url: state.url, ready: true } : { url: null, ready: false };
}

/** The link a video or audio file plays from: presigned where possible
 * (private buckets work too), else its public link unless that passes
 * Edge. */
export function mediaLink(record: UploadRecord, signed: boolean | null): Promise<string | null> {
  return signedReadLink(record).then((url) => url ?? (signed === false ? record.publicUrl : null));
}
