// Draws a capture document (src/lib/captureDocument.ts) onto canvases:
// the editor's view and the export, which are the same picture.
//
// Items draw in array order onto a full-size copy of the image. Blur and
// pixelate replace the pixels under them with ones computed from what's
// drawn before them (the image and earlier items) through ImageData, so
// the export never holds the original pixels there: nothing is layered
// with a CSS filter. The crop and the backdrop come last (canvasOf).

import {
  borderPixels,
  canvasOf,
  contentRect,
  contrastingText,
  frameRadius,
  isDrawn,
  lineHeight,
  STAMP_GLYPHS,
  textPadding,
  type CaptureDocument,
  type Item,
  type Point,
} from "./captureDocument.ts";

/** Blur's Gaussian sigma and pixelate's block, in image pixels. */
export const BLUR_SIGMA = 12;
export const PIXEL_BLOCK = 12;
/** The blurred-edges backdrop's sigma. */
const BACKDROP_SIGMA = 40;

export const FONT_FAMILY = `"Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, "Noto Sans", Ubuntu, Cantarell, sans-serif`;
const EMOJI_FONT = `"Segoe UI Emoji", "Noto Color Emoji", "Apple Color Emoji", sans-serif`;

export function textFont(fontSize: number) {
  return `600 ${fontSize}px ${FONT_FAMILY}`;
}

type Context = CanvasRenderingContext2D;

export function makeCanvas(width: number, height: number) {
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width));
  canvas.height = Math.max(1, Math.round(height));
  return canvas;
}

function context(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext("2d", { willReadFrequently: true });
  if (!ctx) throw new Error("No 2D canvas");
  return ctx;
}

/** For the editor's view: canvases that stay on the GPU, unlike the
 * export's, whose pixels are read back. */
function viewContext(canvas: HTMLCanvasElement) {
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("No 2D canvas");
  return ctx;
}

let measuring: Context | null = null;
/** A line's width at a font size, for text boxes and hit tests. */
export function measureLine(line: string, fontSize: number) {
  measuring ??= context(makeCanvas(1, 1));
  measuring.font = textFont(fontSize);
  return measuring.measureText(line).width;
}

/** Smooth freehand: quadratic curves through the points' midpoints. */
function strokePath(ctx: Context, points: Point[]) {
  ctx.beginPath();
  if (points.length === 0) return;
  ctx.moveTo(points[0][0], points[0][1]);
  if (points.length < 3) {
    for (const point of points.slice(1)) ctx.lineTo(point[0], point[1]);
    if (points.length === 1) ctx.lineTo(points[0][0] + 0.01, points[0][1]);
    return;
  }
  for (let index = 1; index < points.length - 1; index++) {
    const [x, y] = points[index];
    const [nx, ny] = points[index + 1];
    ctx.quadraticCurveTo(x, y, (x + nx) / 2, (y + ny) / 2);
  }
  const last = points[points.length - 1];
  ctx.lineTo(last[0], last[1]);
}

export function roundedRect(ctx: Context, x: number, y: number, width: number, height: number, radius: number) {
  const r = Math.max(0, Math.min(radius, Math.abs(width) / 2, Math.abs(height) / 2));
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.lineTo(x + width - r, y);
  ctx.arcTo(x + width, y, x + width, y + r, r);
  ctx.lineTo(x + width, y + height - r);
  ctx.arcTo(x + width, y + height, x + width - r, y + height, r);
  ctx.lineTo(x + r, y + height);
  ctx.arcTo(x, y + height, x, y + height - r, r);
  ctx.lineTo(x, y + r);
  ctx.arcTo(x, y, x + r, y, r);
  ctx.closePath();
}

function drawArrow(ctx: Context, from: Point, to: Point, width: number, color: string) {
  const angle = Math.atan2(to[1] - from[1], to[0] - from[0]);
  const length = Math.hypot(to[0] - from[0], to[1] - from[1]);
  const head = Math.min(Math.max(width * 4, 14), length * 0.6 || width * 4);
  const spread = Math.PI / 7;
  const base: Point = [to[0] - Math.cos(angle) * head * 0.8, to[1] - Math.sin(angle) * head * 0.8];
  ctx.strokeStyle = color;
  ctx.fillStyle = color;
  ctx.lineWidth = width;
  ctx.lineCap = "round";
  ctx.beginPath();
  ctx.moveTo(from[0], from[1]);
  ctx.lineTo(base[0], base[1]);
  ctx.stroke();
  ctx.beginPath();
  ctx.moveTo(to[0], to[1]);
  ctx.lineTo(to[0] - Math.cos(angle - spread) * head, to[1] - Math.sin(angle - spread) * head);
  ctx.lineTo(to[0] - Math.cos(angle + spread) * head, to[1] - Math.sin(angle + spread) * head);
  ctx.closePath();
  ctx.fill();
}

