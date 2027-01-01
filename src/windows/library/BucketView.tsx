import {
  Button,
  Menu,
  MenuList,
  MenuPopover,
  MenuTrigger,
  SearchBox,
  Spinner,
  Text,
  ToggleButton,
  Tooltip,
} from "@fluentui/react-components";
import {
  ArrowClockwiseRegular,
  ArrowUpRegular,
  ChevronRightRegular,
  CopyRegular,
  CheckmarkRegular,
  DocumentMultipleRegular,
  FolderAddRegular,
  FolderFilled,
  FolderRegular,
  MoreHorizontalRegular,
  OpenRegular,
  SearchRegular,
  WarningRegular,
  AddRegular,
  BroomRegular,
  DeleteRegular,
} from "@fluentui/react-icons";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { memo, useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import {
  AlertDialog,
  ConfirmDialog,
  ContextMenu,
  MenuEntries,
  PromptDialog,
  type ContextMenuState,
  type MenuEntry,
} from "../../components/Dialogs";
import { ObjectThumbnail, ProviderIcon, useObjectThumbnail } from "../../components/FileVisuals";
import { Preview } from "../../components/Preview";
import { BucketCleanupDialog, cleanupAvailable } from "./BucketCleanup";
import {
  api,
  canDo,
  errorMessage,
  isLimitedKey,
  kindOfPreset,
  temporaryLinkDurations,
  usesTrash,
  type BucketObject,
  type DestinationConfig,
} from "../../lib/api";
import {
  deleteMessage,
  folderDisplayName,
  extensionOf,
  formatBytes,
  formatDateTime,
  formatOutput,
  nameOfKey,
  parentOfFolder,
  parentOfKey,
  storageLocation,
  temporaryLinkTitle,
} from "../../lib/format";
import { MAX_SEARCH_RESULTS } from "../../lib/bucketSearch";
import { hasTextSelection, useFlag, useGrowingCount, useHistory, useSelection } from "../../lib/hooks";
import { libraryApi, type SearchResult } from "../../lib/library";
import { useI18n, type Translate } from "../../lib/i18n";
import { sameValue } from "../../lib/sharedValue";
import type { BucketUpload } from "../Library";
import { useBulkActions, type BulkActions } from "./BulkActions";
import { SnippetLine } from "./LibraryBits";
import { useBucketBrowser, type BucketBrowser } from "./useBucketBrowser";

/** Copy, open, rename, and delete actions for one object, shared by the
 * list's context menu and the detail pane's menu. */
function objectMenu(
  model: BucketBrowser,
  object: BucketObject,
  t: Translate,
  requestMove: () => void,
  requestDelete: () => void,
): MenuEntry[] {
  const name = nameOfKey(object.key);
  // Asked from the storage where links aren't the key's.
  return [
    { label: t("Copy URL"), onClick: () => void model.copyLinks([object.key]) },
    { label: t("Copy Markdown"), onClick: () => void model.copyLinks([object.key], (url) => formatOutput(url, "markdown", name)) },
    { label: t("Copy HTML"), onClick: () => void model.copyLinks([object.key], (url) => formatOutput(url, "html", name)) },
    // Only where the storage makes them (not WebDAV), and never for a
    // limited key: its signed link would go around the download limit.
    ...(canDo(model.destination, "temporaryLinks") && !isLimitedKey(object.key)
      ? [
          {
            submenu: t("Copy Temporary Link"),
            items: temporaryLinkDurations.map((seconds) => ({
              label: temporaryLinkTitle(seconds, t),
              onClick: () => {
                model
                  .temporaryURL(object.key, seconds)
                  .then((link) => api.copyText(link))
                  .catch((error) => model.setActionError(String(error)));
              },
            })),
          },
        ]
      : []),
    { label: t("Copy Object Key"), onClick: () => api.copyText(object.key) },
    "divider",
    { label: t("Open in Browser"), onClick: () => void model.linkFor(object.key).then(api.openUrl, (error) => model.setActionError(String(error))) },
    "divider",
    { label: t("Rename or Move…"), onClick: requestMove },
    { label: t("Replace File…"), onClick: () => replaceObject(model, object) },
    { label: t("Delete Remote File…"), destructive: true, onClick: requestDelete },
  ];
}

/** "Replace File…": a new file at the object's key, so its link keeps
 * working. It goes up like any upload; the list refreshes when it's done. */
async function replaceObject(model: BucketBrowser, object: BucketObject) {
  const path = await openDialog({ multiple: false, directory: false });
  if (typeof path !== "string") return;
  api.replaceObject(model.destination.id, object.key, path).catch((error) => model.setActionError(errorMessage(error)));
}

export const BucketView = memo(function BucketView({
  destination,
  active,
  registerUpload,
}: {
  destination: DestinationConfig;
  active: boolean;
  registerUpload: (id: string, upload: BucketUpload | null) => void;
}) {
  const { t } = useI18n();
  const model = useBucketBrowser(destination);
  const bulk = useBulkActions();
  const keys = useMemo(() => model.visibleObjects.map((object) => object.key), [model.visibleObjects]);
  const selection = useSelection(keys);
  // A folder can have thousands of files.
  const { count, hasMore, end, include } = useGrowingCount(
    keys.length,
    200,
    ".list-scroll",
    model.isSearchActive ? `?${model.searchScope} ${model.searchText}` : model.prefix,
  );
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [moving, setMoving] = useState<BucketObject | null>(null);
  /** A rename or move waiting for the user to confirm it, because a short
   * link to the file can't follow it (rule 7 of the short links spec). */
  const [pendingMove, setPendingMove] = useState<{ object: BucketObject; target: string } | null>(null);
  const move = async (object: BucketObject, target: string) => {
    const newKey = await model.move(object, target);
    if (newKey) selection.set([newKey]);
  };
  const [pendingDeletion, setPendingDeletion] = useState<string[]>([]);
  const [cleaningUp, setCleaningUp] = useState(false);
  const searchBox = useRef<HTMLInputElement>(null);

  useEffect(() => {
    registerUpload(destination.id, model.upload);
    return () => registerUpload(destination.id, null);
  }, [destination.id, model.upload, registerUpload]);

  useEffect(() => {
    selection.set([]);
  }, [model.prefix, selection.set]);

  const selectedObjects = model.visibleObjects.filter((object) => selection.selected.has(object.key));

  const chooseAndUpload = async () => {
    const paths = await openDialog({ multiple: true, directory: false });
    if (Array.isArray(paths) && paths.length > 0) model.upload(paths);
  };

  const deleteTitle = (targets: string[]) =>
    targets.length > 1
      ? t("Delete {0} files?", targets.length)
      : t("Delete “{0}” from {1}?", nameOfKey(targets[0] ?? ""), destination.name);

  useEffect(() => {
    if (!active) return;
    const onKey = (event: KeyboardEvent) => {
      const typing = (event.target as HTMLElement | null)?.closest("input, textarea");
      if (event.ctrlKey && event.key.toLowerCase() === "f") {
        searchBox.current?.focus();
      } else if (typing || document.querySelector("[role='dialog'], [role='alertdialog'], [role='menu']")) {
        return;
      } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const key = selection.move(event.key === "ArrowDown" ? 1 : -1);
        if (key) include(keys.indexOf(key));
      } else if (event.key === "Delete" && selection.selected.size > 0) {
        setPendingDeletion([...selection.selected]);
      } else if (event.key === "Backspace" && model.parentPrefix !== null) {
        model.open(model.parentPrefix);
      } else if (event.ctrlKey && event.key.toLowerCase() === "c" && selectedObjects.length === 1 && !hasTextSelection()) {
        void model.copyLinks([selectedObjects[0].key]);
      } else if (event.key === "F2" && selectedObjects.length === 1) {
        setMoving(selectedObjects[0]);
      } else {
        return;
      }
      event.preventDefault();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const statusText = (() => {
    if (model.isSearchActive) {
      if (model.search.searching) return t("Searching… Scanned: {0}", model.search.scanned);
      const results = model.search.results.length + model.search.folderResults.length;
      if (model.search.results.length >= MAX_SEARCH_RESULTS) return t("Showing the first {0} results", results);
      return t("Results: {0} · Scanned: {1}", results, model.search.scanned);
    }
    return t("Folders: {0} · Files: {1}{2}", model.folders.length, model.objects.length, model.nextToken ? "+" : "");
  })();

  const scopeName =
    model.searchScope === "folder" && model.prefix ? `“${folderDisplayName(model.prefix)}”` : storageLocation(destination);

  const location = (parent: string) => (parent ? parent.slice(0, -1) : storageLocation(destination));

  // What the rows call: always this render's, behind functions that stay the
  // same, so selecting a file isn't a render of every row.
  const latest = useRef<ObjectRowActions | null>(null);
  latest.current = {
    click: (object, event) => selection.click(object.key, event),
    open: (object) => void model.linkFor(object.key).then(api.openUrl, (error) => model.setActionError(String(error))),
    contextMenu: (object, event) => {
      event.preventDefault();
      const targets = selection.selected.has(object.key) && selection.selected.size > 1 ? [...selection.selected] : [object.key];
      if (!selection.selected.has(object.key)) selection.click(object.key, { ctrlKey: false, metaKey: false, shiftKey: false });
      const targeted = new Set(targets);
      setContextMenu({
        x: event.clientX,
        y: event.clientY,
        items:
          targets.length > 1
            ? [
                {
                  label: t("Copy {0} URLs", targets.length),
                  onClick: () => void model.copyLinks(targets),
                },
                "divider",
                ...bucketBulkMenu(model, bulk, model.visibleObjects.filter((item) => targeted.has(item.key)), t),
                "divider",
                {
                  label: t("Delete {0} Remote Files…", targets.length),
                  destructive: true,
                  onClick: () => setPendingDeletion(targets),
                },
              ]
            : objectMenu(model, object, t, () => setMoving(object), () => setPendingDeletion([object.key])),
      });
    },
  };
  const rowActions = useMemo<ObjectRowActions>(
    () => ({
      click: (object, event) => latest.current?.click(object, event),
      open: (object) => latest.current?.open(object),
      contextMenu: (object, event) => latest.current?.contextMenu(object, event),
    }),
    [],
  );

  const list = (
    <div className="list" role="listbox" aria-multiselectable>
      {model.visibleFolders.map((folder) => (
        <button
          type="button"
          key={folder}
          className="row folder-row"
          onClick={() => model.open(folder)}
          onContextMenu={(event) => {
            event.preventDefault();
            setContextMenu({
              x: event.clientX,
              y: event.clientY,
              items: [
                { label: t("Open"), onClick: () => model.open(folder) },
                { label: t("Copy Path"), onClick: () => api.copyText(folder) },
              ],
            });
          }}
        >
          <FolderFilled className="folder-icon" fontSize={24} />
          <span className="row-text">
            <Text className="ellipsis">{folderDisplayName(folder)}</Text>
            {model.isSearchActive && <LocationLabel text={location(parentOfFolder(folder))} />}
          </span>
          <ChevronRightRegular className="tertiary" />
        </button>
      ))}
      {model.visibleObjects.slice(0, count).map((object) => (
        <ObjectRow
          key={object.key}
          destinationId={model.destination.id}
          object={object}
          location={model.isSearchActive ? location(parentOfKey(object.key)) : null}
          selected={selection.selected.has(object.key)}
          busy={model.busyKeys.has(object.key)}
          actions={rowActions}
        />
      ))}
      {hasMore && <div ref={end} aria-hidden />}
      {model.isSearchActive && (
        <FoundInImages
          destinationId={model.destination.id}
          query={model.searchText}
          prefix={model.searchScope === "folder" ? model.prefix : ""}
          onOpen={(key) => void model.linkFor(key).then(api.openUrl, (error) => model.setActionError(String(error)))}
        />
      )}
      {model.isSearchActive && model.search.searching && (
        <div className="list-footer">
          <Spinner size="tiny" />
        </div>
      )}
      {!model.isSearchActive && model.nextToken && (
        <div className="list-footer">
          {model.isLoading ? <Spinner size="tiny" /> : <Button onClick={model.loadMore}>{t("Load More")}</Button>}
        </div>
      )}
    </div>
  );

  const content = (() => {
    if (!model.hasLoaded && model.isLoading) return <CenteredSpinner />;
    if (model.loadError && !model.hasLoaded) {
      return (
        <Message
          icon={<WarningRegular />}
          title={t("Couldn’t list this bucket")}
          message={model.loadError}
          action={<Button onClick={model.reload}>{t("Try Again")}</Button>}
        />
      );
    }
    if (model.isSearchActive) {
      if (model.search.error && model.search.results.length === 0) {
        return (
          <Message
            icon={<WarningRegular />}
            title={t("Couldn’t list this bucket")}
            message={model.search.error}
            action={<Button onClick={model.refresh}>{t("Try Again")}</Button>}
          />
        );
      }
      if (model.visibleFolders.length === 0 && model.visibleObjects.length === 0) {
        if (model.search.searching || !model.search.complete) {
          return (
            <div className="centered">
              <Spinner />
              <Text className="secondary">{t("Searching… Scanned: {0}", model.search.scanned)}</Text>
            </div>
          );
        }
        return (
          <Message
            icon={<SearchRegular />}
            title={t("No Results")}
            message={t("Nothing in {0} matches “{1}”.", scopeName, model.searchText)}
          />
        );
      }
      return list;
    }
    if (model.hasLoaded && model.folders.length === 0 && model.objects.length === 0) {
      return (
        <Message
          icon={<FolderRegular />}
          title={t("This folder is empty")}
          message={t("Drop files here to upload them to this folder.")}
        />
      );
    }
    return list;
  })();

  return (
    <div className="library-content-and-detail" hidden={!active}>
      <section className="library-list">
        <div className="toolbar">
          <Text weight="semibold" size={400} className="ellipsis toolbar-title">
            {destination.name}
          </Text>
          <Tooltip content={t("Enclosing Folder")} relationship="label">
            <Button
              appearance="subtle"
              icon={<ArrowUpRegular />}
              disabled={model.parentPrefix === null}
              onClick={() => model.parentPrefix !== null && model.open(model.parentPrefix)}
            />
          </Tooltip>
          <Tooltip content={t("Upload to This Folder")} relationship="label">
            <Button appearance="subtle" icon={<AddRegular />} onClick={chooseAndUpload} />
          </Tooltip>
          <Tooltip content={t("New Folder")} relationship="label">
            <Button appearance="subtle" icon={<FolderAddRegular />} onClick={() => setCreatingFolder(true)} />
          </Tooltip>
          <Tooltip content={t("Refresh")} relationship="label">
            <Button appearance="subtle" icon={<ArrowClockwiseRegular />} disabled={model.isLoading} onClick={model.refresh} />
          </Tooltip>
          {cleanupAvailable(destination) && (
            <Tooltip content={t("Clean Up…")} relationship="label">
              <Button appearance="subtle" icon={<BroomRegular />} onClick={() => setCleaningUp(true)} />
            </Tooltip>
          )}
        </div>
        <BucketCleanupDialog destination={destination} open={cleaningUp} onClose={() => setCleaningUp(false)} onDeleted={model.refresh} />
        <div className="search-row">
          <SearchBox
            ref={searchBox}
            className="search-box"
            placeholder={t("Search bucket")}
            value={model.searchText}
            onChange={(_, data) => model.setSearchText(data.value)}
          />
        </div>
        <nav className="breadcrumbs" aria-label={t("Folders")}>
          {model.breadcrumbs.map((crumb, index) => {
            const last = index === model.breadcrumbs.length - 1;
            return (
              <span key={crumb.prefix} className="crumb-wrap">
                {index > 0 && <ChevronRightRegular className="tertiary crumb-separator" />}
                <button
                  type="button"
                  className={`crumb ${last ? "crumb-current" : ""}`}
                  disabled={last}
                  onClick={() => model.open(crumb.prefix)}
                >
                  {index === 0 && <ProviderIcon preset={destination.preset} size={14} />}
                  {crumb.name}
                </button>
              </span>
            );
          })}
        </nav>
        {model.isSearchActive && model.prefix && (
          <div className="scope-bar">
            <Text size={200} className="secondary">
              {t("Search:")}
            </Text>
            <ToggleButton size="small" checked={model.searchScope === "bucket"} onClick={() => model.setSearchScope("bucket")}>
              {t("Entire Bucket")}
            </ToggleButton>
            <ToggleButton size="small" checked={model.searchScope === "folder"} onClick={() => model.setSearchScope("folder")}>
              “{folderDisplayName(model.prefix)}”
            </ToggleButton>
          </div>
        )}
        <div className="list-scroll">{content}</div>
        <div className="status-bar">
          {((model.isLoading && model.hasLoaded) || model.search.searching) && <Spinner size="extra-tiny" />}
          <Text size={200} className="secondary">
            {statusText}
          </Text>
        </div>
      </section>

      <section className="library-detail">
        {selectedObjects.length > 1 ? (
          <BucketMultiSelection
            model={model}
            objects={selectedObjects}
            more={bucketBulkMenu(model, bulk, selectedObjects, t)}
            onDelete={() => setPendingDeletion(selectedObjects.map((o) => o.key))}
          />
        ) : selectedObjects.length === 1 ? (
          <BucketObjectDetail
            key={selectedObjects[0].key}
            model={model}
            object={selectedObjects[0]}
            onMove={() => setMoving(selectedObjects[0])}
            onDelete={() => setPendingDeletion([selectedObjects[0].key])}
          />
        ) : (
          <div className="centered">
            <Text className="secondary">{t("Select a file to see its details")}</Text>
          </div>
        )}
      </section>

      <ContextMenu state={contextMenu} onClose={() => setContextMenu(null)} />
      <PromptDialog
        open={creatingFolder}
        title={t("New Folder")}
        label={t("Folder name")}
        initialValue=""
        confirmLabel={t("Create")}
        onCancel={() => setCreatingFolder(false)}
        onConfirm={(name) => {
          setCreatingFolder(false);
          model.createFolder(name);
        }}
      />
      <PromptDialog
        open={moving !== null}
        title={t("Rename or Move")}
        message={t("Change the name, or the folder part of the path to move it.")}
        label={t("Path")}
        initialValue={moving?.key ?? ""}
        confirmLabel={t("Save")}
        onCancel={() => setMoving(null)}
        onConfirm={async (target) => {
          const object = moving;
          setMoving(null);
          if (!object) return;
          // Moves right away, or asks first when the file's short links
          // can't be pointed at its new place.
          const plan = await api.shortLinkMovePlan(destination.id, object.key).catch(() => "nothing");
          if (plan === "warn") setPendingMove({ object, target });
          else await move(object, target);
        }}
      />
      <ConfirmDialog
        open={pendingMove !== null}
        title={t("Move this file?")}
        message={t("This short-link provider cannot update existing destinations. Moving this file may invalidate its short link.")}
        confirmLabel={t("Move Anyway")}
        destructive
        onCancel={() => setPendingMove(null)}
        onConfirm={() => {
          const pending = pendingMove;
          setPendingMove(null);
          if (pending) void move(pending.object, pending.target);
        }}
      />
      <ConfirmDialog
        open={pendingDeletion.length > 0}
        title={deleteTitle(pendingDeletion)}
        message={deleteMessage(pendingDeletion.length, usesTrash(destination) && !pendingDeletion.some(isLimitedKey), t)}
        confirmLabel={pendingDeletion.length > 1 ? t("Delete Remote Files") : t("Delete Remote File")}
        destructive
        onCancel={() => setPendingDeletion([])}
        onConfirm={() => {
          const keys = pendingDeletion;
          setPendingDeletion([]);
          model.deleteKeys(keys);
        }}
      />
      {bulk.element}
      <AlertDialog
        open={model.actionError !== null}
        title={t("Something went wrong")}
        message={model.actionError ?? ""}
        onClose={() => model.setActionError(null)}
      />
    </div>
  );
});

interface ObjectRowActions {
  click: (object: BucketObject, event: React.MouseEvent) => void;
  open: (object: BucketObject) => void;
  contextMenu: (object: BucketObject, event: React.MouseEvent) => void;
}

interface ObjectRowProps {
  destinationId: string;
  object: BucketObject;
  /** The folder it's in, in search results. */
  location: string | null;
  selected: boolean;
  busy: boolean;
  actions: ObjectRowActions;
}

const ObjectRow = memo(
  function ObjectRow({ destinationId, object, location, selected, busy, actions }: ObjectRowProps) {
    const { locale } = useI18n();
    return (
      <div
        role="option"
        aria-selected={selected}
        tabIndex={-1}
        className={`row ${selected ? "row-selected" : ""} ${busy ? "row-busy" : ""}`}
        title={object.key}
        onClick={(event) => actions.click(object, event)}
        onDoubleClick={() => actions.open(object)}
        onContextMenu={(event) => actions.contextMenu(object, event)}
      >
        <span className="row-icon">
          <ObjectThumbnail destinationId={destinationId} object={object} size={28} />
        </span>
        <span className="row-text">
          <Text className="ellipsis">{nameOfKey(object.key)}</Text>
          <Text size={200} className="secondary ellipsis">
            {formatBytes(object.size, locale)}
            {object.lastModified ? ` · ${formatDateTime(object.lastModified, locale)}` : ""}
          </Text>
          {location !== null && <LocationLabel text={location} />}
        </span>
        {busy && <Spinner size="extra-tiny" />}
      </div>
    );
  },
  // Reading a folder again gives new objects for the same files.
  ({ object: oldObject, ...before }, { object, ...after }) =>
    (Object.keys(after) as (keyof typeof after)[]).every((name) => Object.is(before[name], after[name])) && sameValue(oldObject, object),
);

function LocationLabel({ text }: { text: string }) {
  return (
    <Text size={200} className="secondary ellipsis location">
      <FolderRegular /> {text}
    </Text>
  );
}

function CenteredSpinner() {
  return (
    <div className="centered">
      <Spinner />
    </div>
  );
}

export function Message({ icon, title, message, action }: { icon: ReactNode; title: string; message: string; action?: ReactNode }) {
  return (
    <div className="centered message">
      <span className="message-icon">{icon}</span>
      <Text weight="semibold">{title}</Text>
      <Text size={200} className="secondary selectable" align="center">
        {message}
      </Text>
      {action}
    </div>
  );
}

function BucketObjectDetail({
  model,
  object,
  onMove,
  onDelete,
}: {
  model: BucketBrowser;
  object: BucketObject;
  onMove: () => void;
  onDelete: () => void;
}) {
  const { t, locale } = useI18n();
  const [previewURL, setPreviewURL] = useState<string | null>(null);
  const [copied, flashCopied] = useFlag();
  const url = model.publicURL(object.key);
  const name = nameOfKey(object.key);

  useEffect(() => {
    let cancelled = false;
    model.previewURL(object.key).then((next) => !cancelled && setPreviewURL(next));
    return () => {
      cancelled = true;
    };
  }, [object.key, model.previewURL]);

  const thumbnail = useObjectThumbnail(model.destination.id, object);
  /** WebDAV and SFTP folders without a public link that loads are read
   * through the storage itself; S3 previews come from presigned links. */
  const throughStorage = useMemo(
    () =>
      kindOfPreset(model.destination.preset) === "s3" ? undefined : () => api.fetchObjectPreview(model.destination.id, object.key),
    [model.destination.id, model.destination.preset, object.key],
  );

  const copyURL = () => {
    void model.copyLinks([object.key]).then((done) => done && flashCopied());
  };

  return (
    <div className="detail">
      <div className="detail-toolbar">
        <Button icon={copied ? <CheckmarkRegular /> : <CopyRegular />} onClick={copyURL}>
          {copied ? t("Copied") : t("Copy URL")}
        </Button>
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button appearance="subtle" icon={<MoreHorizontalRegular />} aria-label={t("More")} />
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              <MenuEntries items={objectMenu(model, object, t, onMove, onDelete)} />
            </MenuList>
          </MenuPopover>
        </Menu>
      </div>
      <div className="detail-scroll">
        <header className="detail-header">
          <Text size={500} weight="semibold" className="selectable break">
            {name}
          </Text>
          <Text className="secondary ellipsis">
            {storageLocation(model.destination)}/{parentOfKey(object.key)}
          </Text>
        </header>
        <Preview url={previewURL} filename={name} browserURL={url} placeholder={thumbnail} size={object.size} throughStorage={throughStorage} />
        {model.keyLinks && <LinkSection url={url} copied={copied} onCopy={copyURL} />}
        <section className="detail-section">
          <Text weight="semibold" className="secondary">
            {t("Details")}
          </Text>
          <DetailRow label={t("File size")} value={formatBytes(object.size, locale)} />
          {object.lastModified && (
            <DetailRow
              label={t("Modified")}
              value={formatDateTime(object.lastModified, locale)}
              tooltip={formatDateTime(object.lastModified, locale, "full")}
            />
          )}
          <DetailRow label={t("Object key")} value={object.key} />
          {extensionOf(name) && <DetailRow label={t("Type")} value={extensionOf(name).toUpperCase()} />}
        </section>
        <div className="detail-actions">
          <Button onClick={onMove}>{t("Rename or Move…")}</Button>
          <span className="spacer" />
          <Button className="destructive-outline" icon={<DeleteRegular />} onClick={onDelete}>
            {t("Delete Remote File…")}
          </Button>
        </div>
      </div>
    </div>
  );
}

/** The upload's link with Copy and Open; a limited link whose downloads
 * are used up (`usedUp`) says so instead, since it no longer opens. */
export function LinkSection({ url, copied, onCopy, usedUp = false }: { url: string; copied: boolean; onCopy: () => void; usedUp?: boolean }) {
  const { t } = useI18n();
  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        {t("Link")}
      </Text>
      <div className="link-line">
        <Text className={usedUp ? "ellipsis selectable secondary" : "ellipsis selectable"} title={url}>
          {url}
        </Text>
        {usedUp ? (
          <Text className="secondary">{t("Used up")}</Text>
        ) : (
          <>
            <Tooltip content={t("Copy URL")} relationship="label">
              <Button appearance="subtle" size="small" icon={copied ? <CheckmarkRegular /> : <CopyRegular />} onClick={onCopy} />
            </Tooltip>
            <Tooltip content={t("Open in Browser")} relationship="label">
              <Button appearance="subtle" size="small" icon={<OpenRegular />} onClick={() => api.openUrl(url)} />
            </Tooltip>
          </>
        )}
      </div>
    </section>
  );
}

export function DetailRow({ label, value, tooltip, multiline = false }: { label: string; value: string; tooltip?: string; multiline?: boolean }) {
  return (
    <div className="detail-row" title={tooltip}>
      <Text className="secondary detail-label">{label}</Text>
      <Text className={multiline ? "selectable break keep-lines" : "selectable break"}>{value}</Text>
    </div>
  );
}

/** The bucket browser's actions on many files (docs/library.md, 3.8):
 * temporary links (S3), a ZIP, a gallery page here, Move to Folder. */
function bucketBulkMenu(model: BucketBrowser, bulk: BulkActions, objects: BucketObject[], t: Translate): MenuEntry[] {
  const destinationId = model.destination.id;
  const keys = objects.map((object) => object.key);
  const sizes = objects.map((object) => ({ key: object.key, size: object.size }));
  const capabilities = model.destination.capabilities;
  return [
    ...(canDo(model.destination, "temporaryLinks")
      ? [
          {
            submenu: t("Copy Temporary Links"),
            items: temporaryLinkDurations.map((seconds) => ({
              label: temporaryLinkTitle(seconds, t),
              onClick: () => void bulk.start({ kind: "bucketLinks", destinationId, keys, seconds }),
            })),
          } as MenuEntry,
        ]
      : []),
    { label: t("Download as ZIP…"), onClick: () => void bulk.start({ kind: "bucketZip", destinationId, objects: sizes, prefix: model.isSearchActive ? "" : model.prefix }) },
    ...(capabilities?.sharePages ? [{ label: t("Share as Gallery…"), onClick: () => void bulk.start({ kind: "bucketGallery", destinationId, objects: sizes }) }] : []),
    ...(capabilities?.copy !== false
      ? [{ label: t("Move to Folder…"), onClick: () => void bulk.start({ kind: "bucketMove", destinationId, keys, prefix: model.prefix }) }]
      : []),
  ];
}

function BucketMultiSelection({ model, objects, more, onDelete }: { model: BucketBrowser; objects: BucketObject[]; more: MenuEntry[]; onDelete: () => void }) {
  const { t } = useI18n();
  return (
    <div className="centered multi">
      <DocumentMultipleRegular fontSize={40} className="secondary" />
      <Text size={500} weight="semibold">
        {t("{0} items selected", objects.length)}
      </Text>
      <div className="button-row">
        <Button onClick={() => void model.copyLinks(objects.map((object) => object.key))}>
          {t("Copy URLs")}
        </Button>
        <Button
          onClick={() => void model.copyLinks(objects.map((object) => object.key), (url, key) => formatOutput(url, "markdown", nameOfKey(key)))}
        >
          {t("Copy Markdown")}
        </Button>
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button icon={<MoreHorizontalRegular />}>{t("More")}</Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              <MenuEntries items={more} />
            </MenuList>
          </MenuPopover>
        </Menu>
        <Button className="destructive-outline" onClick={onDelete}>
          {t("Delete Remote Files…")}
        </Button>
      </div>
    </div>
  );
}

/** The bucket search's "Found in Images": history records of this
 * destination whose image text matches, with keys in the search's scope
 * (docs/library.md, part 5). Bucket objects not in the history aren't read. */
function FoundInImages({ destinationId, query, prefix, onOpen }: { destinationId: string; query: string; prefix: string; onOpen: (key: string) => void }) {
  const { t } = useI18n();
  const [records] = useHistory();
  const [result, setResult] = useState<SearchResult | null>(null);
  useEffect(() => {
    const trimmed = query.trim();
    if (!trimmed) {
      setResult(null);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      libraryApi
        .search(trimmed)
        .then((found) => current && setResult(found))
        .catch(() => {});
    }, 200);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [query]);
  if (!result) return null;
  const found = records.filter(
    (record) => record.destinationId === destinationId && record.objectKey.startsWith(prefix) && result.textOnly.includes(record.id),
  );
  if (found.length === 0) return null;
  return (
    <div role="group" aria-label={t("Found in Images")}>
      <Text size={200} weight="semibold" className="section-header secondary">
        {t("Found in Images")}
      </Text>
      {found.map((record) => (
        <button type="button" key={record.id} className="row" title={record.objectKey} onClick={() => onOpen(record.objectKey)}>
          <span className="row-text">
            <Text className="ellipsis">{nameOfKey(record.objectKey)}</Text>
            {result.snippets[record.id] && <SnippetLine snippet={result.snippets[record.id]} />}
          </span>
        </button>
      ))}
    </div>
  );
}
