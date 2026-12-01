/**
 * Zoom and pan of the remote desktop on the phone screen, as plain math so
 * it can be tested without a DOM.
 *
 * Everything here is in CSS pixels on the screen side and framebuffer pixels
 * on the desktop side. `zoom` is relative to where the person's screen fit
 * setting puts the picture: 1 is that starting size (the whole desktop, for
 * Fit), 2 is twice as big. `cx`, `cy` is the desktop point at the centre of
 * the screen.
 */

/**
 * How the picture sits on the stage at zoom 1. The setting is in Settings
 * and in the touch sheet (session/screenFit.ts has the words for it).
 *
 * * fit: the whole desktop, keeping its shape. What the app always did.
 * * width: the desktop's width fills the stage, keeping its shape; the rest
 *   is a drag away.
 * * stretch: the whole stage, ignoring the desktop's shape.
 * * original: one desktop pixel to one screen pixel, sharpest, panned.
 */
export type ScreenFit = "fit" | "width" | "stretch" | "original";

export interface View {
  zoom: number;
  cx: number;
  cy: number;
  /** Fit when left out. */
  fit?: ScreenFit;
  /** Device pixels per CSS pixel, which Original size needs. 1 when left out. */
  dpr?: number;
}

export interface Size {
  w: number;
  h: number;
}

/** Screen pixels per desktop pixel across and down. The two differ only when stretched. */
export interface Scales {
  x: number;
  y: number;
}

export const MIN_ZOOM = 1;
export const MAX_ZOOM = 8;
/** Zoom that a double tap goes to. */
export const DOUBLE_TAP_ZOOM = 2.5;

export function fitScale(screen: Size, fb: Size): number {
  if (fb.w <= 0 || fb.h <= 0) return 1;
  return Math.min(screen.w / fb.w, screen.h / fb.h);
}

/** CSS pixels per framebuffer pixel at zoom 1 for the view's screen fit. */
export function baseScales(v: View, screen: Size, fb: Size): Scales {
  if (fb.w <= 0 || fb.h <= 0) return { x: 1, y: 1 };
  switch (v.fit ?? "fit") {
    case "width": {
      const s = screen.w / fb.w;
      return { x: s, y: s };
    }
    case "stretch":
      return { x: screen.w / fb.w, y: screen.h / fb.h };
    case "original": {
      const s = 1 / (v.dpr && v.dpr > 0 ? v.dpr : 1);
      return { x: s, y: s };
    }
    default: {
      const s = fitScale(screen, fb);
      return { x: s, y: s };
    }
  }
}

/** CSS pixels per framebuffer pixel, across and down. */
export function scalesOf(v: View, screen: Size, fb: Size): Scales {
  const b = baseScales(v, screen, fb);
  return { x: b.x * v.zoom, y: b.y * v.zoom };
}

/** CSS pixels per framebuffer pixel across (the same down unless stretched). */
export function scaleOf(v: View, screen: Size, fb: Size): number {
  return scalesOf(v, screen, fb).x;
}

/**
 * How far the zoom may go. Pinching out stops at the whole desktop, and in
 * at eight times that, whatever the screen fit; so from Fill width or
 * Original size a pinch can still show the whole screen.
 */
export function zoomRange(v: View, screen: Size, fb: Size): { min: number; max: number } {
  const b = baseScales(v, screen, fb);
  const unit = Math.min(b.x, b.y);
  const fit = fitScale(screen, fb);
  if (!(unit > 0) || !(fit > 0)) return { min: MIN_ZOOM, max: MAX_ZOOM };
  return { min: Math.min(MIN_ZOOM, fit / unit), max: Math.max(MIN_ZOOM, (MAX_ZOOM * fit) / unit) };
}

function clampZoom(v: View, screen: Size, fb: Size, zoom: number): number {
  const r = zoomRange(v, screen, fb);
  return Math.min(r.max, Math.max(r.min, zoom));
}

/** The starting view for a desktop: zoom 1, centred. */
export function initialView(fb: Size, fit?: ScreenFit, dpr?: number): View {
  const v: View = { zoom: 1, cx: fb.w / 2, cy: fb.h / 2 };
  if (fit && fit !== "fit") v.fit = fit;
  if (fit === "original" && dpr) v.dpr = dpr;
  return v;
}

