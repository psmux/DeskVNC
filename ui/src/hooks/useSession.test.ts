import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The shell, faked at the IPC boundary.
let permission: unknown = null;
const calls: { cmd: string; args: Record<string, unknown> }[] = [];

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: async (cmd: string, args?: Record<string, unknown>) => {
    calls.push({ cmd, args: args ?? {} });
    if (cmd === "boundary_show_display") return true;
    if (cmd === "connect_session") return { status: "connected", sessionId: "s1" };
    if (cmd === "boundary_permission") return permission;
    return null;
  },
  Channel: class {
    onmessage: ((data: unknown) => void) | null = null;
  },
}));
const listeners: ((ev: { payload: unknown }) => void)[] = [];
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: (ev: { payload: unknown }) => void) => {
    if (name === "session://event") listeners.push(handler);
    return () => {};
  },
  emit: async () => {},
}));

const { useSession, tabNameFor, BOUNDARY_GENERIC_NAME } = await import("./useSession");
type Params = Parameters<typeof useSession>[0];
type Api = ReturnType<typeof useSession>;

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const bridge = {
  onFrame: () => {},
  onDesktopResize: () => {},
  onCursorShape: () => {},
  onCursorPosition: () => {},
  onPty: () => {},
};

let api: Api;
function Viewer({ params }: { params: Params }): ReactNode {
  api = useSession(params, bridge);
  return null;
}

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  calls.length = 0;
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

async function flush(): Promise<void> {
  for (let i = 0; i < 8; i++) await act(async () => await Promise.resolve());
}

const adHoc: Params = {
  sessionId: "s1",
  profileId: null,
  address: "192.0.2.10",
  port: 5900,
  name: "192.0.2.10",
  protocol: "vnc",
};

const connects = (): Record<string, unknown>[] =>
  calls.filter((c) => c.cmd === "connect_session").map((c) => c.args);

describe("a session saved as a host while it is connected", () => {
  it("keeps its connection, and reconnects as the saved host", async () => {
    act(() => root.render(createElement(Viewer, { params: adHoc })));
    await flush();
    expect(connects()).toHaveLength(1);
    expect(connects()[0].profileId).toBeNull();

    // What "Add to saved hosts" does to the tab's params.
    act(() => root.render(createElement(Viewer, { params: { ...adHoc, profileId: "h1", name: "Studio" } })));
    await flush();
    expect(connects()).toHaveLength(1);
    expect(calls.some((c) => c.cmd === "disconnect_session")).toBe(false);

    // The next connect is the saved host's, so it reads its stored password.
    act(() => api.retryConnect());
    await flush();
    expect(connects()).toHaveLength(2);
    expect(connects()[1].profileId).toBe("h1");
  });
});

describe("the name a Boundary tab shows", () => {
  const id = "5a1e0c3d00000000000000000000000000000000000000000000000000000001";

  it("keeps a saved host's name, whatever the computer calls itself", () => {
    expect(tabNameFor("boundary", "h1", id, BOUNDARY_GENERIC_NAME)).toBeNull();
    expect(tabNameFor("boundary", "h1", id, "FRONTDESK")).toBeNull();
  });

  it("uses the name the computer says", () => {
    expect(tabNameFor("boundary", null, id, "FRONTDESK")).toBe("FRONTDESK");
    expect(tabNameFor("boundary", null, "boundary-6f1c2d3e", "Front Desk")).toBe("Front Desk");
  });

  it("names an older computer opened by machine ID after its ID", () => {
    expect(tabNameFor("boundary", null, id, BOUNDARY_GENERIC_NAME)).toBe("Boundary 5a1e0c3d");
    expect(tabNameFor("boundary", null, `${id}@192.0.2.10:5940`, BOUNDARY_GENERIC_NAME)).toBe("Boundary 5a1e0c3d");
  });

  it("keeps the generic name for an invitation to an older computer", () => {
    expect(tabNameFor("boundary", null, "boundary-6f1c2d3e", BOUNDARY_GENERIC_NAME)).toBe(BOUNDARY_GENERIC_NAME);
  });

  it("leaves other protocols to the server", () => {
    expect(tabNameFor("vnc", "h1", "192.0.2.10", "Studio")).toBe("Studio");
  });
});

describe("a Boundary computer's displays", () => {
  it("go to the view in the order they came, and are taken back with the link", async () => {
    const told: [number, unknown[]][] = [];
    const listening = { ...bridge, onBoundaryDisplays: (shown: number, list: unknown[]) => told.push([shown, list]) };
    function Listening(): ReactNode {
      api = useSession({ ...adHoc, protocol: "boundary" }, listening);
      return null;
    }
    listeners.length = 0;
    act(() => root.render(createElement(Listening)));
    await flush();
    const say = (payload: object): void =>
      act(() => listeners.forEach((l) => l({ payload: { sessionId: "s1", ...payload } })));
    const display = { id: 7, name: "Left", x: 0, y: 0, width: 1920, height: 1080, primary: true };
    told.length = 0;
    act(() => {
      say({ type: "boundary-displays", shown: 0, displays: [] });
      say({ type: "boundary-displays", shown: 7, displays: [display, { id: "no" }] });
    });
    expect(told).toEqual([
      [0, []],
      [7, [display]],
    ]);

    say({ type: "state-changed", state: { state: "connecting" } });
    expect(told.at(-1)).toEqual([0, []]);

    expect(await api.showBoundaryDisplay(7)).toBe(true);
    expect(calls.at(-1)).toEqual({ cmd: "boundary_show_display", args: { sessionId: "s1", display: 7 } });
  });
});

describe("a window that started listening late", () => {
  const display = { id: 7, name: "Left", x: 0, y: 0, width: 1920, height: 1080, primary: true };
  const late = { displays: { shown: 7, displays: [display] } };

  async function open(heardFirst: boolean): Promise<[number, unknown[]][]> {
    const told: [number, unknown[]][] = [];
    const listening = { ...bridge, onBoundaryDisplays: (shown: number, list: unknown[]) => told.push([shown, list]) };
    function Listening(): ReactNode {
      api = useSession({ ...adHoc, protocol: "boundary" }, listening);
      return null;
    }
    listeners.length = 0;
    permission = {
      get control() {
        // The event lands while the question is on its way.
        if (heardFirst)
          listeners.forEach((l) => l({ payload: { sessionId: "s1", type: "boundary-displays", shown: 9, displays: [{ ...display, id: 9 }] } }));
        heardFirst = false;
        return true;
      },
      displays: late.displays,
    };
    act(() => root.render(createElement(Listening)));
    await flush();
    permission = null;
    return told;
  }

  it("asks which displays there are", async () => {
    expect(await open(false)).toEqual([[7, [display]]]);
  });

  it("keeps what it heard meanwhile, which is newer", async () => {
    expect(await open(true)).toEqual([[9, [{ ...display, id: 9 }]]]);
  });
});
