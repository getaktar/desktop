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
import { ArrowDownloadRegular } from "@fluentui/react-icons";
import { useEffect, useRef, useState } from "react";

import { api, errorMessage, kindOfPreset, type ConnectionResult, type DestinationConfig } from "../lib/api";
import { providerName } from "../lib/format";
import { useDestinations } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";
import { sharex, type PrefilledUploader, type ShareXImported, type ShareXReview, type ShareXReviewUploader } from "../lib/sharex";
import { ConnectionTestResult } from "./ConnectionTestResult";
import { secretLocationText } from "./ShortLinksFormSection";
import { dialogSubmit } from "../lib/forms";

function withBold(text: string) {
  return text.split("**").map((part, index) => (index % 2 === 1 ? <strong key={index}>{part}</strong> : part));
}

/** "Found 4 · 2 ready · 1 needs a key · 1 can’t be imported". */
function reviewSummary(review: ShareXReview, t: Translate) {
  const fresh = review.destinations.filter((destination) => !destination.alreadyInAktar);
  const needKey = fresh.filter((destination) => destination.needsSecret).length;
  const ready = fresh.length - needKey + review.uploaders.length + review.shorteners.length;
  const skipped = review.skipped.length;
  const parts = [t("Found {0}", String(ready + needKey + skipped)), t("{0} ready", String(ready))];
  if (needKey === 1) parts.push(t("1 needs a key"));
  if (needKey > 1) parts.push(t("{0} need a key", String(needKey)));
  if (skipped > 0) parts.push(t("{0} can’t be imported", String(skipped)));
  return parts.join(" · ");
}

/** Where a shortener goes: "" is not imported. */
type ShortenerTarget = string;

/** What the dialog reads: ShareX's folder or a picked ShareX settings
 * file, a picked uploader file (.sxcu, .iscu, data.json, uPic_hosts.json), or PicGo's and
 * PicList's settings on this PC. */
export type ImportSource = "sharex" | "sharexFile" | "uploaderFile" | "picgo";

const readers: Record<ImportSource, () => Promise<ShareXReview | null>> = {
  sharex: sharex.scan,
  sharexFile: sharex.pickFile,
  uploaderFile: sharex.pickUploaderFile,
  picgo: sharex.scanPicGo,
};

/** What a custom uploader will do, before anything is saved (the Mac
 * repo's docs/custom-uploaders.md, "Security"): the host that gets the
 * files and the token, the request, where the token goes and what the
 * answer is read with. */
function UploaderConsent({ uploader, t }: { uploader: ShareXReviewUploader; t: Translate }) {
  return (
    <>
      <Text size={200}>
        {withBold(
          uploader.hasToken
            ? t("This uploader will send your files and your token to **{0}**.", uploader.host)
            : t("This uploader will send your files to **{0}**.", uploader.host),
        )}
      </Text>
      <div className="consent-grid">
        <Text className="secondary">{t("Method")}</Text>
        <Text className="mono">{uploader.method}</Text>
        <Text className="secondary">{t("Endpoint")}</Text>
        <Text className="mono selectable break">{uploader.endpoint}</Text>
        <Text className="secondary">{t("Body")}</Text>
        <Text>{uploader.body === "binary" ? t("File Only (Binary)") : t("Multipart Form")}</Text>
        {uploader.secretLocations.length > 0 && (
          <>
            <Text className="secondary">{t("Token sent in")}</Text>
            <Text>{uploader.secretLocations.map((location) => secretLocationText(location, t)).join(", ")}</Text>
          </>
        )}
        <Text className="secondary">{t("Answer read with")}</Text>
        <Text className="mono break">
          {uploader.answerFunctions.length === 0 ? t("The whole answer") : uploader.answerFunctions.map((name) => `{${name}}`).join(", ")}
        </Text>
      </div>
      {uploader.usesHTTP && (
        <Text size={200} className="text-warning">
          {t("Files and the token go over the network unencrypted.")}
        </Text>
      )}
      {!uploader.deletable && (
        <Text size={200} className="secondary">
          {t("It has no deletion link, so files sent with it can’t be deleted from Aktar.")}
        </Text>
      )}
    </>
  );
}

interface DestinationDraft {
  selected: boolean;
  secret: string;
  endpoint: string;
}

interface TestState {
  testing: boolean;
  result: ConnectionResult | null;
  error: string | null;
}

