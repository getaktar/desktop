// The Library (the Mac repo's docs/library.md): tags, collections, star,
// note, search, bulk actions, galleries, Statistics and the text index.
// Typed wrappers around src-tauri/src/library/commands.rs.

import { invoke } from "@tauri-apps/api/core";

import type { UploadRecord } from "./api";

export const libraryEvents = {
  /** Tags, collections, memberships, stars, notes or galleries changed. */
  libraryChanged: "library-changed",
  /** A bulk action's progress (`BulkProgress`). */
  bulkProgress: "bulk-progress",
  /** The text index's count or state changed. */
  textIndexChanged: "text-index-changed",
} as const;

export type GroupKind = "tag" | "collection";

export const tagColors = ["red", "orange", "yellow", "green", "teal", "blue", "purple", "gray"] as const;
export type TagColor = (typeof tagColors)[number];

export interface Group {
  id: string;
  kind: GroupKind;
  name: string;
  foldedName: string;
  color: TagColor | null;
  createdAt: number;
  updatedAt: number;
  /** Uploads not in the trash. */
  count: number;
}

export interface Gallery {
  id: string;
  destinationId: string;
  pageKey: string;
  memberIds: string[];
  title: string;
  createdAt: number;
  updatedAt: number;
  expiresAt: number | null;
  closed: boolean;
  destinationName: string | null;
  url: string | null;
}

/** Which gallery Edit Gallery… changes: one made with Share as Gallery, or
 * one made at upload (the uploads that share its `.gallery.html` page). */
export type GalleryTarget = { kind: "library"; id: string } | { kind: "upload"; destinationId: string; pageKey: string };

export interface GalleryEdit {
  destinationId: string;
  /** In page order. */
  memberIds: string[];
  /** Other uploads of the destination Add Uploads… offers, newest first. */
  candidateIds: string[];
}

export interface LibraryOverview {
  tags: Group[];
  collections: Group[];
  galleries: Gallery[];
  starred: number;
}

export interface Snippet {
  text: string;
  start: number;
  end: number;
}

export interface SearchResult {
  ids: string[];
  /** Matched a word only by the text in the image. */
  textOnly: string[];
  unknownTag: string | null;
  unknownCollection: string | null;
  snippets: Record<string, Snippet>;
}

export type BulkAction = "temporaryLinks" | "zip" | "gallery" | "move" | "deleteAfter" | "delete";

export interface ReasonCount {
  reason: string;
  message: string;
  count: number;
}

export interface Split {
  eligible: string[];
  ineligible: { id: string; name: string; reason: string }[];
  reasons: ReasonCount[];
  appMode: number;
  linksChange: number;
  bytes: number;
}

export interface Failure {
  id: string;
  name: string;
  /** Empty for "Not started". */
  reason: string;
}

export type Undo =
  | { kind: "moves"; moves: { recordId: string; destinationId: string; from: string; to: string }[] }
  | {
      kind: "expiry";
      changes: { recordId: string; destinationId: string; moved: [string, string] | null; oldExpiresAt: number | null; oldByApp: boolean }[];
    };

export interface Report {
  operationId: string;
  done: string[];
  failed: Failure[];
  notStarted: Failure[];
  undo: Undo | null;
  output: string | null;
}

export interface BulkProgress {
  operationId: string;
  done: number;
  total: number;
  bytes: number;
  totalBytes: number;
}

export type ZipItem = { kind: "record"; id: string } | { kind: "object"; destinationId: string; key: string; size: number; name: string };

export interface GalleryMade {
  gallery: Gallery;
  link: string;
  copied: string;
  leftOut: Failure[];
}

export interface CommandError {
  message: string;
  existingId: string | null;
  existingName: string | null;
}

// MARK: - Statistics

export type StatsRange = "allTime" | "last12Months" | "last30Days";
export type FileKind = "image" | "video" | "audio" | "pdf" | "text" | "archive" | "other";

export interface BucketCount {
  objects: number;
  bytes: number;
  aktarObjects: number;
  aktarBytes: number;
  countedAt: number;
  truncated: boolean;
}

export interface Cost {
  currency: string;
  monthly: number;
  yours: boolean;
  accountSize: number;
  egress: string | null;
  minimumDays: number | null;
  note: string | null;
  source: string | null;
}

export interface DestinationStats {
  destinationId: string;
  name: string;
  exists: boolean;
  uploads: number;
  uploadedBytes: number;
  storedCount: number;
  storedBytes: number;
  counted: BucketCount | null;
  cost: Cost | null;
  canCount: boolean;
}

