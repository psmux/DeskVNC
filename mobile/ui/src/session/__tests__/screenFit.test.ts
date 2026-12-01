/**
 * Screen fit: where the picture sits for each choice, that a tap lands on
 * the desktop pixel under the finger in every one, and that pinch zoom and
 * the phone keyboard keep working from any of them.
 */
import { describe, expect, it } from "vitest";
import {
  baseScales,
  clampView,
  fbToScreen,
  initialView,
  isFit,
  overflows,
  panBy,
  placement,
  scalesOf,
  screenToFb,
  toggleZoomAt,
  trackpadStep,
  viewForStage,
  zoomAt,
  zoomRange,
  type ScreenFit,
  type Size,
  type View,
} from "../input/viewport";
import { DEFAULT_SCREEN_FIT, SCREEN_FITS, backWords, sanitizeScreenFit } from "../screenFit";

const fb: Size = { w: 1600, h: 900 };
const upright: Size = { w: 411, h: 822 };
const sideways: Size = { w: 914, h: 383 };
const sidewaysKb: Size = { w: 914, h: 94 };
const dpr = 2.625;
const FITS: ScreenFit[] = ["fit", "width", "stretch", "original"];

function home(fit: ScreenFit, stage: Size): View {
  return clampView(initialView(fb, fit, dpr), stage, fb);
}

/** The desktop's box on the stage, in CSS pixels. */
function box(v: View, stage: Size) {
  const p = placement(v, stage, fb);
  return { x: p.x, y: p.y, w: fb.w * p.sx, h: fb.h * p.sy };
}

describe("where each screen fit puts the picture", () => {
  it("fit: the whole desktop in its own shape, centred, as before", () => {
    const v = home("fit", upright);
    const b = box(v, upright);
    expect(b.w).toBeCloseTo(411, 6);
    expect(b.w / b.h).toBeCloseTo(fb.w / fb.h, 9);
    expect(b.y).toBeCloseTo((822 - b.h) / 2, 6);
    expect(initialView(fb)).toEqual({ zoom: 1, cx: 800, cy: 450 });
    expect(initialView(fb, "fit", dpr)).toEqual(initialView(fb));
  });

  it("fill width: as wide as the stage, in shape, and the rest is a drag away when it is taller", () => {
    const v = home("width", sideways);
    const b = box(v, sideways);
    expect(b.w).toBeCloseTo(914, 6);
    expect(b.w / b.h).toBeCloseTo(fb.w / fb.h, 9);
    expect(b.h).toBeGreaterThan(383);
    expect(overflows(v, sideways, fb)).toBe(true);
    const down = panBy(v, sideways, fb, 0, -10000);
    const bd = box(down, sideways);
    expect(bd.y + bd.h).toBeCloseTo(383, 6);
    // Upright the width is the limit anyway, so it is the same as Fit.
    expect(box(home("width", upright), upright)).toEqual(box(home("fit", upright), upright));
  });

  it("stretch: the whole stage, edge to edge, whatever the shapes", () => {
    for (const st of [upright, sideways]) {
      const v = home("stretch", st);
      const b = box(v, st);
      expect(b.x).toBeCloseTo(0, 6);
      expect(b.y).toBeCloseTo(0, 6);
      expect(b.w).toBeCloseTo(st.w, 6);
      expect(b.h).toBeCloseTo(st.h, 6);
      expect(overflows(v, st, fb)).toBe(false);
    }
    const s = scalesOf(home("stretch", upright), upright, fb);
    expect(s.y / s.x).toBeGreaterThan(3);
  });

  it("original: one desktop pixel to one device pixel, centred, panned where it is bigger", () => {
    // Upright, 1600 desktop pixels are wider than the phone's 1079.
    const v = home("original", upright);
    const s = scalesOf(v, upright, fb);
    expect(s.x * dpr).toBeCloseTo(1, 12);
    expect(s.y * dpr).toBeCloseTo(1, 12);
    expect(overflows(v, upright, fb)).toBe(true);
    const c = fbToScreen(v, upright, fb, 800, 450);
    expect(c.x).toBeCloseTo(205.5, 6);
    expect(c.y).toBeCloseTo(411, 6);
    // Dragged all the way, the desktop's left edge comes to the stage's;
    // it is shorter than the stage, so it stays centred down.
    const corner = panBy(v, upright, fb, 100000, 100000);
    const p = fbToScreen(corner, upright, fb, 0, 0);
    expect(p.x).toBeCloseTo(0, 6);
    expect(p.y).toBeCloseTo((822 - 900 / dpr) / 2, 6);
    // Sideways the phone has more pixels than the desktop, so all of it shows.
    expect(overflows(home("original", sideways), sideways, fb)).toBe(false);
  });

  it("only stretch has different scales across and down", () => {
    for (const f of FITS) {
      const b = baseScales(initialView(fb, f, dpr), upright, fb);
      if (f === "stretch") expect(b.x).not.toBeCloseTo(b.y, 3);
      else expect(b.x).toBe(b.y);
    }
  });
});

