// The app's own reads of an upload (docs/aktar-edge.md in the Mac repo,
// E1, "The owner's own clicks count too"): on a destination with Aktar
// Edge, Library previews, players and pictures read the bucket through a
// presigned link instead of the public one, which passes the Worker and
// would count a view or a download, make a first view event, or use up a
// download limit. No imports beyond types, so `pnpm test` runs it.

/** Presigned links are made for an hour (Rust); one is used for 50 minutes. */
const REUSE_MS = 50 * 60 * 1000;

/** The ids of the destinations with Aktar Edge. */
export function edgeDestinationIds(destinations: readonly { id: string; edge?: unknown }[]): Set<string> {
  return new Set(destinations.filter((destination) => !!destination.edge).map((destination) => destination.id));
}

/** Whether the app reads this upload through a presigned link rather
 * than its public one. */
export function readsSigned(record: { destinationId: string }, edgeIds: ReadonlySet<string>): boolean {
  return edgeIds.has(record.destinationId);
}

/** The public link, or nothing to read from it (a presigned one comes
 * instead) for an upload whose public link passes Edge. */
export function publicReadURL(record: { destinationId: string; publicUrl: string }, edgeIds: ReadonlySet<string>): string | null {
  return readsSigned(record, edgeIds) ? null : record.publicUrl;
}

/** Presigned links by record id, reused until shortly before they run out. */
export class SignedLinks {
  private links = new Map<string, { url: string; until: number }>();

  get(id: string, now: number): string | null {
    const link = this.links.get(id);
    if (!link) return null;
    if (link.until <= now) {
      this.links.delete(id);
      return null;
    }
    return link.url;
  }

  set(id: string, url: string, now: number) {
    this.links.set(id, { url, until: now + REUSE_MS });
  }
}
