// Typed wrappers around the Rust commands (src-tauri/src/commands.rs).
// Rust owns all state; windows read it through these and refresh when one of
// the `events` fires.

import { invoke } from "@tauri-apps/api/core";

export const events = {
  destinationsChanged: "destinations-changed",
  jobsChanged: "jobs-changed",
  historyChanged: "history-changed",
  settingsChanged: "settings-changed",
  languageChanged: "language-changed",
  localApiChanged: "local-api-changed",
  updateChanged: "update-changed",
  uploadSucceeded: "upload-succeeded",
  panelShown: "panel-shown",
  namesChanged: "names-changed",
  passwordsChanged: "passwords-changed",
  requestsChanged: "requests-changed",
  watchedChanged: "watched-changed",
  /** Settings > General > Clear removed the thumbnails on this PC. */
  thumbnailsCleared: "thumbnails-cleared",
  /** Settings should switch tabs or add a watched folder (`takeSettingsRequest`). */
  settingsRequest: "settings-request",
  /** Undo is offered for other uploads now, or no longer (`undoableUploads`). */
  undoChanged: "undo-changed",
  /** The tray asked for Share Text Once (`takeShareOnceRequest`). */
  shareOnceRequested: "share-once-requested",
  /** The tray asked for Upload with a Download Limit
   * (`edgeTakeLimitedUploadRequest`). */
  edgeLimitedUploadRequested: "edge-limited-upload-requested",
  /** pCloud's sign-in came back (`PcloudSignIn`). */
  pcloudSignedIn: "pcloud-signed-in",
  /** The Library should select an upload (`takeLibraryReveal`). */
  libraryReveal: "library-reveal",
  /** A step of an Aktar Edge setup, update or removal (`EdgeProgress`). */
  edgeProgress: "edge-progress",
  /** How far Move and Keep Links is (`EdgeCopyProgress`). */
  edgeMoveProgress: "edge-move-progress",
  /** A move started, stopped, finished or was forgotten (`edgeMoveState`). */
  edgeMoveChanged: "edge-move-changed",
  /** How far Import from Another Service is (`ServiceImportPhase`). */
  serviceImportProgress: "service-import-progress",
} as const;

/** The payload of `events.pcloudSignedIn`. */
export interface PcloudSignIn {
  accessToken: string;
  /** The API host: api.pcloud.com or eapi.pcloud.com. */
  hostname: string;
}

export type ProviderPreset =
  | "cloudflareR2"
  | "amazonS3"
  | "minIO"
  | "backblazeB2"
  | "digitalOceanSpaces"
  | "customS3"
  | "webdav"
  | "sftp"
  | "customHTTP"
  | "ftp"
  | "ftps"
  | "scp"
  | "nextcloud"
  | "github"
  | "immich"
  | "pcloud"
  | "localFolder";

/** The kind of storage a destination is, told by its preset. "http" is a
 * custom uploader (the Mac repo's docs/custom-uploaders.md); Nextcloud is
 * "webdav", FTPS "ftp", a local folder "local" (docs/more-destinations.md). */
export type StorageKind = "s3" | "webdav" | "sftp" | "http" | "ftp" | "scp" | "github" | "immich" | "pcloud" | "local";

/** A preset with its kind and what it can do (`storage_presets`), so the
 * destination form shows the fields and controls of the one being picked. */
export interface PresetInfo {
  preset: ProviderPreset;
  kind: StorageKind;
  capabilities: StorageCapabilities;
}

/** The kind a preset is, for a destination that didn't come with its own
 * (`list_destinations` fills it in). */
export function kindOfPreset(preset: ProviderPreset): StorageKind {
  switch (preset) {
    case "webdav":
    case "nextcloud":
      return "webdav";
    case "sftp":
      return "sftp";
    case "customHTTP":
      return "http";
    case "ftp":
    case "ftps":
      return "ftp";
    case "scp":
      return "scp";
    case "github":
      return "github";
    case "immich":
      return "immich";
    case "pcloud":
      return "pcloud";
    case "localFolder":
      return "local";
    default:
      return "s3";
  }
}

/** What a new destination of a preset can do, the same as
 * `ProviderPreset::capabilities` in destinations.rs; for the moment before
 * `storage_presets` answers. */
export function presetCapabilities(preset: ProviderPreset): StorageCapabilities {
  const kind = kindOfPreset(preset);
  const s3 = kind === "s3";
  const keys = kind !== "http" && kind !== "immich";
  const keyLinks = keys && preset !== "nextcloud" && preset !== "pcloud" && preset !== "localFolder";
  const scp = kind === "scp";
  return {
    keys,
    upload: true,
    delete: (keys && !scp) || kind === "immich",
    exists: keys && !scp,
    publicURL: keyLinks,
    keyLinks,
    list: keys && !scp,
    copy: keys && !scp,
    conditionalWrites: preset === "amazonS3" || preset === "cloudflareR2" || kind === "github" || kind === "local",
    multipart: s3,
    temporaryLinks: s3,
    expiryRules: s3,
    fileRequests: s3,
    bucketThumbnails: keys,
    sharePages: keyLinks && kind !== "github",
    cloudflareSetup: preset === "cloudflareR2",
  };
}

/** Whether a GitHub destination's links come from somewhere of the user's
 * own (GitHub Pages, a CDN), which serves HTML as a page; jsDelivr and
 * raw.githubusercontent.com serve it as text. */
export function isCustomGithubLink(publicBaseURL: string): boolean {
  const raw = publicBaseURL.trim();
  if (!raw) return false;
  try {
    const host = new URL(raw.includes("://") ? raw : `https://${raw}`).hostname.toLowerCase();
    return host !== "cdn.jsdelivr.net" && host !== "raw.githubusercontent.com";
  } catch {
    return false;
  }
}

/** A preset's capabilities with what the destination's settings change,
 * the same as `DestinationConfig::capabilities` in destinations.rs:
 * Nextcloud's and a local folder's links come from the key only with a
 * Public Base URL, GitHub serves pages only behind a custom one, SCP asks
 * and deletes only with shell commands. */
export function configCapabilities(
  base: StorageCapabilities,
  config: Pick<DestinationConfig, "preset" | "publicBaseURL" | "nextcloud" | "scpCommands">,
): StorageCapabilities {
  const hasBase = config.publicBaseURL.trim() !== "";
  let keyLinks = base.keyLinks;
  if (config.preset === "nextcloud") keyLinks = config.nextcloud?.links === "publicBaseURL" && hasBase;
  if (config.preset === "localFolder") keyLinks = hasBase;
  const next = { ...base, keyLinks, publicURL: keyLinks };
  next.sharePages = keyLinks && (config.preset !== "github" || isCustomGithubLink(config.publicBaseURL));
  if (config.preset === "scp" && config.scpCommands === true) {
    next.exists = true;
    next.delete = true;
  }
  return next;
}

/** Whether files of a destination have keys Aktar picks: false for a
 * custom uploader or Immich, whose servers name them, so nothing can be
 * deleted, replaced, moved or listed by key. */
export function hasKeys(destination: Pick<DestinationConfig, "preset" | "capabilities"> | null | undefined): boolean {
  if (!destination) return true;
  return destination.capabilities ? destination.capabilities.keys : presetCapabilities(destination.preset).keys;
}

/** Whether a file's link is made from its key (the Public Base URL and the
 * key); false for Nextcloud's share links, pCloud, a local folder without
 * a Public Base URL, and kinds without keys. */
export function hasKeyLinks(destination: Pick<DestinationConfig, "preset" | "capabilities"> | null | undefined): boolean {
  if (!destination) return true;
  return destination.capabilities ? destination.capabilities.keyLinks : presetCapabilities(destination.preset).keyLinks;
}

/** The destination an upload went to, when it's still there. */
export function destinationOf<T extends Pick<DestinationConfig, "id">>(record: Pick<UploadRecord, "destinationId">, destinations: T[]): T | undefined {
  return destinations.find((destination) => destination.id === record.destinationId);
}

/** Whether an upload can be deleted from its storage: always where files
 * have keys, and a custom uploader's only with the deletion link its
 * server gave. */
export function canDeleteRemotely(
  destination: Pick<DestinationConfig, "preset" | "capabilities"> | null | undefined,
  record: Pick<UploadRecord, "hasDeletionUrl" | "remote">,
): boolean {
  if (!destination) return true;
  const kind = kindOfPreset(destination.preset);
  if (kind === "http") return record.hasDeletionUrl === true;
  // Immich: through the asset and shared link its record keeps.
  if (kind === "immich") return !!(record.remote?.id || record.remote?.linkId);
  // SCP deletes only on a server that runs shell commands.
  return destination.capabilities ? destination.capabilities.delete : presetCapabilities(destination.preset).delete;
}

/** Whether a destination can do what only some kinds of storage can
 * (temporary links, Delete after, Request Files). Asks its capabilities;
 * one without them (not from `list_destinations`) is judged by its kind,
 * where only S3 has these. */
export function canDo(
  destination: Pick<DestinationConfig, "preset" | "capabilities"> | null | undefined,
  capability: "temporaryLinks" | "expiryRules" | "fileRequests",
): boolean {
  if (!destination) return false;
  return destination.capabilities ? destination.capabilities[capability] : kindOfPreset(destination.preset) === "s3";
}

/** What a destination's storage can do (`Capabilities` in destinations.rs):
 * a control its kind can't use is hidden rather than shown and failing. */
export interface StorageCapabilities {
  /** Files are addressed by keys Aktar picks; false for a custom uploader. */
  keys: boolean;
  upload: boolean;
  delete: boolean;
  exists: boolean;
  publicURL: boolean;
  /** A file's link is the Public Base URL with its key, made with no
   * request; without it share pages and galleries are off and the link is
   * the one kept with the upload. */
  keyLinks: boolean;
  list: boolean;
  copy: boolean;
  conditionalWrites: boolean;
  multipart: boolean;
  temporaryLinks: boolean;
  expiryRules: boolean;
  fileRequests: boolean;
  bucketThumbnails: boolean;
  sharePages: boolean;
  cloudflareSetup: boolean;
}

