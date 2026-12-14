import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  ProgressBar,
  Radio,
  RadioGroup,
  Spinner,
  Text,
} from "@fluentui/react-components";
import { ArrowSwapRegular } from "@fluentui/react-icons";
import { useEffect, useRef, useState } from "react";

import { api, errorMessage, events, type DestinationConfig, type EdgeCopyProgress, type EdgeMoveOutcome, type EdgeMoveTarget } from "../lib/api";
import { useTauriEvent } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import { SetupStepper } from "./CloudflareSetupDialog";
import { dialogSubmit } from "../lib/forms";

type Step = "pick" | "confirm" | "copying" | "result";

/** The host links are on: the Edge address in route mode. */
export function edgeHost(destination: DestinationConfig) {
  const url = destination.edge?.url ?? destination.publicBaseURL;
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** "Listing files… 1,200 so far", "Copied 1,204 of 3,310 files", with how
 * many failed when some did. */
export function copyProgressText(progress: EdgeCopyProgress, t: Translate, locale: string) {
  const number = (value: number) => value.toLocaleString(locale);
  if (progress.listing) return t("Listing files… {0} so far", number(progress.total));
  if (progress.failed > 0) return t("Copied {0} of {1} files, {2} failed.", number(progress.copied), number(progress.total), number(progress.failed));
  return t("Copied {0} of {1} files", number(progress.copied), number(progress.total));
}

/** Move and Keep Links (the Mac repo's docs/aktar-edge.md, O4), laid out
 * like the Edge setup sheet: pick the target, confirm, the copy's
 * progress with Cancel, and the result with Stop Reading the Old Bucket.
 * `continueTo` starts copying to a move that was already begun (Continue
 * Move…). The copy runs in Rust and keeps going if the sheet is closed. */
export function EdgeMoveDialog({
  open,
  source,
  continueTo,
  onClose,
}: {
  open: boolean;
  source: DestinationConfig;
  continueTo: string | null;
  onClose: () => void;
}) {
  const { t, locale } = useI18n();
  const [step, setStep] = useState<Step>("pick");
  const [targets, setTargets] = useState<EdgeMoveTarget[]>([]);
  const [targetId, setTargetId] = useState<string | null>(null);
  const [progress, setProgress] = useState<EdgeCopyProgress | null>(null);
  const [outcome, setOutcome] = useState<EdgeMoveOutcome | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [cancelling, setCancelling] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [stopped, setStopped] = useState(false);
  const session = useRef(0);
  // As it was when the sheet opened: the finished move takes the host
  // from the source.
  const [host] = useState(() => edgeHost(source));
  const target = targets.find((candidate) => candidate.id === targetId) ?? null;

  useEffect(() => {
    session.current++;
    if (!open) return;
    const current = session.current;
    setTargets([]);
    setTargetId(continueTo);
    setProgress(null);
    setOutcome(null);
    setError(null);
    setCancelling(false);
    setStopping(false);
    setStopped(false);
    setStep(continueTo ? "copying" : "pick");
    api
      .edgeMoveTargets(source.id)
      .then((list) => {
        if (current !== session.current) return;
        setTargets(list);
        if (!continueTo) setTargetId(list.find((candidate) => !candidate.problem)?.id ?? null);
      })
      .catch((failure) => current === session.current && setError(errorMessage(failure)));
    if (continueTo) start(continueTo, current);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, continueTo, source.id]);

  useTauriEvent<EdgeCopyProgress>(events.edgeMoveProgress, (event) => {
    if (open && step === "copying") setProgress(event.payload);
  });

  const start = async (id: string, current = session.current) => {
    setStep("copying");
    setProgress(null);
    setOutcome(null);
    setError(null);
    setCancelling(false);
    try {
      const done = await api.edgeMoveStart(source.id, id);
      if (current !== session.current) return;
      setOutcome(done);
      setProgress(done);
      setStep("result");
    } catch (failure) {
      if (current === session.current) setError(errorMessage(failure));
    }
  };

  const cancel = () => {
    setCancelling(true);
    api.edgeMoveCancel().catch(() => {});
  };

  const stopReading = async () => {
    setStopping(true);
    setError(null);
    try {
      await api.edgeMoveStopReading();
      setStopped(true);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setStopping(false);
    }
  };

  const copying = step === "copying" && error === null;
  const stepIndex = { pick: 0, confirm: 0, copying: 1, result: 2 }[step];
  const targetName = target?.name ?? "";

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="cloudflare-surface">
        <form
          onSubmit={dialogSubmit(() => {
            if (step === "pick" && target && !target.problem) setStep("confirm");
            else if (step === "confirm" && targetId) start(targetId);
            else if (step === "result" && outcome?.finished) onClose();
          })}
        >
          <DialogBody>
            <DialogTitle>
              <span className="setup-title">
                <span className="r2-tile">
                  <ArrowSwapRegular className="r2-glyph" fontSize={18} />
                </span>
                <span>
                  <Text weight="semibold" block>
                    Aktar Edge
                  </Text>
                  <Text size={200} className="secondary" weight="regular">
                    {t("Move and Keep Links")}
                  </Text>
                </span>
              </span>
              <SetupStepper titles={[t("Destination"), t("Move"), t("Done")]} current={stepIndex} />
            </DialogTitle>

            {step === "pick" && (
              <DialogContent className="dialog-stack">
                <Field label={t("Move files to")}>
                  <RadioGroup value={targetId ?? ""} onChange={(_, data) => setTargetId(data.value)}>
                    {targets.map((candidate) => (
                      <div key={candidate.id}>
                        <Radio value={candidate.id} label={candidate.name} disabled={!!candidate.problem} />
                        {candidate.problem && (
                          <Text size={200} className="secondary" block>
                            {candidate.problem}
                          </Text>
                        )}
                      </div>
                    ))}
                  </RadioGroup>
                </Field>
                {targets.length === 0 && error === null && (
                  <Text size={200} className="secondary">
                    {t("Pick an S3-compatible destination.")}
                  </Text>
                )}
              </DialogContent>
            )}

            {step === "confirm" && (
              <DialogContent className="dialog-stack">
                <Text>
                  {t("Files are copied to {0}. Links on {1} keep working during and after the move; new uploads go to {0} with the same links.", targetName, host)}
                </Text>
              </DialogContent>
            )}

            {step === "copying" && (
              <DialogContent className="dialog-stack">
                {target && <Text weight="semibold">{t("Moving to {0}…", target.name)}</Text>}
                <ProgressBar thickness="medium" value={progress && !progress.listing && progress.total > 0 ? (progress.copied + progress.failed) / progress.total : undefined} />
                <Text size={200} className="secondary">
                  {progress ? copyProgressText(progress, t, locale) : t("Listing files… {0} so far", (0).toLocaleString(locale))}
                </Text>
              </DialogContent>
            )}

            {step === "result" && outcome && (
              <DialogContent className="dialog-stack">
                {outcome.finished ? (
                  <>
                    <Text weight="semibold">{t("Moved to {0}. Links on {1} keep working.", targetName, host)}</Text>
                    <Text size={200} className="secondary">
                      {copyProgressText(outcome, t, locale)}
                    </Text>
                    {!source.publicBaseURL.trim() && <Text size={200}>{t("{0} no longer has a public address: {1} serves {2} now.", source.name, host, targetName)}</Text>}
                    {stopped ? (
                      <Text size={200}>{t("The old bucket isn’t read any more. Its files can be deleted.")}</Text>
                    ) : (
                      <>
                        <Text size={200}>
                          {t("Edge still reads files it can’t find on {0} from the old bucket. Once you stop that, the old bucket’s files can be deleted.", targetName)}
                        </Text>
                        <div>
                          <Button onClick={stopReading} disabled={stopping} icon={stopping ? <Spinner size="tiny" /> : undefined}>
                            {t("Stop Reading the Old Bucket")}
                          </Button>
                        </div>
                      </>
                    )}
                  </>
                ) : (
                  <>
                    <Text weight="semibold">{outcome.cancelled ? t("The move was stopped. Continue it from the Aktar Edge section.") : copyProgressText(outcome, t, locale)}</Text>
                    {outcome.cancelled && (
                      <Text size={200} className="secondary">
                        {copyProgressText(outcome, t, locale)}
                      </Text>
                    )}
                    {outcome.failures.slice(0, 5).map((failure) => (
                      <Text key={failure.key} size={200} className="text-error break">
                        {`${failure.key}: ${failure.message}`}
                      </Text>
                    ))}
                  </>
                )}
              </DialogContent>
            )}

            {error && (
              <DialogContent>
                <Text size={200} className="text-error break">
                  {error}
                </Text>
              </DialogContent>
            )}

            <DialogActions>
              {step === "pick" && (
                <>
                  <Button appearance="secondary" onClick={onClose}>
                    {t("Cancel")}
                  </Button>
                  <Button appearance="primary" type="submit" disabled={!target || !!target.problem}>
                    {t("Continue")}
                  </Button>
                </>
              )}
              {step === "confirm" && (
                <>
                  <Button appearance="secondary" onClick={() => setStep("pick")}>
                    {t("Back")}
                  </Button>
                  <Button appearance="secondary" onClick={onClose}>
                    {t("Cancel")}
                  </Button>
                  <Button appearance="primary" type="submit">
                    {t("Move and Keep Links")}
                  </Button>
                </>
              )}
              {step === "copying" &&
                (copying ? (
                  <Button appearance="secondary" onClick={cancel} disabled={cancelling} icon={cancelling ? <Spinner size="tiny" /> : undefined}>
                    {t("Cancel")}
                  </Button>
                ) : (
                  <>
                    <Button appearance="secondary" onClick={onClose}>
                      {t("Close")}
                    </Button>
                    {targetId && (
                      <Button appearance="primary" onClick={() => start(targetId)}>
                        {t("Try Again")}
                      </Button>
                    )}
                  </>
                ))}
              {step === "result" &&
                (outcome?.finished ? (
                  <Button appearance="primary" type="submit">
                    {t("Done")}
                  </Button>
                ) : (
                  <>
                    <Button appearance="secondary" onClick={onClose}>
                      {t("Close")}
                    </Button>
                    {targetId && (
                      <Button appearance="primary" onClick={() => start(targetId)}>
                        {outcome?.cancelled ? t("Continue Move…") : t("Try Again")}
                      </Button>
                    )}
                  </>
                ))}
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}
