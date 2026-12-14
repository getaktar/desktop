import { Spinner, Text } from "@fluentui/react-components";
import { useMemo } from "react";

import type { DestinationConfig, EdgeRecordViews, UploadRecord } from "../../lib/api";
import { useEdgeViews } from "../../lib/edgeViews";
import { formatDateTime } from "../../lib/format";
import { useI18n } from "../../lib/i18n";
import { DetailRow } from "./BucketView";

/** One upload's Aktar Edge counts (the Mac repo's docs/aktar-edge.md, E1),
 * as the details' Views, Downloads and First viewed rows, or a section
 * that isn't there when its destination has no Edge. `compact` is the
 * Inspector's facts list. */
export function EdgeViewsSection({ record, destinations, compact = false }: { record: UploadRecord; destinations: DestinationConfig[]; compact?: boolean }) {
  const { t, locale } = useI18n();
  const records = useMemo(() => [record], [record.id]);
  const { views, loading } = useEdgeViews(records, destinations);
  const hasEdge = destinations.some((destination) => destination.id === record.destinationId && destination.edge);
  if (!hasEdge) return null;
  const counts = views[record.id];
  const note = counts && <EdgeViewsNote counts={counts} />;

  if (compact) {
    if (!counts) return null;
    return (
      <>
        {!counts.error && (
          <dl className="inspector-facts">
            <dt>{t("Views")}</dt>
            <dd>{counts.views.toLocaleString(locale)}</dd>
            <dt>{t("Downloads")}</dt>
            <dd>{counts.downloads.toLocaleString(locale)}</dd>
            <dt>{t("First viewed")}</dt>
            <dd>{counts.firstViewedAt ? formatDateTime(counts.firstViewedAt, locale) : t("Not yet")}</dd>
          </dl>
        )}
        {note}
      </>
    );
  }

  return (
    <section className="detail-section">
      <Text weight="semibold" className="secondary">
        Aktar Edge
      </Text>
      {!counts && loading && <Spinner size="extra-tiny" labelPosition="after" label={t("Loading…")} />}
      {counts && !counts.error && (
        <>
          <DetailRow label={t("Views")} value={counts.views.toLocaleString(locale)} />
          <DetailRow label={t("Downloads")} value={counts.downloads.toLocaleString(locale)} />
          <DetailRow
            label={t("First viewed")}
            value={counts.firstViewedAt ? formatDateTime(counts.firstViewedAt, locale) : t("Not yet")}
            tooltip={counts.firstViewedAt ? formatDateTime(counts.firstViewedAt, locale, "full") : undefined}
          />
        </>
      )}
      {note}
    </section>
  );
}

/** "Includes your own visits.", what is counted for a link that goes
 * straight to the bucket (workers.dev mode), or why there are no counts. */
function EdgeViewsNote({ counts }: { counts: EdgeRecordViews }) {
  const { t } = useI18n();
  if (counts.error) {
    return (
      <Text size={200} className="text-error break">
        {counts.error}
      </Text>
    );
  }
  return (
    <Text size={200} className="secondary">
      {counts.counted ? t("Includes your own visits.") : t("Only Edge links and share pages are counted. This file’s own link goes straight to the bucket.")}
    </Text>
  );
}
