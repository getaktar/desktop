import { Button, MessageBar, MessageBarActions, MessageBarBody, Text } from "@fluentui/react-components";
import {
  AddRegular,
  ArrowDownloadRegular,
  ChevronDownRegular,
  ChevronRightRegular,
  DataBarVerticalRegular,
  DeleteRegular,
  DismissRegular,
  FolderListRegular,
  HistoryRegular,
  ImageMultipleRegular,
  LinkDismissRegular,
  MailInboxArrowDownRegular,
  StarRegular,
  TagRegular,
} from "@fluentui/react-icons";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { ConfirmDialog, ContextMenu, PromptDialog, type ContextMenuState, type MenuEntry } from "../components/Dialogs";
import { ProviderIcon } from "../components/FileVisuals";
import { api, errorMessage, events, hasKeys, usesTrash, type DestinationConfig } from "../lib/api";
import { formatRecord, storageLocation } from "../lib/format";
import { useDestinations, useHistory, useJobs, useLibraryOverview, useRequests, useSettings, useTauriEvent } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { libraryApi, libraryErrorMessage, tagColors, type CommandError, type Group } from "../lib/library";
import { BucketView } from "./library/BucketView";
import { useBulkActions } from "./library/BulkActions";
import { GalleriesView } from "./library/GalleriesView";
import { HistoryView, type LibraryFilter } from "./library/HistoryView";
import { tagColorName, tagColorValue } from "./library/LibraryBits";
import { RequestsView } from "./library/RequestsView";
import { StatisticsView } from "./library/StatisticsView";
import { TrashView } from "./library/TrashView";
import { SyncStatusButton } from "./library/SyncStatusButton";
import { useLinkHealth } from "../lib/linkHealth";
import { forgetGoneUsedUp, ownLinkSeenUsedUp } from "../lib/ownLink";
import { withoutUsedUp } from "../lib/usedUp";
import { GlobalLayouts } from "./library/GlobalLayouts";
import { historyLayouts, layoutForDigit, sidebarless, useLibraryLayout, type LibraryLayout } from "./library/layouts";

type Source =
  | { kind: "history"; filter: LibraryFilter | null }
  | { kind: "requests" }
  | { kind: "trash" }
  | { kind: "galleries" }
  | { kind: "statistics" }
  | { kind: "bucket"; id: string };

/** Uploads into a bucket view's open folder; resolves to how many files
 * were queued. */
export type BucketUpload = (paths: string[]) => Promise<number>;

/** A browser is rebuilt when its destination's connection settings change,
 * but not when only the default destination changes. */
function browserKey(destination: DestinationConfig) {
  const { isDefault: _ignored, ...rest } = destination;
  return JSON.stringify(rest);
}

/** The Library window: upload history, plus a live browser for each
 * destination's bucket. */
