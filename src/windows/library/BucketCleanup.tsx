// Clean Up… for the bucket being browsed (the Mac repo's
// docs/bucket-cleanup.md): Scan lists the whole bucket, then duplicates,
// files no history knows about, records whose files are gone and the
// largest files; what the user picks goes through the normal delete path.

import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Spinner,
  Tab,
  TabList,
  Text,
} from "@fluentui/react-components";
import { invoke } from "@tauri-apps/api/core";
import { useState, type ReactNode } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, usesTrash, type DestinationConfig } from "../../lib/api";
import { deleteMessage, formatBytes, formatDateTime } from "../../lib/format";
import { useTauriEvent } from "../../lib/hooks";
import { useI18n } from "../../lib/i18n";
import { libraryApi, libraryEvents, newOperationId, type BulkProgress } from "../../lib/library";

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
  /** Share pages and captions no record knows, by the file they belong to: deleted with it. */
  sidecars: Record<string, string[]>;
}

interface Checked {
  identical: string[][];
  unchecked: string[];
}

type Section = "duplicates" | "orphans" | "missing" | "largest";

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

export function BucketCleanupDialog({ destination, open, onClose, onDeleted }: { destination: DestinationConfig; open: boolean; onClose: () => void; onDeleted: () => void }) {
  const { t, locale } = useI18n();
  const [result, setResult] = useState<ScanResult | null>(null);
  const [scanning, setScanning] = useState<{ operationId: string; listed: number } | null>(null);
  const [section, setSection] = useState<Section>("duplicates");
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
        setSelected(new Set());
        setSelectedMissing(new Set());
      }
    } catch (failure) {
      setErrors([errorMessage(failure)]);
    }
    setScanning(null);
  };

  const close = () => {
    if (scanning) void libraryApi.cancel(scanning.operationId);
    setResult(null);
    setSelected(new Set());
    setSelectedMissing(new Set());
    setErrors([]);
    onClose();
  };

  const toggle = (key: string, on: boolean) =>
    setSelected((current) => {
      const next = new Set(current);
      if (on) next.add(key);
      else next.delete(key);
      return next;
    });

  const sizes = new Map<string, number>();
  for (const object of result ? result.largest.concat(result.orphans, result.duplicates.flatMap((group) => group.objects)) : []) sizes.set(object.key, object.size);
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

  const objectRow = (object: CleanupObject) => (
    <tr key={object.key}>
      <td>
        <Checkbox checked={selected.has(object.key)} onChange={(_, data) => toggle(object.key, Boolean(data.checked))} aria-label={object.key} />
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

  const table = (rows: ReactNode) => (
    <div className="cleanup-table">
      <table>
        <tbody>{rows}</tbody>
      </table>
    </div>
  );

  const content = () => {
    if (!result) return null;
    switch (section) {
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
              {result.duplicates.map((group, index) => (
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
            </div>
          </>
        );
      case "orphans":
        return (
          <>
            <Text size={200} className="secondary">
              {t("Files uploaded by other apps, by other devices without History Sync, or before you installed Aktar show here too. Check before deleting.")}
            </Text>
            {result.orphans.length === 0 ? <Text className="secondary">{t("Every file is in your history.")}</Text> : table(result.orphans.map(objectRow))}
          </>
        );
      case "missing":
        return result.missing.length === 0 ? (
          <Text className="secondary">{t("Every record’s file is in the bucket.")}</Text>
        ) : (
          table(
            result.missing.map((record) => (
              <tr key={record.id}>
                <td>
                  <Checkbox
                    checked={selectedMissing.has(record.id)}
                    aria-label={record.name}
                    onChange={(_, data) =>
                      setSelectedMissing((current) => {
                        const next = new Set(current);
                        if (data.checked) next.add(record.id);
                        else next.delete(record.id);
                        return next;
                      })
                    }
                  />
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
            )),
          )
        );
      case "largest":
        return table(result.largest.map(objectRow));
    }
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && close()}>
      <DialogSurface className="cleanup-dialog">
        <DialogBody>
          <DialogTitle>{t("Clean Up {0}", destination.name)}</DialogTitle>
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
                <Text className="secondary">{t("{0} files, {1}", result.count.toLocaleString(locale), formatBytes(result.bytes, locale))}</Text>
                <TabList selectedValue={section} onTabSelect={(_, data) => setSection(data.value as Section)} size="small">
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
                {result && section !== "missing" && (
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
          message={deleteMessage(selected.size, usesTrash(destination) && destination.capabilities?.copy !== false, t)}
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