export interface DestinationConfig {
  id: string;
  name: string;
  preset: ProviderPreset;
  /** Filled in by `list_destinations` only (not saved, ignored when sent
   * back), like `capabilities`. */
  kind?: StorageKind;
  capabilities?: StorageCapabilities;
  accountID?: string | null;
  endpoint: string;
  region: string;
  bucket: string;
  publicBaseURL: string;
  objectPathTemplate: string;
  forcePathStyle: boolean;
  isDefault: boolean;
  /** What's copied after an upload here; null follows Settings > Output.
   * With the fields below, destinations work as upload profiles
   * ("Builds", "Logs", "Screenshots"), even several on one bucket. */
  outputMode?: OutputMode | null;
  /** "Delete after" for uploads here, in days (0 keeps them); null until
   * it's picked for this destination, when Settings' last choice applies. */
  expiryDays?: number | null;
  /** Copy a temporary link valid this many seconds (one of
   * `temporaryLinkDurations`) instead of the public URL; null copies the
   * public URL. */
  temporaryLink?: number | null;
  /** What to strip from photos before they're uploaded; null removes the
   * location. */
  imageMetadata?: ImageMetadataPolicy | null;
  /** How folders are uploaded; null uploads them as a ZIP. */
  folderUpload?: FolderUploadMode | null;
  /** Converting, recompressing and resizing photos before they're
   * uploaded; null leaves them as they are. */
  imageProcessing?: ImageProcessing | null;
  /** "Video and Audio": videos become MP4 (H.264); null leaves them. */
  videoProcessing?: { format: "original" | "mp4" } | null;
  /** "Video and Audio": AIFF and CAF become WAV; null leaves them. */
  audioProcessing?: { format: "original" | "wav" } | null;
  /** Where thumbnails of uploads here are kept; null keeps them on this PC. */
  thumbnails?: ThumbnailMode | null;
  /** The bucket folder for "bucket" thumbnails; null is `.aktar/thumbnails/`. */
  thumbnailPrefix?: string | null;
  /** The kinds of files and extensions that come here when an upload
   * names no destination; null when it claims none. */
  useFor?: FileRouting | null;
  /** Uploads here are sent with a one-minute cache time. */
  shortCache?: boolean | null;
  /** The Cloudflare zone cleared for a replaced file (32 hex digits); the
   * token is kept with the keys. */
  cloudflareZoneId?: string | null;
  /** "After Upload": run after each upload and replace here. */
  hooks?: WatchHook[] | null;
  /** The link shortener uploads here go through; null is off. Its token
   * is kept with the keys. */
  shortLinks?: ShortLinkSettings | null;
  /** "Share Page": each upload's link is a page next to the file. */
  sharePage?: boolean | null;
  /** Encrypted links; null is off. */
  encryption?: EncryptionMode | null;
  /** Which link is copied after an upload here; missing is "best" (the
   * short link, else the page's, else the file's). See copied_link.rs. */
  copiedLink?: CopiedLink | null;
  /** Full path of a script run on a copy of each file before it's uploaded
   * here (src-tauri/src/before_upload.rs). */
  beforeUploadScript?: string | null;
  /** The S3-compatible service an Other S3-Compatible destination was set
   * up for (src/lib/s3Providers.ts), for its name in lists. */
  s3Provider?: string | null;
  /** The page origin file requests' CORS rule was set up for. */
  requestCorsOrigin?: string | null;
  /** SFTP: the server's public key (`ssh-ed25519 AAAA...`), trusted on
   * first use; saving the form keeps the one Test Connection showed. */
  sshHostKey?: string | null;
  /** "Keep Deleted Files for 30 Days" (src-tauri/src/trash.rs): only
   * false turns it off; missing or null is on. */
  trash?: boolean | null;
  /** SFTP: its `SHA256:...` fingerprint (from `list_destinations` only). */
  sshHostKeyFingerprint?: string;
  /** Custom uploader: how the file is sent and the link read back. */
  httpUploader?: HttpUploader | null;
  /** FTPS: explicit (missing) or implicit TLS. */
  ftpsMode?: FtpsMode | null;
  /** FTPS: the server certificate trusted on first use (`SHA256:...`). */
  tlsCertFingerprint?: string | null;
  /** SCP: the server runs shell commands, so files can be deleted. */
  scpCommands?: boolean | null;
  /** Nextcloud: the server, user and folder, and where links come from. */
  nextcloud?: NextcloudSettings | null;
  /** GitHub: the branch files are committed to. */
  githubBranch?: string | null;
  /** Immich: share pages (missing) or the original files. */
  immichLinks?: ImmichLinks | null;
  /** A custom uploader filled in from the upload provider list ("imgur"). */
  uploadProvider?: string | null;
  /** The look of every page written for this destination; missing is the
   * default look (docs/share-pages.md, "Page look per destination"). */
  pageTheme?: PageTheme | null;
  /** "Also Copy To": up to 3 other destinations' ids that get a copy of
   * every upload (the Mac repo's docs/mirror-destinations.md). */
  mirrors?: string[] | null;
  /** "If an Upload Fails, Use": another destination's id. */
  fallback?: string | null;
  /** Aktar Edge, when it's set up (the Mac repo's docs/aktar-edge.md).
   * Only its own commands change it; the form sends it back untouched and
   * Rust keeps the saved one. */
  edge?: EdgeSettings | null;
}

/** How Aktar Edge is reached: a route on the destination's own domain, or
 * the Worker's workers.dev address. */
export type EdgeMode = "route" | "workersDev";

/** A destination's `edge` object. */
export interface EdgeSettings {
  url: string;
  mode: EdgeMode;
  accountId: string;
  worker: string;
  databaseId: string;
  zoneId?: string | null;
  routeId?: string | null;
  turnstileSiteKey?: string | null;
  version?: string | null;
  /** Which events become notifications; a missing field is on. */
  notify?: EdgeNotify | null;
  comments?: boolean | null;
  linkDays?: number | null;
}

/** Why the setup picked its mode. */
export type EdgeModeReason = "ownDomain" | "r2Dev" | "notOnCloudflare" | "hasPath" | "noPublicUrl";

/** What Set Up Aktar Edge will do with the pasted token. */
export interface EdgePlan {
  accounts: CloudflareItem[];
  accountId: string;
  mode: EdgeMode;
  reason: EdgeModeReason;
  host: string | null;
  zone: CloudflareItem | null;
  worker: string;
  /** A non-R2 destination (O4): its access keys go to the Worker,
   * encrypted with the edge key. */
  sealedKeys: boolean;
}

/** Whether the Aktar Edge section offers Set Up Aktar Edge (O4): on R2, on
 * another S3-compatible destination with a domain of its own, or not with
 * why. Null for kinds without the section. */
/** `blocked`: another destination's Edge uses the Worker this setup would
 * make (one destination per Worker); the button shows disabled with why. */
export type EdgeSetupOption = { kind: "r2" } | { kind: "s3" } | { kind: "unavailable"; reason: string } | { kind: "blocked"; reason: string };

/** A destination Move and Keep Links' picker lists; `problem` says why it
 * can't take the files. */
export interface EdgeMoveTarget {
  id: string;
  name: string;
  problem: string | null;
}

/** The move this PC started (edge-move.json). */
export interface EdgeMoveState {
  sourceId: string;
  targetId: string;
  phase: "copying" | "finished";
  startedAt: number;
  /** Copying right now; else it waits for Continue Move…. */
  running: boolean;
}

/** The payload of `events.edgeMoveProgress`. */
export interface EdgeCopyProgress {
  total: number;
  copied: number;
  failed: number;
  listing: boolean;
}

/** How a run of the move ended. */
/** Import from Another Service (docs/aktar-edge.md, N4). XBackBone reads
 * an export folder on this PC. */
export type ImportService = "zipline" | "chibisafe" | "xbackbone";

/** The format Export Redirect Map… saves. */
export type RedirectMapFormat = "csv" | "redirects" | "nginx";

/** This run's files only: ones imported before aren't in `imported` or `total`. */
export interface ServiceImportProgress {
  imported: number;
  failed: number;
  total: number;
}

/** The payload of `events.serviceImportProgress`. */
export type ServiceImportPhase = { kind: "listing"; soFar: number } | ({ kind: "importing" } & ServiceImportProgress) | { kind: "edge" };

/** How an import ended. */
export interface ServiceImportOutcome extends ServiceImportProgress {
  /** Files an earlier import of this address brought in whose records are
   * still in history, skipped this time. */
  alreadyImported: number;
  cancelled: boolean;
  failures: { sourceId: string; fileName: string; message: string }[];
  shortLinks: number;
  skippedShortLinks: number;
  /** Lines in the redirect map. */
  redirects: number;
  /** The old hosts the redirects are for. */
  hosts: string[];
  /** Whether the target's Aktar Edge has the old links; `route` offers
   * Add <old host> to Edge…. */
  edge: { kind: "none" } | { kind: "sent"; route: boolean } | { kind: "failed"; message: string; route: boolean };
}

export interface ServiceImportRequest {
  service: ImportService;
  address: string;
  token: string | null;
  folder: string | null;
  targetId: string;
}

export interface EdgeMoveOutcome extends EdgeCopyProgress {
  cancelled: boolean;
  failures: { key: string; message: string }[];
  /** The target took over. */
  finished: boolean;
}

export interface EdgeSetupResult {
  url: string;
  version: string | null;
  mode: EdgeMode;
  turnstile: boolean;
}

export type EdgeStage = "database" | "worker" | "reach" | "turnstile" | "check" | "save";
export type EdgeStageState = "running" | "done" | "failed" | "skipped";

/** The payload of `events.edgeProgress`. */
export interface EdgeProgress {
  stage: EdgeStage;
  state: EdgeStageState;
}

/** The Aktar Edge section's state line. */
export interface EdgeHealth {
  version: string | null;
  bundledVersion: string;
  state: "upToDate" | "updateAvailable" | "newerThanApp" | "unknown";
  /** Set when Edge doesn't answer. */
  error: string | null;
  features: string[];
  /** The edge key is on this PC. */
  hasKey: boolean;
  /** "Also send to", from the Worker's config; null when it couldn't be read. */
  sendTo: EdgeSendTo | null;
}

export type EdgeSendFormat = "ntfy" | "json";

export interface EdgeSendTo {
  url: string | null;
  format: EdgeSendFormat;
}

/** Which Aktar Edge events become notifications; a missing field is on. */
export interface EdgeNotify {
  firstView?: boolean | null;
  limit?: boolean | null;
  comments?: boolean | null;
}

/** An upload's Aktar Edge counts (docs/aktar-edge.md, E1). */
export interface EdgeRecordViews {
  /** The share page's views when it has one, else the file's. */
  views: number;
  downloads: number;
  /** Unix milliseconds, null until the first counted request. */
  firstViewedAt: number | null;
  /** False when the link goes straight to the bucket (workers.dev mode). */
  counted: boolean;
  /** Why the counts couldn't be read. */
  error: string | null;
}

/** What Upload with a Download Limit made (docs/aktar-edge.md, E2). */
export interface EdgeLimitedUploads {
  uploads: { recordId: string; url: string; filename: string }[];
  failed: { filename: string; message: string }[];
}

export type EdgeLinkKind = "limit" | "signed";
export type EdgeLinkState = "open" | "usedUp" | "expired" | "unknown";

/** One of an upload's Edge links: a limited copy or a long private link. */
export interface EdgeLinkView {
  /** What Close names it by. */
  id: string;
  kind: EdgeLinkKind;
  url: string;
  max: number | null;
  remaining: number | null;
  /** Unix milliseconds. */
  expiresAt: number | null;
  createdAt: number;
  state: EdgeLinkState;
}

/** An upload's Edge links, and its own limit when it went up with one. */
export interface EdgeRecordLinks {
  own: EdgeLinkView | null;
  links: EdgeLinkView[];
  error: string | null;
}

/** A share page's comments and reactions (docs/aktar-edge.md, E4). */
export interface EdgePageFeedback {
  on: boolean;
  /** Reactions given, in the widget's order. */
  reactions: { emoji: string; count: number }[];
  /** Oldest first; `at` in Unix milliseconds, `name` may be empty. */
  comments: { id: number; name: string; body: string; at: number }[];
  /** Checked by Turnstile, else by rate limits only. */
  turnstile: boolean;
  /** workers.dev mode: the page's link that shows them. */
  edgeLink: string | null;
}

/** Aktar Edge's long links for a destination's copied link (E3), in days. */
export const edgeLinkDays = [30, 365] as const;

