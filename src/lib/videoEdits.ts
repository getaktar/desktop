// The trim editor's edit list (the Mac repo's docs/recording-tools.md,
// part 3): the same rules as src-tauri/src/video_edit/edits.rs, which
// renders it. `ranges` are the kept parts of the source in seconds, in
// order; `muted` are source times without sound; `speed` is for the whole
// video. Pure functions, tested in videoEdits.test.ts (`pnpm test`).

export type Range = [number, number];

export interface Edits {
  version: number;
  duration: number;
  ranges: Range[];
  muted: Range[];
  speed: number;
}

export const SPEEDS = [0.5, 1, 1.5, 2] as const;
/** Kept parts shorter than this are dropped, and edges closer than this meet. */
export const MIN_RANGE = 0.05;

/** Sorted, merged, clipped to 0..duration, without tiny pieces. */
export function tidy(ranges: Range[], duration: number): Range[] {
  const list = ranges
    .filter(([start, end]) => Number.isFinite(start) && Number.isFinite(end))
    .map(([start, end]): Range => [Math.min(Math.max(start, 0), duration), Math.min(Math.max(end, 0), duration)])
    .filter(([start, end]) => end - start >= MIN_RANGE)
    .sort((a, b) => a[0] - b[0]);
  const merged: Range[] = [];
  for (const range of list) {
    const last = merged[merged.length - 1];
    if (last && range[0] <= last[1] + MIN_RANGE) last[1] = Math.max(last[1], range[1]);
    else merged.push([range[0], range[1]]);
  }
  return merged;
}

/** The kept parts of `duration` seconds trimmed to start..end with `cuts` out. */
export function keptRanges(duration: number, start: number, end: number, cuts: Range[]): Range[] {
  let kept = tidy([[start, end]], duration);
  for (const cut of tidy(cuts, duration)) {
    kept = kept.flatMap((range): Range[] => {
      if (cut[1] <= range[0] || cut[0] >= range[1]) return [range];
      return ([[range[0], cut[0]], [cut[1], range[1]]] as Range[]).filter(([a, b]) => b - a >= MIN_RANGE);
    });
  }
  return kept;
}

export function original(duration: number): Edits {
  return { version: 1, duration, ranges: [[0, duration]], muted: [], speed: 1 };
}

/** Read leniently, as edits.rs does. */
export function normalized(edits: Partial<Edits> | null | undefined, duration: number): Edits {
  const length = Number.isFinite(duration) && duration > 0 ? duration : 0;
  const ranges = tidy(edits?.ranges ?? [], length);
  const speed = SPEEDS.find((value) => Math.abs(value - (edits?.speed ?? 1)) < 1e-9) ?? 1;
  return { version: 1, duration: length, ranges: ranges.length ? ranges : [[0, length]], muted: tidy(edits?.muted ?? [], length), speed };
}

/** The muted parts that are kept. */
export function mutedKept(edits: Edits): Range[] {
  const list: Range[] = [];
  for (const muted of edits.muted) {
    for (const range of edits.ranges) {
      const start = Math.max(muted[0], range[0]);
      const end = Math.min(muted[1], range[1]);
      if (end - start >= MIN_RANGE / 2) list.push([start, end]);
    }
  }
  return list;
}

export function isUnchanged(edits: Edits): boolean {
  const [first] = edits.ranges;
  const whole = edits.ranges.length === 1 && first[0] <= MIN_RANGE && first[1] >= edits.duration - MIN_RANGE;
  return whole && Math.abs(edits.speed - 1) < 1e-9 && mutedKept(edits).length === 0;
}

export function outputDuration(edits: Edits): number {
  return edits.ranges.reduce((sum, [start, end]) => sum + end - start, 0) / edits.speed;
}

/** Where source time `t` lands in the result, or null when it's cut. */
export function toOutput(edits: Edits, t: number): number | null {
  let before = 0;
  for (const [start, end] of edits.ranges) {
    if (t >= start && t <= end) return (before + t - start) / edits.speed;
    before += end - start;
  }
  return null;
}

/** The source time shown at `t` seconds of the result. */
export function toSource(edits: Edits, t: number): number {
  let left = Math.max(0, t * edits.speed);
  for (const [start, end] of edits.ranges) {
    if (left <= end - start) return start + left;
    left -= end - start;
  }
  return edits.ranges[edits.ranges.length - 1]?.[1] ?? 0;
}

export function isMutedAt(edits: Pick<Edits, "muted">, t: number): boolean {
  return edits.muted.some(([start, end]) => t >= start && t < end);
}

/** The cut parts between kept ones (not the trimmed ends). */
export function gaps(edits: Edits): Range[] {
  const list: Range[] = [];
  for (let index = 1; index < edits.ranges.length; index++) list.push([edits.ranges[index - 1][1], edits.ranges[index][0]]);
  return list;
}

/** The trimmed start and end: the first kept part's start, the last one's end. */
export function trimOf(edits: Edits): Range {
  return [edits.ranges[0]?.[0] ?? 0, edits.ranges[edits.ranges.length - 1]?.[1] ?? edits.duration];
}

/** Moves the start or end handle; the cuts in between stay. */
export function trim(edits: Edits, start: number, end: number): Edits {
  const cuts = gaps(edits);
  const ranges = keptRanges(edits.duration, start, end, cuts);
  return ranges.length ? { ...edits, ranges } : edits;
}

/** Cuts `range` out. Nothing happens when that would leave nothing. */
export function cut(edits: Edits, range: Range): Edits {
  const [start, end] = trimOf(edits);
  const ranges = keptRanges(edits.duration, start, end, [...gaps(edits), range]);
  return ranges.length ? { ...edits, ranges } : edits;
}

/** The cut part at source time `t` (between kept parts), if any. */
export function gapAt(edits: Edits, t: number): Range | null {
  return gaps(edits).find(([start, end]) => t >= start && t <= end) ?? null;
}

/** Puts a cut part back. */
export function restore(edits: Edits, gap: Range): Edits {
  return { ...edits, ranges: tidy([...edits.ranges, gap], edits.duration) };
}

/** Mutes (or with `on` false, unmutes) a range of the source. */
export function mute(edits: Edits, range: Range, on = true): Edits {
  if (on) return { ...edits, muted: tidy([...edits.muted, range], edits.duration) };
  const muted = edits.muted.flatMap((part): Range[] => {
    if (range[1] <= part[0] || range[0] >= part[1]) return [part];
    return ([[part[0], range[0]], [range[1], part[1]]] as Range[]).filter(([a, b]) => b - a >= MIN_RANGE);
  });
  return { ...edits, muted };
}

/** The whole video muted (the toggle), as opposed to some ranges. */
export function isAllMuted(edits: Edits): boolean {
  return edits.muted.length === 1 && edits.muted[0][0] <= MIN_RANGE && edits.muted[0][1] >= edits.duration - MIN_RANGE;
}

export function muteAll(edits: Edits, on: boolean): Edits {
  return { ...edits, muted: on ? [[0, edits.duration]] : [] };
}

export function withSpeed(edits: Edits, speed: number): Edits {
  return { ...edits, speed: SPEEDS.find((value) => value === speed) ?? 1 };
}

/** Where playback goes next from source time `t`: inside a kept part it
 * stays, in a cut part it jumps to the next kept part, past the end null. */
export function playable(edits: Edits, t: number): number | null {
  for (const [start, end] of edits.ranges) {
    if (t < start) return start;
    if (t < end - 0.01) return t;
  }
  return null;
}