/** The whole pixels a box touches, inside the image. */
export function pixelBox(item: { x: number; y: number; width: number; height: number }, width: number, height: number) {
  const left = Math.max(0, Math.floor(Math.min(item.x, item.x + item.width)));
  const top = Math.max(0, Math.floor(Math.min(item.y, item.y + item.height)));
  const right = Math.min(width, Math.ceil(Math.max(item.x, item.x + item.width)));
  const bottom = Math.min(height, Math.ceil(Math.max(item.y, item.y + item.height)));
  return right > left && bottom > top ? { x: left, y: top, width: right - left, height: bottom - top } : null;
}

/** Box sizes for three box blurs that approximate a Gaussian of `sigma`. */
function boxesForGauss(sigma: number, passes = 3) {
  const ideal = Math.sqrt((12 * sigma * sigma) / passes + 1);
  let lower = Math.floor(ideal);
  if (lower % 2 === 0) lower--;
  const upper = lower + 2;
  const m = Math.round((12 * sigma * sigma - passes * lower * lower - 4 * passes * lower - 3 * passes) / (-4 * lower - 4));
  return Array.from({ length: passes }, (_, index) => (index < m ? lower : upper));
}

/** One horizontal and one vertical box blur pass, edges clamped. */
function boxBlur(source: Float32Array, target: Float32Array, width: number, height: number, radius: number) {
  const size = radius * 2 + 1;
  // Horizontal into target.
  for (let y = 0; y < height; y++) {
    for (let channel = 0; channel < 4; channel++) {
      let sum = 0;
      const row = y * width;
      for (let offset = -radius; offset <= radius; offset++) sum += source[(row + Math.min(width - 1, Math.max(0, offset))) * 4 + channel];
      for (let x = 0; x < width; x++) {
        target[(row + x) * 4 + channel] = sum / size;
        const out = Math.max(0, x - radius);
        const into = Math.min(width - 1, x + radius + 1);
        sum += source[(row + into) * 4 + channel] - source[(row + out) * 4 + channel];
      }
    }
  }
  // Vertical back into source.
  for (let x = 0; x < width; x++) {
    for (let channel = 0; channel < 4; channel++) {
      let sum = 0;
      for (let offset = -radius; offset <= radius; offset++) sum += target[(Math.min(height - 1, Math.max(0, offset)) * width + x) * 4 + channel];
      for (let y = 0; y < height; y++) {
        source[(y * width + x) * 4 + channel] = sum / size;
        const out = Math.max(0, y - radius);
        const into = Math.min(height - 1, y + radius + 1);
        sum += target[(into * width + x) * 4 + channel] - target[(out * width + x) * 4 + channel];
      }
    }
  }
}

/** Gaussian blur (three box passes) of RGBA pixels, in place. */
export function gaussianBlur(pixels: Uint8ClampedArray, width: number, height: number, sigma: number) {
  const values = Float32Array.from(pixels);
  const scratch = new Float32Array(values.length);
  for (const box of boxesForGauss(sigma)) boxBlur(values, scratch, width, height, (box - 1) / 2);
  for (let index = 0; index < pixels.length; index++) pixels[index] = values[index];
}

/** Each block's pixels replaced by their average, blocks counted from the
 * box's top left. */
export function pixelate(pixels: Uint8ClampedArray, width: number, height: number, block: number) {
  for (let top = 0; top < height; top += block) {
    for (let left = 0; left < width; left += block) {
      const bottom = Math.min(height, top + block);
      const right = Math.min(width, left + block);
      const sums = [0, 0, 0, 0];
      const count = (bottom - top) * (right - left);
      for (let y = top; y < bottom; y++) for (let x = left; x < right; x++) for (let c = 0; c < 4; c++) sums[c] += pixels[(y * width + x) * 4 + c];
      const average = sums.map((sum) => Math.round(sum / count));
      for (let y = top; y < bottom; y++) for (let x = left; x < right; x++) for (let c = 0; c < 4; c++) pixels[(y * width + x) * 4 + c] = average[c];
    }
  }
}

