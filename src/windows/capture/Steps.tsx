// Step capture's floating list (the Mac repo's docs/capture-editor.md,
// "Step capture"; src-tauri/src/captures/steps.rs): every Aktar capture
// is added here as a step until Finish. Each step has its number, a
// thumbnail, a one-line caption, Edit, Move Up / Down (or drag) and
// Delete; Capture takes another, Discard ends the session, Finish asks for
// the guide's title and uploads it.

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
  Text,
  Tooltip,
} from "@fluentui/react-components";
import { ArrowDownRegular, ArrowUpRegular, DeleteRegular, EditRegular, ScreenshotRegular, TextNumberListLtrRegular } from "@fluentui/react-icons";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";

import { ConfirmDialog } from "../../components/Dialogs";
import { errorMessage } from "../../lib/api";
import { captureEvents, capturesApi, imageUrl, stepsApi, useSteps, type Step } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";
import { dialogSubmit } from "../../lib/forms";

/** The page's limit for a caption (docs/share-pages.md, part 8). */
const CAPTION_LIMIT = 500;

export default function Steps() {
  const { t, locale } = useI18n();
  const state = useSteps();
  const [captions, setCaptions] = useState<Record<string, string>>({});
  const [revision, setRevision] = useState(0);
  const [finishing, setFinishing] = useState(false);
  const [discarding, setDiscarding] = useState(false);
  const [dragged, setDragged] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const steps = state?.steps ?? [];

  // An editor saved: thumbnails load again.
  useEffect(() => {
    const unlisten = listen(captureEvents.changed, () => setRevision((value) => value + 1));
    return () => {
      unlisten.then((stop) => stop());
    };
  }, []);

  // Finish… from the tray, the panel or the shortcut.
  useEffect(() => {
    if (!state?.active) return;
    stepsApi
      .takeFinishRequest()
      .then((requested) => requested && setFinishing(true))
      .catch(() => {});
  }, [state]);

  const caption = (step: Step) => captions[step.id] ?? step.caption;
  const setCaption = (step: Step, value: string) => {
    const line = value.replace(/[\r\n]+/g, " ").slice(0, CAPTION_LIMIT);
    setCaptions((current) => ({ ...current, [step.id]: line }));
    void stepsApi.caption(step.id, line);
  };
  const move = (step: Step, index: number) => void stepsApi.move(step.id, Math.max(0, index));

  const discard = () => {
    if (steps.length === 0) void stepsApi.discard();
    else setDiscarding(true);
  };

  return (
    <div className="steps-window">
      {steps.length === 0 ? (
        <div className="steps-empty">
          <TextNumberListLtrRegular fontSize={28} className="secondary" />
          <Text size={300} className="secondary">
            {t("Every capture is added here as a step until you finish.")}
          </Text>
        </div>
      ) : (
        <div className="steps-list">
          {steps.map((step, index) => (
            <div
              key={step.id}
              className={`step-row ${dragged === step.id ? "step-row-dragged" : ""}`}
              draggable
              onDragStart={(event) => {
                setDragged(step.id);
                event.dataTransfer.effectAllowed = "move";
                event.dataTransfer.setData("text/plain", step.id);
              }}
              onDragEnd={() => setDragged(null)}
              onDragOver={(event) => {
                if (dragged && dragged !== step.id) event.preventDefault();
              }}
              onDrop={(event) => {
                event.preventDefault();
                if (dragged && dragged !== step.id) void stepsApi.move(dragged, index);
                setDragged(null);
              }}
            >
              <span className="step-number">{index + 1}.</span>
              <StepThumbnail captureId={step.captureId} revision={revision} />
              <div className="step-body">
                <Input
                  size="small"
                  value={caption(step)}
                  placeholder={t("Caption")}
                  aria-label={t("Caption")}
                  maxLength={CAPTION_LIMIT}
                  onChange={(_, data) => setCaption(step, data.value)}
                  // The row is draggable; typing and selecting text isn't a drag.
                  draggable={false}
                  onDragStart={(event) => event.preventDefault()}
                />
                <div className="step-actions">
                  <Button size="small" appearance="subtle" icon={<EditRegular />} onClick={() => void stepsApi.edit(step.id)}>
                    {t("Edit")}
                  </Button>
                  <Tooltip content={t("Move Up")} relationship="label">
                    <Button size="small" appearance="subtle" icon={<ArrowUpRegular />} disabled={index === 0} onClick={() => move(step, index - 1)} />
                  </Tooltip>
                  <Tooltip content={t("Move Down")} relationship="label">
                    <Button size="small" appearance="subtle" icon={<ArrowDownRegular />} disabled={index === steps.length - 1} onClick={() => move(step, index + 1)} />
                  </Tooltip>
                  <Tooltip content={t("Delete")} relationship="label">
                    <Button size="small" appearance="subtle" icon={<DeleteRegular />} onClick={() => void stepsApi.remove(step.id)} />
                  </Tooltip>
                </div>
              </div>
            </div>
          ))}
        </div>
      )}
      {error && (
        <Text size={200} className="steps-error">
          {error}
        </Text>
      )}
      <div className="steps-footer">
        <Button icon={<ScreenshotRegular />} onClick={() => void stepsApi.capture()}>
          {t("Capture")}
        </Button>
        <span className="spacer" />
        <Button onClick={discard}>{t("Discard")}</Button>
        <Button appearance="primary" disabled={steps.length === 0} onClick={() => setFinishing(true)}>
          {t("Finish…")}
        </Button>
      </div>
      <FinishDialog
        open={finishing && steps.length > 0}
        count={steps.length}
        makesPage={state?.makesPage ?? false}
        copyMarkdown={state?.copyMarkdown ?? false}
        defaultTitle={t("Steps {0}", new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(new Date()))}
        onCancel={() => setFinishing(false)}
        onUpload={(title, copyMarkdown) => {
          setFinishing(false);
          setError(null);
          stepsApi.finish(title, copyMarkdown).catch((failure) => setError(errorMessage(failure)));
        }}
      />
      <ConfirmDialog
        open={discarding}
        title={t("Discard these steps?")}
        message={t("Nothing is uploaded. The captures stay in Recent Captures.")}
        confirmLabel={t("Discard")}
        destructive
        onCancel={() => setDiscarding(false)}
        onConfirm={() => {
          setDiscarding(false);
          void stepsApi.discard();
        }}
      />
    </div>
  );
}

