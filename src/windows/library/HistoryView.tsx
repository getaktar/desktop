import {
  Button,
  Dialog,
  DialogBody,
  DialogSurface,
  DialogTitle,
  DialogActions,
  DialogContent,
  Link,
  Menu,
  MenuItemRadio,
  MenuList,
  MenuPopover,
  MenuTrigger,
  MessageBar,
  MessageBarActions,
  MessageBarBody,
  ProgressBar,
  SearchBox,
  Spinner,
  Text,
} from "@fluentui/react-components";
import {
  AddRegular,
  CheckmarkRegular,
  ChevronDownRegular,
  CopyRegular,
  DismissRegular,
  ErrorCircleFilled,
  WarningFilled,
  MoreHorizontalRegular,
  QrCodeRegular,
  StarRegular,
  TrayItemAddRegular,
} from "@fluentui/react-icons";
import { message, open as openDialog } from "@tauri-apps/plugin-dialog";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";

import { AlertDialog, ConfirmDialog, ContextMenu, MenuEntries, PromptDialog, type ContextMenuState, type MenuEntry } from "../../components/Dialogs";
import { ExpiryBadge, FileIcon, Thumbnail, useThumbnailURL } from "../../components/FileVisuals";
import CombineDialog from "../../components/CombineDialog";
import { EditGalleryDialog } from "../../components/EditGalleryDialog";
import { JobStatusLine } from "../../components/JobStatus";
import { RecordImage, RecordPreview } from "../../components/Preview";
import { QrCodeDialog } from "../../components/QrCodeDialog";
import { TranscribingLine, TranscriptDialogHost, transcriptMenu } from "../../components/TranscriptViews";
import { useTranscripts, type TranscriptsState } from "../../lib/transcripts";
import { linkHealthApi, useLinkHealth, type LinkHealthEntry, type LinkHealthOverview } from "../../lib/linkHealth";
import { capturesApi, COMBINE_MAX, COMBINE_MIN, useCaptureIds } from "../../lib/captures";
import { shortLinkMenu } from "../../components/shortLinkMenu";
import { temporaryLinkMenu } from "../../components/temporaryLinkMenu";
import {
  api,
  canDeleteRemotely,
  canDo,
  destinationOf,
  errorMessage,
  expiryDurations,
  hasKeys,
  isLimitedKey,
  presetCapabilities,
  temporaryLinkDurations,
  type DestinationConfig,
  type Job,
  type MirrorCopy,
  type UploadRecord,
} from "../../lib/api";
import { dayBucket, deleteMessage, durationLabel, formatBytes, formatDateTime, formatRecord, formatTime, recordLink, shortDay, temporaryLinkTitle } from "../../lib/format";
import { hasTextSelection, useDestinations, useActiveJobs, useFlag, useGrowingCount, useHasActiveJobs, useHistory, useSelection, useSettings } from "../../lib/hooks";
import { sameValue } from "../../lib/sharedValue";
import { useI18n, type Translate } from "../../lib/i18n";
import { complete, completionAt, foldName, libraryApi, type GalleryTarget, type Group, type LibraryOverview, type SearchResult, type Snippet } from "../../lib/library";
import { DetailRow, LinkSection } from "./BucketView";
import { useBulkActions, type BulkActions } from "./BulkActions";
import {
  CollectionsEditor,
  FilterChip,
  NoteEditor,
  NoteGlyph,
  SearchHelpButton,
  SnippetLine,
  StarButton,
  StarGlyph,
  TagChips,
  TagTokenField,
  TagsEditor,
} from "./LibraryBits";
import { ShortLinkSection } from "./ShortLinkSection";
import { EdgeViewsSection } from "./EdgeViews";
import { EdgeLinksSection } from "./EdgeLinks";
import { ownLinkSeenUsedUp, useOwnLinkUsedUp } from "../../lib/ownLink";
import { goesToTrash, withoutUsedUp } from "../../lib/usedUp";
import { EdgeFeedbackSection } from "./EdgeFeedback";
import { LimitedLinkDialog, UntilDateDialog } from "../../components/EdgeLinkDialogs";
import { HistoryLayouts } from "./HistoryLayouts";
import { ViewMenuButton, type LibraryLayout } from "./layouts";
import { BrokenLinksPage, brokenRowLabel } from "./BrokenLinksPage";
import { MiddleText } from "../../components/MiddleText";

/** What the History list is narrowed to from the Library sidebar. */
export type LibraryFilter = { kind: "starred" } | { kind: "broken" } | { kind: "tag"; id: string } | { kind: "collection"; id: string };

function matchesFilter(record: UploadRecord, filter: LibraryFilter | null, health: LinkHealthOverview["entries"] | null) {
  if (!filter) return true;
  if (filter.kind === "starred") return !!record.starredAt;
  if (filter.kind === "broken") return !!health?.[record.id]?.broken;
  if (filter.kind === "tag") return (record.tagIds ?? []).includes(filter.id);
  return (record.collectionIds ?? []).includes(filter.id);
}

/** The filter for every watched folder's uploads, next to the destinations. */
const WATCHED_FILTER = "watched";

const NO_SNIPPETS: Record<string, Snippet> = {};

/** "Watched: Screenshots" for a watched folder's upload. */
function sourceLabel(record: UploadRecord, t: ReturnType<typeof useI18n>["t"]) {
  if (record.source?.startsWith("request:")) return record.sourceName ? t("Request: {0}", record.sourceName) : t("Request");
  if (record.source === "sharex") return "ShareX";
  // Imported from another service (Aktar Edge, N4).
  if (record.source === "zipline") return "Zipline";
  if (record.source === "chibisafe") return "chibisafe";
  if (record.source === "xbackbone") return "XBackBone";
  if (record.source === "shareOnce") return t("Share Once");
  return record.source?.startsWith("watchedFolder:") ? t("Watched: {0}", record.sourceName ?? "") : null;
}

