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
  MessageBar,
  MessageBarBody,
  Select,
  Spinner,
  SpinButton,
  Text,
} from "@fluentui/react-components";
import { CheckmarkRegular, CopyRegular } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { api, edgeMaxDownloads, errorMessage, type EdgeLimitedUploads, type UploadRecord } from "../lib/api";
import { useDestinations, useFlag } from "../lib/hooks";
import { useI18n, type Translate } from "../lib/i18n";

/** "One-time link" for 1, else how many downloads the link allows. */
export function downloadsHint(downloads: number, t: Translate) {
  return downloads === 1 ? t("One-time link: it stops working after the first download.") : t("The link stops working after {0} downloads.", downloads);
}

/** Downloads: 1 to 100, 1 shown as "One-time link". */
function DownloadsField({ value, onChange }: { value: number; onChange: (value: number) => void }) {
  const { t } = useI18n();
  return (
    <Field label={t("Downloads")} hint={downloadsHint(value, t)}>
      <SpinButton
        value={value}
        min={1}
        max={edgeMaxDownloads}
        displayValue={value === 1 ? t("One-time link") : String(value)}
        onChange={(_, data) => {
          const typed = data.value ?? Number.parseInt(data.displayValue ?? "", 10);
          if (Number.isFinite(typed)) onChange(Math.min(edgeMaxDownloads, Math.max(1, Math.round(typed as number))));
        }}
      />
    </Field>
  );
}

/** A made link with Copy, as in Share Text Once. */
function MadeLink({ url }: { url: string }) {
  const { t } = useI18n();
  const [copied, flashCopied] = useFlag();
  return (
    <div className="inline-row">
      <Input className="grow" readOnly value={url} />
      <Button
        icon={copied ? <CheckmarkRegular /> : <CopyRegular />}
        onClick={() => {
          api.copyText(url);
          flashCopied();
        }}
      >
        {copied ? t("Copied") : t("Copy")}
      </Button>
    </div>
  );
}

/** Upload with a Download Limit… (docs/aktar-edge.md, E2): how many
 * downloads and which destination with Edge first, then the files
 * (`choose`, the file picker; null when cancelled); each file goes
 * straight to a limited key and the links are copied. */
