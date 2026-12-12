// Aktar's own capture and editor (src-tauri/src/captures, the Mac repo's
// docs/capture-editor.md): typed wrappers around their commands.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

import type { AfterCapture } from "./api";
import type { Edits } from "./videoEdits";

export const captureEvents = {
  /** Captures were added, edited, uploaded or removed. */
  changed: "captures-changed",
  /** The quick access stack changed. */
  quickAccess: "quick-access-changed",
  /** A scrolling capture's image or toolbar changed. */
  scrolling: "scroll-capture-changed",
  /** A step capture started, ended, or its steps changed. */
  steps: "steps-changed",
} as const;

/** What the trim editor opens with. */
export interface VideoEditorLoad {
  /** The recording's file, played through the asset protocol. */
  path: string;
  width: number;
  height: number;
  duration: number;
  frameRate: number;
  hasAudio: boolean;
  edits: Edits | null;
  recordId: string | null;
  recordName: string | null;
  recordIsGif: boolean;
  /** Recorded with Record as GIF. */
  gif: boolean;
}

export type VideoEditorAction = "save" | "upload" | "replace" | "saveAs" | "copy" | "gif";

/** Emitted to the trim editor's window with the render's progress, 0...1. */
export const videoEditorProgressEvent = "video-editor-progress";

/** A rectangle in a still's (physical) pixels. */
export interface Area {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface OverlayInfo {
  index: number;
  width: number;
  height: number;
  scale: number;
  /** Windows on this monitor, front to back. */
  windows: Area[];
  /** Window mode (not on Wayland). */
  windowMode: boolean;
  /** R: the last area, when it was on this monitor. */
  lastArea: Area | null;
  afterCapture: AfterCapture;
  /** Started as a scrolling capture (the tray's Scrolling Capture). */
  scrolling: boolean;
  /** Scrolling capture can run here (not on Wayland). */
  scrollingAvailable: boolean;
  /** A step capture runs: the default action is Add to Steps. */
  steps: boolean;
  /** Opened to record (Record Screen): the toolbar starts in record mode. */
  record: boolean;
  /** Screen recording can run here. */
  recordAvailable: boolean;
}

export type ScrollDirection = "vertical" | "horizontal";

/** A scrolling capture, as its toolbar shows it. */
export interface ScrollInfo {
  direction: ScrollDirection;
  autoScroll: boolean;
  /** Auto-scroll can send scroll events here. */
  autoScrollAvailable: boolean;
  /** Stitched so far, in pixels along the scroll. */
  length: number;
  maxLength: number;
  frames: number;
  /** Why it ended early, when it did. */
  note: string | null;
}

export type OverlayAction = "default" | "upload" | "quickAccess" | "edit" | "copy" | "save" | "pin" | "addStep" | "steps" | "record";

/** A step of a step capture (src-tauri/src/captures/steps.rs). */
export interface Step {
  id: string;
  captureId: string;
  caption: string;
}

export interface StepsState {
  active: boolean;
  steps: Step[];
  /** Where Finish sends them, and whether that makes one page. */
  destinationName: string | null;
  makesPage: boolean;
  copyMarkdown: boolean;
}

export const stepsApi = {
  state: () => invoke<StepsState>("steps_state"),
  start: () => invoke<void>("steps_start"),
  /** Finish… elsewhere (panel): the list opens its dialog. */
  requestFinish: () => invoke<void>("steps_request_finish"),
  takeFinishRequest: () => invoke<boolean>("steps_take_finish_request"),
  remove: (id: string) => invoke<void>("steps_remove", { id }),
  move: (id: string, index: number) => invoke<void>("steps_move", { id, index }),
  caption: (id: string, caption: string) => invoke<void>("steps_caption", { id, caption }),
  edit: (id: string) => invoke<void>("steps_edit", { id }),
  capture: () => invoke<void>("steps_capture"),
  discard: () => invoke<void>("steps_discard"),
  finish: (title: string, copyMarkdown: boolean) => invoke<void>("steps_finish", { title, copyMarkdown }),
};

/** The step capture, kept current. */
export function useSteps() {
  const [state, setState] = useState<StepsState | null>(null);
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      stepsApi
        .state()
        .then((next) => !cancelled && setState(next))
        .catch(() => {});
    load();
    const unlisten = listen(captureEvents.steps, load);
    return () => {
      cancelled = true;
      unlisten.then((stop) => stop());
    };
  }, []);
  return state;
}