function StepThumbnail({ captureId, revision }: { captureId: string; revision: number }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let current: string | null = null;
    let cancelled = false;
    capturesApi
      .thumbnail(captureId)
      .then((bytes) => {
        if (cancelled) return;
        current = imageUrl(bytes);
        setUrl(current);
      })
      .catch(() => setUrl(null));
    return () => {
      cancelled = true;
      if (current) URL.revokeObjectURL(current);
    };
  }, [captureId, revision]);
  return <div className="step-thumbnail">{url && <img src={url} alt="" draggable={false} />}</div>;
}

/** Finish: the guide's title (default "Steps <date>") and Copy as
 * Markdown, which is remembered. */
function FinishDialog(props: {
  open: boolean;
  count: number;
  makesPage: boolean;
  copyMarkdown: boolean;
  defaultTitle: string;
  onCancel: () => void;
  onUpload: (title: string, copyMarkdown: boolean) => void;
}) {
  const { t } = useI18n();
  const [title, setTitle] = useState(props.defaultTitle);
  const [markdown, setMarkdown] = useState(props.copyMarkdown);
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (!props.open) return;
    setTitle(props.defaultTitle);
    setMarkdown(props.copyMarkdown);
    window.setTimeout(() => input.current?.select(), 50);
    // Only when it opens.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.open]);
  return (
    <Dialog open={props.open} onOpenChange={(_, data) => !data.open && props.onCancel()}>
      <DialogSurface>
        <form
          onSubmit={dialogSubmit(() => {
            props.onUpload(title, markdown);
          })}
        >
          <DialogBody>
            <DialogTitle>{t("Upload {0} steps as a guide", props.count)}</DialogTitle>
            <DialogContent className="steps-finish">
              <Text>
                {props.makesPage
                  ? t("One page with every step, numbered, its caption under it. Its link is copied.")
                  : t("This destination doesn’t make share pages, so the steps’ links are copied together instead of one page.")}
              </Text>
              <Field label={t("Title")}>
                <Input ref={input} value={title} onChange={(_, data) => setTitle(data.value)} />
              </Field>
              <Checkbox label={t("Copy as Markdown")} checked={markdown} onChange={(_, data) => setMarkdown(data.checked === true)} />
            </DialogContent>
            <DialogActions>
              <Button appearance="secondary" onClick={props.onCancel}>
                {t("Cancel")}
              </Button>
              <Button appearance="primary" type="submit">
                {t("Upload")}
              </Button>
            </DialogActions>
          </DialogBody>
        </form>
      </DialogSurface>
    </Dialog>
  );
}
