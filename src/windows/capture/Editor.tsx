// The capture editor (the Mac repo's docs/capture-editor.md, "Editor"):
// the original image with items drawn over it, kept as a document
// (src/lib/captureDocument.ts) so a capture can be edited again. The view
// is the export itself (src/lib/captureRender.ts), so blur and pixelate
// look as they will; while the Crop tool is on, the whole image shows with
// the crop over it. Every coordinate in the document is an image pixel.

import {
  Button,
  Dialog,
  DialogActions,
  DialogBody,
  DialogContent,
  DialogSurface,
  DialogTitle,
  Label,
  MessageBar,
  MessageBarBody,
  Select,
  Slider,
  Switch,
  Text,
  ToggleButton,
  Tooltip,
} from "@fluentui/react-components";
import {
  ArrowDownRegular,
  ArrowRedoRegular,
  ArrowSyncRegular,
  ArrowUndoRegular,
  ArrowUpRegular,
  ArrowUpRightRegular,
  ArrowUploadRegular,
  BlurRegular,
  CircleRegular,
  CopyAddRegular,
  CopyRegular,
  CropRegular,
  CursorRegular,
  DeleteRegular,
  EmojiRegular,
  GridRegular,
  HighlightRegular,
  LineHorizontal1Regular,
  NumberCircle1Regular,
  PenRegular,
  PinRegular,
  RectangleLandscapeRegular,
  SaveRegular,
  SplitVerticalRegular,
  TextTRegular,
  ZoomInRegular,
  ZoomOutRegular,
} from "@fluentui/react-icons";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import {
  ASPECTS,
  canvasOf,
  DEFAULT_BORDER,
  DEFAULT_SHADOW,
  gridGuides,
  layerSources,
  MAX_BORDER,
  clampToImage,
  COLORS,
  contentRect,
  defaultBackdrop,
  deleteItem,
  dragRect,
  DEFAULT_COLOR,
  FONT_SIZES,
  GRADIENTS,
  highlightStyle,
  hitTest,
  ID_LETTERS,
  isDrawn,
  isoDate,
  isReadOnly,
  itemBounds,
  lineHeight,
  moveItem,
  newDocument,
  newItemId,
  nextStepNumber,
  normalized,
  parseDocument,
  renumberSteps,
  snapAngle,
  STAMP_GLYPHS,
  STAMP_SYMBOLS,
  textPadding,
  WIDTHS,
  type Aspect,
  type BackdropKind,
  type CaptureDocument,
  type Item,
  type ItemType,
  type Point,
  type StampSymbol,
} from "../../lib/captureDocument";
import CombineDialog from "../../components/CombineDialog";
import { CaptureView, exportBody, exportPng, FONT_FAMILY, measureLine, type Layers } from "../../lib/captureRender";
import { capturesApi, imageUrl, routeParams, type CombineSource, type EditorAction, type EditorLoad } from "../../lib/captures";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useI18n } from "../../lib/i18n";

type Tool = "select" | "arrow" | "line" | "rect" | "ellipse" | "pen" | "text" | "highlight" | "step" | "blur" | "pixelate" | "crop" | "stamp";

const TOOL_KEYS: Record<string, Tool> = {
  v: "select",
  a: "arrow",
  l: "line",
  r: "rect",
  o: "ellipse",
  p: "pen",
  t: "text",
  h: "highlight",
  n: "step",
  b: "blur",
  x: "pixelate",
  c: "crop",
  s: "stamp",
};

type Box = { x: number; y: number; width: number; height: number };
type Corner = "nw" | "ne" | "se" | "sw";

type Gesture =
  | { kind: "none" }
  | { kind: "draw"; start: Point; item: Item }
  | { kind: "move"; start: Point; before: Item; moved: boolean }
  | { kind: "resize"; corner: Corner | "from" | "to"; before: Item }
  | { kind: "crop"; start: Point; before: Box | null; mode: "new" | "move" | Corner }
  | { kind: "guide"; axis: "x" | "y"; index: number };

/** Split's guides, in export pixels: the inner lines. */
interface Guides {
  xs: number[];
  ys: number[];
}

interface History {
  past: CaptureDocument[];
  present: CaptureDocument;
  future: CaptureDocument[];
  /** The last change's key and time: slider drags make one undo step. */
  coalesce: { key: string; at: number } | null;
}

interface TextEdit {
  id: string;
  x: number;
  y: number;
  text: string;
  isNew: boolean;
}

const ZOOMS = [0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1, 1.25, 1.5, 2, 3, 4, 6, 8];

function corners(box: Box): [Corner, number, number][] {
  return [
    ["nw", box.x, box.y],
    ["ne", box.x + box.width, box.y],
    ["se", box.x + box.width, box.y + box.height],
    ["sw", box.x, box.y + box.height],
  ];
}

function resizeBox(box: Box, corner: Corner, point: Point): Box {
  let left = box.x;
  let top = box.y;
  let right = box.x + box.width;
  let bottom = box.y + box.height;
  if (corner === "nw" || corner === "sw") left = point[0];
  if (corner === "ne" || corner === "se") right = point[0];
  if (corner === "nw" || corner === "ne") top = point[1];
  if (corner === "sw" || corner === "se") bottom = point[1];
  return normalized({ x: left, y: top, width: right - left, height: bottom - top });
}

