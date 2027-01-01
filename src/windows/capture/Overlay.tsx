// The capture overlay (the Mac repo's docs/capture-editor.md, "Capture
// overlay"): one full-screen window per monitor, drawing that monitor's
// still. Drag an area (Space moves it, Shift squares it), click a window,
// F or Enter for the whole monitor, R for the last area, C copies the
// color under the pointer, M measures, S starts a scrolling capture of
// the area (not on Wayland), arrows nudge, Esc cancels. V switches to
// record mode (the Mac repo's docs/screen-recording.md): the area, the
// window clicked or the whole monitor is recorded, with Options for the
// frame rate, sound and cursor. Every coordinate here is a still pixel
// (physical pixels, what gets saved).

import { Button, Menu, MenuGroupHeader, MenuItemCheckbox, MenuItemRadio, MenuList, MenuPopover, MenuTrigger, Tooltip } from "@fluentui/react-components";
import {
  ArrowAutofitHeightRegular,
  ArrowUploadRegular,
  CameraRegular,
  CheckmarkRegular,
  CopyRegular,
  CropRegular,
  DesktopRegular,
  DismissRegular,
  EditRegular,
  OptionsRegular,
  PinRegular,
  RecordRegular,
  SaveRegular,
  TextNumberListLtrRegular,
  WindowRegular,
} from "@fluentui/react-icons";
import { useCallback, useEffect, useRef, useState } from "react";

import { capturesApi, type Area, type OverlayAction, type OverlayInfo } from "../../lib/captures";
import { useI18n } from "../../lib/i18n";
import { useCameras, useKeystrokesToggle, useRecordingOptions } from "../settings/Recording";

type Point = { x: number; y: number };
type Handle = "nw" | "n" | "ne" | "e" | "se" | "s" | "sw" | "w";
type Gesture =
  | { kind: "none" }
  | { kind: "drawing"; anchor: Point; start: Point; moved: boolean; space: Point | null }
  | { kind: "moving"; start: Point; area: Area }
  | { kind: "resizing"; handle: Handle; area: Area }
  | { kind: "ruler"; from: Point };

const MAGNIFIER_ZOOM = 8;
const MAGNIFIER_GRID = 11;
/** How far (CSS pixels) a press may move and still be a click. */
const CLICK_SLOP = 4;

function normalized(from: Point, to: Point, square: boolean): Area {
  let width = to.x - from.x;
  let height = to.y - from.y;
  if (square) {
    const side = Math.max(Math.abs(width), Math.abs(height));
    width = Math.sign(width || 1) * side;
    height = Math.sign(height || 1) * side;
  }
  const x = width < 0 ? from.x + width : from.x;
  const y = height < 0 ? from.y + height : from.y;
  return { x: Math.round(x), y: Math.round(y), width: Math.round(Math.abs(width)), height: Math.round(Math.abs(height)) };
}

function clampArea(area: Area, width: number, height: number): Area {
  const w = Math.min(area.width, width);
  const h = Math.min(area.height, height);
  return { x: Math.max(0, Math.min(width - w, area.x)), y: Math.max(0, Math.min(height - h, area.y)), width: w, height: h };
}

function inside(point: Point, area: Area) {
  return point.x >= area.x && point.y >= area.y && point.x < area.x + area.width && point.y < area.y + area.height;
}

function hex(value: number) {
  return value.toString(16).padStart(2, "0").toUpperCase();
}

/** Gives a canvas its size, which also empties it and makes the browser
 * allocate it again (a whole monitor's worth): only when it's another one.
 * Whether it was. */
function sizeCanvas(canvas: HTMLCanvasElement, width: number, height: number) {
  if (canvas.width === width && canvas.height === height) return false;
  canvas.width = width;
  canvas.height = height;
  return true;
}

