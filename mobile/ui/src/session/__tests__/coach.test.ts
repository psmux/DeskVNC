// @vitest-environment jsdom
/**
 * The gesture tips show once per touch mode. They used to be remembered only
 * when "Got it" was pressed, so a card closed with Back, or one that was open
 * when the session dropped, came back on every reconnect.
 */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Coach, coachSeen } from "../ui/Coach";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  document.body.innerHTML = "";
});

function show(mode: "trackpad" | "direct"): () => void {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const root = createRoot(host);
  act(() => root.render(createElement(Coach, { mode, onDone: () => {} })));
  return () => act(() => root.unmount());
}

describe("touch mode coach", () => {
  it("counts as seen once it has been on screen, without Got it", () => {
    expect(coachSeen("direct")).toBe(false);
    const close = show("direct");
    close(); // Back, or the session dropping, takes it away
    expect(coachSeen("direct")).toBe(true);
    expect(coachSeen("trackpad")).toBe(false);
  });

  it("stays seen for the app run when the webview's storage throws", () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    const close = show("trackpad");
    close();
    expect(coachSeen("trackpad")).toBe(true);
  });
});
