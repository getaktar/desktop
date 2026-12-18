// An upload's own link with a download limit (docs/aktar-edge.md in the Mac
// repo, E2): one made by Upload with a Download Limit lives at a limited key
// and, once its last download is done, the link row says "Used up" with no
// Copy, QR code or Open. No imports beyond types, so `pnpm test` runs it.

/** Where limited files live; the Worker treats every key under it so. */
export const LIMITED_PREFIX = "aktar-limited/";

/** Whether the upload's own key has a download limit: a limited key on a
 * destination with Edge. Only then is its limit asked for. */
export function ownLinkLimited(record: { destinationId: string; objectKey: string }, destinations: readonly { id: string; edge?: unknown }[]): boolean {
  return record.objectKey.startsWith(LIMITED_PREFIX) && destinations.some((destination) => destination.id === record.destinationId && !!destination.edge);
}

/** Whether the own link is used up, from the Edge links answer (`GET
 * limits`). Loading, no answer or an unknown state keep today's row. */
export function ownLinkUsedUp(links: { own: { state: string } | null } | null | undefined): boolean {
  return links?.own?.state === "usedUp";
}

/** What a bulk Copy URLs / Copy Markdown copies: the records without the
 * ones whose own limited link is known to be used up, whose link no longer
 * opens. Unknown records stay. */
export function withoutUsedUp<T extends { id: string }>(records: readonly T[], seenUsedUp: (id: string) => boolean): T[] {
  return records.filter((record) => !seenUsedUp(record.id));
}

/** Whether deleting the record moves its file to its destination's trash
 * (`usesTrash`, Trash on unless turned off). A limited upload doesn't: in
 * the trash its file would sit at a key the Worker serves without the
 * limit, so it's deleted for good and its limit closed. */
export function goesToTrash(record: { destinationId: string; objectKey: string }, destinations: readonly { id: string; trash?: unknown }[]): boolean {
  if (record.objectKey.startsWith(LIMITED_PREFIX)) return false;
  const destination = destinations.find((candidate) => candidate.id === record.destinationId);
  return destination !== undefined && destination.trash !== false;
}

/** Where the records whose own limited link was seen used up are kept
 * (localStorage, which the Library and the panel windows share), so they
 * stay used up after a relaunch: a used-up link never opens again. */
export const USED_UP_STORAGE_KEY = "aktar.edge.usedUp";

/** The record IDs kept under `USED_UP_STORAGE_KEY`; nothing readable is none. */
export function parseUsedUp(raw: string | null | undefined): string[] {
  if (!raw) return [];
  try {
    const value: unknown = JSON.parse(raw);
    return Array.isArray(value) ? value.filter((id): id is string => typeof id === "string") : [];
  } catch {
    return [];
  }
}

/** The kept IDs without the records that are gone from history (deleted
 * for good), or the same list when none is. */
export function prunedUsedUp(ids: readonly string[], existing: ReadonlySet<string>): string[] {
  return ids.filter((id) => existing.has(id));
}

interface SplitLike {
  eligible: string[];
  ineligible: { id: string; name: string; reason: string }[];
  reasons: { reason: string; message: string; count: number }[];
}

/** A bulk split (Download as ZIP) with the records whose own limited link
 * is known to be used up moved out of the eligible ones, as "Used up"
 * (`message`): their file is gone, so they're skipped up front instead of
 * failing. The reasons stay most common first. */
export function splitWithoutUsedUp<T extends SplitLike>(split: T, seenUsedUp: (id: string) => boolean, message: string): T {
  const usedUp = split.eligible.filter(seenUsedUp);
  if (usedUp.length === 0) return split;
  const reasons = [...split.reasons, { reason: "usedUp", message, count: usedUp.length }].sort((a, b) => b.count - a.count);
  return {
    ...split,
    eligible: split.eligible.filter((id) => !seenUsedUp(id)),
    ineligible: [...split.ineligible, ...usedUp.map((id) => ({ id, name: "", reason: "usedUp" }))],
    reasons,
  };
}
