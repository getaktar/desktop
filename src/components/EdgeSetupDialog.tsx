import {
  Button,
  Checkbox,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  Input,
  Select,
  Spinner,
  Text,
} from "@fluentui/react-components";
import { CheckmarkCircleFilled, CircleRegular, DismissCircleFilled, FlashRegular, OpenRegular, SubtractCircleRegular } from "@fluentui/react-icons";
import { useEffect, useRef, useState } from "react";

import {
  api,
  errorMessage,
  events,
  type DestinationConfig,
  type EdgePlan,
  type EdgeProgress,
  type EdgeSetupResult,
  type EdgeStage,
  type EdgeStageState,
} from "../lib/api";
import { useTauriEvent } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import { SetupStepper } from "./CloudflareSetupDialog";
import { dialogSubmit } from "../lib/forms";

/** What the dialog does: Set Up Aktar Edge…, Update Edge…, Remove Edge…,
 * or Add <old host> to Edge… after Import from Another Service (N4). */
export type EdgeAction = "setup" | "update" | "remove" | "addHost";

type Step = "confirm" | "token" | "options" | "working" | "done";

/** The stages each action lists, in order. */
const STAGES: Record<EdgeAction, EdgeStage[]> = {
  setup: ["database", "worker", "reach", "turnstile", "check", "save"],
  update: ["worker", "check"],
  remove: ["reach", "worker", "turnstile", "database"],
  addHost: ["reach"],
};

/** The Aktar Edge setup, update and remove sheet, laid out like Set Up
 * Cloudflare R2: a token from a template link, the mode it will use and
 * why, the steps as they run, and the result. The token stays in this
 * dialog only while it's open; Rust does the work and keeps the edge key.
 * `host` is the old host for Add <old host> to Edge…. */
