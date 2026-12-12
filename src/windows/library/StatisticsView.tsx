// Library > Statistics (the Mac repo's docs/library.md, part 4): numbers
// from the history on this PC, computed when shown, with an estimate of
// what each destination's storage costs a month.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Dropdown,
  Field,
  Input,
  Link,
  Menu,
  MenuList,
  MenuPopover,
  MenuTrigger,
  Option,
  Spinner,
  Text,
} from "@fluentui/react-components";
import { MoreHorizontalRegular } from "@fluentui/react-icons";
import { useEffect, useMemo, useState } from "react";

import { AlertDialog, MenuEntries, type MenuEntry } from "../../components/Dialogs";
import { errorMessage } from "../../lib/api";
import { formatBytes, formatDateTime } from "../../lib/format";
import { useHistory, useSettings, useTauriEvent } from "../../lib/hooks";
import { useI18n, type Translate } from "../../lib/i18n";
import {
  libraryApi,
  libraryEvents,
  newOperationId,
  type BulkProgress,
  type DestinationStats,
  type FileKind,
  type PriceOverride,
  type Statistics,
  type StatsRange,
} from "../../lib/library";

function money(amount: number, currency: string, locale: string) {
  return new Intl.NumberFormat(locale, { style: "currency", currency, maximumFractionDigits: amount < 1 ? 3 : 2 }).format(amount);
}

function kindName(kind: FileKind, t: Translate) {
  switch (kind) {
    case "image":
      return t("Images");
    case "video":
      return t("Videos");
    case "audio":
      return t("Audio");
    case "pdf":
      return "PDF";
    case "text":
      return t("Text");
    case "archive":
      return t("Archives");
    case "other":
      return t("Other");
  }
}

const kindColors: Record<FileKind, string> = {
  image: "#125EFE",
  video: "#AF52DE",
  audio: "#FF9500",
  pdf: "#FF3B30",
  text: "#34C759",
  archive: "#8E8E93",
  other: "#C7C7CC",
};

/** Uploads on each of the last 30 days, oldest first; the last is today. */
function lastThirtyDays(createdAt: number[]) {
  const today = new Date();
  today.setHours(0, 0, 0, 0);
  const days = Array.from({ length: 30 }, (_, index) => {
    const day = new Date(today);
    day.setDate(today.getDate() - 29 + index);
    return { start: day.getTime(), count: 0 };
  });
  const first = days[0].start;
  for (const time of createdAt) {
    if (time < first) continue;
    for (let index = days.length - 1; index >= 0; index -= 1) {
      if (time >= days[index].start) {
        days[index].count += 1;
        break;
      }
    }
  }
  return days;
}

function sourceName(source: Statistics["sources"][number]["key"], t: Translate) {
  switch (source) {
    case "hand":
      return t("By hand");
    case "watched":
      return t("Watched folders");
    case "request":
      return t("File requests");
    case "imported":
      return t("Imported (ShareX)");
  }
}

/** The row's help: what the estimate leaves out and where the price is from. */
function costHelp(row: DestinationStats, t: Translate) {
  const cost = row.cost;
  if (!cost) return t("Set a price for this destination to see an estimate.");
  if (cost.yours) return t("Your price, kept on this PC only.");
  return [
    cost.accountSize > 1 ? t("Shares a free tier and base fee with {0} other destinations on what looks like the same account.", cost.accountSize - 1) : "",
    t("Free tiers and base fees are counted once per account. Aktar guesses the account from the endpoint and key, so two keys of one account look like two accounts."),
    t("Storage only: egress, requests and minimum storage durations aren’t counted."),
    cost.egress ?? "",
    cost.minimumDays ? t("Files are billed for at least {0} days.", cost.minimumDays) : "",
    cost.note ?? "",
    cost.source ?? "",
  ]
    .filter(Boolean)
    .join("\n");
}

