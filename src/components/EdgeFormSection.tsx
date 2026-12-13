import { Button, Spinner, Text } from "@fluentui/react-components";
import { useEffect, useState } from "react";

import { api, events, type DestinationConfig, type EdgeHealth } from "../lib/api";
import { useLive } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { EdgeSetupDialog, type EdgeAction } from "./EdgeSetupDialog";

/** The destination form's Aktar Edge section (Advanced tab, the Mac repo's
 * docs/aktar-edge.md, "Where"). Changes here are made right away by their
 * own commands, not by Save: the setup, update and removal through the
 * sheet. */
export function EdgeFormSection({ destinationId }: { destinationId: string | null }) {
  const { t } = useI18n();
  // The saved destination, kept current as Edge is set up or removed.
  const [destinations] = useLive(api.listDestinations, [events.destinationsChanged], [] as DestinationConfig[]);
  const destination = destinationId ? (destinations.find((candidate) => candidate.id === destinationId) ?? null) : null;
  const edge = destination?.edge ?? null;
  const [health, setHealth] = useState<EdgeHealth | null>(null);
  const [checking, setChecking] = useState(false);
  const [action, setAction] = useState<EdgeAction | null>(null);

  const edgeURL = edge?.url ?? null;
  useEffect(() => {
    setHealth(null);
    if (!destinationId || !edgeURL) return;
    let current = true;
    setChecking(true);
    api
      .edgeHealth(destinationId)
      .then((next) => current && setHealth(next))
      .catch(() => {})
      .finally(() => current && setChecking(false));
    return () => {
      current = false;
    };
  }, [destinationId, edgeURL]);

  return (
    <>
      <Text weight="semibold" className="form-heading">
        Aktar Edge
      </Text>
      <div className="form-group">
        {!edge ? (
          <>
            <Text size={200} className="secondary">
              {t("Counts, download limits, longer private links and comments, run by a Worker in your own Cloudflare account.")}
            </Text>
            <div>
              <Button disabled={!destination} onClick={() => setAction("setup")}>
                {t("Set Up Aktar Edge…")}
              </Button>
            </div>
            {!destination && (
              <Text size={200} className="secondary">
                {t("Save this destination first, then set up Aktar Edge.")}
              </Text>
            )}
          </>
        ) : (
          <>
            <div className="detail-row">
              <Text className="secondary detail-label">{t("Address")}</Text>
              <Text className="selectable break">{edge.url}</Text>
            </div>
            <Text size={200} className="secondary">
              {edge.mode === "route" ? t("Views of every link are counted.") : t("Views are counted for share pages and links made with Edge.")}
            </Text>
            <EdgeHealthLine health={health} checking={checking} onUpdate={() => setAction("update")} />
            {health && !health.hasKey && (
              <Text size={200} className="text-error">
                {t("This destination’s edge key isn’t on this PC. Set up Edge again to make a new one.")}
              </Text>
            )}
            <div className="button-row">
              {health && !health.hasKey && <Button onClick={() => setAction("setup")}>{t("Set Up Aktar Edge…")}</Button>}
              <Button appearance="subtle" onClick={() => setAction("remove")}>
                {t("Remove Edge…")}
              </Button>
            </div>
          </>
        )}
      </div>
      {destination && action && <EdgeSetupDialog open action={action} destination={destination} onClose={() => setAction(null)} />}
    </>
  );
}

/** "Up to date", "Version 1.1.0 available" with Update Edge…, "Edge is
 * newer than this app", or "Edge doesn't answer" with why. */
function EdgeHealthLine({ health, checking, onUpdate }: { health: EdgeHealth | null; checking: boolean; onUpdate: () => void }) {
  const { t } = useI18n();
  if (checking && !health) return <Spinner size="extra-tiny" labelPosition="after" label={t("Checking…")} />;
  if (!health) return null;
  if (health.error) {
    return (
      <Text size={200} className="text-error break">
        {t("Edge doesn’t answer: {0}", health.error)}
      </Text>
    );
  }
  const version = health.version ? t("Version {0}", health.version) : "";
  switch (health.state) {
    case "upToDate":
      return (
        <Text size={200} className="secondary">
          {`${version} · ${t("Up to date")}`}
        </Text>
      );
    case "updateAvailable":
      return (
        <div className="inline-row">
          <Text size={200}>{t("Version {0} available", health.bundledVersion)}</Text>
          <Button size="small" onClick={onUpdate}>
            {t("Update Edge…")}
          </Button>
        </div>
      );
    case "newerThanApp":
      return (
        <Text size={200} className="secondary">
          {`${version} · ${t("Edge is newer than this app. Update Aktar to manage it.")}`}
        </Text>
      );
    default:
      return (
        <Text size={200} className="secondary">
          {version}
        </Text>
      );
  }
}
