import { describe, expect, it } from "vitest";
import {
  clampView,
  fbToScreen,
  initialView,
  isFit,
  keyboardIsTight,
  keyboardShown,
  scaleOf,
  viewForStage,
  zoomAt,
  type Size,
  type Spot,
  type StageChange,
  type View,
} from "../input/viewport";

// Measured on a Pixel 7 sized emulator with Gboard, in CSS pixels.
const fb: Size = { w: 1280, h: 800 };
// Upright: the stage without the keyboard, and with Gboard and the key bar up.
const upright: Size = { w: 411, h: 822 };
const uprightKb: Size = { w: 411, h: 433 };
// Sideways: without the keyboard, with it (key bar compact, picture under the status bar).
const sideways: Size = { w: 914, h: 383 };
const sidewaysKb: Size = { w: 914, h: 94 };
// A field near the bottom of the remote screen, where the person tapped.
const bottomField: Spot = { x: 300, y: 650 };

function change(over: Partial<StageChange>): StageChange {
  return {
    view: clampView(initialView(fb), upright, fb),
    from: upright,
    to: uprightKb,
    fb,
    kbBefore: false,
    kbAfter: true,
    saved: null,
    spot: bottomField,
    topInset: 0,
    margin: 44,
    ...over,
  };
}

function onStage(v: View, stage: Size, spot: Spot, topInset = 0): boolean {
  const p = fbToScreen(v, stage, fb, spot.x, spot.y);
  return p.x >= 0 && p.x <= stage.w && p.y >= topInset && p.y <= stage.h;
}

/** Screen pixels of the stage the desktop covers. */
function covered(v: View, stage: Size): number {
  const s = scaleOf(v, stage, fb);
  const a = fbToScreen(v, stage, fb, 0, 0);
  const w = Math.min(stage.w, a.x + fb.w * s) - Math.max(0, a.x);
  const h = Math.min(stage.h, a.y + fb.h * s) - Math.max(0, a.y);
  return Math.max(0, w) * Math.max(0, h);
}

describe("the remote screen with the phone keyboard up", () => {
  it("sideways, the picture keeps its size and fills the stage instead of shrinking to a sliver", () => {
    const before = clampView(initialView(fb), sideways, fb);
    const { view } = viewForStage(change({ view: before, from: sideways, to: sidewaysKb, topInset: 24 }));
    // What the old code did: the same relative zoom on the short stage.
    const old = clampView(before, sidewaysKb, fb);
    expect(covered(old, sidewaysKb)).toBeLessThan(0.2 * sidewaysKb.w * sidewaysKb.h);
    expect(covered(view, sidewaysKb)).toBeCloseTo(sidewaysKb.w * sidewaysKb.h, 0);
    expect(scaleOf(view, sidewaysKb, fb)).toBeGreaterThanOrEqual(scaleOf(before, sideways, fb) - 1e-9);
  });

  it("sideways, the spot being typed into is on screen and below the status bar", () => {
    const before = clampView(initialView(fb), sideways, fb);
    const { view } = viewForStage(change({ view: before, from: sideways, to: sidewaysKb, topInset: 24 }));
    expect(onStage(view, sidewaysKb, bottomField, 24)).toBe(true);
  });

  it("upright and zoomed in, the field stays on screen above the keyboard", () => {
    // Zoomed in on the bottom field, as someone does to read it.
    const before = clampView({ zoom: 3, cx: 300, cy: 600 }, upright, fb);
    expect(onStage(before, upright, bottomField)).toBe(true);
    const old = clampView(before, uprightKb, fb);
    expect(onStage(old, uprightKb, bottomField)).toBe(false);
    const { view } = viewForStage(change({ view: before }));
    expect(onStage(view, uprightKb, bottomField)).toBe(true);
    // Not zoomed out to make it fit: the same size as before.
    expect(scaleOf(view, uprightKb, fb)).toBeCloseTo(scaleOf(before, upright, fb), 6);
  });

  it("a spot already in view does not move", () => {
    const before = clampView({ zoom: 4, cx: 500, cy: 400 }, upright, fb);
    const spot = { x: 500, y: 350 };
    const p0 = fbToScreen(before, upright, fb, spot.x, spot.y);
    expect(p0.y).toBeLessThan(uprightKb.h - 44);
    const { view } = viewForStage(change({ view: before, spot }));
    const p1 = fbToScreen(view, uprightKb, fb, spot.x, spot.y);
    expect(p1.x).toBeCloseTo(p0.x, 6);
    expect(p1.y).toBeCloseTo(p0.y, 6);
  });

  it("closing the keyboard brings back the view from before", () => {
    const before = clampView(initialView(fb), sideways, fb);
    const open = viewForStage(change({ view: before, from: sideways, to: sidewaysKb, topInset: 24 }));
    expect(open.saved).toEqual(before);
    const closed = viewForStage(change({ view: open.view, from: sidewaysKb, to: sideways, kbBefore: true, kbAfter: false, saved: open.saved }));
    expect(closed.view).toEqual(before);
    expect(isFit(closed.view)).toBe(true);
    expect(closed.saved).toBeNull();
  });

  it("closing it keeps a zoomed in view on the spot typed into", () => {
    const before = zoomAt(clampView(initialView(fb), upright, fb), upright, fb, 3, 200, 200);
    const open = viewForStage(change({ view: before, spot: { x: 500, y: 300 } }));
    // The pointer went somewhere else while typing.
    const spot = { x: 1200, y: 750 };
    const closed = viewForStage(change({ view: open.view, from: uprightKb, to: upright, kbBefore: true, kbAfter: false, saved: open.saved, spot }));
    expect(closed.view.zoom).toBeCloseTo(before.zoom, 6);
    expect(onStage(closed.view, upright, spot)).toBe(true);
  });

  it("stage changes with the keyboard up keep the saved view and the picture's size", () => {
    const before = clampView(initialView(fb), sideways, fb);
    const first = viewForStage(change({ view: before, from: sideways, to: { w: 914, h: 150 }, topInset: 24 }));
    // Then the key bar goes compact and the picture runs under the status bar.
    const second = viewForStage(change({ view: first.view, from: { w: 914, h: 150 }, to: sidewaysKb, kbBefore: true, saved: first.saved, topInset: 24 }));
    expect(second.saved).toEqual(before);
    expect(scaleOf(second.view, sidewaysKb, fb)).toBeCloseTo(scaleOf(first.view, { w: 914, h: 150 }, fb), 6);
    expect(onStage(second.view, sidewaysKb, bottomField, 24)).toBe(true);
  });

  it("turning the phone with the keyboard up fills the new width and shows the spot", () => {
    const before = clampView(initialView(fb), upright, fb);
    const open = viewForStage(change({ view: before }));
    const turned = viewForStage(change({ view: open.view, from: uprightKb, to: sidewaysKb, kbBefore: true, saved: open.saved, topInset: 24 }));
    expect(covered(turned.view, sidewaysKb)).toBeCloseTo(sidewaysKb.w * sidewaysKb.h, 0);
    expect(onStage(turned.view, sidewaysKb, bottomField, 24)).toBe(true);
    expect(turned.saved).toEqual(before);
  });

  it("without the keyboard a resize behaves as before", () => {
    const v = zoomAt(clampView(initialView(fb), upright, fb), upright, fb, 2, 100, 100);
    const r = viewForStage(change({ view: v, to: { w: 411, h: 722 }, kbAfter: false }));
    expect(r.view).toEqual(clampView(v, { w: 411, h: 722 }, fb));
    expect(r.saved).toBeNull();
  });

  it("before the first picture there is nothing to place", () => {
    const v = { zoom: 1, cx: 0, cy: 0 };
    const r = viewForStage(change({ view: v, fb: { w: 0, h: 0 } }));
    expect(r.view).toBe(v);
  });
});

