import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { useAutoSaveNotice } from "./useAutoSaveNotice";
import { HOST_AUTOSAVED_EVENT } from "../lib/autoSave";

const events = vi.hoisted(() => new Map<string, (payload: unknown) => void>());
vi.mock("@tauri-apps/api/event", () => ({ emit: vi.fn() }));
vi.mock("../lib/tauri", () => ({
  inTauri: () => true,
  safeListen: async (name: string, handler: (payload: unknown) => void) => {
    events.set(name, handler);
    return () => events.delete(name);
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe("auto-save notice", () => {
  it("still reports the saved host after the session gains a profile", async () => {
    const element = document.createElement("div");
    const root = createRoot(element);
    const push = vi.fn();
    function Session({ profileId }: { profileId: string | null }): null {
      useAutoSaveNotice({ sessionId: "s1", profileId, protocol: "vnc" }, { state: "connecting" }, "GNOME", push);
      return null;
    }

    await act(async () => root.render(createElement(Session, { profileId: null })));
    await act(async () => root.render(createElement(Session, { profileId: "h1" })));
    await act(async () => events.get(HOST_AUTOSAVED_EVENT)?.({ sessionId: "s1", name: "Nano" }));
    expect(push).toHaveBeenCalledOnce();
    expect(push.mock.calls[0][1]).toContain("Nano");

    await act(async () => root.unmount());
    events.clear();
  });
});
