// The trim editor (the Mac repo's docs/recording-tools.md, part 3): a
// recording played from its file, with a timeline (filmstrip, waveform,
// playhead) where the ends are trimmed, ranges cut, muted and restored,
// and a speed for the whole video. The edit list (src/lib/videoEdits.ts)
// is saved next to the capture; Rust renders it (src-tauri/src/video_edit)
// and runs the export action. The recording itself is never changed.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Menu,
  MenuItemRadio,
  MenuList,
  MenuPopover,
  MenuTrigger,
  MessageBar,
  MessageBarBody,
  ProgressBar,
  Text,
  ToggleButton,
  Tooltip,
} from "@fluentui/react-components";
import {
  ArrowRedoRegular,
  ArrowSyncRegular,
  ArrowUndoRegular,
  ArrowUploadRegular,
  CopyRegular,
  ChevronDownRegular,
  CutRegular,
  GifRegular,
  PauseRegular,
  PlayRegular,
  SaveRegular,
  SpeakerMuteRegular,
  Speaker2Regular,
  ZoomInRegular,
  ZoomOutRegular,
} from "@fluentui/react-icons";
import { convertFileSrc } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore, type PointerEvent as ReactPointerEvent } from "react";

import { capturesApi, routeParams, videoEditorProgressEvent, type VideoEditorAction, type VideoEditorLoad } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";
import { videoLength } from "../../lib/recording";
import {
  cut,
  gapAt,
  gaps,
  isAllMuted,
  isMutedAt,
  isUnchanged,
  mute,
  muteAll,
  normalized,
  outputDuration,
  playable,
  restore,
  SPEEDS,
  toOutput,
  trim,
  trimOf,
  withSpeed,
  type Edits,
  type Range,
} from "../../lib/videoEdits";

const ZOOMS = [1, 1.5, 2, 3, 4, 6, 8];
const THUMB_HEIGHT = 56;
// Space left and right of the track for the trim handles.
const HANDLE_ROOM = 6;

interface History {
  past: Edits[];
  present: Edits;
  future: Edits[];
}

type Drag = { kind: "start" | "end" } | { kind: "select"; from: number; moved: boolean } | null;

/** `1:05.3`: a time with tenths, for the timeline and the selection. */
function precise(seconds: number) {
  const tenths = Math.floor((Math.max(0, seconds) % 1) * 10);
  return `${videoLength(seconds)}.${tenths}`;
}

/** `1.5×`, with the locale's decimal separator. */
function speedLabel(speed: number, locale: string) {
  return `${speed.toLocaleString(locale)}×`;
}

/** Where playback is, in source seconds. On its own: it changes with every
 * frame, and only the clock and the playhead show it. */
interface Clock {
  get: () => number;
  set: (time: number) => void;
  subscribe: (listener: () => void) => () => void;
}

