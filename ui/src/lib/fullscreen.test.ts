import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  leaveFullscreenNow,
  REVEAL_MS,
  revealTabs,
  setChromeHidden,
  shellChrome,
  useChromeHidden,
  useTabReveal,
  useWindowFullscreen,
} from "./fullscreen";
import { paneHeaderShown } from "../components/PaneHeader";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("shellChrome (issue #104)", () => {
  const base = { fullscreen: true, libraryInFront: false, keepChrome: false, revealed: false };

  it("hides the tab strip and the status bar for a session in full screen", () => {
    expect(shellChrome(base)).toEqual({ strip: "hidden", wall: false, hidden: true });
  });

  it("draws the tabs over the desktop when they are asked for, and keeps the status bar away", () => {
    expect(shellChrome({ ...base, revealed: true })).toEqual({
      strip: "overlay",
      wall: false,
      hidden: true,
    });
  });

  it("leaves the windowed layout exactly as it was", () => {
    expect(shellChrome({ ...base, fullscreen: false })).toEqual({
      strip: "inline",
      wall: true,
      hidden: false,
    });
    expect(shellChrome({ ...base, fullscreen: false, revealed: true }).strip).toBe("inline");
  });

  it("keeps the chrome with the library in front, or when Preferences says so", () => {
    expect(shellChrome({ ...base, libraryInFront: true }).hidden).toBe(false);
    expect(shellChrome({ ...base, keepChrome: true }).hidden).toBe(false);
  });
});

describe("paneHeaderShown in full screen", () => {
  it("drops a lone pane's reserved header, keeps it for a split", () => {
    expect(paneHeaderShown(false, true, null, true)).toBe(false);
    expect(paneHeaderShown(false, true, null, false)).toBe(true);
    expect(paneHeaderShown(true, true, null, true)).toBe(true);
  });
});

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
  setChromeHidden(false);
  delete (document as { fullscreenElement?: unknown }).fullscreenElement;
});

function pointerAt(y: number): void {
  act(() => {
    window.dispatchEvent(new MouseEvent("pointermove", { clientY: y, bubbles: true }));
  });
}

describe("useTabReveal", () => {
  let seen: ReturnType<typeof useTabReveal>;
  function Probe({ armed }: { armed: boolean }): ReactNode {
    seen = useTabReveal(armed);
    return null;
  }

  it("shows the tabs at the top edge and puts them away again", () => {
    vi.useFakeTimers();
    act(() => root.render(createElement(Probe, { armed: true })));
    pointerAt(300);
    expect(seen.revealed).toBe(false);
    pointerAt(0);
    expect(seen.revealed).toBe(true);
    act(() => vi.advanceTimersByTime(REVEAL_MS + 10));
    expect(seen.revealed).toBe(false);
  });

  it("stays while the pointer is on the tabs", () => {
    vi.useFakeTimers();
    act(() => root.render(createElement(Probe, { armed: true })));
    pointerAt(0);
    act(() => seen.hold());
    act(() => vi.advanceTimersByTime(REVEAL_MS * 4));
    expect(seen.revealed).toBe(true);
    act(() => seen.release());
    act(() => vi.advanceTimersByTime(REVEAL_MS + 10));
    expect(seen.revealed).toBe(false);
  });

  it("answers the toolbar's Show tabs, and does nothing when there is nothing hidden", () => {
    act(() => root.render(createElement(Probe, { armed: false })));
    pointerAt(0);
    act(() => revealTabs());
    expect(seen.revealed).toBe(false);

    act(() => root.render(createElement(Probe, { armed: true })));
    act(() => revealTabs());
    expect(seen.revealed).toBe(true);
    act(() => seen.hide());
    expect(seen.revealed).toBe(false);
  });
});

describe("useWindowFullscreen and useChromeHidden", () => {
  it("follows the window in and out of full screen", async () => {
    let fs = false;
    function Probe(): ReactNode {
      fs = useWindowFullscreen();
      return null;
    }
    act(() => root.render(createElement(Probe)));
    await act(async () => {});
    expect(fs).toBe(false);

    Object.defineProperty(document, "fullscreenElement", {
      configurable: true,
      get: () => document.body,
    });
    await act(async () => {
      document.dispatchEvent(new Event("fullscreenchange"));
    });
    expect(fs).toBe(true);

    Object.defineProperty(document, "fullscreenElement", { configurable: true, get: () => null });
    await act(async () => {
      window.dispatchEvent(new Event("resize"));
    });
    expect(fs).toBe(false);
  });

  it("shares whether the chrome is hidden", () => {
    let hidden = false;
    function Probe(): ReactNode {
      hidden = useChromeHidden();
      return null;
    }
    act(() => root.render(createElement(Probe)));
    expect(hidden).toBe(false);
    act(() => setChromeHidden(true));
    expect(hidden).toBe(true);
  });
});

describe("leaveFullscreenNow (issue #156)", () => {
  it("leaves when the session in front closes and the library comes back", () => {
    expect(
      leaveFullscreenNow({ fullscreen: true, libraryWasInFront: false, libraryInFront: true }),
    ).toBe(true);
  });

  it("stays when the window was not in full screen", () => {
    expect(
      leaveFullscreenNow({ fullscreen: false, libraryWasInFront: false, libraryInFront: true }),
    ).toBe(false);
  });

  it("stays while a session is still in front", () => {
    expect(
      leaveFullscreenNow({ fullscreen: true, libraryWasInFront: false, libraryInFront: false }),
    ).toBe(false);
  });

  it("leaves alone a library somebody put in full screen themselves", () => {
    expect(
      leaveFullscreenNow({ fullscreen: true, libraryWasInFront: true, libraryInFront: true }),
    ).toBe(false);
  });
});
