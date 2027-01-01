import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { HostDisplay } from "../../api/contract";
import { DisplaySwitcher, SWITCH_TIMEOUT_MS, displayLabel, displaySize, matchDisplay, readingOrder, sanitizeChoice, toChoice, type DisplayChoice } from "../displays";

const d = (id: number, name: string, x: number, width = 1920, height = 1080, more: Partial<HostDisplay> = {}): HostDisplay => ({
  id,
  name,
  x,
  y: 0,
  width,
  height,
  primary: x === 0,
  ...more,
});

describe("order and labels", () => {
  it("reads left to right, then top to bottom, and leaves the given list alone", () => {
    const given = [d(1, "main", 0), d(2, "below", 0, 1920, 1080, { y: 1080 }), d(3, "left", -1920)];
    expect(readingOrder(given).map((x) => x.id)).toEqual([3, 1, 2]);
    expect(given.map((x) => x.id)).toEqual([1, 2, 3]);
  });

  it("names them by place and says the size", () => {
    expect(displayLabel(0)).toBe("Display 1");
    expect(displaySize({ width: 2560, height: 1440 })).toBe("2560 \u00d7 1440");
  });
});

describe("finding a remembered display", () => {
  const was = toChoice(d(9, "Side", 1920, 2560, 1440));

  it("goes by name and size, whatever the id and the position", () => {
    expect(matchDisplay(was, [d(1, "Main", 0), d(2, "Side", -2560, 2560, 1440)])?.id).toBe(2);
  });

  it("goes by position and size when the name is new", () => {
    expect(matchDisplay(was, [d(1, "Main", 0), d(2, "Other", 1920, 2560, 1440)])?.id).toBe(2);
  });

  it("finds nothing once the size is another", () => {
    expect(matchDisplay(was, [d(9, "Side", 1920)])).toBeNull();
  });

  it("does not take an empty name for a name", () => {
    const nameless = toChoice(d(9, "", 1920));
    expect(matchDisplay(nameless, [d(1, "", 0), d(2, "", 3840)])).toBeNull();
    expect(matchDisplay(nameless, [d(1, "", 0), d(2, "", 1920)])?.id).toBe(2);
  });

  it("tells twins apart by position, then by which was the main one, and never guesses", () => {
    const twin = toChoice(d(9, "Twin", 1920));
    expect(matchDisplay(twin, [d(1, "Twin", 0), d(2, "Twin", 1920)])?.id).toBe(2);
    expect(matchDisplay(twin, [d(1, "Twin", 0), d(2, "Twin", -1920)])?.id).toBe(2);
    expect(matchDisplay(twin, [d(1, "Twin", 0), d(2, "Twin", -1920), d(3, "Twin", 3840)])).toBeNull();
  });

  it("reads back only what is a choice", () => {
    expect(sanitizeChoice(JSON.parse(JSON.stringify(was)))).toEqual(was);
    for (const bad of [undefined, null, "x", {}, { ...was, width: "2560" }, { ...was, x: null }, { ...was, name: 3 }]) expect(sanitizeChoice(bad)).toBeNull();
  });
});