export function EdgeSetupDialog({
  open,
  action,
  destination,
  host = "",
  onClose,
}: {
  open: boolean;
  action: EdgeAction;
  destination: DestinationConfig;
  host?: string;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [step, setStep] = useState<Step>("token");
  const [token, setToken] = useState("");
  const [tokenError, setTokenError] = useState<string | null>(null);
  const [isChecking, setIsChecking] = useState(false);
  const [plan, setPlan] = useState<EdgePlan | null>(null);
  const [accountId, setAccountId] = useState<string | null>(null);
  const [deleteData, setDeleteData] = useState(false);
  const [progress, setProgress] = useState<Partial<Record<EdgeStage, EdgeStageState>>>({});
  const [error, setError] = useState<string | null>(null);
  const [result, setResult] = useState<EdgeSetupResult | null>(null);
  const [forgotten, setForgotten] = useState(false);
  /** Bumped when the dialog opens or closes, so work still running from
   * before doesn't show up in the next one. */
  const session = useRef(0);
  const doneButton = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    session.current++;
    if (!open) return;
    setStep(action === "remove" ? "confirm" : "token");
    setToken("");
    setTokenError(null);
    setIsChecking(false);
    setPlan(null);
    setAccountId(null);
    setDeleteData(false);
    setProgress({});
    setError(null);
    setResult(null);
    setForgotten(false);
  }, [open, action]);

  useEffect(() => {
    if (step === "done") window.setTimeout(() => doneButton.current?.focus(), 0);
  }, [step]);

  useTauriEvent<EdgeProgress>(events.edgeProgress, (event) => {
    if (open && step === "working") setProgress((progress) => ({ ...progress, [event.payload.stage]: event.payload.state }));
  });

  const trimmedToken = token.trim();

  /** Setup: the token checked and the plan made. Update and remove go
   * straight to work. */
  const continueFromToken = async () => {
    if (!trimmedToken || isChecking) return;
    if (action !== "setup") {
      run();
      return;
    }
    const current = session.current;
    setIsChecking(true);
    setTokenError(null);
    try {
      const made = await api.edgePlan(destination.id, trimmedToken, accountId);
      if (current !== session.current) return;
      setPlan(made);
      setAccountId(made.accountId);
      setStep("options");
    } catch (failure) {
      if (current === session.current) setTokenError(errorMessage(failure));
    } finally {
      if (current === session.current) setIsChecking(false);
    }
  };

  const pickAccount = async (id: string) => {
    const current = session.current;
    setAccountId(id);
    setIsChecking(true);
    try {
      const made = await api.edgePlan(destination.id, trimmedToken, id);
      if (current === session.current) setPlan(made);
    } catch (failure) {
      if (current === session.current) setError(errorMessage(failure));
    } finally {
      if (current === session.current) setIsChecking(false);
    }
  };

  const run = async () => {
    const current = session.current;
    setStep("working");
    setProgress({});
    setError(null);
    try {
      if (action === "setup") {
        const done = await api.edgeInstall(destination.id, trimmedToken, accountId);
        if (current === session.current) setResult(done);
      } else if (action === "update") {
        const done = await api.edgeUpdate(destination.id, trimmedToken);
        if (current === session.current) setResult(done);
      } else if (action === "addHost") {
        await api.edgeAddHost(destination.id, trimmedToken, host);
      } else {
        await api.edgeRemove(destination.id, trimmedToken, deleteData);
      }
      if (current === session.current) setStep("done");
    } catch (failure) {
      if (current === session.current) setError(errorMessage(failure));
    }
  };

  const forget = async () => {
    try {
      await api.edgeForget(destination.id);
      setForgotten(true);
      setStep("done");
    } catch (failure) {
      setError(errorMessage(failure));
    }
  };

  const failedStage = (Object.entries(progress) as [EdgeStage, EdgeStageState][]).find(([, state]) => state === "failed")?.[0];
  const workersDev = (plan?.mode ?? destination.edge?.mode) === "workersDev";
  const stepTitles =
    action === "update"
      ? [t("API token"), t("Update"), t("Done")]
      : action === "addHost"
        ? [t("API token"), t("Set Up"), t("Done")]
        : [t("API token"), t("Options"), t("Set Up"), t("Done")];
  const stepIndex =
    action === "update" || action === "addHost"
      ? { confirm: 0, token: 0, options: 0, working: 1, done: 2 }[step]
      : { confirm: 0, token: 0, options: 1, working: 2, done: 3 }[step];
  const busy = isChecking || (step === "working" && error === null);
  const title =
    action === "setup" ? t("Set Up Aktar Edge") : action === "update" ? t("Update Edge") : action === "addHost" ? t("Add {0} to Edge", host) : t("Remove Edge");

  const submit = () => {
    if (step === "confirm") setStep("token");
    else if (step === "token") continueFromToken();
    else if (step === "options" && plan && !isChecking) run();
    else if (step === "done") onClose();
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="cloudflare-surface">
        <form
          onSubmit={dialogSubmit(() => {
            submit();
          })}
        >
          <DialogBody>
            <DialogTitle>
              <span className="setup-title">
                <span className="r2-tile">
                  <FlashRegular className="r2-glyph" fontSize={18} />
                </span>
                <span>
                  <Text weight="semibold" block>
                    Aktar Edge
                  </Text>
                  <Text size={200} className="secondary" weight="regular">
                    {title}
                  </Text>
                </span>
              </span>
              {action !== "remove" && <SetupStepper titles={stepTitles} current={stepIndex} />}
            </DialogTitle>

            {step === "confirm" && (
              <DialogContent className="dialog-stack">
                <Text weight="semibold">{t("Remove Aktar Edge?")}</Text>
                <Text>
                  {t(
                    "Normal links keep working. Links with a download limit and private links longer than 7 days stop working. Counts and comments stay in your Cloudflare account unless you delete them.",
                  )}
                </Text>
                <Checkbox checked={deleteData} label={t("Also delete counts and comments")} onChange={(_, data) => setDeleteData(data.checked === true)} />
                <div className="cloudflare-section">
                  <div>
                    <Button appearance="secondary" onClick={forget}>
                      {t("Forget Edge")}
                    </Button>
                  </div>
                  <Text size={200} className="secondary">
                    {t("Removes Aktar Edge from this PC only, without a token. The Worker keeps running in your Cloudflare account.")}
                  </Text>
                </div>
                {error && (
                  <Text size={200} className="text-error break">
                    {error}
                  </Text>
                )}
              </DialogContent>
            )}

            {step === "token" && (
              <DialogContent className="dialog-stack">
                <Text>
                  {action === "addHost"
                    ? t("Aktar adds a route for {0} to this destination’s Worker, so the old links reach their new places.", host)
                    : t("Aktar Edge runs in your own Cloudflare account. Aktar needs an API token to set it up, update or remove it, only while it does.")}
                </Text>
                <div className="cloudflare-section">
                  <Text weight="semibold">{t("1. Create a token")}</Text>
                  <div>
                    <Button icon={<OpenRegular />} onClick={() => api.edgeOpenTokenPage().catch(() => {})}>
                      {t("Open Cloudflare")}
                    </Button>
                  </div>
                  <Text size={200} className="secondary">
                    {t(
                      "The permissions are already filled in (Workers Scripts, Workers Routes, D1, R2 Storage, Zone and Turnstile). Scroll down, select Continue to summary, then Create Token, and copy the token.",
                    )}
                  </Text>
                </div>
                <div className="cloudflare-section">
                  <Text weight="semibold">{t("2. Paste it")}</Text>
                  <Field
                    label={t("API Token")}
                    validationMessage={tokenError ?? undefined}
                    hint={t("The token isn’t stored. It’s used for these steps and then forgotten.")}
                  >
                    <Input
                      type="password"
                      value={token}
                      placeholder={t("Paste the token here")}
                      autoComplete="off"
                      spellCheck={false}
                      onChange={(_, data) => {
                        setToken(data.value);
                        setTokenError(null);
                      }}
                    />
                  </Field>
                </div>
              </DialogContent>
            )}

            {step === "options" && plan && (
              <DialogContent className="dialog-stack">
                {plan.accounts.length > 1 && (
                  <Field label={t("Account")}>
                    <Select value={accountId ?? plan.accountId} onChange={(_, data) => pickAccount(data.value)}>
                      {plan.accounts.map((account) => (
                        <option key={account.id} value={account.id}>
                          {account.name}
                        </option>
                      ))}
                    </Select>
                  </Field>
                )}
                <EdgeModeExplanation plan={plan} />
                {plan.sealedKeys && (
                  <Text size={200} className="secondary">
                    {t("Your access keys for this bucket are kept in the Worker, encrypted with the edge key.")}
                  </Text>
                )}
                <Text size={200} className="secondary">
                  {t("Worker")}: <span className="mono">{plan.worker}</span>
                </Text>
                {error && (
                  <Text size={200} className="text-error break">
                    {error}
                  </Text>
                )}
              </DialogContent>
            )}

            {step === "working" && (
              <DialogContent className="dialog-stack">
                {STAGES[action].map((stage) => (
                  <div key={stage} className="cloudflare-stage">
                    <StageIcon state={progress[stage]} />
                    <Text>{action === "addHost" ? t("Add a route on {0}", host) : stageTitle(stage, action, workersDev, t)}</Text>
                  </div>
                ))}
                {error && (
                  <Text size={200} className="text-error break">
                    {error}
                  </Text>
                )}
                {error && failedStage === "reach" && workersDev && action === "setup" && (
                  <div>
                    <Button icon={<OpenRegular />} onClick={() => api.edgeOpenWorkersDashboard().catch(() => {})}>
                      {t("Open Workers & Pages")}
                    </Button>
                  </div>
                )}
              </DialogContent>
            )}

            {step === "done" && (
              <DialogContent className="dialog-stack">
                {forgotten ? (
                  <>
                    <Text weight="semibold">{t("Aktar Edge was removed from this PC.")}</Text>
                    <Text>{t("The Worker keeps running in your Cloudflare account.")}</Text>
                  </>
                ) : action === "remove" ? (
                  <Text weight="semibold">{t("Aktar Edge was removed.")}</Text>
                ) : action === "addHost" ? (
                  <>
                    <Text weight="semibold">{t("Old links on {0} go through Aktar Edge now.", host)}</Text>
                    <Text size={200} className="secondary">
                      {t("{0} has to point at Cloudflare (proxied) for its requests to reach the Worker.", host)}
                    </Text>
                  </>
                ) : (
                  result && <EdgeResult result={result} updated={action === "update"} />
                )}
              </DialogContent>
            )}

            <DialogActions>
              {step === "done" ? (
                <Button ref={doneButton} appearance="primary" type="submit">
                  {t("Done")}
                </Button>
              ) : (
                <>
                  {(step === "options" || (step === "token" && action === "remove") || (step === "working" && error !== null)) && (
                    <Button
                      appearance="secondary"
                      onClick={() => {
                        setError(null);
                        setStep(step === "options" ? "token" : step === "token" ? "confirm" : action === "setup" ? "options" : "token");
                      }}
                    >
                      {t("Back")}
                    </Button>
                  )}
                  <Button appearance="secondary" onClick={onClose}>
                    {t("Cancel")}
                  </Button>
                  <Button
                    appearance="primary"
                    type="submit"
                    disabled={step === "token" ? !trimmedToken || isChecking : step === "options" ? !plan || isChecking : step === "working"}
                    icon={busy ? <Spinner size="tiny" /> : undefined}
                  >
                    {step === "confirm" || (step === "token" && action === "setup")
                      ? t("Continue")
                      : action === "setup" || action === "addHost"
                        ? t("Set Up")
                        : action === "update"
                          ? t("Update")
                          : t("Remove")}
                  </Button>
                </>
              )}
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}

