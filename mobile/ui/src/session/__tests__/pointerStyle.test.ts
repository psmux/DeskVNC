import { describe, expect, it } from "vitest";
import { DEFAULT_PREFS } from "../../lib/prefs";
import { DEFAULT_POINTER_STYLE, POINTER_STYLES, pointerLook, sanitizePointerStyle } from "../pointerStyle";

describe("pointer style", () => {
  it("defaults to the ring the app always drew", () => {
    expect(DEFAULT_POINTER_STYLE).toBe("ring");
    expect(DEFAULT_PREFS.pointerStyle).toBe("ring");
    expect(pointerLook(DEFAULT_PREFS.pointerStyle, "trackpad", true)).toEqual({ marker: "ring", arrow: false });
  });

  it("offers ring, dot, none and bold", () => {
    expect(POINTER_STYLES.map((s) => s.value)).toEqual(["ring", "dot", "none", "bold"]);
  });

  it("none drops the marker and keeps the pointer itself", () => {
    expect(pointerLook("none", "trackpad", false)).toEqual({ marker: null, arrow: true });
    expect(pointerLook("none", "trackpad", true)).toEqual({ marker: null, arrow: false });
  });

  it("dot and bold swap the marker", () => {
    expect(pointerLook("dot", "trackpad", true).marker).toBe("dot");
    expect(pointerLook("bold", "trackpad", true).marker).toBe("bold");
  });

  it("the app draws its arrow only when the computer sends no pointer shape", () => {
    expect(pointerLook("ring", "trackpad", false).arrow).toBe(true);
    expect(pointerLook("ring", "trackpad", true).arrow).toBe(false);
  });

  it("direct touch draws nothing, whatever the style", () => {
    for (const s of POINTER_STYLES) expect(pointerLook(s.value, "direct", false)).toEqual({ marker: null, arrow: false });
  });

  it("a broken stored value gives the ring", () => {
    expect(sanitizePointerStyle("sparkles")).toBe("ring");
    expect(sanitizePointerStyle(undefined)).toBe("ring");
    expect(sanitizePointerStyle(3)).toBe("ring");
    expect(pointerLook("sparkles", "trackpad", true).marker).toBe("ring");
  });
});