export default function Overlay() {
  const { t } = useI18n();
  const stillRef = useRef<HTMLCanvasElement>(null);
  const marksRef = useRef<HTMLCanvasElement>(null);
  const magnifierRef = useRef<HTMLCanvasElement>(null);
  const [info, setInfo] = useState<OverlayInfo | null>(null);
  const pixels = useRef<Uint8ClampedArray | null>(null);
  const [cursor, setCursor] = useState<Point | null>(null);
  const [area, setArea] = useState<Area | null>(null);
  const [ruler, setRuler] = useState<{ on: boolean; from: Point | null; to: Point | null }>({ on: false, from: null, to: null });
  const [toast, setToast] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [recordMode, setRecordMode] = useState(false);
  // Area drags (a click still takes a window); Window only picks windows.
  const [pick, setPick] = useState<"area" | "window">("area");
  const gesture = useRef<Gesture>({ kind: "none" });
  const toolbarRef = useRef<HTMLDivElement>(null);
  const shift = useRef(false);
  const focused = useRef(false);

  // CSS pixels to still pixels.
  // The window can still be 0 wide when the page first draws (Wayland
  // sizes it after mapping), so its width is followed, not read once.
  const [viewportWidth, setViewportWidth] = useState(window.innerWidth);
  useEffect(() => {
    const resized = () => setViewportWidth(window.innerWidth);
    window.addEventListener("resize", resized);
    resized();
    return () => window.removeEventListener("resize", resized);
  }, []);
  const ratio = info && viewportWidth > 0 ? info.width / viewportWidth : 1;
  const toStill = useCallback((clientX: number, clientY: number): Point => ({ x: Math.floor(clientX * ratio), y: Math.floor(clientY * ratio) }), [ratio]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      const loaded = await capturesApi.overlayInfo();
      if (!loaded || cancelled) return;
      const buffer = await capturesApi.overlayStill();
      const data = new Uint8ClampedArray(buffer);
      pixels.current = data;
      const canvas = stillRef.current!;
      canvas.width = loaded.width;
      canvas.height = loaded.height;
      canvas.getContext("2d")!.putImageData(new ImageData(data, loaded.width, loaded.height), 0, 0);
      setInfo(loaded);
      setRecordMode(loaded.record && loaded.recordAvailable);
      await capturesApi.overlayReady();
    })().catch(() => capturesApi.overlayCancel());
    return () => {
      cancelled = true;
    };
  }, []);

  const showToast = useCallback((text: string) => {
    setToast(text);
    window.setTimeout(() => setToast((current) => (current === text ? null : current)), 1600);
  }, []);

  const finish = useCallback(
    async (taken: Area, action: OverlayAction | "scroll") => {
      if (busy || taken.width < 1 || taken.height < 1) return;
      // Started as a scrolling capture: the default is to start it.
      const scrolling = action === "scroll" || (action === "default" && info?.scrolling);
      if (scrolling && !info?.scrollingAvailable) {
        showToast(t("Not available on Wayland"));
        return;
      }
      setBusy(true);
      try {
        if (scrolling) await capturesApi.scrollStart(taken);
        else await capturesApi.overlayFinish(taken, recordMode && action === "default" ? "record" : (action as OverlayAction));
      } catch {
        capturesApi.overlayCancel();
      }
    },
    [busy, info, recordMode, showToast, t],
  );

  const fullScreen = useCallback(() => info && finish({ x: 0, y: 0, width: info.width, height: info.height }, "default"), [info, finish]);

  const hoveredWindow = useCallback(
    (point: Point | null) => {
      if (!info?.windowMode || !point) return null;
      return info.windows.find((frame) => inside(point, frame)) ?? null;
    },
    [info],
  );

  const handleAt = useCallback(
    (point: Point, current: Area): Handle | null => {
      const slop = 6 * ratio;
      const xs: Record<string, number> = { w: current.x, e: current.x + current.width, c: current.x + current.width / 2 };
      const ys: Record<string, number> = { n: current.y, s: current.y + current.height, c: current.y + current.height / 2 };
      const handles: [Handle, number, number][] = [
        ["nw", xs.w, ys.n],
        ["n", xs.c, ys.n],
        ["ne", xs.e, ys.n],
        ["e", xs.e, ys.c],
        ["se", xs.e, ys.s],
        ["s", xs.c, ys.s],
        ["sw", xs.w, ys.s],
        ["w", xs.w, ys.c],
      ];
      return handles.find(([, x, y]) => Math.abs(point.x - x) <= slop && Math.abs(point.y - y) <= slop)?.[0] ?? null;
    },
    [ratio],
  );

  // Marks: the dimming, the area or the window under the pointer, the ruler.
  // Drawn once a frame, and only when one of these changes: the pointer
  // moving over the same window changes nothing. Every move renders, so the
  // gesture and the window's size and scale are read here.
  const shown = area ?? (gesture.current.kind === "none" && !ruler.on ? hoveredWindow(cursor) : null);
  const withHandles = area !== null && gesture.current.kind !== "drawing";
  const scale = window.devicePixelRatio || 1;
  const viewWidth = window.innerWidth;
  const viewHeight = window.innerHeight;
  const drawMarks = useRef(() => {});
  const marksFrame = useRef(0);
  drawMarks.current = () => {
    const canvas = marksRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx || !info) return;
    const k = (scale * viewWidth) / info.width;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, canvas.width, canvas.height);
    ctx.setLineDash([]);
    ctx.setTransform(k, 0, 0, k, 0, 0);
    ctx.fillStyle = "rgba(0, 0, 0, 0.42)";
    ctx.beginPath();
    ctx.rect(0, 0, info.width, info.height);
    if (shown) ctx.rect(shown.x + shown.width, shown.y, -shown.width, shown.height);
    ctx.fill("evenodd");
    const line = 1 / k;
    if (shown) {
      ctx.strokeStyle = area ? "#ffffff" : "#3b82f6";
      ctx.lineWidth = (area ? 1 : 3) * line;
      ctx.strokeRect(shown.x + ctx.lineWidth / 2, shown.y + ctx.lineWidth / 2, shown.width - ctx.lineWidth, shown.height - ctx.lineWidth);
      if (area && withHandles) {
        ctx.fillStyle = "#ffffff";
        const size = 7 * line;
        for (const [x, y] of [
          [area.x, area.y],
          [area.x + area.width / 2, area.y],
          [area.x + area.width, area.y],
          [area.x + area.width, area.y + area.height / 2],
          [area.x + area.width, area.y + area.height],
          [area.x + area.width / 2, area.y + area.height],
          [area.x, area.y + area.height],
          [area.x, area.y + area.height / 2],
        ]) {
          ctx.fillRect(x - size / 2, y - size / 2, size, size);
        }
      }
    }
    if (ruler.from && ruler.to) {
      ctx.strokeStyle = "#ffcc00";
      ctx.lineWidth = 2 * line;
      ctx.beginPath();
      ctx.moveTo(ruler.from.x + 0.5, ruler.from.y + 0.5);
      ctx.lineTo(ruler.to.x + 0.5, ruler.to.y + 0.5);
      ctx.stroke();
      ctx.setLineDash([4 * line, 4 * line]);
      ctx.lineWidth = line;
      ctx.strokeRect(Math.min(ruler.from.x, ruler.to.x), Math.min(ruler.from.y, ruler.to.y), Math.abs(ruler.to.x - ruler.from.x), Math.abs(ruler.to.y - ruler.from.y));
    }
  };
  useEffect(() => {
    const canvas = marksRef.current;
    if (!canvas || !info) return;
    // At another size it's empty: drawn now, not with the next frame (the
    // window is only shown once the first ones are there).
    if (sizeCanvas(canvas, Math.round(viewWidth * scale), Math.round(viewHeight * scale))) {
      drawMarks.current();
      return;
    }
    if (marksFrame.current) return;
    marksFrame.current = requestAnimationFrame(() => {
      marksFrame.current = 0;
      drawMarks.current();
    });
  }, [info, shown, withHandles, ruler, scale, viewWidth, viewHeight]);
  useEffect(
    () => () => {
      cancelAnimationFrame(marksFrame.current);
      marksFrame.current = 0;
    },
    [],
  );

  // The magnifier: 11 x 11 still pixels at 8x, the middle one outlined.
  useEffect(() => {
    const canvas = magnifierRef.current;
    const still = stillRef.current;
    if (!canvas || !still || !cursor || !info) return;
    const size = MAGNIFIER_GRID * MAGNIFIER_ZOOM;
    sizeCanvas(canvas, Math.floor(size * scale), Math.floor(size * scale));
    canvas.style.width = `${size}px`;
    canvas.style.height = `${size}px`;
    const ctx = canvas.getContext("2d")!;
    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    ctx.imageSmoothingEnabled = false;
    ctx.fillStyle = "#000";
    ctx.fillRect(0, 0, size, size);
    const half = Math.floor(MAGNIFIER_GRID / 2);
    ctx.drawImage(still, cursor.x - half, cursor.y - half, MAGNIFIER_GRID, MAGNIFIER_GRID, 0, 0, size, size);
    ctx.strokeStyle = "rgba(255, 255, 255, 0.15)";
    ctx.lineWidth = 1;
    for (let at = 1; at < MAGNIFIER_GRID; at++) {
      ctx.beginPath();
      ctx.moveTo(at * MAGNIFIER_ZOOM + 0.5, 0);
      ctx.lineTo(at * MAGNIFIER_ZOOM + 0.5, size);
      ctx.moveTo(0, at * MAGNIFIER_ZOOM + 0.5);
      ctx.lineTo(size, at * MAGNIFIER_ZOOM + 0.5);
      ctx.stroke();
    }
    ctx.strokeStyle = "#ffffff";
    ctx.strokeRect(half * MAGNIFIER_ZOOM + 0.5, half * MAGNIFIER_ZOOM + 0.5, MAGNIFIER_ZOOM - 1, MAGNIFIER_ZOOM - 1);
  }, [cursor, info, scale]);

  const colorAt = (point: Point | null) => {
    if (!point || !info || !pixels.current || point.x < 0 || point.y < 0 || point.x >= info.width || point.y >= info.height) return null;
    const at = (point.y * info.width + point.x) * 4;
    const data = pixels.current;
    return `#${hex(data[at])}${hex(data[at + 1])}${hex(data[at + 2])}`;
  };

  const onPointerDown = (event: React.PointerEvent) => {
    if (!info || busy || event.button !== 0 || (event.target as HTMLElement).closest(".overlay-toolbar")) return;
    (event.target as HTMLElement).setPointerCapture?.(event.pointerId);
    const point = toStill(event.clientX, event.clientY);
    if (ruler.on) {
      gesture.current = { kind: "ruler", from: point };
      setRuler({ on: true, from: point, to: point });
      return;
    }
    if (area) {
      const handle = handleAt(point, area);
      if (handle) {
        gesture.current = { kind: "resizing", handle, area };
        return;
      }
      if (inside(point, area)) {
        gesture.current = { kind: "moving", start: point, area };
        return;
      }
    }
    gesture.current = { kind: "drawing", anchor: point, start: { x: event.clientX, y: event.clientY }, moved: false, space: null };
  };

  const onPointerMove = (event: React.PointerEvent) => {
    if (!info) return;
    if (!focused.current) {
      focused.current = true;
      capturesApi.overlayFocus();
    }
    shift.current = event.shiftKey;
    const point = toStill(event.clientX, event.clientY);
    setCursor(point);
    const current = gesture.current;
    switch (current.kind) {
      case "drawing": {
        if (pick === "window") return;
        if (!current.moved && Math.hypot(event.clientX - current.start.x, event.clientY - current.start.y) < CLICK_SLOP) return;
        current.moved = true;
        if (current.space) {
          // Space held: the area moves with the pointer.
          const dx = point.x - current.space.x;
          const dy = point.y - current.space.y;
          current.anchor = { x: current.anchor.x + dx, y: current.anchor.y + dy };
          current.space = point;
          setArea((previous) => (previous ? clampArea({ ...previous, x: previous.x + dx, y: previous.y + dy }, info.width, info.height) : previous));
          return;
        }
        setArea(clampArea(normalized(current.anchor, point, event.shiftKey), info.width, info.height));
        return;
      }
      case "moving":
        setArea(clampArea({ ...current.area, x: current.area.x + point.x - current.start.x, y: current.area.y + point.y - current.start.y }, info.width, info.height));
        return;
      case "resizing": {
        const { area: before, handle } = current;
        let left = before.x;
        let top = before.y;
        let right = before.x + before.width;
        let bottom = before.y + before.height;
        if (handle.includes("w")) left = point.x;
        if (handle.includes("e")) right = point.x;
        if (handle.includes("n")) top = point.y;
        if (handle.includes("s")) bottom = point.y;
        setArea(clampArea(normalized({ x: left, y: top }, { x: right, y: bottom }, false), info.width, info.height));
        return;
      }
      case "ruler":
        setRuler({ on: true, from: current.from, to: point });
        return;
      default:
    }
  };

  const onPointerUp = (event: React.PointerEvent) => {
    const current = gesture.current;
    gesture.current = { kind: "none" };
    if (current.kind === "drawing" && !current.moved) {
      // A click: the window under the pointer, at once with the default.
      const frame = hoveredWindow(toStill(event.clientX, event.clientY));
      if (frame) finish(frame, "default");
      else setArea(null);
    }
    setCursor(toStill(event.clientX, event.clientY));
  };

  const onDoubleClick = (event: React.MouseEvent) => {
    if (area && inside(toStill(event.clientX, event.clientY), area)) finish(area, "default");
  };

  useEffect(() => {
    const onKeyDown = async (event: KeyboardEvent) => {
      if (!info || busy) return;
      shift.current = event.shiftKey;
      const key = event.key;
      if (key === "Escape") {
        event.preventDefault();
        if (ruler.on) setRuler({ on: false, from: null, to: null });
        else capturesApi.overlayCancel();
        return;
      }
      if (key === " ") {
        event.preventDefault();
        const current = gesture.current;
        if (current.kind === "drawing" && !current.space && cursor) current.space = cursor;
        return;
      }
      if (key === "Enter") {
        event.preventDefault();
        if (area) finish(area, "default");
        else fullScreen();
        return;
      }
      if (key.startsWith("Arrow") && area) {
        event.preventDefault();
        const step = event.shiftKey ? 10 : 1;
        const dx = key === "ArrowLeft" ? -step : key === "ArrowRight" ? step : 0;
        const dy = key === "ArrowUp" ? -step : key === "ArrowDown" ? step : 0;
        setArea(clampArea({ ...area, x: area.x + dx, y: area.y + dy }, info.width, info.height));
        return;
      }
      if (event.ctrlKey || event.altKey || event.metaKey) return;
      switch (key.toLowerCase()) {
        case "f":
          fullScreen();
          break;
        case "r":
          if (info.lastArea) finish(info.lastArea, "default");
          else if (!(await capturesApi.overlayRepeat())) showToast(t("No earlier area yet"));
          break;
        case "c": {
          if (!cursor) break;
          const copied = await capturesApi.overlayColor(cursor.x, cursor.y);
          if (copied) showToast(t("Copied {0}", copied));
          break;
        }
        case "m":
          setRuler((current) => ({ on: !current.on, from: null, to: null }));
          setArea(null);
          break;
        case "v":
          if (info.recordAvailable) setRecordMode((current) => !current);
          break;
        case "s":
          if (recordMode) break;
          if (area) finish(area, "scroll");
          else showToast(t("Select the area to scroll first."));
          break;
        default:
      }
    };
    const onKeyUp = (event: KeyboardEvent) => {
      shift.current = event.shiftKey;
      if (event.key === " " && gesture.current.kind === "drawing") gesture.current.space = null;
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [info, busy, area, cursor, ruler.on, recordMode, finish, fullScreen, showToast, t]);

  const css = (value: number) => value / ratio;
  const color = colorAt(cursor);
  const drawing = gesture.current.kind === "drawing" || gesture.current.kind === "resizing";
  const selected = area && !drawing && area.width > 0 && area.height > 0 && !busy;
  // While steps are being taken, Enter adds the capture as the next step.
  const steps = info?.steps ?? false;
  const defaultAction = steps ? "addStep" : (info?.afterCapture ?? "upload");

  // The toolbar goes under the area, or above it near the bottom.
  const toolbarStyle = (() => {
    if (!area) return {};
    const below = css(area.y + area.height) + 8;
    const top = below + 48 > window.innerHeight ? Math.max(8, css(area.y) - 52) : below;
    const width = toolbarRef.current?.offsetWidth ?? 640;
    const left = Math.min(Math.max(8, css(area.x)), Math.max(8, window.innerWidth - width - 8));
    return { left, top };
  })();

  // The magnifier sits beside the pointer, flipped near the edges.
  const magnifierStyle = (() => {
    if (!cursor) return { display: "none" };
    const x = css(cursor.x);
    const y = css(cursor.y);
    const width = MAGNIFIER_GRID * MAGNIFIER_ZOOM + 8;
    const height = width + 40;
    return {
      left: x + 24 + width > window.innerWidth ? x - 24 - width : x + 24,
      top: y + 24 + height > window.innerHeight ? y - 24 - height : y + 24,
    };
  })();

  const rulerText = ruler.from && ruler.to
    ? (() => {
        const width = Math.abs(ruler.to.x - ruler.from.x);
        const height = Math.abs(ruler.to.y - ruler.from.y);
        return t("{0} × {1} px, length {2} px", width, height, Math.round(Math.hypot(width, height)));
      })()
    : null;

  // Area / Window / Screen, in the toolbar and, before anything is
  // picked, on its own above the keys.
  const modeSwitch = (
    <span className="overlay-modes" role="radiogroup" aria-label={t("Capture")}>
      <Button
        appearance="subtle"
        role="radio"
        aria-checked={pick === "area"}
        className={pick === "area" ? "overlay-mode-on" : undefined}
        icon={<CropRegular />}
        onClick={() => setPick("area")}
      >
        {t("Area")}
      </Button>
      {info?.windowMode && (
        <Button
          appearance="subtle"
          role="radio"
          aria-checked={pick === "window"}
          className={pick === "window" ? "overlay-mode-on" : undefined}
          icon={<WindowRegular />}
          onClick={() => {
            setArea(null);
            setPick("window");
          }}
        >
          {t("Window")}
        </Button>
      )}
      <Tooltip content={t("Full screen")} relationship="description">
        <Button appearance="subtle" role="radio" aria-checked={false} icon={<DesktopRegular />} onClick={() => fullScreen()}>
          {t("Screen")}
        </Button>
      </Tooltip>
    </span>
  );

  // Labelled buttons; `tooltip` adds the key or a longer name.
  const button = (action: OverlayAction | "scroll", label: string, icon: React.ReactElement, primary: boolean, tooltip?: string) => (
    <Tooltip content={tooltip ?? label} relationship="description" key={action}>
      <Button appearance={primary ? "primary" : "subtle"} icon={icon} onClick={() => area && finish(area, action)}>
        {label}
      </Button>
    </Tooltip>
  );

  return (
    <div
      className="overlay-root"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      onDoubleClick={onDoubleClick}
      onPointerLeave={() => setCursor(null)}
    >
      <canvas ref={stillRef} className="overlay-still" />
      <canvas ref={marksRef} className="overlay-marks" />
      {area && (drawing || selected) && (
        <div className="overlay-label overlay-size" style={{ left: css(area.x), top: Math.max(0, css(area.y) - 30) }}>
          {area.width} × {area.height}
        </div>
      )}
      {rulerText && ruler.to && (
        <div className="overlay-label" style={{ left: css(ruler.to.x) + 12, top: css(ruler.to.y) + 12 }}>
          {rulerText}
        </div>
      )}
      {selected && (
        <div ref={toolbarRef} className="overlay-toolbar" style={toolbarStyle} onPointerDown={(event) => event.stopPropagation()}>
          {!info?.scrolling && (
            <>
              {modeSwitch}
              <span className="overlay-divider" />
            </>
          )}
          {recordMode ? (
            <>
              {button("record", t("Record"), <RecordRegular />, true)}
              <RecordingOptionsMenu />
              <Tooltip content={t("Screenshot")} relationship="label">
                <Button appearance="subtle" icon={<CameraRegular />} onClick={() => setRecordMode(false)} aria-label={t("Screenshot")} />
              </Tooltip>
            </>
          ) : info?.scrolling ? (
            button("scroll", t("Scrolling Capture"), <ArrowAutofitHeightRegular />, true)
          ) : (
            <>
              {info?.recordAvailable && !steps && (
                <Tooltip content={t("Record screen")} relationship="label">
                  <Button appearance="subtle" icon={<RecordRegular />} onClick={() => setRecordMode(true)} aria-label={t("Record screen")} />
                </Tooltip>
              )}
              <span className="overlay-divider" />
              {!steps && button("steps", t("Steps"), <TextNumberListLtrRegular />, false)}
              {info?.scrollingAvailable
                ? button("scroll", t("Scroll"), <ArrowAutofitHeightRegular />, false, t("Scrolling Capture (S)"))
                : (
                  <Tooltip content={t("Scrolling Capture (Not available on Wayland)")} relationship="description">
                    <Button appearance="subtle" icon={<ArrowAutofitHeightRegular />} disabled>
                      {t("Scroll")}
                    </Button>
                  </Tooltip>
                )}
              {button("pin", t("Pin"), <PinRegular />, false)}
              {button("save", t("Save"), <SaveRegular />, false, t("Save…"))}
              {button("copy", t("Copy"), <CopyRegular />, false)}
              {button("edit", t("Edit"), <EditRegular />, defaultAction === "editor")}
              {defaultAction === "quickAccess" && button("quickAccess", t("Done"), <CheckmarkRegular />, true)}
              {steps && button("addStep", t("Add to Steps"), <TextNumberListLtrRegular />, true)}
              {button("upload", t("Upload"), <ArrowUploadRegular />, defaultAction === "upload")}
            </>
          )}
          <Tooltip content={t("Cancel")} relationship="label">
            <Button appearance="subtle" icon={<DismissRegular />} onClick={() => capturesApi.overlayCancel()} aria-label={t("Cancel")} />
          </Tooltip>
        </div>
      )}
      {cursor && !selected && (
        <div className="overlay-magnifier" style={magnifierStyle}>
          <canvas ref={magnifierRef} />
          <div className="overlay-magnifier-text">
            {color && <span className="swatch" style={{ background: color }} />}
            {color ? `${color} · ` : ""}
            {cursor.x}, {cursor.y}
          </div>
          {color && <div className="overlay-magnifier-hint">{t("C copies the color")}</div>}
        </div>
      )}
      {!area && !drawing && !busy && !ruler.on && !info?.scrolling && (
        <div className="overlay-toolbar overlay-mode-strip" onPointerDown={(event) => event.stopPropagation()}>
          {modeSwitch}
        </div>
      )}
      {pick === "window" && !area && !toast && !ruler.on && !recordMode && <div className="overlay-toast">{t("Click a window to capture it.")}</div>}
      {toast && <div className="overlay-toast">{toast}</div>}
      {!recordMode && !drawing && !(selected && "top" in toolbarStyle && (toolbarStyle.top ?? 0) > window.innerHeight - 120) && (
        <div className="overlay-keys">
          {(
            [
              ["Space", t("Move")],
              ["⇧", t("Square")],
              ["F", t("Full screen")],
              ["C", t("Copy color")],
              ["M", t("Measure")],
              ["Esc", t("Cancel")],
            ] as const
          ).map(([key, label]) => (
            <span key={key}>
              <kbd>{key}</kbd>
              {label}
            </span>
          ))}
        </div>
      )}
      {ruler.on && !ruler.from && <div className="overlay-toast">{t("Ruler: drag to measure. M to leave.")}</div>}
      {info?.scrolling && !area && !toast && !ruler.on && <div className="overlay-toast">{t("Select the area to scroll, then press Enter.")}</div>}
      {recordMode && !area && !toast && !ruler.on && (
        <div className="overlay-toast">
          {info?.windowMode
            ? t("Screen recording: pick an area or a window, or press F for the whole screen. V for a screenshot.")
            : t("Screen recording: pick an area, or press F for the whole screen. V for a screenshot.")}
        </div>
      )}
    </div>
  );
}

/** Record mode's Options: the format, the frame rate, the sound, the
 * cursor and what's drawn into the recording (the same settings as
 * Settings > Screen Recording). */
function RecordingOptionsMenu() {
  const { t } = useI18n();
  const { options, change } = useRecordingOptions();
  const cameras = useCameras();
  const keystrokes = useKeystrokesToggle(options, change);
  if (!options) return null;
  const { settings, capabilities, microphones } = options;
  const gif = settings.format === "gif";
  const checked = {
    format: [settings.format],
    frameRate: [String(settings.frameRate)],
    microphone: [gif ? "" : (settings.microphone ?? "")],
    webcam: [settings.webcam ?? ""],
    toggles: [
      settings.systemAudio && !gif ? "systemAudio" : "",
      settings.showsCursor ? "showsCursor" : "",
      settings.showClicks ? "showClicks" : "",
      settings.highlightCursor ? "highlightCursor" : "",
      settings.showKeystrokes ? "showKeystrokes" : "",
    ].filter(Boolean),
  };
  return (
    <>
    {keystrokes.dialog}
    <Menu
      checkedValues={checked}
      onCheckedValueChange={(_, data) => {
        if (data.name === "format") change({ format: data.checkedItems[0] as typeof settings.format });
        else if (data.name === "frameRate") change({ frameRate: Number(data.checkedItems[0]) });
        else if (data.name === "microphone") change({ microphone: data.checkedItems[0] || null });
        else if (data.name === "webcam") change({ webcam: data.checkedItems[0] || null });
        else if (data.name === "toggles") {
          const on = (name: string) => data.checkedItems.includes(name);
          change({ systemAudio: gif ? settings.systemAudio : on("systemAudio"), showsCursor: on("showsCursor"), showClicks: on("showClicks"), highlightCursor: on("highlightCursor") });
          if (on("showKeystrokes") !== settings.showKeystrokes) keystrokes.request(on("showKeystrokes"));
        }
      }}
    >
      <MenuTrigger disableButtonEnhancement>
        <Tooltip content={t("Options")} relationship="label">
          <Button appearance="subtle" icon={<OptionsRegular />} aria-label={t("Options")} />
        </Tooltip>
      </MenuTrigger>
      <MenuPopover>
        <MenuList>
          <MenuGroupHeader>{t("Format")}</MenuGroupHeader>
          <MenuItemRadio name="format" value="video">
            {t("Video (MP4)")}
          </MenuItemRadio>
          <MenuItemRadio name="format" value="gif">
            GIF
          </MenuItemRadio>
          <MenuGroupHeader>{t("Frame rate")}</MenuGroupHeader>
          {capabilities.frameRates.map((rate) => (
            <MenuItemRadio key={rate} name="frameRate" value={String(rate)}>
              {t("{0} fps", rate)}
            </MenuItemRadio>
          ))}
          <MenuGroupHeader>{t("Microphone")}</MenuGroupHeader>
          <MenuItemRadio name="microphone" value="">
            {t("Off")}
          </MenuItemRadio>
          {microphones.map((microphone) => (
            <MenuItemRadio key={microphone.id} name="microphone" value={microphone.id} disabled={gif}>
              {microphone.name}
            </MenuItemRadio>
          ))}
          <MenuGroupHeader>{t("Webcam")}</MenuGroupHeader>
          <MenuItemRadio name="webcam" value="">
            {t("Off")}
          </MenuItemRadio>
          {cameras.map((camera) => (
            <MenuItemRadio key={camera} name="webcam" value={camera}>
              {camera}
            </MenuItemRadio>
          ))}
          <MenuGroupHeader>{t("Options")}</MenuGroupHeader>
          <MenuItemCheckbox name="toggles" value="systemAudio" disabled={gif}>
            {t("System Audio")}
          </MenuItemCheckbox>
          <MenuItemCheckbox name="toggles" value="showsCursor">
            {t("Show the Cursor")}
          </MenuItemCheckbox>
          {capabilities.inputEvents && (
            <>
              <MenuItemCheckbox name="toggles" value="showClicks">
                {t("Show Clicks")}
              </MenuItemCheckbox>
              <MenuItemCheckbox name="toggles" value="highlightCursor">
                {t("Highlight the Cursor")}
              </MenuItemCheckbox>
              <MenuItemCheckbox name="toggles" value="showKeystrokes">
                {t("Show Keystrokes")}
              </MenuItemCheckbox>
            </>
          )}
        </MenuList>
      </MenuPopover>
    </Menu>
    </>
  );
}