export interface CaptureInfo {
  id: string;
  createdAt: number;
  edited: boolean;
  /** The newest upload's link and record, once uploaded. */
  url: string | null;
  recordId: string | null;
  width: number;
  height: number;
  /** A screen recording: its length in seconds. Edit opens the trim
   * editor; Pin doesn't apply. */
  duration?: number;
  /** Recorded with Record as GIF: uploads, copies and saves a GIF. */
  gif?: boolean;
}

/** `gif`: Convert to GIF, a recording made into a GIF as a new upload. */
export type CaptureAction = "upload" | "copyLink" | "copy" | "edit" | "pin" | "save" | "gif";

export interface EditorLoad {
  document: unknown | null;
  width: number;
  height: number;
  readOnly: boolean;
  recordId: string | null;
  recordName: string | null;
  createdAt: number;
}

/** What the editor's export does once it's saved. */
export type EditorAction = "save" | "upload" | "replace" | "copy" | "saveAs" | "pin";

export type CombineSource = { kind: "capture"; id: string } | { kind: "record"; id: string } | { kind: "file"; path: string };
export interface CombineOptions {
  layout: "horizontal" | "vertical" | "grid";
  gap: number;
  background: string;
  align: "start" | "center" | "end";
}
export const COMBINE_MIN = 2;
export const COMBINE_MAX = 20;