export function LimitedUploadDialog({ open, choose, onClose }: { open: boolean; choose: () => Promise<string[] | null>; onClose: () => void }) {
  const { t } = useI18n();
  const [allDestinations] = useDestinations();
  const destinations = allDestinations.filter((destination) => destination.edge);
  const [downloads, setDownloads] = useState(1);
  const [destinationId, setDestinationId] = useState("");
  const [paths, setPaths] = useState<string[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [made, setMade] = useState<EdgeLimitedUploads | null>(null);

  useEffect(() => {
    if (!open) return;
    setDownloads(1);
    setPaths(null);
    setBusy(false);
    setError(null);
    setMade(null);
    setDestinationId((destinations.find((destination) => destination.isDefault) ?? destinations[0])?.id ?? "");
  }, [open]);

  const upload = async () => {
    setError(null);
    const picked = await choose().catch(() => null);
    if (!picked || picked.length === 0) return;
    setPaths(picked);
    setBusy(true);
    try {
      const result = await api.edgeUploadLimited(destinationId, picked, downloads);
      if (result.uploads.length > 0) api.copyText(result.uploads.map((upload) => upload.url).join("\n"));
      if (result.uploads.length === 0 && result.failed.length > 0) setError(result.failed[0].message);
      else setMade(result);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  const count = paths?.length ?? 0;
  const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;
  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface className="request-surface">
        <DialogBody>
          <DialogTitle>
            {t("Upload with a Download Limit")}
            {paths && (
              <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle break">
                {count === 1 ? fileName(paths[0]) : t("{0} files", count)}
              </Text>
            )}
          </DialogTitle>
          <DialogContent className="request-content">
            {made ? (
              <div className="request-link">
                <Text size={200} className="secondary">
                  {made.uploads.length === 1 ? t("Link copied.") : t("{0} links copied.", made.uploads.length)}
                </Text>
                {made.uploads.map((upload) => (
                  <MadeLink key={upload.recordId} url={upload.url} />
                ))}
                {made.failed.length > 0 && (
                  <MessageBar intent="error" layout="multiline">
                    <MessageBarBody>
                      {made.failed.map((failure) => (
                        <div key={failure.filename} className="break">
                          {t("{0}: {1}", failure.filename, failure.message)}
                        </div>
                      ))}
                    </MessageBarBody>
                  </MessageBar>
                )}
              </div>
            ) : destinations.length === 0 ? (
              <Text>{t("This destination has no Aktar Edge.")}</Text>
            ) : (
              <>
                <div className="request-row">
                  <DownloadsField value={downloads} onChange={setDownloads} />
                  <Field label={t("Destination")}>
                    <Select value={destinationId} onChange={(_, data) => setDestinationId(data.value)}>
                      {destinations.map((candidate) => (
                        <option key={candidate.id} value={candidate.id}>
                          {candidate.name}
                        </option>
                      ))}
                    </Select>
                  </Field>
                </div>
                <Text size={200} className="secondary">
                  {t("The file is deleted after the last allowed download. Link previews in chat apps don’t use a download.")}
                </Text>
                {error && (
                  <MessageBar intent="error" layout="multiline">
                    <MessageBarBody>{error}</MessageBarBody>
                  </MessageBar>
                )}
              </>
            )}
          </DialogContent>
          <DialogActions>
            {made || destinations.length === 0 ? (
              <Button appearance="primary" onClick={onClose}>
                {t("Done")}
              </Button>
            ) : (
              <>
                <Button appearance="secondary" disabled={busy} onClick={onClose}>
                  {t("Cancel")}
                </Button>
                <Button appearance="primary" disabled={busy || !destinationId} icon={busy ? <Spinner size="tiny" /> : undefined} onClick={upload}>
                  {busy ? t("Uploading…") : t("Upload Files…")}
                </Button>
              </>
            )}
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** Limited Link… in the Library: a limited copy of the upload, made on
 * the server, its link copied. The upload's own link keeps working. */
export function LimitedLinkDialog({ record, onClose, onMade }: { record: UploadRecord | null; onClose: () => void; onMade?: () => void }) {
  const { t } = useI18n();
  const [downloads, setDownloads] = useState(1);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [url, setUrl] = useState<string | null>(null);

  useEffect(() => {
    if (!record) return;
    setDownloads(1);
    setBusy(false);
    setError(null);
    setUrl(null);
  }, [record?.id]);

  const create = async () => {
    if (!record) return;
    setBusy(true);
    setError(null);
    try {
      const made = await api.edgeLimitedLink(record.id, downloads);
      api.copyText(made);
      setUrl(made);
      onMade?.();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={record !== null} onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface className="request-surface">
        <DialogBody>
          <DialogTitle>
            {t("Limited Link")}
            <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle break">
              {record?.localFilename}
            </Text>
          </DialogTitle>
          <DialogContent className="request-content">
            {url ? (
              <div className="request-link">
                <Text size={200} className="secondary">
                  {t("Link copied.")}
                </Text>
                <MadeLink url={url} />
              </div>
            ) : (
              <>
                <DownloadsField value={downloads} onChange={setDownloads} />
                <Text size={200} className="secondary">
                  {t("The file’s own link keeps working. For a file only the recipient should get, use Upload with a Download Limit.")}
                </Text>
                {error && (
                  <MessageBar intent="error" layout="multiline">
                    <MessageBarBody>{error}</MessageBarBody>
                  </MessageBar>
                )}
              </>
            )}
          </DialogContent>
          <DialogActions>
            {url ? (
              <Button appearance="primary" onClick={onClose}>
                {t("Done")}
              </Button>
            ) : (
              <>
                <Button appearance="secondary" disabled={busy} onClick={onClose}>
                  {t("Cancel")}
                </Button>
                <Button appearance="primary" disabled={busy} icon={busy ? <Spinner size="tiny" /> : undefined} onClick={create}>
                  {t("Create Link")}
                </Button>
              </>
            )}
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

/** A date as the date input's value, in local time. */
function dateValue(date: Date) {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** Copy Temporary Link › Until a Date… with Aktar Edge (docs/aktar-edge.md,
 * E3): a date from tomorrow to the end of 2100; the long link ends at
 * 23:59:59 local time that day. */
export function UntilDateDialog({ record, onClose, onMade }: { record: UploadRecord | null; onClose: () => void; onMade?: () => void }) {
  const { t } = useI18n();
  const [date, setDate] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [url, setUrl] = useState<string | null>(null);
  const tomorrow = new Date();
  tomorrow.setDate(tomorrow.getDate() + 1);
  const min = dateValue(tomorrow);
  const max = "2100-12-31";

  useEffect(() => {
    if (!record) return;
    const inAMonth = new Date();
    inAMonth.setMonth(inAMonth.getMonth() + 1);
    setDate(dateValue(inAMonth));
    setBusy(false);
    setError(null);
    setUrl(null);
  }, [record?.id]);

  const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
  const valid = parts !== null && date >= min && date <= max;

  const create = async () => {
    if (!record || !parts) return;
    setBusy(true);
    setError(null);
    try {
      const end = new Date(Number(parts[1]), Number(parts[2]) - 1, Number(parts[3]), 23, 59, 59);
      const made = await api.edgeLongLink(record.id, Math.floor(end.getTime() / 1000));
      api.copyText(made);
      setUrl(made);
      onMade?.();
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={record !== null} onOpenChange={(_, data) => !data.open && !busy && onClose()}>
      <DialogSurface className="request-surface">
        <DialogBody>
          <DialogTitle>
            {t("Until a Date")}
            <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle break">
              {record?.localFilename}
            </Text>
          </DialogTitle>
          <DialogContent className="request-content">
            {url ? (
              <div className="request-link">
                <Text size={200} className="secondary">
                  {t("Link copied.")}
                </Text>
                <MadeLink url={url} />
              </div>
            ) : (
              <>
                <Field label={t("Date")} hint={t("The link stops working at the end of that day.")} validationMessage={date && !valid ? t("Pick a date from tomorrow to the end of 2100.") : undefined}>
                  <Input type="date" value={date} min={min} max={max} onChange={(_, data) => setDate(data.value)} />
                </Field>
                {error && (
                  <MessageBar intent="error" layout="multiline">
                    <MessageBarBody>{error}</MessageBarBody>
                  </MessageBar>
                )}
              </>
            )}
          </DialogContent>
          <DialogActions>
            {url ? (
              <Button appearance="primary" onClick={onClose}>
                {t("Done")}
              </Button>
            ) : (
              <>
                <Button appearance="secondary" disabled={busy} onClick={onClose}>
                  {t("Cancel")}
                </Button>
                <Button appearance="primary" disabled={busy || !valid} icon={busy ? <Spinner size="tiny" /> : undefined} onClick={create}>
                  {t("Copy Link")}
                </Button>
              </>
            )}
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}
