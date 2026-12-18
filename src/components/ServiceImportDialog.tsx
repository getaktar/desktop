import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  Input,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  ProgressBar,
  Radio,
  RadioGroup,
  Select,
  Spinner,
  Text,
} from "@fluentui/react-components";
import { ArrowDownloadRegular, ArrowImportRegular, FolderOpenRegular, GlobeRegular } from "@fluentui/react-icons";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useEffect, useRef, useState } from "react";

import {
  api,
  errorMessage,
  events,
  kindOfPreset,
  type DestinationConfig,
  type ImportService,
  type RedirectMapFormat,
  type ServiceImportOutcome,
  type ServiceImportPhase,
  type ServiceImportProgress,
} from "../lib/api";
import { useTauriEvent } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import { SetupStepper } from "./CloudflareSetupDialog";
import { EdgeSetupDialog } from "./EdgeSetupDialog";
import { dialogSubmit } from "../lib/forms";
import { alreadyImportedText, importSummary } from "../lib/importSummary";

type Step = "setup" | "import" | "result";

const SERVICES: { id: ImportService; name: string; placeholder: string }[] = [
  { id: "zipline", name: "Zipline", placeholder: "https://zipline.example.com" },
  { id: "chibisafe", name: "chibisafe", placeholder: "https://chibisafe.example.com" },
  { id: "xbackbone", name: "XBackBone", placeholder: "https://xbackbone.example.com" },
];

const MAP_FORMATS: RedirectMapFormat[] = ["csv", "redirects", "nginx"];

function mapFormatName(format: RedirectMapFormat, t: Translate) {
  switch (format) {
    case "csv":
      return t("CSV (old URL, new URL)");
    case "redirects":
      return t("Cloudflare or Netlify _redirects");
    case "nginx":
      return t("nginx map");
  }
}

/** The address as Rust reads it, enough to say whether it can be one:
 * https:// added when there's no scheme. */
