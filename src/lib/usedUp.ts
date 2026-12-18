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