export function HistoryView({
  active,
  filter,
  onClearFilter,
  overview,
  selectRequest,
  onSelectHandled,
  layout,
  onLayout,
}: {
  /** Standard, or one of the layouts over the History list. */
  layout: LibraryLayout;
  onLayout: (layout: LibraryLayout) => void;
  active: boolean;
  filter: LibraryFilter | null;
  onClearFilter: () => void;
  overview: LibraryOverview;
  /** Uploads to select (a gallery's Select Uploads, Statistics' largest files). */
  selectRequest: string[] | null;
  onSelectHandled: () => void;
}) {
  const { t, locale } = useI18n();
  const [records] = useHistory();
  const captureIds = useCaptureIds();
  const transcripts = useTranscripts();
  const linkHealth = useLinkHealth();
  const bulk = useBulkActions();
  const [searchResult, setSearchResult] = useState<(SearchResult & { query: string }) | null>(null);
  const [newCollectionFor, setNewCollectionFor] = useState<string[] | null>(null);
  const [taggingIds, setTaggingIds] = useState<string[] | null>(null);
  const [combiningIds, setCombiningIds] = useState<string[] | null>(null);
  const [completionIndex, setCompletionIndex] = useState(0);
  const [libraryError, setLibraryError] = useState<string | null>(null);
  const hasActiveJobs = useHasActiveJobs();
  const [settings] = useSettings();
  const [searchText, setSearchText] = useState("");
  const [destinationFilter, setDestinationFilter] = useState<string | null>(null);
  /** History Sync: all devices, destinations on this device only, or the
   * uploads one device made ("this" for this one). */
  const [deviceFilter, setDeviceFilter] = useState<string>("all");
  const [pendingDeletion, setPendingDeletion] = useState<UploadRecord[]>([]);
  const [deleting, setDeleting] = useState<Set<string>>(new Set());
  const [deletionErrors, setDeletionErrors] = useState<Record<string, string>>({});
  const [zoomed, setZoomed] = useState<UploadRecord | null>(null);
  const [destinations] = useDestinations();
  const [qrRecord, setQrRecord] = useState<UploadRecord | null>(null);
  // Limited Link… (docs/aktar-edge.md, E2), and a count that makes the
  // details' Edge links read again when one was made.
  const [limitedRecord, setLimitedRecord] = useState<UploadRecord | null>(null);
  const [edgeLinksVersion, setEdgeLinksVersion] = useState(0);
  // Copy Temporary Link › Until a Date… (E3).
  const [untilDateRecord, setUntilDateRecord] = useState<UploadRecord | null>(null);
  const edgeLinkActions = { onUntilDate: setUntilDateRecord, onMade: () => setEdgeLinksVersion((value) => value + 1) };
  /** Close Link asks first. */
  const [pendingClose, setPendingClose] = useState<UploadRecord | null>(null);
  const [editingGallery, setEditingGallery] = useState<GalleryTarget | null>(null);
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const searchBox = useRef<HTMLInputElement>(null);

  const availableDestinations = useMemo(() => {
    const seen = new Map<string, string>();
    for (const record of records) if (!seen.has(record.destinationId)) seen.set(record.destinationId, record.destinationName);
    return [...seen.entries()].map(([id, name]) => ({ id, name }));
  }, [records]);

  const hasWatched = useMemo(() => records.some((record) => record.source?.startsWith("watchedFolder:")), [records]);

  /** Whether the upload's destination is on this device (a synced
   * record's may not be: shown greyed, storage actions off). */
  const isHere = (record: UploadRecord) => !!destinationOf(record, destinations);
  const origins = useMemo(() => {
    const seen = new Map<string, string>();
    for (const record of records) if (record.origin && !seen.has(record.origin)) seen.set(record.origin, record.originName ?? record.origin);
    return [...seen.entries()].map(([id, name]) => ({ id, name }));
  }, [records]);
  const hasSynced = origins.length > 0 || records.some((record) => !isHere(record));
  const matchesDevice = (record: UploadRecord) =>
    deviceFilter === "all" ? true : deviceFilter === "here" ? isHere(record) : deviceFilter === "this" ? !record.origin : record.origin === deviceFilter;

  // The search syntax runs in Rust (library::search), which also reads
  // the text found in images; the list keeps its last result meanwhile.
  const query = searchText.trim();
  useEffect(() => {
    if (!query) {
      setSearchResult(null);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      libraryApi
        .search(query)
        .then((result) => current && setSearchResult({ ...result, query }))
        .catch(() => {});
    }, 150);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query, records]);

  // Only the broken links' list changes with a link check.
  const filterHealth = filter?.kind === "broken" ? linkHealth.entries : null;
  const filtered = useMemo(() => {
    const matched = query && searchResult ? new Set(searchResult.ids) : null;
    return records.filter(
      (record) =>
        matchesFilter(record, filter, filterHealth) &&
        (!destinationFilter ||
          (destinationFilter === WATCHED_FILTER ? record.source?.startsWith("watchedFolder:") : record.destinationId === destinationFilter)) &&
        matchesDevice(record) &&
        (!matched || matched.has(record.id)),
    );
  }, [records, query, searchResult, destinationFilter, filter, deviceFilter, destinations, filterHealth]);

  const snippets = query && searchResult ? searchResult.snippets : NO_SNIPPETS;
  const tags = overview.tags;
  const collections = overview.collections;
  const filterGroup =
    filter?.kind === "tag" ? tags.find((tag) => tag.id === filter.id) : filter?.kind === "collection" ? collections.find((group) => group.id === filter.id) : undefined;
  const filterLabelText =
    filter?.kind === "starred"
      ? t("Starred")
      : filter?.kind === "broken"
        ? t("Broken Links")
      : filter?.kind === "tag"
        ? t("Tag: {0}", filterGroup?.name ?? "")
        : filter?.kind === "collection"
          ? t("Collection: {0}", filterGroup?.name ?? "")
          : null;

  // The tag: / in: name being typed, for the completion menu.
  const completion = completionAt(searchText);
  const completions = useMemo(() => {
    if (!completion) return [];
    const prefix = foldName(completion.prefix);
    const groups = completion.kind === "tag" ? tags : collections;
    return groups.filter((group) => group.foldedName.startsWith(prefix)).slice(0, 8);
  }, [completion?.kind, completion?.prefix, tags, collections]);

  const ids = useMemo(() => filtered.map((record) => record.id), [filtered]);
  const selection = useSelection(ids);
  const selectedRecords = filtered.filter((record) => selection.selected.has(record.id));

  // Scrolls to an upload; one the list hasn't got to yet is added to it
  // first (HistoryRows).
  const [rowToShow, setRowToShow] = useState<{ id: string } | null>(null);
  const showRow = useCallback((id: string) => {
    const row = document.getElementById(`record-${id}`);
    if (row) row.scrollIntoView({ block: "nearest" });
    else setRowToShow({ id });
  }, []);

  // Select the newest upload when nothing is selected yet, where the
  // layout has a details pane to fill.
  const selectionIsEmpty = selection.selected.size === 0;
  const selectRecords = selection.set;
  const fillsDetails = layout === "standard" || layout === "grid" || layout === "viewer";
  useEffect(() => {
    if (fillsDetails && selectionIsEmpty && ids.length > 0) selectRecords([ids[0]]);
  }, [ids, selectionIsEmpty, selectRecords, fillsDetails]);

  // Asked from elsewhere (a gallery, Statistics): those uploads selected.
  useEffect(() => {
    if (!selectRequest || !active) return;
    const there = new Set(ids);
    const wanted = selectRequest.filter((id) => there.has(id));
    if (wanted.length > 0 || records.length > 0) {
      selectRecords(wanted);
      if (wanted[0]) window.setTimeout(() => showRow(wanted[0]), 0);
      onSelectHandled();
    }
  }, [selectRequest, active, ids, records.length, selectRecords, onSelectHandled, showRow]);

  // "Today" is another day after midnight.
  const today = new Date().toDateString();
  const sections = useMemo(() => {
    if (filtered.length <= 1) return filtered.length ? [{ key: "all", title: "", records: filtered }] : [];
    const order: DaySection[] = [];
    const byKey = new Map<string, DaySection>();
    for (const record of filtered) {
      const bucket = dayBucket(record.createdAt, locale, t);
      let section = byKey.get(bucket.key);
      if (!section) {
        section = { key: bucket.key, title: bucket.title, records: [] };
        byKey.set(bucket.key, section);
        order.push(section);
      }
      section.records.push(record);
    }
    return order;
  }, [filtered, locale, t, today]);

  // A record whose own limited link is known to be used up is skipped: its
  // link no longer opens (docs/aktar-edge.md, E2). With nothing left, the
  // clipboard stays as it was and the bulk alert says so.
  const copyAll = (targets: UploadRecord[], mode: "url" | "markdown" | "html" | "custom") => {
    const copyable = withoutUsedUp(targets, ownLinkSeenUsedUp);
    if (copyable.length === 0) {
      if (targets.length > 0) bulk.alert(t("None of these can be used for this"), t("{0} ({1})", t("Used up"), targets.length));
      return;
    }
    api.copyText(
      copyable
        .map((record) => formatRecord(record, mode, settings?.customTemplate))
        .join("\n"),
    );
  };

  const removeFromHistory = (targets: UploadRecord[]) => api.removeFromHistory(targets.map((record) => record.id));

  const deleteRemote = async (targets: UploadRecord[], deleteCopies = true) => {
    const before = filtered;
    const anchor = targets.length === 1 ? before.findIndex((record) => record.id === targets[0].id) : -1;
    setDeleting((current) => new Set([...current, ...targets.map((record) => record.id)]));
    setDeletionErrors((current) => {
      const next = { ...current };
      targets.forEach((record) => delete next[record.id]);
      return next;
    });
    // A failed call (not a failed deletion) fails every record in it.
    const failures = await api
      .deleteRemote(
        targets.map((record) => record.id),
        deleteCopies,
      )
      .catch((error) => Object.fromEntries(targets.map((record) => [record.id, errorMessage(error)])) as Record<string, string>);
    setDeleting((current) => new Set([...current].filter((id) => !targets.some((record) => record.id === id))));
    setDeletionErrors((current) => ({ ...current, ...failures }));
    // Keep the selection where it was: the next upload in the list.
    if (targets.length === 1 && anchor >= 0 && !failures[targets[0].id]) {
      const remaining = before.filter((record) => record.id !== targets[0].id);
      if (remaining.length > 0) selection.set([remaining[Math.min(anchor, remaining.length - 1)].id]);
    }
  };

  /** What a remote delete can take: a custom uploader's uploads only with
   * the deletion link its server gave. */
  const deletable = (records: UploadRecord[]) => records.filter((record) => isHere(record) && canDeleteRemotely(destinationOf(record, destinations), record));

  const libraryMenu = (targets: UploadRecord[]): MenuEntry[] =>
    libraryEntries(targets, {
      t,
      tags,
      collections,
      filter,
      destinations,
      bulk,
      onAddTag: () => setTaggingIds(targets.map((record) => record.id)),
      onNewCollection: () => setNewCollectionFor(targets.map((record) => record.id)),
      onCombine: () => setCombiningIds(targets.map((record) => record.id)),
      onError: setLibraryError,
    });

  const recordMenu = (record: UploadRecord): MenuEntry[] => {
    const targets =
      selection.selected.has(record.id) && selection.selected.size > 1 ? selectedRecords : [record];
    if (targets.length > 1) {
      const deletableTargets = deletable(targets);
      return [
        { label: t("Copy {0} URLs", targets.length), onClick: () => copyAll(targets, "url") },
        { label: t("Copy {0} as Markdown", targets.length), onClick: () => copyAll(targets, "markdown") },
        "divider",
        ...libraryMenu(targets),
        ...(deletableTargets.length > 0
          ? ([
              "divider",
              {
                label: t("Delete {0} Remote Files…", deletableTargets.length),
                destructive: true,
                onClick: () => startDelete(deletableTargets),
              },
            ] as MenuEntry[])
          : []),
      ];
    }
    const health = linkHealth.entries[record.id];
    // Once its details saw the own limited link used up, nothing here
    // copies, shows or opens it (docs/aktar-edge.md, E2).
    const usedUp = ownLinkSeenUsedUp(record.id);
    return [
      ...(health?.broken ? brokenLinkMenu(record, health) : []),
      ...libraryMenu([record]),
      "divider",
      ...shortLinkMenu(record, destinations, t, showLinkError, usedUp),
      ...(usedUp
        ? []
        : [
            { label: t("Copy Markdown"), onClick: () => copyAll([record], "markdown") },
            { label: t("Copy HTML"), onClick: () => copyAll([record], "html") },
            ...temporaryLinkMenu(record, destinations, t, showLinkError, undefined, edgeLinkActions),
          ]),
      ...limitedLinkMenu(record, destinations, t, () => setLimitedRecord(record), usedUp),
      ...(usedUp ? [] : [{ label: t("Show QR Code"), onClick: () => setQrRecord(record) }]),
      "divider",
      ...(usedUp ? [] : [{ label: t("Open in Browser"), onClick: () => api.openUrl(recordLink(record)) }]),
      { label: t("Reveal Details"), onClick: () => selection.set([record.id]) },
      "divider",
      // A custom uploader's server names its files: nothing to replace,
      // and only a deletion link it gave deletes one.
      ...(isHere(record)
        ? [
            ...(hasKeys(destinationOf(record, destinations)) ? [{ label: t("Replace File…"), onClick: () => replace(record) }] : []),
            ...editAgainMenu(record, captureIds, hasKeys(destinationOf(record, destinations)), t),
            // Convert to GIF (docs/recording-tools.md, part 1): a new
            // upload, downloaded first when the capture isn't on this PC.
            ...(record.mimeType.startsWith("video/") && !record.encrypted
              ? [{ label: t("Convert to GIF"), onClick: () => capturesApi.convertRecordToGif(record.id).catch((error) => showLinkError(errorMessage(error))) }]
              : []),
            ...transcriptMenu(record, transcripts, t),
            ...pageLinkMenu(record, t, setPendingClose, setEditingGallery),
            ...(canDeleteRemotely(destinationOf(record, destinations), record)
              ? [{ label: t("Delete Remote File…"), destructive: true, onClick: () => setPendingDeletion([record]) }]
              : []),
          ]
        : [notHereEntry(record, t)]),
      { label: t("Remove from History"), destructive: true, onClick: () => removeFromHistory([record]) },
    ];
  };

  /** A broken link's fixes, first in its menu: what happened, Re-upload…
   * (Replace File at the same key), Copy New Link (a temporary link) and
   * Remove from History. */
  const brokenLinkMenu = (record: UploadRecord, health: LinkHealthEntry): MenuEntry[] => [
    { label: health.label, disabled: true, onClick: () => {} },
    ...(isHere(record) && hasKeys(destinationOf(record, destinations)) ? [{ label: t("Re-upload…"), onClick: () => replace(record) }] : []),
    ...temporaryLinkMenu(record, destinations, t, showLinkError, t("Copy New Link"), edgeLinkActions),
    {
      label: t("Remove from History"),
      destructive: true,
      onClick: () => {
        void removeFromHistory([record]);
        void linkHealthApi.forget([record.id]);
      },
    },
    "divider",
  ];

  /** "Replace File…": a new file at the upload's key, so its link keeps
   * working. Progress shows in the panel like any upload. */
  const replace = async (record: UploadRecord) => {
    const path = await openDialog({ multiple: false, directory: false });
    if (typeof path !== "string") return;
    api.replaceUpload(record.id, path).catch((error) => showLinkError(errorMessage(error)));
  };

  /** More than one: the bulk delete with its result sheet (3.7). */
  const startDelete = (targets: UploadRecord[]) => {
    if (targets.length > 1) {
      bulk.start({ kind: "delete", ids: targets.map((record) => record.id), trash: allUseTrash(targets, destinations) });
    } else {
      setPendingDeletion(targets);
    }
  };

  const toggleStar = (targets: UploadRecord[]) => {
    const star = !targets.every((record) => record.starredAt);
    void starUploads(targets, star, bulk, t, setLibraryError);
  };

  const chooseAndUpload = async () => {
    const paths = await openDialog({ multiple: true, directory: false });
    if (Array.isArray(paths) && paths.length > 0) api.uploadFiles(paths);
  };

  useEffect(() => {
    if (!active) return;
    const onKey = (event: KeyboardEvent) => {
      const typing = (event.target as HTMLElement | null)?.closest("input, textarea");
      if (event.ctrlKey && event.key.toLowerCase() === "f") {
        searchBox.current?.focus();
      } else if (event.ctrlKey && event.key.toLowerCase() === "o") {
        chooseAndUpload();
      } else if (typing || document.querySelector("[role='dialog'], [role='alertdialog'], [role='menu']")) {
        return;
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp" || (layout !== "standard" && (event.key === "ArrowLeft" || event.key === "ArrowRight"))) {
        const id = selection.move(event.key === "ArrowDown" || event.key === "ArrowRight" ? 1 : -1);
        if (id) showRow(id);
      } else if (event.key === " " && layout === "viewer" && selectedRecords.length === 1) {
        setZoomed(selectedRecords[0]);
      } else if (event.ctrlKey && event.key.toLowerCase() === "c" && selectedRecords.length === 1 && !hasTextSelection()) {
        api.copyText(recordLink(selectedRecords[0]));
      } else if (event.ctrlKey && event.key.toLowerCase() === "a") {
        selection.set(ids);
      } else if (event.key === "Delete" && deletable(selectedRecords).length > 0) {
        startDelete(deletable(selectedRecords));
      } else if (event.key.toLowerCase() === "s" && !event.ctrlKey && !event.altKey && !event.metaKey && selectedRecords.length > 0) {
        toggleStar(selectedRecords);
      } else if (event.key === "Enter" && selectedRecords.length === 1) {
        api.openUrl(recordLink(selectedRecords[0]));
      } else {
        return;
      }
      event.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  // "Also delete the copies on {names}?" (docs/mirror-destinations.md).
  const copyNames = [
    ...new Set(pendingDeletion.flatMap((record) => (record.mirrorCopies ?? []).filter((copy) => copy.status === "done").map((copy) => copy.destinationName))),
  ];

  const deleteTitle =
    pendingDeletion.length > 1
      ? t("Delete {0} files?", pendingDeletion.length)
      : t("Delete “{0}” from {1}?", pendingDeletion[0]?.localFilename ?? "", pendingDeletion[0]?.destinationName ?? "");

  const filterLabel =
    destinationFilter === WATCHED_FILTER
      ? t("Watched folders")
      : destinationFilter
        ? t("Destination: {0}", availableDestinations.find((destination) => destination.id === destinationFilter)?.name ?? "")
        : t("Destination: All");

  const isEmpty = records.length === 0 && !hasActiveJobs && !filter;

  const emptyText = searchResult?.unknownTag
    ? t("No tag named “{0}”.", searchResult.unknownTag)
    : searchResult?.unknownCollection
      ? t("No collection named “{0}”.", searchResult.unknownCollection)
      : filter?.kind === "broken" && !query
        ? t("No broken links. Aktar checks the links of the last 90 days once a day; Check Links Now checks them right away.")
      : filter && !query
        ? t("Nothing here yet")
        : t("No matching uploads");

  // Rows dragged onto a collection in the sidebar.
  const startDrag = (event: React.MouseEvent, record: UploadRecord) => {
    if (event.button !== 0 || event.shiftKey || event.ctrlKey) return;
    const dragged = selection.selected.has(record.id) ? selectedRecords.map((item) => item.id) : [record.id];
    const origin = { x: event.clientX, y: event.clientY };
    let ghost: HTMLDivElement | null = null;
    const move = (moveEvent: MouseEvent) => {
      if (!ghost && Math.hypot(moveEvent.clientX - origin.x, moveEvent.clientY - origin.y) > 6) {
        ghost = document.createElement("div");
        ghost.className = "drag-ghost";
        ghost.textContent = dragged.length > 1 ? t("{0} uploads", dragged.length) : record.localFilename;
        document.body.appendChild(ghost);
      }
      if (ghost) {
        ghost.style.left = `${moveEvent.clientX + 12}px`;
        ghost.style.top = `${moveEvent.clientY + 12}px`;
        document.querySelectorAll(".source-drop-target").forEach((element) => element.classList.remove("source-drop-target"));
        (document.elementFromPoint(moveEvent.clientX, moveEvent.clientY)?.closest("[data-collection-drop]") as HTMLElement | null)?.classList.add(
          "source-drop-target",
        );
      }
    };
    const up = (upEvent: MouseEvent) => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
      document.querySelectorAll(".source-drop-target").forEach((element) => element.classList.remove("source-drop-target"));
      if (!ghost) return;
      ghost.remove();
      const target = (document.elementFromPoint(upEvent.clientX, upEvent.clientY)?.closest("[data-collection-drop]") as HTMLElement | null)?.dataset
        .collectionDrop;
      const collection = collections.find((group) => group.id === target);
      if (collection) void addToCollection(dragged, collection, bulk, t, setLibraryError);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  };

  // What the rows call: always this render's, behind functions that stay the
  // same, so a render of this view isn't one of every row.
  const latestActions = useRef<RowActions | null>(null);
  latestActions.current = {
    click: (record, event) => selection.click(record.id, event),
    mouseDown: (record, event) => startDrag(event, record),
    contextMenu: (record, event) => {
      event.preventDefault();
      if (!selection.selected.has(record.id)) selection.set([record.id]);
      setContextMenu({ x: event.clientX, y: event.clientY, items: recordMenu(record) });
    },
  };
  const rowActions = useMemo<RowActions>(
    () => ({
      click: (record, event) => latestActions.current?.click(record, event),
      mouseDown: (record, event) => latestActions.current?.mouseDown(record, event),
      contextMenu: (record, event) => latestActions.current?.contextMenu(record, event),
    }),
    [],
  );

  return (
    <div className={layout === "standard" && filter?.kind !== "broken" ? "library-content-and-detail" : "library-layout"} hidden={!active}>
      {filter?.kind === "broken" ? (
        <BrokenLinksPage
          records={records}
          health={linkHealth}
          destinations={destinations}
          settings={settings}
          onReplace={(record) => void replace(record)}
          onRemove={(record) => void removeFromHistory([record])}
          onZoom={setZoomed}
          onContextMenu={(record, event) => {
            event.preventDefault();
            if (!selection.selected.has(record.id)) selection.set([record.id]);
            setContextMenu({ x: event.clientX, y: event.clientY, items: recordMenu(record) });
          }}
        />
      ) : layout !== "standard" ? (
        <HistoryLayouts
          layout={layout}
          onLayout={onLayout}
          title={filterLabelText ?? t("History")}
          records={filtered}
          selection={selection}
          selectedRecords={selectedRecords}
          tags={tags}
          collections={collections}
          destinations={destinations}
          linkHealth={linkHealth}
          searchText={searchText}
          onSearch={setSearchText}
          isEmpty={records.length === 0}
          narrowed={!!query || !!filter || !!destinationFilter || deviceFilter !== "all"}
          onClearNarrowing={() => {
            setSearchText("");
            setDestinationFilter(null);
            setDeviceFilter("all");
            onClearFilter();
          }}
          onUpload={chooseAndUpload}
          onContextMenu={(record, event) => {
            event.preventDefault();
            if (!selection.selected.has(record.id)) selection.set([record.id]);
            setContextMenu({ x: event.clientX, y: event.clientY, items: recordMenu(record) });
          }}
          onMenuAt={(record, x, y) => setContextMenu({ x, y, items: recordMenu(record) })}
          copy={(targets) => copyAll(targets, settings?.outputMode ?? "url")}
          showQr={setQrRecord}
          zoom={setZoomed}
          trashable={deletable}
          trash={startDelete}
          tag={setTaggingIds}
          collect={(targets, collection) => void addToCollection(targets, collection, bulk, t, setLibraryError)}
          newCollection={setNewCollectionFor}
          gallery={(targets) => void bulk.start({ kind: "gallery", ids: targets })}
        />
      ) : (
      <>
      <section className="library-list">
        <div className="toolbar">
          <Text weight="semibold" size={400} className="toolbar-title">
            {t("Library")}
          </Text>
          <ViewMenuButton layout={layout} onChange={onLayout} />
          <Button appearance="subtle" icon={<AddRegular />} onClick={chooseAndUpload}>
            {t("Upload")}
          </Button>
        </div>
        {isEmpty ? (
          <EmptyLibrary onUpload={chooseAndUpload} />
        ) : (
          <>
            {filterLabelText && <FilterChip label={filterLabelText} onClear={onClearFilter} />}
            <div className="search-row search-row-with-help">
              <SearchBox
                ref={searchBox}
                className="search-box"
                placeholder={t("Search uploads")}
                value={searchText}
                onChange={(_, data) => {
                  setSearchText(data.value);
                  setCompletionIndex(0);
                }}
                onKeyDown={(event) => {
                  if (completions.length === 0 || !completion) return;
                  if (event.key === "ArrowDown") setCompletionIndex((index) => Math.min(index + 1, completions.length - 1));
                  else if (event.key === "ArrowUp") setCompletionIndex((index) => Math.max(index - 1, 0));
                  else if (event.key === "Enter" || event.key === "Tab") {
                    const group = completions[completionIndex] ?? completions[0];
                    setSearchText(complete(searchText, completion.start, completion.kind, group.name));
                  } else return;
                  event.preventDefault();
                }}
              />
              <SearchHelpButton onInsert={(term) => setSearchText((current) => (current.trim() ? `${current.trimEnd()} ${term}` : term))} />
              {completion && completions.length > 0 && (
                <div className="search-completions" role="listbox">
                  {completions.map((group, index) => (
                    <button
                      type="button"
                      key={group.id}
                      role="option"
                      aria-selected={index === completionIndex}
                      className={`token-suggestion ${index === completionIndex ? "token-suggestion-active" : ""}`}
                      onMouseDown={(event) => {
                        event.preventDefault();
                        setSearchText(complete(searchText, completion.start, completion.kind, group.name));
                        searchBox.current?.focus();
                      }}
                    >
                      {group.name}
                    </button>
                  ))}
                </div>
              )}
            </div>
            {(availableDestinations.length > 1 || hasWatched || hasSynced) && (
              <div className="filter-row">
                <Menu
                  checkedValues={{ destination: [destinationFilter ?? ""] }}
                  onCheckedValueChange={(_, data) => setDestinationFilter(data.checkedItems[0] || null)}
                >
                  <MenuTrigger disableButtonEnhancement>
                    <Button size="small" appearance="transparent" icon={<ChevronDownRegular />} iconPosition="after">
                      {filterLabel}
                    </Button>
                  </MenuTrigger>
                  <MenuPopover>
                    <MenuList>
                      <MenuItemRadio name="destination" value="">
                        {t("All Destinations")}
                      </MenuItemRadio>
                      {availableDestinations.map((destination) => (
                        <MenuItemRadio key={destination.id} name="destination" value={destination.id}>
                          {destination.name}
                        </MenuItemRadio>
                      ))}
                      {hasWatched && (
                        <MenuItemRadio name="destination" value={WATCHED_FILTER}>
                          {t("Watched folders")}
                        </MenuItemRadio>
                      )}
                    </MenuList>
                  </MenuPopover>
                </Menu>
                {hasSynced && (
                  <Menu checkedValues={{ device: [deviceFilter] }} onCheckedValueChange={(_, data) => setDeviceFilter(data.checkedItems[0] || "all")}>
                    <MenuTrigger disableButtonEnhancement>
                      <Button size="small" appearance="transparent" icon={<ChevronDownRegular />} iconPosition="after">
                        {deviceFilter === "all"
                          ? t("All devices")
                          : deviceFilter === "here"
                            ? t("Destinations on this device")
                            : deviceFilter === "this"
                              ? t("Uploaded on this device")
                              : t("Uploaded on {0}", origins.find((origin) => origin.id === deviceFilter)?.name ?? "")}
                      </Button>
                    </MenuTrigger>
                    <MenuPopover>
                      <MenuList>
                        <MenuItemRadio name="device" value="all">
                          {t("All devices")}
                        </MenuItemRadio>
                        <MenuItemRadio name="device" value="here">
                          {t("Destinations on this device")}
                        </MenuItemRadio>
                        <MenuItemRadio name="device" value="this">
                          {t("Uploaded on this device")}
                        </MenuItemRadio>
                        {origins.map((origin) => (
                          <MenuItemRadio key={origin.id} name="device" value={origin.id}>
                            {t("Uploaded on {0}", origin.name)}
                          </MenuItemRadio>
                        ))}
                      </MenuList>
                    </MenuPopover>
                  </Menu>
                )}
              </div>
            )}
            <div className="list-scroll">
              <div className="list" role="listbox" aria-multiselectable>
                <ActiveUploads />
                {filtered.length === 0 && (records.length > 0 || filter) ? (
                  <div className="centered no-results">
                    <Text className="secondary">{emptyText}</Text>
                    {query ? <Link onClick={() => setSearchText("")}>{t("Clear Search")}</Link> : filter && <Link onClick={onClearFilter}>{t("Show All Uploads")}</Link>}
                  </div>
                ) : (
                  <HistoryRows
                    sections={sections}
                    today={today}
                    minute={Math.floor(Date.now() / 60_000)}
                    tags={tags}
                    snippets={snippets}
                    selected={selection.selected}
                    deleting={deleting}
                    destinations={destinations}
                    transcripts={transcripts}
                    health={linkHealth.entries}
                    rowToShow={rowToShow}
                    actions={rowActions}
                  />
                )}
              </div>
            </div>
          </>
        )}
      </section>

      <section className="library-detail">
        {selectedRecords.length > 1 ? (
          <MultiSelection
            records={selectedRecords}
            onCopy={(mode) => copyAll(selectedRecords, mode)}
            deletableCount={deletable(selectedRecords).length}
            onDelete={() => startDelete(deletable(selectedRecords))}
            onStar={() => toggleStar(selectedRecords)}
            onAddTag={() => setTaggingIds(selectedRecords.map((record) => record.id))}
            more={libraryMenu(selectedRecords)}
          />
        ) : selectedRecords.length === 1 ? (
          <UploadDetail
            key={selectedRecords[0].id}
            record={selectedRecords[0]}
            destinations={destinations}
            customTemplate={settings?.customTemplate}
            deleting={deleting.has(selectedRecords[0].id)}
            deletionError={deletionErrors[selectedRecords[0].id] ?? null}
            onZoom={() => setZoomed(selectedRecords[0])}
            onShowQr={() => setQrRecord(selectedRecords[0])}
            onLimitedLink={() => setLimitedRecord(selectedRecords[0])}
            edgeLinkActions={edgeLinkActions}
            edgeLinksVersion={edgeLinksVersion}
            onDelete={() => setPendingDeletion([selectedRecords[0]])}
            onRetryDeletion={() => deleteRemote([selectedRecords[0]])}
            onRemove={() => removeFromHistory([selectedRecords[0]])}
            onReplace={() => replace(selectedRecords[0])}
            onCloseLink={() => setPendingClose(selectedRecords[0])}
            onEditGallery={setEditingGallery}
            tags={tags}
            collections={collections}
            libraryMenu={libraryMenu([selectedRecords[0]])}
            onNewCollection={() => setNewCollectionFor([selectedRecords[0].id])}
          />
        ) : isEmpty ? (
          <EmptyLibrary onUpload={chooseAndUpload} />
        ) : (
          <div className="centered">
            <Text className="secondary">{t("Select an upload to view its details")}</Text>
          </div>
        )}
      </section>
      </>
      )}

      <ContextMenu state={contextMenu} onClose={() => setContextMenu(null)} />
      <EditGalleryDialog target={editingGallery} onClose={() => setEditingGallery(null)} />
      <CombineDialog open={combiningIds !== null} sources={(combiningIds ?? []).map((id) => ({ kind: "record" as const, id }))} onClose={() => setCombiningIds(null)} />
      <ConfirmDialog
        open={pendingClose !== null}
        title={t("Close this link?")}
        message={t("The page will say it's no longer available. The file itself stays in your bucket and its own link still works.")}
        confirmLabel={t("Close Link")}
        onCancel={() => setPendingClose(null)}
        onConfirm={() => {
          const record = pendingClose;
          setPendingClose(null);
          if (record) api.closePageLink(record.id).catch((error) => showPageLinkError(errorMessage(error), t));
        }}
      />
      <ConfirmDialog
        open={pendingDeletion.length > 0}
        title={deleteTitle}
        message={[
          deleteMessage(
            pendingDeletion.length,
            // To the trash only when every one's destination keeps one and
            // none is a limited upload, which is deleted for good.
            pendingDeletion.every((record) => goesToTrash(record, destinations)),
            t,
          ),
          copyNames.length > 0 ? t("Also delete the copies on {0}?", copyNames.join(", ")) : "",
        ]
          .filter(Boolean)
          .join(" ")}
        confirmLabel={
          copyNames.length > 0 ? t("Delete Copies Too") : pendingDeletion.length > 1 ? t("Delete Remote Files") : t("Delete Remote File")
        }
        alternative={
          copyNames.length > 0
            ? {
                label: t("Keep Copies"),
                onSelect: () => {
                  const targets = pendingDeletion;
                  setPendingDeletion([]);
                  deleteRemote(targets, false);
                },
              }
            : undefined
        }
        destructive
        onCancel={() => setPendingDeletion([])}
        onConfirm={() => {
          const targets = pendingDeletion;
          setPendingDeletion([]);
          deleteRemote(targets);
        }}
      />
      <ZoomedPreview record={zoomed} onClose={() => setZoomed(null)} />
      <TranscriptDialogHost />
      <PromptDialog
        open={newCollectionFor !== null}
        title={t("New Collection")}
        label={t("Name")}
        initialValue=""
        confirmLabel={t("Create")}
        validate={async (name) => {
          try {
            await libraryApi.createGroup("collection", name, null, newCollectionFor ?? []);
            return null;
          } catch (error) {
            return errorMessage(error);
          }
        }}
        onCancel={() => setNewCollectionFor(null)}
        onConfirm={() => setNewCollectionFor(null)}
      />
      <AddTagsDialog
        ids={taggingIds}
        tags={tags}
        onClose={() => setTaggingIds(null)}
        onAdd={(names, targets) => void tagUploads(names, targets, bulk, t, setLibraryError)}
      />
      <AlertDialog open={libraryError !== null} title={t("Something went wrong")} message={libraryError ?? ""} onClose={() => setLibraryError(null)} />
      {bulk.element}
      <QrCodeDialog record={qrRecord} destinations={destinations} onClose={() => setQrRecord(null)} />
      <LimitedLinkDialog record={limitedRecord} onClose={() => setLimitedRecord(null)} onMade={() => setEdgeLinksVersion((value) => value + 1)} />
      <UntilDateDialog record={untilDateRecord} onClose={() => setUntilDateRecord(null)} onMade={() => setEdgeLinksVersion((value) => value + 1)} />
    </div>
  );
}

function EmptyLibrary({ onUpload }: { onUpload: () => void }) {
  const { t } = useI18n();
  return (
    <div className="centered message">
      <TrayItemAddRegular fontSize={40} className="secondary" />
      <Text size={500} weight="semibold">
        {t("Your uploads will appear here")}
      </Text>
      <Button appearance="primary" onClick={onUpload}>
        {t("Upload File…")}
      </Button>
    </div>
  );
}

interface DaySection {
  key: string;
  title: string;
  records: UploadRecord[];
}

interface RowActions {
  click: (record: UploadRecord, event: React.MouseEvent) => void;
  mouseDown: (record: UploadRecord, event: React.MouseEvent) => void;
  contextMenu: (record: UploadRecord, event: React.MouseEvent) => void;
}

/** How many rows the list starts with. */
const FIRST_ROWS = 200;

/**
 * The history's rows, by day. An upload in progress renders the view around
 * them several times a second and a history can have thousands, so: this and
 * each row render only when something they show changed, and the list starts
 * with its first rows and adds more (twice as many each time) before the end
 * of them scrolls into view.
 */
const HistoryRows = memo(function HistoryRows({
  sections,
  today,
  minute,
  tags,
  snippets,
  selected,
  deleting,
  destinations,
  transcripts,
  health,
  rowToShow,
  actions,
}: {
  sections: DaySection[];
  /** For the rows' "Today" and "Yesterday". */
  today: string;
  /** For the time left on the rows that expire. */
  minute: number;
  tags: Group[];
  snippets: Record<string, Snippet>;
  selected: Set<string>;
  deleting: Set<string>;
  destinations: DestinationConfig[];
  transcripts: TranscriptsState | null;
  health: LinkHealthOverview["entries"];
  /** Scrolled to once it's in the list. */
  rowToShow: { id: string } | null;
  actions: RowActions;
}) {
  const total = sections.reduce((sum, section) => sum + section.records.length, 0);
  const { count, hasMore, end, include } = useGrowingCount(total, FIRST_ROWS, ".list-scroll");

  const shownRow = useRef(rowToShow);
  useLayoutEffect(() => {
    if (!rowToShow || shownRow.current === rowToShow) return;
    const index = sections.flatMap((section) => section.records).findIndex((record) => record.id === rowToShow.id);
    if (index >= count) {
      include(index);
      return;
    }
    shownRow.current = rowToShow;
    document.getElementById(`record-${rowToShow.id}`)?.scrollIntoView({ block: "nearest" });
  }, [rowToShow, sections, count, include]);

  let left = count;
  return (
    <>
      {sections.map((section) => {
        if (left <= 0) return null;
        const records = section.records.length > left ? section.records.slice(0, left) : section.records;
        left -= records.length;
        return (
          <div key={section.key} role="group" aria-label={section.title || undefined}>
            {section.title && (
              <Text size={200} weight="semibold" className="section-header secondary">
                {section.title}
              </Text>
            )}
            {records.map((record) => (
              <RecordRow
                key={record.id}
                record={record}
                clock={record.expiresAt === null ? today : minute}
                tags={tags}
                snippet={snippets[record.id]}
                selected={selected.has(record.id)}
                deleting={deleting.has(record.id)}
                transcripts={transcripts && Object.prototype.hasOwnProperty.call(transcripts.jobs, record.id) ? transcripts : null}
                notHere={!destinationOf(record, destinations)}
                health={health[record.id]}
                actions={actions}
              />
            ))}
          </div>
        );
      })}
      {hasMore && <div ref={end} aria-hidden />}
    </>
  );
});

interface RecordRowProps {
  record: UploadRecord;
  /** Not read: what the row says about time ("Today", the time left) is
   * out of date when it changes. */
  clock: string | number;
  tags: Group[];
  /** The matching line of image text, for a row found only by it. */
  snippet?: Snippet;
  selected: boolean;
  deleting: boolean;
  /** Only while its captions are being made ("Transcribing…"). */
  transcripts: TranscriptsState | null;
  /** Its destination isn't on this device (a synced record). */
  notHere: boolean;
  /** Link health: a red mark when the link stopped working, an orange
   * one when its certificate ends soon. */
  health?: LinkHealthEntry;
  actions: RowActions;
}

const RecordRow = memo(function RecordRow(props: RecordRowProps) {
  const { t, locale } = useI18n();
  const { record, actions } = props;
  const brokenLabel = brokenRowLabel(props.health, t);
  const subtitle = [
    record.destinationName,
    props.notHere && t("Not on this device"),
    record.originName,
    sourceLabel(record, t),
    `${shortDay(record.createdAt, locale, t)}, ${formatTime(record.createdAt, locale)}`,
  ]
    .filter(Boolean)
    .join(" · ");
  return (
    <div
      id={`record-${record.id}`}
      role="option"
      aria-selected={props.selected}
      tabIndex={-1}
      className={`row record-row ${props.selected ? "row-selected" : ""} ${props.deleting ? "row-busy" : ""} ${props.notHere ? "not-here" : ""}`}
      onClick={(event) => actions.click(record, event)}
      onMouseDown={(event) => actions.mouseDown(record, event)}
      onDoubleClick={() => api.openUrl(record.publicUrl)}
      onContextMenu={(event) => actions.contextMenu(record, event)}
    >
      <Thumbnail record={record} size={44} />
      <span className="row-text">
        <span className="row-title">
          <Text className="middle-host">
            <MiddleText text={record.localFilename} />
          </Text>
          {record.starredAt ? <StarGlyph /> : null}
          {props.health?.broken ? (
            <span className="link-health-glyph broken" title={props.health.label}>
              <ErrorCircleFilled fontSize={14} aria-label={props.health.label} />
            </span>
          ) : props.health?.state === "expiring" ? (
            <span className="link-health-glyph expiring" title={props.health.label}>
              <WarningFilled fontSize={14} aria-label={props.health.label} />
            </span>
          ) : null}
          {record.note ? <NoteGlyph note={record.note} /> : null}
        </span>
        {props.snippet ? (
          <SnippetLine snippet={props.snippet} />
        ) : (
          <Text size={200} className="secondary ellipsis">
            {brokenLabel && <span className="broken-row-inline">{brokenLabel} · </span>}
            {subtitle}
          </Text>
        )}
        <TagChips tagIds={record.tagIds ?? []} tags={props.tags} />
        {props.transcripts && <TranscribingLine recordId={record.id} state={props.transcripts} />}
      </span>
      <ExpiryBadge expiresAt={record.expiresAt} />
      {props.deleting && <Spinner size="extra-tiny" />}
    </div>
  );
}, sameRow);

/** Each change to the history reads all of it again, as new records: a row
 * whose record says the same isn't rendered. */
function sameRow(before: RecordRowProps, after: RecordRowProps) {
  const { record: oldRecord, ...oldRest } = before;
  const { record, ...rest } = after;
  return (Object.keys(rest) as (keyof typeof rest)[]).every((name) => Object.is(rest[name], oldRest[name])) && sameValue(oldRecord, record);
}

/** The uploads going on, above the history: on their own, so the view
 * around them doesn't render with every step of an upload. */
function ActiveUploads() {
  return useActiveJobs().map((job) => <ActiveUploadRow key={job.id} job={job} />);
}

const ActiveUploadRow = memo(function ActiveUploadRow({ job }: { job: Job }) {
  const { t } = useI18n();
  const failed = job.state.kind === "failed";
  const cancelLabel = failed ? t("Remove") : job.linkCopied ? t("Cancel and take back the copied link") : t("Cancel");
  return (
    <div className="row record-row">
      <div className="thumb thumb-icon" style={{ width: 44, height: 44, borderRadius: 8 }}>
        <FileIcon filename={job.filename} size={20} />
      </div>
      <span className="row-text">
        <Text className="middle-host">
          <MiddleText text={job.filename} />
        </Text>
        {job.source && (
          <Text size={200} className="secondary ellipsis">
            {t("Watched: {0}", job.source)}
          </Text>
        )}
        {job.state.kind === "uploading" || job.state.kind === "converting" ? (
          <>
            <ProgressBar value={job.state.progress > 0 ? job.state.progress : undefined} />
            <JobStatusLine job={job} size={200} />
          </>
        ) : job.state.kind === "waiting" ? (
          <Text size={200} className="secondary">
            {t("Waiting…")}
          </Text>
        ) : job.state.kind === "offline" ? (
          <span className="inline-row">
            <Text size={200} className="secondary ellipsis" title={job.state.message}>
              {t("Waiting for a connection")}
            </Text>
            <Link onClick={() => api.retryJob(job.id)}>{t("Retry")}</Link>
          </span>
        ) : job.state.kind === "failed" ? (
          <span className="inline-row">
            <Text size={200} className="text-error ellipsis" title={job.state.message}>
              {job.state.message}
            </Text>
            <Link onClick={() => api.retryJob(job.id)}>{t("Retry")}</Link>
          </span>
        ) : null}
      </span>
      <Button
        size="small"
        appearance="subtle"
        icon={<DismissRegular />}
        aria-label={cancelLabel}
        title={cancelLabel}
        onClick={() => (failed ? api.dismissJob(job.id) : api.cancelJob(job.id))}
      />
    </div>
  );
});

/** "Edit Again": an upload made from a capture still on this PC opens in
 * the editor, and saving replaces the file (same key, same link). */
function editAgainMenu(record: UploadRecord, captureIds: Set<string>, canReplace: boolean, t: (key: string) => string): MenuEntry[] {
  if (!canReplace || !record.captureId || !captureIds.has(record.captureId)) return [];
  return [{ label: t("Edit Again"), onClick: () => capturesApi.editRecord(record.id) }];
}

function UploadDetail(props: {
  record: UploadRecord;
  destinations: DestinationConfig[];
  customTemplate?: string;
  deleting: boolean;
  deletionError: string | null;
  onZoom: () => void;
  onShowQr: () => void;
  onLimitedLink: () => void;
  edgeLinkActions: { onUntilDate: (record: UploadRecord) => void; onMade: () => void };
  edgeLinksVersion: number;
  onDelete: () => void;
  onRetryDeletion: () => void;
  onRemove: () => void;
  onReplace: () => void;
  onCloseLink: (record: UploadRecord) => void;
  onEditGallery: (target: GalleryTarget) => void;
  tags: Group[];
  collections: Group[];
  libraryMenu: MenuEntry[];
  onNewCollection: () => void;
}) {
  const { t, locale } = useI18n();
  const { record } = props;
  const captureIds = useCaptureIds();
  const transcripts = useTranscripts();
  /** For a WebDAV or SFTP folder whose public link doesn't load: read
   * through the destination (Rust refuses it for S3, which has links). */
  const throughStorage = useCallback(() => api.fetchObjectPreview(record.destinationId, record.objectKey), [record.destinationId, record.objectKey]);
  const [copied, flashCopied] = useFlag();
  const thumbnail = useThumbnailURL(record);
  // A limited own link whose downloads are used up no longer opens: no
  // Copy, QR code or Open for it.
  const usedUp = useOwnLinkUsedUp(record, props.destinations, props.edgeLinksVersion);
  // With the short link when the upload has one.
  const copy = (mode: "markdown" | "html" | "custom") =>
    api.copyText(formatRecord(record, mode, props.customTemplate));
  const copyURL = () => {
    api.copyText(recordLink(record));
    flashCopied();
  };

  const menu: MenuEntry[] = [
    ...(usedUp
      ? []
      : [
          {
            submenu: t("Copy As"),
            items: [
              { label: "Markdown", onClick: () => copy("markdown") },
              { label: "HTML", onClick: () => copy("html") },
              { label: t("Custom"), onClick: () => copy("custom") },
            ],
          },
        ]),
    ...shortLinkMenu(record, props.destinations, t, showLinkError, usedUp),
    { label: t("Copy Object Key"), onClick: () => api.copyText(record.objectKey) },
    ...(usedUp ? [] : temporaryLinkMenu(record, props.destinations, t, showLinkError, undefined, props.edgeLinkActions)),
    ...limitedLinkMenu(record, props.destinations, t, props.onLimitedLink, usedUp),
    ...(usedUp ? [] : [{ label: t("Show QR Code"), onClick: props.onShowQr }, "divider" as const, { label: t("Open in Browser"), onClick: () => api.openUrl(recordLink(record)) }]),
    "divider",
    ...props.libraryMenu,
    "divider",
    ...(!destinationOf(record, props.destinations)
      ? [notHereEntry(record, t)]
      : [
          ...(hasKeys(destinationOf(record, props.destinations)) ? [{ label: t("Replace File…"), onClick: props.onReplace }] : []),
          ...editAgainMenu(record, captureIds, hasKeys(destinationOf(record, props.destinations)), t),
          ...transcriptMenu(record, transcripts, t),
          ...pageLinkMenu(record, t, props.onCloseLink, props.onEditGallery),
          ...(!canDeleteRemotely(destinationOf(record, props.destinations), record)
            ? []
            : props.deleting
              ? [{ label: t("Deleting…"), disabled: true, onClick: () => {} }]
              : [{ label: t("Delete Remote File…"), destructive: true, onClick: props.onDelete }]),
        ]),
    { label: t("Remove from History"), destructive: true, onClick: props.onRemove },
  ];

  return (
    <div className="detail">
      <div className="detail-toolbar">
        {!usedUp && (
          <>
            <Button icon={copied ? <CheckmarkRegular /> : <CopyRegular />} onClick={copyURL}>
              {copied ? t("Copied") : t("Copy URL")}
            </Button>
            <Button appearance="subtle" icon={<QrCodeRegular />} aria-label={t("Show QR Code")} title={t("Show QR Code")} onClick={props.onShowQr} />
          </>
        )}
        <StarButton record={record} />
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              <MenuEntries items={menu} />
            </MenuList>
          </MenuPopover>
        </Menu>
      </div>
      <div className="detail-scroll">
        <header className="detail-header">
          <Text size={500} weight="semibold" className="selectable break">
            {record.localFilename}
          </Text>
          <Text className="secondary">
            {t("{0} · Uploaded {1}", record.destinationName, formatDateTime(record.createdAt, locale))}
          </Text>
          {!destinationOf(record, props.destinations) && (
            <Text size={200} className="secondary">
              {notHereText(record, t)}
            </Text>
          )}
          <ExpiryBadge expiresAt={record.expiresAt} />
          {record.expiryByApp && record.expiresAt ? (
            <Text size={200} className="secondary">
              {t("Deleted by Aktar when it’s due, while it’s running on this PC.")}
            </Text>
          ) : null}
        </header>
        <RecordPreview
          record={record}
          // A replaced file is fetched again rather than shown from the
          // web view's cache, which would still have the old one.
          url={record.replacedAt ? `${record.publicUrl}${record.publicUrl.includes("?") ? "&" : "?"}v=${record.replacedAt}` : record.publicUrl}
          filename={record.localFilename}
          mimeType={record.mimeType}
          browserURL={usedUp ? null : record.publicUrl}
          placeholder={thumbnail}
          size={record.byteSize}
          onZoom={props.onZoom}
          throughStorage={throughStorage}
        />
        {props.deletionError && (
          <MessageBar intent="warning">
            <MessageBarBody>{props.deletionError}</MessageBarBody>
            <MessageBarActions>
              <Button size="small" onClick={props.onRetryDeletion}>
                {t("Try Again")}
              </Button>
            </MessageBarActions>
          </MessageBar>
        )}
        <LinkSection url={recordLink(record)} copied={copied} onCopy={copyURL} usedUp={usedUp} />
        <ShortLinkSection record={record} />
        <NoteEditor key={`note-${record.id}`} record={record} />
        <TagsEditor record={record} tags={props.tags} />
        <CollectionsEditor record={record} collections={props.collections} onNewCollection={props.onNewCollection} />
        <CopiesSection record={record} />
        <EdgeViewsSection record={record} destinations={props.destinations} />
        <EdgeLinksSection record={record} destinations={props.destinations} version={props.edgeLinksVersion} />
        <EdgeFeedbackSection record={record} destinations={props.destinations} />
        <section className="detail-section">
          <Text weight="semibold" className="secondary">
            {t("Details")}
          </Text>
          <DetailRow label={t("Destination")} value={record.destinationName} />
          {record.fallbackFrom && (
            <Text size={200} className="secondary">
              {t("Uploaded to {0} because {1} failed", record.destinationName, record.fallbackFrom)}
            </Text>
          )}
          {sourceLabel(record, t) && <DetailRow label={t("Source")} value={sourceLabel(record, t) ?? ""} />}
          {record.requestNote && <DetailRow label={t("Message")} value={record.requestNote} multiline />}
          {record.sharePageClosed && <DetailRow label={t("Link")} value={t("Closed")} />}
          <DetailRow label={t("File size")} value={formatBytes(record.byteSize, locale)} />
          <DetailRow
            label={t("Uploaded")}
            value={formatDateTime(record.createdAt, locale)}
            tooltip={formatDateTime(record.createdAt, locale, "full")}
          />
          {record.replacedAt && (
            <DetailRow
              label={t("Replaced")}
              value={formatDateTime(record.replacedAt, locale)}
              tooltip={formatDateTime(record.replacedAt, locale, "full")}
            />
          )}
        </section>
      </div>
    </div>
  );
}

/** The record's copies on its destination's mirrors, each with its state
 * and link (docs/mirror-destinations.md, "Library"). */
/** Limited Link… (docs/aktar-edge.md, E2) for an upload on a destination
 * with Aktar Edge, unless the upload is itself limited. */
function limitedLinkMenu(record: UploadRecord, destinations: DestinationConfig[], t: Translate, onClick: () => void, usedUp = false): MenuEntry[] {
  const destination = destinationOf(record, destinations);
  // A used-up file was deleted with its last download: nothing to limit.
  if (!destination?.edge || usedUp || isLimitedKey(record.objectKey)) return [];
  return [{ label: t("Limited Link…"), onClick }];
}

function CopiesSection({ record }: { record: UploadRecord }) {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  const copies = record.mirrorCopies ?? [];
  if (copies.length === 0) return null;
  const failed = copies.filter((copy) => copy.status === "failed").length;
  const status = (copy: MirrorCopy) =>
    copy.status === "done" ? t("Copied") : copy.status === "pending" ? t("Copying…") : (copy.error ?? t("Upload failed"));
  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        {t("Copies")}
      </Text>
      {failed > 0 && (
        <MessageBar intent="warning">
          <MessageBarBody>{failed === 1 ? t("1 copy failed") : t("{0} copies failed", failed)}</MessageBarBody>
          <MessageBarActions>
            <Button
              size="small"
              onClick={() => {
                setError(null);
                api.retryMirrorCopies(record.id).catch((failure) => setError(errorMessage(failure)));
              }}
            >
              {t("Retry Copies")}
            </Button>
          </MessageBarActions>
        </MessageBar>
      )}
      {error && <Text className="text-error">{error}</Text>}
      {copies.map((copy) => (
        <div key={copy.destinationId} className="copy-row">
          <DetailRow label={copy.destinationName} value={status(copy)} tooltip={copy.objectKey} />
          {copy.status === "done" && copy.url && (
            <div className="button-row">
              <Button size="small" icon={<CopyRegular />} onClick={() => api.copyText(copy.url)}>
                {t("Copy")}
              </Button>
              <Button size="small" onClick={() => api.openUrl(copy.url)}>
                {t("Open")}
              </Button>
            </div>
          )}
        </div>
      ))}
    </section>
  );
}

const SelectedTile = memo(function SelectedTile({ record }: { record: UploadRecord }) {
  return (
    <div className="thumb-grid-item">
      <Thumbnail record={record} size={96} />
      <Text size={100} className="ellipsis">
        {record.localFilename}
      </Text>
    </div>
  );
});

function MultiSelection(props: {
  records: UploadRecord[];
  onCopy: (mode: "url" | "markdown") => void;
  /** How many of them a remote delete takes; the button hides at 0. */
  deletableCount: number;
  onDelete: () => void;
  onStar: () => void;
  onAddTag: () => void;
  /** The bulk actions (docs/library.md, part 3). */
  more: MenuEntry[];
}) {
  const { t } = useI18n();
  const { count, hasMore, end } = useGrowingCount(props.records.length, 60, ".thumb-grid");
  return (
    <div className="multi-selection">
      <Text size={500} weight="semibold">
        {t("{0} items selected", props.records.length)}
      </Text>
      <div className="thumb-grid">
        {props.records.slice(0, count).map((record) => (
          <SelectedTile key={record.id} record={record} />
        ))}
        {hasMore && <div ref={end} aria-hidden />}
      </div>
      <div className="button-row">
        <Button onClick={() => props.onCopy("url")}>{t("Copy URLs")}</Button>
        <Button onClick={() => props.onCopy("markdown")}>{t("Copy Markdown")}</Button>
        <Button icon={<StarRegular />} onClick={props.onStar}>
          {props.records.every((record) => record.starredAt) ? t("Unstar") : t("Star")}
        </Button>
        <Button onClick={props.onAddTag}>{t("Add Tag…")}</Button>
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button icon={<MoreHorizontalRegular />}>{t("More")}</Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              <MenuEntries items={props.more} />
            </MenuList>
          </MenuPopover>
        </Menu>
        {props.deletableCount > 0 && (
          <Button className="destructive-outline" onClick={props.onDelete}>
            {props.deletableCount === props.records.length ? t("Delete Remote Files…") : t("Delete {0} Remote Files…", props.deletableCount)}
          </Button>
        )}
      </div>
    </div>
  );
}

function ZoomedPreview({ record, onClose }: { record: UploadRecord | null; onClose: () => void }) {
  const { t } = useI18n();
  return (
    <Dialog open={record !== null} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="zoom-surface">
        <DialogBody>
          <DialogTitle>{record?.localFilename}</DialogTitle>
          <DialogContent className="zoom-content checkerboard">
            {record && (
              <RecordImage
                record={record}
                url={record.publicUrl}
                filename={record.localFilename}
                mimeType={record.mimeType}
                throughStorage={() => api.fetchObjectPreview(record.destinationId, record.objectKey)}
              />
            )}
          </DialogContent>
          <DialogActions>
            <Button appearance="primary" onClick={onClose}>
              {t("Done")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** Close Link… / Reopen Link for an upload with a share page or a gallery
 * (docs/share-pages.md, "Closing a page's link"). Close asks first
 * (`onClose`); Reopen doesn't. */
function pageLinkMenu(record: UploadRecord, t: Translate, onClose: (record: UploadRecord) => void, onEditGallery?: (target: GalleryTarget) => void): MenuEntry[] {
  if (!record.sharePageKey) return [];
  const pageKey = record.sharePageKey;
  // A gallery made at upload (docs/share-pages.md, "Edit a gallery").
  const edit: MenuEntry[] =
    onEditGallery && pageKey.endsWith(".gallery.html") && !record.encrypted
      ? [{ label: t("Edit Gallery…"), onClick: () => onEditGallery({ kind: "upload", destinationId: record.destinationId, pageKey }) }]
      : [];
  if (record.sharePageClosed) {
    return [...edit, { label: t("Reopen Link"), onClick: () => api.reopenPageLink(record.id).catch((error) => showPageLinkError(errorMessage(error), t)) }];
  }
  return [...edit, { label: t("Close Link…"), onClick: () => onClose(record) }];
}

function showPageLinkError(text: string, t: Translate) {
  message(text, { title: t("The link couldn't be changed"), kind: "warning" }).catch(() => {});
}

/** Signing happens locally, so this only shows when the upload's
 * destination or its keys are gone. */
function showLinkError(text: string) {
  message(text, { kind: "error" }).catch(() => {});
}

function allUseTrash(records: UploadRecord[], destinations: DestinationConfig[]) {
  return records.every((record) => goesToTrash(record, destinations));
}

async function starUploads(targets: UploadRecord[], star: boolean, bulk: BulkActions, t: Translate, onError: (message: string) => void) {
  try {
    const previous = await libraryApi.setStarred(
      targets.map((record) => record.id),
      star,
    );
    bulk.notify(star ? t("Starred {0} uploads.", targets.length) : t("Unstarred {0} uploads.", targets.length), () =>
      void libraryApi.restoreStars(previous),
    );
  } catch (error) {
    onError(errorMessage(error));
  }
}

async function tagUploads(names: string[], ids: string[], bulk: BulkActions, t: Translate, onError: (message: string) => void) {
  try {
    const result = await libraryApi.addTags(names, ids);
    const skipped = result.skipped.length > 0 ? ` ${t("{0} already had 20 tags and were left out.", result.skipped.length)}` : "";
    bulk.notify(`${t("Tagged {0} uploads.", ids.length - result.skipped.length)}${skipped}`, () => {
      for (const [tagId, added] of result.added) void libraryApi.removeMembers("tag", tagId, added);
    });
  } catch (error) {
    onError(errorMessage(error));
  }
}

async function addToCollection(ids: string[], collection: Group, bulk: BulkActions, t: Translate, onError: (message: string) => void) {
  try {
    const result = await libraryApi.addMembers("collection", collection.id, ids);
    const skipped = result.skipped.length > 0 ? ` ${t("{0} didn’t fit: a collection holds at most 10,000 uploads.", result.skipped.length)}` : "";
    bulk.notify(`${t("Added {0} uploads to “{1}”.", result.added.length, collection.name)}${skipped}`, () =>
      void libraryApi.removeMembers("collection", collection.id, result.added),
    );
  } catch (error) {
    onError(errorMessage(error));
  }
}

async function removeFromGroup(ids: string[], group: Group, bulk: BulkActions, t: Translate, onError: (message: string) => void) {
  try {
    const removed = await libraryApi.removeMembers(group.kind, group.id, ids);
    const text = group.kind === "tag" ? t("Removed “{0}” from {1} uploads.", group.name, removed.length) : t("Removed {0} uploads from “{1}”.", removed.length, group.name);
    bulk.notify(text, () => void libraryApi.addMembers(group.kind, group.id, removed));
  } catch (error) {
    onError(errorMessage(error));
  }
}

/** The selection's Library actions: star, tags, collections, and the
 * remote bulk actions (docs/library.md, part 3). */
function libraryEntries(
  targets: UploadRecord[],
  context: {
    t: Translate;
    tags: Group[];
    collections: Group[];
    filter: LibraryFilter | null;
    destinations: DestinationConfig[];
    bulk: BulkActions;
    onAddTag: () => void;
    onNewCollection: () => void;
    onCombine: () => void;
    onError: (message: string) => void;
  },
): MenuEntry[] {
  const { t, tags, collections, filter, destinations, bulk, onError } = context;
  const ids = targets.map((record) => record.id);
  const allStarred = targets.every((record) => record.starredAt);
  // Tags present in the selection, with counts.
  const present = tags
    .map((tag) => ({ tag, count: targets.filter((record) => (record.tagIds ?? []).includes(tag.id)).length }))
    .filter((entry) => entry.count > 0);
  const filterCollection = filter?.kind === "collection" ? collections.find((group) => group.id === filter.id) : undefined;
  const destinationsOf = targets.map((record) => destinationOf(record, destinations)).filter((destination): destination is DestinationConfig => !!destination);
  // Limited keys never get a temporary link or a gallery (the backend skips
  // them as "Download limit"), so a selection of only those offers neither.
  const unlimited = targets.filter((record) => !record.objectKey.startsWith("aktar-limited/"));
  const unlimitedDestinations = unlimited.map((record) => destinationOf(record, destinations)).filter((destination): destination is DestinationConfig => !!destination);
  const anyTemporary = unlimitedDestinations.some((destination) => canDo(destination, "temporaryLinks"));
  const capable = (destination: DestinationConfig, capability: "copy" | "sharePages") =>
    destination.capabilities ? destination.capabilities[capability] : presetCapabilities(destination.preset)[capability];
  const anyMovable = destinationsOf.some((destination) => hasKeys(destination) && capable(destination, "copy"));
  const anyPages = unlimitedDestinations.some((destination) => capable(destination, "sharePages"));
  return [
    { label: allStarred ? t("Unstar") : t("Star"), onClick: () => void starUploads(targets, !allStarred, bulk, t, onError) },
    { label: t("Add Tag…"), onClick: context.onAddTag },
    ...(present.length > 0
      ? [
          {
            submenu: t("Remove Tag"),
            items: present.map(({ tag, count }) => ({
              label: targets.length > 1 ? t("{0} ({1})", tag.name, count) : tag.name,
              onClick: () => void removeFromGroup(ids, tag, bulk, t, onError),
            })),
          } as MenuEntry,
        ]
      : []),
    {
      submenu: t("Add to Collection"),
      items: [
        ...collections.map((collection) => ({ label: collection.name, onClick: () => void addToCollection(ids, collection, bulk, t, onError) })),
        ...(collections.length > 0 ? (["divider"] as MenuEntry[]) : []),
        { label: t("New Collection…"), onClick: context.onNewCollection },
      ],
    },
    ...(filterCollection
      ? [{ label: t("Remove from Collection"), onClick: () => void removeFromGroup(ids, filterCollection, bulk, t, onError) }]
      : []),
    "divider",
    {
      submenu: t("Copy Temporary Links"),
      items: temporaryLinkDurations.map((seconds) => ({
        label: temporaryLinkTitle(seconds, t),
        disabled: !anyTemporary,
        onClick: () => void bulk.start({ kind: "temporaryLinks", ids, seconds }),
      })),
    },
    { label: t("Download as ZIP…"), onClick: () => void bulk.start({ kind: "zip", ids }) },
    { label: t("Share as Gallery…"), disabled: !anyPages, onClick: () => void bulk.start({ kind: "gallery", ids }) },
    ...(targets.length >= COMBINE_MIN
      ? [{ label: t("Combine…"), disabled: targets.length > COMBINE_MAX || !targets.every((record) => record.mimeType.startsWith("image/") && record.mimeType !== "image/svg+xml" && !record.encrypted), onClick: context.onCombine }]
      : []),
    { label: t("Move to Folder…"), disabled: !anyMovable, onClick: () => void bulk.start({ kind: "move", ids }) },
    {
      submenu: t("Delete After"),
      items: [
        { label: t("Never"), onClick: () => void bulk.start({ kind: "deleteAfter", ids, days: 0 }) },
        ...expiryDurations.map((days) => ({ label: durationLabel(days, t), onClick: () => void bulk.start({ kind: "deleteAfter", ids, days }) })),
      ],
    },
  ];
}

/** Add Tag... for a selection: the token field; the tags chosen go on
 * every selected upload. */
function AddTagsDialog(props: { ids: string[] | null; tags: Group[]; onClose: () => void; onAdd: (names: string[], ids: string[]) => void }) {
  const { t } = useI18n();
  const [names, setNames] = useState<string[]>([]);
  useEffect(() => {
    if (props.ids) setNames([]);
  }, [props.ids]);
  const chosen: Group[] = names.map(
    (name) =>
      props.tags.find((tag) => tag.foldedName === foldName(name)) ?? {
        id: `new:${name}`,
        kind: "tag",
        name,
        foldedName: foldName(name),
        color: null,
        createdAt: 0,
        updatedAt: 0,
        count: 0,
      },
  );
  return (
    <Dialog open={props.ids !== null} onOpenChange={(_, data) => !data.open && props.onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Add Tag")}</DialogTitle>
          <DialogContent className="dialog-stack">
            <TagTokenField
              tags={props.tags}
              selected={chosen}
              autoFocus
              onAdd={(name) => setNames((current) => (current.some((existing) => foldName(existing) === foldName(name)) ? current : [...current, name]))}
              onRemove={(tag) => setNames((current) => current.filter((name) => foldName(name) !== tag.foldedName))}
            />
          </DialogContent>
          <DialogActions>
            <Button appearance="secondary" onClick={props.onClose}>
              {t("Cancel")}
            </Button>
            <Button
              appearance="primary"
              disabled={names.length === 0}
              onClick={() => {
                const ids = props.ids ?? [];
                props.onClose();
                props.onAdd(names, ids);
              }}
            >
              {t("Add")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** Why storage actions are off for a synced record whose destination
 * isn't on this device. */
function notHereText(record: UploadRecord, t: Translate): string {
  return t(
    "Add {0} to this device to manage this file. Use Share to Another Device on {1}.",
    record.destinationName,
    record.originName ?? t("the device that uploaded it"),
  );
}

function notHereEntry(record: UploadRecord, t: Translate): MenuEntry {
  return { label: notHereText(record, t), disabled: true, onClick: () => {} };
}
