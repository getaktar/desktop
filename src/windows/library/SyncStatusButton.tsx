// The Library's History Sync status (the Mac repo's docs/history-sync.md,
// "Settings UI"): a small button with the status line that opens a
// popover with the notices and Sync Now. Hidden while sync is off.

import { Button, Popover, PopoverSurface, PopoverTrigger, Spinner, Text } from "@fluentui/react-components";
import { ArrowSyncRegular, WarningFilled } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { api, errorMessage } from "../../lib/api";
import { useI18n } from "../../lib/i18n";
import { statusLines, syncApi, useSyncStatus } from "../../lib/sync";

export function SyncStatusButton() {
  const { t, locale } = useI18n();
  const [status] = useSyncStatus();
  const [now, setNow] = useState(Date.now());
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);
  if (!status.enabled) return null;
  const lines = statusLines(status, t, locale, now);
  const attention = !!status.pause || status.state === "error" || lines.notices.length > 0;
  return (
    <Popover withArrow>
      <PopoverTrigger disableButtonEnhancement>
        <Button
          size="small"
          appearance="subtle"
          className="sync-status-button"
          title={lines.main}
          icon={status.state === "running" ? <Spinner size="extra-tiny" /> : attention ? <WarningFilled className="warning" /> : <ArrowSyncRegular />}
        >
          {t("History Sync")}
        </Button>
      </PopoverTrigger>
      <PopoverSurface>
        <div className="dialog-stack">
          <Text weight="semibold">{lines.main}</Text>
          {lines.notices.map((notice) => (
            <Text key={notice} size={200}>
              {notice}
            </Text>
          ))}
          {error && (
            <Text size={200} className="text-error">
              {error}
            </Text>
          )}
          <div>
            {status.pause ? (
              <Button size="small" onClick={() => api.openWindow("settings")}>
                {t("Open Settings")}
              </Button>
            ) : (
              <Button size="small" disabled={status.state === "running"} onClick={() => syncApi.syncNow().then(() => setError(null), (failure) => setError(errorMessage(failure)))}>
                {t("Sync Now")}
              </Button>
            )}
          </div>
        </div>
      </PopoverSurface>
    </Popover>
  );
}