/** The destination's long link default when its uploads copy one. */
export function edgeLinkDaysOf(destination: DestinationConfig | undefined) {
  const days = destination?.edge?.linkDays;
  return destination && canDo(destination, "temporaryLinks") && (days === 30 || days === 365) ? days : null;
}

/** The most downloads a limit allows. */
export const edgeMaxDownloads = 100;

/** Whether a key is a limited one (`aktar-limited/`). */
export function isLimitedKey(key: string) {
  return key.startsWith("aktar-limited/");
}

/** The presets a page look can start from; "" is the default. */
export const pageThemePresets = ["light", "dark", "paper", "mono", "night", "ocean"] as const;
export type PageThemePreset = (typeof pageThemePresets)[number];

export interface PageTheme {
  preset?: PageThemePreset | null;
  /** `#rrggbb`. */
  accent?: string | null;
  name?: string | null;
  logo?: string | null;
  footer?: string | null;
  favicon?: string | null;
  /** Hide "Shared with Aktar". */
  hideBrand?: boolean | null;
}

export type FtpsMode = "explicit" | "implicit";
export type NextcloudLinks = "page" | "download" | "publicBaseURL";
export type ImmichLinks = "page" | "original";

export interface NextcloudSettings {
  /** `https://cloud.example.com`, maybe with a path. */
  server: string;
  /** From Test Connection; may differ from the login. */
  userId: string;
  /** Relative to the user's root, "Aktar" by default. */
  folder: string;
  links: NextcloudLinks;
}

/** What the storage named an upload by: GitHub's blob, Immich's asset and
 * shared link, pCloud's file and link, Nextcloud's share. */
export interface RemoteIds {
  id?: string | null;
  linkId?: string | null;
  created?: boolean | null;
}

/** A name and value of a custom uploader's request, in order. */
export interface HttpField {
  name: string;
  value: string;
}

export type HttpBody = "multipart" | "binary";

/** A custom uploader (src-tauri/src/custom_uploader, the Mac's
 * `HTTPUploader`): `endpoint` is the Request URL, the token the secret. */
export interface HttpUploader {
  method: string;
  query: HttpField[];
  headers: HttpField[];
  body: HttpBody;
  fileField: string;
  formFields: HttpField[];
  /** The link template; empty uses the whole answer. */
  url: string;
  thumbnailURL?: string | null;
  deletionURL?: string | null;
  deleteMethod: string;
  errorMessage?: string | null;
  source?: "manual" | "sharex" | "ishare" | "picgo" | "upic" | null;
  insecureHTTP: boolean;
}

export const newHttpUploader = (): HttpUploader => ({
  method: "POST",
  query: [],
  headers: [],
  body: "multipart",
  fileField: "file",
  formFields: [],
  url: "",
  deleteMethod: "GET",
  insecureHTTP: false,
});

export type EncryptionMode = "link" | "password";

// MARK: - Short links (src-tauri/src/short_links)

export type ShortLinkAuthType = "header" | "bearer" | "query" | "basic";
export type ShortLinkBodyType = "json" | "form";

/** One request of a shortener's definition. */
export interface ShortLinkRequest {
  method: string;
  path: string;
  query?: Record<string, string>;
  headers?: Record<string, string>;
  body?: unknown;
  bodyType?: ShortLinkBodyType;
  errorPath?: string;
  successStatuses?: number[];
  successPath?: string;
  successValue?: unknown;
  shortUrlPath?: string;
  idPath?: string;
  clicksPath?: string;
  lastClickPath?: string;
}

export interface ShortLinkCapabilities {
  delete: boolean;
  updateDestination: boolean;
  /** false: links can't expire. */
  expiration: "absolute" | "relative" | false;
  customCode: boolean;
  customDomain: boolean;
  stats: { clicks: boolean; lastClick: boolean };
}

/** A link shortener described as HTTP configuration (the shared
 * short-link-providers.json, or a custom one). */
export interface ShortLinkDefinition {
  id: string;
  name: string;
  kind: "selfHosted" | "hosted" | "custom";
  /** Absent: requests go to the destination's endpoint. */
  baseUrl?: string;
  needsDomain: boolean;
  auth?: { type: ShortLinkAuthType; name?: string };
  create: ShortLinkRequest;
  delete?: ShortLinkRequest;
  update?: ShortLinkRequest;
  stats?: ShortLinkRequest;
  test?: ShortLinkRequest;
  capabilities: ShortLinkCapabilities;
}

/** `DestinationConfig.shortLinks`, the same keys as the Mac app's. */
export interface ShortLinkSettings {
  /** A built-in definition's id, or "custom". */
  providerId: string;
  endpoint?: string;
  domain?: string;
  /** The definition when `providerId` is "custom". */
  custom?: ShortLinkDefinition;
  /** Shorten only links longer than this many characters; 0 always. */
  onlyLongerThan: number;
  shortenTemporaryLinks: boolean;
  allowInsecureHTTP: boolean;
}

export type ShortLinkStatus = "active" | "expired" | "deleted" | "orphaned" | "unknown";

export interface ShortLink {
  id: string;
  uploadId: string;
  provider: string;
  providerName: string;
  providerId: string | null;
  domain: string | null;
  shortUrl: string;
  targetUrl: string;
  /** Unix milliseconds, like the other times. */
  createdAt: number;
  expiresAt: number | null;
  status: ShortLinkStatus;
  /** Active, but past its expiry: "expired". */
  displayStatus: ShortLinkStatus;
  clicks: number | null;
  lastClickAt: number | null;
  statsCheckedAt: number | null;
}

/** An upload's short links for its details. */
export interface ShortLinkInfo {
  /** Newest first. */
  links: ShortLink[];
  activeId: string | null;
  canCreate: boolean;
  /** The provider reports clicks for the active link. */
  hasStats: boolean;
}

export interface ShortLinkTestResult {
  /** The link a custom shortener made; null for a read-only test. */
  created: { shortUrl: string; providerId: string | null } | null;
  cleanup: { kind: "none" } | { kind: "deleted" } | { kind: "failed"; message: string };
}

export type ShareXSecretLocation = { kind: "header" | "query" | "body"; name: string };

/** A ShareX configuration read for the consent screen. */
export interface ShareXImport {
  name: string | null;
  definition: ShortLinkDefinition;
  token: string | null;
  secretLocations: ShareXSecretLocation[];
  /** Where the token (and every link) is sent. */
  host: string;
  method: string;
  endpoint: string;
  usesHTTP: boolean;
  /** Its deletion URL isn't a simple request. */
  deletionSkipped: boolean;
}

/** Why a ShareX configuration couldn't be imported; `insecure` when it was
 * refused for http://. */
export interface ShareXFailure {
  message: string;
  insecure: boolean;
}

/** What moving a file means for short links to it. */
export type ShortLinkMovePlan = "nothing" | "update" | "warn";

export type FileKind = "image" | "video" | "audio" | "document" | "archive";
export const fileKinds: FileKind[] = ["image", "video", "audio", "document", "archive"];

export interface FileRouting {
  kinds?: FileKind[];
  /** Lowercase, without the dot. */
  extensions?: string[];
}

/** "off": nothing is made, downloaded or shown. "local": made on this PC,
 * kept only here. "bucket": also saved to a folder in the bucket. */
export type ThumbnailMode = "off" | "local" | "bucket";
export const thumbnailModes: ThumbnailMode[] = ["off", "local", "bucket"];

export type ImageFormat = "original" | "webp" | "avif" | "jpeg" | "png";
export const imageFormats: ImageFormat[] = ["original", "webp", "avif", "jpeg", "png"];

export interface ImageProcessing {
  format: ImageFormat;
  /** Lossy quality (one of `imageQualities`); null doesn't recompress. */
  quality: number | null;
  /** The longest side photos are scaled down to (one of `imageSizes`);
   * null keeps their size. */
  maxLongEdge: number | null;
  /** Drawn on each photo (docs/watermark.md); absent is none. */
  watermark?: Watermark | null;
}

export type WatermarkPosition = "topLeft" | "topRight" | "bottomLeft" | "bottomRight" | "center";
export const watermarkPositions: WatermarkPosition[] = ["topLeft", "topRight", "bottomLeft", "bottomRight", "center"];
/** Percent. */
export const watermarkOpacities = [30, 50, 80, 100];

/** A text or a logo drawn on photos before they're uploaded. Both set:
 * the logo. The logo's PNG is kept on this PC (`watermarkLogo`). */
export interface Watermark {
  text?: string | null;
  logo?: boolean | null;
  position: WatermarkPosition;
  opacity: number;
  /** The mark's width as a percent of the photo's: 10, 20 or 30. */
  scale: number;
}

/** "Light", "Medium" and "Strong" compression. */
export const imageQualities = [90, 80, 65] as const;
export const imageSizes = [3840, 2560, 1920, 1280, 1024] as const;

export type ImageMetadataPolicy = "removeLocation" | "removeAll" | "keepAll";
export const imageMetadataPolicies: ImageMetadataPolicy[] = ["removeLocation", "removeAll", "keepAll"];

export type FolderUploadMode = "zip" | "keepStructure";
export const folderUploadModes: FolderUploadMode[] = ["zip", "keepStructure"];

/** How long a temporary (presigned) link can stay valid, in seconds. Seven
 * days is the longest S3 allows. The minute-long ones are for confidential
 * files: S3 can't count downloads, so a link can't be single-use, but one
 * that dies minutes after it's sent is close. */
export const temporaryLinkDurations = [300, 900, 3600, 86_400, 604_800] as const;

export interface StorageCredentials {
  accessKeyId: string;
  /** For SFTP, the password or the private key (`-----BEGIN ...`). */
  secretAccessKey: string;
  sessionToken?: string | null;
  /** SFTP: an encrypted private key's passphrase. */
  keyPassphrase?: string | null;
}

export interface ConnectionResult {
  bucketReachable: boolean;
  writable: boolean;
  /** What opening the test file's public link returned; null when nothing
   * was uploaded to open. */
  publicLink: PublicLinkCheck | null;
  /** SFTP: the server's key (OpenSSH format) and its fingerprint. */
  hostKey?: string;
  hostKeyFingerprint?: string;
  /** SFTP: the stored key's fingerprint, when the server showed another
   * one. Nothing else was tried then. */
  previousHostKeyFingerprint?: string;
  /** Custom uploader: the link the server gave the test file. */
  uploadedLink?: string;
  /** Custom uploader: there was no deletion link, so the test file stays. */
  testFileStays?: boolean;
  /** More result lines (docs/more-destinations.md: the share link, the
   * commits made, the server's version, what stays on the server). */
  notes?: string[];
  /** Nextcloud: the user id the server goes by, for the WebDAV address. */
  nextcloudUserId?: string;
  /** GitHub: the repository's default branch. */
  defaultBranch?: string;
  /** Immich: the External Domain shared links use. */
  externalDomain?: string;
  /** SCP: whether the server runs shell commands. */
  scpCommands?: boolean;
  /** FTPS: the server certificate's fingerprint, which saving keeps: the
   * pinned one, or one the system doesn't trust (then `bucketReachable` is
   * false and `notes` ask whether to trust it). */
  tlsCertFingerprint?: string;
  /** FTPS: the saved fingerprint, when the server showed another one. */
  previousTlsCertFingerprint?: string;
}

