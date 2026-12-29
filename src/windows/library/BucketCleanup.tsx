// Clean Up… for the bucket being browsed (the Mac repo's
// docs/bucket-cleanup.md): Scan lists the whole bucket, then duplicates,
// files no history knows about, records whose files are gone and the
// largest files; what the user picks goes through the normal delete path.

import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  ToggleButton,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Spinner,
  Tab,
  TabList,
  Text,
} from "@fluentui/react-components";
import { BroomRegular, ChevronDownRegular, WarningRegular } from "@fluentui/react-icons";
import { invoke } from "@tauri-apps/api/core";
import { memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, isLimitedKey, usesTrash, type DestinationConfig } from "../../lib/api";
import { deleteMessage, fileKind, formatBytes, formatDateTime, shortDay } from "../../lib/format";
import { useGrowingCount, useHistory, useTauriEvent } from "../../lib/hooks";
import { useI18n } from "../../lib/i18n";
import { libraryApi, libraryEvents, newOperationId, type BulkProgress } from "../../lib/library";
import { kindGroupLabel, type KindGroup } from "./LayoutBits";

/** Destinations Clean Up… shows for: a backend that lists, with keys of
 * Aktar's own (not custom uploaders, Imgur, Immich, Nextcloud, pCloud or
 * SCP). The same as `cleanup::available`. */
export function cleanupAvailable(destination: DestinationConfig) {
  const capabilities = destination.capabilities;
  const kind = destination.kind;
  if (!capabilities?.list || !capabilities.keys) return false;
  return kind !== "http" && kind !== "immich" && kind !== "pcloud" && destination.preset !== "nextcloud";
}

export interface CleanupObject {
  key: string;
  size: number;
  lastModified: number | null;
  recordId: string | null;
  recordName: string | null;
}

interface DuplicateGroup {
  identical: boolean;
  objects: CleanupObject[];
  allButNewest: string[];
}

interface MissingRecord {
  id: string;
  name: string;
  key: string;
  size: number;
  createdAt: number;
}

interface ScanResult {
  count: number;
  bytes: number;
  duplicates: DuplicateGroup[];
  orphans: CleanupObject[];
  missing: MissingRecord[];
  largest: CleanupObject[];
  /** Every file the sections look at, for Filters. */
  files: CleanupObject[];
  /** Share pages and captions no record knows, by the file they belong to: deleted with it. */
  sidecars: Record<string, string[]>;
}

interface Checked {
  identical: string[][];
  unchecked: string[];
}

type Section = "filters" | "duplicates" | "orphans" | "missing" | "largest";

/** What the Filters tab narrows the bucket to; every match is selected,
 * starred files left out. */
export interface CleanupFilters {
  folder: string | null;
  olderThanDays: number | null;
  largerThanMB: number | null;
  kind: KindGroup | null;
  onlyNotInLibrary: boolean;
}

const noFilters: CleanupFilters = { folder: null, olderThanDays: null, largerThanMB: null, kind: null, onlyNotInLibrary: false };

/** A bucket key's kind, from its extension (bucket objects have no recorded type). */
function keyKind(key: string): KindGroup {
  switch (fileKind(key)) {
    case "image":
      return "images";
    case "video":
      return "videos";
    case "pdf":
    case "text":
      return "docs";
    case "archive":
      return "archives";
    default:
      return "other";
  }
}

const nameOf = (key: string) => key.slice(key.lastIndexOf("/") + 1);
const folderOf = (key: string) => (key.includes("/") ? key.slice(0, key.lastIndexOf("/") + 1) : "");

function matches(object: CleanupObject, filters: CleanupFilters, now: number) {
  if (filters.folder !== null && !object.key.startsWith(filters.folder)) return false;
  if (filters.olderThanDays !== null && object.lastModified !== null && object.lastModified > now - filters.olderThanDays * 86_400_000) return false;
  if (filters.largerThanMB !== null && object.size < filters.largerThanMB * 1_000_000) return false;
  if (filters.onlyNotInLibrary && object.recordId) return false;
  if (filters.kind !== null && keyKind(object.key) !== filters.kind) return false;
  return true;
}

