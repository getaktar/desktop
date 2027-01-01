// What the bucket search has listed so far, and what matches in it. Pure,
// tested in bucketSearch.test.ts (`pnpm test`).

export const MAX_SEARCH_RESULTS = 2000;

/** Case- and accent-insensitive, like Foundation's localizedStandardContains. */
export function fold(text: string) {
  return text.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLocaleLowerCase();
}

/** The folders between `prefix` and `key`, e.g. "a/" and "a/b/" for
 * "a/b/c.png" under the bucket root. */
export function foldersContaining(key: string, prefix: string) {
  if (!key.startsWith(prefix)) return [];
  const parts = key.slice(prefix.length).split("/").slice(0, -1);
  const result: string[] = [];
  let running = prefix;
  for (const part of parts) {
    running += `${part}/`;
    result.push(running);
  }
  return result;
}

const nameOfKey = (key: string) => key.slice(key.lastIndexOf("/") + 1);
const nameOfFolder = (folder: string) => nameOfKey(folder.endsWith("/") ? folder.slice(0, -1) : folder);

export interface SearchMatches<T> {
  results: T[];
  folderResults: string[];
  scanned: number;
}

/** How far the last search has read, to go on from there when more is listed. */
interface Scan<T> {
  needle: string;
  objects: number;
  folders: number;
  results: T[];
  folderResults: string[];
}

/** The objects and folders listed under `prefix`. Each name is folded once,
 * however often it's searched, and the same search again reads only what was
 * added since: a big bucket comes in hundreds of pages. */
export class BucketIndex<T extends { key: string }> {
  readonly prefix: string;
  /** Where the listing goes on. */
  next: string | null = null;
  complete = false;
  private entries: { object: T; name: string }[] = [];
  private folders: { path: string; name: string }[] = [];
  private known = new Set<string>();
  private scan: Scan<T> | null = null;

  constructor(prefix: string) {
    this.prefix = prefix;
  }

  get size() {
    return this.entries.length;
  }

  /** Adds a page of the listing. */
  add(objects: readonly T[], folders: readonly string[] = []) {
    folders.forEach((folder) => this.addFolder(folder));
    // Most objects are in the folder of the one before.
    let parent: string | null = null;
    for (const object of objects) {
      this.entries.push({ object, name: fold(nameOfKey(object.key)) });
      const folder = object.key.slice(0, object.key.lastIndexOf("/") + 1);
      if (folder === parent) continue;
      parent = folder;
      foldersContaining(object.key, this.prefix).forEach((path) => this.addFolder(path));
    }
  }

  addFolder(path: string) {
    if (this.known.has(path)) return;
    this.known.add(path);
    this.folders.push({ path, name: fold(nameOfFolder(path)) });
  }

  /** Adds an object, in place of the one with its key. */
  put(object: T) {
    this.remove(object.key);
    this.add([object]);
  }

  remove(key: string) {
    const kept = this.entries.filter((entry) => entry.object.key !== key);
    if (kept.length === this.entries.length) return;
    this.entries = kept;
    this.scan = null;
  }

  /** The first matches for `text`, in the order they were listed, and the
   * matching folders by name. */
  find(text: string): SearchMatches<T> {
    const needle = fold(text);
    const scan: Scan<T> = this.scan?.needle === needle ? this.scan : { needle, objects: 0, folders: 0, results: [], folderResults: [] };
    const found: T[] = [];
    let at = scan.objects;
    for (; at < this.entries.length && scan.results.length + found.length < MAX_SEARCH_RESULTS; at++) {
      if (this.entries[at].name.includes(needle)) found.push(this.entries[at].object);
    }
    const foundFolders = this.folders.slice(scan.folders).filter((folder) => folder.name.includes(needle));
    this.scan = {
      needle,
      objects: at,
      folders: this.folders.length,
      // New lists only when there's more in them: they're what's rendered.
      results: found.length > 0 ? [...scan.results, ...found] : scan.results,
      folderResults: foundFolders.length > 0 ? [...scan.folderResults, ...foundFolders.map((folder) => folder.path)].sort() : scan.folderResults,
    };
    return { results: this.scan.results, folderResults: this.scan.folderResults, scanned: this.entries.length };
  }
}
