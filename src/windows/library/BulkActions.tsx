// Bulk actions (the Mac repo's docs/library.md, part 3): the confirmation
// that says up front what can't be done, the progress sheet with Cancel,
// the result sheet (Retry Failed, Copy Report), and the notice with Undo
// for 10 seconds. History and the bucket browser start them with `start`.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Dropdown,
  Field,
  MessageBar,
  MessageBarActions,
  MessageBarBody,
  Option,
  ProgressBar,
  Text,
} from "@fluentui/react-components";
import { DismissRegular } from "@fluentui/react-icons";
import { useCallback, useRef, useState, type ReactNode } from "react";

import { AlertDialog, ConfirmDialog, PromptDialog } from "../../components/Dialogs";
import { api, errorMessage, expiryRuleDurations } from "../../lib/api";
import { deleteMessage, durationLabel, formatBytes } from "../../lib/format";
import { useSettings, useTauriEvent } from "../../lib/hooks";
import { useI18n, type Translate } from "../../lib/i18n";
import { ownLinkSeenUsedUp } from "../../lib/ownLink";
import { splitWithoutUsedUp } from "../../lib/usedUp";
import {
  libraryApi,
  libraryEvents,
  newOperationId,
  type BulkProgress,
  type Report,
  type Split,
  type ZipItem,
} from "../../lib/library";

export type BulkFlow =
  | { kind: "temporaryLinks"; ids: string[]; seconds: number }
  | { kind: "zip"; ids: string[] }
  | { kind: "gallery"; ids: string[] }
  | { kind: "move"; ids: string[] }
  | { kind: "deleteAfter"; ids: string[]; days: number }
  | { kind: "delete"; ids: string[]; trash: boolean }
  | { kind: "bucketMove"; destinationId: string; keys: string[]; prefix: string }
  | { kind: "bucketZip"; destinationId: string; objects: { key: string; size: number }[]; prefix: string }
  | { kind: "bucketGallery"; destinationId: string; objects: { key: string; size: number }[] }
  | { kind: "bucketLinks"; destinationId: string; keys: string[]; seconds: number };

/** At most this many per remote action (docs/library.md, 3.0). */
export const MAX_REMOTE = 1000;

interface Notice {
  text: string;
  undo?: () => void;
}

interface Confirm {
  title: string;
  message: string;
  confirmLabel: string;
  destructive?: boolean;
  onConfirm: () => void;
}

interface Progress {
  operationId: string;
  title: string;
  done: number;
  total: number;
  bytes: number;
  totalBytes: number;
}

interface Result {
  title: string;
  report: Report;
  total: number;
  retry?: () => void;
  undo?: () => void;
}

interface GalleryAsk {
  hosts: [string, string, number][];
  hostId: string;
  days: number;
  run: (hostId: string, days: number | null) => void;
}

/** "Has a share page (2), On a custom uploader (1)" */
function reasonsText(split: Split) {
  return split.reasons.map((reason) => `${reason.message} (${reason.count})`).join(", ");
}

/** "3 of 14 can't be moved: ... Move the other 11?" for an action. */
function ineligibleLine(kind: BulkFlow["kind"], split: Split, t: Translate) {
  const excluded = split.ineligible.length;
  if (excluded === 0) return "";
  const total = excluded + split.eligible.length;
  const [n, m, reasons, rest] = [excluded, total, reasonsText(split), split.eligible.length];
  switch (kind) {
    case "move":
    case "bucketMove":
      return t("{0} of {1} can’t be moved: {2}. Move the other {3}?", n, m, reasons, rest);
    case "deleteAfter":
      return t("{0} of {1} can’t get this expiry: {2}. Change the other {3}?", n, m, reasons, rest);
    case "zip":
      return t("{0} of {1} can’t be downloaded: {2}. Download the other {3}?", n, m, reasons, rest);
    case "gallery":
      return t("{0} of {1} can’t be in a gallery: {2}. Use the other {3}?", n, m, reasons, rest);
    case "temporaryLinks":
      return t("{0} of {1} have no temporary link: {2}. Copy the other {3}?", n, m, reasons, rest);
    default:
      return t("{0} of {1} can’t be deleted: {2}. Delete the other {3}?", n, m, reasons, rest);
  }
}

