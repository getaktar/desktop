import { Button, Menu, MenuItem, MenuList, MenuPopover, MenuTrigger, ProgressBar, Text } from "@fluentui/react-components";
import {
  AddRegular,
  ArrowClockwiseRegular,
  ArrowExportRegular,
  ArrowUpRegular,
  BroomRegular,
  ChevronRightRegular,
  ClockRegular,
  CopyRegular,
  FolderRegular,
  LinkDismissRegular,
  MailInboxArrowDownRegular,
  OpenRegular,
  SquareMultipleRegular,
  TrayItemAddRegular,
  WifiOffRegular,
} from "@fluentui/react-icons";
import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { FileIcon, ObjectThumbnail, ProviderIcon } from "../../components/FileVisuals";
import { api, errorMessage, hasKeys, type BucketListing, type BucketObject, type DestinationConfig, type FileRequest, type UploadRecord } from "../../lib/api";
import { destinationProviderName, folderDisplayName, formatBytes, formatDateTime, nameOfKey, resolvePublicUrl, shortDay, storageRootName } from "../../lib/format";
import { useActiveJobs, useFailedJobs } from "../../lib/hooks";
import { useI18n, type Translate } from "../../lib/i18n";
import { sameValue } from "../../lib/sharedValue";
import { libraryApi, type Group, type LibraryOverview } from "../../lib/library";
import { AlertDialog, ConfirmDialog } from "../../components/Dialogs";
import type { LinkHealthOverview } from "../../lib/linkHealth";
import { BucketCleanupDialog, cleanupAvailable, type CleanupFilters } from "./BucketCleanup";
import { kindGroup, kindGroupLabel, LayoutEmpty, LayoutHeader, startOfWeek, totalBytes, Visual, whenText, type KindGroup } from "./LayoutBits";
import type { LibraryLayout } from "./layouts";
import { MiddleText } from "../../components/MiddleText";
import { JobStatusLine } from "../../components/JobStatus";

export interface GlobalLayoutProps {
  layout: LibraryLayout;
  onLayout: (layout: LibraryLayout) => void;
  records: UploadRecord[];
  destinations: DestinationConfig[];
  overview: LibraryOverview;
  linkHealth: LinkHealthOverview;
  requests: FileRequest[];
  copy: (records: UploadRecord[]) => void;
  /** Those uploads, selected in History. */
  openUploads: (ids: string[]) => void;
  openBroken: () => void;
  openCollection: (collection: Group) => void;
  openRequests: () => void;
  newCollection: () => void;
  onUpload: () => void;
}

/** The layouts over the whole library rather than the History list. */
export function GlobalLayouts(props: GlobalLayoutProps) {
  switch (props.layout) {
    case "board":
      return <BoardLayout {...props} />;
    case "columns":
      return <ColumnsLayout {...props} />;
    case "collections":
      return <CollectionsLayout {...props} />;
    case "overview":
      return <OverviewLayout {...props} />;
    case "storage":
      return <StorageLayout {...props} />;
    default:
      return null;
  }
}

/** A short badge for a destination's service: R2, B2, DAV. */
function serviceBadge(destination: DestinationConfig) {
  switch (destination.preset) {
    case "cloudflareR2":
      return "R2";
    case "backblazeB2":
      return "B2";
    case "amazonS3":
      return "S3";
    case "webdav":
    case "nextcloud":
      return "DAV";
    case "sftp":
    case "scp":
      return "SSH";
    case "ftp":
    case "ftps":
      return "FTP";
    default:
      return null;
  }
}

function DestinationBadge({ destination }: { destination: DestinationConfig }) {
  const badge = serviceBadge(destination);
  return <span className="destination-badge">{badge ?? <ProviderIcon preset={destination.preset} size={16} />}</span>;
}

/** Each destination's uploads in this device's history. */
function useByDestination(records: UploadRecord[]) {
  return useMemo(() => {
    const map = new Map<string, UploadRecord[]>();
    for (const record of records) {
      const list = map.get(record.destinationId);
      if (list) list.push(record);
      else map.set(record.destinationId, [record]);
    }
    return map;
  }, [records]);
}

// MARK: - Copy and move to another destination

interface PendingCopy {
  records: UploadRecord[];
  destination: DestinationConfig;
  moving: boolean;
}

/** A copy or move reading its files back, one at a time; each one then
 * goes up as an upload job of its own (with its own progress). */
interface CopyProgress {
  destinationId: string;
  recordIds: string[];
  current: UploadRecord;
  done: number;
  total: number;
  moving: boolean;
}

/** "Copying…", or "Copying 2 of 3…" / "Moving 2 of 3…". */
function copyProgressText(progress: CopyProgress, t: Translate) {
  const position = progress.done + 1;
  if (progress.moving) return t("Moving {0} of {1}…", position, progress.total);
  return progress.total === 1 ? t("Copying…") : t("Copying {0} of {1}…", position, progress.total);
}

/** The Board's drag to another column and the Storage map's Move to:
 * asks first (links change), shows which file is being read back, then
 * reports what couldn't go. */
