/**
 * Working out what "one monitor of this desktop" can mean, and holding on to
 * the answer across a reconnect.
 *
 * A VNC server may describe its monitor layout (ExtendedDesktopSize) or say
 * nothing at all, in which case a multi-head desktop arrives as one wide
 * framebuffer and the boundary has to be guessed at: found in the pixels by
 * the seam detector, or cut by hand at a plausible width. Those three sources
 * produce one flat list of {@link DisplayOption} rows, which the toolbar's
 * Displays menu and the native View ▸ Displays submenu both render.
 *
 * Kept out of the session view so the matching rules below can be tested
 * without a WebGL context.
 */
import type { DisplayOption, RemoteScreen } from "./types";

/**
 * Ids for the pair the seam detector finds.
 *
 * Negative, like the manual cuts, so they can never collide with a wire
 * screen id, and distinct from the cuts so a remembered choice can tell "the
 * left monitor, wherever the seam turns out to be" from "the leftmost 1920
 * pixels" (see {@link matchDisplay}).
 */
export const DETECTED_LEFT_ID = -101;
export const DETECTED_RIGHT_ID = -102;

/**
 * A remembered monitor choice.
 *
 * Both the id and the rectangle are kept because neither alone survives every
 * way a layout can come back different. See {@link matchDisplay}.
 */
export interface DisplayChoice {
  id: number;
  x: number;
  y: number;
  width: number;
  height: number;
  /** A Boundary computer's display only (see `boundaryDisplays.ts`). */
  name?: string;
}

/**
 * Candidate ways to cut a desktop the server never described into monitors.
 *
 * TightVNC-family servers serve a multi-head desktop as one wide framebuffer
 * and say nothing about where the seams are, so the only honest offer is a
 * short list of plausible cuts: equal halves, and one common monitor width
 * (the widest of 2560/1920/1440 that leaves a usable remainder) on either
 * side, both ways round because nothing says which side the big monitor is
 * on. Ids are negative so they can never collide with a wire screen id.
 */
export function syntheticSplits(w: number, h: number): DisplayOption[] {
  const out: DisplayOption[] = [];
  let id = -1;
  const add = (x: number, width: number, label: string): void => {
    out.push({ id: id--, x, y: 0, width, height: h, label });
  };
  if (w < 1280) return out;
  const half = Math.floor(w / 2);
  add(0, half, `Left half (${half}×${h})`);
  add(half, w - half, `Right half (${w - half}×${h})`);
  for (const mw of [2560, 1920, 1440]) {
    const rest = w - mw;
    if (rest >= 320 && mw !== half) {
      add(0, mw, `Left ${mw}×${h}`);
      add(mw, rest, `Right ${rest}×${h}`);
      if (rest !== mw) {
        add(0, rest, `Left ${rest}×${h}`);
        add(rest, mw, `Right ${mw}×${h}`);
      }
      break; // one width is a menu; three is a wall
    }
  }
  if (w >= 3 * 1024) {
    const t = Math.floor(w / 3);
    add(0, t, `Left third (${t}×${h})`);
    add(t, t, `Middle third (${t}×${h})`);
    add(2 * t, w - 2 * t, `Right third (${w - 2 * t}×${h})`);
  }
  return out;
}

/**
 * Monitor shapes common enough to guess by, most common first: 16:9, 16:10,
 * 4:3, 5:4 and 21:9.
 */
const MONITOR_ASPECTS = [16 / 9, 16 / 10, 4 / 3, 5 / 4, 64 / 27];

/** Ids for the even split, clear of the manual cuts (-1 down) and the detected pair. */
export const GRID_ID_BASE = -201;

/**
 * Guess a row (or column) of identical monitors from the desktop's shape
 * alone, as a TightVNC server sends three 1920x1080 screens as one 5760x1080
 * picture and says nothing more (issue #139). A split is offered only when
 * each share comes out at a whole number of pixels and within 1% of a common
 * monitor shape, so a desktop that is merely wide is not carved up into
 * monitors it does not have. The more common shape wins where two would
 * fit: 7680x1080 is four 1920x1080 screens rather than three 2560x1080
 * ultrawides.
 */
export function guessMonitorGrid(w: number, h: number): DisplayOption[] {
  if (w <= 0 || h <= 0) return [];
  const shaped = (a: number, mw: number, mh: number): boolean => Math.abs(mw / mh - a) / a < 0.01;
  const build = (n: number, across: boolean): DisplayOption[] => {
    const mw = across ? w / n : w;
    const mh = across ? h : h / n;
    return Array.from({ length: n }, (_, i) => ({
      id: GRID_ID_BASE - i,
      x: across ? i * mw : 0,
      y: across ? 0 : i * mh,
      width: mw,
      height: mh,
      label: `Display ${i + 1} (${mw}×${mh})`,
      guess: true,
      short: `${i + 1}/${n}`,
    }));
  };
  for (const a of MONITOR_ASPECTS) {
    for (let n = 2; n <= 6; n++) {
      if (w % n === 0 && shaped(a, w / n, h)) return build(n, true);
    }
  }
  for (const a of MONITOR_ASPECTS) {
    for (let n = 2; n <= 4; n++) {
      if (h % n === 0 && shaped(a, w, h / n)) return build(n, false);
    }
  }
  return [];
}