export type PublicLinkCheck = { kind: "reachable" } | { kind: "status"; code: number } | { kind: "noResponse" };

export type JobState =
  | { kind: "waiting" }
  /** `resuming` while it continues an upload left unfinished before. */
  | { kind: "uploading"; progress: number; resuming: boolean }
  /** A destination's Video and Audio conversion runs first. */
  | { kind: "converting"; progress: number; /** A GIF being made from a video (Making GIF… 40%). */ gif?: boolean }
  /** `reused` when an earlier upload of the same file was found, and its
   * link copied instead. */
  | { kind: "succeeded"; publicUrl: string; recordId: string; reused: boolean; shortLinkError?: string | null }
  | { kind: "failed"; message: string }
  /** Failed for want of a connection: tried again when the network is
   * back, and while it looks up after a growing wait. */
  | { kind: "offline"; message: string }
  | { kind: "cancelled" };

export interface Job {
  id: string;
  filename: string;
  destinationId: string;
  destinationName: string;
  state: JobState;
  /** The watched folder it came from, by name. */
  source?: string | null;
  /** Its link is copied already, before the upload finished. */
  linkCopied?: boolean;
  /** A copied link's file is being downloaded. */
  downloading?: boolean;
}

/** The app's own shortcuts, for `setActionShortcut`. */
export type AppShortcut = "upload" | "uploadAndPaste" | "rename" | "capture" | "captureAndPaste" | "undo" | "readQrCode" | "copyText" | "steps" | "record";

export interface UploadRecord {
  id: string;
  localFilename: string;
  objectKey: string;
  publicUrl: string;
  destinationId: string;
  destinationName: string;
  mimeType: string;
  byteSize: number;
  createdAt: number;
  /** When an expiring upload gets deleted (Unix milliseconds), or null. */
  expiresAt: number | null;
  /** SHA-256 of the bytes uploaded, when it was worked out. */
  contentHash?: string | null;
  /** "watchedFolder:<ID>" for a watched folder's uploads. */
  source?: string | null;
  /** The watched folder's name at the time. */
  sourceName?: string | null;
  /** The message a file request's sender wrote on the request page. */
  requestNote?: string | null;
  /** When the file was last replaced in place (Unix milliseconds), or null. */
  replacedAt?: number | null;
  hasThumbnail: boolean;
  /** The thumbnail file on this PC. */
  thumbnailPath?: string | null;
  /** The active short link, which is what's copied; null without one. */
  shortUrl?: string | null;
  shortLinkId?: string | null;
  /** Its provider (a definition's id, or "custom"). */
  shortProvider?: string | null;
  /** The key of the upload's share page or gallery page, if it has one. */
  sharePageKey?: string | null;
  /** True while its page's link is closed (Close Link). */
  sharePageClosed?: boolean;
  /** The link to that page (with an encrypted upload's key in the
   * fragment when the key is in the link). */
  shareUrl?: string | null;
  /** Encrypted: its link is never formatted. */
  encrypted?: boolean;
  /** Custom uploader: its server gave a deletion link (kept in Aktar). */
  hasDeletionUrl?: boolean;
  /** Custom uploader: the server's own thumbnail of the file. */
  remoteThumbnailURL?: string | null;
  /** What the storage named the upload by. */
  remote?: RemoteIds | null;
  /** The Library (docs/library.md): when it was starred (null: not), its
   * note, and its tags' and collections' ids. */
  starredAt?: number | null;
  note?: string | null;
  tagIds?: string[];
  collectionIds?: string[];
  /** Delete After in app mode: Aktar deletes it when it's due. */
  expiryByApp?: boolean;
  /** History Sync: the device that made it and its name, when it's
   * another device. */
  origin?: string | null;
  originName?: string | null;
  /** Its copies on the destination's mirrors (docs/mirror-destinations.md). */
  mirrorCopies?: MirrorCopy[];
  /** The destination it was meant for, when that failed and this one (its
   * fallback) took it. */
  fallbackFrom?: string | null;
  /** The capture it was made from (`Captures/<id>/` on the device that
   * made it), for Edit Again. */
  captureId?: string | null;
  /** Local transcripts (the Mac repo's docs/local-transcripts.md): the
   * key of its WebVTT captions next to the file, and their language. */
  transcriptKey?: string | null;
  transcriptLang?: string | null;
  /** Aktar Edge (docs/aktar-edge.md, E2): the download limit it went up
   * with; its key is then a limited key and its link the limited link. */
  edgeLimit?: number | null;
}

export interface MirrorCopy {
  destinationId: string;
  destinationName: string;
  objectKey: string;
  url: string;
  status: "done" | "failed" | "pending";
  error?: string | null;
}

// MARK: - Watched folders (src-tauri/src/watched/model.rs)

export type Subfolders = "ignore" | "keepStructure" | "flatten";
export type FilterKind = "all" | "images" | "videos" | "screenshots" | "custom";
export type ModifiedPolicy = "ignore" | "uploadAgain" | "overwrite";
/** "tag" is the Mac's Finder tag; never offered on Windows. */
export type AfterUpload = "keep" | "trash" | "moveToUploaded" | "tag";
export type ClipboardPolicy = "copyLink" | "none";
/** What happens to an upload when its file is deleted from the folder. */
export type OnDeletePolicy = "keep" | "deleteRemote";
export type NotificationPolicy = "each" | "grouped" | "failuresOnly";

export interface WatchFilter {
  kind: FilterKind;
  include: string[];
  exclude: string[];
  minBytes: number | null;
  maxBytes: number | null;
}

export interface WatchHook {
  id: string;
  kind: "webhook" | "script";
  /** The webhook's URL, or the script's path. */
  target: string;
  enabled: boolean;
}

export interface WatchedFolder {
  id: string;
  name: string;
  path: string;
  enabled: boolean;
  preset: "screenshots" | null;
  /** null uploads to the default destination. */
  destinationID: string | null;
  /** null uses the destination's path template. */
  pathTemplate: string | null;
  subfolders: Subfolders;
  filter: WatchFilter;
  includeCloudOnly: boolean;
  modified: ModifiedPolicy;
  afterUpload: AfterUpload;
  /** Only works while the original stays in the folder (afterUpload "keep"). */
  onDelete: OnDeletePolicy;
  /** "Ask before deleting": every delete from the bucket waits for the user. */
  confirmDelete: boolean;
  clipboard: ClipboardPolicy;
  notifications: NotificationPolicy;
  /** null follows the destination; "public" or a temporary link's seconds. */
  temporaryLink: "public" | number | null;
  /** null follows the destination; 0 keeps uploads. */
  expiryDays: number | null;
  hooks: WatchHook[];
  addedAt: string;
}

export type WatchStatus = "watching" | "paused" | "disabled" | "accessNeeded" | "notFound" | "error";

export interface WatchedFolderInfo extends WatchedFolder {
  status: WatchStatus;
  waiting: number;
  uploading: number;
  failed: number;
  awaitingConfirmation: number;
  /** Uploads of deleted files on their way out of the bucket. */
  deleting: number;
  /** Deleted files whose uploads wait for "Delete from Bucket". */
  awaitingDeleteConfirmation: number;
  /** The file's name when exactly one waits. */
  awaitingDeleteName?: string | null;
  /** Unix milliseconds. */
  lastUploadAt: number | null;
  lastError: string | null;
}

export interface WatchOverview {
  paused: boolean;
  pauseReason: "user" | "battery" | "metered" | null;
  /** null, an ISO date, or "forever". */
  pausedUntil: string | null;
  pauseOnBattery: boolean;
  pauseOnMetered: boolean;
  folders: WatchedFolderInfo[];
}

export interface FolderCheck {
  path: string;
  name: string;
  /** Files already there that it would upload. */
  existingFiles: number;
}

export interface SettingsRequest {
  tab: string | null;
  watchPath: string | null;
  /** An aktar://import link to open "Import from Another Device" with. */
  importLink?: string | null;
  /** Opens "Import from ShareX" (the panel's offer). */
  shareXImport?: boolean;
}

export interface BucketObject {
  key: string;
  size: number;
  lastModified: number | null;
}

export interface BucketListing {
  prefix: string;
  folders: string[];
  objects: BucketObject[];
  nextContinuationToken: string | null;
}

export type OutputMode = "url" | "markdown" | "html" | "custom";

/** Settings > Recording (src-tauri/src/recording/mod.rs). */
export interface RecordingSettings {
  codec: "h264" | "hevc";
  /** 30, 60 or 120. */
  frameRate: number;
  quality: "standard" | "high";
  systemAudio: boolean;
  /** The microphone's ID; null is off. */
  microphone: string | null;
  showsCursor: boolean;
  uploadWhileRecording: boolean;
  /** Record as GIF (the Mac repo's docs/recording-tools.md, part 1). */
  format: "video" | "gif";
  gif: GifSettings;
  /** Part 2: the webcam bubble's camera (its name); null is off. */
  webcam: string | null;
  webcamSize: "small" | "medium" | "large";
  webcamShape: "round" | "roundedSquare";
  webcamCorner: "bottomLeft" | "bottomRight" | "topLeft" | "topRight";
  showClicks: boolean;
  highlightCursor: boolean;
  showKeystrokes: boolean;
  keystrokes: "shortcuts" | "all";
  /** Windows: Aktar's one-time explanation of keystrokes was accepted. */
  keystrokesExplained: boolean;
}

/** Settings > Screen Recording > GIF. */
export interface GifSettings {
  /** 10, 15, 20 or 25. */
  frameRate: number;
  /** The widest a GIF may be; 0 is the video's own width. */
  width: number;
  quality: "standard" | "high";
  loops: boolean;
}