function useCopyTo(): { ask: (pending: PendingCopy) => void; dialogs: ReactNode; progress: CopyProgress | null } {
  const { t } = useI18n();
  const [pending, setPending] = useState<PendingCopy | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [progress, setProgress] = useState<CopyProgress | null>(null);
  const run = async (request: PendingCopy) => {
    const recordIds = request.records.map((record) => record.id);
    const failures: string[] = [];
    for (const [at, record] of request.records.entries()) {
      setProgress({ destinationId: request.destination.id, recordIds, current: record, done: at, total: request.records.length, moving: request.moving });
      try {
        const report = await libraryApi.copyTo([record.id], request.destination.id, request.moving);
        failures.push(...report.failed.map((failure) => `${failure.name}: ${failure.message}`));
      } catch (error) {
        failures.push(`${record.localFilename}: ${errorMessage(error)}`);
      }
    }
    setProgress(null);
    if (failures.length > 0) setProblem(failures.join("\n"));
  };
  const count = pending?.records.length ?? 0;
  const name = pending?.destination.name ?? "";
  const title = pending
    ? pending.moving
      ? count === 1
        ? t("Move “{0}” to {1}?", pending.records[0].localFilename, name)
        : t("Move {0} files to {1}?", count, name)
      : count === 1
        ? t("Copy “{0}” to {1}?", pending.records[0].localFilename, name)
        : t("Copy {0} files to {1}?", count, name)
    : "";
  const message = pending?.moving
    ? t("Aktar downloads each file, uploads it to {0}, then deletes the original once the new upload is done. Their links change.", name)
    : t("Aktar downloads the file and uploads it to {0} as a new upload with its own link. The original stays where it is.", name);
  return {
    ask: setPending,
    progress,
    dialogs: (
      <>
        <ConfirmDialog
          open={pending !== null}
          title={title}
          message={message}
          confirmLabel={pending?.moving ? t("Move") : t("Copy")}
          onCancel={() => setPending(null)}
          onConfirm={() => {
            if (pending) void run(pending);
            setPending(null);
          }}
        />
        <AlertDialog open={problem !== null} title={t("Some files couldn’t be copied")} message={problem ?? ""} onClose={() => setProblem(null)} />
      </>
    ),
  };
}

/** Starts dragging a Board card; dropped on another column, it asks to copy. */
function startBoardDrag(event: React.MouseEvent, record: UploadRecord, onDrop: (destinationId: string) => void) {
  if (event.button !== 0 || (event.target as HTMLElement).closest("button")) return;
  const origin = { x: event.clientX, y: event.clientY };
  let ghost: HTMLDivElement | null = null;
  const clear = () => document.querySelectorAll(".board-drop-target").forEach((element) => element.classList.remove("board-drop-target"));
  const columnAt = (x: number, y: number) => {
    const column = document.elementFromPoint(x, y)?.closest("[data-board-drop]") as HTMLElement | null;
    return column && column.dataset.boardDrop !== record.destinationId ? column : null;
  };
  const move = (moveEvent: MouseEvent) => {
    if (!ghost && Math.hypot(moveEvent.clientX - origin.x, moveEvent.clientY - origin.y) > 6) {
      ghost = document.createElement("div");
      ghost.className = "drag-ghost";
      ghost.textContent = record.localFilename;
      document.body.appendChild(ghost);
    }
    if (ghost) {
      ghost.style.left = `${moveEvent.clientX + 12}px`;
      ghost.style.top = `${moveEvent.clientY + 12}px`;
      clear();
      columnAt(moveEvent.clientX, moveEvent.clientY)?.classList.add("board-drop-target");
    }
  };
  const up = (upEvent: MouseEvent) => {
    window.removeEventListener("mousemove", move);
    window.removeEventListener("mouseup", up);
    clear();
    if (!ghost) return;
    ghost.remove();
    const target = columnAt(upEvent.clientX, upEvent.clientY)?.dataset.boardDrop;
    if (target) onDrop(target);
  };
  window.addEventListener("mousemove", move);
  window.addEventListener("mouseup", up);
}

// MARK: - Board

interface BoardCardActions {
  open: (record: UploadRecord) => void;
  copy: (record: UploadRecord) => void;
  dropOn: (record: UploadRecord, destinationId: string) => void;
}

interface BoardCardProps {
  record: UploadRecord;
  /** It's being copied to another destination. */
  isSource: boolean;
  /** Not read: "Today" is out of date when it changes. */
  today: string;
  actions: BoardCardActions;
}

const BoardCard = memo(
  function BoardCard({ record, isSource, actions }: BoardCardProps) {
    const { t, locale } = useI18n();
    return (
      <div
        className={isSource ? "board-card board-card-source" : "board-card"}
        role="button"
        tabIndex={0}
        title={record.encrypted ? t("Double-click to show it in History") : `${t("Double-click to show it in History")}\n${t("Drag to another destination to copy it there")}`}
        onDoubleClick={() => actions.open(record)}
        onMouseDown={record.encrypted ? undefined : (event) => startBoardDrag(event, record, (destinationId) => actions.dropOn(record, destinationId))}
      >
        <span className="board-thumb">
          <Visual record={record} />
        </span>
        <span className="board-card-text">
          <Text className="ellipsis" title={record.localFilename}>
            {record.localFilename}
          </Text>
          <Text size={200} className="secondary ellipsis">
            {formatBytes(record.byteSize, locale)} · {whenText(record.createdAt, locale, t)}
          </Text>
        </span>
        <Button
          size="small"
          appearance="subtle"
          className="board-copy"
          icon={<CopyRegular />}
          aria-label={t("Copy Link")}
          title={t("Copy Link")}
          onClick={() => actions.copy(record)}
        />
      </div>
    );
  },
  (before, after) =>
    before.isSource === after.isSource && before.today === after.today && before.actions === after.actions && sameValue(before.record, after.record),
);