export interface Statistics {
  range: StatsRange;
  uploads: number;
  uploadedBytes: number;
  storedCount: number;
  storedBytes: number;
  destinations: DestinationStats[];
  months: { month: string; uploads: number; bytes: number }[];
  kinds: { key: FileKind; count: number; bytes: number }[];
  sources: { key: "hand" | "watched" | "request" | "imported"; count: number; bytes: number }[];
  largest: { id: string; filename: string; destinationName: string; bytes: number }[];
  totals: { currency: string; monthly: number }[];
  pricesAsOf: string | null;
}

export interface PriceOverride {
  perGBMonth: number;
  currency: "USD" | "EUR";
  baseMonthly: number | null;
}

// MARK: - Text index

export interface IndexStatus {
  enabled: boolean;
  indexed: number;
  pending: number;
  unavailable: string | null;
  pausedForPower: boolean;
}

export interface OlderUploads {
  count: number;
  bytes: number;
}

let operationCounter = 0;
/** A fresh id for a bulk action, for its progress events and Cancel. */
export function newOperationId() {
  operationCounter += 1;
  return `op-${Date.now()}-${operationCounter}`;
}

/** An error from a Library command: a plain string, or a `CommandError`. */
export function libraryErrorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error && typeof error === "object" && "message" in error) return String((error as { message: unknown }).message);
  return String(error);
}

/** What `copyTo` queued, and what it couldn't, by name. */
export interface CopyReport {
  queued: number;
  failed: { name: string; message: string }[];
}

export const libraryApi = {
  overview: () => invoke<LibraryOverview>("library_overview"),
  createGroup: (kind: GroupKind, name: string, color: TagColor | null = null, uploadIds: string[] = []) =>
    invoke<Group>("library_create_group", { kind, name, color, uploadIds }),
  /** Rejects with a `CommandError`; `existingId` when the name is taken. */
  renameGroup: (kind: GroupKind, id: string, name: string, merge: boolean) => invoke<Group>("library_rename_group", { kind, id, name, merge }),
  setTagColor: (id: string, color: TagColor | null) => invoke<void>("library_set_tag_color", { id, color }),
  deleteGroup: (kind: GroupKind, id: string) => invoke<void>("library_delete_group", { kind, id }),
  addMembers: (kind: GroupKind, groupId: string, uploadIds: string[]) =>
    invoke<{ added: string[]; skipped: string[] }>("library_add_members", { kind, groupId, uploadIds }),
  addTags: (names: string[], uploadIds: string[]) =>
    invoke<{ added: [string, string[]][]; skipped: string[] }>("library_add_tags", { names, uploadIds }),
  removeMembers: (kind: GroupKind, groupId: string, uploadIds: string[]) =>
    invoke<string[]>("library_remove_members", { kind, groupId, uploadIds }),
  setStarred: (ids: string[], starred: boolean) => invoke<[string, number | null][]>("library_set_starred", { ids, starred }),
  restoreStars: (previous: [string, number | null][]) => invoke<void>("library_restore_stars", { previous }),
  setNote: (id: string, note: string) => invoke<void>("library_set_note", { id, note }),
  search: (query: string) => invoke<SearchResult>("library_search", { query }),

  split: (action: BulkAction, ids: string[], days = 0) => invoke<Split>("bulk_split", { action, ids, days }),
  temporaryLinks: (operationId: string, ids: string[], seconds: number) =>
    invoke<Report>("bulk_temporary_links", { operationId, ids, seconds }),
  move: (operationId: string, ids: string[], folder: string) => invoke<Report>("bulk_move", { operationId, ids, folder }),
  deleteAfter: (operationId: string, ids: string[], days: number) => invoke<Report>("bulk_delete_after", { operationId, ids, days }),
  deleteRemote: (operationId: string, ids: string[], deleteCopies = true) => invoke<Report>("bulk_delete", { operationId, ids, deleteCopies }),
  undo: (operationId: string, undo: Undo) => invoke<Report>("bulk_undo", { operationId, undo }),
  cancel: (operationId: string) => invoke<void>("bulk_cancel", { operationId }),
  /** Null when the save panel was cancelled. */
  zip: (operationId: string, items: ZipItem[]) => invoke<Report | null>("bulk_zip", { operationId, items }),
  galleryHosts: (ids: string[]) => invoke<[string, string, number][]>("bulk_gallery_hosts", { ids }),
  shareGallery: (ids: string[], hostId: string, days: number | null) => invoke<GalleryMade>("bulk_share_gallery", { ids, hostId, days }),
  setGalleryClosed: (id: string, closed: boolean) => invoke<void>("gallery_set_closed", { id, closed }),
  deleteGallery: (id: string) => invoke<void>("gallery_delete", { id }),
  galleryLink: (id: string) => invoke<string>("gallery_link", { id }),
  galleryEditLoad: (target: GalleryTarget) => invoke<GalleryEdit>("gallery_edit_load", { target }),
  /** Writes the page again at its key with `ids`, in order. */
  galleryEditSave: (target: GalleryTarget, ids: string[]) => invoke<void>("gallery_edit_save", { target, ids }),

  /** Downloads each upload and queues it to `destinationId`; with `moving`,
   * the original is deleted once its new upload is done. */
  copyTo: (ids: string[], destinationId: string, moving: boolean) => invoke<CopyReport>("library_copy_to", { ids, destinationId, moving }),

  bucketMoveSplit: (destinationId: string, keys: string[]) => invoke<Split>("bucket_move_split", { destinationId, keys }),
  bucketMoveMany: (operationId: string, destinationId: string, keys: string[], folder: string) =>
    invoke<Report>("bucket_move_many", { operationId, destinationId, keys, folder }),
  bucketTemporaryLinks: (destinationId: string, keys: string[], seconds: number) =>
    invoke<string>("bucket_temporary_links", { destinationId, keys, seconds }),
  bucketShareGallery: (destinationId: string, objects: { key: string; size: number }[], days: number | null) =>
    invoke<GalleryMade>("bucket_share_gallery", { destinationId, objects, days }),

  statistics: (range: StatsRange) => invoke<Statistics>("library_statistics", { range }),
  countBucket: (operationId: string, destinationId: string) => invoke<BucketCount | null>("stats_count_bucket", { operationId, destinationId }),
  setPrice: (destinationId: string, price: PriceOverride | null) => invoke<void>("stats_set_price", { destinationId, price }),

  textIndexStatus: () => invoke<IndexStatus>("text_index_status"),
  olderUploads: () => invoke<OlderUploads>("text_index_older_uploads"),
  indexOlder: () => invoke<number>("text_index_index_older"),
  rebuildIndex: () => invoke<number>("text_index_rebuild"),
  clearIndex: () => invoke<void>("text_index_clear"),
};