/** Blur or pixelate the box on `ctx`'s canvas from what's there now. A
 * blur reads a margin around the box (edges clamped to the image) and
 * writes only the box. */
function redact(ctx: Context, item: { type: "blur" | "pixelate"; x: number; y: number; width: number; height: number; block?: number }) {
  const { width: imageWidth, height: imageHeight } = ctx.canvas;
  const box = pixelBox(item, imageWidth, imageHeight);
  if (!box) return;
  if (item.type === "pixelate") {
    const data = ctx.getImageData(box.x, box.y, box.width, box.height);
    const block = typeof item.block === "number" && Number.isFinite(item.block) ? Math.max(Math.round(item.block), 1) : PIXEL_BLOCK;
    pixelate(data.data, box.width, box.height, block);
    ctx.putImageData(data, box.x, box.y);
    return;
  }
  const margin = BLUR_SIGMA * 3;
  const outer = pixelBox({ x: box.x - margin, y: box.y - margin, width: box.width + 2 * margin, height: box.height + 2 * margin }, imageWidth, imageHeight)!;
  const data = ctx.getImageData(outer.x, outer.y, outer.width, outer.height);
  gaussianBlur(data.data, outer.width, outer.height, BLUR_SIGMA);
  ctx.putImageData(data, outer.x, outer.y, box.x - outer.x, box.y - outer.y, box.width, box.height);
}

/** `redact` for the view: the part around the box is worked on in a small
 * canvas of its own, so the big one is never read back (browsers move a
 * canvas that is off the GPU). */
function redactInView(ctx: Context, item: Extract<Item, { type: "blur" | "pixelate" }>) {
  const { width: imageWidth, height: imageHeight } = ctx.canvas;
  const box = pixelBox(item, imageWidth, imageHeight);
  if (!box) return;
  const margin = item.type === "blur" ? BLUR_SIGMA * 3 : 0;
  const outer = pixelBox({ x: box.x - margin, y: box.y - margin, width: box.width + 2 * margin, height: box.height + 2 * margin }, imageWidth, imageHeight)!;
  const part = makeCanvas(outer.width, outer.height);
  const partContext = context(part);
  partContext.drawImage(ctx.canvas, outer.x, outer.y, outer.width, outer.height, 0, 0, outer.width, outer.height);
  redact(partContext, { ...item, x: box.x - outer.x, y: box.y - outer.y, width: box.width, height: box.height });
  // In place of what's there, not over it.
  ctx.clearRect(box.x, box.y, box.width, box.height);
  ctx.drawImage(part, box.x - outer.x, box.y - outer.y, box.width, box.height, box.x, box.y, box.width, box.height);
}

/** Combine's layer images by their `src`. */
export type Layers = Map<string, CanvasImageSource>;

