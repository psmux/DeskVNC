/**
 * Full screen, the key bar setting and the quiet toolbar (session/chrome.ts),
 * and the layout math with the system bars hidden and the keys bar off.
 */
import { describe, expect, it } from "vitest";
import { DEFAULT_PREFS } from "../../lib/prefs";
import { FullScreenBridge } from "../../lib/fullScreen";
import {
  FULL_SCREENS,
  KEY_BAR_SHOWS,
  isSideways,
  keyBarShown,
  keysStartOn,
  sanitizeFullScreen,
  sanitizeKeyBar,
  toolbarQuiet,
  wantsFullScreen,
} from "../chrome";
import { initialView, keyboardIsTight, placement, screenToFb, viewForStage, clampView, KEYBAR_FULL } from "../input/viewport";
import { canvasBox, stageReach } from "../render/canvasBox";

const DASHES = new RegExp(`[${String.fromCharCode(0x2013, 0x2014)}]`);

describe("settings", () => {
  it("default to full screen sideways and the key bar with the keyboard", () => {
    expect(DEFAULT_PREFS.fullScreen).toBe("sideways");
    expect(DEFAULT_PREFS.keyBar).toBe("keyboard");
  });

  it("read odd stored values back as the defaults", () => {
    expect(sanitizeFullScreen("always")).toBe("always");
    expect(sanitizeFullScreen("never")).toBe("never");
    expect(sanitizeFullScreen(undefined)).toBe("sideways");
    expect(sanitizeFullScreen("immersive")).toBe("sideways");
    expect(sanitizeKeyBar("never")).toBe("never");
    expect(sanitizeKeyBar(true)).toBe("keyboard");
    expect(sanitizeKeyBar(null)).toBe("keyboard");
  });

  it("have words for every choice", () => {
    expect(FULL_SCREENS.map((f) => f.value)).toEqual(["always", "sideways", "never"]);
    expect(KEY_BAR_SHOWS.map((k) => k.value)).toEqual(["keyboard", "always", "never"]);
    for (const c of [...FULL_SCREENS, ...KEY_BAR_SHOWS]) {
      expect(c.label.length).toBeGreaterThan(0);
      expect(c.text).not.toMatch(DASHES);
    }
  });
});

describe("full screen", () => {
  it("hides the bars only over the computer's screen", () => {
    expect(wantsFullScreen("always", false, true)).toBe(false);
    expect(wantsFullScreen("always", true, false)).toBe(true);
    expect(wantsFullScreen("always", true, true)).toBe(true);
  });

  it("sideways hides them only when the phone is held sideways", () => {
    expect(wantsFullScreen("sideways", true, true)).toBe(true);
    expect(wantsFullScreen("sideways", true, false)).toBe(false);
    expect(wantsFullScreen(undefined, true, true)).toBe(true);
  });

  it("never keeps them", () => {
    expect(wantsFullScreen("never", true, true)).toBe(false);
    expect(wantsFullScreen("never", true, false)).toBe(false);
  });

  it("goes by the screen's shape, not the page's, so the keyboard does not flip it", () => {
    // Upright, keyboard up: the page is 412 by 380, wider than tall.
    expect(isSideways(412, 915, 412, 380)).toBe(false);
    expect(isSideways(915, 412, 915, 200)).toBe(true);
    // No screen size (a test page): the page decides.
    expect(isSideways(0, 0, 800, 400)).toBe(true);
    expect(isSideways(0, 0, 400, 800)).toBe(false);
  });

  it("is sent to the phone once per change", () => {
    const calls: boolean[] = [];
    const bridge = new FullScreenBridge({ DeskVNCSystemBars: { fullScreen: (on) => calls.push(on) } });
    bridge.set(true);
    bridge.set(true);
    bridge.set(false);
    bridge.set(false);
    bridge.set(true);
    expect(calls).toEqual([true, false, true]);
  });

  it("does nothing without the Android bridge, or with an older one", () => {
    expect(() => new FullScreenBridge({}).set(true)).not.toThrow();
    expect(() => new FullScreenBridge({ DeskVNCSystemBars: {} }).set(true)).not.toThrow();
  });

  it("tries again after the bridge threw", () => {
    let fail = true;
    const calls: boolean[] = [];
    const bridge = new FullScreenBridge({
      DeskVNCSystemBars: {
        fullScreen: (on) => {
          if (fail) throw new Error("not yet");
          calls.push(on);
        },
      },
    });
    bridge.set(true);
    fail = false;
    bridge.set(true);
    expect(calls).toEqual([true]);
  });
});

describe("key bar", () => {
  const base = { desktopShown: true, keyboardOn: false, keysOn: false };

  it("with keyboard: shows while the keyboard is up, as before", () => {
    expect(keyBarShown("keyboard", base)).toBe(false);
    expect(keyBarShown("keyboard", { ...base, keyboardOn: true })).toBe(true);
    expect(keysStartOn("keyboard")).toBe(false);
  });

  it("never: stays off with the keyboard up", () => {
    expect(keyBarShown("never", { ...base, keyboardOn: true })).toBe(false);
    expect(keysStartOn("never")).toBe(false);
  });

  it("never: Keys in the toolbar still brings it up", () => {
    expect(keyBarShown("never", { ...base, keysOn: true })).toBe(true);
    expect(keyBarShown("never", { ...base, keysOn: true, keyboardOn: true })).toBe(true);
  });

  it("always: Keys starts on, and can be turned off for the session", () => {
    expect(keysStartOn("always")).toBe(true);
    expect(keyBarShown("always", { ...base, keysOn: true })).toBe(true);
    expect(keyBarShown("always", { ...base, keysOn: false })).toBe(false);
  });

  it("never shows without the computer's screen", () => {
    for (const c of ["keyboard", "always", "never"]) {
      expect(keyBarShown(c, { desktopShown: false, keyboardOn: true, keysOn: true })).toBe(false);
    }
  });
});

