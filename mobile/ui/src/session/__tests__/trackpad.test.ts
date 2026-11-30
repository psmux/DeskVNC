/**
 * Trackpad pointer steps: a slow finger has to be able to put the pointer on
 * a scrollbar a few desktop pixels wide, and a slow move zoomed in has to
 * move the pointer at all.
 */
import { describe, expect, it } from "vitest";
import { trackpadStep } from "../input/viewport";

const fb = { w: 1600, h: 900 };

/** Feed finger moves through the step, the way the session screen does. */
function run(x: number, y: number, moves: [number, number][], scale: number) {
  let p = { x, y, rx: 0, ry: 0 };
  const xs: number[] = [];
  for (const [dx, dy] of moves) {
    p = trackpadStep(fb, p.x, p.y, p.rx, p.ry, dx, dy, scale);
    xs.push(p.x);
  }
  return { p, xs };
}

describe("trackpad steps", () => {
  it("moves the pointer on a slow move while zoomed in", () => {
    // Zoomed in, 2 screen pixels per desktop pixel; the finger creeps right
    // a third of a pixel per event. Ten events must move the pointer.
    const { p } = run(500, 400, Array.from({ length: 10 }, () => [0.33, 0] as [number, number]), 2);
    expect(p.x).toBeGreaterThan(500);
  });

  it("can stop on every pixel of a narrow scrollbar with the whole desktop showing", () => {
    // A 400 pixel wide phone shows a 1600 pixel desktop at a quarter scale.
    // Creeping right half a screen pixel at a time must not skip more than
    // three desktop pixels per event, so a 14 pixel scrollbar can be hit.
    const { xs } = run(1500, 400, Array.from({ length: 40 }, () => [0.5, 0] as [number, number]), 0.25);
    const jumps = xs.map((x, i) => x - (i === 0 ? 1500 : xs[i - 1]));
    expect(Math.max(...jumps)).toBeLessThanOrEqual(3);
    expect(xs[xs.length - 1]).toBeGreaterThan(1540);
  });

  it("still crosses the desktop quickly on a fast stroke", () => {
    const { p } = run(100, 400, Array.from({ length: 10 }, () => [30, 0] as [number, number]), 0.25);
    expect(p.x).toBeGreaterThanOrEqual(1599);
  });

  it("does not build up a remainder against the edge", () => {
    const { p } = run(1599, 400, Array.from({ length: 20 }, () => [0.4, 0] as [number, number]), 2);
    expect(p.x).toBe(1599);
    const back = trackpadStep(fb, p.x, p.y, p.rx, p.ry, -2, 0, 2);
    expect(back.x).toBeLessThan(1599);
  });
});
