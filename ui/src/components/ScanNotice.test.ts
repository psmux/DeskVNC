/**
 * #134: a network scan is announced before it starts, and the mDNS browse
 * follows its Preferences switch.
 *
 * These drive the real DiscoveryProvider with the Tauri bridge stubbed, so
 * "nothing is sent" means `scan_network` was never invoked.
 */
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoked: string[] = [];

vi.mock("../lib/tauri", () => ({
  inTauri: () => true,
  safeInvoke: vi.fn((cmd: string) => {
    invoked.push(cmd);
    return Promise.resolve(null);
  }),
  mustInvoke: vi.fn((cmd: string) => {
    invoked.push(cmd);
    return Promise.resolve(null);
  }),
  safeListen: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("../lib/mock", () => ({
  MOCK_DISCOVERED: [],
  useMockData: () => false,
}));

import { DiscoveryProvider, useDiscovery } from "../state/DiscoveryContext";
import { PREF_ASK_BEFORE_SCAN, PREF_MDNS, readBoolPref, writeBoolPref } from "../lib/prefs";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
let startScan: ReturnType<typeof useDiscovery>["startScan"];

function Probe(): null {
  startScan = useDiscovery().startScan;
  return null;
}

function mount(): void {
  act(() => {
    root.render(createElement(DiscoveryProvider, null, createElement(Probe)));
  });
}

const notice = (): HTMLElement | null => document.querySelector("[data-scan-notice]");
const scans = (): number => invoked.filter((c) => c === "scan_network").length;

async function click(selector: string): Promise<void> {
  await act(async () => {
    document.querySelector<HTMLElement>(selector)!.click();
    await Promise.resolve();
  });
}

/**
 * Start a scan without waiting for it, as a button press does. The scan's
 * promise comes back in a box: an async function returning a bare promise
 * would wait for it, and it waits on the notice.
 */
async function press(): Promise<{ done: Promise<void> }> {
  let done!: Promise<void>;
  await act(async () => {
    done = startScan();
    await Promise.resolve();
  });
  return { done };
}

beforeEach(() => {
  localStorage.clear();
  invoked.length = 0;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe("the scan notice", () => {
  it("is shown before the first scan, and nothing is sent until Scan", async () => {
    mount();
    const { done } = await press();
    expect(notice()).not.toBeNull();
    expect(notice()!.textContent).toContain("port scan");
    expect(scans()).toBe(0);

    await click("[data-scan-notice] [data-confirm]");
    await done;
    expect(notice()).toBeNull();
    expect(scans()).toBe(1);
  });

  it("is not shown again once Scan is chosen with Don't ask again ticked, the default", async () => {
    mount();
    const { done: first } = await press();
    expect(document.querySelector<HTMLInputElement>("[data-dont-ask]")!.checked).toBe(true);
    await click("[data-scan-notice] [data-confirm]");
    await first;
    expect(readBoolPref(PREF_ASK_BEFORE_SCAN, true)).toBe(false);

    // The first scan is still "running" as far as the provider knows; a
    // scan-complete would end it. A fresh provider stands in for a later day.
    act(() => root.unmount());
    root = createRoot(host);
    mount();
    await press();
    expect(notice()).toBeNull();
    expect(scans()).toBe(2);
  });

  it("starts nothing and stores nothing on Cancel, and asks again next time", async () => {
    mount();
    const { done } = await press();
    await click("[data-scan-notice] [data-cancel]");
    await done;
    expect(notice()).toBeNull();
    expect(scans()).toBe(0);
    expect(readBoolPref(PREF_ASK_BEFORE_SCAN, true)).toBe(true);

    await press();
    expect(notice()).not.toBeNull();
  });

  it("keeps asking when Don't ask again is unticked", async () => {
    mount();
    const { done } = await press();
    await act(async () => {
      document.querySelector<HTMLInputElement>("[data-dont-ask]")!.click();
      await Promise.resolve();
    });
    await click("[data-scan-notice] [data-confirm]");
    await done;
    expect(scans()).toBe(1);
    expect(readBoolPref(PREF_ASK_BEFORE_SCAN, true)).toBe(true);
  });

  it("is skipped when Ask before scanning is off in Preferences", async () => {
    writeBoolPref(PREF_ASK_BEFORE_SCAN, false);
    mount();
    await press();
    expect(notice()).toBeNull();
    expect(scans()).toBe(1);
  });

  it("does not stack a second notice for a second press", async () => {
    mount();
    await press();
    const { done: second } = await press();
    await act(async () => {
      await second;
    });
    expect(document.querySelectorAll("[data-scan-notice]").length).toBe(1);
    expect(scans()).toBe(0);
  });
});

describe("the mDNS browse", () => {
  it("starts on its own by default, and sends no scan", () => {
    mount();
    expect(invoked).toContain("start_discovery");
    expect(scans()).toBe(0);
  });

  it("does not start when switched off, and follows the switch", () => {
    writeBoolPref(PREF_MDNS, false);
    mount();
    expect(invoked).not.toContain("start_discovery");

    act(() => writeBoolPref(PREF_MDNS, true));
    expect(invoked.filter((c) => c === "start_discovery").length).toBe(1);

    act(() => writeBoolPref(PREF_MDNS, false));
    expect(invoked).toContain("stop_discovery");
  });
});
