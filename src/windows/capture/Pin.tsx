// A pinned capture (docs/capture-editor.md, "Pin"): an always-on-top
// borderless window showing the capture. Drag moves it, the wheel scales
// it (around 100%: the capture's own pixels), Alt+wheel changes its
// opacity, a double-click opens the editor, Esc or the close button closes
// it, right-click opens its menu.

import { Button, Slider, Tooltip } from "@fluentui/react-components";
import { ArrowUploadRegular, CopyRegular, DismissRegular } from "@fluentui/react-icons";
import { getCurrentWindow, PhysicalSize } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";

import { capturesApi, imageUrl, routeParams } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";

const MIN_SCALE = 0.1;
const MAX_SCALE = 4;

export default function Pin() {
  const { t } = useI18n();
  const id = routeParams().get("capture") ?? "";
  const [url, setUrl] = useState<string | null>(null);
  const [opacity, setOpacity] = useState(1);
  const natural = useRef<{ width: number; height: number } | null>(null);
  const scale = useRef(1);

  useEffect(() => {
    let created: string | null = null;
    capturesApi
      .image(id)
      .then((bytes) => {
        created = imageUrl(bytes);
        setUrl(created);
        const image = new Image();
        image.onload = async () => {
          natural.current = { width: image.naturalWidth, height: image.naturalHeight };
          const size = await getCurrentWindow().innerSize();
          scale.current = size.width / image.naturalWidth;
        };
        image.src = created;
      })
      .catch(() => getCurrentWindow().destroy());
    return () => {
      if (created) URL.revokeObjectURL(created);
    };
  }, [id]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") getCurrentWindow().destroy();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const onWheel = (event: React.WheelEvent) => {
    event.preventDefault();
    const direction = event.deltaY < 0 ? 1 : -1;
    if (event.altKey) {
      setOpacity((value) => Math.min(1, Math.max(0.2, Math.round((value + direction * 0.1) * 10) / 10)));
      return;
    }
    const size = natural.current;
    if (!size) return;
    scale.current = Math.min(MAX_SCALE, Math.max(MIN_SCALE, scale.current * (direction > 0 ? 1.1 : 1 / 1.1)));
    getCurrentWindow().setSize(new PhysicalSize(Math.max(16, Math.round(size.width * scale.current)), Math.max(16, Math.round(size.height * scale.current))));
  };

  return (
    <div
      className="pin-root"
      style={{ opacity }}
      onWheel={onWheel}
      onMouseDown={(event) => {
        if (event.button !== 0 || (event.target as HTMLElement).closest(".pin-toolbar")) return;
        if (event.detail === 2) capturesApi.action(id, "edit");
        else getCurrentWindow().startDragging();
      }}
      onContextMenu={(event) => {
        event.preventDefault();
        capturesApi.pinMenu();
      }}
    >
      {url && <img src={url} alt="" draggable={false} />}
      <div className="pin-toolbar" onWheel={(event) => event.stopPropagation()}>
        <span className="pin-opacity-label">{t("Opacity")}</span>
        <Slider
          size="small"
          min={20}
          max={100}
          step={5}
          value={Math.round(opacity * 100)}
          aria-label={t("Opacity")}
          onChange={(_, data) => setOpacity(data.value / 100)}
        />
        <Tooltip content={t("Upload")} relationship="label">
          <Button appearance="transparent" size="small" icon={<ArrowUploadRegular />} onClick={() => void capturesApi.action(id, "upload")} />
        </Tooltip>
        <Tooltip content={t("Copy")} relationship="label">
          <Button appearance="transparent" size="small" icon={<CopyRegular />} onClick={() => void capturesApi.action(id, "copy")} />
        </Tooltip>
        <Tooltip content={t("Close")} relationship="label">
          <Button appearance="transparent" size="small" icon={<DismissRegular />} onClick={() => getCurrentWindow().destroy()} />
        </Tooltip>
      </div>
    </div>
  );
}
