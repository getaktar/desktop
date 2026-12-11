// The editor's document (the Mac repo's docs/capture-editor.md, "Document
// format"), the same `document.json` on every platform. Pure data and
// geometry, no DOM: src/lib/captureDocument.test.ts checks it against the
// shared vectors (docs/capture-editor-vectors.json), as the Rust side does
// in src-tauri/src/captures/document.rs. Items and keys this version
// doesn't know are kept as they came: items are only ever copied with a
// spread, never rebuilt field by field.

export type Point = [number, number];

export const FORMAT = "aktar-capture";
export const VERSION = 1;

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
  [key: string]: unknown;
}

export type BackdropKind = "solid" | "gradient" | "blurred";
export type Aspect = "auto" | "16:9" | "4:3" | "1:1" | "4:5" | "9:16";
export const ASPECTS: Aspect[] = ["auto", "16:9", "4:3", "1:1", "4:5", "9:16"];

export interface Backdrop {
  kind: BackdropKind;
  colors: string[];
  angle: number;
  padding: number;
  cornerRadius: number;
  shadow: boolean;
  aspect: Aspect;
  [key: string]: unknown;
}

/** A border around the content (docs/checks-and-extras.md, part 4). With
 * a backdrop the backdrop's corner radius is used; `cornerRadius` is for a
 * border without one. */
export interface Border {
  width: number;
  color: string;
  position: "inside" | "outside";
  cornerRadius: number;
  [key: string]: unknown;
}

/** A drop shadow without a backdrop (a backdrop has its own). */
export interface Shadow {
  offsetX: number;
  offsetY: number;
  blur: number;
  opacity: number;
  [key: string]: unknown;
}

export const MAX_BORDER = 40;

export type StampSymbol = "check" | "cross" | "warning" | "question" | "star" | "heart" | "thumbsup" | "eyes" | "fire" | "hundred";
export const STAMP_SYMBOLS: StampSymbol[] = ["check", "cross", "warning", "question", "star", "heart", "thumbsup", "eyes", "fire", "hundred"];
/** How each stamp is drawn. */
export const STAMP_GLYPHS: Record<StampSymbol, string> = {
  check: "✅",
  cross: "❌",
  warning: "⚠️",
  question: "❓",
  star: "⭐",
  heart: "❤️",
  thumbsup: "👍",
  eyes: "👀",
  fire: "🔥",
  hundred: "💯",
};

interface Base {
  id: string;
  [key: string]: unknown;
}
export interface LineItem extends Base {
  type: "arrow" | "line";
  from: Point;
  to: Point;
  color: string;
  width: number;
}
export interface RectItem extends Base {
  type: "rect";
  x: number;
  y: number;
  width: number;
  height: number;
  color: string;
  fill: string | null;
  cornerRadius?: number;
  /** The stroke width; the type's `width` key is its size. */
  lineWidth?: number;
}
export interface EllipseItem extends Base {
  type: "ellipse";
  x: number;
  y: number;
  width: number;
  height: number;
  color: string;
  fill: string | null;
  lineWidth?: number;
}
export interface StrokeItem extends Base {
  type: "pen" | "highlight";
  points: Point[];
  color: string;
  width: number;
}
export interface TextItem extends Base {
  type: "text";
  x: number;
  y: number;
  text: string;
  color: string;
  fontSize: number;
  background: string | null;
}
export interface StepItem extends Base {
  type: "step";
  x: number;
  y: number;
  number: number;
  color: string;
  size: number;
}
export interface RedactItem extends Base {
  type: "blur" | "pixelate";
  x: number;
  y: number;
  width: number;
  height: number;
  /** Pixelate only: the block in image pixels (12 when absent); Blur and
   * Upload sets it to the box's height. */
  block?: number;
}
export interface StampItem extends Base {
  type: "stamp";
  x: number;
  y: number;
  size: number;
  symbol: StampSymbol;
}