export const capturesApi = {
  overlayInfo: () => invoke<OverlayInfo | null>("capture_overlay_info"),
  /** The monitor's still as RGBA rows. */
  overlayStill: () => invoke<ArrayBuffer>("capture_overlay_still"),
  overlayReady: () => invoke<void>("capture_overlay_ready"),
  overlayFocus: () => invoke<void>("capture_overlay_focus"),
  /** C: the color at a still pixel, copied; null outside it. */
  overlayColor: (x: number, y: number) => invoke<string | null>("capture_overlay_color", { x, y }),
  overlayFinish: (area: Area, action: OverlayAction) => invoke<void>("capture_overlay_finish", { area, action }),
  /** R: false when there's no last area. */
  overlayRepeat: () => invoke<boolean>("capture_overlay_repeat"),
  overlayCancel: () => invoke<void>("capture_overlay_cancel"),
  /** S: the area becomes a scrolling capture. */
  scrollStart: (area: Area) => invoke<void>("capture_scroll_start", { area }),
  scrollInfo: () => invoke<ScrollInfo | null>("capture_scroll_info"),
  /** The stitched image so far, small, as PNG bytes. */
  scrollPreview: () => invoke<ArrayBuffer>("capture_scroll_preview"),
  scrollSet: (change: { direction?: ScrollDirection; autoScroll?: boolean }) =>
    invoke<void>("capture_scroll_set", { direction: change.direction ?? null, autoScroll: change.autoScroll ?? null }),
  /** Done keeps it; otherwise it's dropped. */
  scrollFinish: (done: boolean) => invoke<void>("capture_scroll_finish", { done }),

  recent: () => invoke<CaptureInfo[]>("captures_recent"),
  info: (id: string) => invoke<CaptureInfo | null>("capture_info", { id }),
  ids: () => invoke<string[]>("capture_ids"),
  thumbnail: (id: string) => invoke<ArrayBuffer>("capture_thumbnail", { id }),
  action: (id: string, action: CaptureAction) => invoke<void>("capture_action", { id, action }),
  editRecord: (recordId: string) => invoke<void>("capture_edit_record", { recordId }),
  /** Convert to GIF for an upload that's a video: a new upload. False when
   * the long GIF question was declined. */
  convertRecordToGif: (recordId: string) => invoke<boolean>("record_convert_to_gif", { recordId }),

  editorLoad: (id: string, recordId: string | null) => invoke<EditorLoad>("editor_load", { id, recordId }),
  editorOriginal: (id: string) => invoke<ArrayBuffer>("editor_original", { id }),
  /** The capture as it is now (the edit, else the original). */
  image: (id: string) => invoke<ArrayBuffer>("capture_image", { id }),
  /** Saves the document and its export, then runs `action`. False when a
   * Save As dialog was cancelled. */
  editorSave: (id: string, action: EditorAction, body: Uint8Array, recordId?: string | null) =>
    invoke<boolean>("editor_save", body, {
      headers: { "x-capture-id": id, "x-action": action, ...(recordId ? { "x-record-id": recordId } : {}) },
    }),

  /** Combine's layer images (docs/checks-and-extras.md, part 4). */
  editorLayer: (id: string, src: string) => invoke<ArrayBuffer>("editor_layer", { id, src }),
  /** Split: the export cut along the guides, uploaded together or saved
   * into a folder. False when the folder dialog was cancelled. */
  editorSplit: (id: string, png: Uint8Array, guides: { xs: number[]; ys: number[] }, action: "upload" | "save") =>
    invoke<boolean>("editor_split", png, { headers: { "x-capture-id": id, "x-guides": JSON.stringify(guides), "x-action": action } }),
  /** Combine: a new capture from 2 to 20 images, opened in the editor. */
  combine: (sources: CombineSource[], options: CombineOptions) => invoke<string>("captures_combine", { sources, options }),
  /** Combine's live preview: the combined size and a small PNG (a blob:
   * URL the caller revokes). `fresh` reads the sources again. */
  combinePreview: async (sources: CombineSource[], options: CombineOptions, fresh: boolean) => {
    const data = await invoke<ArrayBuffer>("captures_combine_preview", { sources, options, fresh });
    const size = new DataView(data, 0, 8);
    return { width: size.getUint32(0, true), height: size.getUint32(4, true), url: imageUrl(data.slice(8)) };
  },

  /** The trim editor (src-tauri/src/video_edit). */
  videoEditorLoad: (captureId: string, recordId: string | null) => invoke<VideoEditorLoad>("video_editor_load", { captureId, recordId }),
  videoEditorFrames: (captureId: string, times: number[], height: number) => invoke<string[]>("video_editor_frames", { captureId, times, height }),
  videoEditorWaveform: (captureId: string, buckets: number) => invoke<number[]>("video_editor_waveform", { captureId, buckets }),
  /** Keeps the edits, renders them, then runs `action`. False when the
   * user backed out (Save As, the long GIF question). */
  videoEditorSave: (captureId: string, edits: Edits, action: VideoEditorAction, recordId?: string | null) =>
    invoke<boolean>("video_editor_save", { captureId, edits, action, recordId: recordId ?? null }),
  videoEditorCancel: (captureId: string) => invoke<void>("video_editor_cancel", { captureId }),

  pinMenu: () => invoke<void>("pin_menu"),
  quickAccessList: () => invoke<CaptureInfo[]>("quick_access_list"),
  quickAccessDismiss: (id: string | null) => invoke<void>("quick_access_dismiss", { id }),
  quickAccessPlace: (height: number) => invoke<void>("quick_access_place", { height }),
  drag: (id: string) => invoke<void>("capture_drag", { id }),
};

/** A blob: URL for image bytes, revoked by the caller. */
export function imageUrl(bytes: ArrayBuffer, type = "image/png") {
  return URL.createObjectURL(new Blob([bytes], { type }));
}

/** The query of a window's route (`#/editor?capture=...`). */
export function routeParams() {
  const hash = window.location.hash;
  const at = hash.indexOf("?");
  return new URLSearchParams(at < 0 ? "" : hash.slice(at + 1));
}

/** The ids of the captures still on this PC, kept current: Library's Edit
 * Again shows for an upload whose capture is among them. */
export function useCaptureIds() {
  const [ids, setIds] = useState<Set<string>>(() => new Set());
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      capturesApi
        .ids()
        .then((list) => !cancelled && setIds(new Set(list)))
        .catch(() => {});
    load();
    const unlisten = listen(captureEvents.changed, load);
    return () => {
      cancelled = true;
      unlisten.then((stop) => stop());
    };
  }, []);
  return ids;
}

/** The newest captures (the tray's and the panel's Recent Captures). */
export function useRecentCaptures() {
  const [captures, setCaptures] = useState<CaptureInfo[]>([]);
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      capturesApi
        .recent()
        .then((list) => !cancelled && setCaptures(list))
        .catch(() => {});
    load();
    const unlisten = listen(captureEvents.changed, load);
    return () => {
      cancelled = true;
      unlisten.then((stop) => stop());
    };
  }, []);
  return captures;
}