describe("quiet toolbar", () => {
  it("is full size while open and until things settle", () => {
    expect(toolbarQuiet({ open: true, settled: true, keyboardTight: true })).toBe(false);
    expect(toolbarQuiet({ open: false, settled: false, keyboardTight: false })).toBe(false);
    expect(toolbarQuiet({ open: false, settled: true, keyboardTight: false })).toBe(true);
  });

  it("is the small tab with the keyboard up and little height, so the toolbar stays in reach", () => {
    expect(toolbarQuiet({ open: false, settled: false, keyboardTight: true })).toBe(true);
  });
});

describe("layout with the bars hidden", () => {
  const fb = { w: 1920, h: 1080 };

  it("a tap lands on the same desktop pixel after the stage grows into the status bar", () => {
    // Sideways, status bar 24 px over the top: the stage was 915 by 388,
    // and is the whole 915 by 412 once it hides.
    const before = { w: 915, h: 388 };
    const after = { w: 915, h: 412 };
    const v0 = clampView(initialView(fb, "fit"), before, fb);
    const next = viewForStage({ view: v0, from: before, to: after, fb, kbBefore: false, kbAfter: false, saved: null, spot: { x: 960, y: 540 }, topInset: 0, margin: 44 });
    const p = placement(next.view, after, fb);
    // Fit fills the new height: nothing stretched, the shape kept.
    expect(p.sy * fb.h).toBeCloseTo(412, 0);
    expect(p.sx).toBeCloseTo(p.sy, 6);
    // The desktop's centre is the stage's centre, and the picture's corners
    // are the desktop's corners.
    expect(screenToFb(next.view, after, fb, after.w / 2, after.h / 2)).toEqual({ x: 960, y: 540 });
    const tl = screenToFb(next.view, after, fb, p.x, p.y);
    expect(tl.x).toBeCloseTo(0, 6);
    expect(tl.y).toBeCloseTo(0, 6);
    const br = screenToFb(next.view, after, fb, p.x + fb.w * p.sx, p.y + fb.h * p.sy);
    expect(br.x).toBeCloseTo(1920, 6);
    expect(br.y).toBeCloseTo(1080, 6);
  });

  it("stretch fills the whole display once the bars hide", () => {
    const stage = { w: 915, h: 412 };
    const v = clampView(initialView(fb, "stretch"), stage, fb);
    const p = placement(v, stage, fb);
    expect(p.x).toBeCloseTo(0, 6);
    expect(p.y).toBeCloseTo(0, 6);
    expect(fb.w * p.sx).toBeCloseTo(915, 6);
    expect(fb.h * p.sy).toBeCloseTo(412, 6);
    expect(screenToFb(v, stage, fb, 915, 412)).toEqual({ x: 1920, y: 1080 });
  });

  it("the canvas reaches the full display height, so the picture is not scaled while the keyboard moves", () => {
    // Sideways full screen: the stage is the screen's short side tall.
    expect(stageReach(915, 412, 412, 915)).toBe(412);
    // Keyboard up, stage 160 tall: still a 412 tall canvas, clipped.
    expect(stageReach(915, 160, 412, 915)).toBe(412);
    const b = canvasBox(915, 160, 2.625, stageReach(915, 160, 412, 915));
    expect(b.cssH).toBeCloseTo(412, 0);
    expect(b.cssW).toBeCloseTo(915, 0);
  });

  it("without the key bar, a sideways keyboard leaves more room before the session squeezes", () => {
    // 250 px visible under the keyboard, no status bar in full screen.
    expect(keyboardIsTight(true, 250, 0, false)).toBe(false);
    expect(keyboardIsTight(true, 250, 0, true)).toBe(true);
    expect(250 - KEYBAR_FULL).toBeLessThan(240);
  });

  it("with the keyboard up and the key bar off the spot being typed into stays on the stage", () => {
    const full = { w: 915, h: 412 };
    const short = { w: 915, h: 200 };
    const v0 = clampView(initialView(fb, "fit"), full, fb);
    const spot = { x: 960, y: 1000 };
    const r = viewForStage({ view: v0, from: full, to: short, fb, kbBefore: false, kbAfter: true, saved: null, spot, topInset: 0, margin: 44 });
    const p = placement(r.view, short, fb);
    const sy = p.y + spot.y * p.sy;
    expect(sy).toBeGreaterThanOrEqual(0);
    expect(sy).toBeLessThanOrEqual(short.h);
    // Back to the whole picture when the keyboard closes.
    const back = viewForStage({ view: r.view, from: short, to: full, fb, kbBefore: true, kbAfter: false, saved: r.saved, spot, topInset: 0, margin: 44 });
    expect(back.view).toEqual(v0);
  });
});