/** One of Combine's images, a layer that can be moved: its file is `src`
 * (`layers/<id>.png`) in the capture's folder. */
export interface ImageItem extends Base {
  type: "image";
  x: number;
  y: number;
  width: number;
  height: number;
  src: string;
}

export type Item = LineItem | RectItem | EllipseItem | StrokeItem | TextItem | StepItem | RedactItem | StampItem | ImageItem;
export type ItemType = Item["type"];
export const KNOWN_TYPES: ItemType[] = ["arrow", "line", "rect", "ellipse", "pen", "highlight", "text", "step", "blur", "pixelate", "stamp", "image"];

export interface CaptureDocument {
  format: string;
  version: number;
  image: { width: number; height: number; scale: number; [key: string]: unknown };
  crop: Rect | null;
  backdrop: Backdrop | null;
  /** Absent in documents written before part 4; left out when unset. */
  border?: Border | null;
  shadow?: Shadow | null;
  /** Items of newer versions are in here too, typed as known ones; they
   * fall through every switch on `type`. */
  items: Item[];
  createdAt: string;
  updatedAt: string;
  [key: string]: unknown;
}

export interface Canvas {
  width: number;
  height: number;
  contentX: number;
  contentY: number;
}

/** `round(x) = floor(x + 0.5)`, as the vectors define it. */
export function round(value: number) {
  return Math.floor(value + 0.5);
}

export function newDocument(width: number, height: number, scale = 1, now = new Date()): CaptureDocument {
  const stamp = isoDate(now);
  return {
    format: FORMAT,
    version: VERSION,
    image: { width, height, scale },
    crop: null,
    backdrop: null,
    items: [],
    createdAt: stamp,
    updatedAt: stamp,
  };
}

/** ISO 8601 without milliseconds, as the vectors write dates. */
export function isoDate(date: Date) {
  return date.toISOString().replace(/\.\d{3}Z$/, "Z");
}

/** A saved document, or null when it isn't one. */
export function parseDocument(value: unknown): CaptureDocument | null {
  if (!value || typeof value !== "object") return null;
  const document = value as CaptureDocument;
  if (document.format !== FORMAT || typeof document.version !== "number" || !document.image || !Array.isArray(document.items)) return null;
  return document;
}

export function isReadOnly(document: CaptureDocument) {
  return document.version > VERSION;
}

export function isDrawn(item: { type: string }) {
  return (KNOWN_TYPES as string[]).includes(item.type);
}

export function drawnItemIds(document: CaptureDocument) {
  return document.items.filter(isDrawn).map((item) => item.id);
}

/** The part of the image that's exported: the crop, else all of it. */
export function contentRect(document: CaptureDocument): Rect {
  return document.crop ?? { x: 0, y: 0, width: document.image.width, height: document.image.height };
}

export function aspectRatio(aspect: string): number | null {
  if (!(ASPECTS as string[]).includes(aspect) || aspect === "auto") return null;
  const [width, height] = aspect.split(":").map(Number);
  return width > 0 && height > 0 ? width / height : null;
}

/** The border's width in whole pixels (1 to 40). */
export function borderPixels(border: Border) {
  return round(Math.min(MAX_BORDER, Math.max(1, border.width)));
}

/** The room a shadow needs: left, top, right, bottom. */
export function shadowMargins(shadow: Shadow) {
  const blur = round(Math.max(0, shadow.blur));
  const x = round(shadow.offsetX);
  const y = round(shadow.offsetY);
  return { left: Math.max(0, blur - x), top: Math.max(0, blur - y), right: Math.max(0, blur + x), bottom: Math.max(0, blur + y) };
}

/** The corner radius of the content's frame: the backdrop's, else the
 * border's. */
export function frameRadius(document: CaptureDocument) {
  return Math.max(0, document.backdrop ? document.backdrop.cornerRadius : Math.min(40, document.border?.cornerRadius ?? 0));
}

