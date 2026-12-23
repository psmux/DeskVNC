/**
 * Scrollbar arithmetic for a remote desktop bigger than its window (issue
 * #139: a three monitor TightVNC desktop arrives as one 5760x1080 picture,
 * and at 1:1 or zoomed in most of it is off screen).
 *
 * The renderer keeps its position as a pan, a signed distance from the
 * centred position (see `WebGLRenderer.contentTransform`). A scrollbar wants
 * the other convention: an offset from the left or top edge, 0 at the start
 * and `content - viewport` at the end. Everything here works on one axis at a
 * time in the renderer's device pixels, and is kept out of the component so
 * the rules can be tested without a WebGL context.
 */

/** One axis of the view: how big the picture is, how much of it shows, and where. */
export interface ScrollAxis {
  /** Scaled size of the visible desktop (or monitor), in device pixels. */
  content: number;
  /** Size of the canvas, in device pixels. */
  viewport: number;
  /** Distance from the start of the picture to the window's edge, 0..range. */
  offset: number;
}

export interface ScrollState {
  x: ScrollAxis;
  y: ScrollAxis;
}

/** Less than a pixel to scroll is nothing to scroll: rounding, not content. */
const MIN_RANGE = 1;

/** How far the view can move along this axis. */
export function scrollRange(a: ScrollAxis): number {
  return Math.max(0, a.content - a.viewport);
}

/** Whether this axis needs a scrollbar at all. */
export function isScrollable(a: ScrollAxis): boolean {
  return scrollRange(a) >= MIN_RANGE;
}

export function clampOffset(a: ScrollAxis, offset: number): number {
  return Math.min(scrollRange(a), Math.max(0, offset));
}

/** Renderer pan (centred, signed) to scrollbar offset (from the start). */
export function offsetFromPan(content: number, viewport: number, pan: number): number {
  const range = Math.max(0, content - viewport);
  return Math.min(range, Math.max(0, range / 2 + pan));
}

/** Scrollbar offset back to the renderer's pan. */
export function panFromOffset(content: number, viewport: number, offset: number): number {
  const range = Math.max(0, content - viewport);
  return Math.min(range, Math.max(0, offset)) - range / 2;
}

/**
 * The renderer pan, on one axis, that keeps one point of the desktop where it
 * is on screen while the scale changes. `start` and `scale` are where the
 * picture began and how big it was drawn before; `at` is the point, in device
 * pixels from the edge of the canvas. Not clamped: near the edge of the
 * desktop the point has to move, and the renderer's own clamp decides that.
 */
export function panForAnchor(
  viewport: number,
  size: number,
  start: number,
  scale: number,
  nextScale: number,
  at: number,
): number {
  const point = (at - start) / scale;
  return (viewport - size * nextScale) / 2 + point * nextScale - at;
}

/** Where the thumb sits on a track `track` long, in the track's own units. */
export interface Thumb {
  start: number;
  size: number;
}

/**
 * The thumb for an axis. Its size is the share of the picture on screen,
 * but never smaller than `minSize`, or a 5760 pixel desktop zoomed to 400%
 * would leave a sliver nobody can grab. The track the thumb can travel is
 * what is left once its size is taken out.
 */
export function thumbFor(a: ScrollAxis, track: number, minSize = 24): Thumb {
  if (track <= 0 || a.content <= 0) return { start: 0, size: 0 };
  const size = Math.min(track, Math.max(minSize, (a.viewport / a.content) * track));
  const range = scrollRange(a);
  const travel = track - size;
  const start = range > 0 ? (clampOffset(a, a.offset) / range) * travel : 0;
  return { start, size };
}

/** The offset that puts the thumb's start at `thumbStart` on the track. */
export function offsetForThumb(a: ScrollAxis, track: number, thumbStart: number, minSize = 24): number {
  const { size } = thumbFor(a, track, minSize);
  const travel = track - size;
  if (travel <= 0) return 0;
  const frac = Math.min(1, Math.max(0, thumbStart / travel));
  return frac * scrollRange(a);
}