export function drawItem(ctx: Context, item: Item, layers?: Layers, inView = false) {
  ctx.save();
  switch (item.type) {
    case "arrow":
      drawArrow(ctx, item.from, item.to, item.width, item.color);
      break;
    case "line":
      ctx.strokeStyle = item.color;
      ctx.lineWidth = item.width;
      ctx.lineCap = "round";
      ctx.beginPath();
      ctx.moveTo(item.from[0], item.from[1]);
      ctx.lineTo(item.to[0], item.to[1]);
      ctx.stroke();
      break;
    case "rect":
    case "ellipse": {
      const lineWidth = typeof item.lineWidth === "number" ? item.lineWidth : 4;
      if (item.type === "rect") roundedRect(ctx, item.x, item.y, item.width, item.height, Number(item.cornerRadius ?? 0));
      else {
        ctx.beginPath();
        ctx.ellipse(item.x + item.width / 2, item.y + item.height / 2, Math.abs(item.width / 2), Math.abs(item.height / 2), 0, 0, Math.PI * 2);
      }
      if (item.fill) {
        ctx.fillStyle = item.fill;
        ctx.fill();
      }
      ctx.strokeStyle = item.color;
      ctx.lineWidth = lineWidth;
      ctx.lineJoin = "round";
      ctx.stroke();
      break;
    }
    case "pen":
      ctx.strokeStyle = item.color;
      ctx.lineWidth = item.width;
      ctx.lineCap = "round";
      ctx.lineJoin = "round";
      strokePath(ctx, item.points);
      ctx.stroke();
      break;
    case "highlight":
      ctx.globalCompositeOperation = "multiply";
      ctx.globalAlpha = 0.55;
      ctx.strokeStyle = item.color;
      ctx.lineWidth = item.width;
      ctx.lineCap = "square";
      ctx.lineJoin = "round";
      strokePath(ctx, item.points);
      ctx.stroke();
      break;
    case "text": {
      const pad = textPadding(item.fontSize);
      const lines = item.text.split("\n");
      const height = lineHeight(item.fontSize);
      ctx.font = textFont(item.fontSize);
      const width = Math.max(item.fontSize * 0.5, ...lines.map((line) => ctx.measureText(line).width));
      if (item.background) {
        ctx.fillStyle = item.background;
        roundedRect(ctx, item.x, item.y, width + 2 * pad, lines.length * height + 2 * pad, item.fontSize * 0.2);
        ctx.fill();
      }
      ctx.fillStyle = item.background ? contrastingText(item.background) : item.color;
      ctx.textBaseline = "middle";
      lines.forEach((line, index) => ctx.fillText(line, item.x + pad, item.y + pad + height * (index + 0.5)));
      break;
    }
    case "step": {
      ctx.fillStyle = item.color;
      ctx.beginPath();
      ctx.arc(item.x, item.y, item.size / 2, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = contrastingText(item.color);
      ctx.font = `700 ${Math.round(item.size * 0.55)}px ${FONT_FAMILY}`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(item.number), item.x, item.y + item.size * 0.03);
      break;
    }
    case "blur":
    case "pixelate":
      if (inView) redactInView(ctx, item);
      else redact(ctx, item);
      break;
    case "stamp":
      ctx.font = `${Math.round(item.size * 0.85)}px ${EMOJI_FONT}`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(STAMP_GLYPHS[item.symbol] ?? "", item.x, item.y);
      break;
    case "image": {
      const layer = layers?.get(item.src);
      if (layer) {
        ctx.imageSmoothingQuality = "high";
        ctx.drawImage(layer, item.x, item.y, item.width, item.height);
      }
      break;
    }
    default:
      break;
  }
  ctx.restore();
}

/** The image with every drawn item, full size, before crop and backdrop. */
export function renderLayers(document: CaptureDocument, image: CanvasImageSource, skip?: string, layers?: Layers) {
  const canvas = makeCanvas(document.image.width, document.image.height);
  const ctx = context(canvas);
  ctx.drawImage(image, 0, 0, document.image.width, document.image.height);
  for (const item of document.items) {
    if (isDrawn(item) && item.id !== skip) drawItem(ctx, item, layers);
  }
  return canvas;
}

/** CSS's gradient line: 0 degrees points up, 90 right; it spans the
 * canvas so the corners get the end colors. */
function gradientLine(width: number, height: number, degrees: number) {
  const angle = (degrees * Math.PI) / 180;
  const dx = Math.sin(angle);
  const dy = -Math.cos(angle);
  const half = (Math.abs(width * dx) + Math.abs(height * dy)) / 2;
  const cx = width / 2;
  const cy = height / 2;
  return [cx - dx * half, cy - dy * half, cx + dx * half, cy + dy * half] as const;
}

/** The export: the content (the crop of the layers) on its backdrop,
 * with its border and shadow (docs/checks-and-extras.md, part 4). */
export function composeExport(document: CaptureDocument, layers: HTMLCanvasElement) {
  const canvas = canvasOf(document);
  const output = makeCanvas(canvas.width, canvas.height);
  compose(context(output), document, layers);
  return output;
}