export function StatisticsView({ active, onOpenUpload }: { active: boolean; onOpenUpload: (id: string) => void }) {
  const { t, locale } = useI18n();
  const [settings] = useSettings();
  const [range, setRange] = useState<StatsRange>("allTime");
  const [statistics, setStatistics] = useState<Statistics | null>(null);
  const [counting, setCounting] = useState<{ operationId: string; destinationId: string; objects: number } | null>(null);
  const [pricing, setPricing] = useState<DestinationStats | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [generation, setGeneration] = useState(0);

  useEffect(() => {
    if (!active) return;
    let current = true;
    libraryApi
      .statistics(range)
      .then((result) => current && setStatistics(result))
      .catch((failure) => current && setError(errorMessage(failure)));
    return () => {
      current = false;
    };
  }, [active, range, generation, settings]);

  useTauriEvent<BulkProgress>(libraryEvents.bulkProgress, (event) => {
    if (counting && event.payload.operationId === counting.operationId) setCounting({ ...counting, objects: event.payload.done });
  });

  const count = async (row: DestinationStats) => {
    const operationId = newOperationId();
    setCounting({ operationId, destinationId: row.destinationId, objects: 0 });
    try {
      await libraryApi.countBucket(operationId, row.destinationId);
      setGeneration((value) => value + 1);
    } catch (failure) {
      setError(errorMessage(failure));
    }
    setCounting(null);
  };

  const [history] = useHistory();
  const daily = useMemo(() => lastThirtyDays(history.map((record) => record.createdAt)), [history]);
  const dailyMax = Math.max(1, ...daily.map((day) => day.count));
  const rangeLabels: Record<StatsRange, string> = { allTime: t("All Time"), last12Months: t("Last 12 Months"), last30Days: t("Last 30 Days") };
  const maxMonth = Math.max(1, ...(statistics?.months.map((bar) => bar.uploads) ?? [1]));

  const rowMenu = (row: DestinationStats): MenuEntry[] => [
    { label: t("Set Price…"), onClick: () => setPricing(row) },
    ...(settings?.statsPriceOverrides?.[row.destinationId]
      ? [{ label: t("Use the List Price"), onClick: () => void libraryApi.setPrice(row.destinationId, null).then(() => setGeneration((value) => value + 1)) }]
      : []),
    ...(row.canCount ? [{ label: t("Count Everything in the Bucket"), onClick: () => void count(row) }] : []),
  ];

  return (
    <div className="library-content-and-detail library-single" hidden={!active}>
      <section className="library-list library-list-wide">
        <div className="toolbar">
          <Text weight="semibold" size={400} className="toolbar-title">
            {t("Statistics")}
          </Text>
          <Dropdown value={rangeLabels[range]} selectedOptions={[range]} onOptionSelect={(_, data) => data.optionValue && setRange(data.optionValue as StatsRange)}>
            {(Object.keys(rangeLabels) as StatsRange[]).map((key) => (
              <Option key={key} value={key}>
                {rangeLabels[key]}
              </Option>
            ))}
          </Dropdown>
        </div>
        <div className="list-scroll stats">
          {!statistics ? (
            <div className="centered">
              <Spinner />
            </div>
          ) : (
            <>
              <div className="stats-tiles">
                <div className="stats-tile">
                  <Text size={200} className="secondary">
                    {t("Uploads")}
                  </Text>
                  <Text size={600} weight="semibold">
                    {statistics.uploads.toLocaleString(locale)}
                  </Text>
                  <Text size={200} className="secondary">
                    {t("Uploaded: {0}", formatBytes(statistics.uploadedBytes, locale))}
                  </Text>
                </div>
                <div className="stats-tile">
                  <Text size={200} className="secondary">
                    {t("Stored now")}
                  </Text>
                  <Text size={600} weight="semibold">
                    {formatBytes(statistics.storedBytes, locale)}
                  </Text>
                  <Text size={200} className="secondary">
                    {t("{0} files", statistics.storedCount.toLocaleString(locale))}
                  </Text>
                </div>
                {statistics.totals.map((total) => (
                  <div className="stats-tile" key={total.currency}>
                    <Text size={200} className="secondary">
                      {t("Estimated monthly cost")}
                    </Text>
                    <Text size={600} weight="semibold">
                      {money(total.monthly, total.currency, locale)}
                    </Text>
                  </div>
                ))}
              </div>

              <section className="stats-section stats-card">
                <div className="stats-section-head">
                  <Text weight="semibold">{t("Uploads per day")}</Text>
                  <Text size={200} className="secondary">
                    {t("last 30 days · today highlighted")}
                  </Text>
                </div>
                <svg className="stats-bars stats-daily" viewBox="0 0 600 90" preserveAspectRatio="none" role="img" aria-label={t("Uploads per day")}>
                  {daily.map((day, index) => {
                    const height = (day.count / dailyMax) * 84;
                    return (
                      <rect
                        key={day.start}
                        x={index * 20 + 3}
                        y={88 - height}
                        width={14}
                        height={Math.max(height, day.count > 0 ? 2 : 1)}
                        rx={2}
                        className={index === daily.length - 1 ? "stats-bar stats-bar-today" : day.count > 0 ? "stats-bar" : "stats-bar stats-bar-empty"}
                      >
                        <title>{`${new Date(day.start).toLocaleDateString(locale)}: ${t("{0} uploads", day.count)}`}</title>
                      </rect>
                    );
                  })}
                </svg>
              </section>

              <section className="stats-section">
                <Text weight="semibold">{t("Destinations")}</Text>
                <table className="stats-table">
                  <thead>
                    <tr>
                      <th>{t("Destination")}</th>
                      <th>{t("Uploads")}</th>
                      <th>{t("Stored now")}</th>
                      <th>{t("A month")}</th>
                      <th />
                    </tr>
                  </thead>
                  <tbody>
                    {statistics.destinations.map((row) => (
                      <tr key={row.destinationId} className={row.exists ? undefined : "stats-gone"}>
                        <td>
                          <Text className="ellipsis">{row.name}</Text>
                          {row.counted && (
                            <Text size={200} className="secondary" block>
                              {t("Counted {0}: {1} files, {2} ({3} Aktar’s own)", formatDateTime(row.counted.countedAt, locale), row.counted.objects.toLocaleString(locale), formatBytes(row.counted.bytes, locale), formatBytes(row.counted.aktarBytes, locale))}
                            </Text>
                          )}
                          {counting?.destinationId === row.destinationId && (
                            <span className="inline-row">
                              <Spinner size="extra-tiny" />
                              <Text size={200} className="secondary">
                                {t("Counted so far: {0}", counting.objects.toLocaleString(locale))}
                              </Text>
                              <Link onClick={() => void libraryApi.cancel(counting.operationId)}>{t("Cancel")}</Link>
                            </span>
                          )}
                        </td>
                        <td>{row.uploads.toLocaleString(locale)}</td>
                        <td>{formatBytes(row.storedBytes, locale)}</td>
                        <td title={costHelp(row, t)}>
                          {!row.exists ? (
                            ""
                          ) : row.cost ? (
                            money(row.cost.monthly, row.cost.currency, locale)
                          ) : (
                            <Link onClick={() => setPricing(row)}>{t("Unknown, set a price")}</Link>
                          )}
                        </td>
                        <td>
                          {row.exists && (
                            <Menu>
                              <MenuTrigger disableButtonEnhancement>
                                <Button
                                  size="small"
                                  appearance="subtle"
                                  icon={<MoreHorizontalRegular />}
                                  aria-label={t("More")}
                                  title={row.canCount ? t("Lists every file. On Amazon S3 this costs a little (list requests).") : undefined}
                                />
                              </MenuTrigger>
                              <MenuPopover>
                                <MenuList>
                                  <MenuEntries items={rowMenu(row)} />
                                </MenuList>
                              </MenuPopover>
                            </Menu>
                          )}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                <Text size={200} className="secondary">
                  {t("Prices as of {0}, approximate list prices without tax. Check your provider’s bill.", statistics.pricesAsOf ?? "")}
                </Text>
              </section>

              <section className="stats-section">
                <Text weight="semibold">{t("By month")}</Text>
                <svg className="stats-bars" viewBox={`0 0 ${statistics.months.length * 40} 120`} role="img" aria-label={t("By month")}>
                  {statistics.months.map((bar, index) => {
                    const height = (bar.uploads / maxMonth) * 90;
                    return (
                      <g key={bar.month}>
                        <title>{`${bar.month}: ${t("{0} uploads", bar.uploads)}, ${formatBytes(bar.bytes, locale)}`}</title>
                        <rect x={index * 40 + 8} y={100 - height} width={24} height={Math.max(height, bar.uploads > 0 ? 2 : 0)} rx={3} className="stats-bar" />
                        <text x={index * 40 + 20} y={116} textAnchor="middle" className="stats-bar-label">
                          {bar.month.slice(5)}
                        </text>
                      </g>
                    );
                  })}
                </svg>
              </section>

              <div className="stats-columns">
                <section className="stats-section">
                  <Text weight="semibold">{t("By type")}</Text>
                  {statistics.kinds.length > 0 && (
                    <div className="stats-type-bar">
                      {statistics.kinds.map((share) => (
                        <span key={share.key} title={kindName(share.key, t)} style={{ flexGrow: Math.max(share.bytes, 1), background: kindColors[share.key] }} />
                      ))}
                    </div>
                  )}
                  {statistics.kinds.map((share) => (
                    <div key={share.key} className="stats-line">
                      <Text>
                        <span className="stats-type-dot" style={{ background: kindColors[share.key] }} />
                        {kindName(share.key, t)}
                      </Text>
                      <Text className="secondary">
                        {share.count.toLocaleString(locale)} · {formatBytes(share.bytes, locale)}
                      </Text>
                    </div>
                  ))}
                </section>
                <section className="stats-section">
                  <Text weight="semibold">{t("By source")}</Text>
                  {statistics.sources.map((share) => (
                    <div key={share.key} className="stats-line">
                      <Text>{sourceName(share.key, t)}</Text>
                      <Text className="secondary">
                        {share.count.toLocaleString(locale)} · {formatBytes(share.bytes, locale)}
                      </Text>
                    </div>
                  ))}
                </section>
              </div>

              <section className="stats-section">
                <Text weight="semibold">{t("Largest stored files")}</Text>
                {statistics.largest.map((file) => (
                  <button type="button" key={file.id} className="row stats-file" onClick={() => onOpenUpload(file.id)}>
                    <span className="row-text">
                      <Text className="ellipsis">{file.filename}</Text>
                      <Text size={200} className="secondary ellipsis">
                        {file.destinationName}
                      </Text>
                    </span>
                    <Text className="secondary">{formatBytes(file.bytes, locale)}</Text>
                  </button>
                ))}
              </section>

              <Text size={200} className="secondary stats-footer">
                {t("From your history on this device. Files uploaded from other devices or without Aktar, thumbnails, share pages, the trash and old versions aren’t counted unless you count the bucket.")}
              </Text>
            </>
          )}
        </div>
      </section>
      <PriceDialog
        row={pricing}
        current={pricing ? (settings?.statsPriceOverrides?.[pricing.destinationId] ?? null) : null}
        onClose={() => setPricing(null)}
        onSave={(price) => {
          const row = pricing;
          setPricing(null);
          if (row)
            libraryApi.setPrice(row.destinationId, price).then(
              () => setGeneration((value) => value + 1),
              (failure) => setError(errorMessage(failure)),
            );
        }}
      />
      <AlertDialog open={error !== null} title={t("Something went wrong")} message={error ?? ""} onClose={() => setError(null)} />
    </div>
  );
}

/** Set Price...: per GB-month, USD or EUR, and an optional monthly base. */
function PriceDialog(props: { row: DestinationStats | null; current: PriceOverride | null; onClose: () => void; onSave: (price: PriceOverride) => void }) {
  const { t } = useI18n();
  const [perGB, setPerGB] = useState("");
  const [base, setBase] = useState("");
  const [currency, setCurrency] = useState<"USD" | "EUR">("USD");
  useEffect(() => {
    if (!props.row) return;
    setPerGB(props.current ? String(props.current.perGBMonth) : "");
    setBase(props.current?.baseMonthly != null ? String(props.current.baseMonthly) : "");
    setCurrency(props.current?.currency ?? "USD");
  }, [props.row, props.current]);
  const parse = (text: string) => Number(text.replace(",", "."));
  const valid = perGB.trim() !== "" && Number.isFinite(parse(perGB)) && parse(perGB) >= 0 && (base.trim() === "" || (Number.isFinite(parse(base)) && parse(base) >= 0));
  return (
    <Dialog open={props.row !== null} onOpenChange={(_, data) => !data.open && props.onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Set Price for “{0}”", props.row?.name ?? "")}</DialogTitle>
          <DialogContent className="dialog-stack">
            <Text size={200} className="secondary">
              {t("Kept on this PC only. It’s used instead of the list price.")}
            </Text>
            <Field label={t("Price per GB a month")}>
              <Input inputMode="decimal" value={perGB} onChange={(_, data) => setPerGB(data.value)} />
            </Field>
            <Field label={t("Currency")}>
              <Dropdown value={currency} selectedOptions={[currency]} onOptionSelect={(_, data) => data.optionValue && setCurrency(data.optionValue as "USD" | "EUR")}>
                <Option value="USD">USD</Option>
                <Option value="EUR">EUR</Option>
              </Dropdown>
            </Field>
            <Field label={t("Monthly base fee (optional)")}>
              <Input inputMode="decimal" value={base} onChange={(_, data) => setBase(data.value)} />
            </Field>
          </DialogContent>
          <DialogActions>
            <Button appearance="secondary" onClick={props.onClose}>
              {t("Cancel")}
            </Button>
            <Button
              appearance="primary"
              disabled={!valid}
              onClick={() => props.onSave({ perGBMonth: parse(perGB), currency, baseMonthly: base.trim() === "" ? null : parse(base) })}
            >
              {t("Save")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
