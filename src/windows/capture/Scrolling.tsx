// Scrolling capture's toolbar (the Mac repo's docs/capture-editor.md,
// "Scrolling capture"; src-tauri/src/captures/scrolling.rs): beside the
// area while it's captured every 100 ms. Direction, Auto-scroll, the
// length so far, a live preview of the stitched image, Done (Enter) and
// Cancel (Esc).

import { Button, Checkbox, Text, ToggleButton, Tooltip } from "@fluentui/react-components";
import { ArrowAutofitHeightRegular, ArrowAutofitWidthRegular, CheckmarkRegular, DismissRegular } from "@fluentui/react-icons";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";

import { captureEvents, capturesApi, imageUrl, type ScrollDirection, type ScrollInfo } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";

export default function Scrolling() {
  const { t, locale } = useI18n();
  const [info, setInfo] = useState<ScrollInfo | null>(null);
  const [preview, setPreview] = useState<string | null>(null);
  const strip = useRef<HTMLDivElement>(null);
  const loading = useRef(false);

  useEffect(() => {
    let current: string | null = null;
    let disposed = false;
    const refresh = async () => {
      const loaded = await capturesApi.scrollInfo();
      if (disposed) return;
      setInfo(loaded);
      if (!loaded || loaded.frames === 0 || loading.current) return;
      loading.current = true;
      try {
        const bytes = await capturesApi.scrollPreview();
        if (disposed) return;
        const url = imageUrl(bytes);
        if (current) URL.revokeObjectURL(current);
        current = url;
        setPreview(url);
      } catch {
        // Nothing stitched yet.
      } finally {
        loading.current = false;
      }
    };
    refresh();
    const unlisten = listen(captureEvents.scrolling, refresh);
    return () => {
      disposed = true;
      unlisten.then((stop) => stop());
      if (current) URL.revokeObjectURL(current);
    };
  }, []);

  // The newest part stays in view.
  useEffect(() => {
    const element = strip.current;
    if (!element) return;
    element.scrollTop = element.scrollHeight;
    element.scrollLeft = element.scrollWidth;
  }, [preview]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        capturesApi.scrollFinish(false);
      } else if (event.key === "Enter") {
        event.preventDefault();
        capturesApi.scrollFinish(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const direction = info?.direction ?? "vertical";
  const setDirection = (value: ScrollDirection) => capturesApi.scrollSet({ direction: value });

  return (
    <div className="scrolling">
      <div className="scrolling-row">
        <Tooltip content={t("Vertical")} relationship="label">
          <ToggleButton
            checked={direction === "vertical"}
            icon={<ArrowAutofitHeightRegular />}
            onClick={() => setDirection("vertical")}
            aria-label={t("Vertical")}
          />
        </Tooltip>
        <Tooltip content={t("Horizontal")} relationship="label">
          <ToggleButton
            checked={direction === "horizontal"}
            icon={<ArrowAutofitWidthRegular />}
            onClick={() => setDirection("horizontal")}
            aria-label={t("Horizontal")}
          />
        </Tooltip>
        <Checkbox
          label={t("Auto-scroll")}
          checked={info?.autoScroll ?? false}
          disabled={!info?.autoScrollAvailable}
          onChange={(_, data) => capturesApi.scrollSet({ autoScroll: data.checked === true })}
        />
      </div>
      <Text size={200} className="secondary" block>
        {info && info.frames > 0
          ? t("{0} of {1} px", info.length.toLocaleString(locale), info.maxLength.toLocaleString(locale))
          : t("Scroll the area slowly, or turn on Auto-scroll.")}
      </Text>
      <div ref={strip} className={`scrolling-preview ${direction}`}>
        {preview && <img src={preview} alt="" />}
      </div>
      {info?.note && (
        <Text size={200} block>
          {info.note}
        </Text>
      )}
      <div className="scrolling-row">
        <Button appearance="primary" icon={<CheckmarkRegular />} onClick={() => capturesApi.scrollFinish(true)} disabled={!info || info.frames === 0}>
          {t("Done")}
        </Button>
        <span className="spacer" />
        <Button appearance="subtle" icon={<DismissRegular />} onClick={() => capturesApi.scrollFinish(false)}>
          {t("Cancel")}
        </Button>
      </div>
    </div>
  );
}
