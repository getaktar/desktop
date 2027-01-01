import { Button, Spinner, Text } from "@fluentui/react-components";
import { ImageOffRegular, OpenRegular, PlayCircleFilled } from "@fluentui/react-icons";
import { memo, useEffect, useMemo, useRef, useState, type RefObject } from "react";

import { api, type UploadRecord } from "../lib/api";
import { previewKind } from "../lib/format";
import { useGrowingCount } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { mediaLink, useReadsSigned, useReadURL } from "../lib/previewLinks";
import { FileIcon } from "./FileVisuals";
import { Markdown } from "./Markdown";

interface PreviewProps {
  /** Where to load the file from: the public URL, or a presigned one. */
  url: string | null;
  filename: string;
  mimeType?: string;
  /** Opened by "Open in Browser" (the public link, even when `url` is
   * presigned). Null when the link mustn't be offered (a used-up limited
   * link): no Open in Browser then. */
  browserURL: string | null;
  /** A local thumbnail to show, dimmed, while the full image loads, and in
   * place of a preview for other files (a video's frame, a document's
   * first page). */
  placeholder?: string | null;
  /** The link a video or audio file plays from, asked for on Play: a
   * presigned one where possible, so private buckets work too. Without it,
   * `url`. */
  mediaURL?: () => Promise<string | null>;
  /** The file's size in bytes, when known: past 25 MB, nothing is downloaded. */
  size?: number;
  onZoom?: () => void;
  /** Reads the file through the destination's own storage, for a WebDAV
   * or SFTP folder whose public link doesn't load (no web server, or one
   * that wants a password): tried once the link fails, or straight away
   * without a link (docs/storage-backends.md, Phase 4). */
  throughStorage?: () => Promise<ArrayBuffer>;
}

/** A type for a file read through storage, so the web view shows it. */
function blobType(filename: string, mimeType?: string): string {
  if (mimeType) return mimeType;
  const extension = filename.split(".").pop()?.toLowerCase() ?? "";
  const types: Record<string, string> = {
    png: "image/png",
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    gif: "image/gif",
    webp: "image/webp",
    avif: "image/avif",
    bmp: "image/bmp",
    ico: "image/x-icon",
    svg: "image/svg+xml",
    mp4: "video/mp4",
    m4v: "video/mp4",
    webm: "video/webm",
    mov: "video/quicktime",
    mp3: "audio/mpeg",
    m4a: "audio/mp4",
    wav: "audio/wav",
    ogg: "audio/ogg",
    flac: "audio/flac",
    pdf: "application/pdf",
  };
  return types[extension] ?? "application/octet-stream";
}

/** An object URL of the file read through storage, made once `wanted`,
 * and given back when it's no longer shown. Null until then, or when it
 * can't be read ("failed"). */
function useStorageURL(throughStorage: (() => Promise<ArrayBuffer>) | undefined, wanted: boolean, type: string, resetKey: string | null) {
  const [state, setState] = useState<{ url: string | null; failed: boolean }>({ url: null, failed: false });
  const storage = useRef(throughStorage);
  storage.current = throughStorage;
  const available = throughStorage !== undefined;
  useEffect(() => setState({ url: null, failed: false }), [resetKey]);
  useEffect(() => {
    const read = storage.current;
    if (!wanted || !read || state.url || state.failed) return;
    let cancelled = false;
    let made: string | null = null;
    read()
      .then((data) => {
        if (cancelled) return;
        made = URL.createObjectURL(new Blob([data], { type }));
        setState({ url: made, failed: false });
      })
      .catch(() => !cancelled && setState({ url: null, failed: true }));
    return () => {
      cancelled = true;
    };
  }, [wanted, available, state.url, state.failed, type]);
  useEffect(() => {
    const url = state.url;
    return () => {
      if (url) URL.revokeObjectURL(url);
    };
  }, [state.url]);
  return { url: state.url, failed: state.failed || (wanted && !throughStorage) };
}

/** An image from its link, or read through storage when the link doesn't
 * load (see `throughStorage`). For the zoomed view. */
export function FallbackImage({ url, filename, mimeType, throughStorage }: { url: string | null; filename: string; mimeType?: string; throughStorage?: () => Promise<ArrayBuffer> }) {
  const [linkFailed, setLinkFailed] = useState(false);
  useEffect(() => setLinkFailed(false), [url]);
  const stored = useStorageURL(throughStorage, linkFailed || !url, blobType(filename, mimeType), url);
  const src = linkFailed || !url ? stored.url : url;
  return src ? <img src={src} alt="" draggable={false} onError={() => setLinkFailed(true)} /> : null;
}