function makeClock(): Clock {
  const listeners = new Set<() => void>();
  let time = 0;
  return {
    get: () => time,
    set: (next) => {
      if (next === time) return;
      time = next;
      listeners.forEach((listener) => listener());
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

function ClockText({ clock, edits }: { clock: Clock; edits: Edits }) {
  const { t } = useI18n();
  const outputTime = toOutput(edits, useSyncExternalStore(clock.subscribe, clock.get));
  return (
    <Text size={200} className="video-editor-clock">
      {outputTime === null ? t("Cut") : `${precise(outputTime)} / ${precise(outputDuration(edits))}`}
    </Text>
  );
}

function Playhead({ clock, x }: { clock: Clock; x: (seconds: number) => number }) {
  return <div className="video-editor-playhead" style={{ left: x(useSyncExternalStore(clock.subscribe, clock.get)) }} />;
}

export default function VideoEditor() {
  const { t, locale } = useI18n();
  const params = useMemo(routeParams, []);
  const captureId = params.get("capture") ?? "";
  const [load, setLoad] = useState<VideoEditorLoad | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [saved, setSaved] = useState<Edits | null>(null);
  const [clock] = useState(makeClock);
  const [playing, setPlaying] = useState(false);
  const [selection, setSelection] = useState<Range | null>(null);
  const [selectedGap, setSelectedGap] = useState<Range | null>(null);
  const [zoom, setZoom] = useState(1);
  const [frames, setFrames] = useState<string[]>([]);
  const [peaks, setPeaks] = useState<number[]>([]);
  const [progress, setProgress] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [width, setWidth] = useState(800);
  const videoRef = useRef<HTMLVideoElement>(null);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const waveRef = useRef<HTMLCanvasElement>(null);
  const drag = useRef<Drag>(null);
  const closing = useRef(false);

  const edits = history?.present ?? null;
  const duration = load?.duration ?? 0;
  const busy = progress !== null;
  const dirty = !!edits && !!saved && edits !== saved;
  const fromRecord = !!load?.recordId;
  const timelineWidth = Math.max(200, width * zoom);
  const x = useCallback((seconds: number) => (duration > 0 ? (seconds / duration) * timelineWidth : 0), [duration, timelineWidth]);

  // Load the video's facts and its saved edits.
  useEffect(() => {
    capturesApi
      .videoEditorLoad(captureId, params.get("record"))
      .then((loaded) => {
        const first = normalized(loaded.edits, loaded.duration);
        setLoad(loaded);
        setHistory({ past: [], present: first, future: [] });
        setSaved(first);
        clock.set(first.ranges[0][0]);
      })
      .catch((reason) => setError(String(reason)));
  }, [captureId, params, clock]);

  // The timeline's width follows the window.
  useEffect(() => {
    const element = scrollerRef.current;
    if (!element) return;
    // Room for the trim handles, which stand out 6 px on each side.
    const observer = new ResizeObserver(() => setWidth(element.clientWidth - 2 - 2 * HANDLE_ROOM));
    observer.observe(element);
    return () => observer.disconnect();
  }, [load]);

  // Filmstrip and waveform, made in Rust.
  const thumbCount = Math.min(64, Math.max(4, Math.round(timelineWidth / ((THUMB_HEIGHT * (load?.width ?? 16)) / Math.max(1, load?.height ?? 9)))));
  useEffect(() => {
    if (!load || duration <= 0) return;
    let disposed = false;
    const times = Array.from({ length: thumbCount }, (_, index) => ((index + 0.5) / thumbCount) * duration);
    capturesApi
      .videoEditorFrames(captureId, times, THUMB_HEIGHT * 2)
      .then((urls) => !disposed && setFrames(urls))
      .catch(() => {});
    return () => {
      disposed = true;
    };
  }, [load, captureId, duration, thumbCount]);
  useEffect(() => {
    if (!load?.hasAudio) return;
    capturesApi
      .videoEditorWaveform(captureId, 1200)
      .then(setPeaks)
      .catch(() => {});
  }, [load, captureId]);
  // Of the edits, the waveform only shows what's muted: a trim or a cut
  // keeps that list the same.
  const muted = edits?.muted;
  useEffect(() => {
    const canvas = waveRef.current;
    if (!canvas || !muted) return;
    const height = 36;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = Math.round(timelineWidth * ratio);
    canvas.height = Math.round(height * ratio);
    const context = canvas.getContext("2d");
    if (!context) return;
    context.scale(ratio, ratio);
    context.clearRect(0, 0, timelineWidth, height);
    if (!peaks.length) return;
    const style = getComputedStyle(document.documentElement);
    const quiet = style.getPropertyValue("--colorNeutralStroke1") || "#888";
    const loud = style.getPropertyValue("--colorBrandForeground1") || "#0f6cbd";
    for (let index = 0; index < timelineWidth; index++) {
      const at = (index / timelineWidth) * duration;
      const peak = peaks[Math.min(peaks.length - 1, Math.floor((index / timelineWidth) * peaks.length))] ?? 0;
      context.fillStyle = isMutedAt({ muted }, at) ? quiet : loud;
      const bar = Math.max(1, peak * (height - 2));
      context.fillRect(index, (height - bar) / 2, 1, bar);
    }
  }, [peaks, muted, timelineWidth, duration]);

  const commit = useCallback((change: (current: Edits) => Edits) => {
    setHistory((current) => {
      if (!current) return current;
      const next = change(current.present);
      if (next === current.present || JSON.stringify(next) === JSON.stringify(current.present)) return current;
      return { past: [...current.past, current.present], present: next, future: [] };
    });
  }, []);
  const undo = useCallback(() => {
    setHistory((current) =>
      current && current.past.length ? { past: current.past.slice(0, -1), present: current.past[current.past.length - 1], future: [current.present, ...current.future] } : current,
    );
    setSelectedGap(null);
  }, []);
  const redo = useCallback(() => {
    setHistory((current) => (current && current.future.length ? { past: [...current.past, current.present], present: current.future[0], future: current.future.slice(1) } : current));
    setSelectedGap(null);
  }, []);

  // Playback: the source plays with what's cut skipped, at the speed, and
  // without sound where it's muted.
  const seek = useCallback((seconds: number) => {
    const video = videoRef.current;
    const clamped = Math.min(Math.max(0, seconds), duration);
    if (video) video.currentTime = clamped;
    clock.set(clamped);
  }, [duration, clock]);
  useEffect(() => {
    const video = videoRef.current;
    if (video && edits) video.playbackRate = edits.speed;
  }, [edits]);
  useEffect(() => {
    if (!playing || !edits) return;
    let frame = 0;
    const tick = () => {
      const video = videoRef.current;
      if (!video) return;
      const now = video.currentTime;
      const next = playable(edits, now);
      if (next === null) {
        video.pause();
        setPlaying(false);
        clock.set(trimOf(edits)[1]);
        return;
      }
      if (next !== now) video.currentTime = next;
      video.muted = isMutedAt(edits, next);
      clock.set(next);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing, edits, clock]);
  const togglePlay = useCallback(() => {
    const video = videoRef.current;
    if (!video || !edits) return;
    if (playing) {
      video.pause();
      setPlaying(false);
      return;
    }
    const start = playable(edits, video.currentTime) ?? edits.ranges[0][0];
    video.currentTime = start;
    video.playbackRate = edits.speed;
    void video.play().then(() => setPlaying(true)).catch((reason) => setError(String(reason)));
  }, [playing, edits]);
  const step = useCallback(
    (direction: 1 | -1) => {
      const video = videoRef.current;
      if (!video || !load) return;
      video.pause();
      setPlaying(false);
      seek(video.currentTime + direction / Math.max(1, load.frameRate));
    },
    [load, seek],
  );

  // Edits.
  const cutSelection = useCallback(() => {
    if (!selection) return;
    commit((current) => cut(current, selection));
    setSelection(null);
  }, [selection, commit]);
  const muteSelection = useCallback(() => {
    if (!selection || !edits) return;
    const muted = edits.muted.some(([start, end]) => selection[0] >= start - 0.01 && selection[1] <= end + 0.01);
    commit((current) => mute(current, selection, !muted));
  }, [selection, edits, commit]);
  const restoreGap = useCallback(() => {
    if (!selectedGap) return;
    commit((current) => restore(current, selectedGap));
    setSelectedGap(null);
  }, [selectedGap, commit]);

  // The timeline's pointer: handles trim, a drag selects, a click seeks
  // (or picks a cut part to restore).
  const timeAt = (event: { clientX: number }) => {
    const scroller = scrollerRef.current;
    if (!scroller || duration <= 0) return 0;
    const box = scroller.getBoundingClientRect();
    return Math.min(duration, Math.max(0, ((event.clientX - box.left - HANDLE_ROOM + scroller.scrollLeft) / timelineWidth) * duration));
  };
  const onPointerDown = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!edits || busy) return;
    const handle = (event.target as HTMLElement).dataset.handle;
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    if (handle === "start" || handle === "end") {
      drag.current = { kind: handle };
      return;
    }
    drag.current = { kind: "select", from: timeAt(event), moved: false };
  };
  const onPointerMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const current = drag.current;
    if (!current || !edits) return;
    const at = timeAt(event);
    if (current.kind === "start" || current.kind === "end") {
      const [start, end] = trimOf(edits);
      setHistory((state) => (state ? { ...state, present: current.kind === "start" ? trim(state.present, Math.min(at, end - 0.1), end) : trim(state.present, start, Math.max(at, start + 0.1)) } : state));
      seek(at);
      return;
    }
    if (current.kind === "select" && Math.abs(x(at) - x(current.from)) > 4) {
      current.moved = true;
      setSelection([Math.min(current.from, at), Math.max(current.from, at)]);
      setSelectedGap(null);
    }
  };
  const trimBefore = useRef<Edits | null>(null);
  const onPointerUp = (event: ReactPointerEvent<HTMLDivElement>) => {
    const current = drag.current;
    drag.current = null;
    if (!current || !edits) return;
    if (current.kind === "start" || current.kind === "end") {
      // One undo step for the whole drag.
      const before = trimBefore.current;
      trimBefore.current = null;
      if (before && JSON.stringify(before) !== JSON.stringify(edits)) setHistory((state) => (state ? { past: [...state.past, before], present: state.present, future: [] } : state));
      return;
    }
    if (current.kind === "select" && !current.moved) {
      const at = timeAt(event);
      setSelection(null);
      const gap = gapAt(edits, at);
      setSelectedGap(gap);
      if (!gap) seek(at);
    }
  };
  const onPointerDownCapture = () => {
    trimBefore.current = edits;
  };

  // Saving: render, then the action.
  const run = useCallback(
    async (action: VideoEditorAction) => {
      if (!edits || busy) return false;
      videoRef.current?.pause();
      setPlaying(false);
      setError(null);
      setProgress(isUnchanged(edits) ? null : 0);
      try {
        const done = await capturesApi.videoEditorSave(captureId, edits, action, load?.recordId);
        setSaved(edits);
        if (done && (action === "upload" || action === "replace" || action === "gif")) {
          closing.current = true;
          await getCurrentWindow().destroy();
        }
        return done;
      } catch (reason) {
        setError(String(reason));
        return false;
      } finally {
        setProgress(null);
      }
    },
    [edits, busy, captureId, load],
  );
  useEffect(() => {
    const unlisten = listen<number>(videoEditorProgressEvent, (event) => setProgress((current) => (current === null ? current : event.payload)));
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, []);

  // Closing with changes asks.
  useEffect(() => {
    const unlisten = getCurrentWindow().onCloseRequested((event) => {
      if (closing.current || !dirty) return;
      event.preventDefault();
      setAsking(true);
    });
    return () => {
      void unlisten.then((stop) => stop());
    };
  }, [dirty]);

  // Keys: Space, arrows, I / O, Delete, M, undo and redo.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (asking || busy) return;
      const target = event.target as HTMLElement;
      if (target.closest("input, textarea, select")) return;
      const mod = event.ctrlKey || event.metaKey;
      const key = event.key.toLowerCase();
      if (mod && key === "z") {
        event.preventDefault();
        if (event.shiftKey) redo();
        else undo();
      } else if (mod && key === "y") {
        event.preventDefault();
        redo();
      } else if (key === " ") {
        event.preventDefault();
        togglePlay();
      } else if (key === "arrowleft" || key === "arrowright") {
        event.preventDefault();
        step(key === "arrowright" ? 1 : -1);
      } else if (key === "i") {
        const time = clock.get();
        setSelection((current) => [time, Math.max(time + 0.1, current?.[1] ?? duration)]);
      } else if (key === "o") {
        const time = clock.get();
        setSelection((current) => [Math.min(current?.[0] ?? 0, time - 0.1), time]);
      } else if (key === "delete" || key === "backspace") {
        event.preventDefault();
        cutSelection();
      } else if (key === "escape") {
        setSelection(null);
        setSelectedGap(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [asking, busy, undo, redo, togglePlay, step, cutSelection, clock, duration]);

  if (!load || !edits || !history) {
    return (
      <div className="video-editor">
        {error ? (
          <MessageBar intent="error">
            <MessageBarBody>{error}</MessageBarBody>
          </MessageBar>
        ) : (
          <div className="video-editor-loading">
            <ProgressBar />
          </div>
        )}
      </div>
    );
  }

  const [trimStart, trimEnd] = trimOf(edits);
  const allMuted = isAllMuted(edits);
  const iconButton = (label: string, icon: React.JSX.Element, onClick: () => void, disabled = false) => (
    <Tooltip content={label} relationship="label">
      <Button appearance="subtle" icon={icon} onClick={onClick} disabled={disabled || busy} />
    </Tooltip>
  );
  const gifAction = load.gif || load.recordIsGif;

  return (
    <div className="video-editor">
      <div className="editor-toolbar">
        {iconButton(playing ? t("Pause") : t("Play"), playing ? <PauseRegular /> : <PlayRegular />, togglePlay)}
        <span className="divider" />
        {iconButton(t("Undo"), <ArrowUndoRegular />, undo, history.past.length === 0)}
        {iconButton(t("Redo"), <ArrowRedoRegular />, redo, history.future.length === 0)}
        <span className="divider" />
        <Button appearance="subtle" icon={<CutRegular />} onClick={cutSelection} disabled={!selection || busy}>
          {t("Cut")}
        </Button>
        <Button appearance="subtle" icon={<SpeakerMuteRegular />} onClick={muteSelection} disabled={!selection || busy || !load.hasAudio}>
          {t("Mute Range")}
        </Button>
        {selectedGap && (
          <Button appearance="subtle" onClick={restoreGap} disabled={busy}>
            {t("Restore")}
          </Button>
        )}
        <Tooltip content={t("Mute")} relationship="label">
          <ToggleButton appearance="subtle" checked={allMuted} disabled={!load.hasAudio || busy} icon={allMuted ? <SpeakerMuteRegular /> : <Speaker2Regular />} onClick={() => commit((current) => muteAll(current, !allMuted))} />
        </Tooltip>
        <span className="divider" />
        <Menu
          checkedValues={{ speed: [String(edits.speed)] }}
          onCheckedValueChange={(_, data) => commit((current) => withSpeed(current, Number(data.checkedItems[0])))}
        >
          <MenuTrigger disableButtonEnhancement>
            <Button disabled={busy} icon={<ChevronDownRegular />} iconPosition="after">
              {t("Speed {0}", speedLabel(edits.speed, locale))}
            </Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              {SPEEDS.map((speed) => (
                <MenuItemRadio key={speed} name="speed" value={String(speed)}>
                  {speedLabel(speed, locale)}
                </MenuItemRadio>
              ))}
            </MenuList>
          </MenuPopover>
        </Menu>
        <span className="divider" />
        {iconButton(t("Zoom Out"), <ZoomOutRegular />, () => setZoom((current) => [...ZOOMS].reverse().find((value) => value < current) ?? current), zoom <= ZOOMS[0])}
        {iconButton(t("Zoom In"), <ZoomInRegular />, () => setZoom((current) => ZOOMS.find((value) => value > current) ?? current), zoom >= ZOOMS[ZOOMS.length - 1])}
        <span className="spacer" />
        <Button onClick={() => getCurrentWindow().close()} disabled={busy}>
          {t("Cancel")}
        </Button>
        {!gifAction && iconButton(t("Export as GIF"), <GifRegular />, () => void run("gif"))}
        {iconButton(t("Save As…"), <SaveRegular />, () => void run("saveAs"))}
        {iconButton(t("Copy"), <CopyRegular />, () => void run("copy"))}
        <Button appearance="primary" icon={fromRecord ? <ArrowSyncRegular /> : <ArrowUploadRegular />} onClick={() => void run(fromRecord ? "replace" : "upload")} disabled={busy}>
          {fromRecord ? t("Save and Replace") : t("Upload")}
        </Button>
      </div>
      {error && (
        <MessageBar intent="error">
          <MessageBarBody>{error}</MessageBarBody>
        </MessageBar>
      )}
      {busy && (
        <div className="video-editor-progress">
          <Text size={200}>{t("Saving the video… {0}%", Math.round((progress ?? 0) * 100))}</Text>
          <ProgressBar value={progress ?? 0} />
          <Button size="small" onClick={() => void capturesApi.videoEditorCancel(captureId)}>
            {t("Cancel")}
          </Button>
        </div>
      )}
      <div className="video-editor-stage">
        <video ref={videoRef} src={convertFileSrc(load.path)} preload="auto" onClick={togglePlay} onEnded={() => setPlaying(false)} />
      </div>
      <div className="video-editor-times">
        <ClockText clock={clock} edits={edits} />
        {selection ? (
          <Text size={200}>{t("Selected: {0} to {1}", precise(selection[0]), precise(selection[1]))}</Text>
        ) : (
          <>
            <span className="video-editor-legend">
              <span className="video-editor-legend-cut" />
              <Text size={200}>{t("Cut · click to bring it back")}</Text>
            </span>
            {load.hasAudio && (
              <span className="video-editor-legend">
                <span className="video-editor-legend-muted" />
                <Text size={200}>{t("Muted")}</Text>
              </span>
            )}
          </>
        )}
        <span className="spacer" />
        <Tooltip content={t("Drag the ends to trim. Drag across the timeline to select, then Cut (Delete) or Mute Range. Click a cut part to restore it.")} relationship="description">
          <Text size={200}>{t("Drag the ends · select a range, then Cut or Mute Range")}</Text>
        </Tooltip>
      </div>
      <div className="video-editor-timeline" ref={scrollerRef} onPointerDownCapture={onPointerDownCapture} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerUp={onPointerUp}>
        <div className="video-editor-track" style={{ width: timelineWidth }}>
          <div className="video-editor-filmstrip">
            {frames.map((url, index) => (
              <div key={index} style={{ width: timelineWidth / frames.length, backgroundImage: url ? `url(${url})` : undefined }} />
            ))}
          </div>
          <canvas ref={waveRef} className="video-editor-wave" style={{ width: timelineWidth, height: 36 }} />
          {/* Trimmed ends and cut parts. */}
          <div className="video-editor-out" style={{ left: 0, width: x(trimStart) }} />
          <div className="video-editor-out" style={{ left: x(trimEnd), width: Math.max(0, timelineWidth - x(trimEnd)) }} />
          {gaps(edits).map((gap) => (
            <div key={`${gap[0]}-${gap[1]}`} className={`video-editor-gap${selectedGap && selectedGap[0] === gap[0] ? " selected" : ""}`} style={{ left: x(gap[0]), width: x(gap[1]) - x(gap[0]) }} />
          ))}
          {edits.muted.map((range) => (
            <div key={`m${range[0]}`} className="video-editor-muted" style={{ left: x(range[0]), width: x(range[1]) - x(range[0]) }} />
          ))}
          {selection && <div className="video-editor-selection" style={{ left: x(selection[0]), width: x(selection[1]) - x(selection[0]) }} />}
          <div className="video-editor-handle" data-handle="start" style={{ left: x(trimStart) - 6 }} />
          <div className="video-editor-handle" data-handle="end" style={{ left: x(trimEnd) - 6 }} />
          <Playhead clock={clock} x={x} />
        </div>
      </div>
      <Dialog open={asking} onOpenChange={(_, data) => !data.open && setAsking(false)}>
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{t("Keep your changes to this video?")}</DialogTitle>
            <DialogContent>{t("Save keeps them with this capture on this PC, so you can upload or edit it later.")}</DialogContent>
            <DialogActions>
              <Button
                appearance="primary"
                onClick={async () => {
                  setAsking(false);
                  if (await run("save")) {
                    closing.current = true;
                    void getCurrentWindow().destroy();
                  }
                }}
              >
                {t("Save")}
              </Button>
              <Button
                onClick={() => {
                  closing.current = true;
                  void getCurrentWindow().destroy();
                }}
              >
                {t("Discard")}
              </Button>
              <Button appearance="subtle" onClick={() => setAsking(false)}>
                {t("Keep Editing")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
    </div>
  );
}
