import { Button, Spinner, Switch, Text } from "@fluentui/react-components";
import { ArrowClockwiseRegular, ArrowUploadRegular, CheckmarkCircleRegular, WarningRegular } from "@fluentui/react-icons";
import { useState } from "react";

import { BucketCheckDialog } from "../../components/BucketCheckDialog";
import { Thumbnail } from "../../components/FileVisuals";
import { MiddleText } from "../../components/MiddleText";
import { api, type DestinationConfig, type Settings, type UploadRecord } from "../../lib/api";
import { formatDateTime, recordLink, shortDay } from "../../lib/format";
import { useI18n, type Translate } from "../../lib/i18n";
import { linkHealthApi, type LinkHealthEntry, type LinkHealthOverview } from "../../lib/linkHealth";

/** "Link broken · 404": the orange line of a broken row in History. */
export function brokenRowLabel(health: LinkHealthEntry | undefined, t: Translate): string | null {
  if (!health?.broken) return null;
  if (health.state === "not-found") return t("Link broken · 404");
  if (health.state === "forbidden") return t("Link broken · 403");
  return t("Link broken");
}

/** "3 links don’t open · checked 2 hours ago" */
export function brokenLinksSubtitle(count: number, lastRun: number | null, locale: string, t: Translate) {
  const links = count === 1 ? t("1 link doesn’t open") : t("{0} links don’t open", count);
  return lastRun ? `${links} · ${t("checked {0}", formatDateTime(lastRun, locale))}` : links;
}

/** Broken Links in the Library sidebar: what doesn't open, why, and one
 * fix per reason; links set aside with Ignore sit in their own group. */