type Loaded = { state: "loading" } | { state: "failed" } | { state: "ready"; data: ArrayBuffer };

/** The biggest file downloaded for a preview; Rust stops there too. */
const MAX_PREVIEW_BYTES = 25 * 1024 * 1024;

/** How long a preview waits before it downloads its file when another one
 * was showing right before: held arrow keys go past files without
 * downloading each of them. */
const NEXT_PREVIEW_DELAY_MS = 180;
/** The next preview shows this soon after the one before it went away. */
const NEXT_PREVIEW_GAP_MS = 150;
let lastPreviewEnd = -Infinity;

/** When the shown file may be downloaded (`performance.now()` time): right
 * away, unless it took the place of another preview. */
function useDownloadTime(filename: string) {
  const time = useRef(0);
  useEffect(() => {
    const now = performance.now();
    time.current = now - lastPreviewEnd < NEXT_PREVIEW_GAP_MS ? now + NEXT_PREVIEW_DELAY_MS : now;
    return () => {
      lastPreviewEnd = performance.now();
    };
  }, [filename]);
  return time;
}

/** Downloads a file for an inline preview (PDF, text, Markdown). The
 * uploaded file isn't kept locally, so this fetches it each time; from its
 * link, else through storage when there's a way (`throughStorage`). */
function useRemoteFile(url: string | null, enabled: boolean, throughStorage: (() => Promise<ArrayBuffer>) | undefined, notBefore: RefObject<number>): Loaded {
  const [loaded, setLoaded] = useState<Loaded>({ state: "loading" });
  // The latest one, without fetching again when a caller makes a new one.
  const storage = useRef(throughStorage);
  storage.current = throughStorage;
  useEffect(() => {
    if (!enabled) return;
    let cancelled = false;
    setLoaded({ state: "loading" });
    const after = (load: () => unknown) => {
      const wait = notBefore.current - performance.now();
      const timer = wait > 0 ? window.setTimeout(load, wait) : undefined;
      if (timer === undefined) load();
      return () => {
        cancelled = true;
        window.clearTimeout(timer);
      };
    };
    const throughStorage = storage.current;
    const fromStorage = () =>
      throughStorage
        ? throughStorage()
            .then((data) => !cancelled && setLoaded({ state: "ready", data }))
            .catch(() => !cancelled && setLoaded({ state: "failed" }))
        : setLoaded({ state: "failed" });
    if (!url) {
      return throughStorage ? after(fromStorage) : undefined;
    }
    const fetchLink = () =>
      api
        .fetchRemote(url)
        .then((data) => !cancelled && setLoaded({ state: "ready", data }))
        .catch(() => !cancelled && void fromStorage());
    return after(fetchLink);
  }, [url, enabled]);
  return loaded;
}

function Unavailable({ browserURL }: { browserURL: string | null }) {
  const { t } = useI18n();
  return (
    <div className="preview-message">
      <ImageOffRegular fontSize={28} />
      <Text size={200}>{t("Preview unavailable")}</Text>
      {browserURL && (
        <Button size="small" appearance="transparent" icon={<OpenRegular />} onClick={() => api.openUrl(browserURL)}>
          {t("Open in Browser")}
        </Button>
      )}
    </div>
  );
}

/** A video or audio file, played from its link without being downloaded
 * first. Nothing loads until Play is clicked; until then its thumbnail
 * stands in. */
function MediaPlayer(props: {
  video: boolean;
  filename: string;
  poster?: string | null;
  load: () => Promise<string | null>;
  browserURL: string | null;
  /** Read through storage when the link doesn't play (up to 25 MB). */
  throughStorage?: () => Promise<ArrayBuffer>;
  type: string;
}) {
  const { t } = useI18n();
  const [src, setSrc] = useState<string | null>(null);
  const [state, setState] = useState<"idle" | "loading" | "failed">("idle");
  const [linkFailed, setLinkFailed] = useState(false);
  const stored = useStorageURL(props.throughStorage, linkFailed, props.type, null);
  const play = async () => {
    setState("loading");
    const url = await props.load().catch(() => null);
    if (url) setSrc(url);
    else if (props.throughStorage) setLinkFailed(true);
    else setState("failed");
  };
  const failed = state === "failed" || (linkFailed && stored.failed);
  if (failed) return <Unavailable browserURL={props.browserURL} />;
  const playing = linkFailed ? stored.url : src;
  const onError = () => (linkFailed || !props.throughStorage ? setState("failed") : setLinkFailed(true));
  if (playing) {
    return props.video ? (
      <video className="preview-media" src={playing} controls autoPlay onError={onError} />
    ) : (
      <audio className="preview-audio" src={playing} controls autoPlay onError={onError} />
    );
  }
  if (linkFailed) return <Spinner className="preview-play" size="medium" />;
  return (
    <>
      {props.poster ? <img className="preview-poster" src={props.poster} alt="" draggable={false} /> : <FileIcon filename={props.filename} size={44} />}
      {state === "loading" ? (
        <Spinner className="preview-play" size="medium" />
      ) : (
        <button type="button" className="preview-play" aria-label={t("Play")} title={t("Play")} onClick={play}>
          <PlayCircleFilled fontSize={56} />
        </button>
      )}
    </>
  );
}