function BoardLayout(props: GlobalLayoutProps) {
  const { t, locale } = useI18n();
  const jobs = useActiveJobs();
  const byDestination = useByDestination(props.records);
  const outbox = jobs.filter((job) => job.state.kind === "offline" || job.state.kind === "waiting");
  const largest = Math.max(1, ...props.destinations.map((destination) => totalBytes(byDestination.get(destination.id) ?? [])));
  const offline = jobs.some((job) => job.state.kind === "offline");
  const copying = useCopyTo();
  // What the cards call: always this render's, behind functions that stay
  // the same, so a step of an upload isn't a render of every card.
  const latest = useRef<BoardCardActions | null>(null);
  latest.current = {
    open: (record) => props.openUploads([record.id]),
    copy: (record) => props.copy([record]),
    dropOn: (record, destinationId) => {
      const destination = props.destinations.find((item) => item.id === destinationId);
      if (destination) copying.ask({ records: [record], destination, moving: false });
    },
  };
  const cardActions = useMemo<BoardCardActions>(
    () => ({
      open: (record) => latest.current?.open(record),
      copy: (record) => latest.current?.copy(record),
      dropOn: (record, destinationId) => latest.current?.dropOn(record, destinationId),
    }),
    [],
  );
  const today = new Date().toDateString();
  return (
    <div className="layout-main">
      <LayoutHeader
        title={t("Destinations")}
        subtitle={props.destinations.length > 1 ? t("Drag a file to another destination to copy it there") : t("Uploads in each destination")}
        layout={props.layout}
        onLayout={props.onLayout}
      />
      {copying.dialogs}
      <div className="board">
        {props.destinations.map((destination) => {
          const records = byDestination.get(destination.id) ?? [];
          const failed = jobs.filter((job) => job.destinationId === destination.id && job.state.kind === "failed");
          const sending = jobs.filter((job) => job.destinationId === destination.id && (job.state.kind === "uploading" || job.state.kind === "converting"));
          const reading = copying.progress?.destinationId === destination.id ? copying.progress : null;
          const bytes = totalBytes(records);
          return (
            <section key={destination.id} className="board-column" data-board-drop={destination.id}>
              <header className="board-column-header">
                <DestinationBadge destination={destination} />
                <span className="board-column-title">
                  <Text weight="semibold" className="ellipsis">
                    {destination.name}
                  </Text>
                  <Text size={200} className="secondary ellipsis">
                    {destinationProviderName(destination, t)} · {storageRootName(destination)}
                  </Text>
                </span>
                <Text size={200} className="secondary">
                  {records.length}
                </Text>
              </header>
              <div className="usage-bar">
                <span style={{ width: `${Math.max(2, (bytes / largest) * 100)}%` }} />
              </div>
              <Text size={200} className="secondary">
                {t("{0} in history", formatBytes(bytes, locale))}
              </Text>
              <div className="board-cards">
                {reading && (
                  <div className="board-card board-card-busy" aria-live="polite">
                    <span className="board-thumb">
                      <Visual record={reading.current} />
                    </span>
                    <span className="board-card-text">
                      <Text className="middle-host">
                        <MiddleText text={reading.current.localFilename} />
                      </Text>
                      <ProgressBar thickness="medium" />
                      <Text size={200} className="secondary ellipsis">
                        {copyProgressText(reading, t)}
                      </Text>
                    </span>
                  </div>
                )}
                {sending.map((job) => (
                  <div key={job.id} className="board-card board-card-busy">
                    <span className="board-thumb">
                      <div className="visual">
                        <div className="visual-file">
                          <FileIcon filename={job.filename} size={22} />
                        </div>
                      </div>
                    </span>
                    <span className="board-card-text">
                      <Text className="middle-host">
                        <MiddleText text={job.filename} />
                      </Text>
                      <ProgressBar thickness="medium" value={job.state.kind === "uploading" || job.state.kind === "converting" ? job.state.progress || undefined : undefined} />
                      <JobStatusLine job={job} size={200} />
                      {!job.downloading && job.state.kind === "uploading" && !job.state.resuming && !job.linkCopied && (
                        <Text size={200} className="secondary">
                          {t("Uploading…")}
                        </Text>
                      )}
                    </span>
                  </div>
                ))}
                {failed.map((job) => (
                  <div key={job.id} className="board-card">
                    <span className="board-thumb">
                      <div className="visual">
                        <div className="visual-file">
                          <FileIcon filename={job.filename} size={22} />
                        </div>
                      </div>
                    </span>
                    <span className="board-card-text">
                      <Text className="middle-host">
                  <MiddleText text={job.filename} />
                </Text>
                      <Text size={200} className="text-error ellipsis">
                        {t("Failed")} · {job.state.kind === "failed" ? job.state.message : ""}
                      </Text>
                    </span>
                    <Button size="small" appearance="subtle" icon={<ArrowClockwiseRegular />} aria-label={t("Retry")} title={t("Retry")} onClick={() => api.retryJob(job.id)} />
                  </div>
                ))}
                {records.length === 0 && failed.length === 0 && sending.length === 0 && !reading && (
                  <LayoutEmpty icon={<TrayItemAddRegular fontSize={24} />} title={t("{0} is empty", destination.name)} text={t("Nothing uploaded here from this device yet")} />
                )}
                {records.slice(0, 60).map((record) => (
                  <BoardCard key={record.id} record={record} isSource={!!copying.progress?.recordIds.includes(record.id)} today={today} actions={cardActions} />
                ))}
                {records.length > 60 && (
                  <Button appearance="subtle" onClick={() => props.openUploads(records.map((record) => record.id))}>
                    {t("Show All {0}", records.length)}
                  </Button>
                )}
              </div>
            </section>
          );
        })}
        <section className="board-column board-outbox">
          <header className="board-column-header">
            <span className="destination-badge">
              <ClockRegular fontSize={16} />
            </span>
            <span className="board-column-title">
              <Text weight="semibold">{t("Outbox")}</Text>
              <Text size={200} className="secondary ellipsis">
                {t("Uploads when you’re online")}
              </Text>
            </span>
            <Text size={200} className="secondary">
              {outbox.length}
            </Text>
          </header>
          <div className="usage-bar" />
          <Text size={200} className="secondary">
            {t("Links already copied")}
          </Text>
          {offline && (
            <Text size={200} className="text-warning board-offline">
              <WifiOffRegular /> {t("Offline")}
            </Text>
          )}
          <div className="board-cards">
            {outbox.length === 0 && <LayoutEmpty icon={<TrayItemAddRegular fontSize={24} />} title={t("Nothing waiting")} text={t("Uploads made offline wait here")} />}
            {outbox.map((job) => (
              <div key={job.id} className="board-card">
                <span className="board-thumb">
                  <div className="visual">
                    <div className="visual-file">
                      <FileIcon filename={job.filename} size={22} />
                    </div>
                  </div>
                </span>
                <span className="board-card-text">
                  <Text className="middle-host">
                  <MiddleText text={job.filename} />
                </Text>
                  <Text size={200} className="secondary ellipsis">
                    {job.destinationName} · {t("waiting")}
                  </Text>
                </span>
              </div>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}

// MARK: - Columns

interface ColumnState {
  prefix: string;
  listing: BucketListing | null;
  error: string | null;
}

function ColumnsLayout(props: GlobalLayoutProps) {
  const { t, locale } = useI18n();
  const browsable = props.destinations.filter((destination) => hasKeys(destination) && destination.capabilities?.list !== false);
  const [destinationId, setDestinationId] = useState<string | null>(browsable[0]?.id ?? null);
  const [columns, setColumns] = useState<ColumnState[]>([]);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const destination = browsable.find((candidate) => candidate.id === destinationId) ?? null;

  const load = (index: number, prefix: string) => {
    if (!destination) return;
    setColumns((current) => [...current.slice(0, index), { prefix, listing: null, error: null }]);
    api
      .listObjects(destination.id, prefix, null, false)
      .then((listing) =>
        setColumns((current) => current.map((column, at) => (at === index && column.prefix === prefix ? { ...column, listing } : column))),
      )
      .catch((error) =>
        setColumns((current) => current.map((column, at) => (at === index && column.prefix === prefix ? { ...column, error: errorMessage(error) } : column))),
      );
  };

  useEffect(() => {
    setSelectedKey(null);
    if (destination) load(0, "");
    else setColumns([]);
  }, [destination?.id]);

  const selectedObject = (() => {
    if (!selectedKey) return null;
    for (const column of columns) {
      const found = column.listing?.objects.find((object) => object.key === selectedKey);
      if (found) return found;
    }
    return null;
  })();
  const last = columns[columns.length - 1];
  const folderObjects = selectedKey ? columns.find((column) => column.listing?.objects.some((object) => object.key === selectedKey))?.listing : last?.listing;
  const path = [destination ? storageRootName(destination) : "", ...(columns.length > 1 ? columns[columns.length - 1].prefix.split("/").filter(Boolean) : []), ...(selectedObject ? [nameOfKey(selectedObject.key)] : [])];
  const linkFor = (object: BucketObject) => (destination?.publicBaseURL ? resolvePublicUrl(destination.publicBaseURL, object.key) : null);
  const matching = selectedObject ? props.records.find((record) => record.destinationId === destination?.id && record.objectKey === selectedObject.key) : undefined;

  return (
    <div className="layout-main">
      <LayoutHeader title={t("Buckets")} subtitle={t("Browse what’s actually in storage")} layout={props.layout} onLayout={props.onLayout} />
      {browsable.length === 0 ? (
        <LayoutEmpty icon={<FolderRegular fontSize={28} />} title={t("No storage to browse")} text={t("Add a destination with keys to browse its files")} />
      ) : (
        <div className="columns-browser">
          <div className="miller">
            <div className="miller-column">
              {browsable.map((candidate) => (
                <button
                  type="button"
                  key={candidate.id}
                  className={`miller-item ${candidate.id === destinationId ? "miller-item-selected" : ""}`}
                  onClick={() => setDestinationId(candidate.id)}
                >
                  <ProviderIcon preset={candidate.preset} size={16} />
                  <span className="ellipsis">{candidate.name}</span>
                  <ChevronRightRegular className="miller-chevron" />
                </button>
              ))}
            </div>
            {columns.map((column, index) => (
              <div key={`${index}-${column.prefix}`} className="miller-column">
                {column.error ? (
                  <div className="miller-error">
                    <Text size={200} className="text-error">
                      {t("{0} can’t be listed", destination?.name ?? "")}
                    </Text>
                    <Text size={200} className="secondary">
                      {column.error}
                    </Text>
                    <Button size="small" onClick={() => load(index, column.prefix)}>
                      {t("Retry")}
                    </Button>
                  </div>
                ) : !column.listing ? (
                  <div className="miller-skeleton" aria-busy>
                    {Array.from({ length: 6 }, (_, at) => (
                      <span key={at} className="skeleton-line" />
                    ))}
                  </div>
                ) : column.listing.folders.length + column.listing.objects.length === 0 ? (
                  <LayoutEmpty icon={<FolderRegular fontSize={24} />} title={t("This folder is empty")} text={`${storageRootName(destination!)} / ${column.prefix}`} />
                ) : (
                  <>
                    {column.listing.folders.map((folder) => (
                      <button
                        type="button"
                        key={folder}
                        className={`miller-item ${columns[index + 1]?.prefix === folder ? "miller-item-selected" : ""}`}
                        onClick={() => {
                          setSelectedKey(null);
                          load(index + 1, folder);
                        }}
                      >
                        <FolderRegular fontSize={16} />
                        <span className="ellipsis">{folderDisplayName(folder)}</span>
                        <ChevronRightRegular className="miller-chevron" />
                      </button>
                    ))}
                    {column.listing.objects.map((object) => (
                      <button
                        type="button"
                        key={object.key}
                        className={`miller-item ${selectedKey === object.key ? "miller-item-selected" : ""}`}
                        onClick={() => {
                          setColumns((current) => current.slice(0, index + 1));
                          setSelectedKey(object.key);
                        }}
                      >
                        <FileIcon filename={object.key} size={16} />
                        <span className="ellipsis">{nameOfKey(object.key)}</span>
                      </button>
                    ))}
                  </>
                )}
              </div>
            ))}
          </div>
          <aside className="miller-preview">
            {selectedObject && destination ? (
              <>
                <div className="miller-preview-image">
                  <ObjectThumbnail destinationId={destination.id} object={selectedObject} size={220} />
                </div>
                <Text weight="semibold" size={400} className="ellipsis">
                  {nameOfKey(selectedObject.key)}
                </Text>
                {matching && matching.localFilename !== nameOfKey(selectedObject.key) && (
                  <Text size={200} className="secondary">
                    {t("Uploaded as {0}", matching.localFilename)}
                  </Text>
                )}
                <dl className="inspector-facts">
                  <dt>{t("Size")}</dt>
                  <dd className="mono">{formatBytes(selectedObject.size, locale)}</dd>
                  <dt>{t("Modified")}</dt>
                  <dd className="mono">{selectedObject.lastModified ? formatDateTime(selectedObject.lastModified, locale) : ""}</dd>
                  <dt>{t("Key")}</dt>
                  <dd className="mono ellipsis" title={selectedObject.key}>
                    {selectedObject.key}
                  </dd>
                </dl>
                <div className="inspector-actions">
                  {linkFor(selectedObject) && (
                    <Button appearance="primary" icon={<CopyRegular />} onClick={() => api.copyText(linkFor(selectedObject)!)}>
                      {t("Copy Link")}
                    </Button>
                  )}
                  {linkFor(selectedObject) && (
                    <Button icon={<OpenRegular />} onClick={() => api.openUrl(linkFor(selectedObject)!)}>
                      {t("Open in Browser")}
                    </Button>
                  )}
                </div>
              </>
            ) : (
              <Text size={200} className="secondary miller-preview-none">
                {t("Select a file to see it here")}
              </Text>
            )}
          </aside>
        </div>
      )}
      {destination && (
        <footer className="path-bar">
          <span className="path-bar-path ellipsis">{path.filter(Boolean).join(" › ")}</span>
          {folderObjects && (
            <Text size={200} className="secondary">
              {folderObjects.objects.length === 1 ? t("1 object") : t("{0} objects", folderObjects.objects.length)} · {formatBytes(folderObjects.objects.reduce((sum, object) => sum + object.size, 0), locale)}
            </Text>
          )}
        </footer>
      )}
    </div>
  );
}

// MARK: - Collections

function CollectionsLayout(props: GlobalLayoutProps) {
  const { t, locale } = useI18n();
  const collections = props.overview.collections;
  const members = useMemo(() => {
    const map = new Map<string, UploadRecord[]>();
    for (const record of props.records) {
      for (const id of record.collectionIds ?? []) {
        const list = map.get(id);
        if (list) list.push(record);
        else map.set(id, [record]);
      }
    }
    return map;
  }, [props.records]);
  /** A gallery shared from exactly a collection's uploads. */
  const shared = (ids: string[]) =>
    props.overview.galleries.some((gallery) => !gallery.closed && gallery.memberIds.length === ids.length && gallery.memberIds.every((id) => ids.includes(id)));
  return (
    <div className="layout-main">
      <LayoutHeader
        title={t("Collections")}
        subtitle={collections.length > 0 ? t("{0} collections · drag uploads onto one in the sidebar", collections.length) : undefined}
        layout={props.layout}
        onLayout={props.onLayout}
      />
      <div className="layout-scroll">
        {collections.length === 0 ? (
          <LayoutEmpty
            icon={<SquareMultipleRegular fontSize={28} />}
            title={t("No collections yet")}
            text={t("Group uploads without moving them")}
            action={{ label: t("New Collection"), onClick: props.newCollection }}
          />
        ) : (
          <div className="collection-cards">
            {collections.map((collection) => {
              const records = members.get(collection.id) ?? [];
              const cover = records.slice(0, 3);
              return (
                <button type="button" key={collection.id} className="collection-card" data-collection-drop={collection.id} onClick={() => props.openCollection(collection)}>
                  <div className={`collection-cover collection-cover-${Math.max(1, cover.length)}`}>
                    {cover.length === 0 ? (
                      <div className="collection-cover-empty">
                        <SquareMultipleRegular fontSize={28} />
                      </div>
                    ) : (
                      cover.map((record) => (
                        <span key={record.id} className="collection-cover-cell">
                          <Visual record={record} />
                        </span>
                      ))
                    )}
                    {records.length > 0 && shared(records.map((record) => record.id)) && <span className="collection-badge">{t("Shared gallery")}</span>}
                  </div>
                  <Text weight="semibold" className="ellipsis">
                    {collection.name}
                  </Text>
                  <Text size={200} className="secondary">
                    {collection.count === 1 ? t("1 file") : t("{0} files", collection.count)} · {shortDay(collection.updatedAt, locale, t)}
                  </Text>
                </button>
              );
            })}
            <button type="button" className="collection-card collection-new" onClick={props.newCollection}>
              <AddRegular fontSize={28} />
              <Text>{t("New Collection")}</Text>
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

// MARK: - Overview

function mostlyText(records: UploadRecord[], t: Translate) {
  const sizes = new Map<KindGroup, number>();
  for (const record of records) sizes.set(kindGroup(record), (sizes.get(kindGroup(record)) ?? 0) + record.byteSize);
  const top = [...sizes.entries()].sort((a, b) => b[1] - a[1])[0];
  if (!top) return "";
  switch (top[0]) {
    case "videos":
      return t("Mostly video");
    case "images":
      return t("Mostly images");
    case "docs":
      return t("Mostly documents");
    case "archives":
      return t("Mostly archives");
    default:
      return t("Mostly other files");
  }
}

function OverviewLayout(props: GlobalLayoutProps) {
  const { t, locale } = useI18n();
  const weekStart = startOfWeek(Date.now());
  const lastWeekStart = weekStart - 7 * 86_400_000;
  const thisWeek = props.records.filter((record) => record.createdAt >= weekStart);
  const lastWeek = props.records.filter((record) => record.createdAt >= lastWeekStart && record.createdAt < weekStart);
  const difference = thisWeek.length - lastWeek.length;
  const failed = useFailedJobs();
  const broken = props.records.filter((record) => props.linkHealth.entries[record.id]?.broken);
  const byDestination = useByDestination(props.records);
  const largest = Math.max(1, ...props.destinations.map((destination) => totalBytes(byDestination.get(destination.id) ?? [])));
  const openRequests = props.requests.filter((request) => !request.closedAt && new Date(request.expiresAt).getTime() > Date.now());

  if (props.records.length === 0) {
    return (
      <div className="layout-main">
        <LayoutHeader title={t("Overview")} layout={props.layout} onLayout={props.onLayout} />
        <LayoutEmpty
          icon={<TrayItemAddRegular fontSize={28} />}
          title={t("Not enough history")}
          text={t("Shows up after your first uploads")}
          action={{ label: t("Upload Files…"), onClick: props.onUpload, primary: true }}
        />
      </div>
    );
  }

  return (
    <div className="layout-main">
      <LayoutHeader
        title={t("Overview")}
        subtitle={new Intl.DateTimeFormat(locale, { weekday: "long", day: "numeric", month: "long" }).format(new Date())}
        layout={props.layout}
        onLayout={props.onLayout}
      />
      <div className="layout-scroll overview">
        <div className="overview-stats">
          <div className="overview-card">
            <Text size={200} className="secondary">
              {t("Uploads this week")}
            </Text>
            <Text size={800} weight="semibold">
              {thisWeek.length}
            </Text>
            <Text size={200} className="secondary">
              {difference === 0 ? t("Same as last week") : difference > 0 ? (
                <>
                  <ArrowUpRegular /> {t("{0} more than last week", difference)}
                </>
              ) : (
                t("{0} fewer than last week", -difference)
              )}
            </Text>
          </div>
          <div className="overview-card">
            <Text size={200} className="secondary">
              {t("Data uploaded")}
            </Text>
            <Text size={800} weight="semibold">
              {formatBytes(totalBytes(thisWeek), locale)}
            </Text>
            <Text size={200} className="secondary">
              {thisWeek.length > 0 ? mostlyText(thisWeek, t) : t("This week")}
            </Text>
          </div>
          <div className="overview-card">
            <Text size={200} className="secondary">
              {t("In history")}
            </Text>
            <Text size={800} weight="semibold">
              {props.records.length}
            </Text>
            <Text size={200} className="secondary">
              {formatBytes(totalBytes(props.records), locale)} · {t("{0} destinations", byDestination.size)}
            </Text>
          </div>
        </div>
        <div className="overview-row">
          <section className="overview-card overview-wide">
            <Text weight="semibold">{t("Recent")}</Text>
            <div className="overview-recent">
              {props.records.slice(0, 6).map((record) => (
                <button type="button" key={record.id} className="overview-recent-item" title={record.localFilename} onClick={() => props.openUploads([record.id])}>
                  <Visual record={record} />
                </button>
              ))}
            </div>
          </section>
          <section className="overview-card">
            <Text weight="semibold">{t("Needs attention")}</Text>
            {failed.length === 0 && broken.length === 0 && (
              <Text size={200} className="secondary">
                {t("Nothing needs attention.")}
              </Text>
            )}
            {failed.slice(0, 4).map((job) => (
              <div key={job.id} className="attention-row">
                <FileIcon filename={job.filename} size={20} />
                <span className="attention-text">
                  <Text className="middle-host">
                  <MiddleText text={job.filename} />
                </Text>
                  <Text size={200} className="text-error ellipsis">
                    {t("Failed")} · {job.state.kind === "failed" ? job.state.message : ""}
                  </Text>
                </span>
                <Button size="small" icon={<ArrowClockwiseRegular />} onClick={() => api.retryJob(job.id)}>
                  {t("Retry")}
                </Button>
              </div>
            ))}
            {broken.length > 0 && (
              <div className="attention-row">
                <LinkDismissRegular fontSize={20} className="text-warning" />
                <span className="attention-text">
                  <Text>{broken.length === 1 ? t("1 broken link") : t("{0} broken links", broken.length)}</Text>
                  <Text size={200} className="secondary ellipsis">
                    {broken
                      .slice(0, 2)
                      .map((record) => record.localFilename)
                      .join(", ")}
                  </Text>
                </span>
                <Button size="small" onClick={props.openBroken}>
                  {t("Show")}
                </Button>
              </div>
            )}
          </section>
        </div>
        <div className="overview-row">
          <section className="overview-card overview-wide">
            <Text weight="semibold">{t("Storage")}</Text>
            {props.destinations
              .filter((destination) => byDestination.has(destination.id))
              .map((destination) => {
                const bytes = totalBytes(byDestination.get(destination.id) ?? []);
                return (
                  <div key={destination.id} className="storage-row">
                    <Text className="ellipsis">{destination.name}</Text>
                    <div className="usage-bar">
                      <span style={{ width: `${Math.max(2, (bytes / largest) * 100)}%` }} />
                    </div>
                    <Text size={200} className="secondary">
                      {formatBytes(bytes, locale)}
                    </Text>
                  </div>
                );
              })}
            <Text size={200} className="secondary">
              {t("Sizes from this device’s history")}
            </Text>
          </section>
          <section className="overview-card">
            <Text weight="semibold">{t("Requests")}</Text>
            {openRequests.length === 0 ? (
              <Text size={200} className="secondary">
                {t("No open requests.")}
              </Text>
            ) : (
              openRequests.slice(0, 5).map((request) => (
                <button type="button" key={request.id} className="request-row" onClick={props.openRequests}>
                  <MailInboxArrowDownRegular fontSize={18} className="accent" />
                  <span className="ellipsis">{request.title || t("Request")}</span>
                  <Text size={200} className="secondary">
                    {t("{0} received", request.received)}
                  </Text>
                </button>
              ))
            )}
          </section>
        </div>
      </div>
    </div>
  );
}

// MARK: - Storage map

const destinationColors = ["#1463ff", "#8e4ec6", "#2ea36b", "#e5832a", "#d13438", "#0f9fb5"];
const kindOrder: KindGroup[] = ["videos", "images", "docs", "archives", "other"];

interface Block {
  key: string;
  destination: DestinationConfig;
  group: KindGroup;
  records: UploadRecord[];
  bytes: number;
  color: string;
}

/** Mixes a colour toward white: 0 keeps it, 1 is white. */
function lighter(hex: string, amount: number) {
  const value = parseInt(hex.slice(1), 16);
  const mix = (channel: number) => Math.round(channel + (255 - channel) * amount);
  const [r, g, b] = [(value >> 16) & 255, (value >> 8) & 255, value & 255].map(mix);
  return `rgb(${r}, ${g}, ${b})`;
}

interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

/** Squarified treemap (Bruls, Huizing, van Wijk) in a 0-100 box. */
function squarify(values: number[], box: Rect): Rect[] {
  const total = values.reduce((sum, value) => sum + value, 0);
  if (total <= 0) return values.map(() => ({ x: 0, y: 0, w: 0, h: 0 }));
  const scale = (box.w * box.h) / total;
  const areas = values.map((value) => value * scale);
  const result: Rect[] = new Array(values.length);
  let rect = { ...box };
  let index = 0;
  const worst = (row: number[], side: number) => {
    const sum = row.reduce((a, b) => a + b, 0);
    const max = Math.max(...row);
    const min = Math.min(...row);
    return Math.max((side * side * max) / (sum * sum), (sum * sum) / (side * side * min));
  };
  while (index < areas.length) {
    const side = Math.min(rect.w, rect.h);
    const row = [areas[index]];
    let next = index + 1;
    while (next < areas.length && worst([...row, areas[next]], side) <= worst(row, side)) {
      row.push(areas[next]);
      next++;
    }
    const sum = row.reduce((a, b) => a + b, 0);
    if (rect.w >= rect.h) {
      const width = sum / rect.h;
      let y = rect.y;
      row.forEach((area, at) => {
        const height = area / width;
        result[index + at] = { x: rect.x, y, w: width, h: height };
        y += height;
      });
      rect = { x: rect.x + width, y: rect.y, w: rect.w - width, h: rect.h };
    } else {
      const height = sum / rect.w;
      let x = rect.x;
      row.forEach((area, at) => {
        const width = area / height;
        result[index + at] = { x, y: rect.y, w: width, h: height };
        x += width;
      });
      rect = { x: rect.x, y: rect.y + height, w: rect.w, h: rect.h - height };
    }
    index = next;
  }
  return result;
}

function StorageLayout(props: GlobalLayoutProps) {
  const { t, locale } = useI18n();
  const byDestination = useByDestination(props.records);
  const blocks = useMemo(() => {
    const result: Block[] = [];
    props.destinations.forEach((destination, at) => {
      const base = destinationColors[at % destinationColors.length];
      const records = byDestination.get(destination.id) ?? [];
      kindOrder.forEach((group, shade) => {
        const members = records.filter((record) => kindGroup(record) === group);
        const bytes = totalBytes(members);
        if (bytes > 0) result.push({ key: `${destination.id}:${group}`, destination, group, records: members, bytes, color: lighter(base, shade * 0.16) });
      });
    });
    return result.sort((a, b) => b.bytes - a.bytes);
  }, [props.destinations, byDestination]);
  const total = blocks.reduce((sum, block) => sum + block.bytes, 0);
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [cleaning, setCleaning] = useState<{ destination: DestinationConfig; filters?: Partial<CleanupFilters> } | null>(null);
  const selected = blocks.find((block) => block.key === selectedKey) ?? blocks[0] ?? null;
  const rects = useMemo(() => squarify(blocks.map((block) => block.bytes), { x: 0, y: 0, w: 100, h: 100 }), [blocks]);
  const old = selected ? selected.records.filter((record) => record.createdAt < Date.now() - 90 * 86_400_000) : [];
  const canClean = selected ? cleanupAvailable(selected.destination) : false;
  const usedDestinations = new Set(blocks.map((block) => block.destination.id)).size;
  const copying = useCopyTo();
  const movable = old.filter((record) => !record.encrypted);
  const moveTargets = selected ? props.destinations.filter((destination) => destination.id !== selected.destination.id) : [];
  const moveTo = (destination: DestinationConfig) => copying.ask({ records: movable, destination, moving: true });

  return (
    <div className="layout-split layout-split-wide">
      <div className="layout-main">
        <LayoutHeader
          title={t("Storage")}
          subtitle={t("Where the space goes")}
          layout={props.layout}
          onLayout={props.onLayout}
          actions={
            selected && canClean ? (
              <Button icon={<BroomRegular />} onClick={() => setCleaning({ destination: selected.destination })}>
                {t("Clean Up…")}
              </Button>
            ) : undefined
          }
        />
        {blocks.length === 0 ? (
          <LayoutEmpty icon={<TrayItemAddRegular fontSize={28} />} title={t("Nothing stored yet")} text={t("Uploads show up here by destination and kind")} />
        ) : (
          <>
            <div className="treemap">
              {blocks.map((block, at) => {
                const rect = rects[at];
                const dark = kindOrder.indexOf(block.group) < 2;
                const roomy = rect.w > 14 && rect.h > 12;
                return (
                  <button
                    type="button"
                    key={block.key}
                    className={`treemap-block ${block.key === selected?.key ? "treemap-block-selected" : ""} ${dark ? "treemap-dark" : ""} ${roomy ? "" : "treemap-block-tight"}`}
                    style={{ left: `${rect.x}%`, top: `${rect.y}%`, width: `${rect.w}%`, height: `${rect.h}%`, background: block.color }}
                    onClick={() => setSelectedKey(block.key)}
                    title={`${kindGroupLabel(block.group, t)} · ${block.destination.name}: ${formatBytes(block.bytes, locale)}`}
                  >
                    <span className="treemap-label" hidden={!roomy}>
                      <strong>
                        {kindGroupLabel(block.group, t)} · {block.destination.name}
                      </strong>
                      <span>
                        {formatBytes(block.bytes, locale)} · {block.records.length === 1 ? t("1 file") : t("{0} files", block.records.length)}
                      </span>
                    </span>
                  </button>
                );
              })}
            </div>
            <footer className="treemap-footer">
              <span className="treemap-legend">
                {props.destinations
                  .filter((destination) => byDestination.has(destination.id))
                  .map((destination) => (
                    <span key={destination.id} className="treemap-legend-item" title={destination.name}>
                      <span className="legend-dot" style={{ background: destinationColors[props.destinations.indexOf(destination) % destinationColors.length] }} />
                      <span className="treemap-legend-name">{destination.name}</span>
                    </span>
                  ))}
              </span>
              <Text size={200} className="secondary">
                {t("{0} in {1} destinations · sizes from this device’s history", formatBytes(total, locale), usedDestinations)}
              </Text>
            </footer>
          </>
        )}
      </div>
      <aside className="layout-side storage-side">
        {selected && (
          <>
            <Text weight="semibold" size={400} className="storage-side-title">
              {t("{0} in {1}", kindGroupLabel(selected.group, t), selected.destination.name)}
            </Text>
            <Text size={200} className="secondary">
              {formatBytes(selected.bytes, locale)} · {selected.records.length === 1 ? t("1 file") : t("{0} files", selected.records.length)} · {t("{0}% of all storage", Math.round((selected.bytes / Math.max(1, total)) * 100))}
            </Text>
            {old.length > 0 && (
              <div className="free-up-card">
                <Text weight="semibold">{t("Free up {0}", formatBytes(totalBytes(old), locale))}</Text>
                <Text size={200} className="secondary">
                  {t("{0} files here are older than 90 days. Clean Up finds them in the bucket and deletes the ones you pick.", old.length)}
                </Text>
                {copying.progress ? (
                  <span className="free-up-progress" aria-live="polite">
                    <ProgressBar thickness="medium" value={copying.progress.done / copying.progress.total || undefined} />
                    <Text size={200} className="secondary">
                      {copyProgressText(copying.progress, t)}
                    </Text>
                  </span>
                ) : (
                  <span className="free-up-actions">
                    {canClean && (
                      <Button appearance="primary" icon={<BroomRegular />} onClick={() => setCleaning({ destination: selected.destination, filters: { kind: selected.group, olderThanDays: 90 } })}>
                        {t("Clean Up…")}
                      </Button>
                    )}
                    {movable.length > 0 && moveTargets.length === 1 && (
                      <Button icon={<ArrowExportRegular />} onClick={() => moveTo(moveTargets[0])}>
                        {t("Move to {0}", moveTargets[0].name)}
                      </Button>
                    )}
                    {movable.length > 0 && moveTargets.length > 1 && (
                      <Menu>
                        <MenuTrigger disableButtonEnhancement>
                          <Button icon={<ArrowExportRegular />}>{t("Move To")}</Button>
                        </MenuTrigger>
                        <MenuPopover>
                          <MenuList>
                            {moveTargets.map((destination) => (
                              <MenuItem key={destination.id} icon={<ProviderIcon preset={destination.preset} size={16} />} onClick={() => moveTo(destination)}>
                                {destination.name}
                              </MenuItem>
                            ))}
                          </MenuList>
                        </MenuPopover>
                      </Menu>
                    )}
                  </span>
                )}
                {movable.length > 0 && moveTargets.length > 0 && (
                  <Text size={200} className="secondary">
                    {t("Moving them to another destination frees this space; their links change.")}
                  </Text>
                )}
              </div>
            )}
            <Text size={200} weight="semibold" className="secondary storage-largest-title">
              {t("Largest files")}
            </Text>
            {[...selected.records]
              .sort((a, b) => b.byteSize - a.byteSize)
              .slice(0, 6)
              .map((record) => (
                <button type="button" key={record.id} className="largest-row" onClick={() => props.openUploads([record.id])}>
                  <span className="largest-thumb">
                    <Visual record={record} />
                  </span>
                  <span className="ellipsis">{record.localFilename}</span>
                  <Text size={200} className="secondary">
                    {formatBytes(record.byteSize, locale)}
                  </Text>
                </button>
              ))}
          </>
        )}
      </aside>
      {copying.dialogs}
      {cleaning && (
        <BucketCleanupDialog
          destination={cleaning.destination}
          open
          onClose={() => setCleaning(null)}
          onDeleted={() => {}}
          initialFilters={cleaning.filters}
          openedFrom={cleaning.filters ? t("Opened from Storage map") : undefined}
        />
      )}
    </div>
  );
}
