import { Button, Menu, MenuDivider, MenuItem, MenuList, MenuPopover, MenuTrigger, Text } from "@fluentui/react-components";
import {
  BoardRegular,
  CalendarLtrRegular,
  ChevronDownRegular,
  ClockRegular,
  DataBarVerticalRegular,
  EyeRegular,
  FolderRegular,
  GridRegular,
  ImageMultipleRegular,
  ImageRegular,
  PanelLeftRegular,
  SquareMultipleRegular,
  StorageRegular,
  TableRegular,
} from "@fluentui/react-icons";
import { useCallback, useEffect, useState, type ReactElement } from "react";

import { api } from "../../lib/api";
import { useI18n, type Translate } from "../../lib/i18n";

/** The Library's layouts: the standard one (sidebar, list and details) and
 * twelve others over the same history. */
export type LibraryLayout =
  | "standard"
  | "grid"
  | "table"
  | "wall"
  | "timeline"
  | "calendar"
  | "board"
  | "viewer"
  | "columns"
  | "collections"
  | "overview"
  | "storage"
  | "photos";

export const alternateLayouts: LibraryLayout[] = [
  "grid",
  "table",
  "wall",
  "timeline",
  "calendar",
  "board",
  "viewer",
  "columns",
  "collections",
  "overview",
  "storage",
  "photos",
];

/** Layouts over the History list (and its Starred, Broken Links, tag and
 * collection filters); the rest show the whole library. */
export const historyLayouts = new Set<LibraryLayout>(["standard", "grid", "table", "wall", "timeline", "calendar", "viewer", "photos"]);

/** Layouts drawn without the sidebar (Table has an icon strip instead). */
export const sidebarless = new Set<LibraryLayout>(["wall", "calendar", "board", "viewer", "columns", "storage", "photos"]);

export function layoutTitle(layout: LibraryLayout, t: Translate) {
  switch (layout) {
    case "standard":
      return t("Standard");
    case "grid":
      return t("Grid");
    case "table":
      return t("Table");
    case "wall":
      return t("Wall");
    case "timeline":
      return t("Timeline");
    case "calendar":
      return t("Calendar");
    case "board":
      return t("Board");
    case "viewer":
      return t("Viewer");
    case "columns":
      return t("Columns");
    case "collections":
      return t("Collections");
    case "overview":
      return t("Overview");
    case "storage":
      return t("Storage map");
    case "photos":
      return t("Photos");
  }
}

function layoutSubtitle(layout: LibraryLayout, t: Translate) {
  switch (layout) {
    case "standard":
      return t("Sidebar, list and details · default");
    case "grid":
      return t("Thumbnails with an inspector");
    case "table":
      return t("Dense rows, columns and filters");
    case "wall":
      return t("Masonry, full previews");
    case "timeline":
      return t("By time, with an activity strip");
    case "calendar":
      return t("A month at a glance");
    case "board":
      return t("One column per destination");
    case "viewer":
      return t("One big preview and a filmstrip");
    case "columns":
      return t("Browse the bucket folder by folder");
    case "collections":
      return t("Your collections as covers");
    case "overview":
      return t("This week, storage and problems");
    case "storage":
      return t("What takes up the space");
    case "photos":
      return t("Edge-to-edge, by month");
  }
}

export function LayoutIcon({ layout, size = 18 }: { layout: LibraryLayout; size?: number }): ReactElement {
  const props = { fontSize: size };
  switch (layout) {
    case "standard":
      return <PanelLeftRegular {...props} />;
    case "grid":
      return <GridRegular {...props} />;
    case "table":
      return <TableRegular {...props} />;
    case "wall":
      return <ImageMultipleRegular {...props} />;
    case "timeline":
      return <ClockRegular {...props} />;
    case "calendar":
      return <CalendarLtrRegular {...props} />;
    case "board":
      return <BoardRegular {...props} />;
    case "viewer":
      return <EyeRegular {...props} />;
    case "columns":
      return <FolderRegular {...props} />;
    case "collections":
      return <SquareMultipleRegular {...props} />;
    case "overview":
      return <DataBarVerticalRegular {...props} />;
    case "storage":
      return <StorageRegular {...props} />;
    case "photos":
      return <ImageRegular {...props} />;
  }
}