/** How long after loading the PDF viewer may still take the focus by itself. */
const FOCUS_GRAB_MS = 3000;

/** The browser's PDF viewer takes the focus once, shortly after it has loaded,
 * away from the search box or the list's arrow keys. This gives it back. Later
 * the focus only goes there with a click or Tab, which stays as it is. */
function useKeepFocus(frame: RefObject<HTMLIFrameElement | null>, src: string | null) {
  useEffect(() => {
    const element = frame.current;
    if (!element) return;
    let loadedAt = Infinity;
    let tabAt = -Infinity;
    let before: HTMLElement | null = null;
    const onLoad = () => (loadedAt = performance.now());
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Tab") tabAt = performance.now();
    };
    const onFocusOut = (event: FocusEvent) => (before = event.target as HTMLElement);
    const onBlur = () => {
      if (document.activeElement !== element) {
        before = null;
        return;
      }
      const now = performance.now();
      if (now - loadedAt > FOCUS_GRAB_MS || now - tabAt < 200) return;
      const target = before;
      stop();
      // Not from inside the blur: the focus is still on its way.
      window.setTimeout(() => {
        if (document.activeElement !== element) return;
        element.blur();
        window.focus();
        if (target?.isConnected) target.focus({ preventScroll: true });
      }, 0);
    };
    const stop = () => {
      element.removeEventListener("load", onLoad);
      window.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("focusout", onFocusOut);
      window.removeEventListener("blur", onBlur);
    };
    element.addEventListener("load", onLoad);
    window.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("focusout", onFocusOut);
    window.addEventListener("blur", onBlur);
    return stop;
  }, [frame, src]);
}

function PdfFrame({ data }: { data: ArrayBuffer }) {
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    const objectURL = URL.createObjectURL(new Blob([data], { type: "application/pdf" }));
    setSrc(objectURL);
    return () => URL.revokeObjectURL(objectURL);
  }, [data]);
  const frame = useRef<HTMLIFrameElement>(null);
  useKeepFocus(frame, src);
  return src ? <iframe ref={frame} className="preview-pdf" src={src} title="PDF" /> : null;
}

/** How many characters of a text file show at first; the rest is added as it
 * scrolls into view. Laying out megabytes of text at once takes seconds. */
const FIRST_CHARACTERS = 200_000;

const TextFile = memo(function TextFile({ data, markdown, browserURL }: { data: ArrayBuffer; markdown: boolean; browserURL: PreviewProps["browserURL"] }) {
  const text = useMemo(() => {
    try {
      return new TextDecoder("utf-8", { fatal: true }).decode(data);
    } catch {
      return null;
    }
  }, [data]);
  const { count, hasMore, end } = useGrowingCount(markdown ? 0 : (text?.length ?? 0), FIRST_CHARACTERS, ".preview-text", data);
  if (text === null) return <Unavailable browserURL={browserURL} />;
  if (markdown) return <Markdown source={text} />;
  return (
    <pre className="preview-plain">
      {hasMore ? text.slice(0, count) : text}
      {hasMore && <span ref={end} aria-hidden />}
    </pre>
  );
});

