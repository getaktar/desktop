import { expiryDurations, kindOfPreset, type DestinationConfig, type OutputMode, type ProviderPreset, type UploadRecord } from "./api";
import type { Translate } from "./i18n";
import { destinationS3Provider } from "./s3Providers";
import { findUploadProvider } from "./uploadProviders";

/** Splits like NSString.pathExtension: ".env" has no extension. */
export function splitExtension(filename: string): [string, string] {
  const index = filename.lastIndexOf(".");
  if (index > 0 && index < filename.length - 1) return [filename.slice(0, index), filename.slice(index + 1)];
  return [filename, ""];
}

export function extensionOf(filename: string) {
  return splitExtension(filename)[1].toLowerCase();
}

const imageExtensions = new Set([
  "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "ico", "svg", "heic", "heif", "avif", "jfif",
]);
const archiveExtensions = new Set(["zip", "rar", "7z", "tar", "gz", "tgz", "bz2", "xz", "zst", "cab", "iso"]);
const videoExtensions = new Set(["mp4", "mov", "m4v", "avi", "mkv", "webm", "wmv", "flv", "mpg", "mpeg"]);
const audioExtensions = new Set(["mp3", "wav", "m4a", "aac", "flac", "ogg", "opus", "wma", "aiff"]);
/** Shown as text previews, same list as the Mac app plus a few Windows staples. */
const textExtensions = new Set([
  "txt", "json", "yml", "yaml", "swift", "js", "ts", "py", "log", "csv", "xml", "html", "css",
  "ini", "cfg", "conf", "toml", "ps1", "bat", "cmd", "sh", "rs", "c", "h", "cpp", "cs", "java", "go", "sql", "tsx", "jsx",
]);

/** Given the MIME type recorded at upload time, decides exactly like the
 * Rust side does for the post-upload clipboard and the local API; the
 * extension list is only for bucket objects, which have no recorded type. */
export function isImage(filename: string, mimeType?: string) {
  if (mimeType) return mimeType.startsWith("image/");
  return imageExtensions.has(extensionOf(filename));
}

export type FileKind = "image" | "pdf" | "archive" | "video" | "audio" | "text" | "other";

export function fileKind(filename: string): FileKind {
  const ext = extensionOf(filename);
  if (imageExtensions.has(ext)) return "image";
  if (ext === "pdf") return "pdf";
  if (archiveExtensions.has(ext)) return "archive";
  if (videoExtensions.has(ext)) return "video";
  if (audioExtensions.has(ext)) return "audio";
  if (textExtensions.has(ext) || ext === "md" || ext === "markdown") return "text";
  return "other";
}

export type PreviewKind =
  | { kind: "image" }
  | { kind: "pdf" }
  | { kind: "text"; markdown: boolean }
  /** Played in place (WebView2 plays these; MKV, AVI and the like it can't). */
  | { kind: "media"; video: boolean }
  | { kind: "unsupported" };

const playableVideo = new Set(["mp4", "m4v", "mov", "webm"]);
const playableAudio = new Set(["mp3", "m4a", "aac", "wav", "ogg", "opus", "flac"]);

export function previewKind(filename: string, mimeType?: string): PreviewKind {
  const ext = extensionOf(filename);
  if (ext === "md" || ext === "markdown") return { kind: "text", markdown: true };
  if (textExtensions.has(ext) || mimeType?.startsWith("text/")) return { kind: "text", markdown: false };
  // Browsers can't show HEIC or TIFF, so those fall back to the file icon.
  if (imageExtensions.has(ext) && !["heic", "heif", "tif", "tiff"].includes(ext)) return { kind: "image" };
  if (ext === "pdf" || mimeType === "application/pdf") return { kind: "pdf" };
  if (playableVideo.has(ext)) return { kind: "media", video: true };
  if (playableAudio.has(ext)) return { kind: "media", video: false };
  return { kind: "unsupported" };
}

/** `longURL` is the upload's own link. With a `shortURL`, that's what URL,
 * Markdown, HTML and a custom template's {url} use; a custom template also
 * has {shortUrl} (the short link, or the long one without it) and
 * {longUrl}. */
