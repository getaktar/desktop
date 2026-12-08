// The Library's transcript actions (the Mac repo's docs/local-transcripts.md,
// "Flow" 5): Show Transcript (text with timestamps, Copy, Save As…),
// Transcribe and Remove Captions, and the row's "Transcribing…" line.

import { Button, Dialog, DialogActions, DialogBody, DialogContent, DialogSurface, DialogTitle, ProgressBar, Spinner, Text } from "@fluentui/react-components";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";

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

  const close = () => setRecordId(null);
  return (
    <Dialog open={recordId !== null} onOpenChange={(_, data) => !data.open && close()}>
      <DialogSurface className="transcript-dialog">
        <DialogBody>
          <DialogTitle>{t("Transcript of “{0}”", name)}</DialogTitle>
          {transcript?.label && (
            <Text size={200} className="secondary">
              {transcript.label}
            </Text>
          )}
          <DialogContent>
            {error ? (
              <Text className="transcript-text">{error}</Text>
            ) : transcript ? (
              <pre className="transcript-text selectable">{transcript.text}</pre>
            ) : (
              <Spinner size="small" />
            )}
          </DialogContent>
          <DialogActions>
            <Button disabled={!transcript} onClick={() => transcript && api.copyText(transcript.text)}>
              {t("Copy")}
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
