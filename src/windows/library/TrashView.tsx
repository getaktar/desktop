import { Button, Checkbox, Spinner, Text } from "@fluentui/react-components";
import { ArrowSyncRegular, DeleteRegular } from "@fluentui/react-icons";
import { useCallback, useEffect, useRef, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, type TrashGroup, type TrashItem } from "../../lib/api";
import { formatBytes } from "../../lib/format";
import { useI18n } from "../../lib/i18n";

type Selected = { destinationId: string; item: TrashItem };

const itemId = (destinationId: string, item: TrashItem) => `${destinationId}|${item.trashKey}`;

/** A question the view waits for (restoring under another name, deleting
 * for good). */
interface Question {
  title: string;
  message?: string;
  confirmLabel: string;
  destructive?: boolean;
  resolve: (confirmed: boolean) => void;
}

/** Library > Trash (src-tauri/src/trash.rs, the Mac repo's docs/trash.md):
 * per destination with Trash on, what's in its bucket's trash, newest
 * delete first. Restore brings a file back with the same link. */
export function TrashView({ active }: { active: boolean }) {
  const { t, locale } = useI18n();
  const [groups, setGroups] = useState<TrashGroup[]>([]);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selection, setSelection] = useState<Set<string>>(new Set());
  const [question, setQuestion] = useState<Question | null>(null);
  const loadingRef = useRef(false);

  const load = useCallback(async () => {
    if (loadingRef.current) return;
    loadingRef.current = true;
    setLoading(true);
    try {
      const loaded = await api.trashList();
      setGroups(loaded);
      const ids = new Set(loaded.flatMap((group) => group.items.map((item) => itemId(group.destinationId, item))));
      setSelection((current) => new Set([...current].filter((id) => ids.has(id))));
    } catch (error) {
      setError(errorMessage(error));
    } finally {
      loadingRef.current = false;
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (active) void load();
  }, [active, load]);

  const ask = (title: string, confirmLabel: string, options: { message?: string; destructive?: boolean } = {}) =>
    new Promise<boolean>((resolve) => setQuestion({ title, confirmLabel, ...options, resolve }));

  const answer = (confirmed: boolean) => {
    question?.resolve(confirmed);
    setQuestion(null);
  };

  const selected: Selected[] = groups.flatMap((group) =>
    group.items.filter((item) => selection.has(itemId(group.destinationId, item))).map((item) => ({ destinationId: group.destinationId, item })),
  );

  const toggle = (id: string, checked: boolean) =>
    setSelection((current) => {
      const next = new Set(current);
      if (checked) next.add(id);
      else next.delete(id);
      return next;
    });

  /** Restore, asking first for each one whose name is taken. */
  const restore = async (targets: Selected[]) => {
    setBusy(true);
    setError(null);
    try {
      for (const { destinationId, item } of targets) {
        const target = await api.trashRestoreTarget(destinationId, item.trashKey);
        if (target.renamed) {
          const confirmed = await ask(t("A file named {0} is already there. Restore it as {1}?", item.name, target.name), t("Restore"), {
            message: t("Its link changes to the new name."),
          });
          if (!confirmed) continue;
        }
        await api.trashRestore(destinationId, item.trashKey, target.key);
      }
    } catch (error) {
      setError(errorMessage(error));
    } finally {
      setBusy(false);
      await load();
    }
  };

  const confirmDelete = (count: number) =>
    ask(count === 1 ? t("Delete 1 file for good?") : t("Delete {0} files for good?", count), t("Delete for Good"), {
      message: t("This can't be undone."),
      destructive: true,
    });

  /** Delete for Good: the files and the pages that went with them. */
  const deleteForGood = async (targets: Selected[]) => {
    if (!(await confirmDelete(targets.length))) return;
    setBusy(true);
    setError(null);
    for (const group of groups) {
      const keys = targets
        .filter((target) => target.destinationId === group.destinationId)
        .flatMap(({ item }) => [item.trashKey, ...item.companions]);
      if (keys.length === 0) continue;
      await api.trashDelete(group.destinationId, keys).catch((error) => setError(errorMessage(error)));
    }
    setBusy(false);
    await load();
  };

  /** Empty Trash: everything in one destination's trash. */
  const empty = async (group: TrashGroup) => {
    if (!(await confirmDelete(group.items.length))) return;
    setBusy(true);
    setError(null);
    await api.trashDelete(group.destinationId, group.allKeys).catch((error) => setError(errorMessage(error)));
    setBusy(false);
    await load();
  };

  // The local day when this PC deleted it; otherwise the trash folder's
  // day, which is UTC.
  const deletedOn = (item: TrashItem) =>
    item.deletedAt != null
      ? new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(new Date(item.deletedAt))
      : new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeZone: "UTC" }).format(new Date(`${item.deletedOn}T00:00:00Z`));

  const isEmpty = groups.every((group) => group.items.length === 0 && !group.error);

  return (
    <section className="requests-view" hidden={!active}>
      <div className="requests-toolbar">
        <Text size={500} weight="semibold">
          {t("Trash")}
        </Text>
        <div className="inline-row">
          {selected.length > 0 && (
            <>
              <Text size={200} className="secondary">
                {t("{0} files selected", selected.length)}
              </Text>
              <Button appearance="primary" disabled={busy} onClick={() => void restore(selected)}>
                {t("Restore")}
              </Button>
              <Button disabled={busy} onClick={() => void deleteForGood(selected)}>
                {t("Delete for Good…")}
              </Button>
            </>
          )}
          <Button icon={loading ? <Spinner size="tiny" /> : <ArrowSyncRegular />} disabled={loading} onClick={() => void load()}>
            {t("Reload")}
          </Button>
        </div>
      </div>
      {error && (
        <Text size={200} className="text-error">
          {error}
        </Text>
      )}
      {isEmpty ? (
        <div className="requests-empty">
          <Text weight="semibold" block>
            {t("The trash is empty")}
          </Text>
          <Text className="secondary" block>
            {t("Deleted files stay here for 30 days. Restoring one brings back its link.")}
          </Text>
        </div>
      ) : (
        groups.map((group) => (
          <div key={group.destinationId} className="requests-list">
            <div className="requests-toolbar">
              <Text weight="semibold">{group.destinationName}</Text>
              {group.allKeys.length > 0 && (
                <Button appearance="subtle" size="small" icon={<DeleteRegular />} disabled={busy} onClick={() => void empty(group)}>
                  {t("Empty Trash…")}
                </Button>
              )}
            </div>
            {group.error && (
              <Text size={200} className="text-error">
                {group.error}
              </Text>
            )}
            {group.items.map((item) => {
              const id = itemId(group.destinationId, item);
              const target = [{ destinationId: group.destinationId, item }];
              return (
                <div key={id} className="request-item">
                  <Checkbox checked={selection.has(id)} onChange={(_, data) => toggle(id, data.checked === true)} aria-label={item.name} />
                  <div className="grow">
                    <Text weight="semibold" block className="ellipsis" title={item.originalKey}>
                      {item.name}
                    </Text>
                    <Text size={200} className="secondary" block>
                      {[item.folder || "/", formatBytes(item.size, locale), `${t("Deleted")}: ${deletedOn(item)}`].join(" · ")}
                    </Text>
                    <Text size={200} className="secondary" block>
                      {item.daysLeft === 1 ? t("Deleted for good in 1 day") : t("Deleted for good in {0} days", item.daysLeft)}
                    </Text>
                  </div>
                  <Button disabled={busy} onClick={() => void restore(target)}>
                    {t("Restore")}
                  </Button>
                  <Button appearance="subtle" disabled={busy} onClick={() => void deleteForGood(target)}>
                    {t("Delete for Good…")}
                  </Button>
                </div>
              );
            })}
          </div>
        ))
      )}
      <ConfirmDialog
        open={question !== null}
        title={question?.title ?? ""}
        message={question?.message}
        confirmLabel={question?.confirmLabel ?? ""}
        destructive={question?.destructive}
        onCancel={() => answer(false)}
        onConfirm={() => answer(true)}
      />
    </section>
  );
}
