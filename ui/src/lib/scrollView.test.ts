import { describe, expect, it } from "vitest";
import {
  clampOffset,
  gutters,
  NO_GUTTERS,
  isMultiMonitorShape,
  isScrollable,
  offsetForThumb,
  offsetFromPan,
  pageOffset,
  panForAnchor,
  panFromOffset,
  sameScrollState,
  scrollRange,
  thumbFor,
  wheelToScroll,
  type ScrollAxis,
  type ScrollState,
} from "./scrollView";

/** Three 1920 wide monitors at 1:1 in a 1920 wide window. */
const ROW: ScrollAxis = { content: 5760, viewport: 1920, offset: 0 };
/** An axis that fits. */
const FITS: ScrollAxis = { content: 1080, viewport: 1080, offset: 0 };

describe("pan and offset", () => {
  it("maps the renderer's centred pan to an offset from the left edge", () => {
    // Range 3840: pan -1920 is the left edge, 0 the middle, +1920 the right.
    expect(offsetFromPan(5760, 1920, -1920)).toBe(0);
    expect(offsetFromPan(5760, 1920, 0)).toBe(1920);
    expect(offsetFromPan(5760, 1920, 1920)).toBe(3840);
  });

  it("round trips between the two", () => {
    for (const offset of [0, 1, 1000, 3839, 3840]) {
      expect(offsetFromPan(5760, 1920, panFromOffset(5760, 1920, offset))).toBe(offset);
    }
  });

  it("clamps a pan or an offset past either end", () => {
    expect(offsetFromPan(5760, 1920, -99999)).toBe(0);
    expect(offsetFromPan(5760, 1920, 99999)).toBe(3840);
    expect(panFromOffset(5760, 1920, -50)).toBe(-1920);
    expect(panFromOffset(5760, 1920, 99999)).toBe(1920);
    expect(clampOffset(ROW, 5000)).toBe(3840);
  });

  it("has nothing to scroll when the picture fits", () => {
    expect(scrollRange(FITS)).toBe(0);
    expect(isScrollable(FITS)).toBe(false);
    expect(offsetFromPan(1080, 1080, 300)).toBe(0);
    expect(panFromOffset(1080, 1080, 300)).toBe(0);
    // A smaller picture is centred, which is also nothing to scroll.
    expect(isScrollable({ content: 600, viewport: 1080, offset: 0 })).toBe(false);
    // Sub pixel rounding is not a scrollbar.
    expect(isScrollable({ content: 1080.4, viewport: 1080, offset: 0 })).toBe(false);
    expect(isScrollable(ROW)).toBe(true);
  });
});

describe("thumb", () => {
  it("is the share of the picture on screen, and travels the rest of the track", () => {
    const t = thumbFor(ROW, 600);
    expect(t.size).toBe(200); // a third of the track for a third of the picture
    expect(t.start).toBe(0);
    expect(thumbFor({ ...ROW, offset: 3840 }, 600).start).toBe(400);
    expect(thumbFor({ ...ROW, offset: 1920 }, 600).start).toBe(200);
  });

  it("never shrinks below a size a pointer can grab", () => {
    const huge: ScrollAxis = { content: 23040, viewport: 400, offset: 0 };
    expect(thumbFor(huge, 400, 24).size).toBe(24);
    expect(thumbFor({ ...huge, offset: 22640 }, 400, 24).start).toBe(376);
  });

  it("maps a dragged thumb back to the offset that draws it there", () => {
    for (const offset of [0, 960, 1920, 3840]) {
      const start = thumbFor({ ...ROW, offset }, 600).start;
      expect(offsetForThumb(ROW, 600, start)).toBeCloseTo(offset);
    }
    // Dragged past either end stops at the end.
    expect(offsetForThumb(ROW, 600, -100)).toBe(0);
    expect(offsetForThumb(ROW, 600, 10000)).toBe(3840);
  });

  it("is empty before the track has been measured", () => {
    expect(thumbFor(ROW, 0)).toEqual({ start: 0, size: 0 });
    expect(offsetForThumb(ROW, 0, 50)).toBe(0);
  });
});

describe("paging", () => {
  it("moves most of a window toward the click and stops at the ends", () => {
    expect(pageOffset(ROW, "forward")).toBe(1728);
    expect(pageOffset({ ...ROW, offset: 3000 }, "forward")).toBe(3840);
    expect(pageOffset(ROW, "back")).toBe(0);
  });
});