describe("room left by the keyboard", () => {
  it("sideways on a phone it is tight, upright and on a tablet it is not", () => {
    // Visible height with Gboard up, status bar height.
    expect(keyboardIsTight(true, 150, 24, true)).toBe(true);
    expect(keyboardIsTight(true, 578, 45, true)).toBe(false);
    expect(keyboardIsTight(true, 470, 24, true)).toBe(false);
    expect(keyboardIsTight(false, 150, 24, true)).toBe(false);
  });
});

describe("telling that the keyboard is up", () => {
  // Pixel 7 sized: 412 by 915 CSS pixels.
  const page = { screenW: 412, screenH: 915, vvTop: 0 };
  it("upright on Android: the page got shorter than it was at this width", () => {
    expect(keyboardShown({ ...page, width: 412, height: 578, tallest: 915, vvHeight: 578, editing: true }).shown).toBe(true);
    expect(keyboardShown({ ...page, width: 412, height: 915, tallest: 915, vvHeight: 915, editing: true }).shown).toBe(false);
  });
  it("turned sideways with the keyboard up, before the page was ever seen sideways without it", () => {
    // The old rule only knew the tallest height at this width, which is the height now.
    const p = { ...page, width: 915, height: 150, tallest: 150, vvHeight: 150, editing: true };
    expect(keyboardShown(p).shown).toBe(true);
    // Sideways without the keyboard is not taken for it.
    expect(keyboardShown({ ...p, height: 412, tallest: 412, vvHeight: 412 }).shown).toBe(false);
  });
  it("does not guess from the screen when nothing takes typing (a window in split screen)", () => {
    expect(keyboardShown({ ...page, width: 412, height: 450, tallest: 450, vvHeight: 450, editing: false }).shown).toBe(false);
  });
  it("on iOS the keyboard lies over the page and the visual viewport shrinks", () => {
    const r = keyboardShown({ screenW: 390, screenH: 844, width: 390, height: 844, tallest: 844, vvHeight: 508, vvTop: 0, editing: true });
    expect(r).toEqual({ shown: true, overlay: 336 });
  });
});