/** A rectangle in framebuffer pixels. */
export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * The rows the Displays menus offer: the server's own monitor layout when it
 * sent one; else the detected pair when detection found one, on top of
 * synthetic width splits, so a TightVNC-style multi-head desktop is still
 * separable by hand when detection has nothing to see.
 *
 * `detected` is the pair of monitor rectangles read from the picture (see
 * render/seams.ts `detectMonitors`), in framebuffer pixels, or null. Each
 * keeps its own height, so a shorter monitor is offered without the black
 * area under it. A pair that does not fit inside `size` was read from a
 * desktop of another size and is ignored. `size` is null before the first
 * frame has told us how big the desktop is.
 */
export function buildDisplayOptions(
  screens: RemoteScreen[],
  size: { w: number; h: number } | null,
  detected: readonly Rect[] | null,
): DisplayOption[] {
  if (screens.length >= 2) return screens;
  if (!size) return [];
  const opts: DisplayOption[] = [];
  // An even split by monitor shape. Three or more go first and stand in for
  // the detected pair: the seam detector only ever finds two monitors, which
  // on a row of three is the wrong answer however good its seam. A pair goes
  // after the detected one, which reads the real seam and usually duplicates
  // it anyway.
  const grid = guessMonitorGrid(size.w, size.h);
  const row = grid.length >= 3;
  if (row) opts.push(...grid);
  const inside = (r: Rect): boolean =>
    r.width > 0 &&
    r.height > 0 &&
    r.x >= 0 &&
    r.y >= 0 &&
    r.x + r.width <= size.w &&
    r.y + r.height <= size.h;
  if (!row && detected && detected.length === 2 && detected.every(inside)) {
    const ids = [DETECTED_LEFT_ID, DETECTED_RIGHT_ID];
    detected.forEach((r, i) => {
      opts.push({
        id: ids[i],
        x: r.x,
        y: r.y,
        width: r.width,
        height: r.height,
        label: `Display ${i + 1} (detected, ${r.width}×${r.height})`,
      });
    });
  }
  // Manual cuts that duplicate the detected pair would read as a choice where
  // there is none; drop them.
  const same = (a: Rect, b: Rect): boolean =>
    a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
  for (const s of row ? [] : grid) {
    if (!opts.some((o) => same(o, s))) opts.push(s);
  }
  for (const s of syntheticSplits(size.w, size.h)) {
    if (!opts.some((o) => same(o, s))) opts.push(s);
  }
  return opts;
}

/**
 * Find the row a remembered choice now refers to, or null when the desktop has
 * changed enough that it no longer refers to anything.
 *
 * Two of the three id ranges are an identity, and those are matched by id
 * first: a wire screen id names a monitor the server keeps track of wherever
 * it moves it to, and the detected pair names "the left one" and "the right
 * one" however far the seam drifts between runs. Only if the id is gone does
 * the rectangle stand in, which is the graceful case where detection came back
 * empty and the equivalent manual cut is all that is left.
 *
 * A manual cut has no identity: its id only ever meant "the nth guess at this
 * width", so on a desktop of another size it would name a different rectangle
 * entirely. Those match on the rectangle alone, which still finds the same
 * pixels wherever they are still on offer.
 */
export function matchDisplay(
  want: DisplayChoice | null,
  options: DisplayOption[],
): DisplayOption | null {
  if (!want) return null;
  const byRect = (): DisplayOption | null =>
    options.find(
      (o) => o.x === want.x && o.y === want.y && o.width === want.width && o.height === want.height,
    ) ?? null;
  const isIdentity =
    want.id >= 0 || want.id === DETECTED_LEFT_ID || want.id === DETECTED_RIGHT_ID;
  if (!isIdentity) return byRect();
  return options.find((o) => o.id === want.id) ?? byRect();
}

/** Narrow a chosen row down to what is worth remembering about it. */
export function toChoice(option: DisplayOption | null | undefined): DisplayChoice | null {
  if (!option) return null;
  const { id, x, y, width, height } = option;
  return { id, x, y, width, height };
}

/**
 * A real layout goes in reading order (left to right, top to bottom), so
 * "Display 1" is the leftmost monitor rather than whichever id the server
 * listed first. Synthetic splits keep their authored order: sorting them by x
 * would interleave every "Left ..." variant ahead of every "Right".
 */
export function orderDisplays(options: DisplayOption[], layoutKnown: boolean): DisplayOption[] {
  return layoutKnown ? [...options].sort((a, b) => a.x - b.x || a.y - b.y) : options;
}

/** What a row is called in a menu, falling back to its position in the list. */
export function displayLabel(option: DisplayOption, index: number): string {
  return option.label ?? `Display ${index + 1} (${option.width}×${option.height})`;
}
