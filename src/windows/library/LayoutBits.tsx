import { Button, SearchBox, Text } from "@fluentui/react-components";
import { CopyRegular, DismissRegular, PlayFilled, QrCodeRegular, StarFilled } from "@fluentui/react-icons";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { FileIcon, useHasNoThumbnail, useThumbnailURL } from "../../components/FileVisuals";
import type { DestinationConfig, UploadRecord } from "../../lib/api";
import { expiryLabel, extensionOf, formatBytes, formatDateTime, recordLink, shortDay, formatTime } from "../../lib/format";
import { useI18n, type Translate } from "../../lib/i18n";
import { fileKind, type Group } from "../../lib/library";
import { useReadsSigned } from "../../lib/previewLinks";
import { tagColorValue } from "./LibraryBits";
import { useOwnLinkUsedUp } from "../../lib/ownLink";
import { EdgeViewsSection } from "./EdgeViews";
import { ViewMenuButton, type LibraryLayout } from "./layouts";

/** What the views group uploads by: their kind, in a few broad sets. */
export type KindGroup = "videos" | "images" | "docs" | "archives" | "other";

export function kindGroup(record: Pick<UploadRecord, "mimeType" | "localFilename">): KindGroup {
  switch (fileKind(record)) {
    case "video":
      return "videos";
    case "image":
      return "images";
    case "pdf":
    case "text":
      return "docs";
    case "archive":
      return "archives";
    default: {
      const extension = extensionOf(record.localFilename);
      if (["zip", "rar", "7z", "tar", "gz", "tgz", "dmg", "iso"].includes(extension)) return "archives";
      if (["doc", "docx", "xls", "xlsx", "ppt", "pptx", "md", "txt", "pages", "key", "numbers", "csv"].includes(extension)) return "docs";
      return "other";
    }
  }
}

export function kindGroupLabel(group: KindGroup, t: Translate) {
  switch (group) {
    case "videos":
      return t("Videos");
    case "images":
      return t("Images");
    case "docs":
      return t("Docs");
    case "archives":
      return t("Archives");
    case "other":
      return t("Other");
  }
}

export const isVisual = (record: UploadRecord) => {
  const group = kindGroup(record);
  return group === "images" || group === "videos";
};

export function startOfDay(millis: number) {
  const date = new Date(millis);
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

/** Monday of the week the time is in. */
export function startOfWeek(millis: number) {
  const date = new Date(startOfDay(millis));
  const weekday = (date.getDay() + 6) % 7;
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() - weekday).getTime();
}

export const totalBytes = (records: UploadRecord[]) => records.reduce((sum, record) => sum + record.byteSize, 0);

/** "Today, 13:11" or "Dec 7, 14:02". */
export function whenText(millis: number, locale: string, t: Translate) {
  return `${shortDay(millis, locale, t)} ${formatTime(millis, locale)}`;
}

/** An upload's picture: its thumbnail on this device, an image's own link
 * when there's none, or a tile with its file type. */
export function Visual({ record, fit = "cover", showPlay = true }: { record: UploadRecord; fit?: "cover" | "contain"; showPlay?: boolean }) {
  const tile = useRef<HTMLDivElement>(null);
  const thumbnail = useThumbnailURL(record, tile);
  const hasNone = useHasNoThumbnail(record.id);
  const group = kindGroup(record);
  // Not an image's own link when it passes Aktar Edge (that would count a
  // download); its thumbnail comes from the bucket instead.
  const signed = useReadsSigned(record);
  const url = thumbnail ?? (hasNone && group === "images" && !record.encrypted && signed === false ? record.publicUrl : null);
  const [failed, setFailed] = useState(false);
  useEffect(() => setFailed(false), [url]);
  const extension = extensionOf(record.localFilename).toUpperCase();
  return (
    <div ref={tile} className={`visual visual-${group}`}>
      {url && !failed ? (
        <img src={url} alt="" draggable={false} loading="lazy" style={{ objectFit: fit }} onError={() => setFailed(true)} />
      ) : (
        <div className="visual-file">
          <FileIcon filename={record.localFilename} size={28} />
          {extension && <span className="visual-extension">{extension.slice(0, 4)}</span>}
        </div>
      )}
      {showPlay && group === "videos" && (
        <span className="visual-play" aria-hidden>
          <PlayFilled fontSize={14} />
        </span>
      )}
    </div>
  );
}

/** A layout's title row: what's shown, the View menu and the search. */
export function LayoutHeader(props: {
  title: ReactNode;
  subtitle?: ReactNode;
  layout: LibraryLayout;
  onLayout: (layout: LibraryLayout) => void;
  center?: ReactNode;
  actions?: ReactNode;
  search?: { value: string; onChange: (value: string) => void };
}) {
  const { t } = useI18n();
  return (
    <header className="layout-header">
      <div className="layout-heading">
        <Text weight="semibold" size={500} className="ellipsis">
          {props.title}
        </Text>
        {props.subtitle && (
          <Text size={200} className="secondary ellipsis">
            {props.subtitle}
          </Text>
        )}
      </div>
      <div className="layout-header-center">{props.center}</div>
      <div className="layout-header-actions">
        {props.actions}
        <ViewMenuButton layout={props.layout} onChange={props.onLayout} />
        {props.search && (
          <SearchBox
            className="layout-search"
            placeholder={t("Search")}
            value={props.search.value}
            onChange={(_, data) => props.search?.onChange(data.value)}
          />
        )}
      </div>
    </header>
  );
}

