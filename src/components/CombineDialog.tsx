// Combine (the Mac repo's docs/checks-and-extras.md, part 4): 2 to 20
// images side by side, stacked or in a grid, with a gap and a background
// color. The result opens in the editor as a new capture whose layers are
// the images. Opened from Recent Captures (with a picker), the Library's
// selection, and files dropped on the editor.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Field,
  MessageBar,
  MessageBarBody,
  Select,
  Slider,
  Text,
} from "@fluentui/react-components";
import { useEffect, useState } from "react";

import { capturesApi, COMBINE_MAX, COMBINE_MIN, imageUrl, useRecentCaptures, type CombineOptions, type CombineSource } from "../lib/captures";
import { useI18n } from "../lib/i18n";

const DEFAULTS: CombineOptions = { layout: "horizontal", gap: 16, background: "#FFFFFF", align: "center" };

export default function CombineDialog(props: {
  open: boolean;
  /** The images, when they're chosen already (the Library, the editor);
   * without them the dialog lists Recent Captures to pick from. */
  sources?: CombineSource[];
  /** Runs first (the editor saves its changes). */
  beforeCombine?: () => Promise<void>;
  onClose: () => void;
}) {
  const { t } = useI18n();
  const [options, setOptions] = useState<CombineOptions>(DEFAULTS);
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const recent = useRecentCaptures().filter((capture) => capture.duration === undefined || capture.duration === null);
  useEffect(() => {
    if (props.open) {
      setPicked([]);
      setError(null);
    }
  }, [props.open]);

  const sources: CombineSource[] = props.sources ?? picked.map((id) => ({ kind: "capture", id }));
  const count = sources.length;
  const valid = count >= COMBINE_MIN && count <= COMBINE_MAX;

  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      await props.beforeCombine?.();
      await capturesApi.combine(sources, options);
      props.onClose();
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };

  const alignLabels =
    options.layout === "vertical"
      ? { start: t("Left"), center: t("Center"), end: t("Right") }
      : { start: t("Top"), center: t("Center"), end: t("Bottom") };

  return (
    <Dialog open={props.open} onOpenChange={(_, data) => !data.open && !busy && props.onClose()}>
      <DialogSurface>
        <DialogBody>
          <DialogTitle>{t("Combine Images")}</DialogTitle>
          <DialogContent className="dialog-stack">
            {!props.sources && (
              <>
                <Text>{t("Choose 2 to 20 images to combine.")}</Text>
                <div className="combine-picker">
                  {recent.map((capture) => (
                    <PickTile
                      key={capture.id}
                      id={capture.id}
                      edited={capture.edited}
                      order={picked.indexOf(capture.id)}
                      onToggle={() => setPicked((current) => (current.includes(capture.id) ? current.filter((id) => id !== capture.id) : current.length < COMBINE_MAX ? [...current, capture.id] : current))}
                    />
                  ))}
                </div>
              </>
            )}
            {props.sources && <Text>{t("{0} images", String(count))}</Text>}
            <Field label={t("Layout")}>
              <Select value={options.layout} onChange={(_, data) => setOptions({ ...options, layout: data.value as CombineOptions["layout"] })}>
                <option value="horizontal">{t("Side by Side")}</option>
                <option value="vertical">{t("Stacked")}</option>
                <option value="grid">{t("Grid")}</option>
              </Select>
            </Field>
            <Field label={t("Align")}>
              <Select value={options.align} onChange={(_, data) => setOptions({ ...options, align: data.value as CombineOptions["align"] })}>
                <option value="start">{alignLabels.start}</option>
                <option value="center">{alignLabels.center}</option>
                <option value="end">{alignLabels.end}</option>
              </Select>
            </Field>
            <Field label={`${t("Gap")}: ${options.gap} px`}>
              <Slider min={0} max={120} step={4} value={options.gap} onChange={(_, data) => setOptions({ ...options, gap: data.value })} />
            </Field>
            <Field label={t("Background")}>
              <input type="color" value={options.background} onChange={(event) => setOptions({ ...options, background: event.target.value.toUpperCase() })} aria-label={t("Background")} />
            </Field>
            {error && (
              <MessageBar intent="error">
                <MessageBarBody>{error}</MessageBarBody>
              </MessageBar>
            )}
          </DialogContent>
          <DialogActions>
            <Button onClick={props.onClose} disabled={busy}>
              {t("Cancel")}
            </Button>
            <Button appearance="primary" onClick={() => void run()} disabled={!valid || busy}>
              {busy ? t("Combining…") : t("Combine")}
            </Button>
          </DialogActions>
        </DialogBody>
      </DialogSurface>
    </Dialog>
  );
}

function PickTile(props: { id: string; edited: boolean; order: number; onToggle: () => void }) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    let created: string | null = null;
    capturesApi
      .thumbnail(props.id)
      .then((bytes) => {
        created = imageUrl(bytes);
        setUrl(created);
      })
      .catch(() => {});
    return () => {
      if (created) URL.revokeObjectURL(created);
    };
  }, [props.id, props.edited]);
  const selected = props.order >= 0;
  return (
    <button type="button" className={`recent-capture${selected ? " picked" : ""}`} aria-pressed={selected} onClick={props.onToggle}>
      {url && <img src={url} alt="" draggable={false} />}
      {selected && <span className="pick-number">{props.order + 1}</span>}
    </button>
  );
}