/** `composeExport` onto an empty canvas of the export's size. */
function compose(ctx: Context, document: CaptureDocument, layers: HTMLCanvasElement, inView = false) {
  const canvas = canvasOf(document);
  const content = contentRect(document);
  const backdrop = document.backdrop;
  const border = document.border ?? null;
  const contentWidth = Math.round(content.width);
  const contentHeight = Math.round(content.height);
  if (!backdrop && !border && !document.shadow) {
    ctx.drawImage(layers, content.x, content.y, content.width, content.height, 0, 0, canvas.width, canvas.height);
    return;
  }
  // The background.
  if (backdrop?.kind === "solid") {
    ctx.fillStyle = backdrop.colors[0] ?? "#F2F2F7";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
  } else if (backdrop?.kind === "gradient") {
    const [x0, y0, x1, y1] = gradientLine(canvas.width, canvas.height, backdrop.angle);
    const gradient = ctx.createLinearGradient(x0, y0, x1, y1);
    gradient.addColorStop(0, backdrop.colors[0] ?? "#FF2D55");
    gradient.addColorStop(1, backdrop.colors[1] ?? backdrop.colors[0] ?? "#5856D6");
    ctx.fillStyle = gradient;
    ctx.fillRect(0, 0, canvas.width, canvas.height);
  } else if (backdrop) {
    // The image's own edges: the content scaled to fill, blurred.
    const scale = 1 / 8;
    const small = makeCanvas(canvas.width * scale, canvas.height * scale);
    const smallContext = inView ? viewContext(small) : context(small);
    const fill = Math.max(small.width / content.width, small.height / content.height);
    const drawnWidth = content.width * fill;
    const drawnHeight = content.height * fill;
    smallContext.drawImage(layers, content.x, content.y, content.width, content.height, (small.width - drawnWidth) / 2, (small.height - drawnHeight) / 2, drawnWidth, drawnHeight);
    const data = smallContext.getImageData(0, 0, small.width, small.height);
    gaussianBlur(data.data, small.width, small.height, BACKDROP_SIGMA * scale);
    smallContext.putImageData(data, 0, 0);
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(small, 0, 0, canvas.width, canvas.height);
  }
  // The frame: the image, and around it an outside border.
  const outside = border && border.position === "outside" ? borderPixels(border) : 0;
  const frameX = canvas.contentX - outside;
  const frameY = canvas.contentY - outside;
  const frameWidth = contentWidth + 2 * outside;
  const frameHeight = contentHeight + 2 * outside;
  const radius = frameRadius(document);
  const shadow = backdrop ? (backdrop.shadow ? { offsetX: 0, offsetY: 12, blur: 40, opacity: 0.4 } : null) : (document.shadow ?? null);
  if (shadow) {
    ctx.save();
    ctx.shadowColor = `rgba(0, 0, 0, ${Math.max(0, Math.min(1, shadow.opacity))})`;
    ctx.shadowBlur = Math.max(0, shadow.blur);
    ctx.shadowOffsetX = shadow.offsetX;
    ctx.shadowOffsetY = shadow.offsetY;
    ctx.fillStyle = border && outside ? border.color : "#000000";
    roundedRect(ctx, frameX, frameY, frameWidth, frameHeight, radius);
    ctx.fill();
    ctx.restore();
  }
  if (border && outside) {
    ctx.fillStyle = border.color;
    roundedRect(ctx, frameX, frameY, frameWidth, frameHeight, radius);
    ctx.fill();
  }
  const imageRadius = Math.max(0, radius - outside);
  ctx.save();
  roundedRect(ctx, canvas.contentX, canvas.contentY, contentWidth, contentHeight, imageRadius);
  ctx.clip();
  ctx.drawImage(layers, content.x, content.y, content.width, content.height, canvas.contentX, canvas.contentY, contentWidth, contentHeight);
  ctx.restore();
  if (border && !outside) {
    // Inside: a ring over the image's edge.
    const width = Math.min(borderPixels(border), contentWidth / 2, contentHeight / 2);
    ctx.save();
    ctx.fillStyle = border.color;
    const inner = new Path2D();
    const innerRadius = Math.max(0, imageRadius - width);
    const x = canvas.contentX + width;
    const y = canvas.contentY + width;
    const w = contentWidth - 2 * width;
    const h = contentHeight - 2 * width;
    const r = Math.max(0, Math.min(innerRadius, w / 2, h / 2));
    inner.moveTo(x + r, y);
    inner.arcTo(x + w, y, x + w, y + h, r);
    inner.arcTo(x + w, y + h, x, y + h, r);
    inner.arcTo(x, y + h, x, y, r);
    inner.arcTo(x, y, x + w, y, r);
    inner.closePath();
    const outer = new Path2D();
    const or = Math.max(0, Math.min(imageRadius, contentWidth / 2, contentHeight / 2));
    const ox = canvas.contentX;
    const oy = canvas.contentY;
    outer.moveTo(ox + or, oy);
    outer.arcTo(ox + contentWidth, oy, ox + contentWidth, oy + contentHeight, or);
    outer.arcTo(ox + contentWidth, oy + contentHeight, ox, oy + contentHeight, or);
    outer.arcTo(ox, oy + contentHeight, ox, oy, or);
    outer.arcTo(ox, oy, ox + contentWidth, oy, or);
    outer.closePath();
    outer.addPath(inner);
    ctx.fill(outer, "evenodd");
    ctx.restore();
  }
}

