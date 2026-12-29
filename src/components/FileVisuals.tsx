import { Badge } from "@fluentui/react-components";
import {
  CloudArrowUpRegular,
  CloudRegular,
  DatabaseRegular,
  DocumentPdfRegular,
  DocumentRegular,
  DocumentTextRegular,
  FolderZipRegular,
  GlobeRegular,
  HardDriveRegular,
  ImageRegular,
  MusicNote2Regular,
  ServerRegular,
  StorageRegular,
  TimerRegular,
  VideoRegular,
  BoxRegular,
  WindowConsoleRegular,
  ArrowSwapRegular,
  BranchRegular,
  CloudSyncRegular,
  FolderRegular,
  ImageMultipleRegular,
  LockClosedRegular,
  ServerMultipleRegular,
} from "@fluentui/react-icons";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState, type Ref, type RefObject } from "react";

import { api, events, type BucketObject, type ProviderPreset, type UploadRecord } from "../lib/api";
import { expiryLabel, fileKind, formatDateTime } from "../lib/format";
import { useI18n } from "../lib/i18n";

/** A generic icon for a file, based on its extension, wherever a real
 * thumbnail isn't available. */
export function FileIcon({ filename, size = 20, ref }: { filename: string; size?: number; ref?: Ref<SVGSVGElement> }) {
  const style = { fontSize: size };
  switch (fileKind(filename)) {
    case "image":
      return <ImageRegular ref={ref} style={style} />;
    case "pdf":
      return <DocumentPdfRegular ref={ref} style={style} />;
    case "archive":
      return <FolderZipRegular ref={ref} style={style} />;
    case "video":
      return <VideoRegular ref={ref} style={style} />;
    case "audio":
      return <MusicNote2Regular ref={ref} style={style} />;
    case "text":
      return <DocumentTextRegular ref={ref} style={style} />;
    default:
      return <DocumentRegular ref={ref} style={style} />;
  }
}

export function ProviderIcon({ preset, size = 20 }: { preset: ProviderPreset; size?: number }) {
  const style = { fontSize: size };
  switch (preset) {
    case "cloudflareR2":
      return <CloudRegular style={style} />;
    case "amazonS3":
      return <BoxRegular style={style} />;
    case "minIO":
      return <ServerRegular style={style} />;
    case "backblazeB2":
      return <HardDriveRegular style={style} />;
    case "digitalOceanSpaces":
      return <DatabaseRegular style={style} />;
    case "customS3":
      return <StorageRegular style={style} />;
    case "webdav":
      return <GlobeRegular style={style} />;
    case "sftp":
      return <WindowConsoleRegular style={style} />;
    case "customHTTP":
      return <CloudArrowUpRegular style={style} />;
    case "ftp":
      return <ArrowSwapRegular style={style} />;
    case "ftps":
      return <LockClosedRegular style={style} />;
    case "scp":
      return <WindowConsoleRegular style={style} />;
    case "nextcloud":
      return <CloudSyncRegular style={style} />;
    case "github":
      return <BranchRegular style={style} />;
    case "immich":
      return <ImageMultipleRegular style={style} />;
    case "pcloud":
      return <ServerMultipleRegular style={style} />;
    case "localFolder":
      return <FolderRegular style={style} />;
  }
}

/** Asking for a picture waits until its row has been on screen this long:
 * the ones scrolled past, and the ones in a hidden view, aren't asked for. */
const SEEN_MS = 150;

const waiting = new Map<Element, { timer?: ReturnType<typeof setTimeout>; seen: () => void }>();
let observer: IntersectionObserver | null = null;

/** Calls `seen` once `element` has been on screen for a moment. */
function whenSeen(element: Element, seen: () => void) {
  observer ??= new IntersectionObserver((entries) => {
    for (const entry of entries) {
      const item = waiting.get(entry.target);
      if (!item) continue;
      clearTimeout(item.timer);
      if (entry.isIntersecting) {
        item.timer = setTimeout(() => {
          stop(entry.target);
          item.seen();
        }, SEEN_MS);
      }
    }
  });
  const stop = (target: Element) => {
    clearTimeout(waiting.get(target)?.timer);
    waiting.delete(target);
    observer?.unobserve(target);
  };
  waiting.set(element, { seen });
  observer.observe(element);
  return () => stop(element);
}

/** History entries whose missing thumbnail was asked for in this session:
 * once each, however often their rows show. "none": there won't be one. */
const requested = new Map<string, "asked" | "none">();
const requestListeners = new Set<() => void>();

function requestThumbnail(id: string) {
  if (requested.has(id)) return;
  requested.set(id, "asked");
  const none = () => {
    if (!requested.has(id)) return;
    requested.set(id, "none");
    requestListeners.forEach((listener) => listener());
  };
  api
    .loadRecordThumbnail(id)
    // One that was made comes with the history a moment later.
    .then((made) => (made ? setTimeout(none, 2000) : none()))
    .catch(none);
}

