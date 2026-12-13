import { Button, Spinner, Switch, Text } from "@fluentui/react-components";
import { CopyRegular } from "@fluentui/react-icons";
import { useEffect, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { api, errorMessage, type DestinationConfig, type EdgePageFeedback, type UploadRecord } from "../../lib/api";
import { formatDateTime } from "../../lib/format";
import { useI18n } from "../../lib/i18n";

type Comment = EdgePageFeedback["comments"][number];

/** The Library details' Comments and Reactions (the Mac repo's
 * docs/aktar-edge.md, E4) for an upload with a share page on a destination
 * with Aktar Edge: the page's toggle, its reaction counts and comments
 * with Delete each. Nothing for other uploads (encrypted pages never get
 * comments). */
export function EdgeFeedbackSection({ record, destinations }: { record: UploadRecord; destinations: DestinationConfig[] }) {
  const { t, locale } = useI18n();
  const [feedback, setFeedback] = useState<EdgePageFeedback | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [deleting, setDeleting] = useState<Comment | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reload, setReload] = useState(0);
  const hasEdge = destinations.some((destination) => destination.id === record.destinationId && destination.edge);
  const shown = hasEdge && !!record.sharePageKey && !record.encrypted;

  useEffect(() => {
    setFeedback(null);
    setError(null);
    if (!shown) return;
    let current = true;
    setLoading(true);
    api
      .edgePageFeedback(record.id)
      .then((next) => current && setFeedback(next))
      .catch((failure) => current && setError(errorMessage(failure)))
      .finally(() => current && setLoading(false));
    return () => {
      current = false;
    };
  }, [record.id, record.sharePageKey, shown, reload]);

  if (!shown) return null;

  const run = async (action: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await action();
      setReload((value) => value + 1);
    } catch (failure) {
      setError(errorMessage(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <section className="detail-section">
        <div className="inline-row">
          <Text weight="semibold" className="secondary grow">
            {t("Comments and Reactions")}
          </Text>
          <Switch
            aria-label={t("Comments and Reactions")}
            checked={feedback?.on ?? false}
            disabled={!feedback || busy}
            onChange={(_, data) => void run(() => api.edgeSetPageFeedback(record.id, data.checked))}
          />
        </div>
        {!feedback && loading && <Spinner size="extra-tiny" labelPosition="after" label={t("Loading…")} />}
        {feedback && feedback.reactions.length > 0 && (
          <Text className="selectable">{feedback.reactions.map((reaction) => `${reaction.emoji} ${reaction.count.toLocaleString(locale)}`).join("   ")}</Text>
        )}
        {feedback?.on && feedback.comments.length === 0 && (
          <Text size={200} className="secondary">
            {t("No comments yet.")}
          </Text>
        )}
        {feedback?.comments.map((comment) => (
          <div key={comment.id} className="copy-row">
            <div>
              <Text block size={200} className="secondary">
                {`${comment.name || t("Anonymous")} · ${formatDateTime(comment.at, locale)}`}
              </Text>
              <Text as="p" block className="selectable break" style={{ whiteSpace: "pre-wrap", margin: 0 }}>
                {comment.body}
              </Text>
            </div>
            <div className="button-row">
              <Button size="small" disabled={busy} onClick={() => setDeleting(comment)}>
                {t("Delete")}
              </Button>
            </div>
          </div>
        ))}
        {feedback?.on && (
          <Text size={200} className="secondary">
            {feedback.turnstile ? t("Comments are checked by Turnstile.") : t("Comments are checked by rate limits only.")}
          </Text>
        )}
        {feedback?.edgeLink && (
          <div className="copy-row">
            <Text size={200} className="secondary">
              {t("Comments show on the page’s Edge link.")}
            </Text>
            <div className="button-row">
              <Button size="small" icon={<CopyRegular />} onClick={() => api.copyText(feedback.edgeLink!)}>
                {t("Copy Link")}
              </Button>
            </div>
          </div>
        )}
        {error && (
          <Text size={200} className="text-error break">
            {error}
          </Text>
        )}
      </section>
      <ConfirmDialog
        open={deleting !== null}
        title={t("Delete this comment?")}
        message={t("Visitors no longer see it on the page.")}
        confirmLabel={t("Delete")}
        destructive
        onConfirm={() => {
          const comment = deleting;
          setDeleting(null);
          if (comment) void run(() => api.edgeDeleteComment(record.id, comment.id));
        }}
        onCancel={() => setDeleting(null)}
      />
    </>
  );
}