/** Options: the mode the setup will use, and why. */
export function EdgeModeExplanation({ plan }: { plan: EdgePlan }) {
  const { t } = useI18n();
  if (plan.mode === "route") {
    return (
      <div className="cloudflare-section">
        <Text weight="semibold">{t("Route on {0}", plan.host ?? "")}</Text>
        <Text size={200} className="secondary">
          {t("Every request to {0} goes through the Worker, so views of every link are counted. Removing Edge brings back plain R2.", plan.host ?? "")}
        </Text>
      </div>
    );
  }
  const why = (() => {
    switch (plan.reason) {
      case "r2Dev":
        return t("The public links are on r2.dev, so Edge gets its own workers.dev address.");
      case "notOnCloudflare":
        return t("{0} isn’t a domain in this Cloudflare account, so Edge gets its own workers.dev address.", plan.host ?? "");
      case "hasPath":
        return t("The public base URL has a folder after the domain, so Edge gets its own workers.dev address.");
      default:
        return t("This destination has no public base URL, so Edge gets its own workers.dev address.");
    }
  })();
  return (
    <div className="cloudflare-section">
      <Text weight="semibold">{t("workers.dev Address")}</Text>
      <Text size={200} className="secondary">
        {why}
      </Text>
      <Text size={200} className="secondary">
        {t(
          "Normal links keep going straight to the bucket. Views are counted for share pages and links made with Edge. For counts on every link, use a domain of your own on Cloudflare for the public links.",
        )}
      </Text>
    </div>
  );
}