function looksLikeAddress(address: string) {
  const value = address.trim();
  if (!value) return false;
  try {
    const url = new URL(/^[a-z][a-z0-9+.-]*:\/\//i.test(value) ? value : `https://${value}`);
    return (url.protocol === "https:" || url.protocol === "http:") && url.hostname !== "";
  } catch {
    return false;
  }
}

/** Whether an import can go to a destination: not one that encrypts
 * uploads, nor an S3-compatible one without a public base URL, like the
 * old destination of a finished move (as `service_import::can_import_to`
 * in Rust). */
export function canImportTo(destination: DestinationConfig) {
  return !destination.encryption && !(kindOfPreset(destination.preset) === "s3" && !destination.publicBaseURL.trim());
}

/** "Imported 12 of 40 files", with how many failed when some did. */
export function importProgressText(progress: ServiceImportProgress, t: Translate, locale: string) {
  const number = (value: number) => value.toLocaleString(locale);
  const line = progress.total === 1 ? t("Imported {0} of 1 file", number(progress.imported)) : t("Imported {0} of {1} files", number(progress.imported), number(progress.total));
  return progress.failed > 0 ? `${line}, ${t("{0} failed", number(progress.failed))}` : line;
}

/** Import from Another Service (the Mac repo's docs/aktar-edge.md, N4),
 * laid out like Move and Keep Links: the service, its address and API
 * token (used for this import only, never stored) or XBackBone's export
 * folder, and the destination the files go to; the import with its
 * progress and Cancel; then the summary with Export Redirect Map… and,
 * with Edge in route mode on the target, Add <old host> to Edge…. The
 * import runs in Rust. */
export function ServiceImportDialog({ open, destinations: all, onClose }: { open: boolean; destinations: DestinationConfig[]; onClose: () => void }) {
  const { t, locale } = useI18n();
  // Destinations that encrypt uploads are left out: their files can't be
  // opened from a redirect (docs/aktar-edge.md, N4 "Targets").
  const destinations = all.filter(canImportTo);
  const [step, setStep] = useState<Step>("setup");
  const [service, setService] = useState<ImportService>("zipline");
  const [address, setAddress] = useState("");
  const [token, setToken] = useState("");
  const [folder, setFolder] = useState<string | null>(null);
  const [targetId, setTargetId] = useState<string | null>(null);
  const [resuming, setResuming] = useState(false);
  const [running, setRunning] = useState(false);
  const [cancelling, setCancelling] = useState(false);
  const [phase, setPhase] = useState<ServiceImportPhase | null>(null);
  const [outcome, setOutcome] = useState<ServiceImportOutcome | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [exportError, setExportError] = useState<string | null>(null);
  const [addingHost, setAddingHost] = useState<string | null>(null);
  const session = useRef(0);

  const target = destinations.find((destination) => destination.id === targetId) ?? null;
  const usesToken = service !== "xbackbone";
  const addressValid = looksLikeAddress(address);
  const ready = addressValid && !!target && (usesToken ? token.trim() !== "" : !!folder);

  useEffect(() => {
    session.current++;
    if (!open) return;
    setStep("setup");
    setService("zipline");
    setAddress("");
    setToken("");
    setFolder(null);
    setTargetId(destinations.find((destination) => destination.isDefault)?.id ?? destinations[0]?.id ?? null);
    setRunning(false);
    setCancelling(false);
    setPhase(null);
    setOutcome(null);
    setError(null);
    setExportError(null);
    setAddingHost(null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // Says so when an earlier import of this address into this destination stopped.
  useEffect(() => {
    if (!open || step !== "setup" || !addressValid || !targetId) {
      setResuming(false);
      return;
    }
    let live = true;
    api
      .serviceImportUnfinished(service, address, targetId)
      .then((unfinished) => live && setResuming(unfinished))
      .catch(() => live && setResuming(false));
    return () => {
      live = false;
    };
  }, [open, step, service, address, addressValid, targetId]);

  useTauriEvent<ServiceImportPhase>(events.serviceImportProgress, (event) => {
    if (open && running) setPhase(event.payload);
  });

  const pickFolder = async () => {
    const picked = await openDialog({ directory: true, multiple: false }).catch(() => null);
    if (typeof picked === "string") setFolder(picked);
  };

  const run = async () => {
    if (!ready || running || !targetId) return;
    const current = session.current;
    setStep("import");
    setRunning(true);
    setCancelling(false);
    setPhase(null);
    setOutcome(null);
    setError(null);
    try {
      const done = await api.serviceImportStart({ service, address, token: usesToken ? token.trim() : null, folder: usesToken ? null : folder, targetId });
      if (current !== session.current) return;
      setOutcome(done);
      if (!done.cancelled && done.failed === 0 && done.edge.kind !== "failed") {
        // The token isn't needed any more, and isn't kept behind the result.
        setToken("");
        setStep("result");
      }
    } catch (failure) {
      if (current === session.current) setError(errorMessage(failure));
    } finally {
      if (current === session.current) setRunning(false);
    }
  };

  const cancel = () => {
    setCancelling(true);
    api.serviceImportCancel().catch(() => {});
  };

  const exportMap = async (format: RedirectMapFormat) => {
    setExportError(null);
    try {
      await api.serviceImportExportMap(format);
    } catch (failure) {
      setExportError(errorMessage(failure));
    }
  };

  const close = () => {
    if (running) return;
    onClose();
  };

  const stepIndex = { setup: 0, import: 1, result: 2 }[step];
  const progress: ServiceImportProgress | null = phase?.kind === "importing" ? phase : outcome;
  const fraction = progress && progress.total > 0 ? (progress.imported + progress.failed) / progress.total : undefined;
  const number = (value: number) => value.toLocaleString(locale);
  const failedEarly = !running && !outcome && !!error;
  const edgeSent = outcome?.edge.kind === "sent";
  const routeEdge = outcome && outcome.edge.kind !== "none" ? outcome.edge.route : false;

  const progressLine = () => {
    if (running && phase?.kind === "listing") return t("Listing files… {0} so far", number(phase.soFar));
    if (running && phase?.kind === "edge") return t("Sending the old links to Aktar Edge…");
    if (progress) return importProgressText(progress, t, locale);
    return t("Listing files… {0} so far", number(0));
  };

  return (
    <>
      <Dialog open={open} onOpenChange={(_, data) => !data.open && close()}>
        <DialogSurface className="cloudflare-surface">
          <form
            onSubmit={dialogSubmit(() => {
              if (step === "setup") run();
              else if (step === "result") onClose();
            })}
          >
            <DialogBody>
              <DialogTitle>
                <span className="setup-title">
                  <span className="r2-tile">
                    <ArrowImportRegular className="r2-glyph" fontSize={18} />
                  </span>
                  <span>
                    <Text weight="semibold" block>
                      {t("Import from Another Service")}
                    </Text>
                    <Text size={200} className="secondary" weight="regular">
                      {SERVICES.find((candidate) => candidate.id === service)?.name}
                    </Text>
                  </span>
                </span>
                <SetupStepper titles={[t("Service"), t("Import"), t("Done")]} current={stepIndex} />
              </DialogTitle>

              {step === "setup" && (
                <DialogContent className="dialog-stack">
                  <Text>
                    {t(
                      "Aktar downloads every file from the service and uploads it to the destination you pick, with its name and date. Old links can be sent to Aktar Edge or saved as a redirect map.",
                    )}
                  </Text>
                  <Field label={t("Service")}>
                    <RadioGroup layout="horizontal" value={service} onChange={(_, data) => setService(data.value as ImportService)}>
                      {SERVICES.map((candidate) => (
                        <Radio key={candidate.id} value={candidate.id} label={candidate.name} />
                      ))}
                    </RadioGroup>
                  </Field>
                  <Field
                    label={t("Address")}
                    validationMessage={address.trim() && !addressValid ? t("Enter the service’s address, like https://files.example.com.") : undefined}
                    hint={service === "xbackbone" ? t("The address its old links are on.") : undefined}
                  >
                    <Input
                      value={address}
                      placeholder={SERVICES.find((candidate) => candidate.id === service)?.placeholder}
                      autoComplete="off"
                      spellCheck={false}
                      onChange={(_, data) => setAddress(data.value)}
                    />
                  </Field>
                  {usesToken ? (
                    <Field label={t("API Token")} hint={t("The token is used for this import only and isn’t stored.")}>
                      <Input
                        type="password"
                        value={token}
                        placeholder={t("Paste the token here")}
                        autoComplete="off"
                        spellCheck={false}
                        onChange={(_, data) => setToken(data.value)}
                      />
                    </Field>
                  ) : (
                    <Field label={t("Folder")} hint={t("Pick XBackBone’s folder: the one with storage and resources/database/xbackbone.db in it.")}>
                      <div className="inline-row">
                        <Button icon={<FolderOpenRegular />} onClick={pickFolder}>
                          {t("Choose Folder…")}
                        </Button>
                        {folder && (
                          <Text size={200} className="secondary break">
                            {folder}
                          </Text>
                        )}
                      </div>
                    </Field>
                  )}
                  {usesToken && addressValid && /^http:\/\//i.test(address.trim()) && (
                    <Text size={200} className="text-warning">
                      {t("Files and the token go over the network unencrypted.")}
                    </Text>
                  )}
                  <Field label={t("Destination")}>
                    {destinations.length === 0 ? (
                      <Text size={200} className="secondary">
                        {t("Add the destination the files should go to first.")}
                      </Text>
                    ) : (
                      <Select value={targetId ?? ""} onChange={(_, data) => setTargetId(data.value)}>
                        {destinations.map((destination) => (
                          <option key={destination.id} value={destination.id}>
                            {destination.edge ? `${destination.name} · Aktar Edge` : destination.name}
                          </option>
                        ))}
                      </Select>
                    )}
                  </Field>
                  {resuming && (
                    <Text size={200} className="secondary">
                      {t("An earlier import from this address stopped before it was done. Files already imported are skipped.")}
                    </Text>
                  )}
                </DialogContent>
              )}

              {step === "import" && (
                <DialogContent className="dialog-stack">
                  {/* An import that failed before any file (a refused token,
                      say) doesn't claim one is running: the dialog's own
                      title stays, with the error alone. */}
                  {target && !failedEarly && (
                    <Text weight="semibold">
                      {running ? t("Importing to {0}…", target.name) : outcome?.cancelled ? t("Import to {0} stopped", target.name) : outcome ? t("Import to {0} finished", target.name) : t("Importing to {0}…", target.name)}
                    </Text>
                  )}
                  {/* After an error before any file (a refused token, say) the
                      listing's progress goes away and the error stays alone. */}
                  {(running || progress) && (
                    <>
                      <ProgressBar thickness="medium" value={running && phase?.kind !== "importing" ? undefined : (fraction ?? (running ? undefined : 1))} />
                      <Text size={200} className="secondary">
                        {progressLine()}
                      </Text>
                    </>
                  )}
                  {!failedEarly && (
                    <Text size={200} className="secondary">
                      {outcome?.cancelled && !running
                        ? t("The import was stopped. Import again with the same address: files already imported are skipped.")
                        : t("Keep Aktar open while the files are imported. If it stops, import again with the same address: files already imported are skipped.")}
                    </Text>
                  )}
                  {outcome?.failures.slice(0, 5).map((failure) => (
                    <Text key={failure.sourceId} size={200} className="text-error break">
                      {`${failure.fileName}: ${failure.message}`}
                    </Text>
                  ))}
                  {outcome?.edge.kind === "failed" && (
                    <Text size={200} className="text-error break">
                      {outcome.edge.message}
                    </Text>
                  )}
                  {error && (
                    <Text size={200} className="text-error break">
                      {error}
                    </Text>
                  )}
                </DialogContent>
              )}

              {step === "result" && outcome && (
                <DialogContent className="dialog-stack">
                  <Text weight="semibold">
                    {/* The progress counts only this run's files; the ones
                        already imported are named on their own. */}
                    {[importSummary(t, outcome.imported, outcome.failed, service === "zipline" ? outcome.shortLinks : null, number), alreadyImportedText(t, outcome.alreadyImported, number)]
                      .filter(Boolean)
                      .join(" ")}
                  </Text>
                  {outcome.skippedShortLinks > 0 && (
                    <Text size={200} className="secondary">
                      {outcome.skippedShortLinks === 1
                        ? t("1 short link isn’t an https address and was skipped.")
                        : t("{0} short links aren’t https addresses and were skipped.", number(outcome.skippedShortLinks))}
                    </Text>
                  )}
                  {/* The old hosts and the note to point them at Cloudflare only
                      when the old links went to the target's Aktar Edge; without
                      Edge the redirect map below is the way. */}
                  {edgeSent && target?.edge && outcome.hosts.map((host) => (
                    <div key={host} className="cloudflare-section">
                      <Text>
                        {t("Old links")}: <span className="mono">{host}</span>
                      </Text>
                      <Text size={200} className="secondary">
                        {t("Point {0} at Cloudflare and add it to Edge to keep the old links working.", host)}
                      </Text>
                      {routeEdge && target.edge?.mode === "route" && (
                        <div>
                          <Button icon={<GlobeRegular />} onClick={() => setAddingHost(host)}>
                            {t("Add {0} to Edge…", host)}
                          </Button>
                        </div>
                      )}
                    </div>
                  ))}
                  {outcome.redirects > 0 && (
                    <div>
                      <Menu>
                        <MenuTrigger disableButtonEnhancement>
                          <Button icon={<ArrowDownloadRegular />}>{t("Export Redirect Map…")}</Button>
                        </MenuTrigger>
                        <MenuPopover>
                          <MenuList>
                            {MAP_FORMATS.map((format) => (
                              <MenuItem key={format} onClick={() => exportMap(format)}>
                                {mapFormatName(format, t)}
                              </MenuItem>
                            ))}
                          </MenuList>
                        </MenuPopover>
                      </Menu>
                    </div>
                  )}
                  {exportError && (
                    <Text size={200} className="text-error break">
                      {exportError}
                    </Text>
                  )}
                </DialogContent>
              )}

              <DialogActions>
                {step === "setup" && (
                  <>
                    <Button appearance="secondary" onClick={onClose}>
                      {t("Cancel")}
                    </Button>
                    <Button appearance="primary" type="submit" disabled={!ready}>
                      {t("Import")}
                    </Button>
                  </>
                )}
                {step === "import" &&
                  (running ? (
                    <Button appearance="secondary" onClick={cancel} disabled={cancelling} icon={cancelling ? <Spinner size="tiny" /> : undefined}>
                      {t("Cancel")}
                    </Button>
                  ) : (
                    <>
                      <Button appearance="secondary" onClick={() => setStep("setup")}>
                        {t("Back")}
                      </Button>
                      <Button appearance="secondary" onClick={run} disabled={!ready}>
                        {t("Try Again")}
                      </Button>
                      {outcome && !outcome.cancelled && (
                        <Button appearance="primary" onClick={() => setStep("result")}>
                          {t("Continue")}
                        </Button>
                      )}
                    </>
                  ))}
                {step === "result" && (
                  <Button appearance="primary" type="submit">
                    {t("Done")}
                  </Button>
                )}
              </DialogActions>
            </DialogBody>
          </form>
        </DialogSurface>
      </Dialog>
      {target && <EdgeSetupDialog open={addingHost !== null} action="addHost" destination={target} host={addingHost ?? ""} onClose={() => setAddingHost(null)} />}
    </>
  );
}
