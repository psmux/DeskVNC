// @vitest-environment jsdom
/** The choice of display on the session screen, from the event to the picture. */
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Api, ConnectTarget, HostDisplay, SessionEvent } from "../../api/contract";
import { forgetDisplayChoice, readPrefs, setPrefs } from "../../lib/prefs";

const seen = vi.hoisted(() => ({
  transform: null as null | { x: number; y: number; scaleX: number; scaleY: number },
  cursor: null as null | { x: number; y: number },
}));

vi.mock("../render/WebGLRenderer", () => ({
  WebGLRenderer: class {
    onNotice: ((m: string) => void) | null = null;
    start(): void {}
    stop(): void {}
    dispose(): void {}
    markDirty(): void {}
    drawNow(): void {}
    setRemoteSize(): void {}
    setTransformOverride(t: typeof seen.transform): void {
      seen.transform = t;
    }
    setCursorPosition(x: number, y: number): void {
      seen.cursor = { x, y };
    }
    hasFrame(): boolean {
      return false;
    }
  },
}));

import { SessionScreen } from "../SessionScreen";

const g = globalThis as unknown as Record<string, unknown>;
g.IS_REACT_ACT_ENVIRONMENT = true;
let stageChanged: () => void = () => {};
g.ResizeObserver = class {
  constructor(cb: () => void) {
    stageChanged = cb;
  }
  observe(): void {}
  disconnect(): void {}
};

const SIDE: HostDisplay = { id: 2, name: "Side", x: -1920, y: 0, width: 1920, height: 1080, primary: false };
const MAIN: HostDisplay = { id: 1, name: "Main", x: 0, y: 0, width: 1920, height: 1080, primary: true };
const SAVED: ConnectTarget = { kind: "saved", hostId: "h1" };

let root: Root | null = null;
let host: HTMLDivElement;
let asked: number[];
let emit: (e: Record<string, unknown>) => Promise<void>;

beforeEach(() => {
  setPrefs({ displayChoices: {} });
  seen.transform = null;
  seen.cursor = null;
  asked = [];
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ left: 0, top: 0, width: 400, height: 800, right: 400, bottom: 800, x: 0, y: 0, toJSON: () => ({}) });
  host = document.createElement("div");
  document.body.appendChild(host);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  host.remove();
  vi.restoreAllMocks();
});

async function open(target: ConnectTarget = SAVED): Promise<void> {
  let onEvent: (e: SessionEvent) => void = () => {};
  const nothing = async () => {};
  const api = {
    sessionConnect: async (_t: unknown, _f: unknown, on: typeof onEvent) => {
      onEvent = on;
      return { sessionId: "s1" };
    },
    sessionShowDisplay: async (_s: string, id: number) => void asked.push(id),
    hostsList: async () => [],
    sessionDisconnect: nothing,
    sessionQuality: nothing,
    sessionInput: nothing,
    sessionFramesTaken: nothing,
    localNetworkState: async () => "granted",
  } as unknown as Api;
  emit = (e) => act(async () => onEvent({ sessionId: "s1", ...e } as SessionEvent));
  root = createRoot(host);
  await act(async () => root!.render(createElement(SessionScreen, { api, target, onExit: () => {} })));
  for (let i = 0; i < 5; i++) await act(async () => {});
  await emit({ type: "desktop-resize", width: 1920, height: 1080 });
  await emit({ type: "state-changed", state: { state: "connected" } });
}

const list = (shown: number, displays = [MAIN, SIDE]) => emit({ type: "boundary-displays", shown, displays });
const click = (el: Element | null | undefined) => act(async () => (el as HTMLElement).click());
const tool = () => [...host.querySelectorAll(".dv-s-tool")].find((b) => b.textContent === "Display");
const openTools = () => click(host.querySelector(".dv-s-handle"));
const cards = () => [...host.querySelectorAll('[role="radiogroup"][aria-label="Display"] [role="radio"]')];
const toast = () => host.querySelector(".dv-s-toast")?.textContent ?? null;
const zoomIn = () =>
  act(async () => void host.querySelector(".dv-s-stage")!.dispatchEvent(new WheelEvent("wheel", { deltaY: -300, ctrlKey: true, clientX: 50, clientY: 400, bubbles: true, cancelable: true })));

describe("the control", () => {
  it("is not there for a computer that never says, or has one display", async () => {
    await open();
    await openTools();
    expect(host.querySelectorAll(".dv-s-tool")).toHaveLength(7);
    expect(tool()).toBeUndefined();
    await list(1, [MAIN]);
    expect(tool()).toBeUndefined();
  });

  it("lists two in reading order, with size, the main one marked and the shown one selected", async () => {
    await open();
    await list(1);
    await openTools();
    await click(tool());
    expect(cards().map((c) => [...c.querySelectorAll("strong, span")].map((x) => x.textContent))).toEqual([
      ["Display 1", "1920 \u00d7 1080"],
      ["Display 2", "1920 \u00d7 1080", "Main display"],
    ]);
    expect(cards().map((c) => c.getAttribute("aria-checked"))).toEqual(["false", "true"]);
  });

  it("closes its sheet and goes when the list is taken back", async () => {
    await open();
    await list(1);
    await openTools();
    await click(tool());
    await emit({ type: "boundary-displays", shown: 0, displays: [] });
    expect(cards()).toHaveLength(0);
    await openTools();
    expect(tool()).toBeUndefined();
  });
});