export function Preview({ url, filename, mimeType, browserURL, placeholder, mediaURL, size, onZoom, throughStorage }: PreviewProps) {
  const { t } = useI18n();
  const kind = previewKind(filename, mimeType);
  const tooBig = size !== undefined && size > MAX_PREVIEW_BYTES;
  // Nothing past 25 MB is read through storage either.
  const fallback = tooBig ? undefined : throughStorage;
  const downloaded = (kind.kind === "pdf" || kind.kind === "text") && !tooBig;
  const notBefore = useDownloadTime(filename);
  const file = useRemoteFile(url, downloaded, fallback, notBefore);
  const [imageState, setImageState] = useState<"loading" | "ready" | "failed">("loading");
  /** The image's link didn't load (or there's none): read it through storage. */
  const [imageLinkFailed, setImageLinkFailed] = useState(false);
  const storedImage = useStorageURL(fallback, kind.kind === "image" && (imageLinkFailed || !url), blobType(filename, mimeType), url);

  useEffect(() => {
    setImageState("loading");
    setImageLinkFailed(false);
  }, [url]);
  const imageURL = imageLinkFailed || !url ? storedImage.url : url;
  const imageFailed = imageState === "failed" || ((imageLinkFailed || !url) && storedImage.failed);

  if (tooBig && (kind.kind === "pdf" || kind.kind === "text")) {
    return (
      <div className="preview preview-text">
        <Unavailable browserURL={browserURL} />
      </div>
    );
  }

  switch (kind.kind) {
    case "image":
      // A failed image has nothing to zoom into (a used-up limited link,
      // say); it's a plain block, so its Open in Browser isn't a button
      // inside a button.
      if (imageFailed) {
        return (
          <div className="preview preview-image checkerboard" title={filename}>
            <Unavailable browserURL={browserURL} />
          </div>
        );
      }
      return (
        <button type="button" className="preview preview-image checkerboard" onClick={onZoom} disabled={!onZoom} title={filename}>
          {imageFailed ? (
            <Unavailable browserURL={browserURL} />
          ) : (
            <>
              {imageState === "loading" &&
                (placeholder ? <img className="preview-placeholder" src={placeholder} alt="" /> : <Spinner size="small" />)}
              {imageURL && (
                <img
                  src={imageURL}
                  alt=""
                  draggable={false}
                  style={imageState === "ready" ? undefined : { display: "none" }}
                  onLoad={() => setImageState("ready")}
                  onError={() => (fallback && !imageLinkFailed && url ? setImageLinkFailed(true) : setImageState("failed"))}
                />
              )}
            </>
          )}
        </button>
      );
    case "pdf":
      return (
        <div className="preview preview-tall">
          {file.state === "ready" ? (
            <PdfFrame data={file.data} />
          ) : file.state === "failed" ? (
            <Unavailable browserURL={browserURL} />
          ) : (
            <Spinner size="small" />
          )}
        </div>
      );
    case "text":
      return (
        <div className="preview preview-text">
          {file.state === "loading" ? (
            <Spinner size="small" />
          ) : file.state === "ready" ? (
            <TextFile data={file.data} markdown={kind.markdown} browserURL={browserURL} />
          ) : (
            <Unavailable browserURL={browserURL} />
          )}
        </div>
      );
    case "media":
      return (
        <div className="preview preview-player">
          <MediaPlayer
            key={url ?? filename}
            video={kind.video}
            filename={filename}
            poster={placeholder}
            load={mediaURL ?? (() => Promise.resolve(url))}
            browserURL={browserURL}
            throughStorage={fallback}
            type={blobType(filename, mimeType)}
          />
        </div>
      );
    default:
      if (!browserURL) {
        return (
          <div className="preview preview-file">
            {placeholder ? <img className="preview-thumbnail" src={placeholder} alt="" draggable={false} /> : <FileIcon filename={filename} size={44} />}
          </div>
        );
      }
      return (
        <button type="button" className="preview preview-file" onClick={() => api.openUrl(browserURL)}>
          {placeholder ? (
            <img className="preview-thumbnail" src={placeholder} alt="" draggable={false} />
          ) : (
            <FileIcon filename={filename} size={44} />
          )}
          <Text size={200} className="link-text">
            {t("Open in Browser")}
          </Text>
        </button>
      );
  }
}

/** An upload's preview in the Library: from `url` (its public link), or on
 * a destination with Aktar Edge from a presigned link to the bucket, so
 * opening the details counts no view or download (the Mac repo's
 * docs/aktar-edge.md, E1). */
export function RecordPreview({ record, url, ...props }: Omit<PreviewProps, "url" | "mediaURL"> & { record: UploadRecord; url: string }) {
  const signed = useReadsSigned(record);
  const read = useReadURL(record, url);
  if (!read.ready) {
    return (
      <div className="preview">
        <Spinner size="small" />
      </div>
    );
  }
  return <Preview {...props} url={read.url} mediaURL={() => mediaLink(record, signed)} />;
}

/** A picture of an upload from its link, read like `RecordPreview`. */
export function RecordImage({ record, url, ...props }: { record: UploadRecord; url: string; filename: string; mimeType?: string; throughStorage?: () => Promise<ArrayBuffer> }) {
  const read = useReadURL(record, url);
  return read.ready ? <FallbackImage url={read.url} {...props} /> : <Spinner size="small" />;
}
