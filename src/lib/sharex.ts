// "Import from ShareX" (src-tauri/src/sharex): ShareX's S3 and Backblaze B2
// uploaders as destinations, its shortener custom uploaders as short link
// settings, and its history. The secret keys stay in Rust between the
// review and the import.

import { invoke } from "@tauri-apps/api/core";

import type { DestinationConfig, HttpBody, ProviderPreset, ShareXSecretLocation } from "./api";

export interface ShareXStatus {
  /** ShareX's personal folder, when it's on this PC. */
  folder: string | null;
  /** Its settings are there to import. */
  hasSettings: boolean;
  /** The panel offers the import once. */
  showBanner: boolean;
}

export interface ShareXReviewDestination {
  /** The review's own ID for it. */
  id: string;
  /** "sftp" / "ftp": an account of ShareX's FTP list; "ownCloud": its
   * ownCloud / Nextcloud uploader as WebDAV, "nextcloud" with share links;
   * "imgur" (the secret is the Client ID), "localFolder" (no secret) and
   * "github" (the secret is the token) from ShareX or PicGo / PicList. */
  kind: "amazonS3" | "backblazeB2" | "sftp" | "ownCloud" | "webdav" | "ftp" | "nextcloud" | "imgur" | "localFolder" | "github";
  name: string;
  preset: ProviderPreset;
  bucket: string;
  endpoint: string;
  publicBaseURL: string;
  template: string;
  notes: string[];
  needsSecret: boolean;
  needsEndpoint: boolean;
  alreadyInAktar: boolean;
}

export interface ShareXReviewShortener {
  id: string;
  name: string;
  host: string;
  method: string;
  endpoint: string;
  usesHTTP: boolean;
  deletionSkipped: boolean;
  hasToken: boolean;
  secretLocations: ShareXSecretLocation[];
}

/** A custom uploader, with what its consent line says: the host that gets
 * the files and the token, the method, the whole endpoint, where the
 * token goes and the functions its answer is read with. */
export interface ShareXReviewUploader {
  id: string;
  name: string;
  host: string;
  method: string;
  endpoint: string;
  body: HttpBody;
  hasToken: boolean;
  secretLocations: ShareXSecretLocation[];
  answerFunctions: string[];
  /** The server gives a deletion link. */
  deletable: boolean;
  usesHTTP: boolean;
  notes: string[];
}

export interface ShareXReview {
  /** The folder or file it was read from (several, one per line). */
  source: string;
  destinations: ShareXReviewDestination[];
  shorteners: ShareXReviewShortener[];
  uploaders: ShareXReviewUploader[];
  historyCount: number;
  historySkipped: number;
  skipped: { name: string; reason: string }[];
}

/** A new destination for the form, filled in from an uploader file. */
export interface PrefilledUploader {
  config: DestinationConfig;
  token: string;
}

export interface ShareXImportChoices {
  destinations: { id: string; secretAccessKey?: string | null; endpoint?: string | null }[];
  /** `destination`: a review destination's ID, or one already in Aktar. */
  shorteners: { id: string; destination: string }[];
  /** The custom uploaders to add, by their review ID. */
  uploaders: string[];
  history: boolean;
}

export interface ShareXImported {
  destinations: DestinationConfig[];
  failures: { name: string; message: string }[];
  shorteners: number;
  historyImported: number;
  historyDuplicates: number;
}

export const sharex = {
  status: () => invoke<ShareXStatus>("sharex_status"),
  dismissOffer: () => invoke<void>("sharex_dismiss_offer"),
  openImport: () => invoke<void>("sharex_open_import"),
  /** What's in ShareX's folder; null when its settings aren't there. */
  scan: () => invoke<ShareXReview | null>("sharex_scan"),
  /** "Choose File…"; null when the dialog was cancelled. */
  pickFile: () => invoke<ShareXReview | null>("sharex_pick_file"),
  importReviewed: (choices: ShareXImportChoices) => invoke<ShareXImported>("sharex_import", { choices }),
  /** "Import Uploader File…": a ShareX .sxcu, ishare .iscu or PicGo /
   * PicList data.json; null when the dialog was cancelled. */
  pickUploaderFile: () => invoke<ShareXReview | null>("custom_uploader_pick_file"),
  /** A file's only uploader as a new destination for the form, with its
   * token, after its consent screen. Ends the review. */
  prefillUploader: (id: string) => invoke<PrefilledUploader>("custom_uploader_prefill", { id }),
  /** Whether PicGo or PicList settings are on this computer. */
  hasPicGo: () => invoke<boolean>("custom_uploader_has_picgo"),
  /** PicGo's and PicList's settings found here; null when there are none. */
  scanPicGo: () => invoke<ShareXReview | null>("custom_uploader_scan_picgo"),
};