/** Keep the zoom in range and the desktop covering as much of the screen as it can. */
export function clampView(v: View, screen: Size, fb: Size): View {
  const zoom = clampZoom(v, screen, fb, v.zoom);
  const b = baseScales(v, screen, fb);
  const halfW = screen.w / (2 * b.x * zoom);
  const halfH = screen.h / (2 * b.y * zoom);
  const cx = fb.w <= 2 * halfW ? fb.w / 2 : Math.min(fb.w - halfW, Math.max(halfW, v.cx));
  const cy = fb.h <= 2 * halfH ? fb.h / 2 : Math.min(fb.h - halfH, Math.max(halfH, v.cy));
  return { ...v, zoom, cx, cy };
}

/** Top left of the desktop on screen, plus the scale across and down. */
export function placement(v: View, screen: Size, fb: Size): { x: number; y: number; sx: number; sy: number } {
  const s = scalesOf(v, screen, fb);
  return { x: screen.w / 2 - v.cx * s.x, y: screen.h / 2 - v.cy * s.y, sx: s.x, sy: s.y };
}

export function screenToFb(v: View, screen: Size, fb: Size, sx: number, sy: number): { x: number; y: number } {
  const p = placement(v, screen, fb);
  return { x: (sx - p.x) / p.sx, y: (sy - p.y) / p.sy };
}

export function fbToScreen(v: View, screen: Size, fb: Size, fx: number, fy: number): { x: number; y: number } {
  const p = placement(v, screen, fb);
  return { x: p.x + fx * p.sx, y: p.y + fy * p.sy };
}

/** Clamp a desktop point inside the framebuffer. */
export function clampToFb(fb: Size, x: number, y: number): { x: number; y: number } {
  return {
    x: Math.max(0, Math.min(Math.max(0, fb.w - 1), x)),
    y: Math.max(0, Math.min(Math.max(0, fb.h - 1), y)),
  };
}

/** Multiply the zoom by `factor`, keeping the desktop point under (sx, sy) where it is. */
export function zoomAt(v: View, screen: Size, fb: Size, factor: number, sx: number, sy: number): View {
  const anchor = screenToFb(v, screen, fb, sx, sy);
  const zoom = clampZoom(v, screen, fb, v.zoom * factor);
  const b = baseScales(v, screen, fb);
  // anchor must land on (sx, sy): sx = W/2 - cx*s + anchor.x*s
  const cx = anchor.x - (sx - screen.w / 2) / (b.x * zoom);
  const cy = anchor.y - (sy - screen.h / 2) / (b.y * zoom);
  return clampView({ ...v, zoom, cx, cy }, screen, fb);
}

/** Move the picture by (dx, dy) screen pixels, the way a finger drags it. */
export function panBy(v: View, screen: Size, fb: Size, dx: number, dy: number): View {
  const s = scalesOf(v, screen, fb);
  return clampView({ ...v, cx: v.cx - dx / s.x, cy: v.cy - dy / s.y }, screen, fb);
}

/** Whether part of the desktop lies off the stage, so there is somewhere to pan to. */
export function overflows(v: View, screen: Size, fb: Size): boolean {
  const s = scalesOf(v, screen, fb);
  return fb.w * s.x > screen.w + 0.5 || fb.h * s.y > screen.h + 0.5;
}

/**
 * Pan just enough that the desktop point (fx, fy) sits at least `margin`
 * screen pixels inside the edges. This is how the view follows the pointer
 * when zoomed in.
 */
export function ensureVisible(v: View, screen: Size, fb: Size, fx: number, fy: number, margin: number): View {
  const s = scalesOf(v, screen, fb);
  const p = fbToScreen(v, screen, fb, fx, fy);
  const m = Math.min(margin, screen.w / 3, screen.h / 3);
  let dx = 0;
  let dy = 0;
  if (p.x < m) dx = m - p.x;
  else if (p.x > screen.w - m) dx = screen.w - m - p.x;
  if (p.y < m) dy = m - p.y;
  else if (p.y > screen.h - m) dy = screen.h - m - p.y;
  if (dx === 0 && dy === 0) return v;
  return clampView({ ...v, cx: v.cx - dx / s.x, cy: v.cy - dy / s.y }, screen, fb);
}

/*
 * Trackpad pointer steps.
 *
 * A finger move of d screen pixels in one event moves the pointer d * gain
 * screen pixels' worth of desktop. Slow, small moves go slower than the
 * finger, so the pointer can land on a scrollbar a few pixels wide with the
 * whole desktop showing; quick ones go further, so it can still cross the
 * screen in one stroke. The desktop pointer only takes whole pixels, so
 * what a step leaves over is carried to the next one: before, a slow move
 * zoomed in came to less than a pixel per event, rounded to nothing, and the
 * pointer did not move at all.
 */