interface LibraryInfo {
  starred: boolean;
  noteLinks: number;
}

const cleanupApi = {
  scan: (operationId: string, destinationId: string) => invoke<ScanResult | null>("cleanup_scan", { operationId, destinationId }),
  check: (destinationId: string, keys: string[]) => invoke<Checked>("cleanup_check", { destinationId, keys }),
  delete: (destinationId: string, keys: string[]) => invoke<{ key: string; error: string }[]>("cleanup_delete", { destinationId, keys }),
};

/** The results without the deleted keys: groups that end up with one file
 * leave, and records no longer use a deleted key. */
function withoutKeys(result: ScanResult, gone: Set<string>): ScanResult {
  const keep = (object: CleanupObject) => !gone.has(object.key);
  const deleted = result.largest.concat(result.orphans, result.duplicates.flatMap((group) => group.objects)).filter((object) => gone.has(object.key));
  return {
    count: result.count - new Set(deleted.map((object) => object.key)).size,
    bytes: result.bytes - [...new Map(deleted.map((object) => [object.key, object.size])).values()].reduce((sum, size) => sum + size, 0),
    duplicates: result.duplicates
      .map((group) => ({ ...group, objects: group.objects.filter(keep), allButNewest: group.allButNewest.filter((key) => !gone.has(key)) }))
      .filter((group) => group.objects.length > 1),
    orphans: result.orphans.filter(keep),
    missing: result.missing,
    largest: result.largest.filter(keep),
    files: result.files.filter(keep),
    sidecars: Object.fromEntries(Object.entries(result.sidecars).filter(([key]) => !gone.has(key))),
  };
}

/** After Check: equal files become identical groups, files that couldn't be
 * hashed stay "same size, not checked", the rest leave. */
function afterCheck(group: DuplicateGroup, checked: Checked): DuplicateGroup[] {
  const pick = (keys: string[]) => group.objects.filter((object) => keys.includes(object.key));
  const groups = checked.identical.map((keys) => newestGroup(true, pick(keys)));
  if (checked.unchecked.length > 1) groups.push(newestGroup(false, pick(checked.unchecked)));
  return groups;
}

function newestGroup(identical: boolean, objects: CleanupObject[]): DuplicateGroup {
  const newest = objects.reduce<CleanupObject | null>((best, object) => (!best || (object.lastModified ?? 0) > (best.lastModified ?? 0) ? object : best), null);
  return { identical, objects, allButNewest: objects.filter((object) => object !== newest && !object.recordId).map((object) => object.key) };
}

const NO_LIBRARY = new Map<string, LibraryInfo>();

/** A row of the Filters tab. */
const FilteredRow = memo(function FilteredRow(props: {
  object: CleanupObject;
  /** What the Library knows of it. */
  info?: LibraryInfo;
  checked: boolean;
  onToggle: (key: string, on: boolean) => void;
}) {
  const { t, locale } = useI18n();
  const { object, info } = props;
  return (
    <tr className={info?.starred ? "cleanup-starred" : undefined}>
      <td>
        <Checkbox checked={props.checked} onChange={(_, data) => props.onToggle(object.key, Boolean(data.checked))} aria-label={object.key} />
      </td>
      <td className="cleanup-key">{nameOf(object.key)}</td>
      <td className="cleanup-folder">{folderOf(object.key)}</td>
      <td>{formatBytes(object.size, locale)}</td>
      <td className="secondary">{object.lastModified ? shortDay(object.lastModified, locale, t) : ""}</td>
      <td>
        {!info ? (
          <Text className="secondary">{t("Not in Library")}</Text>
        ) : info.starred ? (
          <Text className="secondary">{t("Starred · kept")}</Text>
        ) : info.noteLinks > 0 ? (
          <Text className="cleanup-warning">{info.noteLinks === 1 ? t("In Library · link in a note") : t("In Library · link in {0} notes", info.noteLinks)}</Text>
        ) : (
          <Text>{t("In Library")}</Text>
        )}
      </td>
    </tr>
  );
});

