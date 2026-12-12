import { Button, ProgressBar, Spinner, Text } from "@fluentui/react-components";
import { ArrowDownloadRegular, CheckmarkCircleRegular, OpenRegular, WarningRegular } from "@fluentui/react-icons";
import type { ReactNode } from "react";

import { api } from "../lib/api";
import { useUpdateStatus } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { links } from "../lib/links";

/** Release notes as lines: one per non-empty line, list markers dropped. */
function noteLines(notes: string | null) {
  return (notes ?? "")
    .split("\n")
    .map((line) => line.replace(/^\s*(?:[-*•·]|\d+\.)\s*/, "").trim())
    .filter((line) => line !== "" && !line.startsWith("#"));
}

/** The Windows and Linux counterpart of Sparkle's update alert. */
export default function Update() {
  const { t, info } = useI18n();
  const [status] = useUpdateStatus();
  const close = () => api.closeWindow("update");
  const current = info?.version ?? "";

  const header = (tone: "signal" | "success" | "danger", icon: ReactNode, title: string, subtitle?: string) => (
    <div className="update-header">
      <span className={`update-tile update-tile-${tone}`}>{icon}</span>
      <div className="update-heading">
        <Text size={600} weight="semibold">
          {title}
        </Text>
        {subtitle && <Text className="secondary">{subtitle}</Text>}
      </div>
    </div>
  );

  const notesCard = (notes: string | null) => {
    const lines = noteLines(notes);
    if (lines.length === 0) return null;
    return (
      <div className="update-notes selectable">
        <Text weight="semibold">{t("In this version")}</Text>
        <ul>
          {lines.map((line, index) => (
            <li key={index}>{line}</li>
          ))}
        </ul>
      </div>
    );
  };

  const body = (() => {
    switch (status.kind) {
      case "idle":
      case "checking":
        return (
          <>
            {header("signal", <Spinner size="small" />, t("Checking for updates…"), t("You’re using {0}", current))}
            <ProgressBar thickness="large" />
            <Text className="secondary">{t("Aktar looks for a newer version on GitHub. Nothing about you or your files is sent.")}</Text>
            <div className="update-actions">
              <Button onClick={close}>{t("Later")}</Button>
            </div>
          </>
        );
      case "upToDate":
        return (
          <>
            {header("success", <CheckmarkCircleRegular />, t("You’re up to date!"), t("Aktar {0} is currently the newest version available.", current))}
            <Text className="secondary">{t("Aktar checks again about once a day while Automatically check for updates is on.")}</Text>
            <div className="update-actions">
              <Button icon={<OpenRegular />} onClick={() => api.openUrl(`${links.releases}/tag/v${current}`)}>
                {t("What’s New")}
              </Button>
              <span className="update-spacer" />
              <Button appearance="primary" onClick={close}>
                {t("OK")}
              </Button>
            </div>
          </>
        );
      case "available":
        return (
          <>
            {header("signal", <ArrowDownloadRegular />, t("New version ready: {0}", status.version), t("You’re using {0}", current))}
            {notesCard(status.notes)}
            <div className="update-actions">
              <Button onClick={() => api.openUrl(`${links.releases}/tag/v${status.version}`)} icon={<OpenRegular />}>
                {t("What’s New")}
              </Button>
              <span className="update-spacer" />
              <Button onClick={close}>{t("Later")}</Button>
              <Button appearance="primary" onClick={() => api.installUpdate()}>
                {t("Install and Relaunch")}
              </Button>
            </div>
          </>
        );
      case "downloading":
        return (
          <>
            {header("signal", <ArrowDownloadRegular />, t("Downloading Aktar {0}…", status.version), t("You’re using {0}", current))}
            <ProgressBar thickness="large" value={status.progress ?? undefined} />
          </>
        );
      case "readyToInstall":
        return (
          <>
            {header("signal", <ArrowDownloadRegular />, t("New version ready: {0}", status.version), `${t("You’re using {0}", current)} · ${t("downloaded")}`)}
            <Text className="secondary">{t("It will be installed when you’re not using Aktar, or the next time you quit it.")}</Text>
            <div className="update-actions">
              <Button onClick={close}>{t("Later")}</Button>
              <Button appearance="primary" onClick={() => api.installUpdate()}>
                {t("Install and Relaunch")}
              </Button>
            </div>
          </>
        );
      case "failed":
        return (
          <>
            {header("danger", <WarningRegular />, t("Couldn’t download the update"))}
            <pre className="update-error selectable">{status.message}</pre>
            <Text className="secondary">{t("Check your connection and try again, or download it from the releases page. The Microsoft Store version updates itself.")}</Text>
            <div className="update-actions">
              <Button icon={<OpenRegular />} onClick={() => api.openUrl(links.releases)}>
                {t("Releases Page")}
              </Button>
              <Button appearance="primary" onClick={() => api.checkForUpdates()}>
                {t("Try Again")}
              </Button>
            </div>
          </>
        );
    }
  })();

  return <div className="update">{body}</div>;
}
