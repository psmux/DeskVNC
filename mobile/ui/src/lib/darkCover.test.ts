// @vitest-environment jsdom
/**
 * While the session's black stage is up, the page root is black too. When
 * the phone keyboard closed, the strip it left showed the body's light theme
 * background for a moment, a white panel over the bottom of the session.
 */
import { describe, expect, it } from "vitest";
import { holdDarkCover } from "./systemBars";

describe("the page background under a dark cover", () => {
  it("is dark while a cover is held and back to the theme after", () => {
    const root = document.documentElement;
    expect(root.classList.contains("dv-dark-cover")).toBe(false);
    const a = holdDarkCover();
    const b = holdDarkCover();
    expect(root.classList.contains("dv-dark-cover")).toBe(true);
    a();
    expect(root.classList.contains("dv-dark-cover")).toBe(true);
    b();
    expect(root.classList.contains("dv-dark-cover")).toBe(false);
  });
});
