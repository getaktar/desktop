// The quick access card (docs/capture-editor.md, "Quick access"): after a
// capture, a stack of at most four cards in the bottom-left corner of the
// screen with the pointer. Each hides after 6 s unless the pointer is on
// the stack; drag the thumbnail out to drop the PNG somewhere.

import { Button, Tooltip } from "@fluentui/react-components";
import { ArrowUploadRegular, CheckmarkCircleRegular, CopyRegular, DismissRegular, EditRegular, GifRegular, LinkRegular, PinRegular, SaveRegular } from "@fluentui/react-icons";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import { api, events } from "../../lib/api";
import { captureEvents, capturesApi, imageUrl, type CaptureAction, type CaptureInfo } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";
import { videoLength } from "../../lib/recording";

const HIDE_AFTER = 6000;

function Card({ info, onDone, onDragOut }: { info: CaptureInfo; onDone: (id: string) => void; onDragOut: () => void }) {
  const { t } = useI18n();
  const [thumbnail, setThumbnail] = useState<string | null>(null);
  const [undoable, setUndoable] = useState(false);
  const press = useRef<{ x: number; y: number } | null>(null);

  useEffect(() => {
    let url: string | null = null;
    capturesApi.thumbnail(info.id).then((bytes) => {
      url = imageUrl(bytes);
      setThumbnail(url);
    });
    return () => {
      if (url) URL.revokeObjectURL(url);
    };
  }, [info.id, info.edited]);

  // After an upload: "Link copied", with Undo while it can be taken back.
  useEffect(() => {
    if (!info.recordId) return setUndoable(false);
    const recordId = info.recordId;
    const check = () => api.undoableUploads().then((ids) => setUndoable(ids.includes(recordId)));
    void check();
    const unlisten = listen(events.undoChanged, () => void check());
    return () => void unlisten.then((stop) => stop());
  }, [info.recordId]);

  const run = (action: CaptureAction, done: boolean) => async () => {
    try {
      await capturesApi.action(info.id, action);
    } finally {
      if (done) onDone(info.id);
    }
  };

  const corner = (position: string, label: string, icon: React.ReactElement, onClick: () => void) => (
    <Tooltip content={label} relationship="label" key={label}>
      <Button className={`quick-corner quick-corner-${position}`} size="small" shape="circular" icon={icon} aria-label={label} onClick={onClick} />
    </Tooltip>
  );

  // A recording: its length on the still; Edit opens the trim editor,
  // Convert to GIF takes Pin's place.
  const recording = info.duration !== undefined && info.duration !== null;
  return (
    <div
      className={info.url ? "quick-card quick-card-uploaded" : "quick-card"}
      onPointerDown={(event) => {
        if ((event.target as HTMLElement).closest("button")) return;
        press.current = { x: event.clientX, y: event.clientY };
      }}
      onPointerMove={(event) => {
        const start = press.current;
        if (!start || Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) return;
        press.current = null;
        onDragOut();
        capturesApi.drag(info.id);
      }}
      onPointerUp={() => (press.current = null)}
      onDoubleClick={(event) => {
        if (!(event.target as HTMLElement).closest("button")) void run("edit", true)();
      }}
    >
      {thumbnail ? <img src={thumbnail} alt="" draggable={false} /> : <img alt="" />}
      {recording && <span className="duration-badge">{videoLength(info.duration ?? 0)}</span>}
      <div className="quick-overlay">
        <div className="quick-center">
          {info.url ? (
            <Button appearance="primary" icon={<LinkRegular />} onClick={run("copyLink", false)}>
              {t("Copy Link")}
            </Button>
          ) : (
            <Button appearance="primary" icon={<ArrowUploadRegular />} onClick={run("upload", false)}>
              {t("Upload")}
            </Button>
          )}
          <Button className="quick-secondary" icon={<CopyRegular />} onClick={run("copy", false)}>
            {t("Copy")}
          </Button>
        </div>
        {corner("top-left", t("Close"), <DismissRegular />, () => onDone(info.id))}
        {corner("top-right", t("Edit"), <EditRegular />, run("edit", true))}
        {corner("bottom-left", t("Save…"), <SaveRegular />, run("save", false))}
        {!recording && corner("bottom-right", t("Pin"), <PinRegular />, run("pin", true))}
        {recording && !info.gif && corner("bottom-right", t("Convert to GIF"), <GifRegular />, run("gif", true))}
      </div>
      {info.url && (
        <div className="quick-copied">
          <CheckmarkCircleRegular className="text-success" />
          <span>{t("Link copied")}</span>
          {undoable && info.recordId && (
            <Button size="small" className="quick-undo" onClick={() => void api.undoUpload(info.recordId ?? "")}>
              {t("Undo")}
            </Button>
          )}
        </div>
      )}
    </div>
  );
}

export default function QuickAccess() {
  const [cards, setCards] = useState<CaptureInfo[]>([]);
  const root = useRef<HTMLDivElement>(null);
  const hovered = useRef(false);
  const shown = useRef(new Map<string, number>());

  const load = useCallback(() => {
    capturesApi.quickAccessList().then((list) => {
      const now = Date.now();
      for (const card of list) if (!shown.current.has(card.id)) shown.current.set(card.id, now);
      setCards(list.slice().reverse());
    });
  }, []);

  useEffect(() => {
    load();
    const unlisten = [listen(captureEvents.quickAccess, load), listen(captureEvents.changed, load)];
    return () => unlisten.forEach((promise) => promise.then((stop) => stop()));
  }, [load]);

  const dismiss = useCallback((id: string | null) => {
    if (id) shown.current.delete(id);
    else shown.current.clear();
    capturesApi.quickAccessDismiss(id);
  }, []);

  // Cards hide 6 s after they came, unless the pointer is on the stack.
  useEffect(() => {
    const timer = window.setInterval(() => {
      if (hovered.current) return;
      const now = Date.now();
      for (const [id, at] of shown.current) if (now - at >= HIDE_AFTER) dismiss(id);
    }, 500);
    return () => window.clearInterval(timer);
  }, [dismiss]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") dismiss(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dismiss]);

  // The window takes the stack's height.
  useLayoutEffect(() => {
    const element = root.current;
    if (!element || cards.length === 0) return;
    capturesApi.quickAccessPlace(element.getBoundingClientRect().height);
  }, [cards]);

  // Hovering kept them: they get their 6 s again from now.
  const leave = useCallback(() => {
    hovered.current = false;
    const now = Date.now();
    for (const id of shown.current.keys()) shown.current.set(id, now);
  }, []);

  return (
    <div
      ref={root}
      className="quick-access"
      onPointerEnter={() => (hovered.current = true)}
      onPointerLeave={leave}
    >
      {cards.map((card) => (
        // A drag out of the window never sends pointerleave (and the page
        // still thinks the pointer is on it afterwards): the card would
        // stay until the pointer came back and left again.
        <Card key={card.id} info={card} onDone={dismiss} onDragOut={leave} />
      ))}
    </div>
  );
}
