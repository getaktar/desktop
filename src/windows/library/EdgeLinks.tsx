import { Button, Spinner, Text } from "@fluentui/react-components";
import { CopyRegular } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, type DestinationConfig, type EdgeLinkView, type EdgeRecordLinks, type UploadRecord } from "../../lib/api";
import { formatDateTime } from "../../lib/format";
import { useI18n, type Translate } from "../../lib/i18n";
import { recordLinks } from "../../lib/ownLink";
import { DetailRow } from "./BucketView";

/** "2 of 3 downloads left", "Used up", "Valid until <date>". */
function linkStatus(link: EdgeLinkView, t: Translate, locale: string) {
  if (link.state === "usedUp") return t("Used up");
  if (link.state === "expired") return t("Expired");
  if (link.kind === "signed") return link.expiresAt ? t("Valid until {0}", formatDateTime(link.expiresAt, locale)) : "";
  if (link.remaining !== null && link.max !== null) return t("{0} of {1} downloads left", link.remaining, link.max);
  return link.max !== null ? (link.max === 1 ? t("One-time link") : t("The link stops working after {0} downloads.", link.max)) : "";
}

/** The Library details' Edge links (docs/aktar-edge.md, E2 and E3): the
 * limited links and long private links made on this PC for the upload,
 * with what's left of each, Copy and Close; and the upload's own download
 * limit when it went up with one. Nothing when there's neither, or its
 * destination has no Edge. `version` changes when a link was made. */
export function EdgeLinksSection({ record, destinations, version }: { record: UploadRecord; destinations: DestinationConfig[]; version: number }) {
  const { t, locale } = useI18n();
  const [links, setLinks] = useState<EdgeRecordLinks | null>(null);
  const [closing, setClosing] = useState<EdgeLinkView | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const hasEdge = destinations.some((destination) => destination.id === record.destinationId && destination.edge);

  useEffect(() => {
    if (!hasEdge) return;
    let current = true;
    recordLinks(record.id)
      .then((next) => current && setLinks(next))
      .catch((failure) => current && setError(errorMessage(failure)));
    return () => {
      current = false;
    };
  }, [record.id, hasEdge, version, reload]);

  // A link can be used up elsewhere (someone opens it in a browser) while
  // the details stay open: they ask again when the window comes back.
  useEffect(() => {
    if (!hasEdge) return;
    const again = () => setReload((value) => value + 1);
    window.addEventListener("focus", again);
    return () => window.removeEventListener("focus", again);
  }, [hasEdge]);

  if (!hasEdge || !links || (links.links.length === 0 && !links.own)) return null;

  const close = async (link: EdgeLinkView) => {
    setClosing(null);
    setBusy(link.id);
    setError(null);
    try {
      await api.edgeCloseLink(record.id, link.id);
      setReload((value) => value + 1);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
      <section className="detail-section">
        <Text weight="semibold" className="secondary">
          {t("Edge links")}
        </Text>
        {links.own && <DetailRow label={t("Download limit")} value={linkStatus(links.own, t, locale)} tooltip={links.own.url} />}
        {links.links.map((link) => (
          <div key={link.id} className="copy-row">
            <DetailRow label={link.kind === "limit" ? t("Limited Link") : t("Temporary link")} value={linkStatus(link, t, locale)} tooltip={link.url} />
            <div className="button-row">
              {/* A used-up or expired link no longer opens: nothing to copy. */}
              {link.state !== "usedUp" && link.state !== "expired" && (
                <Button size="small" icon={<CopyRegular />} onClick={() => api.copyText(link.url)}>
                  {t("Copy")}
                </Button>
              )}
              <Button size="small" disabled={busy !== null} icon={busy === link.id ? <Spinner size="extra-tiny" /> : undefined} onClick={() => setClosing(link)}>
                {t("Close")}
              </Button>
            </div>
          </div>
        ))}
        {(error ?? links.error) && (
          <Text size={200} className="text-error break">
            {error ?? links.error}
          </Text>
        )}
      </section>
      <ConfirmDialog
        open={closing !== null}
        title={t("Close this link?")}
        message={closing?.kind === "limit" ? t("The link stops working and its copy of the file is deleted. The file’s own link keeps working.") : t("The link stops working. The file’s own link keeps working.")}
        confirmLabel={t("Close Link")}
        destructive
        onConfirm={() => closing && void close(closing)}
        onCancel={() => setClosing(null)}
      />
    </>
  );
}