export function formatOutput(
  longURL: string,
  mode: OutputMode,
  filename: string,
  customTemplate = "![{filename}]({url})",
  mimeType?: string,
  shortURL?: string | null,
  /** A custom template's {file}: the file's own link when `longURL` is its
   * share page's. */
  fileURL?: string,
) {
  const url = shortURL || longURL;
  switch (mode) {
    case "url":
      return url;
    case "markdown":
      return isImage(filename, mimeType) ? `![](${url})` : `[${filename}](${url})`;
    case "html":
      return isImage(filename, mimeType) ? `<img src="${url}" alt="">` : `<a href="${url}">${filename}</a>`;
    case "custom": {
      const [name, ext] = splitExtension(filename);
      return customTemplate
        .split("{file}").join(fileURL ?? longURL)
        .split("{url}").join(url)
        .split("{shortUrl}").join(url)
        .split("{longUrl}").join(longURL)
        .split("{filename}").join(filename)
        .split("{name}").join(name)
        .split("{ext}").join(ext);
    }
  }
}

/** `formatBytes`' formatters, made once each like `dateFormats`. */
const byteFormats = new Map<string, Intl.NumberFormat>();

/** Binary units labeled KB, MB..., the way File Explorer shows sizes, so a
 * file reads the same here as in its Properties. */
export function formatBytes(bytes: number, locale: string) {
  const units = ["byte", "kilobyte", "megabyte", "gigabyte", "terabyte"] as const;
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = unit === 0 || value >= 100 ? 0 : 1;
  const key = `${locale} ${unit} ${digits}`;
  let format = byteFormats.get(key);
  if (!format) {
    format = new Intl.NumberFormat(locale, {
      style: "unit",
      unit: units[unit],
      unitDisplay: unit === 0 ? "long" : "short",
      maximumFractionDigits: digits,
    });
    byteFormats.set(key, format);
  }
  return format.format(value);
}

const dateFormats = new Map<string, Intl.DateTimeFormat>();

/** Intl's formatter for these options, made once: making one takes far
 * longer than using it, and the Library formats dates for every row. */
function dateFormat(locale: string, options: Intl.DateTimeFormatOptions) {
  const key = `${locale} ${JSON.stringify(options)}`;
  let format = dateFormats.get(key);
  if (!format) dateFormats.set(key, (format = new Intl.DateTimeFormat(locale, options)));
  return format;
}

export function formatDateTime(millis: number, locale: string, style: "medium" | "full" = "medium") {
  return dateFormat(locale, {
    dateStyle: style,
    timeStyle: style === "full" ? "medium" : "short",
  }).format(new Date(millis));
}

export function formatTime(millis: number, locale: string) {
  return dateFormat(locale, { timeStyle: "short" }).format(new Date(millis));
}

function startOfDay(date: Date) {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

export type DayBucket = { key: string; title: string };

/** "Today", "Yesterday", or the date, for grouping history. */
export function dayBucket(millis: number, locale: string, t: Translate): DayBucket {
  const now = new Date();
  const day = startOfDay(new Date(millis));
  const today = startOfDay(now);
  // Not today - 24 h: days around a DST change are 23 or 25 hours long.
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).getTime();
  if (day === today) return { key: "today", title: t("Today") };
  if (day === yesterday) return { key: "yesterday", title: t("Yesterday") };
  const date = new Date(day);
  const sameYear = date.getFullYear() === now.getFullYear();
  return {
    key: String(day),
    title: dateFormat(locale, sameYear ? { month: "long", day: "numeric" } : { dateStyle: "long" }).format(date),
  };
}

export function shortDay(millis: number, locale: string, t: Translate) {
  const bucket = dayBucket(millis, locale, t);
  if (bucket.key === "today" || bucket.key === "yesterday") return bucket.title;
  return dateFormat(locale, { month: "short", day: "numeric" }).format(new Date(millis));
}

/** "Public" or "15 minutes", for the "Link" choices. */
export function temporaryLinkLabel(seconds: number | null | undefined, t: Translate) {
  switch (seconds) {
    case 300:
      return t("5 minutes");
    case 900:
      return t("15 minutes");
    case 3600:
      return t("1 hour");
    case 86_400:
      return t("24 hours");
    case 604_800:
      return t("7 days");
    default:
      return t("Public");
  }
}

/** "30 days" or "1 year": Aktar Edge's long links (docs/aktar-edge.md, E3). */
export function edgeLinkLabel(days: number, t: Translate) {
  return days === 365 ? t("1 year") : t("30 days");
}