/** A file in the other tabs. */
const ObjectRow = memo(function ObjectRow(props: { object: CleanupObject; checked: boolean; onToggle: (key: string, on: boolean) => void }) {
  const { t, locale } = useI18n();
  const { object } = props;
  return (
    <tr>
      <td>
        <Checkbox checked={props.checked} onChange={(_, data) => props.onToggle(object.key, Boolean(data.checked))} aria-label={object.key} />
      </td>
      <td className="cleanup-key">
        {object.key}
        {object.recordName && (
          <Text size={200} className="secondary" block>
            {t("In history as {0}", object.recordName)}
          </Text>
        )}
      </td>
      <td>{formatBytes(object.size, locale)}</td>
      <td>{object.lastModified ? formatDateTime(object.lastModified, locale) : ""}</td>
    </tr>
  );
});

/** An upload whose file is gone. */
const MissingRow = memo(function MissingRow(props: { record: ScanResult["missing"][number]; checked: boolean; onToggle: (id: string, on: boolean) => void }) {
  const { locale } = useI18n();
  const { record } = props;
  return (
    <tr>
      <td>
        <Checkbox checked={props.checked} aria-label={record.name} onChange={(_, data) => props.onToggle(record.id, Boolean(data.checked))} />
      </td>
      <td className="cleanup-key">
        {record.name}
        <Text size={200} className="secondary" block>
          {record.key}
        </Text>
      </td>
      <td>{formatBytes(record.size, locale)}</td>
      <td>{formatDateTime(record.createdAt, locale)}</td>
    </tr>
  );
});