/** The editor's view: the export's picture, drawn again on every pointer
 * move. It keeps the image with the items that didn't change since the
 * last draw, so a drag draws the dragged item (and those above it) only. */
export class CaptureView {
  private base = makeCanvas(1, 1);
  private work = makeCanvas(1, 1);
  private picture = makeCanvas(1, 1);
  /** What `base` shows. */
  private image: CanvasImageSource | null = null;
  private layers: Layers | undefined;
  private inBase: Item[] = [];
  /** The items of the last draw. */
  private last: Item[] = [];

  /** Draws the export over all of `target`. */
  draw(target: Context, document: CaptureDocument, image: CanvasImageSource, skip?: string, layers?: Layers) {
    const content = this.content(document, image, skip, layers);
    const { width, height } = target.canvas;
    target.imageSmoothingQuality = "high";
    if (!document.backdrop && !document.border && !document.shadow) {
      const crop = contentRect(document);
      target.drawImage(content, crop.x, crop.y, crop.width, crop.height, 0, 0, width, height);
      return;
    }
    const size = canvasOf(document);
    const ctx = resized(this.picture, size.width, size.height);
    ctx.clearRect(0, 0, size.width, size.height);
    compose(ctx, document, content, true);
    target.drawImage(this.picture, 0, 0, width, height);
  }

  /** The image with its items, full size. */
  private content(document: CaptureDocument, image: CanvasImageSource, skip?: string, layers?: Layers) {
    const { width, height } = document.image;
    const items = document.items.filter((item) => isDrawn(item) && item.id !== skip);
    const steady = sameStart(items, this.last);
    this.last = items;
    const isStale = this.image !== image || this.layers !== layers || this.base.width !== width || this.base.height !== height || sameStart(items, this.inBase) < this.inBase.length;
    const base = resized(this.base, width, height);
    if (isStale) {
      base.clearRect(0, 0, width, height);
      base.drawImage(image, 0, 0, width, height);
      this.image = image;
      this.layers = layers;
      this.inBase = [];
    }
    for (const item of items.slice(this.inBase.length, steady)) {
      drawItem(base, item, layers, true);
      this.inBase.push(item);
    }
    const moving = items.slice(this.inBase.length);
    if (moving.length === 0) return this.base;
    const work = resized(this.work, width, height);
    work.clearRect(0, 0, width, height);
    work.drawImage(this.base, 0, 0);
    for (const item of moving) drawItem(work, item, layers, true);
    return this.work;
  }
}

/** How many items `a` and `b` start with in common. */
function sameStart(a: Item[], b: Item[]) {
  let count = 0;
  while (count < a.length && count < b.length && a[count] === b[count]) count++;
  return count;
}

/** `canvas`'s context, at that size (a size that changes empties it). */
function resized(canvas: HTMLCanvasElement, width: number, height: number) {
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  return viewContext(canvas);
}

/** The export as PNG bytes. */
export function exportPng(document: CaptureDocument, image: CanvasImageSource, layers?: Layers): Promise<Uint8Array> {
  const output = composeExport(document, renderLayers(document, image, undefined, layers));
  return new Promise((resolve, reject) => {
    output.toBlob((blob) => {
      if (!blob) return reject(new Error("The image couldn't be exported."));
      blob.arrayBuffer().then((buffer) => resolve(new Uint8Array(buffer)), reject);
    }, "image/png");
  });
}

/** The body editor_save takes: the document's JSON with its length first
 * (4 bytes, big-endian), then the PNG. */
export function exportBody(document: CaptureDocument, png: Uint8Array) {
  const json = new TextEncoder().encode(JSON.stringify(document));
  const body = new Uint8Array(4 + json.length + png.length);
  new DataView(body.buffer).setUint32(0, json.length);
  body.set(json, 4);
  body.set(png, 4 + json.length);
  return body;
}