describe("switching", () => {
  async function pickSide(): Promise<void> {
    await openTools();
    await click(tool());
    await click(cards()[0]);
  }
  async function selected(): Promise<(string | null)[]> {
    await openTools();
    await click(tool());
    return cards().map((c) => c.getAttribute("aria-checked"));
  }

  it("asks, selects on the answer, and remembers it for this computer", async () => {
    await open();
    await list(1);
    await pickSide();
    expect(asked).toEqual([2]);
    expect(readPrefs().displayChoices).toEqual({});
    expect(await selected()).toEqual(["false", "true"]);
    await list(2);
    expect(cards().map((c) => c.getAttribute("aria-checked"))).toEqual(["true", "false"]);
    expect(readPrefs().displayChoices.h1).toMatchObject({ name: "Side", x: -1920 });
    expect(toast()).toBeNull();
    forgetDisplayChoice("h1");
    expect(readPrefs().displayChoices).toEqual({});
  });

  it("says when it could not, and remembers nothing", async () => {
    await open();
    await list(1);
    await pickSide();
    await list(1);
    expect(toast()).toBe("Could not switch to Display 1");
    expect(readPrefs().displayChoices).toEqual({});
    expect(await selected()).toEqual(["false", "true"]);
  });

  it("starts the view and the pointer over, also between displays of one size", async () => {
    await open();
    await list(1);
    const start = seen.transform;
    await zoomIn();
    await emit({ type: "cursor-position", x: 10, y: 20 });
    expect(seen.transform).not.toEqual(start);
    expect(host.querySelector(".dv-s-zoomchip")).not.toBeNull();
    seen.cursor = null;
    await list(2);
    expect(seen.transform).toEqual(start);
    expect(seen.cursor).toEqual({ x: 960, y: 540 });
    expect(host.querySelector(".dv-s-zoomchip")).toBeNull();
  });

  it("fits a display of another size, whichever of the two events comes first", async () => {
    await open();
    await list(1);
    for (const sizeFirst of [true, false]) {
      await zoomIn();
      const w = sizeFirst ? 1280 : 2560;
      const steps = [() => emit({ type: "desktop-resize", width: w, height: 720 }), () => list(sizeFirst ? 2 : 1)];
      for (const step of sizeFirst ? steps : steps.reverse()) await step();
      expect(seen.transform!.scaleX).toBeCloseTo((400 * (window.devicePixelRatio || 1)) / w);
      expect(seen.cursor).toEqual({ x: w / 2, y: 360 });
    }
  });

  it("does not bring the old view back when the phone keyboard closes after a switch", async () => {
    const vv = Object.assign(new EventTarget(), { height: window.innerHeight, offsetTop: 0 });
    vi.stubGlobal("visualViewport", vv);
    await open();
    await list(1);
    const start = seen.transform;
    await zoomIn();
    const keyboard = (px: number) =>
      act(async () => {
        vv.height = window.innerHeight - px;
        vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockReturnValue({ left: 0, top: 0, width: 400, height: 800 - px } as DOMRect);
        vv.dispatchEvent(new Event("resize"));
        stageChanged();
      });
    await keyboard(320);
    expect(host.querySelector(".kb-open")).not.toBeNull();
    await list(2);
    await keyboard(0);
    expect(host.querySelector(".kb-open")).toBeNull();
    expect(seen.transform).toEqual(start);
    vi.unstubAllGlobals();
  });

  it("leaves a zoomed view alone when the list only repeats", async () => {
    await open();
    await list(1);
    await zoomIn();
    const zoomed = seen.transform;
    await list(1);
    expect(seen.transform).toEqual(zoomed);
  });
});

describe("the remembered display", () => {
  const choice = { name: "Side", x: -1920, y: 0, width: 1920, height: 1080, primary: false };

  it("is asked for once after connecting and once after each reconnect", async () => {
    setPrefs({ displayChoices: { h1: choice } });
    await open();
    await list(1);
    await list(1);
    await list(1);
    expect(asked).toEqual([2]);
    expect(toast()).toBeNull();
    await emit({ type: "boundary-displays", shown: 0, displays: [] });
    await list(7, [{ ...MAIN, id: 7 }, { ...SIDE, id: 8 }]);
    expect(asked).toEqual([2, 8]);
  });

  it("belongs to its own computer", async () => {
    setPrefs({ displayChoices: { h2: choice } });
    await open();
    await list(1);
    expect(asked).toEqual([]);
  });

  it("holds across a dropped link on a computer that is not saved, and is not stored", async () => {
    await open({ kind: "adhoc", protocol: "boundary", address: "123456789012", port: 0 });
    await list(1);
    await openTools();
    await click(tool());
    await click(cards()[0]);
    await list(2);
    await emit({ type: "boundary-displays", shown: 0, displays: [] });
    await list(1);
    expect(asked).toEqual([2, 2]);
    expect(readPrefs().displayChoices).toEqual({});
  });
});
