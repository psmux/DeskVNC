import { afterEach, describe, expect, it, vi } from "vitest";
import { FrameReceipts } from "../frameReceipts";

describe("FrameReceipts with the browser's queueMicrotask", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("calls it with no object as its this, as a browser requires", async () => {
    // A browser's queueMicrotask throws "Illegal invocation" when called as
    // a method of anything but the window.
    vi.stubGlobal("queueMicrotask", function (this: unknown, run: () => void) {
      if (this !== undefined && this !== globalThis) throw new TypeError("Illegal invocation");
      void Promise.resolve().then(run);
    });
    const sent: number[] = [];
    const r = new FrameReceipts((_id, n) => sent.push(n));
    r.setSession("s3");
    expect(() => r.took()).not.toThrow();
    r.took();
    await Promise.resolve();
    await Promise.resolve();
    expect(sent).toEqual([2]);
  });
});

function rig() {
  const sent: [string, number][] = [];
  const queue: (() => void)[] = [];
  const r = new FrameReceipts(
    (id, n) => sent.push([id, n]),
    (run) => queue.push(run),
  );
  const flush = () => {
    while (queue.length) queue.shift()?.();
  };
  return { r, sent, flush };
}

describe("FrameReceipts", () => {
  it("acknowledges messages that arrive together with one call", () => {
    const { r, sent, flush } = rig();
    r.setSession("s1");
    r.took();
    r.took();
    r.took();
    flush();
    expect(sent).toEqual([["s1", 3]]);
  });

  it("acknowledges every message, so Rust never waits on one it sent", () => {
    const { r, sent, flush } = rig();
    r.setSession("s1");
    for (let i = 0; i < 5; i++) {
      r.took();
      flush();
    }
    expect(sent.reduce((n, [, c]) => n + c, 0)).toBe(5);
  });

  it("keeps the count for frames that come before the session id", () => {
    const { r, sent, flush } = rig();
    r.took();
    r.took();
    flush();
    expect(sent).toEqual([]);
    r.setSession("s2");
    flush();
    expect(sent).toEqual([["s2", 2]]);
  });
});