/** Pointer speed for a finger move of `d` screen pixels in one event. */
export function trackpadGain(d: number): number {
  if (d < 2) return 0.6 + 0.2 * Math.max(0, d);
  return 1 + Math.min(1.4, (d - 2) / 10);
}

export interface PointerStep {
  x: number;
  y: number;
  /** What rounding left over, in desktop pixels, for the next step. */
  rx: number;
  ry: number;
}

/**
 * Move the pointer at (x, y) by a finger move of (dx, dy) screen pixels at
 * `scale` screen pixels per desktop pixel (`scaleY` down, when the picture
 * is stretched), carrying the remainder (rx, ry).
 */
export function trackpadStep(fb: Size, x: number, y: number, rx: number, ry: number, dx: number, dy: number, scale: number, scaleY = scale): PointerStep {
  const g = trackpadGain(Math.hypot(dx, dy));
  const s = scale > 0 ? scale : 1;
  const sy = scaleY > 0 ? scaleY : 1;
  const tx = x + rx + (dx * g) / s;
  const ty = y + ry + (dy * g) / sy;
  const c = clampToFb(fb, Math.round(tx), Math.round(ty));
  // At an edge the remainder would only build up against it.
  return { x: c.x, y: c.y, rx: c.x === Math.round(tx) ? tx - c.x : 0, ry: c.y === Math.round(ty) ? ty - c.y : 0 };
}

/** Zoom in on a spot, or back out to where the screen fit setting starts. */
export function toggleZoomAt(v: View, screen: Size, fb: Size, sx: number, sy: number): View {
  if (!isFit(v)) return clampView(initialView(fb, v.fit, v.dpr), screen, fb);
  return zoomAt(v, screen, fb, DOUBLE_TAP_ZOOM / v.zoom, sx, sy);
}

/** Whether the view is at the zoom its screen fit starts at (the whole desktop, for Fit). */
export function isFit(v: View): boolean {
  return Math.abs(v.zoom - 1) <= 0.02;
}

/** Linear blend of two views, for animating a double tap zoom. */
export function lerpView(a: View, b: View, t: number): View {
  const e = t < 0 ? 0 : t > 1 ? 1 : 1 - Math.pow(1 - t, 3);
  return { ...b, zoom: a.zoom + (b.zoom - a.zoom) * e, cx: a.cx + (b.cx - a.cx) * e, cy: a.cy + (b.cy - a.cy) * e };
}

/**
 * One step of momentum after a pan lets go. Velocity is in screen pixels per
 * millisecond and decays by friction; returns the new velocity, zero once it
 * is too slow to see.
 */
export function momentumStep(vx: number, vy: number, dtMs: number): { vx: number; vy: number; dx: number; dy: number } {
  const decay = Math.pow(0.995, dtMs);
  const nvx = vx * decay;
  const nvy = vy * decay;
  const done = Math.hypot(nvx, nvy) < 0.02;
  return { vx: done ? 0 : nvx, vy: done ? 0 : nvy, dx: vx * dtMs, dy: vy * dtMs };
}

/*
 * The phone keyboard and the remote screen.
 *
 * When the keyboard opens, the stage loses the bottom half of the phone, or
 * nearly all of it on a phone held sideways. `zoom` is relative to fitting
 * the stage, so keeping it shrank the picture along with the stage: held
 * sideways the picture was a few pixels tall and the screen looked black, and
 * upright the spot being typed into could end up off the stage. With the
 * keyboard up the picture now keeps the size it had (and fills at least the
 * stage's width), and the spot being typed into stays in view. When the
 * keyboard closes, the view from before it opened comes back.
 *
 * A stretched picture is not kept stretched over the short stage: it would
 * be squashed to a third of its height. While the keyboard is up it keeps
 * its width and its true shape, and goes back to stretched when it closes.
 */

/** A desktop point. */
export interface Spot {
  x: number;
  y: number;
}

export interface StageChange {
  view: View;
  from: Size;
  to: Size;
  fb: Size;
  /** Whether the phone keyboard was up at the last measure, and whether it is now. */
  kbBefore: boolean;
  kbAfter: boolean;
  /** The view from just before the keyboard opened. */
  saved: View | null;
  /** Where the person is typing: the pointer, which a tap in touch mode moves as well. */
  spot: Spot;
  /** Screen pixels at the top of the stage that something lies over (the status bar). */
  topInset: number;
  /** How far inside the edges the spot should stay. */
  margin: number;
}

/** CSS pixels per framebuffer pixel that fill the stage's width. */
export function widthFitScale(stage: Size, fb: Size): number {
  return fb.w > 0 ? stage.w / fb.w : 1;
}

/**
 * A view like `like`, of scale `scale` the same across and down, that puts
 * `spot` at screen point (sx, sy), kept on the desktop.
 */
