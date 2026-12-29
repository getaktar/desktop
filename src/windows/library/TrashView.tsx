import { Button, Checkbox, Spinner, Text } from "@fluentui/react-components";
import { ArrowSyncRegular, DeleteRegular } from "@fluentui/react-icons";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, type TrashGroup, type TrashItem } from "../../lib/api";
import { formatBytes } from "../../lib/format";
import { useGrowingCount } from "../../lib/hooks";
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
export const TrashView = memo(function TrashView({ active }: { active: boolean }) {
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
  const dayFormats = useMemo(
    () => ({
      local: new Intl.DateTimeFormat(locale, { dateStyle: "medium" }),
      utc: new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeZone: "UTC" }),
    }),
    [locale],
  );

  // What the rows call: always this render's, behind functions that stay the
  // same, so checking one box isn't a render of every row.
  const latest = useRef<TrashRowActions | null>(null);
  latest.current = {
    toggle,
    restore: (destinationId, item) => void restore([{ destinationId, item }]),
    deleteForGood: (destinationId, item) => void deleteForGood([{ destinationId, item }]),
  };
  const rowActions = useMemo<TrashRowActions>(
    () => ({
      toggle: (id, checked) => latest.current?.toggle(id, checked),
      restore: (destinationId, item) => latest.current?.restore(destinationId, item),
      deleteForGood: (destinationId, item) => latest.current?.deleteForGood(destinationId, item),
    }),
    [],
  );

  const total = groups.reduce((sum, group) => sum + group.items.length, 0);
  const { count, hasMore, end } = useGrowingCount(total, 200, ".requests-view");
  let left = count;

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
        groups.map((group) => {
          const items = group.items.slice(0, Math.max(0, left));
          left -= items.length;
          return (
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
              {items.map((item) => {
                const id = itemId(group.destinationId, item);
                const day =
                  item.deletedAt != null
                    ? dayFormats.local.format(new Date(item.deletedAt))
                    : dayFormats.utc.format(new Date(`${item.deletedOn}T00:00:00Z`));
                return (
                  <TrashRow
                    key={id}
                    id={id}
                    destinationId={group.destinationId}
                    item={item}
                    day={day}
                    checked={selection.has(id)}
                    busy={busy}
                    actions={rowActions}
                  />
                );
              })}
            </div>
          );
        })
      )}
      {hasMore && <div ref={end} aria-hidden />}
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
});

interface TrashRowActions {
  toggle: (id: string, checked: boolean) => void;
  restore: (destinationId: string, item: TrashItem) => void;
  deleteForGood: (destinationId: string, item: TrashItem) => void;
}

const TrashRow = memo(function TrashRow(props: {
  id: string;
  destinationId: string;
  item: TrashItem;
  day: string;
  checked: boolean;
  busy: boolean;
  actions: TrashRowActions;
}) {
  const { t, locale } = useI18n();
  const { id, destinationId, item, busy, actions } = props;
  return (
    <div className="request-item">
      <Checkbox checked={props.checked} onChange={(_, data) => actions.toggle(id, data.checked === true)} aria-label={item.name} />
      <div className="grow">
        <Text weight="semibold" block className="ellipsis" title={item.originalKey}>
          {item.name}
        </Text>
        <Text size={200} className="secondary" block>
          {[item.folder || "/", formatBytes(item.size, locale), `${t("Deleted")}: ${props.day}`].join(" · ")}
        </Text>
        <Text size={200} className="secondary" block>
          {item.daysLeft === 1 ? t("Deleted for good in 1 day") : t("Deleted for good in {0} days", item.daysLeft)}
        </Text>
      </div>
      <Button disabled={busy} onClick={() => actions.restore(destinationId, item)}>
        {t("Restore")}
      </Button>
      <Button appearance="subtle" disabled={busy} onClick={() => actions.deleteForGood(destinationId, item)}>
        {t("Delete for Good…")}
      </Button>
    </div>
  );
});
