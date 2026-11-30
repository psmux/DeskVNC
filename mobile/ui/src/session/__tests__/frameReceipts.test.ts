import { describe, expect, it } from "vitest";
import { FrameReceipts } from "../frameReceipts";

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