export function useBulkActions() {
  const { t, locale } = useI18n();
  const [settings] = useSettings();
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [alert, setAlert] = useState<{ title: string; message: string } | null>(null);
  const [folderAsk, setFolderAsk] = useState<{ initial: string; run: (folder: string) => void } | null>(null);
  const [galleryAsk, setGalleryAsk] = useState<GalleryAsk | null>(null);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [result, setResult] = useState<Result | null>(null);
  const [notice, setNotice] = useState<Notice | null>(null);
  const noticeTimer = useRef<number | undefined>(undefined);
  const progressRef = useRef<Progress | null>(null);
  progressRef.current = progress;

  useTauriEvent<BulkProgress>(libraryEvents.bulkProgress, (event) => {
    const current = progressRef.current;
    if (!current || event.payload.operationId !== current.operationId) return;
    setProgress({ ...current, ...event.payload, total: event.payload.total || current.total, totalBytes: event.payload.totalBytes || current.totalBytes });
  });

  /** A short notice, with Undo, for 10 seconds. */
  const notify = useCallback((text: string, undo?: () => void) => {
    window.clearTimeout(noticeTimer.current);
    setNotice({ text, undo });
    noticeTimer.current = window.setTimeout(() => setNotice(null), 10_000);
  }, []);

  /** Runs a remote action with the progress sheet, then the notice or the
   * result sheet. */
  const runRemote = async (
    title: string,
    total: number,
    totalBytes: number,
    call: (operationId: string) => Promise<Report | null>,
    doneText: (count: number) => string,
    retry: (failedIds: string[]) => void,
  ) => {
    const operationId = newOperationId();
    setProgress({ operationId, title, done: 0, total, bytes: 0, totalBytes });
    let report: Report | null;
    try {
      report = await call(operationId);
    } catch (error) {
      setProgress(null);
      setAlert({ title: t("Something went wrong"), message: errorMessage(error) });
      return;
    }
    setProgress(null);
    if (!report) return;
    const finished = report;
    const undo = finished.undo
      ? () => {
          const steps = finished.undo;
          if (!steps) return;
          void runRemote(t("Undoing…"), finished.done.length, 0, (id) => libraryApi.undo(id, steps), () => t("Undone."), () => {});
        }
      : undefined;
    if (finished.failed.length === 0 && finished.notStarted.length === 0) {
      notify(doneText(finished.done.length), undo);
      return;
    }
    setResult({
      title,
      report: finished,
      total: finished.done.length + finished.failed.length + finished.notStarted.length,
      retry: finished.failed.length > 0 ? () => retry(finished.failed.map((failure) => failure.id)) : undefined,
      undo,
    });
  };

  /** Splits first; asks with what can't be done, or says nothing can. */
  const withSplit = async (
    kind: BulkFlow["kind"],
    split: Split,
    ask: { title: string; extra?: string; confirmLabel: string; destructive?: boolean; always: boolean },
    go: (eligible: string[]) => void,
  ) => {
    if (split.eligible.length === 0) {
      setAlert({ title: t("None of these can be used for this"), message: reasonsText(split) });
      return;
    }
    if (split.eligible.length > MAX_REMOTE) {
      setAlert({ title: t("Too many files"), message: t("Select at most {0} uploads for this.", MAX_REMOTE) });
      return;
    }
    const line = ineligibleLine(kind, split, t);
    if (!line && !ask.always) {
      go(split.eligible);
      return;
    }
    setConfirm({
      title: ask.title,
      message: [line, ask.extra].filter(Boolean).join("\n\n"),
      confirmLabel: ask.confirmLabel,
      destructive: ask.destructive,
      onConfirm: () => go(split.eligible),
    });
  };

  const start = async (flow: BulkFlow) => {
    try {
      switch (flow.kind) {
        case "temporaryLinks": {
          const split = await libraryApi.split("temporaryLinks", flow.ids);
          await withSplit(flow.kind, split, { title: t("Copy Temporary Links"), confirmLabel: t("Copy"), always: false }, (ids) =>
            void runRemote(
              t("Signing links…"),
              ids.length,
              0,
              (id) => libraryApi.temporaryLinks(id, ids, flow.seconds),
              (count) => (count === 1 ? t("Copied 1 temporary link.") : t("Copied {0} temporary links.", count)),
              (failed) => void start({ ...flow, ids: failed }),
            ),
          );
          break;
        }
        case "zip": {
          // A record whose own limited link is known to be used up has no
          // file left: skipped up front as Used up.
          const split = splitWithoutUsedUp(await libraryApi.split("zip", flow.ids), ownLinkSeenUsedUp, t("Used up"));
          await withSplit(flow.kind, split, { title: t("Download as ZIP"), confirmLabel: t("Download"), always: false }, (ids) =>
            void runRemote(
              t("Downloading…"),
              ids.length,
              split.bytes,
              (id) => libraryApi.zip(id, ids.map((record) => ({ kind: "record", id: record }) as ZipItem)),
              (count) => t("Saved {0} files to a ZIP.", count),
              (failed) => void start({ ...flow, ids: failed }),
            ),
          );
          break;
        }
        case "bucketZip": {
          const items: ZipItem[] = flow.objects.map((object) => ({
            kind: "object",
            destinationId: flow.destinationId,
            key: object.key,
            size: object.size,
            // The key relative to the folder the browser is in.
            name: object.key.startsWith(flow.prefix) ? object.key.slice(flow.prefix.length) : object.key,
          }));
          const total = flow.objects.reduce((sum, object) => sum + object.size, 0);
          void runRemote(
            t("Downloading…"),
            items.length,
            total,
            (id) => libraryApi.zip(id, items),
            (count) => t("Saved {0} files to a ZIP.", count),
            (failed) => void start({ ...flow, objects: flow.objects.filter((object) => failed.includes(object.key)) }),
          );
          break;
        }
        case "gallery": {
          const split = await libraryApi.split("gallery", flow.ids);
          const hosts = await libraryApi.galleryHosts(split.eligible);
          if (hosts.length === 0) {
            setAlert({ title: t("Share as Gallery"), message: t("A gallery page needs a destination that can store it.") });
            return;
          }
          await withSplit(flow.kind, split, { title: t("Share as Gallery"), confirmLabel: t("Continue"), always: false }, (ids) =>
            setGalleryAsk({
              hosts,
              hostId: hosts[0][0],
              days: 0,
              run: (hostId, days) => void shareGallery(() => libraryApi.shareGallery(ids, hostId, days)),
            }),
          );
          break;
        }
        case "bucketGallery":
          setGalleryAsk({
            hosts: [[flow.destinationId, "", flow.objects.length]],
            hostId: flow.destinationId,
            days: 0,
            run: (_, days) => void shareGallery(() => libraryApi.bucketShareGallery(flow.destinationId, flow.objects, days)),
          });
          break;
        case "move": {
          const split = await libraryApi.split("move", flow.ids);
          const go = (ids: string[]) =>
            setFolderAsk({
              initial: "",
              run: (folder) =>
                void runRemote(
                  t("Moving files…"),
                  ids.length,
                  0,
                  (id) => libraryApi.move(id, ids, folder),
                  (count) => t("Moved {0} files.", count),
                  (failed) => void start({ ...flow, ids: failed }),
                ),
            });
          await withSplit(
            flow.kind,
            split,
            { title: t("Move to Folder"), extra: t("Their links change. Old links stop working."), confirmLabel: t("Continue"), always: true },
            go,
          );
          break;
        }
        case "bucketMove": {
          const split = await libraryApi.bucketMoveSplit(flow.destinationId, flow.keys);
          await withSplit(
            flow.kind,
            split,
            { title: t("Move to Folder"), extra: t("Their links change. Old links stop working."), confirmLabel: t("Continue"), always: true },
            (keys) =>
              setFolderAsk({
                initial: flow.prefix,
                run: (folder) =>
                  void runRemote(
                    t("Moving files…"),
                    keys.length,
                    0,
                    (id) => libraryApi.bucketMoveMany(id, flow.destinationId, keys, folder),
                    (count) => t("Moved {0} files.", count),
                    (failed) => void start({ ...flow, keys: failed }),
                  ),
              }),
          );
          break;
        }
        case "bucketLinks": {
          // Limited keys get no temporary link (the backend skips them).
          const limited = flow.keys.filter((key) => key.startsWith("aktar-limited/")).length;
          const skipped = limited > 0 ? t("{0} ({1})", t("Download limit"), limited) : "";
          if (limited === flow.keys.length) {
            setAlert({ title: t("None of these can be used for this"), message: skipped });
            break;
          }
          const links = await libraryApi.bucketTemporaryLinks(flow.destinationId, flow.keys, flow.seconds);
          const count = links ? links.split("\n").length : 0;
          const copied = count === 1 ? t("Copied 1 temporary link.") : t("Copied {0} temporary links.", count);
          notify(skipped ? `${copied} ${skipped}` : copied);
          break;
        }
        case "deleteAfter": {
          const split = await libraryApi.split("deleteAfter", flow.ids, flow.days);
          const extra = [
            split.linksChange > 0 ? t("{0} of these move to an expiring folder, so their links change.", split.linksChange) : "",
            split.appMode > 0 ? t("{0} of these will be deleted by Aktar on this PC when it’s running, so they may stay a little longer.", split.appMode) : "",
          ]
            .filter(Boolean)
            .join("\n\n");
          await withSplit(
            flow.kind,
            split,
            {
              title: flow.days === 0 ? t("Keep these files?") : t("Delete these files after {0}?", durationLabel(flow.days, t)),
              extra,
              confirmLabel: t("Change"),
              always: true,
            },
            (ids) =>
              void runRemote(
                t("Changing expiry…"),
                ids.length,
                0,
                (id) => libraryApi.deleteAfter(id, ids, flow.days),
                (count) => t("Changed {0} files.", count),
                (failed) => void start({ ...flow, ids: failed }),
              ),
          );
          break;
        }
        case "delete": {
          const split = await libraryApi.split("delete", flow.ids);
          await withSplit(
            flow.kind,
            split,
            {
              title: t("Delete {0} files?", split.eligible.length),
              extra: deleteMessage(split.eligible.length, flow.trash, t),
              confirmLabel: t("Delete Remote Files"),
              destructive: true,
              always: true,
            },
            (ids) =>
              void runRemote(
                t("Deleting…"),
                ids.length,
                0,
                (id) => libraryApi.deleteRemote(id, ids),
                (count) => t("Deleted {0} files.", count),
                (failed) => void start({ ...flow, ids: failed }),
              ),
          );
          break;
        }
      }
    } catch (error) {
      setAlert({ title: t("Something went wrong"), message: errorMessage(error) });
    }
  };

  const shareGallery = async (make: () => Promise<{ link: string; leftOut: { name: string; reason: string }[] }>) => {
    const operationId = newOperationId();
    setProgress({ operationId, title: t("Making the gallery page…"), done: 0, total: 0, bytes: 0, totalBytes: 0 });
    try {
      const made = await make();
      setProgress(null);
      if (made.leftOut.length > 0) {
        setAlert({
          title: t("Gallery link copied."),
          message: [t("Left out:"), ...made.leftOut.map((failure) => `${failure.name}: ${failure.reason}`)].join("\n"),
        });
      } else {
        notify(t("Gallery link copied."));
      }
    } catch (error) {
      setProgress(null);
      setAlert({ title: t("Something went wrong"), message: errorMessage(error) });
    }
  };

  const copyReport = (report: Report) => {
    const lines = [...report.failed.map((failure) => `${failure.name}\t${failure.reason}`), ...report.notStarted.map((failure) => `${failure.name}\t${t("Not started")}`)];
    void api.copyText(lines.join("\n"));
  };

  const element: ReactNode = (
    <>
      <ConfirmDialog
        open={confirm !== null}
        title={confirm?.title ?? ""}
        message={confirm?.message || undefined}
        confirmLabel={confirm?.confirmLabel ?? ""}
        destructive={confirm?.destructive}
        onCancel={() => setConfirm(null)}
        onConfirm={() => {
          const pending = confirm;
          setConfirm(null);
          pending?.onConfirm();
        }}
      />
      <AlertDialog open={alert !== null} title={alert?.title ?? ""} message={alert?.message ?? ""} onClose={() => setAlert(null)} />
      <PromptDialog
        open={folderAsk !== null}
        title={t("Move to Folder")}
        message={t("The folder in each file’s destination; leave it empty for the top level.")}
        label={t("Folder")}
        initialValue={folderAsk?.initial ?? ""}
        confirmLabel={t("Move")}
        onCancel={() => setFolderAsk(null)}
        onConfirm={(folder) => {
          const pending = folderAsk;
          setFolderAsk(null);
          pending?.run(folder);
        }}
      />
      <GalleryDialog
        ask={galleryAsk}
        durations={galleryAsk ? expiryRuleDurations(settings, galleryAsk.hostId) : []}
        onChange={setGalleryAsk}
        onCancel={() => setGalleryAsk(null)}
        onConfirm={() => {
          const pending = galleryAsk;
          setGalleryAsk(null);
          pending?.run(pending.hostId, pending.days > 0 ? pending.days : null);
        }}
      />
      <Dialog open={progress !== null} modalType="alert">
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{progress?.title}</DialogTitle>
            <DialogContent className="dialog-stack">
              <ProgressBar
                value={
                  progress && progress.totalBytes > 0
                    ? progress.bytes / progress.totalBytes
                    : progress && progress.total > 0
                      ? progress.done / progress.total
                      : undefined
                }
              />
              {progress && progress.total > 0 && (
                <Text size={200} className="secondary">
                  {progress.totalBytes > 0
                    ? t("{0} of {1} · file {2} of {3}", formatBytes(progress.bytes, locale), formatBytes(progress.totalBytes, locale), progress.done, progress.total)
                    : t("{0} of {1}", progress.done, progress.total)}
                </Text>
              )}
            </DialogContent>
            <DialogActions>
              {progress && progress.total > 0 && (
                <Button appearance="secondary" onClick={() => progress && void libraryApi.cancel(progress.operationId)}>
                  {t("Cancel")}
                </Button>
              )}
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
      <Dialog open={result !== null} onOpenChange={(_, data) => !data.open && setResult(null)}>
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{result ? t("{0} of {1} done", result.report.done.length, result.total) : ""}</DialogTitle>
            <DialogContent className="dialog-stack">
              <div className="result-list selectable">
                {result?.report.failed.map((failure) => (
                  <div key={`f-${failure.id}`} className="result-row">
                    <Text weight="semibold" className="ellipsis">
                      {failure.name}
                    </Text>
                    <Text size={200} className="text-error">
                      {failure.reason}
                    </Text>
                  </div>
                ))}
                {result?.report.notStarted.map((failure) => (
                  <div key={`n-${failure.id}`} className="result-row">
                    <Text weight="semibold" className="ellipsis">
                      {failure.name}
                    </Text>
                    <Text size={200} className="secondary">
                      {t("Not started")}
                    </Text>
                  </div>
                ))}
              </div>
            </DialogContent>
            <DialogActions>
              {result && <Button onClick={() => copyReport(result.report)}>{t("Copy Report")}</Button>}
              {result?.undo && (
                <Button
                  onClick={() => {
                    const undo = result.undo;
                    setResult(null);
                    undo?.();
                  }}
                >
                  {t("Undo")}
                </Button>
              )}
              {result?.retry && (
                <Button
                  onClick={() => {
                    const retry = result.retry;
                    setResult(null);
                    retry?.();
                  }}
                >
                  {t("Retry Failed")}
                </Button>
              )}
              <Button appearance="primary" onClick={() => setResult(null)}>
                {t("Done")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
      {notice && (
        <div className="library-notice bulk-notice">
          <MessageBar intent="success">
            <MessageBarBody>{notice.text}</MessageBarBody>
            <MessageBarActions
              containerAction={<Button appearance="transparent" icon={<DismissRegular />} aria-label={t("Close")} onClick={() => setNotice(null)} />}
            >
              {notice.undo && (
                <Button
                  size="small"
                  onClick={() => {
                    const undo = notice.undo;
                    setNotice(null);
                    undo?.();
                  }}
                >
                  {t("Undo")}
                </Button>
              )}
            </MessageBarActions>
          </MessageBar>
        </div>
      )}
    </>
  );

  /** A message in the bulk actions' alert, e.g. "None of these can be used for this". */
  const showAlert = (title: string, message: string) => setAlert({ title, message });

  return { start, notify, alert: showAlert, element };
}

export type BulkActions = ReturnType<typeof useBulkActions>;

function GalleryDialog(props: {
  ask: GalleryAsk | null;
  durations: number[];
  onChange: (ask: GalleryAsk) => void;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useI18n();
  const ask = props.ask;
  const hostName = (id: string) => ask?.hosts.find((host) => host[0] === id)?.[1] ?? "";
  return (
    <Dialog open={ask !== null} onOpenChange={(_, data) => !data.open && props.onCancel()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Share as Gallery")}</DialogTitle>
          <DialogContent className="dialog-stack">
            <Text>{t("One page shows every file. Its link is copied.")}</Text>
            {ask && ask.hosts.length > 1 && (
              <Field label={t("Save the page to")}>
                <Dropdown
                  value={hostName(ask.hostId)}
                  selectedOptions={[ask.hostId]}
                  onOptionSelect={(_, data) => data.optionValue && props.onChange({ ...ask, hostId: data.optionValue, days: 0 })}
                >
                  {ask.hosts.map(([id, name, count]) => (
                    <Option key={id} value={id} text={name}>
                      {t("{0} ({1} files)", name, count)}
                    </Option>
                  ))}
                </Dropdown>
              </Field>
            )}
            {ask && props.durations.length > 0 && (
              <Field label={t("Delete after")}>
                <Dropdown
                  value={ask.days > 0 ? durationLabel(ask.days, t) : t("Never")}
                  selectedOptions={[String(ask.days)]}
                  onOptionSelect={(_, data) => props.onChange({ ...ask, days: Number(data.optionValue ?? 0) })}
                >
                  <Option value="0">{t("Never")}</Option>
                  {props.durations.map((days) => (
                    <Option key={days} value={String(days)}>
                      {durationLabel(days, t)}
                    </Option>
                  ))}
                </Dropdown>
              </Field>
            )}
          </DialogContent>
          <DialogActions>
            <Button appearance="secondary" onClick={props.onCancel}>
              {t("Cancel")}
            </Button>
            <Button appearance="primary" onClick={props.onConfirm}>
              {t("Share")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