export function BucketCleanupDialog({
  destination,
  open,
  onClose,
  onDeleted,
  initialFilters,
  openedFrom,
}: {
  destination: DestinationConfig;
  open: boolean;
  onClose: () => void;
  onDeleted: () => void;
  /** Filters set before the scan, e.g. from the Storage map. */
  initialFilters?: Partial<CleanupFilters>;
  /** Shown next to the filters: where Clean Up was opened from. */
  openedFrom?: string;
}) {
  const { t, locale } = useI18n();
  const [history] = useHistory();
  const [result, setResult] = useState<ScanResult | null>(null);
  const [scanning, setScanning] = useState<{ operationId: string; listed: number } | null>(null);
  const [section, setSection] = useState<Section>("filters");
  const [filters, setFilters] = useState<CleanupFilters>({ ...noFilters, ...initialFilters });
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [selectedMissing, setSelectedMissing] = useState<Set<string>>(new Set());
  const [checking, setChecking] = useState<number | null>(null);
  const [confirming, setConfirming] = useState<"delete" | "remove" | null>(null);
  const [busy, setBusy] = useState(false);
  const [errors, setErrors] = useState<string[]>([]);

  useTauriEvent<BulkProgress>(libraryEvents.bulkProgress, (event) => {
    if (scanning && event.payload.operationId === scanning.operationId) setScanning({ ...scanning, listed: event.payload.done });
  });

  const scan = async () => {
    const operationId = newOperationId();
    setScanning({ operationId, listed: 0 });
    setErrors([]);
    try {
      const scanned = await cleanupApi.scan(operationId, destination.id);
      if (scanned) {
        setResult(scanned);
        if (section === "filters") selectFiltered(scanned.files, filters);
        else setSelected(new Set());
        setSelectedMissing(new Set());
      }
    } catch (failure) {
      setErrors([errorMessage(failure)]);
    }
    setScanning(null);
  };

  // Opened from another view with filters set: scan right away, once.
  const autoScanned = useRef(false);
  useEffect(() => {
    if (open && openedFrom && !autoScanned.current) {
      autoScanned.current = true;
      void scan();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, openedFrom]);

  const close = () => {
    if (scanning) void libraryApi.cancel(scanning.operationId);
    setResult(null);
    setSelected(new Set());
    setSelectedMissing(new Set());
    setErrors([]);
    onClose();
  };

  const toggle = useCallback(
    (key: string, on: boolean) =>
      setSelected((current) => {
        const next = new Set(current);
        if (on) next.add(key);
        else next.delete(key);
        return next;
      }),
    [],
  );
  const toggleMissing = useCallback(
    (id: string, on: boolean) =>
      setSelectedMissing((current) => {
        const next = new Set(current);
        if (on) next.add(id);
        else next.delete(id);
        return next;
      }),
    [],
  );

  /** Starred state and how many notes link to each key this destination's
   * history knows. Not while closed: it reads every note for every upload. */
  const library = useMemo(() => {
    if (!open) return NO_LIBRARY;
    const notes = history.map((record) => record.note ?? "").filter((note) => note.includes("://"));
    const infos = new Map<string, LibraryInfo>();
    for (const record of history) {
      if (record.destinationId !== destination.id) continue;
      const link = record.shareUrl ?? record.publicUrl ?? "";
      infos.set(record.objectKey, { starred: Boolean(record.starredAt), noteLinks: link ? notes.filter((note) => note.includes(link)).length : 0 });
    }
    return infos;
  }, [open, history, destination.id]);

  const filteredOf = (files: CleanupObject[], current: CleanupFilters) => {
    const now = Date.now();
    return files.filter((object) => matches(object, current, now));
  };
  const filtered = useMemo(() => (result ? filteredOf(result.files, filters) : []), [result, filters]);

  /** Selects what the filters match, starred files left out. */
  const selectFiltered = (files: CleanupObject[], current: CleanupFilters) =>
    setSelected(new Set(filteredOf(files, current).filter((object) => !library.get(object.key)?.starred).map((object) => object.key)));

  const setFilter = (change: Partial<CleanupFilters>) => {
    const next = { ...filters, ...change };
    setFilters(next);
    if (result) selectFiltered(result.files, next);
  };

  /** The first path segments in the bucket, for the folder filter. */
  const topFolders = useMemo(() => {
    const folders = new Set<string>();
    for (const object of result?.files ?? []) {
      const slash = object.key.indexOf("/");
      if (slash > 0) folders.add(object.key.slice(0, slash + 1));
    }
    return [...folders].sort().slice(0, 30);
  }, [result]);

  const sizes = useMemo(() => {
    const sizes = new Map<string, number>();
    for (const object of result ? result.files.concat(result.largest, result.orphans, result.duplicates.flatMap((group) => group.objects)) : []) sizes.set(object.key, object.size);
    return sizes;
  }, [result]);
  const selectedSize = [...selected].reduce((sum, key) => sum + (sizes.get(key) ?? 0), 0);

  const check = async (index: number) => {
    if (!result) return;
    const group = result.duplicates[index];
    setChecking(index);
    try {
      const checked = await cleanupApi.check(
        destination.id,
        group.objects.map((object) => object.key),
      );
      setResult({ ...result, duplicates: [...result.duplicates.slice(0, index), ...afterCheck(group, checked), ...result.duplicates.slice(index + 1)] });
    } catch (failure) {
      setErrors([errorMessage(failure)]);
    }
    setChecking(null);
  };

  const deleteSelected = async () => {
    if (!result) return;
    const keys = [...selected];
    setBusy(true);
    const withSidecars = [...keys, ...keys.flatMap((key) => result.sidecars[key] ?? [])];
    const failures = await cleanupApi.delete(destination.id, withSidecars).catch((failure) => keys.map((key) => ({ key, error: errorMessage(failure) })));
    const failed = new Set(failures.map((failure) => failure.key));
    const gone = new Set(keys.filter((key) => !failed.has(key)));
    setResult(withoutKeys(result, gone));
    setSelected(failed);
    setErrors(failures.map((failure) => `${failure.key}: ${failure.error}`));
    setBusy(false);
    if (gone.size > 0) onDeleted();
  };

  const removeMissing = async () => {
    if (!result) return;
    const ids = [...selectedMissing];
    await api.removeFromHistory(ids).catch((failure) => setErrors([errorMessage(failure)]));
    setResult({ ...result, missing: result.missing.filter((record) => !selectedMissing.has(record.id)) });
    setSelectedMissing(new Set());
  };

  const objectRow = (object: CleanupObject) => <ObjectRow key={object.key} object={object} checked={selected.has(object.key)} onToggle={toggle} />;

  // A bucket can have tens of thousands of files.
  const total = !result ? 0 : section === "filters" ? filtered.length : result[section].length;
  const { count, hasMore, end } = useGrowingCount(total, 200, ".cleanup-table", section === "filters" ? filters : section);

  const table = (rows: ReactNode) => (
    <div className="cleanup-table">
      <table>
        <tbody>{rows}</tbody>
      </table>
      {hasMore && <div ref={end} aria-hidden />}
    </div>
  );

  const chip = (label: string, active: boolean, items: { label: string; onClick: () => void }[]) => (
    <Menu>
      <MenuTrigger disableButtonEnhancement>
        <Button size="small" shape="circular" appearance={active ? "primary" : "secondary"} icon={<ChevronDownRegular />} iconPosition="after">
          {label}
        </Button>
      </MenuTrigger>
      <MenuPopover>
        <MenuList>
          {items.map((item) => (
            <MenuItem key={item.label} onClick={item.onClick}>
              {item.label}
            </MenuItem>
          ))}
        </MenuList>
      </MenuPopover>
    </Menu>
  );

  const filtersContent = () => {
    const linked = filtered.filter((object) => selected.has(object.key) && (library.get(object.key)?.noteLinks ?? 0) > 0);
    const kinds: KindGroup[] = ["images", "videos", "docs", "archives", "other"];
    return (
      <>
        <div className="cleanup-filters">
          {chip(filters.folder !== null ? t("Folder: {0}", filters.folder) : t("Folder: All"), filters.folder !== null, [
            { label: t("All Folders"), onClick: () => setFilter({ folder: null }) },
            ...topFolders.map((folder) => ({ label: folder, onClick: () => setFilter({ folder }) })),
          ])}
          {chip(filters.olderThanDays !== null ? t("Older than {0} days", filters.olderThanDays) : t("Any age"), filters.olderThanDays !== null, [
            { label: t("Any age"), onClick: () => setFilter({ olderThanDays: null }) },
            ...[30, 90, 180, 365].map((days) => ({ label: t("Older than {0} days", days), onClick: () => setFilter({ olderThanDays: days }) })),
          ])}
          {chip(filters.largerThanMB !== null ? t("Larger than {0} MB", filters.largerThanMB) : t("Any size"), filters.largerThanMB !== null, [
            { label: t("Any size"), onClick: () => setFilter({ largerThanMB: null }) },
            ...[10, 50, 100, 500].map((size) => ({ label: t("Larger than {0} MB", size), onClick: () => setFilter({ largerThanMB: size }) })),
          ])}
          {chip(filters.kind !== null ? kindGroupLabel(filters.kind, t) : t("Type: All"), filters.kind !== null, [
            { label: t("All"), onClick: () => setFilter({ kind: null }) },
            ...kinds.map((kind) => ({ label: kindGroupLabel(kind, t), onClick: () => setFilter({ kind }) })),
          ])}
          <ToggleButton size="small" shape="circular" checked={filters.onlyNotInLibrary} onClick={() => setFilter({ onlyNotInLibrary: !filters.onlyNotInLibrary })}>
            {t("Not in Library")}
          </ToggleButton>
          {openedFrom && (
            <Text size={200} className="secondary cleanup-opened-from">
              {openedFrom}
            </Text>
          )}
        </div>
        {filtered.length === 0 ? (
          <Text className="secondary">{t("Nothing matches these filters.")}</Text>
        ) : (
          table(
            filtered
              .slice(0, count)
              .map((object) => (
                <FilteredRow key={object.key} object={object} info={library.get(object.key)} checked={selected.has(object.key)} onToggle={toggle} />
              )),
          )
        )}
        {linked.length > 0 && (
          <div className="cleanup-warning inline-row">
            <WarningRegular />
            <Text className="cleanup-warning">
              {(library.get(linked[0].key)?.noteLinks ?? 0) === 1
                ? t("Deleting breaks these links for good. {0} is linked from a note in your Library.", nameOf(linked[0].key))
                : t("Deleting breaks these links for good. {0} is linked from {1} notes in your Library.", nameOf(linked[0].key), library.get(linked[0].key)?.noteLinks ?? 0)}
            </Text>
          </div>
        )}
      </>
    );
  };

  const content = () => {
    if (!result) return null;
    switch (section) {
      case "filters":
        return filtersContent();
      case "duplicates":
        return result.duplicates.length === 0 ? (
          <Text className="secondary">{t("No duplicates found.")}</Text>
        ) : (
          <>
            <div className="button-row">
              <Button size="small" onClick={() => setSelected(new Set([...selected, ...result.duplicates.flatMap((group) => group.allButNewest)]))}>
                {t("Select All but Newest")}
              </Button>
            </div>
            <div className="cleanup-table">
              {result.duplicates.slice(0, count).map((group, index) => (
                <div key={group.objects.map((object) => object.key).join("\n")} className="cleanup-group">
                  <div className="inline-row">
                    <Text weight="semibold">{group.identical ? t("Identical") : t("Same size, not checked")}</Text>
                    <Text className="secondary">{formatBytes(group.objects[0].size, locale)}</Text>
                    {!group.identical && (
                      <Button size="small" disabled={checking !== null} icon={checking === index ? <Spinner size="extra-tiny" /> : undefined} onClick={() => void check(index)}>
                        {t("Check")}
                      </Button>
                    )}
                    <Button size="small" appearance="subtle" onClick={() => setSelected(new Set([...selected, ...group.allButNewest]))}>
                      {t("Select All but Newest")}
                    </Button>
                  </div>
                  <table>
                    <tbody>{group.objects.map(objectRow)}</tbody>
                  </table>
                </div>
              ))}
              {hasMore && <div ref={end} aria-hidden />}
            </div>
          </>
        );
      case "orphans":
        return (
          <>
            <Text size={200} className="secondary">
              {t("Files uploaded by other apps, by other devices without History Sync, or before you installed Aktar show here too. Check before deleting.")}
            </Text>
            {result.orphans.length === 0 ? <Text className="secondary">{t("Every file is in your history.")}</Text> : table(result.orphans.slice(0, count).map(objectRow))}
          </>
        );
      case "missing":
        return result.missing.length === 0 ? (
          <Text className="secondary">{t("Every record’s file is in the bucket.")}</Text>
        ) : (
          table(
            result.missing
              .slice(0, count)
              .map((record) => <MissingRow key={record.id} record={record} checked={selectedMissing.has(record.id)} onToggle={toggleMissing} />),
          )
        );
      case "largest":
        return table(result.largest.slice(0, count).map(objectRow));
    }
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && close()}>
      <DialogSurface className="cleanup-dialog">
        <DialogBody>
          <DialogTitle>
            <div className="bucket-check-header">
              <span className="bucket-check-tile">
                <BroomRegular />
              </span>
              <div>
                <div className="bucket-check-heading">{result ? t("Free up {0} in {1}", formatBytes(selectedSize, locale), destination.name) : t("Clean Up {0}", destination.name)}</div>
                {result && (
                  <Text size={200} className="secondary" weight="regular">
                    {section === "filters"
                      ? t("{0} of {1} files selected · starred files are never selected for you", selected.size, filtered.length)
                      : t("{0} files, {1}", result.count.toLocaleString(locale), formatBytes(result.bytes, locale))}
                  </Text>
                )}
              </div>
            </div>
          </DialogTitle>
          <DialogContent className="dialog-stack">
            {scanning ? (
              <div className="inline-row">
                <Spinner size="tiny" />
                <Text>{t("Listed {0} files…", scanning.listed.toLocaleString(locale))}</Text>
              </div>
            ) : !result ? (
              <Text className="secondary">
                {t("Scan lists every file in the bucket and looks for duplicates, files no history knows, records whose files are gone, and the largest files.")}
              </Text>
            ) : (
              <>
                <TabList
                  selectedValue={section}
                  onTabSelect={(_, data) => {
                    setSection(data.value as Section);
                    if (data.value === "filters") selectFiltered(result.files, filters);
                  }}
                  size="small"
                >
                  <Tab value="filters">{t("Filters")}</Tab>
                  <Tab value="duplicates">{t("Duplicates ({0})", result.duplicates.length)}</Tab>
                  <Tab value="orphans">{t("Not in History ({0})", result.orphans.length)}</Tab>
                  <Tab value="missing">{t("Missing Files ({0})", result.missing.length)}</Tab>
                  <Tab value="largest">{t("Largest Files")}</Tab>
                </TabList>
                {content()}
              </>
            )}
            {errors.map((error) => (
              <Text key={error} className="text-error">
                {error}
              </Text>
            ))}
          </DialogContent>
          <DialogActions>
            {scanning ? (
              <Button onClick={() => void libraryApi.cancel(scanning.operationId)}>{t("Cancel")}</Button>
            ) : (
              <>
                <Button onClick={close}>{t("Close")}</Button>
                <Button onClick={() => void scan()} appearance={result ? "secondary" : "primary"}>
                  {result ? t("Rescan") : t("Scan")}
                </Button>
                {result && section === "missing" && (
                  <Button appearance="primary" disabled={selectedMissing.size === 0} onClick={() => setConfirming("remove")}>
                    {t("Remove from History…")}
                  </Button>
                )}
                {result && section === "filters" && (
                  <Button className="destructive" appearance="primary" disabled={selected.size === 0 || busy} onClick={() => setConfirming("delete")}>
                    {selected.size === 1 ? t("Delete 1 File…") : t("Delete {0} Files…", selected.size)}
                  </Button>
                )}
                {result && section !== "missing" && section !== "filters" && (
                  <>
                    <Button disabled={selected.size === 0} onClick={() => setSelected(new Set())}>
                      {t("Deselect All")}
                    </Button>
                    <Button appearance="primary" disabled={selected.size === 0 || busy} onClick={() => setConfirming("delete")}>
                      {t("Delete Selected…")}
                    </Button>
                  </>
                )}
              </>
            )}
          </DialogActions>
        </DialogBody>
        <ConfirmDialog
          open={confirming === "delete"}
          title={selected.size === 1 ? t("Delete 1 file ({0})?", formatBytes(selectedSize, locale)) : t("Delete {0} files ({1})?", selected.size, formatBytes(selectedSize, locale))}
          message={deleteMessage(selected.size, usesTrash(destination) && destination.capabilities?.copy !== false && ![...selected].some(isLimitedKey), t)}
          confirmLabel={t("Delete")}
          destructive
          onCancel={() => setConfirming(null)}
          onConfirm={() => {
            setConfirming(null);
            void deleteSelected();
          }}
        />
        <ConfirmDialog
          open={confirming === "remove"}
          title={t("Remove {0} records from history?", selectedMissing.size)}
          message={t("The files are already gone from the bucket. Nothing else changes.")}
          confirmLabel={t("Remove from History")}
          onCancel={() => setConfirming(null)}
          onConfirm={() => {
            setConfirming(null);
            void removeMissing();
          }}
        />
      </DialogSurface>
    </Dialog>
  );
}
