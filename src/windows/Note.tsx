import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Input,
  Select,
  Spinner,
  Text,
  Textarea,
  ToggleButton,
} from "@fluentui/react-components";
import { CheckmarkRegular, CopyRegular, SplitVerticalRegular } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { Markdown } from "../components/Markdown";
import { api, errorMessage, type SharedNote } from "../lib/api";
import { useDestinations, useFlag } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { emptyNote, loadNote, noteFilename, noteHasChanges, noteHasContent, saveNote, type NoteFormat } from "../lib/note";

const previewKey = "aktar-note-preview";

/** New Note (docs/share-pages.md in the Mac repo, part 9): Markdown or plain
 * text written here and shared as a text page. Sharing it again updates the
 * page at the same link. */
export default function Note() {
  const { t } = useI18n();
  const [destinations] = useDestinations();
  const [draft, setDraft] = useState(loadNote);
  /** The draft's upload, while its link can still be updated. */
  const [shared, setShared] = useState<SharedNote | null>(null);
  const [destinationId, setDestinationId] = useState("");
  const [showsPreview, setShowsPreview] = useState(() => localStorage.getItem(previewKey) !== "off");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  const [copied, flashCopied] = useFlag();

  useEffect(() => saveNote(draft), [draft]);
  useEffect(() => localStorage.setItem(previewKey, showsPreview ? "on" : "off"), [showsPreview]);
  useEffect(() => {
    if (draft.recordId) api.sharedNote(draft.recordId).then(setShared, () => setShared(null));
    else setShared(null);
  }, [draft.recordId]);

  const destination =
    destinations.find((candidate) => candidate.id === destinationId) ?? destinations.find((candidate) => candidate.isDefault) ?? destinations[0];
  const markdown = draft.format === "markdown";
  const canShare = !busy && destination !== undefined && noteHasChanges(draft);

  const share = async () => {
    if (!canShare) return;
    const sent = draft;
    setBusy(true);
    setError(null);
    try {
      const made = await api.shareNote({
        text: sent.text,
        filename: noteFilename(sent),
        destinationId: destination.id,
        recordId: shared?.recordId ?? null,
      });
      if (!made) return;
      setShared(made);
      setDraft((current) => ({ ...current, name: made.filename, recordId: made.recordId, sharedText: sent.text }));
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  const startNew = () => {
    setDraft(emptyNote(draft.format));
    setError(null);
    setAsking(false);
  };

  return (
    <div
      className="note-window"
      onKeyDown={(event) => {
        if (event.key === "Enter" && event.ctrlKey) {
          event.preventDefault();
          void share();
        }
      }}
    >
      <div className="note-bar">
        <Input
          className="grow"
          aria-label={t("Name")}
          value={draft.name}
          placeholder={noteFilename(draft)}
          disabled={shared !== null}
          title={shared ? t("A shared note keeps its name, so its link stays the same.") : undefined}
          onChange={(_, data) => setDraft({ ...draft, name: data.value })}
        />
        <Select
          aria-label={t("Format")}
          value={draft.format}
          disabled={shared !== null}
          onChange={(_, data) => setDraft({ ...draft, format: data.value as NoteFormat })}
        >
          <option value="markdown">Markdown</option>
          <option value="plain">{t("Plain Text")}</option>
        </Select>
        <ToggleButton icon={<SplitVerticalRegular />} checked={showsPreview && markdown} disabled={!markdown} onClick={() => setShowsPreview(!showsPreview)}>
          {t("Preview")}
        </ToggleButton>
      </div>
      <div className="note-body">
        <Textarea
          className={markdown ? "note-text" : "note-text note-plain"}
          aria-label={t("Text")}
          appearance="filled-lighter"
          autoFocus
          spellCheck={markdown}
          value={draft.text}
          onChange={(_, data) => setDraft({ ...draft, text: data.value })}
        />
        {showsPreview && markdown && (
          <div className="note-preview selectable" role="region" aria-label={t("Preview")}>
            <Markdown source={draft.text} />
          </div>
        )}
      </div>
      <div className="note-bar">
        {error ? (
          <Text className="note-status note-error selectable">{error}</Text>
        ) : shared ? (
          <Button
            className="note-status"
            appearance="subtle"
            icon={copied ? <CheckmarkRegular /> : <CopyRegular />}
            title={t("Copy Link")}
            onClick={() => {
              void api.copyText(shared.link);
              flashCopied();
            }}
          >
            <span className="note-link">{shared.link}</span>
          </Button>
        ) : (
          <span className="note-status" />
        )}
        {busy && <Spinner size="tiny" />}
        {!shared && destinations.length > 1 && (
          <Select aria-label={t("Destination")} value={destination?.id ?? ""} onChange={(_, data) => setDestinationId(data.value)}>
            {destinations.map((candidate) => (
              <option key={candidate.id} value={candidate.id}>
                {candidate.name}
              </option>
            ))}
          </Select>
        )}
        {(shared || noteHasContent(draft)) && (
          <Button disabled={busy} onClick={() => (noteHasChanges(draft) ? setAsking(true) : startNew())}>
            {t("New Note")}
          </Button>
        )}
        <Button appearance="primary" disabled={!canShare} onClick={share}>
          {shared ? t("Update") : t("Create Link")}
        </Button>
      </div>
      <Dialog open={asking} modalType="alert" onOpenChange={(_, data) => setAsking(data.open)}>
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{t("Start a new note?")}</DialogTitle>
            <DialogContent>{t("What you wrote since the note was last shared will be lost.")}</DialogContent>
            <DialogActions>
              <Button onClick={() => setAsking(false)}>{t("Cancel")}</Button>
              <Button appearance="primary" onClick={startNew}>
                {t("Discard Changes")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
    </div>
  );
}