function viewWithSpotAt(like: View, scale: number, stage: Size, fb: Size, spot: Spot, sx: number, sy: number): View {
  const u: View = like.fit === "stretch" ? { ...like, fit: "width" } : like;
  const unit = baseScales(u, stage, fb).x;
  const zoom = clampZoom(u, stage, fb, unit > 0 ? scale / unit : 1);
  const s = unit * zoom;
  return clampView({ ...u, zoom, cx: spot.x - (sx - stage.w / 2) / s, cy: spot.y - (sy - stage.h / 2) / s }, stage, fb);
}

/** The view for a stage that just changed size, and the view to go back to once the keyboard closes. */
export function viewForStage(c: StageChange): { view: View; saved: View | null } {
  const { view, from, to, fb, spot } = c;
  if (fb.w <= 0 || fb.h <= 0 || to.w <= 0 || to.h <= 0) return { view, saved: c.kbAfter ? c.saved : null };

  if (!c.kbAfter) {
    // Closed, or never open: the view the person chose, kept on the desktop.
    let v = clampView(c.kbBefore && c.saved ? c.saved : view, to, fb);
    if (c.kbBefore && overflows(v, to, fb)) v = ensureVisible(v, to, fb, spot.x, spot.y, c.margin);
    return { view: v, saved: null };
  }

  const saved = c.kbBefore ? c.saved : view;
  const sameWidth = from.w === to.w && from.w > 0 && from.h > 0;
  // The size the picture had, when there is one to keep. Turned sideways or
  // upright with the keyboard up there is not, so fill the width.
  const had = sameWidth ? scaleOf(view, from, fb) : 0;
  const scale = Math.max(had, widthFitScale(to, fb));

  // Keep the spot where it was on the screen when it still fits there;
  // otherwise bring it just inside, below whatever lies over the top.
  const top = Math.min(Math.max(0, c.topInset), to.h / 2);
  const mx = Math.min(c.margin, to.w / 3);
  const my = Math.min(c.margin, (to.h - top) / 3);
  const p = sameWidth ? fbToScreen(view, from, fb, spot.x, spot.y) : { x: to.w / 2, y: top + (to.h - top) / 2 };
  const sx = Math.min(to.w - mx, Math.max(mx, p.x));
  const sy = Math.min(to.h - my, Math.max(top + my, p.y));
  return { view: viewWithSpotAt(view, scale, to, fb, spot, sx, sy), saved };
}

export interface PageSize {
  /** window.innerWidth and innerHeight. */
  width: number;
  height: number;
  /** The tallest the page has been at this width. */
  tallest: number;
  /** The visual viewport's height and offset from the top. */
  vvHeight: number;
  vvTop: number;
  /** window.screen.width and height, in CSS pixels. */
  screenW: number;
  screenH: number;
  /** Whether a field that takes typing has focus. */
  editing: boolean;
}

/**
 * Whether the phone keyboard is up, and how far it lies over the page (iOS;
 * 0 on Android, which shrinks the page for it instead).
 *
 * On Android the only sign is a page shorter than it is at this width
 * without the keyboard. The tallest height seen at a width is not enough on
 * its own: turned sideways with the keyboard up, the page has never been
 * seen at that width without it, and the keyboard read as closed. So while a
 * field has focus, the screen's own height for that way round counts too.
 */
export function keyboardShown(p: PageSize): { shown: boolean; overlay: number } {
  const overlay = Math.max(0, p.height - (p.vvHeight + p.vvTop));
  const sideways = p.width > p.height;
  const screenTall = sideways ? Math.min(p.screenW, p.screenH) : Math.max(p.screenW, p.screenH);
  const full = Math.max(p.tallest, p.editing ? screenTall : 0);
  return { shown: overlay > 40 || full - p.height > 120, overlay };
}

/** The key bar's height with its tabs, and without them when room is short. */
export const KEYBAR_FULL = 100;
export const KEYBAR_COMPACT = 56;
/** With less stage height than this, the session gives the picture every pixel it can. */
export const TIGHT_STAGE = 240;

/**
 * Whether the keyboard leaves so little height that the session squeezes:
 * the key bar drops its tabs, the picture runs up under the status bar, and
 * the toolbar pill steps aside. A phone held sideways always does.
 */
export function keyboardIsTight(kbShown: boolean, visibleHeight: number, safeTop: number, keybar: boolean): boolean {
  if (!kbShown) return false;
  return visibleHeight - safeTop - (keybar ? KEYBAR_FULL : 0) < TIGHT_STAGE;
}
