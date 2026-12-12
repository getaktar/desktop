// Local transcripts (src-tauri/src/transcripts, the Mac repo's
// docs/local-transcripts.md): typed wrappers around their commands.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

export const transcriptEvents = {
  /** The setting, the model's download or a file's progress changed. */
  changed: "transcripts-changed",
} as const;

export interface TranscriptsState {
  /** This build and PC can transcribe; the setting is hidden otherwise. */
  available: boolean;
  enabled: boolean;
  language: string | null;
  modelReady: boolean;
  /** Bytes so far and in all, while the model downloads. */
  downloading: [number, number] | null;
  downloadError: string | null;
  /** Records waiting (null) or being transcribed (0 to 1), by id. */
  jobs: Record<string, number | null>;
  ffmpeg: boolean;
  /** Whisper code and the language's own name. */
  languages: [string, string][];
}

export interface Transcript {
  /** `[HH:MM:SS] text` per caption. */
  text: string;
  vtt: string;
  language: string | null;
  label: string | null;
  /** Each caption's time in seconds and its text. */
  cues: { start: number; end: number; text: string }[];
}

export const transcriptsApi = {
  state: () => invoke<TranscriptsState>("transcripts_state"),
  /** On downloads the model first; the setting is on once it's there. */
  setEnabled: (on: boolean) => invoke<void>("transcripts_set_enabled", { on }),
  cancelDownload: () => invoke<void>("transcripts_cancel_download"),
  removeModel: () => invoke<void>("transcripts_remove_model"),
  /** How many were queued. */
  transcribe: (ids: string[]) => invoke<number>("transcripts_transcribe", { ids }),
  cancel: (id: string) => invoke<void>("transcripts_cancel", { id }),
  read: (id: string) => invoke<Transcript>("transcript_read", { id }),
  saveAs: (id: string) => invoke<boolean>("transcript_save_as", { id }),
  /** Writes the lines fixed by hand (one per cue) back over the captions. */
  save: (id: string, texts: string[]) => invoke<Transcript>("transcript_save", { id, texts }),
  /** Export with any unsaved edits; false when the save panel was cancelled. */
  exportAs: (id: string, texts: string[] | null, format: "vtt" | "srt" | "txt") => invoke<boolean>("transcript_export", { id, texts, format }),
  remove: (id: string) => invoke<void>("transcript_remove", { id }),
};

/** Video or audio, as the app tells (`transcripts::is_media`). */
export function isMedia(mimeType: string, filename: string) {
  const type = mimeType.split(";")[0].trim().toLowerCase();
  if (type.startsWith("video/") || type.startsWith("audio/")) return true;
  if (type === "" || type === "application/octet-stream") {
    const extension = filename.split(".").pop()?.toLowerCase() ?? "";
    return ["mp4", "m4v", "mov", "webm", "mkv", "avi", "mpg", "mpeg", "3gp", "mp3", "m4a", "aac", "wav", "aif", "aiff", "caf", "flac", "ogg", "oga", "opus"].includes(extension);
  }
  return false;
}

/** The transcripts' state, kept current. */
export function useTranscripts() {
  const [state, setState] = useState<TranscriptsState | null>(null);
  useEffect(() => {
    let cancelled = false;
    const load = () =>
      transcriptsApi
        .state()
        .then((next) => !cancelled && setState(next))
        .catch(() => {});
    load();
    const unlisten = listen(transcriptEvents.changed, load);
    return () => {
      cancelled = true;
      unlisten.then((stop) => stop());
    };
  }, []);
  return state;
}