/** The upload's thumbnail on this PC. One it doesn't have is asked for once
 * `element` shows (or right away without one), made from the file in the
 * bucket or fetched from the bucket's thumbnail folder; History refreshes
 * when it arrives. */
export function useThumbnailURL(record: UploadRecord | null, element?: RefObject<Element | null>) {
  const path = record?.thumbnailPath ?? null;
  const id = record?.id;
  useEffect(() => {
    if (!id || path || requested.has(id)) return;
    if (element?.current) return whenSeen(element.current, () => requestThumbnail(id));
    requestThumbnail(id);
  }, [id, path, element]);
  // The same file is written again when the upload is replaced; the
  // version makes the web view load it again.
  return path ? `${convertFileSrc(path)}${record?.replacedAt ? `?v=${record.replacedAt}` : ""}` : null;
}

/** Whether the upload's missing thumbnail was asked for and there's none. */
export function useHasNoThumbnail(id: string) {
  const [none, setNone] = useState(() => requested.get(id) === "none");
  useEffect(() => {
    const update = () => setNone(requested.get(id) === "none");
    update();
    requestListeners.add(update);
    return () => {
      requestListeners.delete(update);
    };
  }, [id]);
  return none;
}

/** Square, aspect-fit thumbnail on a faint checkerboard so transparent PNGs
 * stay legible; a file-kind icon for everything else. */
export function Thumbnail({ record, size }: { record: UploadRecord; size: number }) {
  const tile = useRef<HTMLDivElement>(null);
  const url = useThumbnailURL(record, tile);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [url]);
  const radius = Math.round(size * 0.18);
  if (url && !failed) {
    return (
      <div className="thumb checkerboard" style={{ width: size, height: size, borderRadius: radius }}>
        <img src={url} alt="" draggable={false} onError={() => setFailed(true)} />
      </div>
    );
  }
  return (
    <div ref={tile} className="thumb thumb-icon" style={{ width: size, height: size, borderRadius: radius }}>
      <FileIcon filename={record.localFilename} size={Math.round(size * 0.45)} />
    </div>
  );
}

/** "Deletes in 5 days" on an expiring upload, with the exact time on hover. */
export function ExpiryBadge({ expiresAt }: { expiresAt: number | null }) {
  const { t, locale } = useI18n();
  if (expiresAt === null) return null;
  const expired = expiresAt <= Date.now();
  return (
    <Badge
      className="expiry-badge"
      appearance="tint"
      color={expired ? "danger" : "warning"}
      size="small"
      icon={<TimerRegular />}
      title={formatDateTime(expiresAt, locale, "full")}
    >
      {expiryLabel(expiresAt, Date.now(), t)}
    </Badge>
  );
}

/** A bucket file's thumbnail (see `api.bucketThumbnail`), or its file icon
 * while there's none, and for good when the destination's thumbnails are
 * off. */
export function ObjectThumbnail({ destinationId, object, size }: { destinationId: string; object: BucketObject; size: number }) {
  const icon = useRef<SVGSVGElement>(null);
  const url = useObjectThumbnail(destinationId, object, icon);
  const radius = Math.round(size * 0.18);
  if (url) {
    return (
      <div className="thumb checkerboard" style={{ width: size, height: size, borderRadius: radius }}>
        <img src={url} alt="" draggable={false} />
      </div>
    );
  }
  return <FileIcon ref={icon} filename={object.key} size={Math.round(size * 0.78)} />;
}

/** Thumbnails already loaded, by destination, key, size and date, so rows
 * scrolled back into view don't ask again. */
const objectThumbnails = new Map<string, string | null>();

/** Asked for once `element` shows, or right away without one. */
export function useObjectThumbnail(destinationId: string, object: BucketObject | null, element?: RefObject<Element | null>) {
  const cacheKey = object ? [destinationId, object.key, object.size, object.lastModified ?? 0].join("\n") : "";
  const [url, setUrl] = useState<string | null>(() => objectThumbnails.get(cacheKey) ?? null);
  useEffect(() => {
    if (!object) return;
    if (objectThumbnails.has(cacheKey)) {
      setUrl(objectThumbnails.get(cacheKey) ?? null);
      return;
    }
    let cancelled = false;
    setUrl(null);
    const ask = () =>
      void api
        .bucketThumbnail(destinationId, object)
        .then((loaded) => {
          // None may be offline for now: asked again when the row shows again.
          if (loaded) objectThumbnails.set(cacheKey, loaded);
          if (!cancelled) setUrl(loaded);
        })
        .catch(() => {});
    const stop = element?.current ? whenSeen(element.current, ask) : ask();
    return () => {
      cancelled = true;
      stop?.();
    };
    // The object is identified by `cacheKey`.
  }, [cacheKey]);
  return url;
}

// After Settings > General > Clear (in another window), or a change to a
// destination's thumbnails, what's loaded here no longer applies.
for (const event of [events.thumbnailsCleared, events.destinationsChanged]) {
  listen(event, () => {
    objectThumbnails.clear();
    requested.clear();
    requestListeners.forEach((listener) => listener());
  }).catch(() => {});
}