describe("wheel over the view", () => {
  const wide: ScrollState = { x: ROW, y: FITS };
  const both: ScrollState = {
    x: ROW,
    y: { content: 2160, viewport: 1080, offset: 0 },
  };

  it("turns the one wheel sideways on a row of monitors", () => {
    expect(wheelToScroll(wide, 0, 120)).toEqual({ dx: 120, dy: 0 });
  });

  it("keeps a horizontal swipe horizontal", () => {
    expect(wheelToScroll(wide, -80, 0)).toEqual({ dx: -80, dy: 0 });
  });

  it("scrolls up and down when there is room to", () => {
    expect(wheelToScroll(both, 0, 120)).toEqual({ dx: 0, dy: 120 });
  });

  it("follows the bar it is over", () => {
    expect(wheelToScroll(both, 0, 120, "x")).toEqual({ dx: 120, dy: 0 });
    expect(wheelToScroll(both, 30, 120, "y")).toEqual({ dx: 0, dy: 120 });
  });

  it("does nothing on an axis that fits", () => {
    const fits: ScrollState = { x: FITS, y: FITS };
    expect(wheelToScroll(fits, 50, 120)).toEqual({ dx: 0, dy: 0 });
  });
});

describe("sameScrollState", () => {
  it("ignores sub pixel noise and notices a real move", () => {
    const a: ScrollState = { x: ROW, y: FITS };
    expect(sameScrollState(a, { x: { ...ROW, offset: 0.2 }, y: FITS })).toBe(true);
    expect(sameScrollState(a, { x: { ...ROW, offset: 4 }, y: FITS })).toBe(false);
    expect(sameScrollState(a, null)).toBe(false);
    expect(sameScrollState(null, null)).toBe(true);
  });
});

describe("isMultiMonitorShape", () => {
  it("picks out rows of monitors and leaves ordinary screens alone", () => {
    expect(isMultiMonitorShape(5760, 1080)).toBe(true); // three 1080p
    expect(isMultiMonitorShape(3840, 1080)).toBe(true); // two 1080p
    expect(isMultiMonitorShape(5120, 1440)).toBe(true); // 32:9 super ultrawide
    expect(isMultiMonitorShape(3840, 2160)).toBe(false); // one 4K
    expect(isMultiMonitorShape(1920, 1080)).toBe(false);
    expect(isMultiMonitorShape(3440, 1440)).toBe(false); // 21:9 ultrawide
    expect(isMultiMonitorShape(2560, 1024)).toBe(true); // two 5:4, exactly 2.5 wide
    expect(isMultiMonitorShape(0, 0)).toBe(false);
  });
});

describe("strips beside the picture for the bars (#139)", () => {
  const axis = (content: number, viewport: number): ScrollAxis => ({ content, viewport, offset: 0 });
  const G = 24;

  it("keeps no strip when the picture fits", () => {
    expect(gutters({ x: FITS, y: FITS }, NO_GUTTERS, G)).toEqual({ x: false, y: false });
  });

  it("keeps a strip along the bottom for a row of monitors", () => {
    expect(gutters({ x: ROW, y: FITS }, NO_GUTTERS, G)).toEqual({ x: true, y: false });
  });

  it("keeps both strips when both axes scroll", () => {
    const s = { x: axis(3840, 1900), y: axis(2160, 1000) };
    expect(gutters(s, NO_GUTTERS, G)).toEqual({ x: true, y: true });
  });

  it("does not drop the bottom strip when fit height only fits because of it", () => {
    // 1000 high with the strip, 1024 without. Fit height scales by height, so
    // the 1990 wide picture is 2038 wide without the strip, wider than 2000.
    const s = { x: axis(1990, 2000), y: axis(1000, 1000) };
    expect(gutters(s, { x: true, y: false }, G)).toEqual({ x: true, y: false });
  });

  it("drops a strip once the picture fits with it given back", () => {
    const s = { x: axis(1500, 2000), y: axis(1000, 1000) };
    expect(gutters(s, { x: true, y: false }, G)).toEqual({ x: false, y: false });
  });

  it("settles: taking the strip it asked for does not change the answer", () => {
    // Fit height, 2:1 window, a desktop just wider than the window.
    const desktop = { w: 2010, h: 1000 };
    const window = { w: 2000, h: 1000 };
    let g = NO_GUTTERS;
    for (let i = 0; i < 6; i++) {
      const vh = window.h - (g.x ? G : 0);
      const vw = window.w - (g.y ? G : 0);
      const scale = vh / desktop.h;
      g = gutters({ x: axis(desktop.w * scale, vw), y: axis(desktop.h * scale, vh) }, g, G);
    }
    expect(g).toEqual({ x: true, y: false });
  });
});

describe("zooming about a point", () => {
  it("keeps the point under the fingers where it was", () => {
    // A 1920 wide desktop fitted in a 3024 wide canvas, pinched at 500.
    const [viewport, size, at] = [3024, 1920, 500];
    const before = viewport / size;
    const next = 2;
    const pan = panForAnchor(viewport, size, 0, before, next, at);
    const start = (viewport - size * next) / 2 - pan;
    expect((at - start) / next).toBeCloseTo(at / before);
  });

  it("does not pan for a pinch in the middle", () => {
    expect(panForAnchor(1000, 1000, 0, 1, 2, 500)).toBe(0);
  });
});