export interface Settings {
  outputMode: OutputMode;
  customTemplate: string;
  showNotification: boolean;
  closePanelAfterUpload: boolean;
  language: string | null;
  shortcut: string | null;
  /** "Rename and upload clipboard"; null when it isn't set. */
  renameShortcut: string | null;
  /** "Upload clipboard and paste the link"; null when it isn't set, like
   * the three below. */
  pasteShortcut: string | null;
  /** "Capture and upload". */
  captureShortcut: string | null;
  /** "Capture, upload and paste the link". */
  capturePasteShortcut: string | null;
  /** "Undo the last upload". */
  undoShortcut: string | null;
  /** "Read QR code"; missing when it isn't set. */
  readQrShortcut?: string | null;
  /** "Copy text from screen"; missing when it isn't set. */
  copyTextShortcut?: string | null;
  /** "Start or finish steps"; missing when it isn't set. */
  stepsShortcut?: string | null;
  /** "Record screen"; missing when it isn't set. */
  recordShortcut?: string | null;
  /** Settings > Recording (src/lib/recording.ts). */
  recording: RecordingSettings;
  /** Step capture's Finish: "Copy as Markdown", as last left. */
  stepsCopyMarkdown?: boolean;
  /** "Transcribe videos on this device" (turned on through
   * `transcriptsApi.setEnabled`, which downloads the model first). */
  transcribeVideos?: boolean;
  /** The transcripts' language (a whisper code); missing is Automatic. */
  transcriptLanguage?: string | null;
  /** "Capture with": the screenshot tool Capture runs. */
  captureTool: CaptureToolId;
  /** "After a capture": what Enter in Aktar's overlay does. */
  afterCapture: AfterCapture;
  /** "Capture delay" in seconds: 0, 3, 5 or 10. */
  captureDelay: number;
  /** "Keep captures for" in days: 7, 30 or 90, 0 keeps them. */
  keepCapturesDays: number;
  /** "Check for sensitive info before uploading". */
  checkSensitiveInfo: boolean;
  /** "Check shared links daily" (link health). */
  checkLinksDaily: boolean;
  /** "Keep the panel ready": the panel is made at launch and never
   * released (docs/memory-usage.md). Off by default. */
  keepPanelReady: boolean;
  /** The folder a tool Aktar waits for saves to, when it isn't the
   * tool's own default; left out then. */
  captureFolder?: string;
  /** Each destination's own "Upload clipboard to this destination"
   * shortcut, by destination ID; left out when there are none. */
  destinationShortcuts?: Record<string, string>;
  /** Copy the link of an earlier upload of the same file to the same
   * destination instead of uploading it again. */
  reuseDuplicateLinks: boolean;
  /** Copy the link as soon as Aktar knows where the file goes, before the
   * upload finishes; offline, the upload waits for the network. */
  copyLinkRightAway: boolean;
  /** What holding Shift while uploading copies; missing is "file", "best"
   * turns Shift off. */
  shiftCopiedLink?: CopiedLink | null;
  localApiEnabled: boolean;
  localApiPort: number;
  autoCheckUpdates: boolean;
  autoInstallUpdates: boolean;
  /** "Delete after": one of `expiryDurations`, or 0 to keep uploads. It
   * only applies to a destination whose lifecycle rules are active. */
  deleteAfterDays: number;
  /** Settings > General > Search Text in Images. */
  searchTextInImages?: boolean;
  /** Settings > General > Requests: received files are looked up on
   * VirusTotal (the API key is in the credential store). */
  checkReceivedWithVirusTotal?: boolean;
  /** What Copy Text from Screen copies (the Mac repo's
   * docs/text-from-screen.md, "Formats"); missing is plain text. */
  textFormat?: TextFormat;
  /** Library > Default view: the layout a new Library window opens in;
   * missing is the standard one. */
  libraryView?: string | null;
  /** Statistics' Set Price, by destination ID. */
  statsPriceOverrides?: Record<string, { perGBMonth: number; currency: "USD" | "EUR"; baseMonthly: number | null }>;
  /** The last lifecycle rules check of each destination, by ID. Left out
   * when there are none. */
  expiryRules?: Record<string, ExpiryRulesCheck>;
  /** The destinations whose bucket has the trash rule, by ID. Left out
   * when there are none. */
  trashRules?: string[];
}

/** Whether deletes on this destination go to its bucket's trash first. */
export function usesTrash(destination: DestinationConfig | undefined) {
  return destination?.trash !== false;
}

/** One file in a destination's trash (src-tauri/src/trash.rs). */
export interface TrashItem {
  trashKey: string;
  originalKey: string;
  name: string;
  /** The original folder, "" at the bucket's root. */
  folder: string;
  /** "yyyy-MM-dd", the day of the delete (UTC). */
  deletedOn: string;
  /** Unix milliseconds, when this PC deleted it (from its history record). */
  deletedAt?: number | null;
  size: number;
  daysLeft: number;
  /** Its share pages, deleted for good with it. */
  companions: string[];
}

export interface TrashGroup {
  destinationId: string;
  destinationName: string;
  items: TrashItem[];
  /** Every key under its trash (Empty Trash). */
  allKeys: string[];
  error: string | null;
}

export interface RestoreTarget {
  key: string;
  name: string;
  renamed: boolean;
}

export type SettingsPatch = Partial<
  Pick<
    Settings,
    | "outputMode"
    | "customTemplate"
    | "showNotification"
    | "closePanelAfterUpload"
    | "reuseDuplicateLinks"
    | "copyLinkRightAway"
    | "shiftCopiedLink"
    | "autoCheckUpdates"
    | "autoInstallUpdates"
    | "deleteAfterDays"
    | "searchTextInImages"
    | "checkReceivedWithVirusTotal"
    | "textFormat"
    | "captureTool"
    | "afterCapture"
    | "captureDelay"
    | "keepCapturesDays"
    | "checkSensitiveInfo"
    | "checkLinksDaily"
    | "keepPanelReady"
  >
> & {
  /** An empty string goes back to the tool's own folder. */
  captureFolder?: string;
  /** An empty string is Automatic. */
  transcriptLanguage?: string;
  /** An empty string is the standard view. */
  libraryView?: string;
};

/** "After a capture" (the Mac repo's docs/capture-editor.md). */
export type AfterCapture = "upload" | "quickAccess" | "editor";

export type CaptureToolId = "aktar" | "system" | "flameshot" | "sharex" | "greenshot" | "snagit" | "picpick" | "satty" | "swappy" | "spectacle";

/** How an image comes back from a tool (src-tauri/src/capture_tools.rs):
 * Aktar runs it and reads its file, runs it as an editor after the system
 * capture, waits for its Copy or Save, or the tool sends it to Aktar. */
export type CaptureToolKind = "aktar" | "system" | "run" | "editAfter" | "wait" | "send";

export interface CaptureToolStatus {
  id: CaptureToolId;
  name: string;
  kind: CaptureToolKind;
  /** Aktar's Capture can start it; otherwise it's used with its own
   * shortcut, and Capture uses the system tool. */
  canStart: boolean;
  installed: boolean;
  website: string;
  defaultFolder: string | null;
  /** For a tool that sends files to Aktar. */
  uploadProgram: string | null;
  uploadArguments: string | null;
  uploadCommand: string | null;
}

/** Which of an upload's links is copied (src-tauri/src/copied_link.rs). */
export type TextFormat = "plain" | "markdown" | "json";

export type CopiedLink = "best" | "page" | "file";
export const copiedLinks: CopiedLink[] = ["best", "page", "file"];

/** The source text of each choice's label, shared with the Mac app. */
export const copiedLinkLabels: Record<CopiedLink, string> = {
  best: "Short or Page Link (Default)",
  page: "Page Link",
  file: "Direct File Link",
};

export type BucketCheckLevel = "ok" | "info" | "warning" | "problem" | "unknown";

export interface BucketCheckResult {
  id: string;
  level: BucketCheckLevel;
  title: string;
  detail: string | null;
  fix: string | null;
  action: "add-abort-rule" | "set-up-expiry-rules" | null;
}

export interface BucketCheckReport {
  destinationId: string;
  destinationName: string;
  checkedAt: string;
  results: BucketCheckResult[];
}

/** The only "Delete after" choices, in days (src-tauri/src/expiry.rs). */
export const expiryDurations = [1, 3, 7, 14, 30, 60, 90, 180, 365] as const;

/** The durations of desktop 0.18.0 and earlier: an "active" check those
 * recorded (no `durations`) means the bucket has these four rules. */
export const firstExpiryDurations = [1, 7, 14, 30] as const;

export type ExpiryRulesStatus =
  | { kind: "active" }
  | { kind: "denied"; message: string }
  | { kind: "unsupported"; message: string };

export interface ExpiryRulesCheck {
  status: ExpiryRulesStatus;
  checkedAt: number;
  /** With "active": the durations whose rule the bucket has. */
  durations?: number[];
}

/** The durations "Delete after" can use with a check, shortest first. */
export function activeExpiryDurations(check: ExpiryRulesCheck | null | undefined): number[] {
  if (check?.status.kind !== "active") return [];
  const saved: readonly number[] = check.durations ?? firstExpiryDurations;
  return expiryDurations.filter((days) => saved.includes(days));
}

/** What a "Delete after" picker lists besides Off: the durations offered,
 * plus `selected` when it isn't one of them, so a saved choice whose rule
 * the bucket lacks still shows. */
export function expiryChoices(offered: readonly number[], selected?: number | null): number[] {
  return expiryDurations.filter((days) => offered.includes(days) || days === selected);
}

/** What the destination form found out about the lifecycle rules while it
 * was open, recorded when the destination is saved. `check` is null when
 * auto-delete was turned off there. `connection` is the bucket that was
 * checked, so a result for a bucket the form no longer points at is ignored. */
export interface RulesConnection {
  endpoint: string;
  bucket: string;
  region: string;
}
export type FormRules =
  | { kind: "notChecked" }
  | { kind: "checked"; check: ExpiryRulesCheck | null; connection?: RulesConnection };

/** Whether the destination's bucket is known to have Aktar's lifecycle
 * rules, which is what makes "Delete after" available for it. */
export function expiryRulesActive(settings: Settings | null, destinationId: string | undefined) {
  if (!settings || !destinationId) return false;
  return settings.expiryRules?.[destinationId]?.status.kind === "active";
}

/** The durations whose rule the destination's bucket has. */
export function expiryRuleDurations(settings: Settings | null, destinationId: string | undefined) {
  if (!settings || !destinationId) return [];
  return activeExpiryDurations(settings.expiryRules?.[destinationId]);
}

/** The "Delete after" picked for a destination, whether or not its bucket
 * has the rules yet. */
export function deleteAfterDays(settings: Settings | null, destination: DestinationConfig | undefined) {
  return destination?.expiryDays ?? settings?.deleteAfterDays ?? 0;
}

/** The "Delete after" that actually applies to a destination: its choice
 * once its rules are active, and 0 (Off) until then. */
export function effectiveDeleteAfterDays(settings: Settings | null, destination: DestinationConfig | undefined) {
  return expiryRulesActive(settings, destination?.id) ? deleteAfterDays(settings, destination) : 0;
}

export type LocalApiStatus =
  | { kind: "off" }
  | { kind: "starting" }
  | { kind: "running" }
  | { kind: "failed"; message: string };

export type ApiTokenAccess = "full" | "read";

/** A local API token without its secret (the Mac repo's docs/api-tokens.md). */
export interface ApiTokenInfo {
  id: string;
  name: string;
  access: ApiTokenAccess;
  /** ISO 8601; null for the Default token. */
  createdAt: string | null;
  lastUsedAt: string | null;
  isDefault: boolean;
}

export interface AccessLogEntry {
  at: string;
  tokenId: string | null;
  client: string | null;
  method: string;
  path: string;
  status: number;
  bytes: number;
}

export interface LocalApiState {
  enabled: boolean;
  port: number;
  /** The Default token. */
  token: string;
  status: LocalApiStatus;
  /** Default first. */
  tokens: ApiTokenInfo[];
  keepAccessLog: boolean;
}

export type UpdateStatus =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "upToDate" }
  | { kind: "available"; version: string; notes: string | null }
  | { kind: "downloading"; version: string; progress: number | null }
  | { kind: "readyToInstall"; version: string }
  | { kind: "failed"; message: string };

export interface AppInfo {
  version: string;
  language: string;
  /** Windows' regional format (Settings > Time & language > Region), for
   * dates and numbers, which can differ from the display language. */
  regionLocale: string | null;
  /** Installed from the Microsoft Store, which handles updates. */
  packaged: boolean;
  /** Kept up to date by Aktar's own updater: not a Store package, and on
   * Linux only an AppImage (a .deb is updated by its package manager). */
  updatesItself: boolean;
  languageOverride: string | null;
  languages: [string, string][];
  /** A Linux Wayland session, where apps can't have global shortcuts. */
  wayland: boolean;
  /** What starts this copy (Linux), for system shortcuts like
   * `<launchCommand> --capture`. */
  launchCommand: string | null;
}