/** The kind of an upload as `type:` and Statistics see it, from its type. */
export function fileKind(record: Pick<UploadRecord, "mimeType">): FileKind {
  const mime = record.mimeType.split(";")[0].trim().toLowerCase();
  if (mime.startsWith("image/")) return "image";
  if (mime.startsWith("video/")) return "video";
  if (mime.startsWith("audio/")) return "audio";
  if (mime === "application/pdf") return "pdf";
  if (mime.startsWith("text/") || ["application/json", "application/xml", "application/javascript"].includes(mime)) return "text";
  if (["application/zip", "application/x-7z-compressed", "application/x-tar", "application/gzip", "application/x-rar-compressed"].includes(mime)) {
    return "archive";
  }
  return "other";
}

/** The `tag:` or `in:` term being typed at the end of the search text, for
 * the completion menu: its kind and what's typed so far. */
export function completionAt(text: string): { kind: GroupKind; prefix: string; start: number } | null {
  const match = /(^|\s)-?(tag|in):("?)([^"\s]*)$/i.exec(text);
  if (!match) return null;
  const kind: GroupKind = match[2].toLowerCase() === "tag" ? "tag" : "collection";
  const start = match.index + match[1].length + (text.slice(match.index + match[1].length).startsWith("-") ? 1 : 0);
  return { kind, prefix: match[4], start };
}

/** The search text with the term at `start` completed to `name`. */
export function complete(text: string, start: number, kind: GroupKind, name: string) {
  const term = `${kind === "tag" ? "tag" : "in"}:${/\s/.test(name) ? `"${name}"` : name}`;
  return `${text.slice(0, start)}${term} `;
}

/** Folds like Rust's `library::fold` for prefix matching in completions
 * (NFKD, no combining marks, dotless i, lowercase). */
export function foldName(text: string) {
  return text
    .normalize("NFKD")
    .replace(/\p{Mn}/gu, "")
    .replace(/ı/g, "i")
    .toLowerCase()
    .normalize("NFC")
    .replace(/\s+/g, " ")
    .trim();
}