/** Why a view is empty, and the one thing to do about it. */
export function LayoutEmpty({ icon, title, text, action }: { icon: ReactNode; title: string; text?: string; action?: { label: string; onClick: () => void; primary?: boolean } }) {
  return (
    <div className="layout-empty">
      <span className="layout-empty-icon">{icon}</span>
      <Text weight="semibold">{title}</Text>
      {text && (
        <Text size={200} className="secondary">
          {text}
        </Text>
      )}
      {action && (
        <Button size="small" appearance={action.primary ? "primary" : "secondary"} onClick={action.onClick}>
          {action.label}
        </Button>
      )}
    </div>
  );
}

/** "2 selected · Copy Links · Tag · …" floating over a view. */
export function FloatingBar({ count, children, onClose }: { count: number; children: ReactNode; onClose: () => void }) {
  const { t } = useI18n();
  return (
    <div className="floating-bar" role="toolbar">
      <Text weight="semibold">{t("{0} selected", count)}</Text>
      {children}
      <Button appearance="transparent" icon={<DismissRegular />} aria-label={t("Clear Selection")} title={t("Clear Selection")} onClick={onClose} />
    </div>
  );
}

/** One upload's details beside a view: picture, Copy Link, its link and
 * a few facts. */
export function Inspector(props: {
  record: UploadRecord;
  tags: Group[];
  collections: Group[];
  destinations: DestinationConfig[];
  showPreview?: boolean;
  heading?: ReactNode;
  onCopy: () => void;
  onQr: () => void;
  more?: ReactNode;
  footer?: ReactNode;
}) {
  const { t, locale } = useI18n();
  const { record } = props;
  const [copied, setCopied] = useState(false);
  useEffect(() => setCopied(false), [record.id]);
  // A limited own link whose downloads are used up no longer opens.
  const usedUp = useOwnLinkUsedUp(record, props.destinations);
  const recordTags = props.tags.filter((tag) => record.tagIds?.includes(tag.id));
  const recordCollections = props.collections.filter((collection) => record.collectionIds?.includes(collection.id));
  const extension = extensionOf(record.localFilename).toUpperCase();
  return (
    <aside className="inspector">
      {props.showPreview !== false && (
        <div className="inspector-preview">
          <Visual record={record} fit="contain" />
        </div>
      )}
      <div className="inspector-title">
        {props.heading ?? (
          <>
            <Text weight="semibold" size={400} className="ellipsis" title={record.localFilename}>
              {record.localFilename}
              {record.starredAt ? <StarFilled className="star-glyph inspector-star" /> : null}
            </Text>
            <Text size={200} className="secondary">
              {[extension, formatBytes(record.byteSize, locale)].filter(Boolean).join(" · ")}
            </Text>
          </>
        )}
      </div>
      <div className="inspector-actions">
        {usedUp ? (
          <Text className="secondary">{t("Used up")}</Text>
        ) : (
          <>
            <Button
              appearance="primary"
              icon={<CopyRegular />}
              onClick={() => {
                props.onCopy();
                setCopied(true);
              }}
            >
              {copied ? t("Copied") : t("Copy Link")}
            </Button>
            <Button icon={<QrCodeRegular />} onClick={props.onQr}>
              {t("QR")}
            </Button>
          </>
        )}
        {props.more}
      </div>
      <div className="inspector-link mono ellipsis" title={recordLink(record)}>
        {recordLink(record).replace(/^https?:\/\//, "")}
      </div>
      <dl className="inspector-facts">
        <dt>{t("Destination")}</dt>
        <dd>{record.destinationName}</dd>
        <dt>{t("Size")}</dt>
        <dd>{formatBytes(record.byteSize, locale)}</dd>
        <dt>{t("Uploaded")}</dt>
        <dd title={formatDateTime(record.createdAt, locale)}>{whenText(record.createdAt, locale, t)}</dd>
        <dt>{t("Auto-delete")}</dt>
        <dd>{record.expiresAt ? expiryLabel(record.expiresAt, Date.now(), t) : t("Never")}</dd>
      </dl>
      <EdgeViewsSection record={record} destinations={props.destinations} compact />
      {(recordTags.length > 0 || recordCollections.length > 0) && (
        <div className="inspector-chips">
          {recordTags.map((tag) => (
            <span key={tag.id} className="inspector-chip">
              <span className="tag-dot" style={{ background: tagColorValue(tag.color) }} />
              {tag.name}
            </span>
          ))}
          {recordCollections.map((collection) => (
            <span key={collection.id} className="inspector-chip">
              {collection.name}
            </span>
          ))}
        </div>
      )}
      {props.footer}
    </aside>
  );
}

/** Rows that show more of a long list as it scrolls into view. */
export function useIncremental<T>(items: T[], step = 200): [T[], () => void, boolean] {
  const [count, setCount] = useState(step);
  useEffect(() => setCount(step), [items.length === 0, step]);
  const shown = useMemo(() => items.slice(0, count), [items, count]);
  return [shown, () => setCount((current) => current + step), items.length > count];
}

export function ShowMore({ onClick }: { onClick: () => void }) {
  const { t } = useI18n();
  return (
    <div className="layout-show-more">
      <Button appearance="subtle" onClick={onClick}>
        {t("Show More")}
      </Button>
    </div>
  );
}

/** Uploads grouped by day, newest first. */
export function byDay(records: UploadRecord[]) {
  const order: { day: number; records: UploadRecord[] }[] = [];
  const byKey = new Map<number, (typeof order)[number]>();
  for (const record of records) {
    const day = startOfDay(record.createdAt);
    let section = byKey.get(day);
    if (!section) {
      section = { day, records: [] };
      byKey.set(day, section);
      order.push(section);
    }
    section.records.push(record);
  }
  return order;
}

/** A tag's colour dot for an upload: its first coloured tag. */
export function firstTagColor(record: UploadRecord, tags: Group[]) {
  const tag = tags.find((candidate) => record.tagIds?.includes(candidate.id) && candidate.color);
  return tag ? tagColorValue(tag.color) : null;
}
