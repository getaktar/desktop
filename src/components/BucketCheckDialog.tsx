import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Spinner,
  Text,
} from "@fluentui/react-components";
import {
  CheckmarkCircleRegular,
  ErrorCircleRegular,
  InfoRegular,
  QuestionCircleRegular,
  StethoscopeRegular,
  WarningRegular,
} from "@fluentui/react-icons";
import { useCallback, useEffect, useState } from "react";

import {
  api,
  errorMessage,
  type BucketCheckLevel,
  type BucketCheckResult,
  type DestinationConfig,
  type StorageCredentials,
} from "../lib/api";
import { destinationProviderName } from "../lib/format";
import { useI18n } from "../lib/i18n";

/** Check Bucket (docs/checks-and-extras.md, part 3): read-only requests with
 * the destination's keys plus one anonymous listing, one row per check with
 * its fix. Add Rule and Set Up Rules change the bucket, then check again. */
export function BucketCheckDialog({
  open,
  config,
  credentials,
  onSetUpExpiryRules,
  onClose,
}: {
  open: boolean;
  config: DestinationConfig;
  credentials: StorageCredentials | null;
  /** The form's own Set Up flow for the Delete after rules. */
  onSetUpExpiryRules?: () => Promise<void>;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [results, setResults] = useState<BucketCheckResult[]>([]);
  const [isChecking, setIsChecking] = useState(false);
  const [isFixing, setIsFixing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [fixError, setFixError] = useState<string | null>(null);
  /** How long the last check took, in seconds. */
  const [seconds, setSeconds] = useState<number | null>(null);
  const [copied, setCopied] = useState(false);

  const check = useCallback(async () => {
    setIsChecking(true);
    setError(null);
    const started = performance.now();
    try {
      const report = await api.checkBucket(config, credentials);
      setResults(report.results);
      setSeconds(Math.max(1, Math.round((performance.now() - started) / 1000)));
    } catch (failure) {
      setResults([]);
      setError(errorMessage(failure));
    } finally {
      setIsChecking(false);
    }
    // The config and keys of the moment the dialog opened.
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setResults([]);
    setFixError(null);
    void check();
  }, [open, check]);

  const fix = async (work: () => Promise<void>) => {
    setIsFixing(true);
    try {
      await work();
      setFixError(null);
    } catch (failure) {
      setFixError(errorMessage(failure));
    } finally {
      setIsFixing(false);
    }
    await check();
  };

  const label = (level: BucketCheckLevel) =>
    ({ ok: t("OK"), info: t("Note"), warning: t("Warning"), problem: t("Problem"), unknown: t("Not checked") })[level];

  const icon = (level: BucketCheckLevel) => {
    switch (level) {
      case "ok":
        return <CheckmarkCircleRegular />;
      case "info":
        return <InfoRegular />;
      case "warning":
        return <WarningRegular />;
      case "problem":
        return <ErrorCircleRegular />;
      default:
        return <QuestionCircleRegular />;
    }
  };

  const order: Record<BucketCheckLevel, number> = { problem: 0, warning: 1, info: 2, unknown: 3, ok: 4 };
  const sorted = [...results].sort((a, b) => order[a.level] - order[b.level]);
  const problems = results.filter((result) => result.level === "problem").length;
  const suggestions = results.filter((result) => result.level === "warning" || result.level === "info").length;
  const headline =
    results.length === 0
      ? t("Bucket {0}", config.bucket)
      : problems === 0 && suggestions === 0
        ? t("Everything looks right")
        : [
            problems === 1 ? t("1 problem") : t("{0} problems", problems),
            suggestions === 1 ? t("1 suggestion") : t("{0} suggestions", suggestions),
          ].join(", ");
  const subtitle = [
    config.name,
    destinationProviderName(config, t),
    t("bucket {0}", config.bucket),
    seconds !== null && !isChecking ? t("checked just now in {0} s", seconds) : null,
  ]
    .filter(Boolean)
    .join(" · ");

  const copyReport = () => {
    const lines = [headline, subtitle, "", ...sorted.map((result) => [`[${label(result.level)}] ${result.title}`, result.detail, result.fix].filter(Boolean).join("\n  "))];
    void navigator.clipboard.writeText(lines.join("\n")).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface style={{ maxWidth: 560 }}>
        <DialogBody>
          <DialogTitle>
            <div className="bucket-check-header">
              <span className="bucket-check-tile" aria-hidden>
                <StethoscopeRegular fontSize={22} />
              </span>
              <div className="bucket-check-heading">
                <Text weight="semibold" size={500}>
                  {headline}
                </Text>
                <Text size={200} className="text-muted">
                  {subtitle}
                </Text>
              </div>
            </div>
          </DialogTitle>
          <DialogContent>
            <div className="bucket-check">
              {isChecking && results.length === 0 && (
                <div className="bucket-check-row">
                  <Spinner size="tiny" label={t("Checking the bucket…")} />
                </div>
              )}
              {error && (
                <Text size={200} className="text-error">
                  {error}
                </Text>
              )}
              {sorted.length > 0 && <div className="bucket-check-card">
              {sorted.map((result) => (
                <div key={result.id} className={`bucket-check-row level-${result.level}`}>
                  <span className="bucket-check-icon" aria-hidden>
                    {icon(result.level)}
                  </span>
                  <div className="bucket-check-text">
                    <div className="bucket-check-head">
                      <Text weight="semibold">{result.title}</Text>
                      <Text size={200} className="bucket-check-level">
                        {label(result.level)}
                      </Text>
                    </div>
                    {result.detail && <Text size={200}>{result.detail}</Text>}
                    {result.fix && (
                      <Text size={200} className="text-muted">
                        {result.fix}
                      </Text>
                    )}
                    {result.action === "add-abort-rule" && (
                      <div>
                        <Button
                          size="small"
                          disabled={isFixing || isChecking}
                          onClick={() => void fix(() => api.bucketAddAbortRule(config, credentials))}
                        >
                          {t("Add Rule")}
                        </Button>
                      </div>
                    )}
                    {result.action === "set-up-expiry-rules" && onSetUpExpiryRules && (
                      <div>
                        <Button size="small" disabled={isFixing || isChecking} onClick={() => void fix(onSetUpExpiryRules)}>
                          {t("Set Up Rules")}
                        </Button>
                      </div>
                    )}
                  </div>
                </div>
              ))}
              </div>}
              {fixError && (
                <Text size={200} className="text-error">
                  {fixError}
                </Text>
              )}
              <Text size={200} className="text-muted">
                {t(
                  "Read-only requests with this destination’s keys, plus one anonymous listing. Nothing in the bucket is changed unless you click a fix.",
                )}
              </Text>
            </div>
          </DialogContent>
          <DialogActions position="start">
            <Button
              disabled={isChecking || isFixing}
              icon={isChecking ? <Spinner size="tiny" /> : undefined}
              onClick={() => void check()}
            >
              {isChecking ? t("Checking…") : t("Check Again")}
            </Button>
          </DialogActions>
          <DialogActions position="end">
            <Button disabled={results.length === 0} onClick={copyReport}>
              {copied ? t("Copied") : t("Copy Report")}
            </Button>
            <Button appearance="primary" onClick={onClose}>
              {t("Done")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
