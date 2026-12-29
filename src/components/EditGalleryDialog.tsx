import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  MessageBar,
  MessageBarBody,
  Spinner,
  Text,
} from "@fluentui/react-components";
import { AddRegular, ArrowLeftRegular, ArrowRightRegular, DismissRegular, StarRegular } from "@fluentui/react-icons";
import { memo, useCallback, useEffect, useMemo, useState } from "react";

import { errorMessage, type UploadRecord } from "../lib/api";
import { formatBytes } from "../lib/format";
import { useGrowingCount, useHistory } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { libraryApi, type GalleryTarget } from "../lib/library";
import { Thumbnail } from "./FileVisuals";

/** A gallery holds at most this many files (bulk.rs MAX_GALLERY_FILES). */
const maxGalleryFiles = 200;

/** Moves the item at `from` to `to`. */
export function moved<T>(items: T[], from: number, to: number): T[] {
  if (from === to || from < 0 || to < 0 || from >= items.length || to >= items.length) return items;
  const next = [...items];
  const [item] = next.splice(from, 1);
  next.splice(to, 0, item);
  return next;
}

/** An upload in Add Uploads. */
const AddableRow = memo(function AddableRow({ record, picked, onPick }: { record: UploadRecord; picked: boolean; onPick: (id: string, on: boolean) => void }) {
  const { locale } = useI18n();
  return (
    <div className="row record-row gallery-edit-row">
      <Checkbox checked={picked} onChange={(_, data) => onPick(record.id, data.checked === true)} />
      <Thumbnail record={record} size={36} />
      <span className="row-text">
        <Text className="ellipsis">{record.localFilename}</Text>
        <Text size={200} className="secondary ellipsis">
          {formatBytes(record.byteSize, locale)}
        </Text>
      </span>
    </div>
  );
});

/** Edit Gallery… (docs/share-pages.md, part 7, "Edit a gallery"): the
 * gallery's files in order, Move Up/Down or drag, Remove, Add Uploads… of
 * the same destination, and Set as Cover (first: the page's image and
 * first tile). Save writes the page again at the same link. */
