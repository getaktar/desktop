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
  Text,
  Textarea,
} from "@fluentui/react-components";
import { CheckmarkRegular, CopyRegular, LockClosedRegular } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { api, canShareOnce, errorMessage, shareOnceDurations, type RequestError, type ShareOnceMade } from "../lib/api";
import { formatDateTime } from "../lib/format";
import { useDestinations, useFlag } from "../lib/hooks";
import { useI18n } from "../lib/i18n";
import { requestDurationLabel } from "./RequestFilesDialog";

/** The page decrypts the message in memory and shows it whole. */
const maxTextBytes = 256 * 1024;

function shareError(error: unknown): RequestError {
  if (error && typeof error === "object" && "kind" in error) return error as RequestError;
  return { kind: "failed", message: errorMessage(error) };
}

/** Share Text Once… (docs/share-pages.md, part 7, "Share Once"): the text
 * goes up encrypted, on a page that shows it once and then deletes it.
 * Starts with the clipboard's text. */
export function ShareOnceDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const { t, locale } = useI18n();
  // Only S3 destinations, which can presign the page's DELETEs.
  const [allDestinations] = useDestinations();
  const destinations = allDestinations.filter(canShareOnce);
  const [text, setText] = useState("");
  const [seconds, setSeconds] = useState(86_400);
  const [destinationId, setDestinationId] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<RequestError | null>(null);
  const [made, setMade] = useState<ShareOnceMade | null>(null);
  const [copied, flashCopied] = useFlag();

  useEffect(() => {
    if (!open) return;
    setText("");
    setSeconds(86_400);
    setError(null);
    setMade(null);
    setBusy(false);
    setDestinationId((destinations.find((destination) => destination.isDefault) ?? destinations[0])?.id ?? "");
    let current = true;
    api
      .clipboardText()
      .then((clipboard) => current && clipboard && setText((typed) => typed || clipboard))
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [open]);

  const tooLong = new TextEncoder().encode(text).length > maxTextBytes;
  const destination = destinations.find((candidate) => candidate.id === destinationId);

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      setMade(await api.shareOnce({ text, seconds, destinationId: destinationId || null }));
    } catch (failure) {
      setError(shareError(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(_, data) => !data.open && onClose()}>
      <DialogSurface className="request-surface">
        <DialogBody>
          <DialogTitle>
            {t("Share Text Once")}
            <Text as="p" size={300} weight="regular" className="secondary dialog-subtitle">
              {t("For passwords and tokens. The page shows it once, then it’s gone.")}
            </Text>
          </DialogTitle>
          <DialogContent className="request-content">
            {made ? (
              <div className="request-link">
                <Text size={200} className="secondary">
                  {t("Link copied. It opens the message once, until {0}.", formatDateTime(Date.parse(made.expiresAt), locale))}
                </Text>
                <div className="inline-row">
                  <Input className="grow" readOnly value={made.link} />
                  <Button
                    icon={copied ? <CheckmarkRegular /> : <CopyRegular />}
                    onClick={() => {
                      api.copyText(made.link);
                      flashCopied();
                    }}
                  >
                    {copied ? t("Copied") : t("Copy")}
                  </Button>
                </div>
              </div>
            ) : destinations.length === 0 ? (
              <Text>{t("Share Text Once needs an S3-compatible destination with share pages.")}</Text>
            ) : (
              <>
                <Field label={t("Message")} validationMessage={tooLong ? t("The message is too long to share once (256 KB at most).") : undefined}>
                  <Textarea value={text} resize="vertical" rows={6} onChange={(_, data) => setText(data.value)} />
                </Field>
                <div className="request-row">
                  <Field label={t("Expires")}>
                    <Select value={String(seconds)} onChange={(_, data) => setSeconds(Number(data.value))}>
                      {shareOnceDurations.map((value) => (
                        <option key={value} value={value}>
                          {requestDurationLabel(value, t)}
                        </option>
                      ))}
                    </Select>
                  </Field>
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
                {error && (
                  <MessageBar intent="error" layout="multiline">
                    <MessageBarBody>
                      <div className="request-error">{error.message}</div>
                      {error.kind === "cors" && <pre className="request-rule selectable">{error.rule}</pre>}
                    </MessageBarBody>
                  </MessageBar>
                )}
                <div className="request-lock">
                  <LockClosedRegular />
                  <Text size={200} className="secondary">
                    {t("The text is encrypted on this device. The link opens it once: after it’s shown, the page deletes the message and itself. A link preview can’t open it.")}
                  </Text>
                </div>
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
                {error?.kind === "cors" && <Button onClick={() => api.copyText(error.rule)}>{t("Copy Rule")}</Button>}
                <Button appearance="secondary" onClick={onClose}>
                  {t("Cancel")}
                </Button>
                <Button
                  appearance="primary"
                  disabled={busy || !destination || text.trim() === "" || tooLong}
                  icon={busy ? <Spinner size="tiny" /> : undefined}
                  onClick={create}
                >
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
