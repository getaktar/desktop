// The Library's transcript actions (the Mac repo's docs/local-transcripts.md,
// "Flow" 5): Show Transcript (text with timestamps, Copy, Save As…),
// Transcribe and Remove Captions, and the row's "Transcribing…" line.
// Show Transcript plays the file next to its lines: a time jumps there,
// a line can be fixed and saved back over the captions file.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  ProgressBar,
  SearchBox,
  Spinner,
  Text,
  Textarea,
} from "@fluentui/react-components";
import { ArrowDownloadRegular, CopyRegular, DismissRegular, MicRegular, VideoOffRegular, WarningRegular } from "@fluentui/react-icons";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState } from "react";

import { api, errorMessage, isLimitedKey, type UploadRecord } from "../lib/api";
import type { Translate } from "../lib/i18n";
import { useI18n } from "../lib/i18n";
import { isMedia, transcriptsApi, type Transcript, type TranscriptsState } from "../lib/transcripts";
import type { MenuEntry } from "./Dialogs";

const SHOW_EVENT = "aktar-show-transcript";

/** Opens Show Transcript for a record (the host below shows it). */
export function showTranscript(record: UploadRecord) {
  window.dispatchEvent(new CustomEvent(SHOW_EVENT, { detail: { record } }));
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

/** `M:SS`, or `H:MM:SS` past an hour. */
function clock(seconds: number) {
  const total = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = String(total % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${rest}` : `${minutes}:${rest}`;
}

/** The words of a line, the way the captions file compares them. */
const words = (text: string) => text.split(/\s+/).filter(Boolean).join(" ");

/** Mounted once in the Library: the dialog Show Transcript opens. */
export function TranscriptDialogHost() {
  const { t } = useI18n();
  const [record, setRecord] = useState<UploadRecord | null>(null);
  const [transcript, setTranscript] = useState<Transcript | null>(null);
  const [texts, setTexts] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [media, setMedia] = useState<string | null>(null);
  const [mediaFailed, setMediaFailed] = useState(false);
  const [time, setTime] = useState(0);
  const player = useRef<HTMLVideoElement & HTMLAudioElement>(null);
  const rows = useRef<Map<number, HTMLDivElement>>(new Map());

  useEffect(() => {
    const open = (event: Event) => {
      const next = (event as CustomEvent<{ record: UploadRecord }>).detail.record;
      setRecord(next);
      setTranscript(null);
      setTexts([]);
      setError(null);
      setSaveError(null);
      setMedia(null);
      setMediaFailed(false);
      setTime(0);
      transcriptsApi
        .read(next.id)
        .then((loaded) => {
          setTranscript(loaded);
          setTexts(loaded.cues.map((cue) => cue.text));
        })
        .catch((failure) => setError(`${t("Couldn’t load the transcript")}\n${errorMessage(failure)}`));
      // Presigned, straight to the bucket: playing it here counts nothing
      // on Aktar Edge and never uses up a download limit.
      api
        .recordPreviewLink(next.id)
        .catch(() => (isLimitedKey(next.objectKey) ? null : next.publicUrl))
        .then((url) => setMedia(url || null));
    };
    window.addEventListener(SHOW_EVENT, open);
    return () => window.removeEventListener(SHOW_EVENT, open);
    // t changes with the language only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const [query, setQuery] = useState("");
  const cues = transcript?.cues ?? [];
  const editCount = cues.filter((cue, index) => texts[index] !== undefined && words(texts[index]) !== words(cue.text)).length;
  const current = cues.findLastIndex((cue) => cue.start <= time && time < cue.end + 0.05);
  const video = record ? record.mimeType.startsWith("video/") || !record.mimeType.startsWith("audio/") : true;
  const duration = cues.length > 0 ? cues[cues.length - 1].end : 0;

  useEffect(() => {
    if (current < 0 || query.trim()) return;
    const row = rows.current.get(current);
    if (row && document.activeElement?.closest(".transcript-cue") !== row) row.scrollIntoView({ block: "nearest" });
  }, [current, query]);

  const seek = (seconds: number) => {
    const element = player.current;
    setTime(seconds);
    if (!element) return;
    element.currentTime = seconds;
    void element.play().catch(() => {});
  };
  const close = async () => {
    if (editCount > 0) {
      const discard = await ask(t("Close without saving your edits?"), { title: t("Transcript"), kind: "warning", okLabel: t("Discard"), cancelLabel: t("Keep Editing") });
      if (!discard) return;
    }
    player.current?.pause();
    setRecord(null);
    setQuery("");
  };
  const save = () => {
    if (!record) return;
    setSaving(true);
    setSaveError(null);
    transcriptsApi
      .save(record.id, texts)
      .then((saved) => {
        setTranscript(saved);
        setTexts(saved.cues.map((cue) => cue.text));
      })
      .catch((failure) => setSaveError(errorMessage(failure)))
      .finally(() => setSaving(false));
  };
  const exportAs = (format: "vtt" | "srt" | "txt") => {
    if (!record) return;
    void transcriptsApi.exportAs(record.id, editCount > 0 ? texts : null, format).catch((failure) => setSaveError(errorMessage(failure)));
  };
  const visible = cues.map((_, index) => index).filter((index) => !query.trim() || (texts[index] ?? "").toLocaleLowerCase().includes(query.trim().toLocaleLowerCase()));
  const note = [t("Share page shows them as captions"), editCount === 1 ? t("1 edit unsaved") : editCount > 1 ? t("{0} edits unsaved", editCount) : null].filter(Boolean).join(" · ");

  return (
    <Dialog open={record !== null} onOpenChange={(_, data) => !data.open && void close()}>
      <DialogSurface className="transcript-dialog">
        <DialogBody className="transcript-body">
          <DialogTitle
            action={
              <span className="transcript-actions">
                <Button icon={<CopyRegular />} disabled={!transcript} onClick={() => api.copyText(texts.map(words).filter(Boolean).join("\n"))}>
                  {t("Copy Text")}
                </Button>
                <Menu>
                  <MenuTrigger disableButtonEnhancement>
                    <Button icon={<ArrowDownloadRegular />} disabled={!transcript}>
                      {t("Export")}
                    </Button>
                  </MenuTrigger>
                  <MenuPopover>
                    <MenuList>
                      <MenuItem onClick={() => exportAs("vtt")}>{t("WebVTT (.vtt)…")}</MenuItem>
                      <MenuItem onClick={() => exportAs("srt")}>{t("SubRip (.srt)…")}</MenuItem>
                      <MenuItem onClick={() => exportAs("txt")}>{t("Text (.txt)…")}</MenuItem>
                    </MenuList>
                  </MenuPopover>
                </Menu>
                <Button appearance="primary" disabled={editCount === 0 || saving} onClick={save}>
                  {saving ? t("Saving…") : t("Save")}
                </Button>
                <Button appearance="subtle" icon={<DismissRegular />} aria-label={t("Close")} title={t("Close")} onClick={() => void close()} />
              </span>
            }
          >
            {t("Transcript")}
            <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle">
              {[record?.localFilename, duration > 0 ? clock(duration) : null, transcript?.label].filter(Boolean).join(" · ")}
            </Text>
          </DialogTitle>
          <DialogContent className="transcript-content">
            {error ? (
              <Text className="transcript-text">{error}</Text>
            ) : transcript ? (
              <div className="transcript-split">
                <div className="transcript-player">
                  {media && !mediaFailed ? (
                    video ? (
                      <video
                        ref={player}
                        src={media}
                        controls
                        preload="metadata"
                        onTimeUpdate={(event) => setTime(event.currentTarget.currentTime)}
                        onError={() => setMediaFailed(true)}
                      />
                    ) : (
                      <>
                        <MicRegular fontSize={40} className="transcript-audio-icon" />
                        <audio
                          ref={player}
                          src={media}
                          controls
                          preload="metadata"
                          onTimeUpdate={(event) => setTime(event.currentTarget.currentTime)}
                          onError={() => setMediaFailed(true)}
                        />
                      </>
                    )
                  ) : (
                    <span className="transcript-no-media">
                      <VideoOffRegular fontSize={36} />
                      <Text size={200}>{mediaFailed ? t("Preview unavailable") : ""}</Text>
                    </span>
                  )}
                  {video && current >= 0 && words(texts[current] ?? "") && <span className="transcript-caption">{texts[current]}</span>}
                </div>
                <div className="transcript-side">
                  <SearchBox className="transcript-search" placeholder={t("Search transcript")} value={query} onChange={(_, data) => setQuery(data.value)} />
                  <div className="transcript-cues">
                    {visible.map((index) => (
                      <div
                        key={index}
                        ref={(element) => {
                          if (element) rows.current.set(index, element);
                          else rows.current.delete(index);
                        }}
                        className={`transcript-cue ${index === current ? "transcript-cue-current" : ""}`}
                      >
                        <button type="button" className="transcript-time" title={t("Jump Here")} onClick={() => seek(cues[index].start)}>
                          {clock(cues[index].start)}
                        </button>
                        <Textarea
                          appearance="filled-lighter"
                          resize="none"
                          className="transcript-line"
                          aria-label={clock(cues[index].start)}
                          value={texts[index] ?? ""}
                          onChange={(_, data) => setTexts((current) => current.map((text, at) => (at === index ? data.value.replace(/\n/g, " ") : text)))}
                          rows={Math.max(1, Math.ceil((texts[index] ?? "").length / 52))}
                        />
                      </div>
                    ))}
                  </div>
                  <Text size={200} className="secondary">
                    {t("Made on this device · nothing was sent anywhere. Click a time to jump, click text to fix it.")}
                  </Text>
                </div>
              </div>
            ) : (
              <Spinner size="small" />
            )}
          </DialogContent>
          <DialogActions className="transcript-footer">
            {saveError && (
              <Text size={200} className="text-warning transcript-save-error">
                <WarningRegular /> {saveError}
              </Text>
            )}
            <Text size={200} className="secondary transcript-note">
              {transcript ? note : ""}
            </Text>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