export interface UploadSucceeded {
  destinationId: string;
  objectKey: string;
  byteSize: number;
}

/** A file waiting for its name in "Name This Upload". */
export interface NameRequest {
  id: string;
  /** The name without its extension, to start from. */
  name: string;
  /** The extension, which stays; empty when there's none. */
  extension: string;
}

/** A file request made on this PC (src-tauri/src/file_requests.rs). */
export interface FileRequest {
  id: string;
  destinationID: string;
  title: string;
  note: string;
  /** ISO 8601. */
  createdAt: string;
  expiresAt: string;
  slotCount: number;
  maxBytes: number;
  link: string;
  received: number;
  closedAt?: string | null;
  /** The extensions it takes (lowercase, no dot); none takes any. */
  accept?: string[] | null;
  /** Where Aktar posts when files arrive; none for none. */
  webhook?: string | null;
}

/** Share Text Once's choices: 1 hour, 1 day, 7 days. */
export const shareOnceDurations = [3600, 86_400, 604_800] as const;

export interface NewShareOnce {
  text: string;
  seconds: number;
  destinationId: string | null;
}

export interface NewNote {
  text: string;
  filename: string;
  destinationId: string;
  /** The upload it was shared as before. */
  recordId: string | null;
}

/** A note's upload and its page's link, copied by `shareNote`. */
export interface SharedNote {
  recordId: string;
  filename: string;
  link: string;
}

export interface ShareOnceMade {
  /** The page's link with the key in its fragment; copied already. */
  link: string;
  /** ISO 8601 UTC. */
  expiresAt: string;
}

/** Whether a destination can hold a Share Once message: S3 with pages. */
export function canShareOnce(destination: Pick<DestinationConfig, "preset" | "capabilities">) {
  const capabilities = destination.capabilities ?? presetCapabilities(destination.preset);
  return kindOfPreset(destination.preset) === "s3" && capabilities.temporaryLinks && capabilities.sharePages;
}

export interface NewFileRequest {
  destinationId: string | null;
  title: string;
  note: string;
  seconds: number;
  slotCount: number;
  maxBytes: number;
  /** Extensions as typed ("png, jpg"); empty takes any. */
  accept: string;
  /** The notify URL as typed; empty for none. */
  webhook: string;
}

/** What "Extend" did. */
export interface RequestExtension {
  request: FileRequest;
  linkChanged: boolean;
}

/** Why a request couldn't be made: the bucket refused the CORS rule (with
 * the rule to set by hand), or anything else. */
export type RequestError = { kind: "cors"; message: string; rule: string } | { kind: "failed"; message: string };

export const requestDurations = [3600, 86_400, 604_800];
export const requestSlotCounts = [1, 5, 10, 20];
export const requestSizeLimits = [100_000_000, 1_000_000_000, 2_000_000_000, 5_000_000_000];

/** Files of one upload to an "Ask for a Password" destination, waiting
 * for the password they're encrypted with. */
export interface PasswordRequest {
  id: string;
  destinationName: string;
  /** The first file's name, and how many there are. */
  filename: string;
  count: number;
}

/** A QR code's modules, row by row ("1" dark, "0" light), without the
 * quiet zone. */
export interface QrMatrix {
  size: number;
  modules: string;
}

/** "Share to Another Device": the link the QR code holds, and the code
 * ("XXXX-XXXX-XXXX") that's typed on the other device. */
export interface TransferShare {
  link: string;
  code: string;
}

/** What a transfer link carries. */
export interface TransferPayload {
  destination: DestinationConfig;
  credentials: StorageCredentials;
  /** The app-level template, sent along with a destination that copies
   * with it. */
  customTemplate: string | null;
  /** History Sync's group, epoch and key, when the sender included it. */
  sync?: { id: string; epoch: number; key: string } | null;
  /** The destination's Aktar Edge key, when it has Edge. */
  edgeKey?: string | null;
}

/** "Set Up Cloudflare R2": a Cloudflare account or zone (domain). */
export interface CloudflareItem {
  id: string;
  name: string;
}

/** A pasted token's ID (also the S3 access key ID) and the accounts it
 * can see. */
export interface CloudflareToken {
  tokenId: string;
  accounts: CloudflareItem[];
}

/** What's on a Cloudflare account, for the setup's choices. */
export interface CloudflareAccount {
  buckets: string[];
  zones: CloudflareItem[];
}

/** Why a transfer link couldn't be opened; `checkTransferLink` and
 * `openTransfer` reject with one of these. */
export type TransferError = "notTransfer" | "newerVersion" | "wrongCode" | "expired";

export type AppWindowName = "library" | "settings" | "onboarding" | "update" | "note";

