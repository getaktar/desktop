// The Library's transcript actions (the Mac repo's docs/local-transcripts.md,
// "Flow" 5): Show Transcript (text with timestamps, Copy, Save As…),
// Transcribe and Remove Captions, and the row's "Transcribing…" line.

import { Button, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, ProgressBar, SearchBox, Spinner, Text } from "@fluentui/react-components";
import { CopyRegular } from "@fluentui/react-icons";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { useEffect, useMemo, useState } from "react";

import { api, errorMessage, type UploadRecord } from "../lib/api";
import type { Translate } from "../lib/i18n";
import { useI18n } from "../lib/i18n";
import { isMedia, transcriptsApi, type Transcript, type TranscriptsState } from "../lib/transcripts";
import type { MenuEntry } from "./Dialogs";

const SHOW_EVENT = "aktar-show-transcript";

/** Opens Show Transcript for a record (the host below shows it). */
export function showTranscript(record: UploadRecord) {
  window.dispatchEvent(new CustomEvent(SHOW_EVENT, { detail: { id: record.id, name: record.localFilename } }));
}

/** The menu entries for one record: Show Transcript and Remove Captions
 * when it has captions, Transcribe for a video or audio file while the
 * setting is on, Cancel while it's queued or running. */
export function transcriptMenu(record: UploadRecord, state: TranscriptsState | null, t: Translate): MenuEntry[] {
  if (!state) return [];
  const entries: MenuEntry[] = [];
  const job = Object.prototype.hasOwnProperty.call(state.jobs, record.id);
  if (record.transcriptKey) {
    entries.push({ label: t("Show Transcript"), onClick: () => showTranscript(record) });
  }
  if (job) {
    entries.push({ label: t("Cancel Transcription"), onClick: () => void transcriptsApi.cancel(record.id) });
  } else if (state.available && state.enabled && !record.encrypted && isMedia(record.mimeType, record.localFilename)) {
    entries.push({
      label: t("Transcribe"),
      onClick: () =>
        void transcriptsApi.transcribe([record.id]).catch((error) => message(errorMessage(error), { title: t("Transcribe"), kind: "error" })),
    });
  }
  if (record.transcriptKey) {
    entries.push({
      label: t("Remove Captions…"),
      destructive: true,
      onClick: async () => {
        const confirmed = await ask(t("The captions file is deleted from the bucket and the page no longer shows them. You can transcribe the file again later."), {
          title: t("Remove the captions?"),
          kind: "warning",
          okLabel: t("Remove Captions"),
          cancelLabel: t("Cancel"),
        });
        if (!confirmed) return;
        transcriptsApi.remove(record.id).catch((error) => message(errorMessage(error), { title: t("Couldn’t remove the captions"), kind: "error" }));
      },
    });
  }
  return entries;
}

/** "Transcribing…" with its progress, under a row being transcribed. */
export function TranscribingLine({ recordId, state }: { recordId: string; state: TranscriptsState | null }) {
  const { t } = useI18n();
  if (!state || !Object.prototype.hasOwnProperty.call(state.jobs, recordId)) return null;
  const progress = state.jobs[recordId];
  return (
    <span className="transcribing-line">
      <Text size={200} className="secondary">
        {progress === null ? t("Waiting to transcribe") : t("Transcribing…")}
      </Text>
      {progress !== null && <ProgressBar value={progress} thickness="medium" />}
    </span>
  );
}

/** Mounted once in the Library: the dialog Show Transcript opens. */
/** `[HH:MM:SS] text` lines as cues, the time shortened to `M:SS` (or
 * `H:MM:SS` past an hour). Lines without a time join the one before. */
export function transcriptCues(text: string) {
  const cues: { time: string; text: string }[] = [];
  for (const line of text.split("\n")) {
    const match = /^\[(\d+):(\d{2}):(\d{2})(?:[.,]\d+)?\]\s*(.*)$/.exec(line);
    if (match) {
      const [, hours, minutes, seconds, rest] = match;
      const time = Number(hours) > 0 ? `${Number(hours)}:${minutes}:${seconds}` : `${Number(minutes)}:${seconds}`;
      cues.push({ time, text: rest });
    } else if (line.trim()) {
      if (cues.length === 0) cues.push({ time: "", text: line.trim() });
      else cues[cues.length - 1].text += ` ${line.trim()}`;
    }
  }
  return cues;
}

/** The text with the search's matches marked. */
function highlighted(text: string, query: string) {
  if (!query) return text;
  const lower = text.toLocaleLowerCase();
  const needle = query.toLocaleLowerCase();
  const parts: React.ReactNode[] = [];
  let from = 0;
  for (let at = lower.indexOf(needle); at !== -1; at = lower.indexOf(needle, from)) {
    parts.push(text.slice(from, at), <mark key={at}>{text.slice(at, at + needle.length)}</mark>);
    from = at + needle.length;
  }
  parts.push(text.slice(from));
  return parts;
}

export function TranscriptDialogHost() {
  const { t } = useI18n();
  const [recordId, setRecordId] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [transcript, setTranscript] = useState<Transcript | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    const open = (event: Event) => {
      const { id, name } = (event as CustomEvent<{ id: string; name: string }>).detail;
      setRecordId(id);
      setName(name);
      setTranscript(null);
      setError(null);
      transcriptsApi
        .read(id)
        .then(setTranscript)
        .catch((failure) => setError(`${t("Couldn’t load the transcript")}\n${errorMessage(failure)}`));
    };
    window.addEventListener(SHOW_EVENT, open);
    return () => window.removeEventListener(SHOW_EVENT, open);
    // t changes with the language only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const [query, setQuery] = useState("");
  const cues = useMemo(() => transcriptCues(transcript?.text ?? ""), [transcript]);
  const close = () => {
    setRecordId(null);
    setQuery("");
  };
  return (
    <Dialog open={recordId !== null} onOpenChange={(_, data) => !data.open && close()}>
      <DialogSurface className="transcript-dialog">
        <DialogBody>
          <DialogTitle>
            {t("Transcript")}
            <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle">
              {[name, transcript?.label].filter(Boolean).join(" · ")}
            </Text>
          </DialogTitle>
          <DialogContent className="transcript-content">
            {error ? (
              <Text className="transcript-text">{error}</Text>
            ) : transcript ? (
              <>
                <SearchBox
                  className="transcript-search"
                  placeholder={t("Search transcript")}
                  value={query}
                  onChange={(_, data) => setQuery(data.value)}
                />
                <div className="transcript-cues selectable">
                  {cues
                    .filter((cue) => !query.trim() || cue.text.toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()))
                    .map((cue, index) => (
                      <div key={index} className="transcript-cue">
                        <span className="transcript-time">{cue.time}</span>
                        <span>{highlighted(cue.text, query.trim())}</span>
                      </div>
                    ))}
                </div>
                <Text size={200} className="secondary">
                  {t("Made on this device · nothing was sent anywhere.")}
                </Text>
              </>
            ) : (
              <Spinner size="small" />
            )}
          </DialogContent>
          <DialogActions>
            <Button icon={<CopyRegular />} disabled={!transcript} onClick={() => transcript && api.copyText(cues.map((cue) => cue.text).join("\n"))}>
              {t("Copy Text")}
            </Button>
            <Button
              disabled={!transcript || !recordId}
              onClick={() => recordId && void transcriptsApi.saveAs(recordId).catch((failure) => setError(errorMessage(failure)))}
            >
              {t("Save As…")}
            </Button>
            <Button appearance="primary" onClick={close}>
              {t("Done")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
