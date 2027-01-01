import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  BOUNDARY_CHOICE_ID,
  BoundaryDisplays,
  SWITCH_TIMEOUT_MS,
  boundaryDisplaysNote,
  boundaryRows,
  findRemembered,
  readDisplays,
  rememberDisplay,
  switchFailedText,
  usefulName,
  type BoundaryDisplaysState,
} from "./boundaryDisplays";
import { displayLabel, matchDisplay, type DisplayChoice } from "./displays";
import { readViewPrefs, sameViewPrefs, writeViewPrefs } from "./viewPrefs";
import type { BoundaryDisplay } from "./types";

function display(id: number, more: Partial<BoundaryDisplay> = {}): BoundaryDisplay {
  return { id, name: `DISPLAY${id}`, x: 0, y: 0, width: 1920, height: 1080, primary: false, ...more };
}

const MAIN = display(1, { primary: true });
const LEFT = display(2, { x: -1280, width: 1280, height: 1024 });
const RIGHT = display(3, { x: 1920 });

describe("the rows of a Boundary computer's displays", () => {
  const labels = (list: BoundaryDisplay[]): string[] => boundaryRows(list).map(displayLabel);

  it("are numbered in reading order, with the main one marked", () => {
    expect(labels([MAIN, LEFT, RIGHT])).toEqual([
      "Display 1 (1280×1024)",
      "Display 2 (1920×1080, main)",
      "Display 3 (1920×1080)",
    ]);
    expect(boundaryRows([MAIN, LEFT, RIGHT]).map((r) => r.id)).toEqual([2, 1, 3]);
  });

  it("carry a name that says something", () => {
    expect(labels([{ ...MAIN, name: "Studio" }, { ...RIGHT, name: "HDMI-1" }])).toEqual([
      "Display 1: Studio (1920×1080, main)",
      "Display 2: HDMI-1 (1920×1080)",
    ]);
  });

  it("are none for one display or none, with a word on why", () => {
    expect(boundaryRows([MAIN])).toEqual([]);
    expect(boundaryRows([])).toEqual([]);
    expect(boundaryDisplaysNote([MAIN])).toBe("This computer has one display.");
    expect(boundaryDisplaysNote([])).toBe("This computer does not offer a choice of displays.");
  });

  it("leave out names that are only a number, and marks that turn text around", () => {
    for (const name of ["", "  ", "DISPLAY1", "\\\\.\\DISPLAY12", "Screen 2", "monitor", "Display"]) {
      expect(usefulName(name)).toBeNull();
    }
    expect(usefulName("\u202eStudio\u0007 ")).toBe("Studio");
    expect(usefulName("Display Wall")).toBe("Display Wall");
    expect([...usefulName("x".repeat(64))!]).toHaveLength(40);
  });
});

describe("finding a remembered display again", () => {
  const studio = display(1, { name: "Studio", x: 1920 });

  it("goes by name and size, whatever its id and place are now", () => {
    const moved = display(9, { name: "Studio", x: -1920 });
    expect(findRemembered(rememberDisplay(studio), [RIGHT, moved])).toBe(moved);
  });

  it("then by place and size", () => {
    const renamed = display(9, { name: "Other", x: 1920 });
    expect(findRemembered(rememberDisplay(studio), [MAIN, renamed])).toBe(renamed);
    expect(findRemembered({ ...rememberDisplay(studio), name: "" }, [MAIN, renamed])).toBe(renamed);
  });

  it("tells a pair of the same monitor apart by place, or not at all", () => {
    const a = display(4, { name: "Twin" });
    const b = display(5, { name: "Twin", x: 1920 });
    expect(findRemembered(rememberDisplay(b), [a, b])).toBe(b);
    expect(findRemembered({ ...rememberDisplay(b), x: 50 }, [a, b])).toBeNull();
  });

  it("finds nothing for another size, for no choice, or for an old guessed cut", () => {
    expect(findRemembered(rememberDisplay(studio), [{ ...studio, width: 1280 }])).toBeNull();
    expect(findRemembered(null, [MAIN])).toBeNull();
    expect(findRemembered({ id: -1, x: 0, y: 0, width: 1920, height: 1080 }, [MAIN])).toBeNull();
  });
});

describe("a choice kept against a computer", () => {
  it("comes back from storage with its name, and a renamed one counts as changed", () => {
    localStorage.clear();
    const prefs = { ...readViewPrefs("none"), display: rememberDisplay(RIGHT) };
    writeViewPrefs("k", prefs);
    expect(readViewPrefs("k").display).toEqual(rememberDisplay(RIGHT));
    expect(sameViewPrefs(prefs, { ...prefs, display: { ...prefs.display, name: "x" } })).toBe(false);
    localStorage.clear();
  });

  it("keeps a VNC choice as it was", () => {
    localStorage.clear();
    const display: DisplayChoice = { id: 3, x: 0, y: 0, width: 800, height: 600 };
    writeViewPrefs("k", { ...readViewPrefs("none"), display });
    expect(readViewPrefs("k").display).toEqual(display);
    expect(Object.keys(readViewPrefs("k").display!)).not.toContain("name");
    localStorage.clear();
  });

  it("has an id no VNC display goes by", () => {
    const option = { id: BOUNDARY_CHOICE_ID, x: 5, y: 5, width: 10, height: 10 };
    expect(matchDisplay(rememberDisplay(RIGHT), [option])).toBeNull();
  });
});

it("reads only displays out of an event", () => {
  expect(readDisplays(undefined)).toEqual([]);
  expect(readDisplays([null, { id: "1" }, { ...MAIN, name: 4, primary: "yes" }])).toEqual([
    { ...MAIN, name: "", primary: false },
  ]);
});