/** The export canvas (the vectors' "notes"): the content, or with a
 * backdrop the content plus padding, grown to the aspect ratio, with the
 * content centered. An outside border makes the content 2 x its width
 * bigger; without a backdrop a shadow adds its margins. contentX/Y is
 * where the image itself sits (src-tauri/src/captures/document.rs has the
 * same). */
export function canvasOf(document: CaptureDocument): Canvas {
  const content = contentRect(document);
  const border = document.border && document.border.position === "outside" ? borderPixels(document.border) : 0;
  const contentWidth = round(content.width) + 2 * border;
  const contentHeight = round(content.height) + 2 * border;
  const backdrop = document.backdrop;
  if (!backdrop) {
    const margins = document.shadow ? shadowMargins(document.shadow) : { left: 0, top: 0, right: 0, bottom: 0 };
    return { width: contentWidth + margins.left + margins.right, height: contentHeight + margins.top + margins.bottom, contentX: margins.left + border, contentY: margins.top + border };
  }
  const padding = round(Math.max(0, backdrop.padding));
  let width = contentWidth + 2 * padding;
  let height = contentHeight + 2 * padding;
  const ratio = aspectRatio(backdrop.aspect);
  if (ratio !== null && height > 0) {
    const current = width / height;
    if (current < ratio) width = round(height * ratio);
    else if (current > ratio) height = round(width / ratio);
  }
  return { width, height, contentX: Math.floor((width - contentWidth) / 2) + border, contentY: Math.floor((height - contentHeight) / 2) + border };
}

/** Steps numbered 1, 2, 3... in array order (after a delete). */
export function renumberSteps(items: Item[]): Item[] {
  let number = 0;
  return items.map((item) => (item.type === "step" ? { ...item, number: ++number } : item));
}

export function deleteItem(document: CaptureDocument, id: string): CaptureDocument {
  return { ...document, items: renumberSteps(document.items.filter((item) => item.id !== id)) };
}

export function nextStepNumber(items: Item[]) {
  return items.filter((item) => item.type === "step").length + 1;
}

/** The letter a new item's id starts with (then the first free number),
 * as on the Mac. */
export const ID_LETTERS: Record<ItemType, string> = {
  arrow: "a",
  line: "l",
  rect: "r",
  ellipse: "e",
  pen: "p",
  highlight: "h",
  text: "t",
  step: "s",
  blur: "b",
  pixelate: "x",
  stamp: "k",
  image: "i",
};

export function newItemId(items: Item[], prefix: string) {
  const taken = new Set(items.map((item) => item.id));
  for (let index = 1; ; index++) {
    const id = `${prefix}${index}`;
    if (!taken.has(id)) return id;
  }
}

/** A rect with positive width and height. */
export function normalized(rect: { x: number; y: number; width: number; height: number }) {
  const x = rect.width < 0 ? rect.x + rect.width : rect.x;
  const y = rect.height < 0 ? rect.y + rect.height : rect.y;
  return { x, y, width: Math.abs(rect.width), height: Math.abs(rect.height) };
}

/** A text item's box padding (0.3 x the font size, as on the Mac), and
 * its line height. */
export function textPadding(fontSize: number) {
  return fontSize * 0.3;
}
export function lineHeight(fontSize: number) {
  return fontSize * 1.25;
}

/** Measures a line of text at a font size, in image pixels; without a
 * canvas to measure with, an estimate. */
export type MeasureText = (line: string, fontSize: number) => number;
const estimate: MeasureText = (line, fontSize) => line.length * fontSize * 0.6;

/** An item's bounding box in image pixels (for selection and hit tests);
 * null for an item this version doesn't draw. Step and stamp sit on their
 * centre; a text's x, y is its box's top left corner. */
