import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Menu,
  MenuItem,
  MenuList,
  MenuPopover,
  MenuTrigger,
  Text,
} from "@fluentui/react-components";
import { AddRegular, ArrowSyncRegular, CopyRegular, DismissRegular, QrCodeRegular } from "@fluentui/react-icons";
import { useState } from "react";

import { RequestFilesDialog, RequestLink, requestDurationLabel, requestSizeLabel, webhookHost } from "../../components/RequestFilesDialog";
import { api, canDo, errorMessage, requestDurations, type FileRequest, type NewFileRequest } from "../../lib/api";
import { formatDateTime } from "../../lib/format";
import { useDestinations, useRequests } from "../../lib/hooks";
import { useI18n } from "../../lib/i18n";

/** Library > Requests: the file requests made on this PC, open first. */
export function RequestsView({ active }: { active: boolean }) {
  const { t, locale } = useI18n();
  const [requests] = useRequests();
  const [destinations] = useDestinations();
  const [creating, setCreating] = useState(false);
  const [checking, setChecking] = useState(false);
  const [shown, setShown] = useState<FileRequest | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** Clone: the dialog starts with these. */
  const [template, setTemplate] = useState<NewFileRequest | null>(null);
  /** Requests being extended, and what Extend said for each. */
  const [extending, setExtending] = useState<Set<string>>(new Set());
  const [extendNotes, setExtendNotes] = useState<Record<string, string>>({});

  const now = Date.now();
  const isOpen = (request: FileRequest) => !request.closedAt && Date.parse(request.expiresAt) > now;
  const sorted = [...requests].sort((a, b) => Number(isOpen(b)) - Number(isOpen(a)));

  const checkNow = () => {
    setChecking(true);
    api
      .checkRequests()
      .catch((error) => setError(errorMessage(error)))
      .finally(() => setChecking(false));
  };

  /** Extend (docs/share-pages.md, "Extend and Clone"): valid for
   * `seconds` from now. On a destination that signs its links the link
   * changes; the new one is copied. */
  const extend = (request: FileRequest, seconds: number) => {
    setExtending((current) => new Set([...current, request.id]));
    setError(null);
    setExtendNotes(({ [request.id]: _, ...rest }) => rest);
    api
      .extendRequest(request.id, seconds)
      .then(async (result) => {
        let note: string;
        if (result.linkChanged) {
          await api.copyText(result.request.link);
          note = t("The link changed because this destination signs its links. Send the new one.");
        } else {
          note = t("Valid until {0}.", formatDateTime(Date.parse(result.request.expiresAt), locale));
        }
        setExtendNotes((current) => ({ ...current, [request.id]: note }));
      })
      .catch((error) => setError(errorMessage(error)))
      .finally(() => setExtending((current) => new Set([...current].filter((id) => id !== request.id))));
  };

  const clone = (request: FileRequest) => {
    api
      .cloneRequest(request.id)
      .then((draft) => {
        if (!draft) return;
        setTemplate(draft);
        setCreating(true);
      })
      .catch((error) => setError(errorMessage(error)));
  };

  return (
    <section className="requests-view" hidden={!active}>
      <div className="requests-toolbar">
        <Text size={500} weight="semibold">
          {t("Requests")}
        </Text>
        <div className="inline-row">
          <Button icon={<ArrowSyncRegular />} disabled={checking} onClick={checkNow}>
            {t("Check Now")}
          </Button>
          <Button appearance="primary" icon={<AddRegular />} disabled={!destinations.some((destination) => canDo(destination, "fileRequests"))} onClick={() => {
              setTemplate(null);
              setCreating(true);
            }}>
            {t("Request Files…")}
          </Button>
        </div>
      </div>
      {error && (
        <Text size={200} className="text-error">
          {error}
        </Text>
      )}
      {sorted.length === 0 ? (
        <Text className="secondary requests-empty">
          {t("Make a link where anyone can send files straight to your bucket. They show up in your history.")}
        </Text>
      ) : (
        <div className="requests-list">
          {sorted.map((request) => {
            const open = isOpen(request);
            const destination = destinations.find((candidate) => candidate.id === request.destinationID);
            const host = webhookHost(request.webhook);
            const extras = [
              request.accept?.length ? `${t("File types")}: ${request.accept.map((extension) => `.${extension}`).join(" ")}` : null,
              host ? `${t("Notify URL")}: ${host}` : null,
            ].filter(Boolean);
            return (
              <div key={request.id} className="request-item">
                <div className="grow">
                  <Text weight="semibold" block>
                    {request.title || t("File Request")}
                  </Text>
                  <Text size={200} className="secondary" block>
                    {[
                      destination?.name,
                      request.received === 1 ? t("Received 1 file") : t("Received {0} files", request.received),
                      t("Up to {0} files, {1} each", request.slotCount, requestSizeLabel(request.maxBytes)),
                      open
                        ? t("Available until {0}", formatDateTime(Date.parse(request.expiresAt), locale))
                        : t("Closed"),
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </Text>
                  {extras.length > 0 && (
                    <Text size={200} className="secondary" block>
                      {extras.join(" · ")}
                    </Text>
                  )}
                  {extendNotes[request.id] && (
                    <Text size={200} className="secondary" block>
                      {extendNotes[request.id]}
                    </Text>
                  )}
                </div>
                {!request.closedAt && (
                  <Menu>
                    <MenuTrigger disableButtonEnhancement>
                      <Button disabled={extending.has(request.id)}>{t("Extend")}</Button>
                    </MenuTrigger>
                    <MenuPopover>
                      <MenuList>
                        {requestDurations.map((seconds) => (
                          <MenuItem key={seconds} onClick={() => extend(request, seconds)}>
                            {requestDurationLabel(seconds, t)}
                          </MenuItem>
                        ))}
                      </MenuList>
                    </MenuPopover>
                  </Menu>
                )}
                <Button onClick={() => clone(request)}>{t("Clone…")}</Button>
                {open ? (
                  <>
                    <Button appearance="subtle" icon={<CopyRegular />} title={t("Copy Link")} aria-label={t("Copy Link")} onClick={() => api.copyText(request.link)} />
                    <Button appearance="subtle" icon={<QrCodeRegular />} title={t("Show QR Code")} aria-label={t("Show QR Code")} onClick={() => setShown(request)} />
                    <Button onClick={() => api.closeRequest(request.id).catch((error) => setError(errorMessage(error)))}>{t("Close Now")}</Button>
                  </>
                ) : (
                  request.closedAt && (
                    <Button appearance="subtle" icon={<DismissRegular />} title={t("Remove")} aria-label={t("Remove")} onClick={() => api.forgetRequest(request.id)} />
                  )
                )}
              </div>
            );
          })}
        </div>
      )}
      <RequestFilesDialog open={creating} template={template} onClose={() => setCreating(false)} />
      <Dialog open={shown !== null} onOpenChange={(_, data) => !data.open && setShown(null)}>
        <DialogSurface className="qr-surface">
          <DialogBody>
            <DialogTitle>{shown?.title || t("File Request")}</DialogTitle>
            <DialogContent className="qr-content">{shown && <RequestLink request={shown} />}</DialogContent>
            <DialogActions>
              <Button appearance="primary" onClick={() => setShown(null)}>
                {t("Done")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
    </section>
  );
}