/** "Import from ShareX": reads ShareX's settings (found in its folder, or
 * a picked UploadersConfig.json or .sxb backup), shows what was found, and
 * imports what's ticked. Each new destination's connection is tested right
 * after, as after Import from Another Device. The same review takes other
 * apps' uploaders (`source`): each custom uploader shows what it will send
 * where before anything is saved. */
export function ShareXImportDialog({
  open,
  source,
  onClose,
  onPrefill,
}: {
  open: boolean;
  source: ImportSource;
  onClose: () => void;
  /** A picked file with one uploader and nothing else: after its consent
   * screen, the destination form opens filled in with it (nothing saved). */
  onPrefill?: (prefilled: PrefilledUploader) => void;
}) {
  const pick = source === "sharexFile" || source === "uploaderFile";
  const fromShareX = source === "sharex" || source === "sharexFile";
  const { t } = useI18n();
  const [destinations] = useDestinations();
  const [review, setReview] = useState<ShareXReview | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<string, DestinationDraft>>({});
  const [targets, setTargets] = useState<Record<string, ShortenerTarget>>({});
  const [history, setHistory] = useState(true);
  const [importing, setImporting] = useState(false);
  const [imported, setImported] = useState<ShareXImported | null>(null);
  const [tests, setTests] = useState<Record<string, TestState>>({});
  const [uploaders, setUploaders] = useState<Record<string, boolean>>({});
  const [continuing, setContinuing] = useState(false);
  const session = useRef(0);

  /** `picking`: from a file dialog, where nothing found is a cancel. */
  const start = (read: () => Promise<ShareXReview | null>, picking: boolean) => {
    const current = ++session.current;
    setLoading(true);
    setError(null);
    setReview(null);
    setImported(null);
    setTests({});
    read()
      .then((found) => {
        if (current !== session.current) return;
        if (!found) {
          if (pick) onClose();
          else if (!picking)
            setError(source === "picgo" ? t("PicGo’s or PicList’s settings weren’t found on this PC.") : t("ShareX’s settings weren’t found on this PC."));
          return;
        }
        setReview(found);
        const nextDrafts: Record<string, DestinationDraft> = {};
        for (const destination of found.destinations) {
          nextDrafts[destination.id] = { selected: !destination.alreadyInAktar, secret: "", endpoint: "" };
        }
        setDrafts(nextDrafts);
        const firstNew = found.destinations.find((destination) => !destination.alreadyInAktar)?.id;
        const fallback = firstNew ?? destinations.find((destination) => destination.isDefault)?.id ?? "";
        const nextTargets: Record<string, ShortenerTarget> = {};
        for (const shortener of found.shorteners) nextTargets[shortener.id] = shortener.usesHTTP ? "" : fallback;
        setTargets(nextTargets);
        setUploaders(Object.fromEntries(found.uploaders.map((uploader) => [uploader.id, true])));
        setHistory(found.historyCount > 0);
      })
      .catch((failure) => current === session.current && setError(errorMessage(failure)))
      .finally(() => current === session.current && setLoading(false));
  };

  useEffect(() => {
    if (!open) {
      session.current++;
      return;
    }
    start(readers[source], pick);
  }, [open, source]);

  const draft = (id: string) => drafts[id] ?? { selected: false, secret: "", endpoint: "" };
  const setDraft = (id: string, change: Partial<DestinationDraft>) => setDrafts((current) => ({ ...current, [id]: { ...draft(id), ...change } }));

  const selected = review?.destinations.filter((destination) => !destination.alreadyInAktar && draft(destination.id).selected) ?? [];
  const missing = selected.some(
    (destination) => (destination.needsSecret && !draft(destination.id).secret.trim()) || (destination.needsEndpoint && !draft(destination.id).endpoint.trim()),
  );
  const shortenerCount = Object.values(targets).filter(Boolean).length;
  const chosenUploaders = review?.uploaders.filter((uploader) => uploaders[uploader.id]) ?? [];
  const somethingToImport = selected.length > 0 || shortenerCount > 0 || chosenUploaders.length > 0 || (history && (review?.historyCount ?? 0) > 0);

  /** Where a shortener can go: the destinations ticked for import, then
   * the ones already in Aktar. */
  const targetOptions = [
    ...selected.map((destination) => ({ value: destination.id, label: destination.name })),
    ...chosenUploaders.map((uploader) => ({ value: uploader.id, label: uploader.name })),
    ...destinations.map((destination) => ({ value: destination.id, label: destination.name })),
  ];

  const test = async (destination: DestinationConfig) => {
    setTests((current) => ({ ...current, [destination.id]: { testing: true, result: null, error: null } }));
    try {
      const result = await api.testConnection(destination, null);
      setTests((current) => ({ ...current, [destination.id]: { testing: false, result, error: null } }));
    } catch (failure) {
      setTests((current) => ({ ...current, [destination.id]: { testing: false, result: null, error: errorMessage(failure) } }));
    }
  };

  const submit = async () => {
    if (!review || importing || missing || !somethingToImport) return;
    setImporting(true);
    setError(null);
    try {
      const result = await sharex.importReviewed({
        destinations: selected.map((destination) => ({
          id: destination.id,
          secretAccessKey: draft(destination.id).secret.trim() || null,
          endpoint: draft(destination.id).endpoint.trim() || null,
        })),
        shorteners: Object.entries(targets)
          .filter(([, destination]) => destination)
          .map(([id, destination]) => ({ id, destination })),
        uploaders: chosenUploaders.map((uploader) => uploader.id),
        history: history && review.historyCount > 0,
      });
      setImported(result);
      result.destinations.forEach(test);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setImporting(false);
    }
  };

  /** A picked uploader file holding one custom uploader and nothing else
   * gets a consent screen, then the form, as on the Mac. */
  const single =
    source === "uploaderFile" &&
    onPrefill &&
    review &&
    review.uploaders.length === 1 &&
    review.destinations.length === 0 &&
    review.shorteners.length === 0 &&
    review.skipped.length === 0 &&
    review.historyCount === 0
      ? review.uploaders[0]
      : null;
  const continueToForm = async () => {
    if (!single || !onPrefill || continuing) return;
    setContinuing(true);
    setError(null);
    try {
      onPrefill(await sharex.prefillUploader(single.id));
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setContinuing(false);
    }
  };

  const nothingFound =
    review && review.destinations.length === 0 && review.shorteners.length === 0 && review.uploaders.length === 0 && review.historyCount === 0;
  const title = source === "uploaderFile" ? t("Import Uploaders") : source === "picgo" ? t("Import from PicGo or PicList") : t("Import from ShareX");

  return (
    <Dialog open={open && !(pick && !review && !error && !loading)} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="import-surface">
        <form
          onSubmit={dialogSubmit(() => {
            if (imported) onClose();
            else if (single) void continueToForm();
            else submit();
          })}
        >
          <DialogBody>
            <DialogTitle className="watch-form-title">
              <span className="import-tile">
                <ArrowDownloadRegular fontSize={20} />
              </span>
              <span>
                <Text weight="semibold" size={400} block>
                  {single ? t("Import Uploader") : title}
                </Text>
                <Text size={200} weight="regular" className="secondary">
                  {t("From ShareX, PicGo or uPic")}
                </Text>
              </span>
            </DialogTitle>
            <DialogContent className="dialog-stack">
              {loading && <Spinner size="small" label={fromShareX ? t("Reading ShareX’s settings…") : t("Reading…")} />}
              {error && (
                <Text size={200} className="text-error">
                  {error}
                </Text>
              )}
              {single && !imported && (
                <>
                  <Text className="secondary">{single.name}</Text>
                  <UploaderConsent uploader={single} t={t} />
                  {single.notes.map((note) => (
                    <Text key={note} size={200} className="text-warning">
                      {note}
                    </Text>
                  ))}
                  {single.hasToken && (
                    <Text size={200} className="secondary">
                      {t("The token is kept in Credential Manager with this destination’s keys, not in its settings.")}
                    </Text>
                  )}
                </>
              )}
              {review && !single && !imported && (
                <>
                  <Text size={200} className="secondary break">
                    {t("Read from {0}", review.source)}
                  </Text>
                  {!nothingFound && <Text weight="semibold">{reviewSummary(review, t)}</Text>}
                  {nothingFound &&
                    (fromShareX ? (
                      <Text>{t("ShareX has no S3, Backblaze B2, SFTP or ownCloud uploaders set up.")}</Text>
                    ) : (
                      <Text>{t("Nothing found here can be imported.")}</Text>
                    ))}

                  {review.destinations.map((destination) => {
                    const current = draft(destination.id);
                    return (
                      <div key={destination.id} className="form-group">
                        <Checkbox
                          label={<Text weight="semibold">{destination.name}</Text>}
                          checked={!destination.alreadyInAktar && current.selected}
                          disabled={destination.alreadyInAktar}
                          onChange={(_, data) => setDraft(destination.id, { selected: data.checked === true })}
                        />
                        <div className="consent-grid">
                          <Text className="secondary">{t("Provider")}</Text>
                          <Text>{providerName(destination.preset, t)}</Text>
                          {kindOfPreset(destination.preset) === "local" ? (
                            <>
                              <Text className="secondary">{t("Folder")}</Text>
                              <Text className="mono selectable break">{destination.endpoint}</Text>
                            </>
                          ) : kindOfPreset(destination.preset) === "github" ? (
                            <>
                              <Text className="secondary">{t("Repository")}</Text>
                              <Text className="mono selectable break">{destination.bucket}</Text>
                            </>
                          ) : ["sftp", "scp", "ftp"].includes(kindOfPreset(destination.preset)) || destination.kind === "sftp" ? (
                            <>
                              <Text className="secondary">{t("Server")}</Text>
                              <Text className="mono selectable break">{destination.endpoint}</Text>
                              <Text className="secondary">{t("Folder")}</Text>
                              <Text className="mono">{destination.bucket || "~"}</Text>
                            </>
                          ) : destination.kind === "ownCloud" || ["webdav", "http", "immich"].includes(kindOfPreset(destination.preset)) ? (
                            <>
                              <Text className="secondary">{t("Server URL")}</Text>
                              <Text className="mono selectable break">{destination.endpoint}</Text>
                            </>
                          ) : (
                            <>
                              <Text className="secondary">{t("Bucket")}</Text>
                              <Text className="mono">{destination.bucket}</Text>
                              {destination.endpoint && (
                                <>
                                  <Text className="secondary">{t("Endpoint")}</Text>
                                  <Text className="mono selectable break">{destination.endpoint}</Text>
                                </>
                              )}
                            </>
                          )}
                          <Text className="secondary">{t("Public Base URL")}</Text>
                          <Text className="mono selectable break">{destination.publicBaseURL || "-"}</Text>
                          <Text className="secondary">{t("Object Path")}</Text>
                          <Text className="mono break">{destination.template}</Text>
                        </div>
                        {destination.alreadyInAktar && (
                          <Text size={200} className="secondary">
                            {t("Already in Aktar")}
                          </Text>
                        )}
                        {destination.notes.map((note) => (
                          <Text key={note} size={200} className="text-warning">
                            {note}
                          </Text>
                        ))}
                        {!destination.alreadyInAktar && current.selected && destination.needsSecret && (
                          <Field
                            label={
                              destination.kind === "backblazeB2"
                                ? t("Application Key")
                                : destination.kind === "amazonS3"
                                  ? t("Secret Access Key")
                                  : destination.kind === "imgur"
                                    ? t("Client ID")
                                    : destination.kind === "github"
                                      ? t("Token")
                                      : t("Password")
                            }
                            required
                          >
                            <Input
                              type="password"
                              value={current.secret}
                              autoComplete="off"
                              onChange={(_, data) => setDraft(destination.id, { secret: data.value })}
                            />
                          </Field>
                        )}
                        {!destination.alreadyInAktar && current.selected && destination.needsEndpoint && (
                          <Field label={t("Endpoint")} required>
                            <Input
                              value={current.endpoint}
                              placeholder="https://s3.us-west-004.backblazeb2.com"
                              spellCheck={false}
                              onChange={(_, data) => setDraft(destination.id, { endpoint: data.value })}
                            />
                          </Field>
                        )}
                      </div>
                    );
                  })}

                  {review.uploaders.length > 0 && (
                    <Text weight="semibold" className="form-heading">
                      {t("Custom Uploaders")}
                    </Text>
                  )}
                  {review.uploaders.map((uploader) => (
                    <div key={uploader.id} className="form-group">
                      <Checkbox
                        label={<Text weight="semibold">{uploader.name}</Text>}
                        checked={uploaders[uploader.id] ?? false}
                        onChange={(_, data) => setUploaders((current) => ({ ...current, [uploader.id]: data.checked === true }))}
                      />
                      <UploaderConsent uploader={uploader} t={t} />
                      {uploader.notes.map((note) => (
                        <Text key={note} size={200} className="text-warning">
                          {note}
                        </Text>
                      ))}
                    </div>
                  ))}

                  {review.shorteners.length > 0 && (
                    <Text weight="semibold" className="form-heading">
                      {t("Short Links")}
                    </Text>
                  )}
                  {review.shorteners.map((shortener) => (
                    <div key={shortener.id} className="form-group">
                      <Text weight="semibold">{shortener.name}</Text>
                      <Text size={200}>
                        {withBold(
                          shortener.hasToken
                            ? t("This configuration will send your API token to **{0}**.", shortener.host)
                            : t("This configuration will send your links to **{0}**.", shortener.host),
                        )}
                      </Text>
                      <Text size={200} className="mono selectable break">
                        {shortener.method} {shortener.endpoint}
                      </Text>
                      {shortener.usesHTTP && (
                        <Text size={200} className="text-warning">
                          {t("Links and your API key are sent unencrypted over http://. Use this only on a network you trust, such as your own computer.")}
                        </Text>
                      )}
                      <Field label={t("Destination")}>
                        <Select value={targets[shortener.id] ?? ""} onChange={(_, data) => setTargets((current) => ({ ...current, [shortener.id]: data.value }))}>
                          <option value="">{t("Don’t import")}</option>
                          {targetOptions.map((option) => (
                            <option key={option.value} value={option.value}>
                              {option.label}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    </div>
                  ))}

                  {review.historyCount > 0 && (
                    <Checkbox
                      label={t("Import {0} uploads from ShareX’s history", review.historyCount)}
                      checked={history}
                      onChange={(_, data) => setHistory(data.checked === true)}
                    />
                  )}
                  {review.historySkipped > 0 && (
                    <Text size={200} className="secondary">
                      {t("{0} history entries on other hosts (Imgur, FTP and others) aren’t imported.", review.historySkipped)}
                    </Text>
                  )}

                  {review.skipped.length > 0 && (
                    <>
                      <Text weight="semibold" className="form-heading">
                        {t("Not Imported")}
                      </Text>
                      {review.skipped.map((item, index) => (
                        <Text key={`${item.name}-${index}`} size={200} className="secondary">
                          {item.name}: {item.reason}
                        </Text>
                      ))}
                    </>
                  )}
                  <Text size={200} className="secondary">
                    {t("Secret keys go to Credential Manager. Nothing runs after uploads that you didn’t set up in Aktar.")}
                  </Text>
                </>
              )}

              {imported && (
                <>
                  {imported.destinations.map((destination) => (
                    <div key={destination.id} className="form-group">
                      <Text weight="semibold">{destination.name}</Text>
                      {tests[destination.id]?.testing ? (
                        <Spinner size="tiny" label={t("Testing…")} />
                      ) : (
                        <ConnectionTestResult result={tests[destination.id]?.result ?? null} error={tests[destination.id]?.error ?? null} kind={kindOfPreset(destination.preset)} />
                      )}
                    </div>
                  ))}
                  {imported.shorteners > 0 && <Text>{t("Link shorteners set up: {0}", imported.shorteners)}</Text>}
                  {imported.historyImported > 0 && <Text>{t("Uploads added to history: {0}", imported.historyImported)}</Text>}
                  {imported.historyDuplicates > 0 && (
                    <Text size={200} className="secondary">
                      {t("{0} uploads were in history already.", imported.historyDuplicates)}
                    </Text>
                  )}
                  {imported.failures.map((failure, index) => (
                    <Text key={`${failure.name}-${index}`} size={200} className="text-error">
                      {failure.name}: {failure.message}
                    </Text>
                  ))}
                  {imported.destinations.length === 0 && imported.shorteners === 0 && imported.historyImported === 0 && imported.failures.length === 0 && (
                    <Text>{t("Nothing new to import.")}</Text>
                  )}
                </>
              )}
            </DialogContent>
            <DialogActions>
              {imported ? (
                <Button appearance="primary" type="submit">
                  {t("Done")}
                </Button>
              ) : single ? (
                <>
                  <Button appearance="secondary" onClick={onClose}>
                    {t("Cancel")}
                  </Button>
                  <Button appearance="primary" type="submit" disabled={continuing}>
                    {t("Continue")}
                  </Button>
                </>
              ) : (
                <>
                  {!pick && (
                    <Button
                      appearance="subtle"
                      onClick={() => start(source === "picgo" ? sharex.pickUploaderFile : sharex.pickFile, true)}
                      disabled={loading || importing}
                    >
                      {t("Choose File…")}
                    </Button>
                  )}
                  <Button appearance="secondary" onClick={onClose}>
                    {t("Cancel")}
                  </Button>
                  <Button appearance="primary" type="submit" disabled={!review || importing || missing || !somethingToImport}>
                    {importing ? t("Importing…") : selected.length + chosenUploaders.length > 1 ? t("Import {0} Destinations", selected.length + chosenUploaders.length) : t("Import")}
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