export function itemBounds(item: Item, measure: MeasureText = estimate): { x: number; y: number; width: number; height: number } | null {
  switch (item.type) {
    case "arrow":
    case "line": {
      const pad = item.width * 2;
      const x = Math.min(item.from[0], item.to[0]) - pad;
      const y = Math.min(item.from[1], item.to[1]) - pad;
      return { x, y, width: Math.abs(item.to[0] - item.from[0]) + 2 * pad, height: Math.abs(item.to[1] - item.from[1]) + 2 * pad };
    }
    case "rect":
    case "ellipse":
    case "blur":
    case "pixelate":
    case "image":
      return normalized(item);
    case "pen":
    case "highlight": {
      if (item.points.length === 0) return null;
      const xs = item.points.map((point) => point[0]);
      const ys = item.points.map((point) => point[1]);
      const pad = item.width / 2;
      return { x: Math.min(...xs) - pad, y: Math.min(...ys) - pad, width: Math.max(...xs) - Math.min(...xs) + 2 * pad, height: Math.max(...ys) - Math.min(...ys) + 2 * pad };
    }
    case "text": {
      const lines = item.text.split("\n");
      const longest = Math.max(item.fontSize * 0.5, ...lines.map((line) => measure(line, item.fontSize)));
      const pad = textPadding(item.fontSize);
      return { x: item.x, y: item.y, width: longest + 2 * pad, height: lines.length * lineHeight(item.fontSize) + 2 * pad };
    }
    case "step":
      return { x: item.x - item.size / 2, y: item.y - item.size / 2, width: item.size, height: item.size };
    case "stamp":
      return { x: item.x - item.size / 2, y: item.y - item.size / 2, width: item.size, height: item.size };
    default:
      return null;
  }
}

/** The item moved by dx, dy (image pixels). */
export function moveItem(item: Item, dx: number, dy: number): Item {
  switch (item.type) {
    case "arrow":
    case "line":
      return { ...item, from: [item.from[0] + dx, item.from[1] + dy], to: [item.to[0] + dx, item.to[1] + dy] };
    case "pen":
    case "highlight":
      return { ...item, points: item.points.map(([x, y]) => [x + dx, y + dy] as Point) };
    default: {
      const placed = item as Item & { x: number; y: number };
      return { ...placed, x: placed.x + dx, y: placed.y + dy } as Item;
    }
  }
}

/** Distance from a point to a segment. */
export function distanceToSegment(point: Point, from: Point, to: Point) {
  const [px, py] = point;
  const [ax, ay] = from;
  const [bx, by] = to;
  const lengthSquared = (bx - ax) ** 2 + (by - ay) ** 2;
  const t = lengthSquared === 0 ? 0 : Math.max(0, Math.min(1, ((px - ax) * (bx - ax) + (py - ay) * (by - ay)) / lengthSquared));
  return Math.hypot(px - (ax + t * (bx - ax)), py - (ay + t * (by - ay)));
}

/** The topmost drawn item at a point (image pixels), within `slop`. */
export function hitTest(items: Item[], point: Point, slop: number, measure: MeasureText = estimate): Item | null {
  for (let index = items.length - 1; index >= 0; index--) {
    const item = items[index];
    if (!isDrawn(item)) continue;
    if (item.type === "arrow" || item.type === "line") {
      if (distanceToSegment(point, item.from, item.to) <= item.width / 2 + slop) return item;
      continue;
    }
    if (item.type === "pen" || item.type === "highlight") {
      for (let at = 1; at < item.points.length; at++) {
        if (distanceToSegment(point, item.points[at - 1], item.points[at]) <= item.width / 2 + slop) return item;
      }
      continue;
    }
    const bounds = itemBounds(item, measure);
    if (bounds && point[0] >= bounds.x - slop && point[0] <= bounds.x + bounds.width + slop && point[1] >= bounds.y - slop && point[1] <= bounds.y + bounds.height + slop) {
      return item;
    }
  }
  return null;
}

/** 45 degree steps (Shift) for a line from `from`. */
export function snapAngle(from: Point, to: Point): Point {
  const dx = to[0] - from[0];
  const dy = to[1] - from[1];
  const angle = Math.round(Math.atan2(dy, dx) / (Math.PI / 4)) * (Math.PI / 4);
  const length = Math.hypot(dx, dy);
  return [from[0] + Math.cos(angle) * length, from[1] + Math.sin(angle) * length];
}

