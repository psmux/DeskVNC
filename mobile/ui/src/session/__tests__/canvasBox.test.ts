/**
 * The remote screen must never show stretched unless the person picked
 * Stretch. It did when the phone keyboard closed: the canvas was sized by
 * CSS to the stage, so it grew with the stage at once, while its pixels kept
 * the old, shorter size until the next measure. The browser scales those
 * pixels to the box, more down than across.
 */
import { describe, expect, it } from "vitest";
import { canvasBox, fitCanvas, stageReach, type CanvasLike } from "../render/canvasBox";

// Pixel 7 sized emulator, CSS pixels: the stage upright with Gboard and the
// key bar up, then with the keyboard closed. Held sideways, the same.
const dpr = 2.625;
const uprightKb = { w: 411, h: 433 };
const upright = { w: 411, h: 822 };
const sidewaysKb = { w: 914, h: 94 };
const sideways = { w: 914, h: 383 };
// The screen in CSS pixels, as window.screen gives it.
const screen = { w: 412, h: 915 };
const reachOf = (st: { w: number; h: number }): number => stageReach(st.w, st.h, screen.w, screen.h);

function canvas(): CanvasLike {
  return { width: 300, height: 150, style: { width: "", height: "" } };
}

/** Width over height of what the canvas shows on screen, for a picture drawn square in its pixels. */
function shownShape(box: { w: number; h: number }, c: CanvasLike): number {
  return box.w / c.width / (box.h / c.height);
}

function boxOf(c: CanvasLike): { w: number; h: number } {
  return { w: parseFloat(c.style.width), h: parseFloat(c.style.height) };
}

describe("the canvas box and its pixels", () => {
  it("change together, so a square stays square at every step", () => {
    const c = canvas();
    for (const st of [uprightKb, upright, sidewaysKb, sideways, uprightKb]) {
      fitCanvas(c, st.w, st.h, dpr);
      expect(shownShape(boxOf(c), c)).toBeCloseTo(1, 9);
    }
  });

  it("the box is the stage, to the device pixel", () => {
    const b = canvasBox(upright.w, upright.h, dpr);
    expect(b.storeW).toBe(Math.round(411 * dpr));
    expect(b.storeH).toBe(Math.round(822 * dpr));
    expect(Math.abs(b.cssW - upright.w)).toBeLessThan(1 / dpr);
    expect(Math.abs(b.cssH - upright.h)).toBeLessThan(1 / dpr);
    // One device pixel of the store per device pixel of the screen.
    expect(b.storeW / b.cssW).toBeCloseTo(dpr, 12);
    expect(b.storeH / b.cssH).toBeCloseTo(dpr, 12);
  });

  it("says when it changed anything, and leaves a canvas alone otherwise", () => {
    const c = canvas();
    expect(fitCanvas(c, 411, 822, dpr)).toBe(true);
    expect(fitCanvas(c, 411, 822, dpr)).toBe(false);
    expect(fitCanvas(c, 411, 433, dpr)).toBe(true);
  });

  it("copes with no size and an odd pixel ratio", () => {
    expect(canvasBox(0, 0, 0)).toEqual({ storeW: 1, storeH: 1, cssW: 1, cssH: 1 });
    expect(canvasBox(100, 50, Number.NaN)).toEqual({ storeW: 100, storeH: 50, cssW: 100, cssH: 50 });
  });

  // What the old code did, step by step: the box follows the stage the
  // moment the keyboard closes; the pixels follow a measure later.
  it("sized by CSS to the stage, the picture showed stretched until the next measure", () => {
    const c = canvas();
    fitCanvas(c, uprightKb.w, uprightKb.h, dpr);
    // The keyboard closes: the old CSS made the box the new stage at once.
    expect(shownShape(upright, c)).toBeLessThan(0.6);
    fitCanvas(c, sidewaysKb.w, sidewaysKb.h, dpr);
    expect(shownShape(sideways, c)).toBeLessThan(0.3);
  });
});

describe("the keyboard and the canvas", () => {
  it("the canvas reaches as far as the stage can grow, upright and sideways", () => {
    expect(reachOf(uprightKb)).toBe(915);
    expect(reachOf(upright)).toBe(915);
    expect(reachOf(sidewaysKb)).toBe(412);
    expect(reachOf(sideways)).toBe(412);
    // Never shorter than the stage, and no screen to go by means the stage.
    expect(stageReach(411, 1000, 412, 915)).toBe(1000);
    expect(stageReach(411, 433, 0, 0)).toBe(433);
  });

  // Android shows a canvas's last picture scaled to its box until one drawn
  // at its new size arrives, which took half a second on the emulator. So
  // the keyboard must not give the canvas new pixels at all.
  it("opening and closing the keyboard leaves the canvas as it is", () => {
    for (const [kb, open] of [
      [uprightKb, upright],
      [sidewaysKb, sideways],
    ]) {
      const c = canvas();
      fitCanvas(c, open.w, open.h, dpr, reachOf(open));
      const before = { w: c.width, h: c.height, css: { ...c.style } };
      expect(fitCanvas(c, kb.w, kb.h, dpr, reachOf(kb))).toBe(false);
      expect(fitCanvas(c, open.w, open.h, dpr, reachOf(open))).toBe(false);
      expect({ w: c.width, h: c.height, css: { ...c.style } }).toEqual(before);
      expect(shownShape(boxOf(c), c)).toBeCloseTo(1, 9);
    }
  });

  it("turning the phone does give it new pixels, box and store together", () => {
    const c = canvas();
    fitCanvas(c, upright.w, upright.h, dpr, reachOf(upright));
    expect(fitCanvas(c, sideways.w, sideways.h, dpr, reachOf(sideways))).toBe(true);
    expect(shownShape(boxOf(c), c)).toBeCloseTo(1, 9);
    expect(boxOf(c).h).toBeGreaterThanOrEqual(sideways.h);
  });
});

describe("the canvas style", () => {
  it("gives the canvas no size of its own, so only the session sizes it", async () => {
    // Node's fs, which the tests run on; the app's own types leave Node out.
    const fsName = "node:fs";
    const { readFileSync } = (await import(/* @vite-ignore */ fsName)) as { readFileSync(path: URL, enc: "utf8"): string };
    const css = readFileSync(new URL("../session.css", import.meta.url), "utf8");
    const rule = /\.dv-s-canvas\s*\{([^}]*)\}/.exec(css);
    expect(rule).not.toBeNull();
    const body = rule![1];
    expect(body).not.toMatch(/(^|[^-])width\s*:/);
    expect(body).not.toMatch(/(^|[^-])height\s*:/);
    expect(body).not.toMatch(/inset\s*:/);
    expect(body).not.toMatch(/(right|bottom)\s*:/);
  });
});