export function BrokenLinksPage({
  records,
  health,
  destinations,
  settings,
  onReplace,
  onRemove,
  onZoom,
  onContextMenu,
}: {
  records: UploadRecord[];
  health: LinkHealthOverview;
  destinations: DestinationConfig[];
  settings: Settings | null;
  onReplace: (record: UploadRecord) => void;
  onRemove: (record: UploadRecord) => void;
  onZoom: (record: UploadRecord) => void;
  onContextMenu: (record: UploadRecord, event: React.MouseEvent) => void;
}) {
  const { t, locale } = useI18n();
  const [bucketCheck, setBucketCheck] = useState<DestinationConfig | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  const broken = records.filter((record) => health.entries[record.id]?.broken);
  const ignored = records.filter((record) => {
    const entry = health.entries[record.id];
    return entry?.ignoredAt && entry.state !== "ok";
  });

  const checkNow = () => void linkHealthApi.checkNow().catch((error) => setProblem(String(error)));

  const reason = (entry: LinkHealthEntry | undefined) => {
    switch (entry?.state) {
      case "not-found":
        return t("404 · file is gone");
      case "forbidden":
        return t("403 · not public anymore");
      case "server-error":
      case "unreachable":
        return t("Server doesn’t answer");
      case undefined:
        return t("Not checked");
      default:
        return entry?.label ?? "";
    }
  };

  const secondLine = (record: UploadRecord, entry: LinkHealthEntry | undefined, ignoredGroup: boolean) => {
    if (ignoredGroup && entry?.ignoredAt) return t("Ignored {0}", shortDay(entry.ignoredAt, locale, t));
    if (entry?.brokenSince) return t("Broken since {0}", shortDay(entry.brokenSince, locale, t));
    return record.destinationName;
  };

  const openBucketCheck = (record: UploadRecord) => {
    const destination = destinations.find((item) => item.id === record.destinationId);
    if (!destination) {
      setProblem(t("This destination isn’t on this device."));
      return;
    }
    setBucketCheck(destination);
  };

  const actions = (record: UploadRecord, entry: LinkHealthEntry | undefined) => {
    switch (entry?.state) {
      case "not-found":
        return (
          <>
            <Button
              appearance="primary"
              size="small"
              icon={<ArrowUploadRegular />}
              onClick={() => {
                onReplace(record);
                void linkHealthApi.forget([record.id]);
              }}
            >
              {t("Upload Again…")}
            </Button>
            <Button
              size="small"
              onClick={() => {
                onRemove(record);
                void linkHealthApi.forget([record.id]);
              }}
            >
              {t("Remove")}
            </Button>
          </>
        );
      case "forbidden":
        return (
          <>
            <Button appearance="primary" size="small" onClick={() => openBucketCheck(record)}>
              {t("Check Bucket…")}
            </Button>
            <Button size="small" onClick={() => void linkHealthApi.setIgnored([record.id], true)}>
              {t("Ignore")}
            </Button>
          </>
        );
      default:
        return (
          <>
            <Button size="small" disabled={health.running} onClick={checkNow}>
              {t("Retry")}
            </Button>
            <Button size="small" onClick={() => void linkHealthApi.setIgnored([record.id], true)}>
              {t("Ignore")}
            </Button>
          </>
        );
    }
  };

  const row = (record: UploadRecord, ignoredGroup: boolean) => {
    const entry = health.entries[record.id];
    return (
      <div
        key={record.id}
        className={`broken-row ${ignoredGroup ? "broken-row-ignored" : ""}`}
        onDoubleClick={() => onZoom(record)}
        onContextMenu={(event) => onContextMenu(record, event)}
      >
        <Thumbnail record={record} size={44} />
        <div className="broken-row-name">
          <Text>
            <MiddleText text={record.localFilename} />
          </Text>
          <Text size={200} className="secondary ellipsis mono">
            {(recordLink(record) ?? "").replace(/^https:\/\//, "")}
          </Text>
        </div>
        <div className="broken-row-reason">
          <Text className="broken-row-label ellipsis">
            <WarningRegular /> {ignoredGroup ? t("Deleted on purpose") : reason(entry)}
          </Text>
          <Text size={200} className="secondary ellipsis">
            {secondLine(record, entry, ignoredGroup)}
          </Text>
        </div>
        <div className="broken-row-actions">
          {ignoredGroup ? (
            <Button size="small" onClick={() => void linkHealthApi.setIgnored([record.id], false)}>
              {t("Stop Ignoring")}
            </Button>
          ) : (
            actions(record, entry)
          )}
        </div>
      </div>
    );
  };

  return (
    <div className="broken-page">
      <div className="broken-page-header">
        <Text weight="semibold" size={500}>
          {t("Broken Links")}
        </Text>
        <Text size={200} className="secondary">
          {brokenLinksSubtitle(broken.length, health.lastRun, locale, t)}
        </Text>
      </div>
      <div className="broken-info">
        <Text className="secondary">
          {t("Aktar opens each link from this device once a day, starting with the newest. Nothing is sent to us; it’s the same request your browser makes.")}
        </Text>
        <Button
          icon={health.running ? <Spinner size="extra-tiny" /> : <ArrowClockwiseRegular />}
          disabled={health.running}
          onClick={checkNow}
        >
          {health.running ? t("Checking {0} of {1}…", health.done, health.total) : t("Check Now")}
        </Button>
      </div>

      {broken.length === 0 ? (
        <div className="broken-empty">
          <CheckmarkCircleRegular fontSize={32} className="success-icon" />
          <Text weight="semibold">{t("No broken links")}</Text>
          <Text className="secondary">{t("Every link checked so far opens.")}</Text>
        </div>
      ) : (
        <div className="broken-card">{broken.map((record) => row(record, false))}</div>
      )}

      {ignored.length > 0 && (
        <>
          <Text weight="semibold" className="secondary">
            {t("Ignored · {0}", ignored.length)}
          </Text>
          <div className="broken-card">{ignored.map((record) => row(record, true))}</div>
        </>
      )}

      <div className="broken-footer">
        <Switch
          checked={settings?.checkLinksDaily ?? true}
          label={t("Check links every day")}
          onChange={(_, data) => void api.updateSettings({ checkLinksDaily: data.checked })}
        />
        <Text size={200} className="secondary">
          {t("In History, broken rows show “Link broken” in orange.")}
        </Text>
      </div>
      {problem && (
        <Text size={200} className="text-error">
          {problem}
        </Text>
      )}

      {bucketCheck && <BucketCheckDialog open config={bucketCheck} credentials={null} onClose={() => setBucketCheck(null)} />}
    </div>
  );
}