describe("switching a Boundary computer's display", () => {
  let asked: number[];
  let remembered: DisplayChoice[];
  let failed: (number | null)[];
  let switched: number;
  let state: BoundaryDisplaysState;
  let sent: boolean;

  function session(wanted: DisplayChoice | null = null): BoundaryDisplays {
    return new BoundaryDisplays(wanted, {
      send: async (id) => {
        asked.push(id);
        return sent;
      },
      changed: (s) => {
        state = s;
      },
      remember: (c) => remembered.push(c),
      failed: (n) => failed.push(n),
      switched: () => switched++,
    });
  }

  beforeEach(() => {
    vi.useFakeTimers();
    asked = [];
    remembered = [];
    failed = [];
    switched = 0;
    sent = true;
    state = { displays: [], shown: null, busy: null };
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const list = [MAIN, LEFT, RIGHT];

  it("moves the tick, and remembers, only once the computer says so", () => {
    const s = session();
    s.told(1, list);
    s.choose(3);
    expect(asked).toEqual([3]);
    expect(state).toMatchObject({ shown: 1, busy: 3 });
    expect(remembered).toEqual([]);
    s.told(3, list);
    expect(state).toMatchObject({ shown: 3, busy: null });
    expect(remembered).toEqual([rememberDisplay(RIGHT)]);
    expect(switched).toBe(1);
    expect(failed).toEqual([]);
    vi.advanceTimersByTime(SWITCH_TIMEOUT_MS * 2);
    expect(failed).toEqual([]);
  });

  it("says so when the same list comes back with another display still shown", () => {
    const s = session();
    s.told(1, list);
    s.choose(3);
    s.told(1, [...list]);
    expect(state).toMatchObject({ shown: 1, busy: null });
    expect(failed).toEqual([3]);
    expect(remembered).toEqual([]);
    expect(switched).toBe(0);
    expect(switchFailedText(3)).toBe("The computer could not switch to display 3.");
    expect(switchFailedText(null)).toBe("The computer could not switch to that display.");
  });

  it("keeps waiting through a list that changed for another reason", () => {
    const s = session();
    s.told(1, [MAIN, RIGHT]);
    s.choose(3);
    s.told(1, list);
    expect(state.busy).toBe(3);
    expect(failed).toEqual([]);
    s.told(3, list);
    expect(failed).toEqual([]);
    expect(state).toMatchObject({ shown: 3, busy: null });
  });

  it("gives up when the display is unplugged, when nothing is said, and when there is no session", async () => {
    const s = session();
    s.told(1, list);
    s.choose(3);
    s.told(1, [MAIN, LEFT]);
    expect(failed).toEqual([3]);

    s.choose(2);
    await vi.advanceTimersByTimeAsync(SWITCH_TIMEOUT_MS);
    expect(state).toMatchObject({ shown: 1, busy: null });
    expect(failed).toEqual([3, 1]);

    sent = false;
    s.choose(2);
    await vi.advanceTimersByTimeAsync(0);
    expect(state.busy).toBeNull();
    expect(failed).toEqual([3, 1, 1]);
  });

  it("asks one thing at a time", () => {
    const s = session();
    s.told(1, list);
    s.choose(3);
    s.choose(2);
    expect(asked).toEqual([3]);
  });

  it("remembers the main display when it is picked again, or is shown already", () => {
    const s = session(rememberDisplay(RIGHT));
    s.told(3, list);
    s.choose(1);
    s.told(1, list);
    s.choose(1);
    expect(asked).toEqual([1]);
    expect(remembered).toEqual([rememberDisplay(MAIN), rememberDisplay(MAIN)]);
  });

  it("puts a remembered display back once a connection, under its new id", () => {
    const s = session(rememberDisplay(RIGHT));
    s.told(1, list);
    expect(asked).toEqual([3]);
    s.told(3, list);
    expect(remembered).toEqual([]);

    // The link drops and comes back, both lists in one go.
    const again = list.map((d) => ({ ...d, id: d.id + 20 }));
    s.told(0, []);
    expect(state.displays).toEqual([]);
    s.told(21, again);
    expect(asked).toEqual([3, 23]);
    s.told(23, again);

    // Someone at the computer moves it: that stands.
    s.told(21, again);
    expect(asked).toEqual([3, 23]);
  });

  it("does not ask a computer that refuses again until it reconnects, and mentions it once", () => {
    const s = session(rememberDisplay(RIGHT));
    for (let i = 0; i < 3; i++) {
      s.told(0, []);
      s.told(1, list);
      s.told(1, [...list]);
      s.told(1, [...list]);
    }
    expect(asked).toEqual([3, 3, 3]);
    expect(failed).toEqual([3]);
  });

  it("leaves the main display when the remembered one is not there, even if it turns up later", () => {
    const s = session(rememberDisplay(RIGHT));
    s.told(1, [MAIN, LEFT]);
    s.told(1, list);
    expect(asked).toEqual([]);
  });

  it("says nothing of a request the lost link took with it", () => {
    const s = session();
    s.told(1, list);
    s.choose(3);
    s.told(0, []);
    vi.advanceTimersByTime(SWITCH_TIMEOUT_MS * 2);
    expect(failed).toEqual([]);
    expect(state.busy).toBeNull();
  });

  it("keeps the scroll position over a reconnect to the same display only", () => {
    const s = session();
    const again = list.map((d) => ({ ...d, id: d.id + 20 }));
    s.told(1, list);
    s.told(0, []);
    s.told(21, again);
    expect(switched).toBe(0);
    s.told(0, []);
    s.told(3, list);
    expect(switched).toBe(1);
  });
});
