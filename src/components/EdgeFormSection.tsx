import { Button, Checkbox, Field, Input, Select, Spinner, Text } from "@fluentui/react-components";
import { useEffect, useState } from "react";

import {
  api,
  events,
  errorMessage,
  type DestinationConfig,
  type EdgeCopyProgress,
  type EdgeHealth,
  type EdgeMoveState,
  type EdgeNotify,
  type EdgeSendFormat,
  type EdgeSendTo,
  type EdgeSetupOption,
} from "../lib/api";
import { useLive, useTauriEvent } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import { copyProgressText, EdgeMoveDialog, edgeHost } from "./EdgeMoveDialog";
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
  // Move and Keep Links (O4): the sheet, and a move this PC started.
  const [moving, setMoving] = useState<{ continueTo: string | null } | null>(null);
  const [moveState] = useLive(api.edgeMoveState, [events.edgeMoveChanged, events.destinationsChanged], null as EdgeMoveState | null);
  const [setupOption] = useLive(
    () => (destinationId ? api.edgeSetupOption(destinationId) : Promise.resolve(null)),
    [events.destinationsChanged],
    null as EdgeSetupOption | null,
  );

  // This is the old destination of a finished move: its Stop Reading the
  // Old Bucket line stays after the saved move is cleared, to confirm it.
  const [movedFromHere, setMovedFromHere] = useState(false);
  const finishedHere = !!destinationId && moveState?.sourceId === destinationId && moveState.phase === "finished";
  useEffect(() => setMovedFromHere(false), [destinationId]);
  useEffect(() => {
    if (finishedHere) setMovedFromHere(true);
  }, [finishedHere, destinationId]);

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
            {destination && setupOption?.kind === "unavailable" ? (
              <Text size={200} className="secondary">
                {setupOption.reason}
              </Text>
            ) : (
              <>
                <div>
                  <Button disabled={!destination || setupOption?.kind === "blocked"} onClick={() => setAction("setup")}>
                    {t("Set Up Aktar Edge…")}
                  </Button>
                </div>
                {setupOption?.kind === "blocked" && (
                  <Text size={200} className="secondary">
                    {setupOption.reason}
                  </Text>
                )}
              </>
            )}
            {!destination && (
              <Text size={200} className="secondary">
                {t("Save this destination first, then set up Aktar Edge.")}
              </Text>
            )}
            {destination && moveState?.sourceId === destination.id && moveState.phase === "finished" && !destination.publicBaseURL.trim() && (
              <Text size={200}>{movedAwayText(destination, destinations, moveState.targetId, t)}</Text>
            )}
            {destination && (movedFromHere || (moveState?.sourceId === destination.id && moveState.phase === "finished")) && (
              <EdgeMoveLine destination={destination} destinations={destinations} state={moveState} onMove={(continueTo) => setMoving({ continueTo })} />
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
            {health?.hasKey && destination && (
              <EdgeMoveLine destination={destination} destinations={destinations} state={moveState} onMove={(continueTo) => setMoving({ continueTo })} />
            )}
            {health?.hasKey && <EdgeComments destinationId={destination!.id} on={edge.comments === true} turnstile={!!edge.turnstileSiteKey} />}
            {health?.hasKey && <EdgeNotifications destinationId={destination!.id} notify={edge.notify ?? null} sendTo={health.sendTo} />}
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
      {destination && moving && <EdgeMoveDialog open source={destination} continueTo={moving.continueTo} onClose={() => setMoving(null)} />}
    </>
  );
}

/** The source of a finished move: "{source} no longer has a public
 * address: {host} serves {target} now." The host is the target's now. */
function movedAwayText(source: DestinationConfig, destinations: DestinationConfig[], targetId: string, t: Translate) {
  const target = destinations.find((candidate) => candidate.id === targetId);
  return t("{0} no longer has a public address: {1} serves {2} now.", source.name, target ? edgeHost(target) : "", target?.name ?? "");
}

/** Move and Keep Links… in route mode (O4), or the move this PC started:
 * "Moving to <target>…" with its progress or Continue Move…, and once the
 * target took over, Stop Reading the Old Bucket. */
function EdgeMoveLine({
  destination,
  destinations,
  state,
  onMove,
}: {
  destination: DestinationConfig;
  destinations: DestinationConfig[];
  state: EdgeMoveState | null;
  onMove: (continueTo: string | null) => void;
}) {
  const { t, locale } = useI18n();
  const [progress, setProgress] = useState<EdgeCopyProgress | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [stopped, setStopped] = useState(false);
  useTauriEvent<EdgeCopyProgress>(events.edgeMoveProgress, (event) => setProgress(event.payload));
  // Names from the saved move and the destinations as they are now.
  const name = (id: string) => destinations.find((candidate) => candidate.id === id)?.name ?? "";
  const stopReading = () => {
    setBusy(true);
    setError(null);
    api
      .edgeMoveStopReading()
      .then(() => setStopped(true))
      .catch((failure) => setError(errorMessage(failure)))
      .finally(() => setBusy(false));
  };
  const errorLine = error && (
    <Text size={200} className="text-error break">
      {error}
    </Text>
  );

  if (state?.sourceId === destination.id && state.phase === "copying") {
    return (
      <>
        <Text size={200}>{t("Moving to {0}…", name(state.targetId))}</Text>
        {state.running ? (
          progress && (
            <Text size={200} className="secondary">
              {copyProgressText(progress, t, locale)}
            </Text>
          )
        ) : (
          <div>
            <Button onClick={() => onMove(state.targetId)}>{t("Continue Move…")}</Button>
          </div>
        )}
      </>
    );
  }
  if (stopped && !state) return <Text size={200}>{t("The old bucket isn’t read any more. Its files can be deleted.")}</Text>;
  // Either destination's section offers it once the move is done.
  if ((state?.targetId === destination.id || state?.sourceId === destination.id) && state.phase === "finished") {
    return (
      <>
        <Text size={200}>
          {t("Edge still reads files it can’t find on {0} from the old bucket. Once you stop that, the old bucket’s files can be deleted.", name(state.targetId))}
        </Text>
        <div>
          <Button disabled={busy} icon={busy ? <Spinner size="tiny" /> : undefined} onClick={stopReading}>
            {t("Stop Reading the Old Bucket")}
          </Button>
        </div>
        {errorLine}
      </>
    );
  }
  if (destination.edge?.mode !== "route" || state) return null;
  return (
    <div>
      <Button onClick={() => onMove(null)}>{t("Move and Keep Links…")}</Button>
    </div>
  );
}