/** "Valid for 15 Minutes", for "Copy Temporary Link" menus. */
export function temporaryLinkTitle(seconds: number, t: Translate) {
  switch (seconds) {
    case 300:
      return t("Valid for 5 Minutes");
    case 900:
      return t("Valid for 15 Minutes");
    case 3600:
      return t("Valid for 1 Hour");
    case 86_400:
      return t("Valid for 1 Day");
    default:
      return t("Valid for 7 Days");
  }
}

/** "7 days", for the "Delete after" choices. */
export function durationLabel(days: number, t: Translate) {
  return days === 1 ? t("1 day") : t("{0} days", days);
}

/** What a lifecycle rules check that didn't end up "active" says about the
 * bucket. Denied has its own message: the upload one ("can't upload
 * files") would be wrong, since the key usually uploads fine. */
export function rulesStatusMessage(kind: "denied" | "unsupported", t: Translate) {
  return kind === "denied"
    ? t("This key can't change the bucket's lifecycle rules.")
    : t("This provider doesn't support lifecycle rules.");
}

/** Why "Delete after" is off for a destination and how to turn it on, when
 * the key can't add the lifecycle rules itself. */
export function expiryRulesExplanation(t: Translate) {
  // Aktar recognizes the rules by their IDs, so ones added by hand under
  // other names would leave "Delete after" off.
  return [
    t(
      "“Delete after” offers only the durations whose lifecycle rule the bucket has. This key can't add them: use a key with admin access to the bucket, or add the rules in your provider's dashboard and check again. Each rule deletes everything under tmp/{N}d/ after N days, for N = {0}.",
      expiryDurations.join(", "),
    ),
    t("Name each rule aktar-expire-{N}d (aktar-expire-1d, aktar-expire-3d and so on), or Aktar won't recognize it."),
  ].join(" ");
}

/** "3, 60 and 90 days" in the app's language. */
export function durationsLabel(days: readonly number[], language: string, t: Translate) {
  if (days.length === 1) return durationLabel(days[0], t);
  const list = new Intl.ListFormat(language, { type: "conjunction" }).format(days.map(String));
  return t("{0} days", list);
}

/** The badge on an expiring upload: "Deletes in 5 days", rounded to the
 * nearest day so a fresh 7-day upload says 7, and "today" for its last
 * half day, however the calendar falls. */
export function expiryLabel(expiresAt: number, now: number, t: Translate) {
  const remaining = expiresAt - now;
  if (remaining <= 0) return t("Expired");
  const days = Math.round(remaining / 86_400_000);
  if (days === 0) return t("Deletes today");
  if (days === 1) return t("Deletes in 1 day");
  return t("Deletes in {0} days", days);
}

/** Where a destination's files are, wherever a bucket's name is shown: its
 * bucket, for WebDAV the server's host and folder
 * ("cloud.example.com/remote.php/dav/files/me/aktar"), for SFTP the server
 * and folder ("files.example.com:/var/www/files"). */
export function storageLocation(destination: Pick<DestinationConfig, "preset" | "bucket" | "endpoint">): string {
  const kind = kindOfPreset(destination.preset);
  if (kind === "s3") return destination.bucket;
  if (kind === "http") return httpHost(destination.endpoint);
  // owner/repo, the folder on this computer, pCloud's folder.
  if (kind === "github") return destination.bucket;
  if (kind === "local") return destination.endpoint.trim();
  if (kind === "pcloud") return `pCloud:${destination.bucket.trim() || "/"}`;
  if (kind === "immich") return httpHost(destination.endpoint);
  if (kind === "sftp" || kind === "scp" || kind === "ftp") {
    const server = sftpServerName(destination.endpoint);
    const folder = destination.bucket.trim();
    return folder ? `${server}:${folder}` : server;
  }
  const raw = destination.endpoint.trim();
  try {
    const url = new URL(raw.includes("://") ? raw : `https://${raw}`);
    return `${url.host}${decodeURIComponent(url.pathname)}`.replace(/\/+$/, "");
  } catch {
    return raw;
  }
}

/** A custom uploader's host, where its files go: the Request URL's host
 * (template tokens left as they are). */