/**
 * A click on the track outside the thumb moves one window's worth toward
 * the click, the way a native scrollbar pages. A little overlap is kept so
 * the line that was at the edge is still in view afterwards.
 */
export function pageOffset(a: ScrollAxis, toward: "back" | "forward"): number {
  const step = Math.max(1, a.viewport * 0.9);
  return clampOffset(a, a.offset + (toward === "forward" ? step : -step));
}

/**
 * Turn a wheel event over the view into a scroll, in device pixels.
 *
 * Used for the gestures that scroll the view rather than the remote desktop
 * (the wheel over a scrollbar, and Ctrl+Shift+wheel). A plain mouse has one
 * wheel, so its vertical turn scrolls sideways when there is nothing to
 * scroll vertically, which is the common case for a row of monitors. A
 * horizontal delta (trackpad swipe, tilt wheel, or Shift+wheel where the
 * operating system already turned it) always goes sideways.
 */
export function wheelToScroll(
  s: ScrollState,
  deltaX: number,
  deltaY: number,
  prefer: "auto" | "x" | "y" = "auto",
): { dx: number; dy: number } {
  const canX = isScrollable(s.x);
  const canY = isScrollable(s.y);
  if (prefer === "x") return { dx: canX ? deltaX || deltaY : 0, dy: 0 };
  if (prefer === "y") return { dx: 0, dy: canY ? deltaY : 0 };
  let dx = canX ? deltaX : 0;
  const dy = canY ? deltaY : 0;
  // Nothing to scroll up and down: the one wheel drives the horizontal bar.
  if (!canY && canX && deltaX === 0) dx = deltaY;
  return { dx, dy };
}

/** Whether two states would draw the same scrollbars. */
export function sameScrollState(a: ScrollState | null, b: ScrollState | null): boolean {
  if (!a || !b) return a === b;
  const eq = (p: ScrollAxis, q: ScrollAxis): boolean =>
    Math.abs(p.content - q.content) < 0.5 &&
    Math.abs(p.viewport - q.viewport) < 0.5 &&
    Math.abs(p.offset - q.offset) < 0.5;
  return eq(a.x, b.x) && eq(a.y, b.y);
}

/**
 * Whether a desktop is wide (or tall) enough to be several monitors side by
 * side. Anything wider than a 21:9 ultrawide (2.37) qualifies; a 32:9 super
 * ultrawide (3.56) is one monitor but benefits from the same treatment, as
 * it is equally unreadable scaled down to fit a laptop window.
 */
export function isMultiMonitorShape(w: number, h: number): boolean {
  if (w <= 0 || h <= 0) return false;
  return w / h >= 2.5;
}

/** Which edges have a strip kept for a scrollbar, beside the picture. */
export interface Gutters {
  /** A strip along the bottom, for the sideways bar. */
  x: boolean;
  /** A strip down the right, for the up and down bar. */
  y: boolean;
}

export const NO_GUTTERS: Gutters = { x: false, y: false };

/**
 * The strips to keep for the scrollbars, given the view as it is now
 * (measured inside whatever strips were kept before) and the strip's
 * thickness in device pixels (#139: the bars sit beside the picture, not
 * over the edge of the remote screen).
 *
 * A strip comes as soon as its axis scrolls. Taking it makes the view
 * smaller, which only makes that axis scroll more, so it stays. It goes
 * only when the picture would still fit with the strip given back. In fit
 * height the picture is scaled to the height, so giving back the bottom
 * strip also widens it; the check allows for that, so a desktop just a
 * little wider than the window does not make the bar appear and vanish in
 * turn.
 */
export function gutters(s: ScrollState, prev: Gutters, thickness: number): Gutters {
  const keep = (a: ScrollAxis, other: ScrollAxis, had: boolean): boolean => {
    if (isScrollable(a)) return true;
    if (!had) return false;
    // Without this strip the other axis grows by its thickness, and a
    // picture scaled to that axis grows in the same proportion.
    const freed = other.viewport > 0 ? (other.viewport + thickness) / other.viewport : 1;
    return a.content * freed - a.viewport >= MIN_RANGE;
  };
  return { x: keep(s.x, s.y, prev.x), y: keep(s.y, s.x, prev.y) };
}