export default function Library() {
  const { t } = useI18n();
  const [allDestinations] = useDestinations();
  /** Only storage with keys can be browsed: a custom uploader's server
   * names its files and lists none. */
  const destinations = useMemo(() => allDestinations.filter(hasKeys), [allDestinations]);
  const [source, setSource] = useState<Source>({ kind: "history", filter: null });
  const [overview] = useLibraryOverview();
  const [records] = useHistory();
  // Records deleted for good leave the kept used-up list (an empty list is
  // also what shows before history loads, so it keeps the list).
  useEffect(() => {
    if (records.length > 0) forgetGoneUsedUp(records);
  }, [records]);
  const [jobs] = useJobs();
  const [requests] = useRequests();
  const [settings] = useSettings();
  const [layout, setLayoutState] = useLibraryLayout();
  const bulk = useBulkActions();
  const [tagsOpen, setTagsOpen] = useState(true);
  const [selectRequest, setSelectRequest] = useState<string[] | null>(null);
  const [groupMenu, setGroupMenu] = useState<ContextMenuState | null>(null);
  const [renaming, setRenaming] = useState<Group | null>(null);
  const [merging, setMerging] = useState<{ group: Group; name: string; into: string } | null>(null);
  const [deletingGroup, setDeletingGroup] = useState<Group | null>(null);
  const [creatingCollection, setCreatingCollection] = useState(false);
  const [groupError, setGroupError] = useState<string | null>(null);
  // Buckets opened so far stay mounted (hidden), so switching back returns
  // to the folder you were in.
  const [visited, setVisited] = useState<string[]>([]);
  const [isDropTargeted, setIsDropTargeted] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const uploadTargets = useRef(new Map<string, BucketUpload>());
  const sourceRef = useRef(source);
  sourceRef.current = source;
  const tRef = useRef(t);
  tRef.current = t;

  const clearSelectRequest = useCallback(() => setSelectRequest(null), []);

  const registerUpload = useCallback((id: string, upload: BucketUpload | null) => {
    if (upload) uploadTargets.current.set(id, upload);
    else uploadTargets.current.delete(id);
  }, []);

  useEffect(() => {
    if (source.kind === "bucket" && !destinations.some((destination) => destination.id === source.id)) {
      setSource({ kind: "history", filter: null });
    }
    if (source.kind === "trash" && !allDestinations.some(usesTrash)) {
      setSource({ kind: "history", filter: null });
    }
    setVisited((current) => current.filter((id) => destinations.some((destination) => destination.id === id)));
  }, [destinations, source]);

  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") {
        setIsDropTargeted(true);
      } else if (payload.type === "leave") {
        setIsDropTargeted(false);
      } else if (payload.type === "drop") {
        setIsDropTargeted(false);
        // Virtual items (an Outlook attachment, an image dragged out of a
        // browser) arrive without a file path.
        if (payload.paths.length === 0) {
          setNotice(tRef.current("This item can’t be uploaded. Save it as a file first, then drop the file."));
          return;
        }
        const current = sourceRef.current;
        const bucketUpload = current.kind === "bucket" ? uploadTargets.current.get(current.id) : undefined;
        const queued = bucketUpload ? bucketUpload(payload.paths) : api.uploadFiles(payload.paths);
        queued
          .then((count) =>
            setNotice(count === 0 ? tRef.current("This item can’t be uploaded. Save it as a file first, then drop the file.") : null),
          )
          .catch(() => {});
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  // A tag or collection that was deleted (here or elsewhere) goes back to History.
  useEffect(() => {
    if (source.kind !== "history" || !source.filter || source.filter.kind === "starred" || source.filter.kind === "broken") return;
    const { kind, id } = source.filter;
    const groups = kind === "tag" ? overview.tags : overview.collections;
    if (overview.tags.length + overview.collections.length > 0 && !groups.some((group) => group.id === id)) {
      setSource({ kind: "history", filter: null });
    }
  }, [overview, source]);

  /** A layout without the sidebar shows History: nothing else could be
   * reached from it. */
  const setLayout = useCallback(
    (next: LibraryLayout) => {
      if (sidebarless.has(next) && sourceRef.current.kind !== "history") setSource({ kind: "history", filter: null });
      setLayoutState(next);
    },
    [setLayoutState],
  );

  // Ctrl+0 is the standard layout, Ctrl+1 to Ctrl+9 the next nine.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.shiftKey || event.metaKey || !/^[0-9]$/.test(event.key)) return;
      const next = layoutForDigit(Number(event.key));
      if (!next) return;
      event.preventDefault();
      setLayout(next);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [setLayout]);

  // Picking something in the sidebar while a whole-library layout shows
  // goes back to the standard one, which shows it.
  const shownSource = useRef(source);
  useEffect(() => {
    if (shownSource.current !== source && !historyLayouts.has(layout)) setLayoutState("standard");
    shownSource.current = source;
  }, [source]);

  const isGlobal = !historyLayouts.has(layout);

  const chooseAndUpload = async () => {
    const paths = await openDialog({ multiple: true, directory: false });
    if (Array.isArray(paths) && paths.length > 0) api.uploadFiles(paths);
  };

  const linkHealth = useLinkHealth();
  const brokenCount = Object.values(linkHealth.entries).filter((entry) => entry.broken).length;

  const isFilter = (filter: LibraryFilter | null) =>
    source.kind === "history" && JSON.stringify(source.filter) === JSON.stringify(filter);

  const openUploads = (ids: string[]) => {
    setSource({ kind: "history", filter: null });
    setSelectRequest(ids);
  };

  // A widget's thumbnail (aktar://widget/show): that upload, whether this
  // window was open already or not.
  const takeReveal = () => {
    api
      .takeLibraryReveal()
      .then((id) => {
        if (id) openUploads([id]);
      })
      .catch(() => {});
  };
  useEffect(takeReveal, []);
  useTauriEvent(events.libraryReveal, takeReveal);

  const membersOf = (group: Group) =>
    records.filter((record) => (group.kind === "tag" ? record.tagIds ?? [] : record.collectionIds ?? []).includes(group.id)).map((record) => record.id);

  const groupMenuItems = (group: Group): MenuEntry[] => [
    { label: t("Rename…"), onClick: () => setRenaming(group) },
    ...(group.kind === "tag"
      ? [
          {
            submenu: t("Color"),
            items: [
              { label: t("None"), onClick: () => void libraryApi.setTagColor(group.id, null) },
              ...tagColors.map((color) => ({ label: tagColorName(color, t), onClick: () => void libraryApi.setTagColor(group.id, color) })),
            ],
          } as MenuEntry,
        ]
      : [{ label: t("Share as Gallery…"), onClick: () => void bulk.start({ kind: "gallery", ids: membersOf(group) }) }]),
    "divider",
    { label: group.kind === "tag" ? t("Delete Tag…") : t("Delete Collection…"), destructive: true, onClick: () => setDeletingGroup(group) },
  ];

  const rename = async (group: Group, name: string, merge: boolean) => {
    try {
      await libraryApi.renameGroup(group.kind, group.id, name, merge);
    } catch (error) {
      const failure = error as CommandError;
      if (!merge && failure?.existingName) {
        setMerging({ group, name, into: failure.existingName });
      } else {
        setGroupError(libraryErrorMessage(error));
      }
    }
  };

  const groupButton = (group: Group, icon: React.ReactNode) => {
    const filter: LibraryFilter = { kind: group.kind === "tag" ? "tag" : "collection", id: group.id };
    return (
      <button
        type="button"
        key={group.id}
        title={group.name}
        data-collection-drop={group.kind === "collection" ? group.id : undefined}
        className={`source ${isFilter(filter) ? "source-selected" : ""}`}
        onClick={() => setSource({ kind: "history", filter })}
        onContextMenu={(event) => {
          event.preventDefault();
          setGroupMenu({ x: event.clientX, y: event.clientY, items: groupMenuItems(group) });
        }}
      >
        {group.kind === "tag" && group.color ? <span className="tag-dot tag-dot-large" style={{ background: tagColorValue(group.color) }} /> : icon}
        <span className="ellipsis source-name">{group.name}</span>
        <span className="source-count">{group.count}</span>
      </button>
    );
  };

  const openBucket = (id: string) => {
    setVisited((current) => (current.includes(id) ? current : [...current, id]));
    setSource({ kind: "bucket", id });
  };

  return (
    <div className={`library ${sidebarless.has(layout) ? "library-no-sources" : ""} ${layout === "table" ? "library-compact-sources" : ""}`}>
      <nav className="library-sources" hidden={sidebarless.has(layout)}>
        <Text size={200} weight="semibold" className="secondary sources-heading">
          {t("Library")}
        </Text>
        <button
          type="button"
          className={`source ${isFilter(null) ? "source-selected" : ""}`}
          onClick={() => setSource({ kind: "history", filter: null })}
        >
          <HistoryRegular fontSize={18} />
          <span className="ellipsis">{t("History")}</span>
        </button>
        <button
          type="button"
          className={`source ${isFilter({ kind: "starred" }) ? "source-selected" : ""}`}
          onClick={() => setSource({ kind: "history", filter: { kind: "starred" } })}
        >
          <StarRegular fontSize={18} />
          <span className="ellipsis source-name">{t("Starred")}</span>
          <span className="source-count">{overview.starred}</span>
        </button>
        <button
          type="button"
          className={`source ${isFilter({ kind: "broken" }) ? "source-selected" : ""}`}
          onClick={() => setSource({ kind: "history", filter: { kind: "broken" } })}
        >
          <LinkDismissRegular fontSize={18} />
          <span className="ellipsis source-name">{t("Broken Links")}</span>
          {brokenCount > 0 && <span className="source-count">{brokenCount}</span>}
        </button>
        <button
          type="button"
          className={`source ${source.kind === "requests" ? "source-selected" : ""}`}
          onClick={() => setSource({ kind: "requests" })}
        >
          <MailInboxArrowDownRegular fontSize={18} />
          <span className="ellipsis">{t("Requests")}</span>
        </button>
        {destinations.some(usesTrash) && (
          <button
            type="button"
            className={`source ${source.kind === "trash" ? "source-selected" : ""}`}
            onClick={() => setSource({ kind: "trash" })}
          >
            <DeleteRegular fontSize={18} />
            <span className="ellipsis">{t("Trash")}</span>
          </button>
        )}
        {overview.galleries.length > 0 && (
          <button
            type="button"
            className={`source ${source.kind === "galleries" ? "source-selected" : ""}`}
            onClick={() => setSource({ kind: "galleries" })}
          >
            <ImageMultipleRegular fontSize={18} />
            <span className="ellipsis source-name">{t("Galleries")}</span>
            <span className="source-count">{overview.galleries.length}</span>
          </button>
        )}
        <button
          type="button"
          className={`source ${source.kind === "statistics" ? "source-selected" : ""}`}
          onClick={() => setSource({ kind: "statistics" })}
        >
          <DataBarVerticalRegular fontSize={18} />
          <span className="ellipsis">{t("Statistics")}</span>
        </button>
        <div className="sources-heading sources-heading-row">
          <Text size={200} weight="semibold" className="secondary">
            {t("Collections")}
          </Text>
          <Button
            size="small"
            appearance="transparent"
            icon={<AddRegular />}
            aria-label={t("New Collection")}
            title={t("New Collection")}
            onClick={() => setCreatingCollection(true)}
          />
        </div>
        {overview.collections.map((collection) => groupButton(collection, <FolderListRegular fontSize={18} />))}
        {overview.tags.length > 0 && (
          <button type="button" className="sources-heading sources-heading-row sources-toggle" onClick={() => setTagsOpen((open) => !open)}>
            <Text size={200} weight="semibold" className="secondary">
              {t("Tags")}
            </Text>
            {tagsOpen ? <ChevronDownRegular className="secondary" /> : <ChevronRightRegular className="secondary" />}
          </button>
        )}
        {tagsOpen && overview.tags.map((tag) => groupButton(tag, <TagRegular fontSize={18} />))}
        {destinations.length > 0 && (
          <Text size={200} weight="semibold" className="secondary sources-heading">
            {t("Buckets")}
          </Text>
        )}
        {destinations.map((destination) => (
          <button
            type="button"
            key={destination.id}
            title={storageLocation(destination)}
            className={`source ${source.kind === "bucket" && source.id === destination.id ? "source-selected" : ""}`}
            onClick={() => openBucket(destination.id)}
          >
            <ProviderIcon preset={destination.preset} size={18} />
            <span className="ellipsis">{destination.name}</span>
          </button>
        ))}
        <SyncStatusButton />
      </nav>

      {isGlobal && (
        <div className="library-layout">
          <GlobalLayouts
            layout={layout}
            onLayout={setLayout}
            records={records}
            jobs={jobs.filter((job) => job.state.kind !== "succeeded" && job.state.kind !== "cancelled")}
            destinations={allDestinations}
            overview={overview}
            linkHealth={linkHealth}
            requests={requests}
            copy={(targets) => {
              // Known used-up own links are skipped (docs/aktar-edge.md, E2);
              // with nothing left the bulk alert says so.
              const copyable = withoutUsedUp(targets, ownLinkSeenUsedUp);
              if (copyable.length === 0 && targets.length > 0) bulk.alert(t("None of these can be used for this"), t("{0} ({1})", t("Used up"), targets.length));
              else if (copyable.length > 0) void api.copyText(copyable.map((record) => formatRecord(record, settings?.outputMode ?? "url", settings?.customTemplate)).join("\n"));
            }}
            openUploads={(ids) => {
              setLayoutState("standard");
              openUploads(ids);
            }}
            openBroken={() => {
              setLayoutState("standard");
              setSource({ kind: "history", filter: { kind: "broken" } });
            }}
            openCollection={(collection) => {
              setLayoutState("grid");
              setSource({ kind: "history", filter: { kind: "collection", id: collection.id } });
            }}
            openRequests={() => {
              setLayoutState("standard");
              setSource({ kind: "requests" });
            }}
            newCollection={() => setCreatingCollection(true)}
            onUpload={chooseAndUpload}
          />
        </div>
      )}
      <HistoryView
        layout={isGlobal ? "standard" : layout}
        onLayout={setLayout}
        active={source.kind === "history" && !isGlobal}
        filter={source.kind === "history" ? source.filter : null}
        onClearFilter={() => setSource({ kind: "history", filter: null })}
        overview={overview}
        selectRequest={selectRequest}
        onSelectHandled={clearSelectRequest}
      />
      <GalleriesView active={source.kind === "galleries" && !isGlobal} galleries={overview.galleries} onSelectUploads={openUploads} />
      <StatisticsView active={source.kind === "statistics" && !isGlobal} onOpenUpload={(id) => openUploads([id])} />
      <RequestsView active={source.kind === "requests" && !isGlobal} />
      <TrashView active={source.kind === "trash" && !isGlobal} />
      {visited.map((id) => {
        const destination = destinations.find((candidate) => candidate.id === id);
        if (!destination) return null;
        return (
          <BucketView
            key={browserKey(destination)}
            destination={destination}
            active={source.kind === "bucket" && source.id === id && !isGlobal}
            registerUpload={registerUpload}
          />
        );
      })}

      <ContextMenu state={groupMenu} onClose={() => setGroupMenu(null)} />
      <PromptDialog
        open={renaming !== null}
        title={renaming?.kind === "tag" ? t("Rename Tag") : t("Rename Collection")}
        label={t("Name")}
        initialValue={renaming?.name ?? ""}
        confirmLabel={t("Rename")}
        onCancel={() => setRenaming(null)}
        onConfirm={(name) => {
          const group = renaming;
          setRenaming(null);
          if (group) void rename(group, name, false);
        }}
      />
      <ConfirmDialog
        open={merging !== null}
        title={t("Merge “{0}” into “{1}”?", merging?.group.name ?? "", merging?.into ?? "")}
        message={t("Every upload in “{0}” moves to “{1}”.", merging?.group.name ?? "", merging?.into ?? "")}
        confirmLabel={t("Merge")}
        onCancel={() => setMerging(null)}
        onConfirm={() => {
          const pending = merging;
          setMerging(null);
          if (pending) void rename(pending.group, pending.name, true);
        }}
      />
      <ConfirmDialog
        open={deletingGroup !== null}
        title={deletingGroup?.kind === "tag" ? t("Delete the tag “{0}”?", deletingGroup?.name ?? "") : t("Delete the collection “{0}”?", deletingGroup?.name ?? "")}
        message={
          deletingGroup?.kind === "tag"
            ? t("It’s removed from {0} uploads. The uploads themselves stay.", deletingGroup?.count ?? 0)
            : t("The {0} uploads in it stay in your history and storage.", deletingGroup?.count ?? 0)
        }
        confirmLabel={deletingGroup?.kind === "tag" ? t("Delete Tag") : t("Delete Collection")}
        destructive
        onCancel={() => setDeletingGroup(null)}
        onConfirm={() => {
          const group = deletingGroup;
          setDeletingGroup(null);
          if (group) libraryApi.deleteGroup(group.kind, group.id).catch((error) => setGroupError(libraryErrorMessage(error)));
        }}
      />
      <PromptDialog
        open={creatingCollection}
        title={t("New Collection")}
        label={t("Name")}
        initialValue=""
        confirmLabel={t("Create")}
        validate={async (name) => {
          try {
            await libraryApi.createGroup("collection", name);
            return null;
          } catch (error) {
            return errorMessage(error);
          }
        }}
        onCancel={() => setCreatingCollection(false)}
        onConfirm={() => setCreatingCollection(false)}
      />
      {groupError && (
        <div className="library-notice">
          <MessageBar intent="error">
            <MessageBarBody>{groupError}</MessageBarBody>
            <MessageBarActions
              containerAction={<Button appearance="transparent" icon={<DismissRegular />} aria-label={t("Close")} onClick={() => setGroupError(null)} />}
            />
          </MessageBar>
        </div>
      )}
      {bulk.element}
      {notice && (
        <div className="library-notice">
          <MessageBar intent="info">
            <MessageBarBody>{notice}</MessageBarBody>
            <MessageBarActions
              containerAction={
                <Button appearance="transparent" icon={<DismissRegular />} aria-label={t("Close")} onClick={() => setNotice(null)} />
              }
            />
          </MessageBar>
        </div>
      )}

      {isDropTargeted && (
        <div className="drop-overlay">
          <div className="drop-overlay-frame">
            <ArrowDownloadRegular fontSize={40} className="accent" />
            <Text size={500} weight="semibold">
              {t("Release to upload")}
            </Text>
          </div>
        </div>
      )}
    </div>
  );
}