export function EditGalleryDialog({ target, onClose }: { target: GalleryTarget | null; onClose: () => void }) {
  const { t } = useI18n();
  const [records] = useHistory();
  const [ids, setIds] = useState<string[] | null>(null);
  const [candidates, setCandidates] = useState<string[]>([]);
  const [adding, setAdding] = useState(false);
  const [picked, setPicked] = useState<string[]>([]);
  const [dragged, setDragged] = useState<number | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setIds(null);
    setError(null);
    setAdding(false);
    setSaving(false);
    if (!target) return;
    let current = true;
    libraryApi
      .galleryEditLoad(target)
      .then((edit) => {
        if (!current) return;
        setIds(edit.memberIds);
        setCandidates(edit.candidateIds);
      })
      .catch((failure) => current && setError(errorMessage(failure)));
    return () => {
      current = false;
    };
  }, [target]);

  const isOpen = target !== null;
  const recordsById = useMemo(() => new Map(isOpen ? records.map((record) => [record.id, record]) : []), [isOpen, records]);
  const members = (ids ?? []).map((id) => ({ id, record: recordsById.get(id) }));
  const addable = useMemo(() => {
    if (!adding) return [];
    const there = new Set(ids);
    return candidates
      .filter((id) => !there.has(id))
      .map((id) => recordsById.get(id))
      .filter((record): record is UploadRecord => record !== undefined);
  }, [adding, ids, candidates, recordsById]);
  const { count, hasMore, end } = useGrowingCount(addable.length, 200, ".gallery-edit-list");
  const isPicked = useMemo(() => new Set(picked), [picked]);
  const pick = useCallback(
    (id: string, on: boolean) => setPicked((current) => (on ? [...current, id] : current.filter((other) => other !== id))),
    [],
  );

  const save = async () => {
    if (!target || !ids) return;
    setSaving(true);
    setError(null);
    try {
      await libraryApi.galleryEditSave(target, ids);
      onClose();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setSaving(false);
    }
  };

  const tile = (id: string, record: UploadRecord | undefined, index: number) => (
    <div
      key={id}
      className={`gallery-tile ${dragged === index ? "gallery-edit-dragged" : ""}`}
      title={record?.localFilename ?? t("Removed from history")}
      draggable
      onDragStart={(event) => {
        setDragged(index);
        event.dataTransfer.effectAllowed = "move";
      }}
      onDragOver={(event) => {
        if (dragged === null) return;
        event.preventDefault();
        if (dragged !== index) {
          setIds((current) => (current ? moved(current, dragged, index) : current));
          setDragged(index);
        }
      }}
      onDragEnd={() => setDragged(null)}
    >
      {record ? <Thumbnail record={record} size={104} /> : <div className="thumb thumb-icon" style={{ width: 104, height: 104 }} />}
      <span className="gallery-tile-number">{index + 1}</span>
      {index === 0 && <span className="gallery-tile-cover">{t("Cover")}</span>}
      <div className="gallery-tile-actions">
        <Button
          size="small"
          icon={<ArrowLeftRegular />}
          disabled={index === 0}
          aria-label={t("Move Left")}
          title={t("Move Left")}
          onClick={() => setIds((current) => (current ? moved(current, index, index - 1) : current))}
        />
        <Button
          size="small"
          icon={<StarRegular />}
          disabled={index === 0}
          aria-label={t("Set as Cover")}
          title={t("Set as Cover")}
          onClick={() => setIds((current) => (current ? moved(current, index, 0) : current))}
        />
        <Button
          size="small"
          icon={<DismissRegular />}
          aria-label={t("Remove")}
          title={t("Remove")}
          onClick={() => setIds((current) => (current ? current.filter((other) => other !== id) : current))}
        />
        <Button
          size="small"
          icon={<ArrowRightRegular />}
          disabled={index === members.length - 1}
          aria-label={t("Move Right")}
          title={t("Move Right")}
          onClick={() => setIds((current) => (current ? moved(current, index, index + 1) : current))}
        />
      </div>
    </div>
  );

  return (
    <Dialog open={target !== null} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className={adding ? "request-surface" : "request-surface gallery-surface"}>
        <DialogBody>
          <DialogTitle>{adding ? t("Add Uploads") : t("Edit Gallery")}</DialogTitle>
          <DialogContent className="request-content">
            {ids === null && !error ? (
              <Spinner />
            ) : adding ? (
              <div className="list gallery-edit-list">
                {addable.length === 0 && <Text className="secondary">{t("No other uploads of this destination can be added.")}</Text>}
                {addable.slice(0, count).map((record) => (
                  <AddableRow key={record.id} record={record} picked={isPicked.has(record.id)} onPick={pick} />
                ))}
                {hasMore && <div ref={end} aria-hidden />}
              </div>
            ) : (
              <>
                <Text size={200} weight="semibold" className="secondary">
                  {t("{0} items · drag to reorder", members.length)}
                </Text>
                <div className="gallery-grid">
                  {members.map(({ id, record }, index) => tile(id, record, index))}
                  <button
                    type="button"
                    className="gallery-add-tile"
                    disabled={members.length >= maxGalleryFiles}
                    onClick={() => {
                      setPicked([]);
                      setAdding(true);
                    }}
                  >
                    <AddRegular fontSize={20} />
                    {t("Add")}
                  </button>
                </div>
                {members.length === 0 && (
                  <Text size={200} className="secondary">
                    {t("With no files left, saving closes the gallery’s link.")}
                  </Text>
                )}
                <Text size={200} className="secondary">
                  {t("The first file is the cover: the page’s preview image and first tile. Saving keeps the link; a removed file stays uploaded.")}
                </Text>
              </>
            )}
            {error && (
              <MessageBar intent="error" layout="multiline">
                <MessageBarBody>{error}</MessageBarBody>
              </MessageBar>
            )}
          </DialogContent>
          <DialogActions>
            {adding ? (
              <>
                <Button appearance="secondary" onClick={() => setAdding(false)}>
                  {t("Cancel")}
                </Button>
                <Button
                  appearance="primary"
                  disabled={picked.length === 0}
                  onClick={() => {
                    setIds((current) => [...(current ?? []), ...picked].slice(0, maxGalleryFiles));
                    setAdding(false);
                  }}
                >
                  {t("Add")}
                </Button>
              </>
            ) : (
              <>
                <Button
                  disabled={ids === null || (ids?.length ?? 0) >= maxGalleryFiles}
                  onClick={() => {
                    setPicked([]);
                    setAdding(true);
                  }}
                >
                  {t("Add Uploads…")}
                </Button>
                <Button appearance="secondary" onClick={onClose}>
                  {t("Cancel")}
                </Button>
                <Button appearance="primary" disabled={ids === null || saving} icon={saving ? <Spinner size="tiny" /> : undefined} onClick={save}>
                  {t("Save")}
                </Button>
              </>
            )}
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
