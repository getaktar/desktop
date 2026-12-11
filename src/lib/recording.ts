// Screen recording (src-tauri/src/recording, the Mac repo's
// docs/screen-recording.md): typed wrappers around its commands.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

import type { RecordingSettings } from "./api";

/** Emitted with a `RecordingStatus` whenever the recording changes. */
export const recordingEvent = "recording-changed";
/** To the effects window: a click, the pointer or a key (src-tauri/src/recording/tools.rs). */
export const recordingInputEvent = "recording-input";

export type RecordingEffect =
  | { kind: "click"; x: number; y: number; right: boolean }
  | { kind: "move"; x: number; y: number }
  | { kind: "key"; text: string; typed: boolean };

export const GIF_FRAME_RATES = [10, 15, 20, 25];
/** 0 is the video's own width. */
export const GIF_WIDTHS = [0, 1280, 960, 640, 480];

/** What this platform's recorder can do. */
export interface RecordingCapabilities {
  available: boolean;
  /** HEVC can be picked (Windows with Media Foundation's HEVC encoder). */
  hevc: boolean;
  /** "mp4", or "webm" on Linux without an H.264 encoder. */
  extension: string;
  frameRates: number[];
  /** A window can be recorded (not on Wayland). */
  windowMode: boolean;
  /** Linux without an H.264 encoder. */
  needsH264Encoder: boolean;
  /** Clicks, the cursor highlight and keystrokes can be shown (not on Wayland). */
  inputEvents: boolean;
  problem: string | null;
}

export interface Microphone {
  id: string;
  name: string;
}

export interface RecordingOptionsView {
  settings: RecordingSettings;
  capabilities: RecordingCapabilities;
  microphones: Microphone[];
}

export type RecordingState = "preparing" | "recording" | "paused" | "stopping" | "finished" | "failed";

export interface RecordingStatus {
  state: RecordingState;
  elapsedSeconds: number;
  /** `1:05`. */
  elapsed: string;
  maxSeconds: number | null;
  /** The app that started it through the local API. */
  requestedBy: string | null;
  microphone: boolean;
  microphoneMuted: boolean;
}

export type RecordingAction = "stop" | "pause" | "restart" | "cancel" | "mute" | "unmute";

export const recordingApi = {
  options: () => invoke<RecordingOptionsView>("recording_options"),
  set: (settings: RecordingSettings) => invoke<RecordingSettings>("recording_set", { settings }),
  status: () => invoke<RecordingStatus | null>("recording_status"),
  action: (action: RecordingAction) => invoke<void>("recording_action", { action }),
  /** The cameras' names, for the webcam bubble. */
  cameras: () => invoke<string[]>("recording_cameras"),
  /** The bubble was dragged: its nearest corner is kept. */
  webcamMoved: () => invoke<void>("recording_webcam_moved"),
  /** Record Screen: the overlay in record mode, or Stop when one runs. */
  toggle: () => invoke<void>("recording_toggle"),
};

/** The recording running now, kept up to date; null when there's none. */
export function useRecordingStatus() {
  const [status, setStatus] = useState<RecordingStatus | null>(null);
  useEffect(() => {
    let disposed = false;
    void recordingApi.status().then((loaded) => {
      if (!disposed) setStatus(loaded);
    });
    const unlisten = listen<RecordingStatus>(recordingEvent, (event) => {
      const next = event.payload;
      setStatus(next.state === "finished" || next.state === "failed" ? null : next);
    });
    return () => {
      disposed = true;
      void unlisten.then((stop) => stop());
    };
  }, []);
  return status;
}

/** `1:05` for a recording's length in seconds. */
export function videoLength(seconds: number) {
  const total = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = String(total % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}