/** The last step: the address, the version and what works in this mode. */
function EdgeResult({ result, updated }: { result: EdgeSetupResult; updated: boolean }) {
  const { t } = useI18n();
  return (
    <>
      <Text weight="semibold">{updated ? t("Aktar Edge is up to date.") : t("Aktar Edge is set up.")}</Text>
      <Text size={200} className="secondary break">
        {result.version ? `${result.url} · ${t("Version {0}", result.version)}` : result.url}
      </Text>
      <Text size={200}>{result.mode === "route" ? t("Views of every link are counted.") : t("Views are counted for share pages and links made with Edge.")}</Text>
      {!result.turnstile && !updated && (
        <Text size={200} className="secondary">
          {t("Comments will be checked by rate limits only.")}
        </Text>
      )}
    </>
  );
}

export function StageIcon({ state }: { state: EdgeStageState | undefined }) {
  switch (state) {
    case "running":
      return <Spinner size="extra-tiny" />;
    case "done":
      return <CheckmarkCircleFilled className="text-success" fontSize={16} />;
    case "failed":
      return <DismissCircleFilled className="text-error" fontSize={16} />;
    case "skipped":
      return <SubtractCircleRegular className="tertiary" fontSize={16} />;
    default:
      return <CircleRegular className="tertiary" fontSize={16} />;
  }
}

export function stageTitle(stage: EdgeStage, action: EdgeAction, workersDev: boolean, t: Translate): string {
  const removing = action === "remove";
  switch (stage) {
    case "database":
      return removing ? t("Delete counts and comments") : t("Create the database");
    case "worker":
      return removing ? t("Delete the Worker") : t("Upload the Worker");
    case "reach":
      if (removing) return workersDev ? t("Turn off the workers.dev address") : t("Remove the route");
      return workersDev ? t("Turn on the workers.dev address") : t("Add the route");
    case "turnstile":
      return removing ? t("Delete the Turnstile widget") : t("Set up Turnstile");
    case "check":
      return t("Check that Edge answers");
    case "save":
      return t("Save the settings");
  }
}