describe("a tap lands on the desktop pixel under the finger", () => {
  const taps: [number, number][] = [
    [0, 0],
    [10, 20],
    [200, 300],
    [457, 191],
    [913, 382],
  ];
  for (const f of FITS) {
    it(`in ${f}, plain and zoomed`, () => {
      for (const v of [home(f, sideways), zoomAt(home(f, sideways), sideways, fb, 2.2, 300, 120)]) {
        for (const [x, y] of taps) {
          const d = screenToFb(v, sideways, fb, x, y);
          const back = fbToScreen(v, sideways, fb, d.x, d.y);
          expect(back.x).toBeCloseTo(x, 6);
          expect(back.y).toBeCloseTo(y, 6);
        }
      }
    });
  }

  it("stretched, the stage's corners and centre are the desktop's", () => {
    const v = home("stretch", sideways);
    expect(screenToFb(v, sideways, fb, 0, 0)).toEqual({ x: 0, y: 0 });
    const c = screenToFb(v, sideways, fb, 457, 191.5);
    expect(c.x).toBeCloseTo(800, 6);
    expect(c.y).toBeCloseTo(450, 6);
    const e = screenToFb(v, sideways, fb, 914, 383);
    expect(e.x).toBeCloseTo(1600, 6);
    expect(e.y).toBeCloseTo(900, 6);
  });

  it("a trackpad move down covers the same share of the desktop as the finger does of the stage when stretched", () => {
    const v = home("stretch", upright);
    const p = placement(v, upright, fb);
    // A fast stroke a tenth of the stage down.
    const step = trackpadStep(fb, 800, 100, 0, 0, 0, 82.2, p.sx, p.sy);
    // Gain is 2.4 for a fast move: 82.2 screen pixels is 90 desktop pixels before gain.
    expect(step.y - 100).toBeCloseTo(90 * 2.4, 0);
  });
});

describe("pinch zoom from any screen fit", () => {
  for (const f of FITS) {
    it(`${f}: the point under the fingers stays put, and a pinch out reaches the whole desktop`, () => {
      // Pinched at the middle, so nothing has to give way at an edge.
      const v0 = home(f, sideways);
      const before = screenToFb(v0, sideways, fb, 457, 190);
      const v1 = zoomAt(v0, sideways, fb, 1.7, 457, 190);
      const after = screenToFb(v1, sideways, fb, 457, 190);
      expect(after.x).toBeCloseTo(before.x, 6);
      expect(after.y).toBeCloseTo(before.y, 6);
      const out = zoomAt(v0, sideways, fb, 0.01, 300, 200);
      expect(out.zoom).toBeCloseTo(zoomRange(v0, sideways, fb).min, 9);
      if (f !== "stretch") {
        const b = box(out, sideways);
        expect(b.w).toBeLessThanOrEqual(914 + 1e-6);
        expect(b.h).toBeLessThanOrEqual(383 + 1e-6);
      }
    });
  }

  it("a double tap zooms in from the starting size and comes back to it", () => {
    for (const f of FITS) {
      const v0 = home(f, sideways);
      expect(isFit(v0)).toBe(true);
      const z = toggleZoomAt(v0, sideways, fb, 400, 200);
      expect(z.zoom).toBeGreaterThan(1.5);
      expect(z.fit ?? "fit").toBe(f);
      const back = toggleZoomAt(z, sideways, fb, 400, 200);
      expect(back).toEqual(v0);
    }
  });
});

describe("the phone keyboard with each screen fit", () => {
  const spot = { x: 300, y: 650 };
  function open(v: View) {
    return viewForStage({ view: v, from: sideways, to: sidewaysKb, fb, kbBefore: false, kbAfter: true, saved: null, spot, topInset: 24, margin: 44 });
  }

  it("a stretched picture keeps its true shape while the keyboard is up, and stretches again after", () => {
    const v = home("stretch", sideways);
    const o = open(v);
    const s = scalesOf(o.view, sidewaysKb, fb);
    expect(s.x).toBeCloseTo(s.y, 12);
    expect(s.x).toBeCloseTo(914 / 1600, 9);
    const closed = viewForStage({ view: o.view, from: sidewaysKb, to: sideways, fb, kbBefore: true, kbAfter: false, saved: o.saved, spot, topInset: 0, margin: 44 });
    expect(closed.view).toEqual(v);
  });

  for (const f of FITS) {
    it(`${f}: the spot typed into stays on screen, and the view comes back after`, () => {
      const v = home(f, sideways);
      const o = open(v);
      const p = fbToScreen(o.view, sidewaysKb, fb, spot.x, spot.y);
      expect(p.x).toBeGreaterThanOrEqual(0);
      expect(p.x).toBeLessThanOrEqual(914);
      expect(p.y).toBeGreaterThanOrEqual(24);
      expect(p.y).toBeLessThanOrEqual(94);
      const s = scalesOf(o.view, sidewaysKb, fb);
      expect(s.x).toBeCloseTo(s.y, 12);
      const closed = viewForStage({ view: o.view, from: sidewaysKb, to: sideways, fb, kbBefore: true, kbAfter: false, saved: o.saved, spot, topInset: 0, margin: 44 });
      expect(closed.view.fit ?? "fit").toBe(f);
      expect(closed.view.zoom).toBeCloseTo(v.zoom, 9);
    });
  }
});

describe("the setting", () => {
  it("reads back what was stored, and anything odd as Fit", () => {
    for (const f of SCREEN_FITS) expect(sanitizeScreenFit(f.value)).toBe(f.value);
    expect(sanitizeScreenFit(undefined)).toBe("fit");
    expect(sanitizeScreenFit("zoom")).toBe("fit");
    expect(DEFAULT_SCREEN_FIT).toBe("fit");
    expect(SCREEN_FITS.map((f) => f.value)).toEqual(FITS);
  });

  it("the zoom chip says where it goes", () => {
    expect(backWords("fit")).toBe("Show the whole screen");
    expect(backWords("width")).toBe("Back to fill width");
    expect(backWords("nonsense")).toBe("Show the whole screen");
  });
});