describe("DisplaySwitcher", () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  const A = d(1, "A", 0);
  const B = d(2, "B", 1920);
  const C = d(3, "C", 3840);

  function make(recalled: DisplayChoice | null = null) {
    const out = { asked: [] as number[], shown: null as number | null, switched: 0, failed: [] as string[], kept: [] as string[] };
    const ask = vi.fn(async (id: number) => void out.asked.push(id));
    const sw = new DisplaySwitcher({
      ask,
      onDisplays: (x) => (out.shown = x?.shown ?? null),
      onSwitched: () => out.switched++,
      onFailed: (l) => out.failed.push(l),
      recall: () => recalled,
      remember: (c) => out.kept.push(c.name),
    });
    return { sw, out, ask };
  }

  it("moves the selection only when the answer comes, and keeps the choice then", () => {
    const { sw, out } = make();
    sw.onList([A, B], 1);
    expect(out).toMatchObject({ asked: [], switched: 0 });
    sw.pick(2);
    expect(out).toMatchObject({ asked: [2], shown: 1, kept: [], switched: 0 });
    sw.onList([A, B], 2);
    expect(out).toMatchObject({ shown: 2, kept: ["B"], switched: 1, failed: [] });
  });

  it("says so when the answer still shows another, and keeps nothing", () => {
    const { sw, out } = make();
    sw.onList([A, B], 1);
    sw.pick(2);
    sw.onList([A, B], 1);
    expect(out).toMatchObject({ shown: 1, failed: ["Display 2"], kept: [], switched: 0 });
    sw.onList([A, B], 1);
    expect(out.failed).toHaveLength(1);
  });

  it("does not take a change of the list for the answer, unless the display is gone", () => {
    const { sw, out } = make();
    sw.onList([A, B], 1);
    sw.pick(2);
    sw.onList([A, B, C], 1);
    expect(out.failed).toEqual([]);
    sw.onList([A, B, C], 2);
    expect(out.kept).toEqual(["B"]);
    sw.pick(3);
    sw.onList([A, B], 2);
    expect(out.failed).toEqual(["Display 3"]);
  });

  it("fails when nothing is heard, or when it could not be asked", async () => {
    const { sw, out, ask } = make();
    sw.onList([A, B], 1);
    sw.pick(2);
    vi.advanceTimersByTime(SWITCH_TIMEOUT_MS);
    expect(out.failed).toEqual(["Display 2"]);
    ask.mockRejectedValueOnce("unknown session: s1");
    sw.pick(2);
    await vi.advanceTimersByTimeAsync(0);
    expect(out.failed).toEqual(["Display 2", "Display 2"]);
    await vi.advanceTimersByTimeAsync(SWITCH_TIMEOUT_MS * 2);
    expect(out.failed).toHaveLength(2);
  });

  it("holds a pick made while one is on its way, and the newest wins", () => {
    const { sw, out } = make();
    sw.onList([A, B, C], 1);
    sw.pick(2);
    sw.pick(1);
    sw.pick(3);
    expect(out.asked).toEqual([2]);
    sw.onList([A, B, C], 1);
    expect(out).toMatchObject({ asked: [2, 3], failed: [] });
    sw.onList([A, B, C], 3);
    expect(out).toMatchObject({ kept: ["C"], failed: [] });
  });

  it("goes back to the remembered one once per connection and takes no for an answer", () => {
    const { sw, out } = make(toChoice(B));
    sw.onList([A, B], 1);
    expect(out.asked).toEqual([2]);
    sw.onList([A, B], 1);
    sw.onList([A, B], 1);
    sw.onList([A, B, C], 1);
    expect(out).toMatchObject({ asked: [2], failed: [], kept: [] });

    // The link went and came back, with other ids.
    sw.clear();
    expect(out.shown).toBeNull();
    sw.onList([{ ...A, id: 11 }, { ...B, id: 12 }], 11);
    expect(out).toMatchObject({ asked: [2, 12], switched: 0 });
    sw.onList([{ ...A, id: 11 }, { ...B, id: 12 }], 12);
    expect(out.switched).toBe(1);
  });

  it("asks for nothing when the remembered one is gone or already shown", () => {
    const gone = make(toChoice(C));
    gone.sw.onList([A, B], 1);
    const shown = make(toChoice(A));
    shown.sw.onList([A, B], 1);
    expect([...gone.out.asked, ...shown.out.asked]).toEqual([]);
  });

  it("knows a reconnect that came back on another display, and one that did not", () => {
    const { sw, out } = make();
    sw.onList([A, B], 2);
    sw.clear();
    sw.onList([{ ...A, id: 5 }, { ...B, id: 6 }], 6);
    expect(out.switched).toBe(0);
    sw.clear();
    sw.onList([{ ...A, id: 6 }, { ...B, id: 5 }], 6);
    expect(out.switched).toBe(1);
  });

  it("does not call a display that only changed size another one", () => {
    const { sw, out } = make();
    sw.onList([A, B], 1);
    sw.onList([{ ...A, width: 1280, height: 720 }, B], 1);
    expect(out.switched).toBe(0);
  });
});