/** Ctrl+0 is Standard, Ctrl+1 to Ctrl+9 the first nine others. */
function shortcutOf(layout: LibraryLayout) {
  if (layout === "standard") return "Ctrl+0";
  const index = alternateLayouts.indexOf(layout);
  return index < 9 ? `Ctrl+${index + 1}` : null;
}

export function layoutForDigit(digit: number): LibraryLayout | null {
  if (digit === 0) return "standard";
  return alternateLayouts[digit - 1] ?? null;
}

function isLayout(value: string | null | undefined): value is LibraryLayout {
  return value === "standard" || alternateLayouts.includes(value as LibraryLayout);
}

const sessionKey = "aktar.libraryLayout";

/** This window's layout: what was chosen here (kept while the window is
 * open, reloads included), else Settings > General > Default view. */
export function useLibraryLayout(): [LibraryLayout, (layout: LibraryLayout) => void] {
  const [layout, setLayoutState] = useState<LibraryLayout>(() => {
    const kept = sessionStorage.getItem(sessionKey);
    return isLayout(kept) ? kept : "standard";
  });
  useEffect(() => {
    if (isLayout(sessionStorage.getItem(sessionKey))) return;
    let current = true;
    api
      .getSettings()
      .then((settings) => {
        if (current && isLayout(settings.libraryView) && !isLayout(sessionStorage.getItem(sessionKey))) setLayoutState(settings.libraryView);
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, []);
  const setLayout = useCallback((next: LibraryLayout) => {
    sessionStorage.setItem(sessionKey, next);
    setLayoutState(next);
  }, []);
  return [layout, setLayout];
}

/** The toolbar's "Grid ▾" button and its menu of layouts. */
export function ViewMenuButton({ layout, onChange }: { layout: LibraryLayout; onChange: (layout: LibraryLayout) => void }) {
  const { t } = useI18n();
  const item = (option: LibraryLayout) => {
    const shortcut = shortcutOf(option);
    return (
      <MenuItem
        key={option}
        icon={<LayoutIcon layout={option} />}
        secondaryContent={shortcut ?? undefined}
        className={`view-menu-item ${option === layout ? "view-menu-item-current" : ""}`}
        onClick={() => onChange(option)}
      >
        <span className="view-menu-text">
          <span>{layoutTitle(option, t)}</span>
          <Text size={200} className="secondary">
            {layoutSubtitle(option, t)}
          </Text>
        </span>
      </MenuItem>
    );
  };
  return (
    <Menu>
      <MenuTrigger disableButtonEnhancement>
        <Button
          appearance="subtle"
          icon={<LayoutIcon layout={layout} />}
          className="view-menu-button"
          title={t("View")}
          aria-label={t("View: {0}", layoutTitle(layout, t))}
        >
          {layoutTitle(layout, t)}
          <ChevronDownRegular className="view-menu-chevron" />
        </Button>
      </MenuTrigger>
      <MenuPopover className="view-menu">
        <MenuList>
          <Text size={200} weight="semibold" className="secondary view-menu-heading">
            {t("View")}
          </Text>
          {item("standard")}
          <MenuDivider />
          {alternateLayouts.map(item)}
          <MenuDivider />
          <Text size={200} className="secondary view-menu-note">
            {t("Each window remembers its view. Set the default in Settings › General.")}
          </Text>
        </MenuList>
      </MenuPopover>
    </Menu>
  );
}

/** Settings > General > Library > Default view's choices. */
export function layoutChoices(t: Translate) {
  return (["standard", ...alternateLayouts] as LibraryLayout[]).map((layout) => ({ value: layout, label: layoutTitle(layout, t) }));
}