export default function Editor() {
  const { t } = useI18n();
  const params = useMemo(() => routeParams(), []);
  const captureId = params.get("capture") ?? "";
  const [load, setLoad] = useState<EditorLoad | null>(null);
  const [image, setImage] = useState<HTMLImageElement | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [history, setHistory] = useState<History | null>(null);
  const [saved, setSaved] = useState<CaptureDocument | null>(null);
  const [tool, setTool] = useState<Tool>("arrow");
  const [color, setColor] = useState(DEFAULT_COLOR);
  const [width, setWidth] = useState(4);
  const [fill, setFill] = useState(false);
  const [fontSize, setFontSize] = useState(32);
  const [textBackground, setTextBackground] = useState(false);
  const [stamp, setStamp] = useState<StampSymbol>("check");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draft, setDraft] = useState<Item | null>(null);
  const [draftCrop, setDraftCrop] = useState<Box | null>(null);
  const [textEdit, setTextEdit] = useState<TextEdit | null>(null);
  const [zoom, setZoom] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  const [layers, setLayers] = useState<Layers>(() => new Map());
  const [guides, setGuides] = useState<Guides | null>(null);
  const [grid, setGrid] = useState({ rows: 1, columns: 2 });
  const [dropped, setDropped] = useState<CombineSource[] | null>(null);
  const [dropping, setDropping] = useState(false);
  const gesture = useRef<Gesture>({ kind: "none" });
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const [picture] = useState(() => new CaptureView());
  const stageRef = useRef<HTMLDivElement>(null);
  const textRef = useRef<HTMLTextAreaElement>(null);
  const closing = useRef(false);

  const doc = history?.present ?? null;
  const readOnly = !!doc && isReadOnly(doc);
  const dirty = !!doc && !!saved && doc !== saved;
  const cropping = tool === "crop" && !readOnly;

  // Load the capture: its original image and its document, if edited.
  useEffect(() => {
    (async () => {
      const loaded = await capturesApi.editorLoad(captureId, params.get("record"));
      const bytes = await capturesApi.editorOriginal(captureId);
      const element = new Image();
      element.src = imageUrl(bytes);
      await element.decode();
      const document = parseDocument(loaded.document) ?? newDocument(loaded.width, loaded.height, 1);
      setLoad(loaded);
      setImage(element);
      setHistory({ past: [], present: document, future: [], coalesce: null });
      setSaved(document);
      if (isReadOnly(document)) setTool("select");
    })().catch((reason) => setError(String(reason)));
  }, [captureId, params]);

  // Combine's layers: each image item's file, loaded once.
  const sources = useMemo(() => (history ? layerSources(history.present).join("\n") : ""), [history]);
  useEffect(() => {
    const missing = sources.split("\n").filter((src) => src && !layers.has(src));
    if (missing.length === 0) return;
    let cancelled = false;
    Promise.all(
      missing.map(async (src) => {
        const element = new Image();
        element.src = imageUrl(await capturesApi.editorLayer(captureId, src));
        await element.decode();
        return [src, element] as const;
      }),
    )
      .then((loaded) => !cancelled && setLayers((current) => new Map([...current, ...loaded])))
      .catch((reason) => !cancelled && setError(String(reason)));
    return () => {
      cancelled = true;
    };
  }, [sources, layers, captureId]);

  const commit = useCallback((change: (document: CaptureDocument) => CaptureDocument, key?: string) => {
    setHistory((current) => {
      if (!current || isReadOnly(current.present)) return current;
      const next = change(current.present);
      if (next === current.present) return current;
      const now = Date.now();
      if (key && current.coalesce?.key === key && now - current.coalesce.at < 1500) {
        return { ...current, present: next, coalesce: { key, at: now } };
      }
      return { past: [...current.past, current.present], present: next, future: [], coalesce: key ? { key, at: now } : null };
    });
  }, []);

  const undo = useCallback(() => {
    setHistory((current) => {
      if (!current || current.past.length === 0) return current;
      return { past: current.past.slice(0, -1), present: current.past[current.past.length - 1], future: [current.present, ...current.future], coalesce: null };
    });
    setSelectedId(null);
  }, []);

  const redo = useCallback(() => {
    setHistory((current) => {
      if (!current || current.future.length === 0) return current;
      return { past: [...current.past, current.present], present: current.future[0], future: current.future.slice(1), coalesce: null };
    });
    setSelectedId(null);
  }, []);

  const replaceItem = useCallback((item: Item, key?: string) => commit((document) => ({ ...document, items: document.items.map((existing) => (existing.id === item.id ? item : existing)) }), key), [commit]);

  const selected = doc?.items.find((item) => item.id === selectedId) ?? null;

  // The view: the export, or the whole image while cropping.
  const view = useMemo(() => {
    if (!doc) return null;
    const items = draft ? (doc.items.some((item) => item.id === draft.id) ? doc.items.map((item) => (item.id === draft.id ? draft : item)) : [...doc.items, draft]) : doc.items;
    const shown: CaptureDocument = { ...doc, items, crop: cropping ? null : doc.crop, backdrop: cropping ? null : doc.backdrop };
    const canvas = canvasOf(shown);
    return { shown, canvas, offsetX: canvas.contentX - contentRect(shown).x, offsetY: canvas.contentY - contentRect(shown).y };
  }, [doc, draft, cropping]);

  // Fit the window until the zoom is chosen.
  const fitZoom = useCallback(() => {
    const stage = stageRef.current;
    if (!stage || !view) return 1;
    const fit = Math.min((stage.clientWidth - 48) / view.canvas.width, (stage.clientHeight - 48) / view.canvas.height);
    return Math.max(0.05, Math.min(1, fit));
  }, [view]);
  const [fit, setFit] = useState(1);
  useEffect(() => {
    const update = () => setFit(fitZoom());
    update();
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [fitZoom]);
  const scale = zoom ?? fit;

  // Draw.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas || !view || !image || !doc) return;
    const ratio = window.devicePixelRatio || 1;
    const cssWidth = view.canvas.width * scale;
    const cssHeight = view.canvas.height * scale;
    const pixelWidth = Math.max(1, Math.round(cssWidth * ratio));
    const pixelHeight = Math.max(1, Math.round(cssHeight * ratio));
    if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
    if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
    canvas.style.width = `${cssWidth}px`;
    canvas.style.height = `${cssHeight}px`;
    const frame = requestAnimationFrame(() => {
      const ctx = canvas.getContext("2d")!;
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.clearRect(0, 0, canvas.width, canvas.height);
      picture.draw(ctx, view.shown, image, textEdit?.id, layers);
      const k = scale * ratio;
      if (guides) {
        // Split's guides over the export.
        ctx.setTransform(k, 0, 0, k, 0, 0);
        ctx.lineWidth = 2 / k;
        ctx.setLineDash([6 / k, 4 / k]);
        for (const [axis, lines] of [["x", guides.xs], ["y", guides.ys]] as const) {
          for (const at of lines) {
            ctx.beginPath();
            if (axis === "x") {
              ctx.moveTo(at, 0);
              ctx.lineTo(at, view.canvas.height);
            } else {
              ctx.moveTo(0, at);
              ctx.lineTo(view.canvas.width, at);
            }
            ctx.strokeStyle = "#ffffff";
            ctx.lineDashOffset = 0;
            ctx.stroke();
            ctx.strokeStyle = "#0078d4";
            ctx.lineDashOffset = 5 / k;
            ctx.stroke();
          }
        }
        ctx.setLineDash([]);
        return;
      }
      ctx.setTransform(k, 0, 0, k, view.offsetX * k, view.offsetY * k);
      const line = 1 / k;
      if (cropping) {
        const crop = draftCrop ?? doc.crop ?? { x: 0, y: 0, width: doc.image.width, height: doc.image.height };
        ctx.fillStyle = "rgba(0, 0, 0, 0.5)";
        ctx.beginPath();
        ctx.rect(0, 0, doc.image.width, doc.image.height);
        ctx.rect(crop.x + crop.width, crop.y, -crop.width, crop.height);
        ctx.fill("evenodd");
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 2 * line;
        ctx.strokeRect(crop.x, crop.y, crop.width, crop.height);
        ctx.fillStyle = "#ffffff";
        for (const [, x, y] of corners(crop)) ctx.fillRect(x - 5 * line, y - 5 * line, 10 * line, 10 * line);
      } else if (selected && !textEdit) {
        const bounds = itemBounds(selected, measureLine);
        if (bounds) {
          ctx.strokeStyle = "#0078d4";
          ctx.lineWidth = line;
          ctx.setLineDash([4 * line, 3 * line]);
          ctx.strokeRect(bounds.x - 3 * line, bounds.y - 3 * line, bounds.width + 6 * line, bounds.height + 6 * line);
          ctx.setLineDash([]);
          ctx.fillStyle = "#ffffff";
          for (const [x, y] of handlePoints(selected)) {
            ctx.fillRect(x - 4 * line, y - 4 * line, 8 * line, 8 * line);
            ctx.strokeRect(x - 4 * line, y - 4 * line, 8 * line, 8 * line);
          }
        }
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [view, image, doc, scale, cropping, draftCrop, selected, textEdit, layers, guides, picture]);

  // Pointer in image pixels.
  const toImage = (event: { clientX: number; clientY: number }): Point => {
    const rect = canvasRef.current!.getBoundingClientRect();
    return [(event.clientX - rect.left) / scale - (view?.offsetX ?? 0), (event.clientY - rect.top) / scale - (view?.offsetY ?? 0)];
  };
  const slop = 6 / scale;

  function handlePoints(item: Item): Point[] {
    if (item.type === "arrow" || item.type === "line") return [item.from, item.to];
    if (item.type === "rect" || item.type === "ellipse" || item.type === "blur" || item.type === "pixelate" || item.type === "image") return corners(normalized(item)).map(([, x, y]) => [x, y]);
    if (item.type === "step" || item.type === "stamp") return [[item.x + item.size / 2, item.y + item.size / 2]];
    return [];
  }

  const handleAt = (item: Item, point: Point): Corner | "from" | "to" | null => {
    const near = (x: number, y: number) => Math.abs(point[0] - x) <= slop * 1.5 && Math.abs(point[1] - y) <= slop * 1.5;
    if (item.type === "arrow" || item.type === "line") {
      if (near(...item.from)) return "from";
      if (near(...item.to)) return "to";
      return null;
    }
    if (item.type === "rect" || item.type === "ellipse" || item.type === "blur" || item.type === "pixelate" || item.type === "image") {
      return corners(normalized(item)).find(([, x, y]) => near(x, y))?.[0] ?? null;
    }
    if ((item.type === "step" || item.type === "stamp") && near(item.x + item.size / 2, item.y + item.size / 2)) return "se";
    return null;
  };

  const strokeColor = color;
  const newItem = (type: ItemType, point: Point): Item => {
    const id = newItemId(doc!.items, ID_LETTERS[type]);
    switch (type) {
      case "arrow":
      case "line":
        return { id, type, from: point, to: point, color: strokeColor, width };
      case "rect":
        return { id, type, x: point[0], y: point[1], width: 0, height: 0, color: strokeColor, fill: fill ? strokeColor : null, cornerRadius: 0, lineWidth: width };
      case "ellipse":
        return { id, type, x: point[0], y: point[1], width: 0, height: 0, color: strokeColor, fill: fill ? strokeColor : null, lineWidth: width };
      case "pen":
        return { id, type, points: [point], color: strokeColor, width };
      case "highlight": {
        const style = highlightStyle(strokeColor, width);
        return { id, type, points: [point], color: style.color, width: style.width };
      }
      case "blur":
      case "pixelate":
        return { id, type, x: point[0], y: point[1], width: 0, height: 0 };
      case "step":
        return { id, type, x: point[0], y: point[1], number: nextStepNumber(doc!.items), color: strokeColor, size: Math.max(24, width * 10) };
      case "stamp":
        return { id, type, x: point[0], y: point[1], size: 64, symbol: stamp };
      default:
        return { id, type: "text", x: point[0], y: point[1], text: "", color: strokeColor, fontSize, background: textBackground ? strokeColor : null };
    }
  };

  const finishText = useCallback(() => {
    setTextEdit((edit) => {
      if (!edit) return null;
      const text = edit.text.replace(/\s+$/, "");
      commit((document) => {
        const existing = document.items.find((item) => item.id === edit.id);
        if (!text) return existing ? deleteItem(document, edit.id) : document;
        if (existing && existing.type === "text") {
          if (existing.text === text) return document;
          return { ...document, items: document.items.map((item) => (item.id === edit.id ? { ...existing, text } : item)) };
        }
        const item: Item = { id: edit.id, type: "text", x: edit.x, y: edit.y, text, color, fontSize, background: textBackground ? color : null };
        return { ...document, items: [...document.items, item] };
      });
      return null;
    });
  }, [commit, color, fontSize, textBackground]);

  const startText = (point: Point, existing?: Item) => {
    if (existing && existing.type === "text") {
      setSelectedId(existing.id);
      setTextEdit({ id: existing.id, x: existing.x, y: existing.y, text: existing.text, isNew: false });
    } else {
      const pad = textPadding(fontSize);
      setTextEdit({ id: newItemId(doc!.items, "t"), x: point[0] - pad, y: point[1] - pad - lineHeight(fontSize) / 2, text: "", isNew: true });
    }
    window.setTimeout(() => textRef.current?.focus(), 0);
  };

  const onPointerDown = (event: React.PointerEvent) => {
    if (!doc || readOnly || event.button !== 0 || busy) return;
    if (textEdit) {
      finishText();
      return;
    }
    (event.target as HTMLElement).setPointerCapture(event.pointerId);
    if (guides) {
      const rect = canvasRef.current!.getBoundingClientRect();
      const x = (event.clientX - rect.left) / scale;
      const y = (event.clientY - rect.top) / scale;
      const near = (lines: number[], at: number) => lines.findIndex((line) => Math.abs(line - at) <= slop * 1.5);
      const column = near(guides.xs, x);
      const row = near(guides.ys, y);
      if (column >= 0) gesture.current = { kind: "guide", axis: "x", index: column };
      else if (row >= 0) gesture.current = { kind: "guide", axis: "y", index: row };
      return;
    }
    const point = toImage(event);
    if (cropping) {
      const crop = doc.crop;
      const corner = crop ? corners(crop).find(([, x, y]) => Math.abs(point[0] - x) <= slop * 1.5 && Math.abs(point[1] - y) <= slop * 1.5)?.[0] : undefined;
      const inside = crop && point[0] >= crop.x && point[0] <= crop.x + crop.width && point[1] >= crop.y && point[1] <= crop.y + crop.height;
      gesture.current = { kind: "crop", start: point, before: crop ? { x: crop.x, y: crop.y, width: crop.width, height: crop.height } : null, mode: corner ?? (inside ? "move" : "new") };
      return;
    }
    if (tool === "select") {
      if (selected) {
        const handle = handleAt(selected, point);
        if (handle) {
          gesture.current = { kind: "resize", corner: handle, before: selected };
          return;
        }
      }
      const hit = hitTest(doc.items, point, slop, measureLine);
      setSelectedId(hit?.id ?? null);
      if (hit) {
        if (event.detail === 2 && hit.type === "text") {
          startText(point, hit);
          return;
        }
        gesture.current = { kind: "move", start: point, before: hit, moved: false };
      }
      return;
    }
    if (tool === "text") {
      const hit = hitTest(doc.items, point, slop, measureLine);
      startText(point, hit?.type === "text" ? hit : undefined);
      return;
    }
    const item = newItem(tool as ItemType, point);
    if (tool === "step" || tool === "stamp") {
      commit((document) => ({ ...document, items: [...document.items, item] }));
      setSelectedId(item.id);
      return;
    }
    gesture.current = { kind: "draw", start: point, item };
    setDraft(item);
  };

  const onPointerMove = (event: React.PointerEvent) => {
    const current = gesture.current;
    if (current.kind === "none" || !doc) return;
    if (current.kind === "guide") {
      if (!guides || !view) return;
      const rect = canvasRef.current!.getBoundingClientRect();
      const size = current.axis === "x" ? view.canvas.width : view.canvas.height;
      const at = Math.round(Math.max(1, Math.min(size - 1, ((current.axis === "x" ? event.clientX - rect.left : event.clientY - rect.top) / scale))));
      const key = current.axis === "x" ? "xs" : "ys";
      setGuides({ ...guides, [key]: guides[key].map((line, index) => (index === current.index ? at : line)) });
      return;
    }
    const point = toImage(event);
    const shift = event.shiftKey;
    switch (current.kind) {
      case "draw": {
        const item = current.item;
        let next: Item;
        if (item.type === "arrow" || item.type === "line") next = { ...item, to: shift ? snapAngle(item.from, point) : point };
        else if (item.type === "pen" || item.type === "highlight") {
          const last = item.points;
          const previous = last[last.length - 1];
          if (Math.hypot(point[0] - previous[0], point[1] - previous[1]) < 1.5 / scale) return;
          next = { ...item, points: [...last, point] };
        } else {
          const box = dragRect(current.start, point, shift && (item.type === "rect" || item.type === "ellipse"));
          next = { ...item, ...(item.type === "blur" || item.type === "pixelate" ? clampToImage(box, doc.image.width, doc.image.height) : box) } as Item;
        }
        current.item = next;
        setDraft(next);
        return;
      }
      case "move": {
        const dx = point[0] - current.start[0];
        const dy = point[1] - current.start[1];
        if (!current.moved && Math.hypot(dx, dy) < slop / 2) return;
        current.moved = true;
        setDraft(moveItem(current.before, dx, dy));
        return;
      }
      case "resize": {
        const before = current.before;
        let next: Item = before;
        if (before.type === "arrow" || before.type === "line") {
          const fixed = current.corner === "from" ? before.to : before.from;
          const moved = shift ? snapAngle(fixed, point) : point;
          next = current.corner === "from" ? { ...before, from: moved } : { ...before, to: moved };
        } else if (before.type === "step" || before.type === "stamp") {
          const size = Math.max(12, 2 * Math.max(Math.abs(point[0] - before.x), Math.abs(point[1] - before.y)));
          next = { ...before, size };
        } else if (before.type === "image" && !shift) {
          // A layer keeps its shape (Shift frees it).
          const box = resizeBox(normalized(before), current.corner as Corner, point);
          const ratio = before.height > 0 ? before.width / before.height : 1;
          const height = Math.max(4, box.width / ratio);
          const top = current.corner === "nw" || current.corner === "ne" ? before.y + before.height - height : before.y;
          next = { ...before, x: box.x, width: Math.max(4, box.width), y: top, height };
        } else if ("width" in before && "x" in before) {
          const box = resizeBox(normalized(before as Box), current.corner as Corner, point);
          next = { ...before, ...(before.type === "blur" || before.type === "pixelate" ? clampToImage(box, doc.image.width, doc.image.height) : box) } as Item;
        }
        setDraft(next);
        return;
      }
      case "crop": {
        const { width: imageWidth, height: imageHeight } = doc.image;
        let box: Box;
        if (current.mode === "new" || !current.before) box = dragRect(current.start, point, shift);
        else if (current.mode === "move") {
          const before = current.before;
          box = {
            ...before,
            x: Math.max(0, Math.min(imageWidth - before.width, before.x + point[0] - current.start[0])),
            y: Math.max(0, Math.min(imageHeight - before.height, before.y + point[1] - current.start[1])),
          };
        } else box = resizeBox(current.before, current.mode, point);
        const clamped = clampToImage(box, imageWidth, imageHeight);
        setDraftCrop({ x: Math.round(clamped.x), y: Math.round(clamped.y), width: Math.round(clamped.width), height: Math.round(clamped.height) });
        return;
      }
    }
  };

  const onPointerUp = () => {
    const current = gesture.current;
    gesture.current = { kind: "none" };
    if (current.kind === "guide") return;
    if (current.kind === "crop") {
      const crop = draftCrop;
      setDraftCrop(null);
      if (!crop || !doc) return;
      const whole = crop.x === 0 && crop.y === 0 && crop.width === doc.image.width && crop.height === doc.image.height;
      if (crop.width >= 4 && crop.height >= 4) commit((document) => ({ ...document, crop: whole ? null : crop }));
      return;
    }
    const item = draft;
    setDraft(null);
    if (!item) return;
    if (current.kind === "draw") {
      const bounds = itemBounds(item);
      const tiny = item.type === "pen" || item.type === "highlight" ? false : !bounds || (item.type === "arrow" || item.type === "line" ? Math.hypot(item.to[0] - item.from[0], item.to[1] - item.from[1]) < 3 : (item as Box).width < 3 || (item as Box).height < 3);
      if (tiny) return;
      commit((document) => ({ ...document, items: [...document.items, item] }));
      setSelectedId(item.id);
    } else if (current.kind === "move" && !current.moved) {
      return;
    } else {
      replaceItem(item);
    }
  };

  // Style changes go to the selected item too.
  const restyle = (change: { color?: string; width?: number; fill?: boolean; fontSize?: number; background?: boolean; symbol?: StampSymbol }) => {
    if (change.color !== undefined) setColor(change.color);
    if (change.width !== undefined) setWidth(change.width);
    if (change.fill !== undefined) setFill(change.fill);
    if (change.fontSize !== undefined) setFontSize(change.fontSize);
    if (change.background !== undefined) setTextBackground(change.background);
    if (change.symbol !== undefined) setStamp(change.symbol);
    if (!selected) return;
    const nextColor = change.color ?? (selected as { color?: string }).color ?? color;
    let next: Item = selected;
    switch (selected.type) {
      case "arrow":
      case "line":
      case "pen":
        next = { ...selected, color: nextColor, width: change.width ?? selected.width };
        break;
      case "highlight": {
        const style = highlightStyle(nextColor, change.width ?? selected.width / 6);
        next = { ...selected, color: change.color !== undefined ? style.color : selected.color, width: change.width !== undefined ? style.width : selected.width };
        break;
      }
      case "rect":
      case "ellipse": {
        const filled = change.fill ?? selected.fill !== null;
        next = { ...selected, color: nextColor, lineWidth: change.width ?? selected.lineWidth, fill: filled ? nextColor : null };
        break;
      }
      case "text": {
        const background = change.background ?? selected.background !== null;
        next = { ...selected, color: nextColor, fontSize: change.fontSize ?? selected.fontSize, background: background ? nextColor : null };
        break;
      }
      case "step":
        next = { ...selected, color: nextColor };
        break;
      case "stamp":
        next = { ...selected, symbol: change.symbol ?? selected.symbol };
        break;
      default:
    }
    if (next !== selected) replaceItem(next, `style-${selected.id}`);
  };

  const removeSelected = useCallback(() => {
    if (!selectedId) return;
    commit((document) => deleteItem(document, selectedId));
    setSelectedId(null);
  }, [commit, selectedId]);

  const duplicateSelected = useCallback(() => {
    if (!selected || !doc) return;
    const copy = { ...moveItem(selected, 20, 20), id: newItemId(doc.items, ID_LETTERS[selected.type] ?? "i") } as Item;
    commit((document) => ({ ...document, items: renumberSteps([...document.items, copy]) }));
    setSelectedId(copy.id);
  }, [commit, doc, selected]);

  const reorder = useCallback(
    (front: boolean) => {
      if (!selectedId) return;
      commit((document) => {
        const item = document.items.find((existing) => existing.id === selectedId);
        if (!item) return document;
        const rest = document.items.filter((existing) => existing.id !== selectedId);
        return { ...document, items: renumberSteps(front ? [...rest, item] : [item, ...rest]) };
      });
    },
    [commit, selectedId],
  );

  const stepZoom = useCallback(
    (direction: 1 | -1) => {
      const current = zoom ?? fit;
      const next = direction > 0 ? ZOOMS.find((value) => value > current + 0.001) : [...ZOOMS].reverse().find((value) => value < current - 0.001);
      setZoom(next ?? current);
    },
    [zoom, fit],
  );

  // Export and its actions.
  const runExport = useCallback(
    async (action: EditorAction) => {
      if (!doc || !image || busy) return false;
      setBusy(true);
      try {
        const document = { ...doc, updatedAt: isoDate(new Date()) };
        const png = await exportPng(document, image, layers);
        const done = await capturesApi.editorSave(captureId, action, exportBody(document, png), load?.recordId);
        setSaved(doc);
        if (done && (action === "upload" || action === "replace")) {
          closing.current = true;
          await getCurrentWindow().destroy();
        }
        return done;
      } catch (reason) {
        setError(String(reason));
        return false;
      } finally {
        setBusy(false);
      }
    },
    [doc, image, busy, captureId, load, layers],
  );

  // Split: the export cut along the guides.
  const startSplit = useCallback(() => {
    if (!view) return;
    if (textEdit) finishText();
    setSelectedId(null);
    setTool("select");
    setGrid({ rows: 1, columns: 2 });
    setGuides(gridGuides(canvasOf(doc!).width, canvasOf(doc!).height, 1, 2));
  }, [view, textEdit, finishText, doc]);

  const runSplit = useCallback(
    async (action: "upload" | "save") => {
      if (!doc || !image || !guides || busy) return;
      setBusy(true);
      try {
        const document = { ...doc, updatedAt: isoDate(new Date()) };
        const png = await exportPng(document, image, layers);
        // Keep the edit with the capture too, as the other actions do.
        await capturesApi.editorSave(captureId, "save", exportBody(document, png), load?.recordId);
        setSaved(doc);
        if (await capturesApi.editorSplit(captureId, png, guides, action)) setGuides(null);
      } catch (reason) {
        setError(String(reason));
      } finally {
        setBusy(false);
      }
    },
    [doc, image, guides, busy, layers, captureId, load],
  );

  // Files dropped on the editor: Combine, with this capture first.
  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      const payload = event.payload;
      if (payload.type === "enter" || payload.type === "over") setDropping(true);
      else if (payload.type === "leave") setDropping(false);
      else if (payload.type === "drop") {
        setDropping(false);
        const files = payload.paths.filter((path) => /\.(png|jpe?g|gif|webp|bmp|tiff?|avif)$/i.test(path));
        if (files.length > 0) setDropped([{ kind: "capture", id: captureId }, ...files.map((path) => ({ kind: "file" as const, path }))]);
      }
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [captureId]);

  // Closing with changes asks.
  useEffect(() => {
    const unlisten = getCurrentWindow().onCloseRequested((event) => {
      if (closing.current || !dirty) return;
      event.preventDefault();
      setAsking(true);
    });
    return () => {
      unlisten.then((stop) => stop());
    };
  }, [dirty]);

  const close = () => getCurrentWindow().close();

  // Keys.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (textEdit || asking) return;
      const target = event.target as HTMLElement;
      if (target.closest("input, textarea, select, [role='slider']")) return;
      const mod = event.ctrlKey || event.metaKey;
      const key = event.key.toLowerCase();
      if (mod && key === "z") {
        event.preventDefault();
        if (event.shiftKey) redo();
        else undo();
      } else if (mod && key === "y") {
        event.preventDefault();
        redo();
      } else if (mod && key === "d") {
        event.preventDefault();
        duplicateSelected();
      } else if (mod && (key === "=" || key === "+")) {
        event.preventDefault();
        stepZoom(1);
      } else if (mod && key === "-") {
        event.preventDefault();
        stepZoom(-1);
      } else if (mod && key === "0") {
        event.preventDefault();
        setZoom(null);
      } else if (mod && key === "c" && !readOnly) {
        event.preventDefault();
        runExport("copy");
      } else if (mod && key === "s" && !readOnly) {
        event.preventDefault();
        runExport("save");
      } else if ((key === "delete" || key === "backspace") && selectedId) {
        event.preventDefault();
        removeSelected();
      } else if (key === "escape" && guides) {
        setGuides(null);
      } else if (key === "escape") {
        if (selectedId) setSelectedId(null);
        else if (tool === "crop") setTool("select");
      } else if (key === "enter" && tool === "crop") {
        setTool("select");
      } else if (key === "]" && selectedId) {
        reorder(true);
      } else if (key === "[" && selectedId) {
        reorder(false);
      } else if (!mod && !event.altKey && TOOL_KEYS[key] && !readOnly) {
        setTool(TOOL_KEYS[key]);
        if (TOOL_KEYS[key] !== "select") setSelectedId(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [textEdit, asking, redo, undo, duplicateSelected, stepZoom, readOnly, runExport, selectedId, removeSelected, tool, reorder, guides]);

  const onWheel = (event: React.WheelEvent) => {
    if (!event.ctrlKey) return;
    event.preventDefault();
    stepZoom(event.deltaY < 0 ? 1 : -1);
  };

  if (error && !doc) {
    return (
      <div className="editor" style={{ padding: 24 }}>
        <MessageBar intent="error">
          <MessageBarBody>{error}</MessageBarBody>
        </MessageBar>
      </div>
    );
  }
  if (!doc || !image || !view) return <div className="editor" />;

  const backdrop = doc.backdrop;
  const setBackdrop = (change: Partial<NonNullable<CaptureDocument["backdrop"]>> | null, key?: string) =>
    commit((document) => ({ ...document, backdrop: change === null ? null : { ...(document.backdrop ?? defaultBackdrop("gradient")), ...change } }), key);

  const setBorder = (change: Partial<NonNullable<CaptureDocument["border"]>>, key?: string) =>
    commit((document) => ({ ...document, border: { ...(document.border ?? DEFAULT_BORDER), ...change } }), key);
  const setShadow = (change: Partial<NonNullable<CaptureDocument["shadow"]>>, key?: string) =>
    commit((document) => ({ ...document, shadow: { ...(document.shadow ?? DEFAULT_SHADOW), ...change } }), key);

  const toolButton = (value: Tool, label: string, key: string, icon: React.ReactElement) => (
    <Tooltip content={`${label} (${key})`} relationship="label" key={value}>
      <ToggleButton
        appearance="subtle"
        checked={tool === value}
        icon={icon}
        disabled={readOnly}
        aria-label={label}
        onClick={() => {
          if (textEdit) finishText();
          setGuides(null);
          setTool(value);
          if (value !== "select") setSelectedId(null);
        }}
      />
    </Tooltip>
  );

  const iconButton = (label: string, icon: React.ReactElement, onClick: () => void, disabled = false) => (
    <Tooltip content={label} relationship="label" key={label}>
      <Button appearance="subtle" icon={icon} aria-label={label} onClick={onClick} disabled={disabled} />
    </Tooltip>
  );

  const styledType = selected?.type ?? tool;
  const showsWidth = ["arrow", "line", "rect", "ellipse", "pen", "highlight", "step"].includes(styledType);
  const showsFill = styledType === "rect" || styledType === "ellipse";
  const showsText = styledType === "text";
  const showsStamps = styledType === "stamp";
  const editing = textEdit && view;
  const editFontSize = textEdit ? ((doc.items.find((item) => item.id === textEdit.id) as { fontSize?: number } | undefined)?.fontSize ?? fontSize) : fontSize;
  const fromRecord = !!load?.recordId;

  return (
    <div className="editor">
      <div className="editor-toolbar">
        <span className="spacer" />
        <div className="editor-tool-group">
        {toolButton("select", t("Select"), "V", <CursorRegular />)}
        {toolButton("arrow", t("Arrow"), "A", <ArrowUpRightRegular />)}
        {toolButton("line", t("Line"), "L", <LineHorizontal1Regular />)}
        {toolButton("rect", t("Rectangle"), "R", <RectangleLandscapeRegular />)}
        {toolButton("ellipse", t("Ellipse"), "O", <CircleRegular />)}
        {toolButton("pen", t("Pen"), "P", <PenRegular />)}
        {toolButton("text", t("Text"), "T", <TextTRegular />)}
        {toolButton("highlight", t("Highlighter"), "H", <HighlightRegular />)}
        {toolButton("step", t("Step"), "N", <NumberCircle1Regular />)}
        {toolButton("blur", t("Blur"), "B", <BlurRegular />)}
        {toolButton("pixelate", t("Pixelate"), "X", <GridRegular />)}
        {toolButton("crop", t("Crop"), "C", <CropRegular />)}
        {toolButton("stamp", t("Stamp"), "S", <EmojiRegular />)}
        <Tooltip content={t("Split…")} relationship="label">
          <ToggleButton appearance="subtle" checked={!!guides} icon={<SplitVerticalRegular />} aria-label={t("Split…")} disabled={readOnly || busy} onClick={() => (guides ? setGuides(null) : startSplit())} />
        </Tooltip>
        </div>
        <span className="spacer" />
        {iconButton(t("Zoom Out"), <ZoomOutRegular />, () => stepZoom(-1))}
        <Tooltip content={t("Fit")} relationship="description">
          <Button appearance="subtle" onClick={() => setZoom(null)} className="editor-zoom">
            {zoom === null ? `${t("Fit")} · ${Math.round(scale * 100)}%` : `${Math.round(scale * 100)}%`}
          </Button>
        </Tooltip>
        {iconButton(t("Zoom In"), <ZoomInRegular />, () => stepZoom(1))}
        <span className="divider" />
        {iconButton(t("Undo"), <ArrowUndoRegular />, undo, !history || history.past.length === 0)}
        {iconButton(t("Redo"), <ArrowRedoRegular />, redo, !history || history.future.length === 0)}
      </div>
      <div className="editor-stylebar" role="toolbar" aria-label={t("Color")}>
        <div className="editor-swatches">
          {COLORS.map((value) => (
            <Tooltip key={value} content={value} relationship="label">
              <button type="button" className={`editor-swatch${color.toUpperCase() === value ? " selected" : ""}`} style={{ background: value }} onClick={() => restyle({ color: value })} />
            </Tooltip>
          ))}
          <Tooltip content={t("Custom color")} relationship="label">
            <input type="color" value={color} onChange={(event) => restyle({ color: event.target.value.toUpperCase() })} aria-label={t("Custom color")} />
          </Tooltip>
        </div>
        {showsWidth && (
          <>
            <span className="divider" />
            <div className="editor-widths" role="radiogroup" aria-label={t("Width")}>
              {WIDTHS.map((value) => (
                <Tooltip key={value} content={`${t("Width")} ${value}`} relationship="label">
                  <ToggleButton appearance="subtle" role="radio" aria-checked={width === value} checked={width === value} onClick={() => restyle({ width: value })}>
                    <span className="editor-width-line" style={{ height: Math.min(8, value + 1) }} />
                  </ToggleButton>
                </Tooltip>
              ))}
            </div>
          </>
        )}
      </div>
      {readOnly && (
        <MessageBar intent="warning">
          <MessageBarBody>{t("This capture was edited with a newer version of Aktar. Update Aktar to change it.")}</MessageBarBody>
        </MessageBar>
      )}
      {error && doc && (
        <MessageBar intent="error">
          <MessageBarBody>{error}</MessageBarBody>
        </MessageBar>
      )}
      <div className="editor-body">
        <div className={`editor-stage${dropping ? " dropping" : ""}`} ref={stageRef} onWheel={onWheel}>
          <div className="editor-stage-inner" style={{ width: view.canvas.width * scale, height: view.canvas.height * scale }}>
            <canvas
              ref={canvasRef}
              style={{ cursor: guides ? "move" : tool === "select" ? "default" : tool === "text" ? "text" : "crosshair" }}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
            />
            {editing && (
              <textarea
                ref={textRef}
                className="editor-text"
                value={textEdit.text}
                spellCheck={false}
                style={{
                  left: (textEdit.x + view.offsetX + textPadding(editFontSize)) * scale,
                  top: (textEdit.y + view.offsetY + textPadding(editFontSize)) * scale,
                  fontSize: editFontSize * scale,
                  fontFamily: FONT_FAMILY,
                  color,
                  width: Math.max(40, ...textEdit.text.split("\n").map((line) => measureLine(line, editFontSize) + editFontSize)) * scale,
                  height: Math.max(1, textEdit.text.split("\n").length) * lineHeight(editFontSize) * scale + 4,
                }}
                onChange={(event) => setTextEdit({ ...textEdit, text: event.target.value })}
                onBlur={finishText}
                onKeyDown={(event) => {
                  event.stopPropagation();
                  if (event.key === "Escape" || (event.key === "Enter" && (event.ctrlKey || event.metaKey))) {
                    event.preventDefault();
                    finishText();
                  }
                }}
              />
            )}
          </div>
        </div>
        <div className="editor-side">
          {guides && (
            <>
              <Label weight="semibold">{t("Split")}</Label>
              <Text size={200}>{t("Drag the lines to where the image should be cut.")}</Text>
              <div className="editor-swatches">
                <Select
                  aria-label={t("Rows")}
                  value={String(grid.rows)}
                  onChange={(_, data) => {
                    const next = { ...grid, rows: Number(data.value) };
                    setGrid(next);
                    setGuides(gridGuides(view.canvas.width, view.canvas.height, next.rows, next.columns));
                  }}
                >
                  {Array.from({ length: 10 }, (_, index) => (
                    <option key={index} value={index + 1}>
                      {t("{0} rows", index + 1)}
                    </option>
                  ))}
                </Select>
                <Select
                  aria-label={t("Columns")}
                  value={String(grid.columns)}
                  onChange={(_, data) => {
                    const next = { ...grid, columns: Number(data.value) };
                    setGrid(next);
                    setGuides(gridGuides(view.canvas.width, view.canvas.height, next.rows, next.columns));
                  }}
                >
                  {Array.from({ length: 10 }, (_, index) => (
                    <option key={index} value={index + 1}>
                      {t("{0} columns", index + 1)}
                    </option>
                  ))}
                </Select>
              </div>
              <Text size={200} className="secondary">
                {t("{0} parts", (guides.xs.length + 1) * (guides.ys.length + 1))}
              </Text>
              <Button appearance="primary" icon={<ArrowUploadRegular />} disabled={busy || guides.xs.length + guides.ys.length === 0} onClick={() => void runSplit("upload")}>
                {t("Upload Parts")}
              </Button>
              <Button icon={<SaveRegular />} disabled={busy || guides.xs.length + guides.ys.length === 0} onClick={() => void runSplit("save")}>
                {t("Save Parts…")}
              </Button>
              <Button appearance="subtle" onClick={() => setGuides(null)}>
                {t("Done")}
              </Button>
              <span className="divider-horizontal" />
            </>
          )}
          {showsFill && <Switch label={t("Fill")} checked={selected && "fill" in selected ? selected.fill !== null : fill} onChange={(_, data) => restyle({ fill: data.checked })} />}
          {showsText && (
            <>
              <Label weight="semibold">{t("Font size")}</Label>
              <Select value={String(selected?.type === "text" ? selected.fontSize : fontSize)} onChange={(_, data) => restyle({ fontSize: Number(data.value) })}>
                {FONT_SIZES.map((value) => (
                  <option key={value} value={value}>
                    {value}
                  </option>
                ))}
              </Select>
              <Switch label={t("Box")} checked={selected?.type === "text" ? selected.background !== null : textBackground} onChange={(_, data) => restyle({ background: data.checked })} />
            </>
          )}
          {showsStamps && (
            <>
              <Label weight="semibold">{t("Stamp")}</Label>
              <div className="editor-stamps">
                {STAMP_SYMBOLS.map((symbol) => (
                  <ToggleButton key={symbol} appearance="subtle" checked={(selected?.type === "stamp" ? selected.symbol : stamp) === symbol} onClick={() => restyle({ symbol })}>
                    {STAMP_GLYPHS[symbol]}
                  </ToggleButton>
                ))}
              </div>
            </>
          )}
          {selected && isDrawn(selected) && (
            <div className="editor-swatches">
              {iconButton(t("Bring to Front"), <ArrowUpRegular />, () => reorder(true))}
              {iconButton(t("Send to Back"), <ArrowDownRegular />, () => reorder(false))}
              {iconButton(t("Duplicate"), <CopyAddRegular />, duplicateSelected)}
              {iconButton(t("Delete"), <DeleteRegular />, removeSelected)}
            </div>
          )}
          {cropping && (
            <>
              <Text size={200}>{t("Drag to crop. Enter or another tool applies it.")}</Text>
              <Button size="small" disabled={!doc.crop} onClick={() => commit((document) => ({ ...document, crop: null }))}>
                {t("Reset Crop")}
              </Button>
            </>
          )}
          <Label weight="semibold" style={{ marginTop: 8 }}>
            {t("Backdrop")}
          </Label>
          <Select
            value={backdrop?.kind ?? "off"}
            disabled={readOnly}
            onChange={(_, data) => (data.value === "off" ? setBackdrop(null) : commit((document) => ({ ...document, backdrop: document.backdrop ? { ...document.backdrop, kind: data.value as BackdropKind, colors: defaultBackdrop(data.value as BackdropKind).colors } : defaultBackdrop(data.value as BackdropKind) })))}
          >
            <option value="off">{t("Off")}</option>
            <option value="solid">{t("Solid Color")}</option>
            <option value="gradient">{t("Gradient")}</option>
            <option value="blurred">{t("Blurred Edges")}</option>
          </Select>
          {backdrop && (
            <>
              {backdrop.kind === "solid" && (
                <input type="color" value={backdrop.colors[0] ?? "#F2F2F7"} onChange={(event) => setBackdrop({ colors: [event.target.value.toUpperCase()] }, "backdrop-color")} aria-label={t("Color")} />
              )}
              {backdrop.kind === "gradient" && (
                <>
                  <div className="editor-swatches">
                    {GRADIENTS.map((pair) => (
                      <button
                        key={pair.join()}
                        type="button"
                        className={`editor-swatch${backdrop.colors.join() === pair.join() ? " selected" : ""}`}
                        style={{ background: `linear-gradient(135deg, ${pair[0]}, ${pair[1]})` }}
                        aria-label={pair.join(" ")}
                        onClick={() => setBackdrop({ colors: [...pair] })}
                      />
                    ))}
                  </div>
                  <div className="editor-swatches">
                    <input type="color" value={backdrop.colors[0] ?? "#FF2D55"} onChange={(event) => setBackdrop({ colors: [event.target.value.toUpperCase(), backdrop.colors[1] ?? "#5856D6"] }, "backdrop-color")} aria-label={t("First Color")} />
                    <input type="color" value={backdrop.colors[1] ?? "#5856D6"} onChange={(event) => setBackdrop({ colors: [backdrop.colors[0] ?? "#FF2D55", event.target.value.toUpperCase()] }, "backdrop-color")} aria-label={t("Second Color")} />
                  </div>
                  <Label size="small">
                    {t("Angle")}: {backdrop.angle}°
                  </Label>
                  <Slider min={0} max={360} step={5} value={backdrop.angle} onChange={(_, data) => setBackdrop({ angle: data.value }, "backdrop-angle")} />
                </>
              )}
              <Label size="small">
                {t("Padding")}: {backdrop.padding} px
              </Label>
              <Slider min={0} max={200} step={4} value={backdrop.padding} onChange={(_, data) => setBackdrop({ padding: data.value }, "backdrop-padding")} />
              <Label size="small">
                {t("Corner radius")}: {backdrop.cornerRadius} px
              </Label>
              <Slider min={0} max={40} value={backdrop.cornerRadius} onChange={(_, data) => setBackdrop({ cornerRadius: data.value }, "backdrop-radius")} />
              <Switch label={t("Shadow")} checked={backdrop.shadow} onChange={(_, data) => setBackdrop({ shadow: data.checked })} />
              <Label size="small">{t("Aspect ratio")}</Label>
              <Select value={backdrop.aspect} onChange={(_, data) => setBackdrop({ aspect: data.value as Aspect })}>
                {ASPECTS.map((aspect) => (
                  <option key={aspect} value={aspect}>
                    {aspect === "auto" ? t("Auto") : aspect}
                  </option>
                ))}
              </Select>
            </>
          )}
          <Label weight="semibold" style={{ marginTop: 8 }}>
            {t("Border")}
          </Label>
          <Switch label={t("Border")} checked={!!doc.border} disabled={readOnly} onChange={(_, data) => commit((document) => ({ ...document, border: data.checked ? { ...DEFAULT_BORDER } : null }))} />
          {doc.border && (
            <>
              <div className="editor-swatches">
                <input type="color" value={doc.border.color} onChange={(event) => setBorder({ color: event.target.value.toUpperCase() }, "border-color")} aria-label={t("Border color")} />
                <Select value={doc.border.position} onChange={(_, data) => setBorder({ position: data.value as "inside" | "outside" })} aria-label={t("Position")}>
                  <option value="outside">{t("Outside")}</option>
                  <option value="inside">{t("Inside")}</option>
                </Select>
              </div>
              <Label size="small">
                {t("Width")}: {doc.border.width} px
              </Label>
              <Slider min={1} max={MAX_BORDER} value={doc.border.width} onChange={(_, data) => setBorder({ width: data.value }, "border-width")} />
              {backdrop ? (
                <Text size={200} className="secondary">
                  {t("Uses the backdrop’s corner radius.")}
                </Text>
              ) : (
                <>
                  <Label size="small">
                    {t("Corner radius")}: {doc.border.cornerRadius} px
                  </Label>
                  <Slider min={0} max={40} value={doc.border.cornerRadius} onChange={(_, data) => setBorder({ cornerRadius: data.value }, "border-radius")} />
                </>
              )}
            </>
          )}
          {!backdrop && (
            <>
              <Switch label={t("Shadow")} checked={!!doc.shadow} disabled={readOnly} onChange={(_, data) => commit((document) => ({ ...document, shadow: data.checked ? { ...DEFAULT_SHADOW } : null }))} />
              {doc.shadow && (
                <>
                  <Label size="small">
                    {t("Blur")}: {doc.shadow.blur} px
                  </Label>
                  <Slider min={0} max={100} value={doc.shadow.blur} onChange={(_, data) => setShadow({ blur: data.value }, "shadow-blur")} />
                  <Label size="small">
                    {t("Horizontal offset")}: {doc.shadow.offsetX} px
                  </Label>
                  <Slider min={-50} max={50} value={doc.shadow.offsetX} onChange={(_, data) => setShadow({ offsetX: data.value }, "shadow-x")} />
                  <Label size="small">
                    {t("Vertical offset")}: {doc.shadow.offsetY} px
                  </Label>
                  <Slider min={-50} max={50} value={doc.shadow.offsetY} onChange={(_, data) => setShadow({ offsetY: data.value }, "shadow-y")} />
                  <Label size="small">
                    {t("Opacity")}: {Math.round(doc.shadow.opacity * 100)}%
                  </Label>
                  <Slider min={5} max={100} step={5} value={Math.round(doc.shadow.opacity * 100)} onChange={(_, data) => setShadow({ opacity: data.value / 100 }, "shadow-opacity")} />
                </>
              )}
            </>
          )}
        </div>
      </div>
      <div className="editor-footer">
        <Text size={200} className="secondary editor-summary">
          {[
            `${view.canvas.width} × ${view.canvas.height}`,
            ...(() => {
              const count = (type: string) => doc.items.filter((item) => item.type === type).length;
              const steps = count("step");
              const blurs = count("blur");
              const pixelates = count("pixelate");
              return [
                steps === 0 ? null : steps === 1 ? t("1 step") : t("{0} steps", steps),
                blurs === 0 ? null : blurs === 1 ? t("1 blur") : t("{0} blurs", blurs),
                pixelates === 0 ? null : pixelates === 1 ? t("1 pixelate") : t("{0} pixelates", pixelates),
              ].filter((part): part is string => part !== null);
            })(),
            ...(load?.recordName ? [load.recordName] : []),
          ].join(" · ")}
        </Text>
        <span className="spacer" />
        <Button onClick={close} disabled={busy}>
          {t("Cancel")}
        </Button>
        <Button icon={<CopyRegular />} onClick={() => runExport("copy")} disabled={busy || readOnly}>
          {t("Copy")}
        </Button>
        <Button icon={<SaveRegular />} onClick={() => runExport("saveAs")} disabled={busy || readOnly}>
          {t("Save…")}
        </Button>
        <Button icon={<PinRegular />} onClick={() => runExport("pin")} disabled={busy || readOnly}>
          {t("Pin")}
        </Button>
        <Button appearance="primary" icon={fromRecord ? <ArrowSyncRegular /> : <ArrowUploadRegular />} onClick={() => runExport(fromRecord ? "replace" : "upload")} disabled={busy || readOnly}>
          {fromRecord ? t("Save and Replace") : t("Upload")}
        </Button>
      </div>
      <CombineDialog
        open={dropped !== null}
        sources={dropped ?? []}
        beforeCombine={async () => {
          if (dirty) await runExport("save");
        }}
        onClose={() => setDropped(null)}
      />
      <Dialog open={asking} onOpenChange={(_, data) => !data.open && setAsking(false)}>
        <DialogSurface>
          <DialogBody>
            <DialogTitle>{t("Keep your changes to this capture?")}</DialogTitle>
            <DialogContent>{t("Save keeps them with this capture on this PC, so you can upload or edit it later.")}</DialogContent>
            <DialogActions>
              <Button
                appearance="primary"
                onClick={async () => {
                  setAsking(false);
                  if (await runExport("save")) {
                    closing.current = true;
                    getCurrentWindow().destroy();
                  }
                }}
              >
                {t("Save")}
              </Button>
              <Button
                onClick={() => {
                  closing.current = true;
                  getCurrentWindow().destroy();
                }}
              >
                {t("Discard")}
              </Button>
              <Button appearance="subtle" onClick={() => setAsking(false)}>
                {t("Keep Editing")}
              </Button>
            </DialogActions>
          </DialogBody>
        </DialogSurface>
      </Dialog>
    </div>
  );
}