function httpHost(endpoint: string): string {
  const raw = endpoint.trim();
  const match = raw.match(/^[a-z][a-z0-9+.-]*:\/\/([^/?#]*)/i);
  return (match ? match[1] : raw).replace(/^[^@]*@/, "").toLowerCase();
}

/** An SFTP server as typed (`host`, `host:port`, `[v6]:port`), without an
 * `sftp://` in front. */
function sftpServerName(endpoint: string): string {
  return endpoint.trim().replace(/^(sftp|ssh):\/\//i, "").split("/")[0];
}

/** The host of an SFTP server, without the port. */
function sftpHost(endpoint: string): string {
  const server = sftpServerName(endpoint);
  if (server.startsWith("[")) return server.slice(1, server.indexOf("]") > 0 ? server.indexOf("]") : undefined);
  return (server.match(/:/g) ?? []).length === 1 ? server.split(":")[0] : server;
}

/** The name of where uploads go, for the root of a bucket browser: the
 * bucket for S3, the last folder of the Server URL (or its host) for
 * WebDAV, the last folder of the Folder (or the host) for SFTP. Same as
 * the Mac's `storageRootName`. */
export function storageRootName(destination: Pick<DestinationConfig, "preset" | "bucket" | "endpoint">): string {
  const kind = kindOfPreset(destination.preset);
  if (kind === "s3") return destination.bucket;
  if (kind === "http" || kind === "immich") return httpHost(destination.endpoint);
  if (kind === "github") return destination.bucket.split("/").pop() || destination.bucket;
  if (kind === "local") return destination.endpoint.split(/[\\/]/).filter(Boolean).pop() ?? destination.endpoint;
  if (kind === "pcloud") return destination.bucket.split("/").filter(Boolean).pop() ?? "pCloud";
  if (kind === "sftp" || kind === "scp" || kind === "ftp") {
    const last = destination.bucket.split("/").filter((segment) => segment && segment !== "." && segment !== "~").pop();
    return last ?? sftpHost(destination.endpoint);
  }
  const raw = destination.endpoint.trim();
  try {
    const url = new URL(raw.includes("://") ? raw : `https://${raw}`);
    const last = url.pathname.split("/").filter(Boolean).pop();
    return last ? decodeURIComponent(last) : url.host;
  } catch {
    return raw;
  }
}

/** The provider as lists show it: the picked S3-compatible service, else
 * the preset's name. */
export function destinationProviderName(destination: DestinationConfig, t: Translate) {
  const service = destination.preset === "customHTTP" ? findUploadProvider(destination.uploadProvider) : undefined;
  return service?.name ?? destinationS3Provider(destination)?.name ?? providerName(destination.preset, t);
}

export function providerName(preset: ProviderPreset, t: Translate) {
  switch (preset) {
    case "cloudflareR2":
      return "Cloudflare R2";
    case "amazonS3":
      return "Amazon S3";
    case "minIO":
      return "MinIO";
    case "backblazeB2":
      return "Backblaze B2";
    case "digitalOceanSpaces":
      return "DigitalOcean Spaces";
    case "customS3":
      return t("Other S3-Compatible");
    case "webdav":
      return "WebDAV";
    case "sftp":
      return "SFTP";
    case "customHTTP":
      return t("Custom Uploader");
    case "ftp":
      return "FTP";
    case "ftps":
      return "FTPS";
    case "scp":
      return "SCP";
    case "nextcloud":
      return "Nextcloud";
    case "github":
      return t("GitHub Repository");
    case "immich":
      return "Immich";
    case "pcloud":
      return "pCloud";
    case "localFolder":
      return t("Folder");
  }
}

// Object paths.

/** The path template of a new destination. Saved ones keep theirs. */
export const defaultObjectPathTemplate = "{year}/{month}/{short}.{ext}";
/** The shortest links: just the code, on the bucket's own domain. */
export const cleanURLTemplate = "{short}.{ext}";

export function usesShortCode(template: string) {
  return template.includes("{short}");
}

/** The lowercase host of an http(s) address (a bare domain counts, as
 * https), or null when it has none. */
function hostOf(raw: string) {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  try {
    const url = new URL(trimmed.includes("://") ? trimmed : `https://${trimmed}`);
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    return url.hostname.toLowerCase() || null;
  } catch {
    return null;
  }
}

/** The host of `baseURL` when it's a domain of the user's own, not one the
 * provider made: the endpoint's host (or a bucket under it), r2.dev, or an
 * S3, Backblaze or DigitalOcean bucket host. Null otherwise. */
export function ownDomainHost(baseURL: string, endpoint: string) {
  const host = hostOf(baseURL);
  if (!host) return null;
  const providerHosts = ["r2.dev", "amazonaws.com", "backblazeb2.com", "digitaloceanspaces.com"];
  const endpointHost = hostOf(endpoint);
  if (endpointHost) providerHosts.push(endpointHost);
  return providerHosts.some((domain) => host === domain || host.endsWith(`.${domain}`)) ? null : host;
}

export function withoutScheme(url: string) {
  return url.replace(/^https?:\/\//, "");
}

// Bucket keys: S3 has no folders, only "/"-separated prefixes.

export function folderDisplayName(folder: string) {
  const trimmed = folder.endsWith("/") ? folder.slice(0, -1) : folder;
  return trimmed.split("/").pop() ?? "";
}

export function parentOfKey(key: string) {
  const index = key.lastIndexOf("/");
  return index < 0 ? "" : key.slice(0, index + 1);
}

export function parentOfFolder(folder: string) {
  return parentOfKey(folder.slice(0, -1));
}

export function nameOfKey(key: string) {
  return key.split("/").pop() ?? key;
}

/** Characters Foundation's `.urlPathAllowed` keeps, minus "+": S3 decodes a
 * "+" in a path as a space, so "a+b.png" would 404. Everything else in a key
 * segment is percent-encoded, same as the Rust side. */
const pathAllowed = /[A-Za-z0-9\-._~!$&'()*,;=:@]/;

export function encodeKeyPath(key: string) {
  return key
    .split("/")
    .map((segment) =>
      Array.from(segment)
        .map((char) =>
          pathAllowed.test(char)
            ? char
            : Array.from(new TextEncoder().encode(char))
                .map((byte) => `%${byte.toString(16).toUpperCase().padStart(2, "0")}`)
                .join(""),
        )
        .join(""),
    )
    .join("/");
}

/** publicURL = publicBaseURL + objectKey; a bare domain is treated as HTTPS. */
export function resolvePublicUrl(baseURL: string, key: string) {
  let base = baseURL.trim();
  if (!base.includes("://")) base = `https://${base}`;
  base = base.replace(/\/+$/, "");
  return `${base}/${encodeKeyPath(key)}`;
}

/** The `#k=...` key of an encrypted upload's page link, if it has one. */
function linkFragment(url: string) {
  const at = url.indexOf("#");
  return at >= 0 ? url.slice(at) : "";
}

/** An upload's main link: its share page (docs/share-pages.md) when it has
 * one, with an encrypted upload's key after its short link, else the file. */
export function recordLink(record: UploadRecord) {
  if (!record.shareUrl) return record.publicUrl;
  return record.shortUrl ? `${record.shortUrl}${linkFragment(record.shareUrl)}` : record.shareUrl;
}

/** "Copy as" for an upload. With a share page: images, videos and audio
 * are embedded from the file, everything else links to the page, a custom
 * template's {file} is the file; an encrypted upload's link is never
 * formatted. */
export function formatRecord(record: UploadRecord, mode: OutputMode, customTemplate?: string) {
  if (!record.shareUrl) return formatOutput(record.publicUrl, mode, record.localFilename, customTemplate, record.mimeType, record.shortUrl);
  if (record.encrypted) return recordLink(record);
  const media = /^(image|video|audio)\//.test(record.mimeType);
  if (media && (mode === "markdown" || mode === "html")) return formatOutput(record.publicUrl, mode, record.localFilename, customTemplate, record.mimeType);
  return formatOutput(record.shareUrl, mode, record.localFilename, customTemplate, record.mimeType, record.shortUrl, record.publicUrl);
}

/** The delete confirmation's message: with the trash on, it says where the
 * files go instead of "This can't be undone" (Mac's DeleteCopy). */
export function deleteMessage(count: number, trash: boolean, t: Translate) {
  if (trash) {
    return count > 1
      ? t("The files go to the trash in your bucket. For 30 days you can restore them from the Library's Trash, with the same links.")
      : t("The file goes to the trash in your bucket. For 30 days you can restore it from the Library's Trash, with the same link.");
  }
  return count > 1
    ? t("The remote files will be removed and their links may stop working. This can’t be undone.")
    : t("The remote file will be removed and its link may stop working. This can’t be undone.");
}