/** Rectangle of `from`-`to`, square with Shift. */
export function dragRect(from: Point, to: Point, square: boolean) {
  let width = to[0] - from[0];
  let height = to[1] - from[1];
  if (square) {
    const side = Math.max(Math.abs(width), Math.abs(height));
    width = Math.sign(width || 1) * side;
    height = Math.sign(height || 1) * side;
  }
  return normalized({ x: from[0], y: from[1], width, height });
}

/** A rect clamped inside the image. */
export function clampToImage(rect: { x: number; y: number; width: number; height: number }, width: number, height: number) {
  const x = Math.max(0, Math.min(width, rect.x));
  const y = Math.max(0, Math.min(height, rect.y));
  return { x, y, width: Math.max(0, Math.min(width, rect.x + rect.width) - x), height: Math.max(0, Math.min(height, rect.y + rect.height) - y) };
}

/** The editor's colors: red (default), orange, yellow, green, blue,
 * purple, black, white. */
export const COLORS = ["#FF3B30", "#FF9500", "#FFCC00", "#34C759", "#007AFF", "#AF52DE", "#000000", "#FFFFFF"];
export const WIDTHS = [2, 4, 8];
export const FONT_SIZES = [16, 24, 32, 48, 64, 96];
export const DEFAULT_COLOR = COLORS[0];
/** The highlighter is 6 x the chosen width, yellow while the color is
 * still the default red (the Mac's choice). */
export function highlightStyle(color: string, width: number) {
  return { color: color.toUpperCase() === DEFAULT_COLOR ? "#FFCC00" : color, width: width * 6 };
}

/** White or black text, whichever reads better on `background`. */
export function contrastingText(background: string) {
  const value = /^#?([0-9a-f]{6})$/i.exec(background)?.[1];
  if (!value) return "#FFFFFF";
  const [r, g, b] = [0, 2, 4].map((at) => parseInt(value.slice(at, at + 2), 16) / 255);
  const luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
  return luminance > 0.6 ? "#000000" : "#FFFFFF";
}

/** The backdrop's gradient presets (two colors each). */
export const GRADIENTS: [string, string][] = [
  ["#FF2D55", "#5856D6"],
  ["#FF9500", "#FF2D55"],
  ["#34C759", "#007AFF"],
  ["#5AC8FA", "#AF52DE"],
  ["#FFCC00", "#FF9500"],
  ["#1C1C1E", "#48484A"],
];

export function defaultBackdrop(kind: BackdropKind): Backdrop {
  return {
    kind,
    colors: kind === "solid" ? ["#F2F2F7"] : kind === "gradient" ? [...GRADIENTS[0]] : [],
    angle: 135,
    padding: 64,
    cornerRadius: 12,
    shadow: true,
    aspect: "auto",
  };
}

export const DEFAULT_BORDER: Border = { width: 8, color: "#000000", position: "outside", cornerRadius: 0 };
export const DEFAULT_SHADOW: Shadow = { offsetX: 0, offsetY: 12, blur: 30, opacity: 0.4 };

/** The layer files a document's image items need. */
export function layerSources(document: CaptureDocument) {
  return [...new Set(document.items.filter((item): item is ImageItem => item.type === "image").map((item) => item.src))];
}

/** Split's guides: an even grid of `rows` x `columns` over a canvas, as
 * the inner lines (the user drags them from there). */
export function gridGuides(width: number, height: number, rows: number, columns: number) {
  const clamp = (value: number) => Math.max(1, Math.min(10, Math.round(value)));
  const xs = Array.from({ length: clamp(columns) - 1 }, (_, index) => Math.round((width * (index + 1)) / clamp(columns)));
  const ys = Array.from({ length: clamp(rows) - 1 }, (_, index) => Math.round((height * (index + 1)) / clamp(rows)));
  return { xs, ys };
}
