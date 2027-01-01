import { Button, Checkbox, Menu, MenuDivider, MenuItem, MenuItemRadio, MenuList, MenuPopover, MenuTrigger, Slider, Tab, TabList, Text } from "@fluentui/react-components";
import {
  ArrowClockwiseRegular,
  CalendarTodayRegular,
  ChevronDownRegular,
  ChevronLeftRegular,
  ChevronRightRegular,
  CheckmarkCircleFilled,
  CopyRegular,
  DeleteRegular,
  ImageMultipleRegular,
  LayerRegular,
  MoreHorizontalRegular,
  SearchRegular,
  StarFilled,
  TagRegular,
  TrayItemAddRegular,
  ZoomInRegular,
  ZoomOutRegular,
} from "@fluentui/react-icons";
import { memo, useEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";

import { FileIcon, useThumbnailURL } from "../../components/FileVisuals";
import { RecordPreview } from "../../components/Preview";
import { api, type DestinationConfig, type EdgeRecordViews, type UploadRecord } from "../../lib/api";
import { anyEdge, useEdgeViews } from "../../lib/edgeViews";
import { formatBytes, formatTime, recordLink } from "../../lib/format";
import { useFailedJobs, type useSelection } from "../../lib/hooks";
import { useI18n } from "../../lib/i18n";
import type { Group } from "../../lib/library";
import type { LinkHealthOverview } from "../../lib/linkHealth";
import {
  byDay,
  FloatingBar,
  firstTagColor,
  Inspector,
  isVisual,
  kindGroup,
  kindGroupLabel,
  LayoutEmpty,
  LayoutHeader,
  ShowMore,
  startOfDay,
  startOfWeek,
  totalBytes,
  useIncremental,
  Visual,
  whenText,
  type KindGroup,
} from "./LayoutBits";
import { ownLinkSeenUsedUp, useOwnLinkUsedUp } from "../../lib/ownLink";
import { samePropsBut, sameValue } from "../../lib/sharedValue";
import { ownLinkLimited } from "../../lib/usedUp";
import { tagColorValue } from "./LibraryBits";
import type { LibraryLayout } from "./layouts";
import { MiddleText } from "../../components/MiddleText";

export interface HistoryLayoutProps {
  /** History is what the Library shows: hidden, nothing is selected or
   * loaded on its own. */
  active: boolean;
  layout: LibraryLayout;
  onLayout: (layout: LibraryLayout) => void;
  title: string;
  records: UploadRecord[];
  selection: ReturnType<typeof useSelection>;
  selectedRecords: UploadRecord[];
  tags: Group[];
  collections: Group[];
  destinations: DestinationConfig[];
  linkHealth: LinkHealthOverview;
  searchText: string;
  onSearch: (text: string) => void;
  /** No uploads at all. */
  isEmpty: boolean;
  /** A search or a sidebar filter narrows the list. */
  narrowed: boolean;
  onClearNarrowing: () => void;
  onUpload: () => void;
  onContextMenu: (record: UploadRecord, event: ReactMouseEvent) => void;
  onMenuAt: (record: UploadRecord, x: number, y: number) => void;
  copy: (records: UploadRecord[]) => void;
  showQr: (record: UploadRecord) => void;
  zoom: (record: UploadRecord) => void;
  trashable: (records: UploadRecord[]) => UploadRecord[];
  trash: (records: UploadRecord[]) => void;
  tag: (ids: string[]) => void;
  collect: (ids: string[], collection: Group) => void;
  newCollection: (ids: string[]) => void;
  gallery: (ids: string[]) => void;
}

/** The History list drawn in one of the other layouts. */
export function HistoryLayouts(props: HistoryLayoutProps) {
  switch (props.layout) {
    case "grid":
      return <GridLayout {...props} />;
    case "table":
      return <TableLayout {...props} />;
    case "wall":
      return <WallLayout {...props} />;
    case "timeline":
      return <TimelineLayout {...props} />;
    case "calendar":
      return <CalendarLayout {...props} />;
    case "viewer":
      return <ViewerLayout {...props} />;
    case "photos":
      return <PhotosLayout {...props} />;
    default:
      return null;
  }
}

function useDayTitle() {
  const { t, locale } = useI18n();
  return (day: number) => {
    const today = startOfDay(Date.now());
    const yesterday = startOfDay(new Date(today).setDate(new Date(today).getDate() - 1));
    if (day === today) return t("Today");
    if (day === yesterday) return t("Yesterday");
    const date = new Date(day);
    const sameYear = date.getFullYear() === new Date().getFullYear();
    return new Intl.DateTimeFormat(locale, sameYear ? { month: "long", day: "numeric" } : { dateStyle: "long" }).format(date);
  };
}

/** Empty, or nothing matching: the same message in every layout. */
function NoUploads(props: HistoryLayoutProps) {
  const { t } = useI18n();
  if (props.isEmpty) {
    return (
      <LayoutEmpty
        icon={<TrayItemAddRegular fontSize={28} />}
        title={t("No uploads yet")}
        text={t("Drop files here or upload them")}
        action={{ label: t("Upload Files…"), onClick: props.onUpload, primary: true }}
      />
    );
  }
  return (
    <LayoutEmpty
      icon={<SearchRegular fontSize={28} />}
      title={t("No uploads match")}
      text={t("Clear the search or the filters")}
      action={props.narrowed ? { label: t("Clear Filters"), onClick: props.onClearNarrowing } : undefined}
    />
  );
}

function SelectionActions(props: HistoryLayoutProps & { targets: UploadRecord[]; withGallery?: boolean; withTag?: boolean }) {
  const { t } = useI18n();
  const ids = props.targets.map((record) => record.id);
  const trashable = props.trashable(props.targets);
  return (
    <>
      <Button appearance="transparent" icon={<CopyRegular />} onClick={() => props.copy(props.targets)}>
        {t("Copy Links")}
      </Button>
      {props.withTag !== false && (
        <Button appearance="transparent" icon={<TagRegular />} onClick={() => props.tag(ids)}>
          {t("Tag")}
        </Button>
      )}
      {props.withTag !== false && (
        <Menu>
          <MenuTrigger disableButtonEnhancement>
            <Button appearance="transparent" icon={<LayerRegular />}>
              {t("Collection")}
            </Button>
          </MenuTrigger>
          <MenuPopover>
            <MenuList>
              {props.collections.map((collection) => (
                <MenuItem key={collection.id} onClick={() => props.collect(ids, collection)}>
                  {collection.name}
                </MenuItem>
              ))}
              {props.collections.length > 0 && <MenuDivider />}
              <MenuItem onClick={() => props.newCollection(ids)}>{t("New Collection…")}</MenuItem>
            </MenuList>
          </MenuPopover>
        </Menu>
      )}
      {props.withGallery && (
        <Button appearance="transparent" icon={<ImageMultipleRegular />} onClick={() => props.gallery(ids)}>
          {t("Make Gallery")}
        </Button>
      )}
      {trashable.length > 0 && (
        <Button appearance="transparent" icon={<DeleteRegular />} onClick={() => props.trash(trashable)}>
          {t("Trash")}
        </Button>
      )}
    </>
  );
}

function SideInspector(props: HistoryLayoutProps & { showPreview?: boolean; footer?: React.ReactNode }) {
  const { t, locale } = useI18n();
  const selected = props.selectedRecords;
  if (selected.length > 1) {
    return (
      <aside className="inspector">
        <Text weight="semibold" size={400}>
          {t("{0} items selected", selected.length)}
        </Text>
        <Text size={200} className="secondary">
          {formatBytes(totalBytes(selected), locale)}
        </Text>
        <div className="inspector-stack">
          <SelectionActions {...props} targets={selected} withGallery />
        </div>
      </aside>
    );
  }
  const record = selected[0];
  if (!record) {
    return (
      <aside className="inspector inspector-none">
        <Text className="secondary">{t("Select an upload to view its details")}</Text>
      </aside>
    );
  }
  return (
    <Inspector
      record={record}
      tags={props.tags}
      collections={props.collections}
      destinations={props.destinations}
      showPreview={props.showPreview}
      onCopy={() => props.copy([record])}
      onQr={() => props.showQr(record)}
      more={
        <Button
          icon={<MoreHorizontalRegular />}
          aria-label={t("More")}
          title={t("More")}
          onClick={(event) => {
            const rect = (event.currentTarget as HTMLElement).getBoundingClientRect();
            props.onMenuAt(record, rect.left, rect.bottom + 4);
          }}
        />
      }
      footer={props.footer}
    />
  );
}

// MARK: - Tiles

/** What a tile, card or row calls. */
interface TileActions {
  click: (id: string, event: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) => void;
  contextMenu: (record: UploadRecord, event: ReactMouseEvent) => void;
  zoom: (record: UploadRecord) => void;
  copy: (record: UploadRecord) => void;
  /** Photos: a double click opens it in the Viewer. */
  view: (record: UploadRecord) => void;
}

/** Always this render's actions, behind functions that stay the same, so a
 * render of the layout isn't one of every tile. */
function useTileActions(props: HistoryLayoutProps): TileActions {
  const latest = useRef<TileActions | null>(null);
  latest.current = {
    click: props.selection.click,
    contextMenu: props.onContextMenu,
    zoom: props.zoom,
    copy: (record) => props.copy([record]),
    view: (record) => {
      props.selection.set([record.id]);
      props.onLayout("viewer");
    },
  };
  return useMemo<TileActions>(
    () => ({
      click: (id, event) => latest.current?.click(id, event),
      contextMenu: (record, event) => latest.current?.contextMenu(record, event),
      zoom: (record) => latest.current?.zoom(record),
      copy: (record) => latest.current?.copy(record),
      view: (record) => latest.current?.view(record),
    }),
    [],
  );
}

/** The value given before while the new one says the same. */
function useSame<T>(value: T): T {
  const kept = useRef(value);
  if (!sameValue(kept.current, value)) kept.current = value;
  return kept.current;
}

/** Whether a tile's own limited link was seen used up, in the details or in
 * another window: a tile that isn't rendered wouldn't find out. */
const seenUsedUp = (record: UploadRecord, destinations: DestinationConfig[]) => ownLinkLimited(record, destinations) && ownLinkSeenUsedUp(record.id);

// MARK: - Grid

interface GridTileProps {
  record: UploadRecord;
  selected: boolean;
  broken: boolean;
  /** Its first tag's colour. */
  dot: string | null;
  actions: TileActions;
}

const GridTile = memo(function GridTile({ record, selected, broken, dot, actions }: GridTileProps) {
  const { t, locale } = useI18n();
  return (
    <button
      type="button"
      id={`record-${record.id}`}
      className={`grid-tile ${selected ? "grid-tile-selected" : ""}`}
      onClick={(event) => actions.click(record.id, event)}
      onDoubleClick={() => actions.zoom(record)}
      onContextMenu={(event) => actions.contextMenu(record, event)}
    >
      <div className="grid-tile-visual">
        <Visual record={record} />
        {record.starredAt ? <StarFilled className="tile-star" /> : null}
        {broken && <span className="tile-badge tile-badge-error">{t("Link broken")}</span>}
      </div>
      <span className="grid-tile-name ellipsis" title={record.localFilename}>
        {record.localFilename}
      </span>
      <span className="grid-tile-meta secondary">
        <span className="ellipsis">
          {record.destinationName} · {formatBytes(record.byteSize, locale)}
        </span>
        {dot && <span className="tag-dot" style={{ background: dot }} />}
      </span>
    </button>
  );
}, samePropsBut<GridTileProps>("record"));

function GridLayout(props: HistoryLayoutProps) {
  const { t } = useI18n();
  const dayTitle = useDayTitle();
  const actions = useTileActions(props);
  const [shown, more, hasMore] = useIncremental(props.records, 240);
  const sections = useMemo(() => byDay(shown), [shown]);
  return (
    <div className="layout-split">
      <div className="layout-main">
        <LayoutHeader
          title={props.title}
          subtitle={props.records.length === 1 ? t("1 upload") : t("{0} uploads", props.records.length)}
          layout={props.layout}
          onLayout={props.onLayout}
          search={{ value: props.searchText, onChange: props.onSearch }}
        />
        <div className="layout-scroll">
          {props.records.length === 0 ? (
            <NoUploads {...props} />
          ) : (
            <>
              {sections.map((section) => (
                <section key={section.day}>
                  <Text weight="semibold" className="layout-section-title">
                    {dayTitle(section.day)}
                  </Text>
                  <div className="grid-tiles">
                    {section.records.map((record) => (
                      <GridTile
                        key={record.id}
                        record={record}
                        selected={props.selection.selected.has(record.id)}
                        broken={!!props.linkHealth.entries[record.id]?.broken}
                        dot={firstTagColor(record, props.tags) ?? null}
                        actions={actions}
                      />
                    ))}
                  </div>
                </section>
              ))}
              {hasMore && <ShowMore onClick={more} />}
            </>
          )}
        </div>
      </div>
      <div className="layout-side">
        <SideInspector {...props} />
      </div>
    </div>
  );
}

// MARK: - Table

type DateRange = "any" | "today" | "week" | "month";
type Status = "all" | "starred" | "broken";
type SortKey = "name" | "size" | "uploaded";

interface TableRowProps {
  record: UploadRecord;
  selected: boolean;
  broken: boolean;
  /** Not read: the Link cell finds it out when the row renders. */
  usedUp: boolean;
  tags: Pick<Group, "id" | "name" | "color">[];
  destinations: DestinationConfig[];
  edgeShown: boolean;
  views: EdgeRecordViews | undefined;
  /** Not read: "Today" is out of date when it changes. */
  today: string;
  actions: TileActions;
}

const TableRow = memo(function TableRow({ record, selected, broken, tags, destinations, edgeShown, views, actions }: TableRowProps) {
  const { t, locale } = useI18n();
  return (
    <tr
      id={`record-${record.id}`}
      className={selected ? "table-selected" : ""}
      onClick={(event) => actions.click(record.id, event)}
      onDoubleClick={() => actions.zoom(record)}
      onContextMenu={(event) => actions.contextMenu(record, event)}
    >
      <td className="table-check" onClick={(event) => event.stopPropagation()}>
        <Checkbox
          checked={selected}
          aria-label={record.localFilename}
          onChange={() => actions.click(record.id, { ctrlKey: true, metaKey: false, shiftKey: false })}
        />
      </td>
      <td className="table-name">
        <span className="table-name-cell">
          <span className="table-thumb">
            <Visual record={record} showPlay={false} />
          </span>
          <MiddleText text={record.localFilename} />
          {record.starredAt ? <StarFilled className="star-glyph" /> : null}
        </span>
      </td>
      <td className="secondary">{record.destinationName}</td>
      <td className="table-size">{formatBytes(record.byteSize, locale)}</td>
      <td className="nowrap">{whenText(record.createdAt, locale, t)}</td>
      {edgeShown && <EdgeViewsCell views={views} />}
      <TableLinkCell record={record} broken={broken} destinations={destinations} onCopy={() => actions.copy(record)} />
      <td>
        <span className="table-tags">
          {tags
            .filter((candidate) => record.tagIds?.includes(candidate.id))
            .slice(0, 4)
            .map((candidate) => (
              <span key={candidate.id} className="tag-dot" title={candidate.name} style={{ background: tagColorValue(candidate.color) }} />
            ))}
        </span>
      </td>
    </tr>
  );
}, samePropsBut<TableRowProps>("record", "views"));

function TableLayout(props: HistoryLayoutProps) {
  const { t, locale } = useI18n();
  const [type, setType] = useState<KindGroup | "all">("all");
  const [destination, setDestination] = useState<string | null>(null);
  const [range, setRange] = useState<DateRange>("any");
  const [tag, setTag] = useState<string | null>(null);
  const [status, setStatus] = useState<Status>("all");
  const [sort, setSort] = useState<{ key: SortKey; descending: boolean }>({ key: "uploaded", descending: true });

  const destinationsSeen = useMemo(() => {
    const seen = new Map<string, string>();
    for (const record of props.records) if (!seen.has(record.destinationId)) seen.set(record.destinationId, record.destinationName);
    return [...seen.entries()];
  }, [props.records]);

  // Only the broken links' rows change with a link check.
  const statusHealth = status === "broken" ? props.linkHealth.entries : null;
  const rows = useMemo(() => {
    const today = startOfDay(Date.now());
    const since = range === "today" ? today : range === "week" ? today - 6 * 86_400_000 : range === "month" ? today - 29 * 86_400_000 : 0;
    const result = props.records.filter(
      (record) =>
        (type === "all" || kindGroup(record) === type) &&
        (!destination || record.destinationId === destination) &&
        record.createdAt >= since &&
        (!tag || record.tagIds?.includes(tag)) &&
        (status === "all" || (status === "starred" ? !!record.starredAt : !!statusHealth?.[record.id]?.broken)),
    );
    const direction = sort.descending ? -1 : 1;
    return [...result].sort((a, b) => {
      const value =
        sort.key === "name"
          ? a.localFilename.localeCompare(b.localFilename, locale)
          : sort.key === "size"
            ? a.byteSize - b.byteSize
            : a.createdAt - b.createdAt;
      return value * direction;
    });
  }, [props.records, type, destination, range, tag, status, sort, locale, statusHealth]);

  const [shown, more, hasMore] = useIncremental(rows, 300);
  // Aktar Edge's Views (docs/aktar-edge.md, E1), for the rows shown.
  const edgeShown = anyEdge(props.destinations);
  const { views: edgeViews } = useEdgeViews(edgeShown ? shown : [], props.destinations);
  const failed = useFailedJobs();
  const actions = useTileActions(props);
  // Only what a row shows of a tag: its count changes with every upload.
  const tags = useSame(props.tags.map(({ id, name, color }) => ({ id, name, color })));
  const destinations = useSame(props.destinations);
  const today = new Date().toDateString();
  const filtered = type !== "all" || destination || range !== "any" || tag || status !== "all";
  const clearFilters = () => {
    setType("all");
    setDestination(null);
    setRange("any");
    setTag(null);
    setStatus("all");
  };
  const selected = rows.filter((record) => props.selection.selected.has(record.id));
  const allSelected = rows.length > 0 && selected.length === rows.length;

  const chip = <T extends string>(label: string, active: boolean, value: T, options: [T, string][], onChange: (value: T) => void) => (
    <Menu checkedValues={{ choice: [value] }} onCheckedValueChange={(_, data) => onChange(data.checkedItems[0] as T)}>
      <MenuTrigger disableButtonEnhancement>
        <Button size="small" shape="circular" className={`filter-chip ${active ? "filter-chip-active" : ""}`} icon={<ChevronDownRegular />} iconPosition="after">
          {label}
        </Button>
      </MenuTrigger>
      <MenuPopover>
        <MenuList>
          {options.map(([option, text]) => (
            <MenuItemRadio key={option} name="choice" value={option}>
              {text}
            </MenuItemRadio>
          ))}
        </MenuList>
      </MenuPopover>
    </Menu>
  );

  const typeOptions: [KindGroup | "all", string][] = [
    ["all", t("All")],
    ...(["images", "videos", "docs", "archives", "other"] as KindGroup[]).map((group) => [group, kindGroupLabel(group, t)] as [KindGroup, string]),
  ];
  const rangeOptions: [DateRange, string][] = [
    ["any", t("Any time")],
    ["today", t("Today")],
    ["week", t("Last 7 days")],
    ["month", t("Last 30 days")],
  ];
  const statusOptions: [Status, string][] = [
    ["all", t("All")],
    ["starred", t("Starred")],
    ["broken", t("Broken link")],
  ];

  const header = (key: SortKey, label: string, className = "") => (
    <th className={className}>
      <button
        type="button"
        className={`table-sort ${sort.key === key ? "table-sort-active" : ""}`}
        onClick={() => setSort((current) => ({ key, descending: current.key === key ? !current.descending : key !== "name" }))}
      >
        {label}
        {sort.key === key && <ChevronDownRegular className={sort.descending ? "" : "flip"} />}
      </button>
    </th>
  );

  return (
    <div className="layout-main layout-table">
      <LayoutHeader
        title={
          <>
            {props.title} <span className="secondary">· {props.records.length}</span>
          </>
        }
        layout={props.layout}
        onLayout={props.onLayout}
        search={{ value: props.searchText, onChange: props.onSearch }}
      />
      <div className="table-filters">
        {chip(
          type === "all" ? t("Type: All") : t("Type: {0}", kindGroupLabel(type, t)),
          type !== "all",
          type,
          typeOptions,
          setType,
        )}
        {chip(
          destination ? t("Destination: {0}", destinationsSeen.find(([id]) => id === destination)?.[1] ?? "") : t("Destination: All"),
          !!destination,
          destination ?? "",
          [["", t("All Destinations")], ...destinationsSeen],
          (value) => setDestination(value || null),
        )}
        {chip(range === "any" ? t("Date") : t("Date: {0}", rangeOptions.find(([value]) => value === range)?.[1] ?? ""), range !== "any", range, rangeOptions, setRange)}
        {props.tags.length > 0 &&
          chip(
            tag ? t("Tag: {0}", props.tags.find((candidate) => candidate.id === tag)?.name ?? "") : t("Tag"),
            !!tag,
            tag ?? "",
            [["", t("Any tag")], ...props.tags.map((candidate) => [candidate.id, candidate.name] as [string, string])],
            (value) => setTag(value || null),
          )}
        {chip(status === "all" ? t("Status") : t("Status: {0}", statusOptions.find(([value]) => value === status)?.[1] ?? ""), status !== "all", status, statusOptions, setStatus)}
        <span className="table-count secondary">{t("{0} of {1}", rows.length, props.records.length)}</span>
      </div>
      <div className="layout-scroll table-scroll">
        {rows.length === 0 && failed.length === 0 ? (
          filtered ? (
            <LayoutEmpty icon={<SearchRegular fontSize={28} />} title={t("No rows match")} action={{ label: t("Clear Filters"), onClick: clearFilters }} />
          ) : (
            <NoUploads {...props} />
          )
        ) : (
          <table className="upload-table">
            <thead>
              <tr>
                <th className="table-check">
                  <Checkbox
                    checked={allSelected ? true : selected.length > 0 ? "mixed" : false}
                    aria-label={t("Select All")}
                    onChange={() => props.selection.set(allSelected ? [] : rows.map((record) => record.id))}
                  />
                </th>
                {header("name", t("Name"), "table-name")}
                <th>{t("Destination")}</th>
                {header("size", t("Size"), "table-size")}
                {header("uploaded", t("Uploaded"))}
                {edgeShown && <th className="table-size">{t("Views")}</th>}
                <th>{t("Link")}</th>
                <th>{t("Tags")}</th>
              </tr>
            </thead>
            <tbody>
              {failed.map((job) => (
                <tr key={job.id} className="table-failed">
                  <td className="table-check" />
                  <td className="table-name">
                    <span className="table-name-cell">
                      <FileIcon filename={job.filename} size={18} />
                      <MiddleText text={job.filename} />
                    </span>
                  </td>
                  <td className="secondary">{job.destinationName}</td>
                  <td />
                  <td />
                  {edgeShown && <td />}
                  <td>
                    <span className="text-error">{t("Failed")}</span> ·{" "}
                    <button type="button" className="link-button" onClick={() => api.retryJob(job.id)}>
                      {t("Retry")}
                    </button>
                  </td>
                  <td />
                </tr>
              ))}
              {shown.map((record) => (
                <TableRow
                  key={record.id}
                  record={record}
                  selected={props.selection.selected.has(record.id)}
                  broken={!!props.linkHealth.entries[record.id]?.broken}
                  usedUp={seenUsedUp(record, props.destinations)}
                  tags={tags}
                  destinations={destinations}
                  edgeShown={edgeShown}
                  views={edgeViews[record.id]}
                  today={today}
                  actions={actions}
                />
              ))}
            </tbody>
          </table>
        )}
        {hasMore && <ShowMore onClick={more} />}
      </div>
      {selected.length > 0 && (
        <FloatingBar count={selected.length} onClose={() => props.selection.set([])}>
          <SelectionActions {...props} targets={selected} />
        </FloatingBar>
      )}
    </div>
  );
}

/** A wall item's Copy link, left out for an own limited link whose
 * downloads are used up, like the Table's Link column. */
function WallCopyButton({ record, destinations, onCopy }: { record: UploadRecord; destinations: DestinationConfig[]; onCopy: () => void }) {
  const { t } = useI18n();
  if (useOwnLinkUsedUp(record, destinations)) return null;
  return (
    <Button
      size="small"
      shape="circular"
      className="wall-copy"
      icon={<CopyRegular />}
      onClick={(event) => {
        event.stopPropagation();
        onCopy();
      }}
    >
      {t("Copy link")}
    </Button>
  );
}

/** A row's Link: Public with Copy, Link broken, or Used up (no Copy) for
 * an own limited link whose downloads are used up, as the details say. */
function TableLinkCell({ record, broken, destinations, onCopy }: { record: UploadRecord; broken: boolean; destinations: DestinationConfig[]; onCopy: () => void }) {
  const { t } = useI18n();
  const usedUp = useOwnLinkUsedUp(record, destinations);
  return (
    <td>
      <span className="table-link">
        {usedUp ? (
          <span className="secondary">{t("Used up")}</span>
        ) : broken ? (
          <span className="text-error">{t("Link broken")}</span>
        ) : (
          <span>
            <span className="status-dot status-dot-ok" /> {t("Public")}
          </span>
        )}
        {!usedUp && (
          <Button
            size="small"
            appearance="transparent"
            icon={<CopyRegular />}
            aria-label={t("Copy Link")}
            title={t("Copy Link")}
            onClick={(event) => {
              event.stopPropagation();
              onCopy();
            }}
          />
        )}
      </span>
    </td>
  );
}

/** A row's Views: the number, or a blank cell that says why on hover. A
 * link that goes straight to the bucket (workers.dev mode) has what its
 * Edge links and share page counted, and says so on hover. */
function EdgeViewsCell({ views }: { views: EdgeRecordViews | undefined }) {
  const { t, locale } = useI18n();
  if (!views) return <td className="table-size" />;
  if (views.error) return <td className="table-size secondary" title={views.error} />;
  const note = views.counted ? undefined : t("Only Edge links and share pages are counted. This file’s own link goes straight to the bucket.");
  return (
    <td className="table-size" title={note}>
      {views.views.toLocaleString(locale)}
    </td>
  );
}

// MARK: - Wall

type WallTab = "all" | "images" | "videos" | "docs" | "starred";

interface WallItemProps {
  record: UploadRecord;
  selected: boolean;
  /** Not read: Copy link finds it out when the item renders. */
  usedUp: boolean;
  destinations: DestinationConfig[];
  actions: TileActions;
}

const WallItem = memo(function WallItem({ record, selected, destinations, actions }: WallItemProps) {
  return (
    <div
      id={`record-${record.id}`}
      role="button"
      tabIndex={0}
      className={`wall-item wall-${kindGroup(record)} ${selected ? "wall-item-selected" : ""}`}
      onClick={(event) => actions.click(record.id, event)}
      onDoubleClick={() => actions.zoom(record)}
      onContextMenu={(event) => actions.contextMenu(record, event)}
    >
      <Visual record={record} />
      <span className="wall-name ellipsis">{record.localFilename}</span>
      <WallCopyButton record={record} destinations={destinations} onCopy={() => actions.copy(record)} />
    </div>
  );
}, samePropsBut<WallItemProps>("record"));

function WallLayout(props: HistoryLayoutProps) {
  const { t } = useI18n();
  const [tab, setTab] = useState<WallTab>("all");
  const actions = useTileActions(props);
  const destinations = useSame(props.destinations);
  const records = useMemo(
    () =>
      props.records.filter((record) =>
        tab === "all" ? true : tab === "starred" ? !!record.starredAt : tab === "docs" ? ["docs", "archives", "other"].includes(kindGroup(record)) : kindGroup(record) === tab,
      ),
    [props.records, tab],
  );
  const [shown, more, hasMore] = useIncremental(records, 200);
  return (
    <div className="layout-main">
      <LayoutHeader
        title={props.title}
        layout={props.layout}
        onLayout={props.onLayout}
        search={{ value: props.searchText, onChange: props.onSearch }}
        center={
          <TabList size="small" selectedValue={tab} onTabSelect={(_, data) => setTab(data.value as WallTab)}>
            <Tab value="all">{t("All")}</Tab>
            <Tab value="images">{t("Images")}</Tab>
            <Tab value="videos">{t("Videos")}</Tab>
            <Tab value="docs">{t("Docs")}</Tab>
            <Tab value="starred">{t("Starred")}</Tab>
          </TabList>
        }
      />
      <div className="layout-scroll">
        {props.records.length === 0 ? (
          <NoUploads {...props} />
        ) : records.length === 0 ? (
          <LayoutEmpty
            icon={<ImageMultipleRegular fontSize={28} />}
            title={tab === "starred" ? t("Nothing starred yet") : t("Nothing of this kind")}
            text={t("The wall shows images and videos first")}
            action={{ label: t("Switch to Table"), onClick: () => props.onLayout("table") }}
          />
        ) : (
          <div className="wall">
            {shown.map((record) => (
              <WallItem
                key={record.id}
                record={record}
                selected={props.selection.selected.has(record.id)}
                usedUp={seenUsedUp(record, props.destinations)}
                destinations={destinations}
                actions={actions}
              />
            ))}
          </div>
        )}
        {hasMore && <ShowMore onClick={more} />}
      </div>
    </div>
  );
}

// MARK: - Timeline

const WEEKS = 26;

function ActivityStrip({ records, locale }: { records: UploadRecord[]; locale: string }) {
  const { t } = useI18n();
  const counts = useMemo(() => {
    const map = new Map<number, number>();
    for (const record of records) {
      const day = startOfDay(record.createdAt);
      map.set(day, (map.get(day) ?? 0) + 1);
    }
    return map;
  }, [records]);
  const firstWeek = new Date(startOfWeek(Date.now()));
  firstWeek.setDate(firstWeek.getDate() - (WEEKS - 1) * 7);
  const today = startOfDay(Date.now());
  const cells = [];
  for (let week = 0; week < WEEKS; week++) {
    for (let weekday = 0; weekday < 7; weekday++) {
      const date = new Date(firstWeek);
      date.setDate(date.getDate() + week * 7 + weekday);
      const day = date.getTime();
      const count = counts.get(day) ?? 0;
      const level = day > today ? -1 : count === 0 ? 0 : count === 1 ? 1 : count <= 3 ? 2 : count <= 6 ? 3 : 4;
      cells.push(
        <span
          key={day}
          className={`activity-cell activity-${level}`}
          style={{ gridColumn: week + 1, gridRow: weekday + 1 }}
          title={level < 0 ? undefined : t("{0} uploads on {1}", count, new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(date))}
        />,
      );
    }
  }
  return <div className="activity-grid">{cells}</div>;
}

interface TimelineRowProps {
  record: UploadRecord;
  selected: boolean;
  /** What's wrong with its link, when it stopped working. */
  brokenLabel: string | null;
  actions: TileActions;
}

const TimelineRow = memo(function TimelineRow({ record, selected, brokenLabel, actions }: TimelineRowProps) {
  const { t, locale } = useI18n();
  const broken = brokenLabel !== null;
  return (
    <div className="timeline-row">
      <span className="timeline-time secondary">{formatTime(record.createdAt, locale)}</span>
      <span className={`timeline-dot ${broken ? "timeline-dot-warning" : ""}`} />
      <div
        id={`record-${record.id}`}
        className={`timeline-card ${selected ? "timeline-card-selected" : ""}`}
        onClick={(event) => actions.click(record.id, event)}
        onDoubleClick={() => actions.zoom(record)}
        onContextMenu={(event) => actions.contextMenu(record, event)}
      >
        <span className="timeline-thumb">
          <Visual record={record} />
        </span>
        <div className="timeline-card-text">
          <Text weight="semibold" className="ellipsis" title={record.localFilename}>
            {record.localFilename}
          </Text>
          {broken ? (
            <Text size={200} className="text-warning ellipsis">
              {brokenLabel}
            </Text>
          ) : (
            <Text size={200} className="secondary mono ellipsis">
              {recordLink(record).replace(/^https?:\/\//, "")}
            </Text>
          )}
        </div>
        <Button
          icon={<CopyRegular />}
          onClick={(event) => {
            event.stopPropagation();
            actions.copy(record);
          }}
        >
          {t("Copy")}
        </Button>
      </div>
    </div>
  );
}, samePropsBut<TimelineRowProps>("record"));

function TimelineLayout(props: HistoryLayoutProps) {
  const { t, locale } = useI18n();
  const weekStart = startOfWeek(Date.now());
  const actions = useTileActions(props);
  const thisWeek = props.records.filter((record) => record.createdAt >= weekStart);
  const destinationCount = new Set(thisWeek.map((record) => record.destinationId)).size;
  const [shown, more, hasMore] = useIncremental(props.records, 150);
  const sections = useMemo(() => byDay(shown), [shown]);
  const failed = useFailedJobs();
  const today = startOfDay(Date.now());
  const dayHeading = (day: number) => {
    const full = new Intl.DateTimeFormat(locale, { weekday: "long", day: "numeric", month: "long" }).format(new Date(day));
    if (day === today) return `${t("Today")} · ${full}`;
    if (day === today - 86_400_000 || day === startOfDay(new Date(today).setDate(new Date(today).getDate() - 1))) return `${t("Yesterday")} · ${full}`;
    return full;
  };
  return (
    <div className="layout-main">
      <LayoutHeader
        title={props.title}
        subtitle={t("Timeline")}
        layout={props.layout}
        onLayout={props.onLayout}
        search={{ value: props.searchText, onChange: props.onSearch }}
      />
      <div className="layout-scroll">
        {props.records.length === 0 && failed.length === 0 ? (
          <NoUploads {...props} />
        ) : (
          <>
            <div className="timeline-summary">
              <ActivityStrip records={props.records} locale={locale} />
              <div className="timeline-summary-text">
                <Text size={800} weight="semibold">
                  {thisWeek.length}
                </Text>
                <Text>{t("uploads this week")}</Text>
                <Text size={200} className="secondary">
                  {formatBytes(totalBytes(thisWeek), locale)} · {t("{0} destinations", destinationCount)}
                </Text>
              </div>
            </div>
            {failed.length > 0 && (
              <section className="timeline-day">
                <Text size={200} weight="semibold" className="timeline-day-title secondary">
                  {t("Needs attention")}
                </Text>
                {failed.map((job) => (
                  <div key={job.id} className="timeline-row">
                    <span className="timeline-time secondary" />
                    <span className="timeline-dot timeline-dot-error" />
                    <div className="timeline-card">
                      <span className="timeline-thumb">
                        <div className="visual">
                          <div className="visual-file">
                            <FileIcon filename={job.filename} size={24} />
                          </div>
                        </div>
                      </span>
                      <div className="timeline-card-text">
                        <Text weight="semibold" className="ellipsis">
                          {job.filename}
                        </Text>
                        <Text size={200} className="text-error ellipsis">
                          {t("Upload failed")} · {job.state.kind === "failed" ? job.state.message : ""}
                        </Text>
                      </div>
                      <Button icon={<ArrowClockwiseRegular />} onClick={() => api.retryJob(job.id)}>
                        {t("Retry")}
                      </Button>
                    </div>
                  </div>
                ))}
              </section>
            )}
            {sections.map((section) => (
              <section key={section.day} className="timeline-day">
                <Text size={200} weight="semibold" className="timeline-day-title secondary">
                  {dayHeading(section.day).toLocaleUpperCase(locale)}
                </Text>
                {section.records.map((record) => {
                  const health = props.linkHealth.entries[record.id];
                  return (
                    <TimelineRow
                      key={record.id}
                      record={record}
                      selected={props.selection.selected.has(record.id)}
                      brokenLabel={health?.broken ? health.label : null}
                      actions={actions}
                    />
                  );
                })}
              </section>
            ))}
            {hasMore && <ShowMore onClick={more} />}
          </>
        )}
      </div>
    </div>
  );
}

// MARK: - Calendar

function CalendarLayout(props: HistoryLayoutProps) {
  const { t, locale } = useI18n();
  const [month, setMonth] = useState(() => {
    const now = new Date();
    return new Date(now.getFullYear(), now.getMonth(), 1).getTime();
  });
  const [day, setDay] = useState(() => startOfDay(Date.now()));
  const byDayMap = useMemo(() => {
    const map = new Map<number, UploadRecord[]>();
    for (const record of props.records) {
      const key = startOfDay(record.createdAt);
      const list = map.get(key);
      if (list) list.push(record);
      else map.set(key, [record]);
    }
    return map;
  }, [props.records]);
  const monthDate = new Date(month);
  const first = new Date(monthDate.getFullYear(), monthDate.getMonth(), 1);
  const gridStart = new Date(first);
  gridStart.setDate(1 - ((first.getDay() + 6) % 7));
  const daysInMonth = new Date(monthDate.getFullYear(), monthDate.getMonth() + 1, 0).getDate();
  const weeks = Math.ceil((((first.getDay() + 6) % 7) + daysInMonth) / 7);
  const monthCount = props.records.filter((record) => {
    const date = new Date(record.createdAt);
    return date.getFullYear() === monthDate.getFullYear() && date.getMonth() === monthDate.getMonth();
  }).length;
  const today = startOfDay(Date.now());
  const dayRecords = byDayMap.get(day) ?? [];
  const weekdayNames = Array.from({ length: 7 }, (_, index) =>
    new Intl.DateTimeFormat(locale, { weekday: "short" }).format(new Date(2024, 0, 1 + index)),
  );
  const shiftMonth = (delta: number) => setMonth(new Date(monthDate.getFullYear(), monthDate.getMonth() + delta, 1).getTime());
  const goToday = () => {
    const now = new Date();
    setMonth(new Date(now.getFullYear(), now.getMonth(), 1).getTime());
    setDay(today);
  };
  const monthName = new Intl.DateTimeFormat(locale, { month: "long" }).format(monthDate);

  return (
    <div className="layout-split layout-split-wide">
      <div className="layout-main">
        <LayoutHeader
          title={new Intl.DateTimeFormat(locale, { month: "long", year: "numeric" }).format(monthDate)}
          subtitle={t("{0} uploads this month", monthCount)}
          layout={props.layout}
          onLayout={props.onLayout}
          search={{ value: props.searchText, onChange: props.onSearch }}
          actions={
            <div className="calendar-nav">
              <Button icon={<ChevronLeftRegular />} aria-label={t("Previous Month")} title={t("Previous Month")} onClick={() => shiftMonth(-1)} />
              <Button onClick={goToday}>{t("Today")}</Button>
              <Button icon={<ChevronRightRegular />} aria-label={t("Next Month")} title={t("Next Month")} onClick={() => shiftMonth(1)} />
            </div>
          }
        />
        <div className="calendar">
          <div className="calendar-weekdays">
            {weekdayNames.map((name) => (
              <Text key={name} size={200} weight="semibold" className="secondary">
                {name}
              </Text>
            ))}
          </div>
          <div className="calendar-grid" style={{ gridTemplateRows: `repeat(${weeks}, 1fr)` }}>
            {Array.from({ length: weeks * 7 }, (_, index) => {
              const date = new Date(gridStart);
              date.setDate(gridStart.getDate() + index);
              const key = date.getTime();
              const inMonth = date.getMonth() === monthDate.getMonth();
              const records = byDayMap.get(key) ?? [];
              return (
                <button
                  type="button"
                  key={key}
                  className={`calendar-day ${inMonth ? "" : "calendar-day-outside"} ${key === day ? "calendar-day-selected" : ""}`}
                  onClick={() => setDay(key)}
                >
                  <span className={`calendar-number ${key === today ? "calendar-today" : ""}`}>{date.getDate()}</span>
                  {records.length > 0 && (
                    <span className="calendar-stack">
                      {records.slice(0, 3).map((record) => (
                        <span key={record.id} className="calendar-thumb">
                          <Visual record={record} showPlay={false} />
                        </span>
                      ))}
                      {records.length > 3 && <span className="calendar-more secondary">+{records.length - 3}</span>}
                    </span>
                  )}
                </button>
              );
            })}
          </div>
          {monthCount === 0 && (
            <div className="calendar-empty">
              <LayoutEmpty
                icon={<CalendarTodayRegular fontSize={28} />}
                title={t("No uploads in {0}", monthName)}
                text={t("Days with uploads get a thumbnail")}
                action={{ label: t("Go to Today"), onClick: goToday }}
              />
            </div>
          )}
        </div>
      </div>
      <aside className="layout-side calendar-side">
        <Text weight="semibold" size={400}>
          {new Intl.DateTimeFormat(locale, { weekday: "long", day: "numeric", month: "long" }).format(new Date(day))}
        </Text>
        <Text size={200} className="secondary">
          {dayRecords.length === 0 ? t("No uploads") : `${dayRecords.length === 1 ? t("1 upload") : t("{0} uploads", dayRecords.length)} · ${formatBytes(totalBytes(dayRecords), locale)}`}
        </Text>
        <div className="day-list">
          {dayRecords.map((record) => (
            <div
              key={record.id}
              className={`day-row ${props.selection.selected.has(record.id) ? "day-row-selected" : ""}`}
              onClick={(event) => props.selection.click(record.id, event)}
              onDoubleClick={() => props.zoom(record)}
              onContextMenu={(event) => props.onContextMenu(record, event)}
            >
              <span className="day-thumb">
                <Visual record={record} />
              </span>
              <span className="day-row-text">
                <Text className="middle-host">
                  <MiddleText text={record.localFilename} />
                </Text>
                <Text size={200} className="secondary ellipsis">
                  {record.destinationName} · {formatTime(record.createdAt, locale)}
                </Text>
              </span>
            </div>
          ))}
        </div>
        {dayRecords.length > 0 && (
          <div className="calendar-actions">
            <Button appearance="primary" icon={<CopyRegular />} onClick={() => props.copy(dayRecords)}>
              {dayRecords.length > 1 ? t("Copy {0} Links", dayRecords.length) : t("Copy Link")}
            </Button>
            <Button icon={<ImageMultipleRegular />} onClick={() => props.gallery(dayRecords.map((record) => record.id))}>
              {t("Make Gallery")}
            </Button>
          </div>
        )}
      </aside>
    </div>
  );
}

// MARK: - Viewer

function ViewerLayout(props: HistoryLayoutProps) {
  const { t, locale } = useI18n();
  const strip = useRef<HTMLDivElement>(null);
  const current = props.selectedRecords[0] ?? null;
  const thumbnail = useThumbnailURL(current);
  // A used-up limited link isn't opened from the preview either.
  const usedUp = useOwnLinkUsedUp(current, props.destinations);
  const index = current ? props.records.findIndex((record) => record.id === current.id) : -1;
  useEffect(() => {
    if (props.active && !current && props.records.length > 0) props.selection.set([props.records[0].id]);
  }, [props.active, current, props.records]);
  useEffect(() => {
    if (current) strip.current?.querySelector(`[data-id="${current.id}"]`)?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [current?.id]);
  const go = (delta: number) => {
    const next = props.records[Math.max(0, Math.min(props.records.length - 1, index + delta))];
    if (next) props.selection.set([next.id]);
  };
  return (
    <div className="layout-split viewer">
      <div className="layout-main viewer-main">
        <LayoutHeader
          title={props.title}
          subtitle={t("Viewer")}
          layout={props.layout}
          onLayout={props.onLayout}
          search={{ value: props.searchText, onChange: props.onSearch }}
        />
        {props.records.length === 0 ? (
          <NoUploads {...props} />
        ) : !current ? (
          <LayoutEmpty icon={<ImageMultipleRegular fontSize={28} />} title={t("Nothing to show")} text={t("Select a file in the strip")} />
        ) : (
          <div className="viewer-stage">
            <Button
              shape="circular"
              size="large"
              className="viewer-arrow"
              icon={<ChevronLeftRegular />}
              aria-label={t("Previous")}
              disabled={index <= 0}
              onClick={() => go(-1)}
            />
            <div className="viewer-preview" key={current.id} onDoubleClick={() => props.zoom(current)}>
              <RecordPreview
                record={current}
                url={current.publicUrl}
                filename={current.localFilename}
                mimeType={current.mimeType}
                browserURL={usedUp ? null : current.publicUrl}
                placeholder={thumbnail}
                size={current.byteSize}
                onZoom={() => props.zoom(current)}
              />
            </div>
            <Button
              shape="circular"
              size="large"
              className="viewer-arrow"
              icon={<ChevronRightRegular />}
              aria-label={t("Next")}
              disabled={index >= props.records.length - 1}
              onClick={() => go(1)}
            />
          </div>
        )}
        <div className="filmstrip" ref={strip}>
          {props.records.slice(Math.max(0, index - 60), Math.max(0, index - 60) + 160).map((record) => (
            <button
              type="button"
              key={record.id}
              data-id={record.id}
              className={`filmstrip-item ${record.id === current?.id ? "filmstrip-item-selected" : ""}`}
              onClick={() => props.selection.set([record.id])}
              onContextMenu={(event) => props.onContextMenu(record, event)}
              title={record.localFilename}
            >
              <Visual record={record} />
            </button>
          ))}
        </div>
      </div>
      <div className="layout-side">
        {current && (
          <SideInspector
            {...props}
            showPreview={false}
            footer={
              <Text size={200} className="secondary viewer-hint">
                {t("← → to move · Space for full screen")}
              </Text>
            }
          />
        )}
        {current && (
          <Text size={200} className="secondary viewer-position">
            {t("{0} of {1}", index + 1, props.records.length)} · {whenText(current.createdAt, locale, t)}
          </Text>
        )}
      </div>
    </div>
  );
}

// MARK: - Photos

type PhotoGrouping = "years" | "months" | "all";

interface PhotoProps {
  record: UploadRecord;
  selected: boolean;
  actions: TileActions;
}

const Photo = memo(function Photo({ record, selected, actions }: PhotoProps) {
  return (
    <button
      type="button"
      id={`record-${record.id}`}
      className={`photo ${selected ? "photo-selected" : ""}`}
      onClick={(event) => actions.click(record.id, event)}
      onDoubleClick={() => actions.view(record)}
      onContextMenu={(event) => actions.contextMenu(record, event)}
      title={record.localFilename}
    >
      <Visual record={record} />
      {selected && <CheckmarkCircleFilled className="photo-check" />}
    </button>
  );
}, samePropsBut<PhotoProps>("record"));

function PhotosLayout(props: HistoryLayoutProps) {
  const { t, locale } = useI18n();
  const [grouping, setGrouping] = useState<PhotoGrouping>("months");
  const [size, setSize] = useState(140);
  const actions = useTileActions(props);
  const photos = useMemo(() => props.records.filter(isVisual), [props.records]);
  const [shown, more, hasMore] = useIncremental(photos, 400);
  const groups = useMemo(() => {
    if (grouping === "all") return [{ key: "all", title: "", records: shown }];
    const order: { key: string; title: string; records: UploadRecord[] }[] = [];
    const byKey = new Map<string, (typeof order)[number]>();
    for (const record of shown) {
      const date = new Date(record.createdAt);
      const key = grouping === "years" ? String(date.getFullYear()) : `${date.getFullYear()}-${date.getMonth()}`;
      let group = byKey.get(key);
      if (!group) {
        group = {
          key,
          title: grouping === "years" ? String(date.getFullYear()) : new Intl.DateTimeFormat(locale, { month: "long", year: "numeric" }).format(date),
          records: [],
        };
        byKey.set(key, group);
        order.push(group);
      }
      group.records.push(record);
    }
    return order;
  }, [shown, grouping, locale]);
  const selected = photos.filter((record) => props.selection.selected.has(record.id));
  return (
    <div className="layout-main photos">
      <LayoutHeader
        title={props.title}
        layout={props.layout}
        onLayout={props.onLayout}
        search={{ value: props.searchText, onChange: props.onSearch }}
        center={
          <TabList size="small" selectedValue={grouping} onTabSelect={(_, data) => setGrouping(data.value as PhotoGrouping)}>
            <Tab value="years">{t("Years")}</Tab>
            <Tab value="months">{t("Months")}</Tab>
            <Tab value="all">{t("All")}</Tab>
          </TabList>
        }
        actions={
          <div className="photos-zoom">
            <ZoomOutRegular fontSize={18} className="secondary" />
            <Slider size="small" min={80} max={260} step={10} value={size} aria-label={t("Thumbnail size")} onChange={(_, data) => setSize(data.value)} />
            <ZoomInRegular fontSize={18} className="secondary" />
          </div>
        }
      />
      <div className="layout-scroll photos-scroll">
        {props.records.length === 0 ? (
          <NoUploads {...props} />
        ) : photos.length === 0 ? (
          <LayoutEmpty
            icon={<ImageMultipleRegular fontSize={28} />}
            title={t("No photos or videos")}
            text={t("Other files are in Standard")}
            action={{ label: t("Switch View"), onClick: () => props.onLayout("standard") }}
          />
        ) : (
          groups.map((group) => (
            <section key={group.key}>
              {group.title && (
                <Text size={500} weight="semibold" className="photos-title">
                  {group.title}
                </Text>
              )}
              <div className="photos-grid" style={{ gridTemplateColumns: `repeat(auto-fill, minmax(${size}px, 1fr))` }}>
                {group.records.map((record) => (
                  <Photo key={record.id} record={record} selected={props.selection.selected.has(record.id)} actions={actions} />
                ))}
              </div>
            </section>
          ))
        )}
        {hasMore && <ShowMore onClick={more} />}
      </div>
      {selected.length > 0 && (
        <FloatingBar count={selected.length} onClose={() => props.selection.set([])}>
          <SelectionActions {...props} targets={selected} withGallery withTag={false} />
        </FloatingBar>
      )}
    </div>
  );
}