export const api = {
  appInfo: () => invoke<AppInfo>("app_info"),

  listDestinations: () => invoke<DestinationConfig[]>("list_destinations"),
  storagePresets: () => invoke<PresetInfo[]>("storage_presets"),
  /** `deleteOldThumbnails` empties the bucket folder `thumbnailCleanupPrefix`
   * names, in the background. */
  /** `cloudflareToken`: null keeps the saved one, "" removes it.
   * `shortLinkToken`: the one typed; null keeps the saved one while the
   * provider stays the same.
   * `watermarkLogo`: a base64 PNG from `pickWatermarkLogo` to keep, "" to
   * remove the saved one, null to leave it as it is. */
  saveDestination: (
    config: DestinationConfig,
    credentials: StorageCredentials | null,
    rules: FormRules,
    deleteOldThumbnails = false,
    cloudflareToken: string | null = null,
    shortLinkToken: string | null = null,
    watermarkLogo: string | null = null,
  ) =>
    invoke<DestinationConfig>("save_destination", {
      config,
      credentials,
      rules,
      deleteOldThumbnails,
      cloudflareToken,
      shortLinkToken,
      watermarkLogo,
    }),
  /** "Choose Image..." for a watermark logo: the PNG to keep (base64), or
   * null when cancelled. Rejects with the message to show. */
  pickWatermarkLogo: () => invoke<string | null>("pick_watermark_logo"),
  /** The watermark logo saved for a destination (base64 PNG). */
  watermarkLogo: (id: string) => invoke<string | null>("watermark_logo", { id }),
  /** The provider whose short link token is saved for the destination. */
  savedShortLinkProvider: (id: string) => invoke<string | null>("saved_short_link_provider", { id }),
  shortLinkProviders: () =>
    invoke<{ providers: ShortLinkDefinition[]; customTemplate: ShortLinkDefinition }>("short_link_providers"),
  /** `token`: the one typed; null tests with the saved one. */
  testShortLinks: (destinationId: string | null, settings: ShortLinkSettings, token: string | null) =>
    invoke<ShortLinkTestResult>("test_short_links", { destinationId, settings, token }),
  /** Rust opens the file dialog; null when it was cancelled. Rejects with a
   * `ShareXFailure`. */
  pickShareXConfiguration: (allowInsecureHttp: boolean) =>
    invoke<ShareXImport | null>("pick_sharex_configuration", { allowInsecureHttp }),
  /** `refresh` fetches the active link's clicks first when they're old. */
  shortLinkInfo: (id: string, refresh: boolean) => invoke<ShortLinkInfo>("short_link_info", { id, refresh }),
  /** Rejects with the reason it couldn't be made. */
  createShortLink: (id: string) => invoke<void>("create_short_link", { id }),
  /** Makes one and copies it, or says why not in a notification. */
  retryShortLink: (id: string) => invoke<void>("retry_short_link", { id }),
  deleteShortLink: (linkId: string) => invoke<void>("delete_short_link", { linkId }),
  shortLinkMovePlan: (destinationId: string, key: string) =>
    invoke<ShortLinkMovePlan>("short_link_move_plan", { destinationId, key }),
  hasCloudflareToken: (id: string) => invoke<boolean>("has_cloudflare_token", { id }),
  /** Checks the token typed, or the destination's saved one. */
  checkCloudflareToken: (destinationId: string | null, token: string | null) =>
    invoke<void>("check_cloudflare_token", { destinationId, token }),
  testDestinationHook: (destination: DestinationConfig, hook: WatchHook) =>
    invoke<void>("test_destination_hook", { destination, hook }),
  setDestinationShortcut: (id: string, accelerator: string | null) =>
    invoke<void>("set_destination_shortcut", { id, accelerator }),
  /** "Images and videos go to Screenshots", under the panel's destination picker. */
  routingHints: () => invoke<string[]>("routing_hints"),
  /** Writes `path` over an upload, keeping its key and link. */
  replaceUpload: (id: string, path: string) => invoke<void>("replace_upload", { id, path }),
  replaceObject: (destinationId: string, key: string, path: string) =>
    invoke<void>("replace_object", { destinationId, key, path }),
  /** The bucket folder of thumbnails saving `config` would stop using, to
   * ask whether they go. */
  thumbnailCleanupPrefix: (config: DestinationConfig) => invoke<string | null>("thumbnail_cleanup_prefix", { config }),
  removeDestination: (id: string) => invoke<void>("remove_destination", { id }),
  setDefaultDestination: (id: string) => invoke<void>("set_default_destination", { id }),
  /** Settings > Destinations > Use For: `kind` goes to `id`, or to the
   * default with null. */
  /** Wayland: the desktop's keyboard shortcut settings. */
  openShortcutSettings: () => invoke<void>("open_shortcut_settings"),
  setKindDestination: (kind: FileKind, id: string | null) => invoke<void>("set_kind_destination", { kind, id }),
  /** A copy with the same keys, as a starting point for another profile on
   * the same bucket. */
  duplicateDestination: (id: string) => invoke<DestinationConfig>("duplicate_destination", { id }),
  /** A fresh code and link with the destination's keys; rejects with the
   * usual message when its keys are missing. */
  /** With `includeSync`, the sync destination's link also carries History
   * Sync's key (never the passphrase). */
  createTransfer: (destinationId: string, includeSync = false) => invoke<TransferShare>("create_transfer", { destinationId, includeSync }),
  checkTransferLink: (link: string) => invoke<void>("check_transfer_link", { link }),
  openTransfer: (link: string, code: string) => invoke<TransferPayload>("open_transfer", { link, code }),
  /** Saves an imported destination and its keys under its own ID, adding
   * it or updating the one here with that ID. Resolves to it as saved. */
  importDestination: (config: DestinationConfig, credentials: StorageCredentials, customTemplate: string | null, edgeKey: string | null = null) =>
    invoke<DestinationConfig>("import_destination", { config, credentials, customTemplate, edgeKey }),
  /** "Set Up Cloudflare R2". The token is only sent to Cloudflare and used
   * for the keys; Rust never keeps it. */
  /** With `edge`, the Aktar Edge template (a superset of R2's). */
  openCloudflareTokenPage: (edge = false) => invoke<void>("open_cloudflare_token_page", { edge }),
  cloudflareCheckToken: (token: string) => invoke<CloudflareToken>("cloudflare_check_token", { token }),
  cloudflareAccount: (token: string, accountId: string) =>
    invoke<CloudflareAccount>("cloudflare_account", { token, accountId }),
  cloudflareCreateBucket: (token: string, accountId: string, bucket: string) =>
    invoke<void>("cloudflare_create_bucket", { token, accountId, bucket }),
  /** The r2.dev address without a zone and domain. Returns the public base URL. */
  cloudflareEnablePublicLinks: (
    token: string,
    accountId: string,
    bucket: string,
    zone: CloudflareItem | null,
    domain: string | null,
  ) => invoke<string>("cloudflare_enable_public_links", { token, accountId, bucket, zone, domain }),
  cloudflareSaveDestination: (
    token: string,
    tokenId: string,
    accountId: string,
    bucket: string,
    publicBaseUrl: string,
    name: string,
    /** The links are on a domain of the user's own, so the path is just
     * the {short} code. */
    ownDomain: boolean,
  ) =>
    invoke<DestinationConfig>("cloudflare_save_destination", { token, tokenId, accountId, bucket, publicBaseUrl, name, ownDomain }),
  /** Aktar Edge (docs/aktar-edge.md, E0). The token only passes through;
   * the edge key never comes to a window. */
  edgeOpenTokenPage: () => invoke<void>("edge_open_token_page"),
  edgeOpenWorkersDashboard: () => invoke<void>("edge_open_workers_dashboard"),
  edgePlan: (destinationId: string, token: string, accountId: string | null) =>
    invoke<EdgePlan>("edge_plan", { destinationId, token, accountId }),
  edgeInstall: (destinationId: string, token: string, accountId: string | null) =>
    invoke<EdgeSetupResult>("edge_install", { destinationId, token, accountId }),
  edgeUpdate: (destinationId: string, token: string) => invoke<EdgeSetupResult>("edge_update", { destinationId, token }),
  edgeRemove: (destinationId: string, token: string, deleteData: boolean) =>
    invoke<void>("edge_remove", { destinationId, token, deleteData }),
  edgeForget: (destinationId: string) => invoke<void>("edge_forget", { destinationId }),
  edgeHealth: (destinationId: string) => invoke<EdgeHealth>("edge_health", { destinationId }),
  /** The notification toggles here and "Also send to" on the Worker. */
  edgeSaveNotifications: (destinationId: string, notify: EdgeNotify, sendToUrl: string | null, sendToFormat: EdgeSendFormat) =>
    invoke<void>("edge_save_notifications", { destinationId, notify, sendToUrl, sendToFormat }),
  /** Counts by record id; records without Edge are left out. */
  edgeStats: (recordIds: string[]) => invoke<Record<string, EdgeRecordViews>>("edge_stats", { recordIds }),
  /** Download limits (docs/aktar-edge.md, E2). */
  edgeTakeLimitedUploadRequest: () => invoke<boolean>("edge_take_limited_upload_request"),
  edgeUploadLimited: (destinationId: string, paths: string[], downloads: number) =>
    invoke<EdgeLimitedUploads>("edge_upload_limited", { destinationId, paths, downloads }),
  edgeLimitedLink: (recordId: string, downloads: number) => invoke<string>("edge_limited_link", { recordId, downloads }),
  edgeRecordLinks: (recordId: string) => invoke<EdgeRecordLinks>("edge_record_links", { recordId }),
  edgeCloseLink: (recordId: string, linkId: string) => invoke<void>("edge_close_link", { recordId, linkId }),
  /** A long private link ending at `expires` (Unix seconds), E3. */
  edgeLongLink: (recordId: string, expires: number) => invoke<string>("edge_long_link", { recordId, expires }),
  /** Comments and reactions (docs/aktar-edge.md, E4). */
  setDestinationEdgeComments: (id: string, on: boolean) => invoke<void>("set_destination_edge_comments", { id, on }),
  edgePageFeedback: (recordId: string) => invoke<EdgePageFeedback>("edge_page_feedback", { recordId }),
  edgeSetPageFeedback: (recordId: string, on: boolean) => invoke<void>("edge_set_page_feedback", { recordId, on }),
  edgeDeleteComment: (recordId: string, commentId: number) => invoke<void>("edge_delete_comment", { recordId, commentId }),
  /** Same links, different bucket (docs/aktar-edge.md, O4). */
  edgeSetupOption: (destinationId: string) => invoke<EdgeSetupOption | null>("edge_setup_option", { destinationId }),
  edgeMoveTargets: (destinationId: string) => invoke<EdgeMoveTarget[]>("edge_move_targets", { destinationId }),
  edgeMoveState: () => invoke<EdgeMoveState | null>("edge_move_state"),
  edgeMoveStart: (sourceId: string, targetId: string) => invoke<EdgeMoveOutcome>("edge_move_start", { sourceId, targetId }),
  edgeMoveCancel: () => invoke<void>("edge_move_cancel"),
  edgeMoveStopReading: () => invoke<void>("edge_move_stop_reading"),
  /** Add <old host> to Edge… (N4): a route for an old host to the Worker. */
  edgeAddHost: (destinationId: string, token: string, host: string) => invoke<void>("edge_add_host", { destinationId, token, host }),
  serviceImportStart: (request: ServiceImportRequest) => invoke<ServiceImportOutcome>("service_import_start", { request }),
  serviceImportCancel: () => invoke<void>("service_import_cancel"),
  serviceImportUnfinished: (service: ImportService, address: string, targetId: string) =>
    invoke<boolean>("service_import_unfinished", { service, address, targetId }),
  /** False when the save dialog was cancelled. */
  serviceImportExportMap: (format: RedirectMapFormat) => invoke<boolean>("service_import_export_map", { format }),
  setDestinationExpiry: (id: string, days: number) => invoke<void>("set_destination_expiry", { id, days }),
  setDestinationLink: (id: string, seconds: number | null) => invoke<void>("set_destination_link", { id, seconds }),
  /** Aktar Edge's 30 days or 1 year (docs/aktar-edge.md, E3); the 7-day
   * temporary link is kept as the fallback. */
  setDestinationEdgeLink: (id: string, days: number | null) => invoke<void>("set_destination_edge_link", { id, days }),
  /** Why a custom uploader can't be saved (the Request URL, then the
   * templates), or null. */
  customUploaderProblem: (endpoint: string, uploader: HttpUploader) => invoke<string | null>("custom_uploader_problem", { endpoint, uploader }),
  testConnection: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<ConnectionResult>("test_connection", { config, credentials }),
  /** Check Bucket (docs/checks-and-extras.md, part 3): read-only checks
   * of an S3 bucket's settings, with the keys being entered or the saved
   * ones. */
  checkBucket: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<BucketCheckReport>("check_bucket", { config, credentials }),
  /** Check Bucket's Add Rule: removes unfinished multipart uploads after 7
   * days, other rules kept. */
  bucketAddAbortRule: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<void>("bucket_add_abort_rule", { config, credentials }),
  expiryRulesStatus: (destinationId: string) => invoke<ExpiryRulesCheck | null>("expiry_rules_status", { destinationId }),
  setUpExpiryRules: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<ExpiryRulesCheck>("set_up_expiry_rules", { config, credentials }),
  /** The tmp/{N}d/ folders that already hold files and would start expiring
   * once the missing rules are set up. */
  expiryPrefixesInUse: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<string[]>("expiry_prefixes_in_use", { config, credentials }),
  removeExpiryRules: (config: DestinationConfig, credentials: StorageCredentials | null) =>
    invoke<void>("remove_expiry_rules", { config, credentials }),

  /** Returns how many files and folders were queued: nothing is queued
   * when there's no destination (Rust then says so itself). With `rename`,
   * each file first waits for its name (`pendingNames`). */
  uploadFiles: (paths: string[], destinationId?: string, rename = false, shift = false) =>
    invoke<number>("upload_files", { paths, destinationId: destinationId ?? null, rename, shift }),
  /** With `shift`, the link Settings > General picks for Shift is copied. */
  uploadClipboard: (shift = false) => invoke<boolean>("upload_clipboard", { shift }),
  /** Windows' snipping bar, then the upload of the snip. */
  captureScreen: () => invoke<void>("capture_screen"),
  /** An area of the screen, then a dialog with what its QR codes say. */
  readQrCode: () => invoke<void>("read_qr_code"),
  /** An area of the screen, then its text on the clipboard. */
  copyTextFromScreen: () => invoke<void>("copy_text_from_screen"),
  /** Takes back the upload (and the rest of its drop or paste): deleted
   * from the bucket, and the clipboard put back. */
  undoUpload: (id: string) => invoke<void>("undo_upload", { id }),
  /** The history entries Undo would take back right now. */
  undoableUploads: () => invoke<string[]>("undoable_uploads"),
  pendingNames: () => invoke<NameRequest[]>("pending_names"),
  /** Uploads a file waiting for its name, or drops it (Cancel) for null. */
  resolveName: (id: string, name: string | null) => invoke<void>("resolve_name", { id, name }),
  pendingPasswords: () => invoke<PasswordRequest[]>("pending_passwords"),
  listRequests: () => invoke<FileRequest[]>("list_requests"),
  /** Rejects with a `RequestError`. */
  createRequest: (request: NewFileRequest) => invoke<FileRequest>("create_request", { request }),
  checkRequests: () => invoke<void>("check_requests"),
  /** Share Text Once; rejects with a `RequestError` (a CORS rule to add). */
  shareOnce: (request: NewShareOnce) => invoke<ShareOnceMade>("share_once", { request }),
  /** Whether the tray asked for Share Text Once since the panel last looked. */
  /** null: cancelled (a password prompt, or the sensitive info check). */
  shareNote: (note: NewNote) => invoke<SharedNote | null>("share_note", { note }),
  sharedNote: (recordId: string) => invoke<SharedNote | null>("shared_note", { recordId }),
  takeShareOnceRequest: () => invoke<boolean>("take_share_once_request"),
  /** The clipboard's text, or null when it has none. */
  clipboardText: () => invoke<string | null>("clipboard_text"),
  /** Whether a VirusTotal API key is saved (the key never comes back). */
  hasVirusTotalKey: () => invoke<boolean>("has_virus_total_key"),
  /** Saves the VirusTotal API key; an empty one removes it. */
  setVirusTotalKey: (key: string) => invoke<void>("set_virus_total_key", { key }),
  closeRequest: (id: string) => invoke<void>("close_request", { id }),
  /** "Extend": valid for `seconds` from now; the link changes on a
   * destination that signs its links. */
  extendRequest: (id: string, seconds: number) => invoke<RequestExtension>("extend_request", { id, seconds }),
  /** "Clone…": the Request Files dialog's starting values, or null when
   * the request is gone. */
  cloneRequest: (id: string) => invoke<NewFileRequest | null>("clone_request", { id }),
  /** "Close Link…" / "Reopen Link" on an upload with a share page. */
  closePageLink: (id: string) => invoke<void>("close_page_link", { id }),
  reopenPageLink: (id: string) => invoke<void>("reopen_page_link", { id }),
  forgetRequest: (id: string) => invoke<void>("forget_request", { id }),
  /** Uploads what waited with this password, or drops it for null. */
  resolvePassword: (id: string, password: string | null) => invoke<void>("resolve_password", { id, password }),
  /** Whether Alt is held right now (drops don't say). */
  altKeyDown: () => invoke<boolean>("alt_key_down"),
  shiftKeyDown: () => invoke<boolean>("shift_key_down"),
  listJobs: () => invoke<Job[]>("list_jobs"),
  retryJob: (id: string) => invoke<void>("retry_job", { id }),
  cancelJob: (id: string) => invoke<void>("cancel_job", { id }),
  dismissJob: (id: string) => invoke<void>("dismiss_job", { id }),

  listHistory: () => invoke<UploadRecord[]>("list_history"),
  /** The newest `limit` uploads, without reading the whole history. */
  recentUploads: (limit: number) => invoke<UploadRecord[]>("recent_uploads", { limit }),
  /** Makes or fetches a history entry's missing thumbnail; true when it has one now. */
  loadRecordThumbnail: (id: string) => invoke<boolean>("load_record_thumbnail", { id }),
  /** A bucket file's thumbnail as a data URL, or null for its icon. */
  bucketThumbnail: (destinationId: string, object: BucketObject) =>
    invoke<string | null>("bucket_thumbnail", { destinationId, object }),
  thumbnailUsage: () => invoke<number>("thumbnail_usage"),
  captureTools: () => invoke<CaptureToolStatus[]>("capture_tools"),
  clearThumbnails: () => invoke<void>("clear_thumbnails"),
  /** A fresh presigned link to an upload in history. */
  recordTemporaryLink: (id: string, seconds: number) => invoke<string>("record_temporary_link", { id, seconds }),
  /** A presigned link the app reads an upload from itself (previews and
   * players): straight to the bucket, so Aktar Edge counts nothing. */
  recordPreviewLink: (id: string) => invoke<string>("record_preview_link", { id }),
  /** `deleteCopies`: the copies on the destination's mirrors go too (the
   * default). */
  deleteRemote: (ids: string[], deleteCopies = true) => invoke<Record<string, string>>("delete_remote", { ids, deleteCopies }),
  /** Retry Copies: the record's failed copies are tried again. */
  retryMirrorCopies: (id: string) => invoke<void>("retry_mirror_copies", { id }),
  removeFromHistory: (ids: string[]) => invoke<void>("remove_from_history", { ids }),
  trashList: () => invoke<TrashGroup[]>("trash_list"),
  trashRestoreTarget: (destinationId: string, trashKey: string) =>
    invoke<RestoreTarget>("trash_restore_target", { destinationId, trashKey }),
  trashRestore: (destinationId: string, trashKey: string, key: string) =>
    invoke<void>("trash_restore", { destinationId, trashKey, key }),
  trashDelete: (destinationId: string, keys: string[]) => invoke<void>("trash_delete", { destinationId, keys }),

  listObjects: (destinationId: string, prefix: string, continuationToken: string | null, recursive: boolean) =>
    invoke<BucketListing>("list_objects", { destinationId, prefix, continuationToken, recursive }),
  bucketDelete: (destinationId: string, key: string) => invoke<void>("bucket_delete", { destinationId, key }),
  /** `keptOriginal`: a short link couldn't follow, so the original stays. */
  bucketMove: (destinationId: string, from: string, to: string) =>
    invoke<{ key: string; keptOriginal: boolean }>("bucket_move", { destinationId, from, to }),
  bucketCreateFolder: (destinationId: string, prefix: string, name: string) =>
    invoke<string>("bucket_create_folder", { destinationId, prefix, name }),
  bucketPresign: (destinationId: string, key: string, seconds: number) =>
    invoke<string>("bucket_presign", { destinationId, key, seconds }),
  bucketUpload: (destinationId: string, paths: string[], prefix: string) =>
    invoke<number>("bucket_upload", { destinationId, paths, prefix }),
  fetchRemote: (url: string) => invoke<ArrayBuffer>("fetch_remote", { url }),
  /** A WebDAV or SFTP file's bytes read through the destination itself,
   * for a preview whose public link doesn't load (25 MB at most). */
  fetchObjectPreview: (destinationId: string, key: string) => invoke<ArrayBuffer>("fetch_object_preview", { destinationId, key }),
  /** "Choose Key File…": the private key's text, or null when cancelled. */
  readPrivateKeyFile: () => invoke<string | null>("read_private_key_file"),
  /** pCloud: whether this build has Aktar's pCloud app registered. */
  pcloudConfigured: () => invoke<boolean>("pcloud_configured"),
  /** pCloud: opens the sign-in in the browser; the result comes back as
   * `events.pcloudSignedIn`. */
  pcloudSignIn: () => invoke<void>("pcloud_sign_in"),
  /** The link of a file in the bucket browser where links aren't made from
   * the key (a Nextcloud share, a pCloud link): a request. */
  bucketLink: (destinationId: string, key: string) => invoke<string>("bucket_link", { destinationId, key }),
  /** Why a folder can't be a Folder destination (inside or holding a
   * watched folder, say), or null. */
  localFolderProblem: (path: string, destinationId: string | null) =>
    invoke<string | null>("local_folder_problem", { path, destinationId }),
  /** "Choose Folder…" for a Folder destination: its path, or null. */
  chooseLocalFolder: () => invoke<string | null>("choose_local_folder"),

  qrCode: (text: string) => invoke<QrMatrix>("qr_code", { text }),
  copyQrImage: (text: string) => invoke<void>("copy_qr_image", { text }),
  /** Asks where to save in a save dialog of the app's own; false when
   * it was cancelled. */
  saveQrImage: (text: string, fileName: string) => invoke<boolean>("save_qr_image", { text, fileName }),

  getSettings: () => invoke<Settings>("get_settings"),
  updateSettings: (patch: SettingsPatch) => invoke<Settings>("update_settings", { patch }),
  setShortcut: (accelerator: string | null) => invoke<void>("set_shortcut", { accelerator }),
  setRenameShortcut: (accelerator: string | null) => invoke<void>("set_rename_shortcut", { accelerator }),
  setActionShortcut: (action: AppShortcut, accelerator: string | null) =>
    invoke<void>("set_action_shortcut", { action, accelerator }),
  /** While recording a new shortcut, so pressing the current one records it
   * instead of uploading the clipboard. */
  setShortcutPaused: (paused: boolean) => invoke<void>("set_shortcut_paused", { paused }),
  setLanguage: (code: string | null) => invoke<string>("set_language", { code }),
  getLaunchAtLogin: () => invoke<boolean>("get_launch_at_login"),
  setLaunchAtLogin: (enabled: boolean) => invoke<boolean>("set_launch_at_login", { enabled }),

  localApiState: () => invoke<LocalApiState>("local_api_state"),
  setLocalApiEnabled: (enabled: boolean) => invoke<void>("set_local_api_enabled", { enabled }),
  setLocalApiPort: (port: number) => invoke<void>("set_local_api_port", { port }),
  regenerateApiToken: () => invoke<void>("regenerate_api_token"),
  /** Makes a named token; returns its secret, shown once. */
  createApiToken: (name: string, access: ApiTokenAccess) => invoke<string>("create_api_token", { name, access }),
  revokeApiToken: (id: string) => invoke<void>("revoke_api_token", { id }),
  /** The newest 200 entries, newest first. */
  apiAccessLog: () => invoke<AccessLogEntry[]>("api_access_log"),
  clearApiAccessLog: () => invoke<void>("clear_api_access_log"),
  setKeepApiAccessLog: (keep: boolean) => invoke<void>("set_keep_api_access_log", { keep }),
  /** False when the save dialog was cancelled. */
  exportApiAccessLog: () => invoke<boolean>("export_api_access_log"),

  copyText: (text: string) => invoke<void>("copy_text", { text }),
  /** Copies a transfer link or the API token, kept out of clipboard history. */
  copySecret: (text: string) => invoke<void>("copy_secret", { text }),
  /** Empties the clipboard if it still holds `text`. */
  clearClipboardIf: (text: string) => invoke<void>("clear_clipboard_if", { text }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  openWindow: (name: AppWindowName) => invoke<void>("open_window", { name }),
  closeWindow: (name: AppWindowName) => invoke<void>("close_window", { name }),
  showPanel: () => invoke<void>("show_panel"),
  /** Closes Welcome, then shows the panel once focus has settled. */
  finishOnboarding: () => invoke<void>("finish_onboarding"),
  hidePanel: () => invoke<void>("hide_panel"),
  setPanelShowingDialog: (showing: boolean) => invoke<void>("set_panel_showing_dialog", { showing }),
  setPanelHeight: (height: number) => invoke<void>("set_panel_height", { height }),
  quitApp: () => invoke<void>("quit_app"),

  watchedFolders: () => invoke<WatchOverview>("watched_folders"),
  /** Refused folders reject with the reason. */
  checkWatchFolder: (path: string) => invoke<FolderCheck>("check_watch_folder", { path }),
  addWatchedFolder: (path: string, uploadExisting: boolean) =>
    invoke<WatchedFolder>("add_watched_folder", { path, uploadExisting }),
  addScreenshotsFolder: () => invoke<WatchedFolder>("add_screenshots_folder"),
  saveWatchedFolder: (folder: WatchedFolder) => invoke<void>("save_watched_folder", { folder }),
  removeWatchedFolder: (id: string) => invoke<void>("remove_watched_folder", { id }),
  resetWatchedFolder: (id: string) => invoke<void>("reset_watched_folder", { id }),
  setWatchedFolderEnabled: (id: string, enabled: boolean) => invoke<void>("set_watched_folder_enabled", { id, enabled }),
  /** "Upload" (true) or "Skip" on a large batch. */
  confirmWatchedBatch: (id: string, upload: boolean) => invoke<void>("confirm_watched_batch", { id, upload }),
  /** "Delete from Bucket" (true) or "Keep Uploaded Files" on a large deletion. */
  confirmWatchedDeletions: (id: string, deleteRemote: boolean) => invoke<void>("confirm_watched_deletions", { id, delete: deleteRemote }),
  uploadWatchedPending: (id: string) => invoke<void>("upload_watched_pending", { id }),
  retryWatchedFailed: (id: string) => invoke<void>("retry_watched_failed", { id }),
  /** For `minutes`, until midnight with `untilTomorrow`, or until resumed. */
  pauseWatching: (minutes: number | null, untilTomorrow = false) => invoke<void>("pause_watching", { minutes, untilTomorrow }),
  resumeWatching: () => invoke<void>("resume_watching"),
  setWatchPauseConditions: (onBattery: boolean | null, onMetered: boolean | null) =>
    invoke<void>("set_watch_pause_conditions", { onBattery, onMetered }),
  testWatchHook: (folder: WatchedFolder, hook: WatchHook) => invoke<void>("test_watch_hook", { folder, hook }),
  /** "Add Script…": Rust opens the file dialog and makes the hook; null
   * when it was cancelled. */
  pickWatchScript: () => invoke<WatchHook | null>("pick_watch_script"),
  /** Rejects with the reason a webhook address can't be used. */
  checkWebhookUrl: (url: string) => invoke<void>("check_webhook_url", { url }),
  showFolder: (path: string) => invoke<void>("show_folder", { path }),
  takeSettingsRequest: () => invoke<SettingsRequest>("take_settings_request"),
  /** The upload a widget's thumbnail asked the Library to show, once. */
  takeLibraryReveal: () => invoke<string | null>("take_library_reveal"),

  updateStatus: () => invoke<UpdateStatus>("update_status"),
  checkForUpdates: () => invoke<void>("check_for_updates"),
  installUpdate: () => invoke<void>("install_update"),
};

/** Errors from commands arrive as plain strings (the Library's as
 * `{ message }`). */
export function errorMessage(error: unknown): string {
  if (typeof error === "string") return error;
  if (error instanceof Error) return error.message;
  if (error && typeof error === "object" && "message" in error) return String((error as { message: unknown }).message);
  return String(error);
}