/** "Comments and reactions on new share pages" (E4), saved right away:
 * share pages and galleries written from then on get them. */
function EdgeComments({ destinationId, on, turnstile }: { destinationId: string; on: boolean; turnstile: boolean }) {
  const { t } = useI18n();
  const [error, setError] = useState<string | null>(null);
  return (
    <>
      <Checkbox
        label={t("Comments and reactions on new share pages")}
        checked={on}
        onChange={(_, data) => {
          setError(null);
          api.setDestinationEdgeComments(destinationId, !!data.checked).catch((failure) => setError(errorMessage(failure)));
        }}
      />
      <Text size={200} className="secondary">
        {turnstile ? t("Comments are checked by Turnstile.") : t("Comments are checked by rate limits only.")}
      </Text>
      {error && (
        <Text size={200} className="text-error break">
          {error}
        </Text>
      )}
    </>
  );
}

/** The notification toggles and "Also send to" (E1). A toggle is saved
 * right away; the address with its Save button. Both go to the Worker's
 * config first, so nothing changes when Edge can't take it. */
function EdgeNotifications({ destinationId, notify, sendTo }: { destinationId: string; notify: EdgeNotify | null; sendTo: EdgeSendTo | null }) {
  const { t } = useI18n();
  const saved = { firstView: notify?.firstView !== false, limit: notify?.limit !== false, comments: notify?.comments !== false };
  const [toggles, setToggles] = useState(saved);
  const [url, setUrl] = useState(sendTo?.url ?? "");
  const [format, setFormat] = useState<EdgeSendFormat>(sendTo?.format ?? "json");
  const [savedSendTo, setSavedSendTo] = useState({ url: sendTo?.url ?? "", format: sendTo?.format ?? "json" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    setUrl(sendTo?.url ?? "");
    setFormat(sendTo?.format ?? "json");
    setSavedSendTo({ url: sendTo?.url ?? "", format: sendTo?.format ?? "json" });
  }, [sendTo?.url, sendTo?.format]);
  useEffect(() => setToggles(saved), [saved.firstView, saved.limit, saved.comments]);

  const save = (nextToggles: typeof toggles, nextUrl: string, nextFormat: EdgeSendFormat) => {
    setBusy(true);
    setError(null);
    return api
      .edgeSaveNotifications(destinationId, nextToggles, nextUrl.trim() || null, nextFormat)
      .then(() => {
        setToggles(nextToggles);
        setSavedSendTo({ url: nextUrl.trim(), format: nextFormat });
      })
      .catch((failure) => setError(errorMessage(failure)))
      .finally(() => setBusy(false));
  };
  const toggle = (key: keyof typeof toggles, on: boolean) => save({ ...toggles, [key]: on }, savedSendTo.url, savedSendTo.format);
  const sendToChanged = url.trim() !== savedSendTo.url || format !== savedSendTo.format;

  return (
    <>
      <Text weight="semibold">{t("Notifications")}</Text>
      <Checkbox label={t("First view")} checked={toggles.firstView} disabled={busy} onChange={(_, data) => toggle("firstView", !!data.checked)} />
      <Checkbox label={t("Download limit reached")} checked={toggles.limit} disabled={busy} onChange={(_, data) => toggle("limit", !!data.checked)} />
      <Checkbox label={t("New comment")} checked={toggles.comments} disabled={busy} onChange={(_, data) => toggle("comments", !!data.checked)} />
      <Field label={t("Also send to")} hint={t("Aktar Edge sends these notifications there too, also while Aktar is closed.")}>
        <div className="inline-row">
          <Input className="grow" value={url} placeholder={format === "ntfy" ? "https://ntfy.sh/your-topic" : "https://example.com/webhook"} spellCheck={false} disabled={busy} onChange={(_, data) => setUrl(data.value)} />
          <Select value={format} disabled={busy} aria-label={t("Format")} onChange={(_, data) => setFormat(data.value as EdgeSendFormat)}>
            <option value="ntfy">ntfy</option>
            <option value="json">{t("Webhook (JSON)")}</option>
          </Select>
          <Button disabled={busy || !sendToChanged} onClick={() => save(toggles, url, format)}>
            {t("Save")}
          </Button>
        </div>
      </Field>
      {error && (
        <Text size={200} className="text-error break">
          {error}
        </Text>
      )}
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
