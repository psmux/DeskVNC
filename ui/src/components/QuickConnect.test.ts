import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement, createRef } from "react";
import { createRoot, type Root } from "react-dom/client";
import { QuickConnect } from "./QuickConnect";
import { blankHostProfile, type DiscoveredHost, type HostProfile, type ProtocolKind } from "../lib/types";
import type { Identify } from "../lib/identify";

// The two buttons beside the field read app state this test does not need.
vi.mock("./BoundaryConnect", () => ({ BoundaryConnect: () => null }));
vi.mock("./GetHelp", () => ({ GetHelp: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
// jsdom has no layout, and the list scrolls its highlighted row into view.
Element.prototype.scrollIntoView ??= function () {};

type Call = [ProtocolKind, string, number];

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

/** The bar as Library draws it, with these past quick connects. */
function render(
  recents: string[],
  calls: Call[],
  more: { hosts?: HostProfile[]; identify?: Identify; onHost?: (h: HostProfile) => void } = {},
): HTMLInputElement {
  act(() => {
    root.render(
      createElement(QuickConnect, {
        hosts: more.hosts ?? [],
        identify: more.identify,
        discovered: [],
        recents,
        inputRef: createRef<HTMLInputElement>(),
        onConnectHost: more.onHost ?? (() => {}),
        onConnectAddress: (protocol, address, port) => calls.push([protocol, address, port]),
        onRemember: () => {},
      }),
    );
  });
  return host.querySelector("input")!;
}

/** Type the way a person does: React only hears a native input event. */
function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    input.focus();
    setter.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function key(input: HTMLInputElement, name: string): void {
  act(() => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
  });
}

function connectButton(): HTMLButtonElement {
  const b = [...host.querySelectorAll("button")].find((x) => x.textContent?.trim() === "Connect");
  if (!b) throw new Error("no Connect button");
  return b as HTMLButtonElement;
}

/** The protocol chip, the control just left of Connect. */
function chip(): HTMLButtonElement {
  return connectButton().previousElementSibling as HTMLButtonElement;
}

function option(text: string): HTMLElement {
  const o = [...host.querySelectorAll<HTMLElement>("[role=option]")].find((x) => x.textContent?.includes(text));
  if (!o) throw new Error(`no suggestion ${text}`);
  return o;
}

/** The mouse passing over a row on its way somewhere else. */
function hover(el: HTMLElement): void {
  act(() => {
    el.dispatchEvent(new MouseEvent("pointermove", { bubbles: true }));
    el.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
  });
}

function placeOfConnect(): number {
  const b = connectButton();
  return [...b.parentElement!.children].indexOf(b);
}

describe("a bare address in the quick connect bar", () => {
  it("does not move the Connect button when typing brings up the protocol chip", () => {
    const input = render([], []);
    const before = placeOfConnect();
    type(input, "192.0.2.5");
    // A chip put in ahead of Connect pushed it right by the chip's width, so
    // a click aimed at Connect landed on the chip and switched to RDP.
    expect(placeOfConnect()).toBe(before);
  });

  it("keeps the protocol chip out of reach while the field is empty", () => {
    render([], []);
    expect(chip().className).toContain("invisible");
    expect(chip().disabled).toBe(true);
  });

  it("connects with VNC on Connect, whatever an RDP recent for that address says", () => {
    const calls: Call[] = [];
    const input = render(["rdp://192.0.2.5"], calls);
    type(input, "192.0.2.5");
    hover(option("rdp://192.0.2.5"));
    act(() => connectButton().click());
    expect(calls).toEqual([["vnc", "192.0.2.5", 5900]]);
  });

  it("connects with VNC on Enter when the mouse only passed over an RDP suggestion", () => {
    const calls: Call[] = [];
    const input = render(["rdp://192.0.2.5"], calls);
    type(input, "192.0.2.5");
    hover(option("rdp://192.0.2.5"));
    key(input, "Enter");
    expect(calls).toEqual([["vnc", "192.0.2.5", 5900]]);
  });

  it("uses a suggestion picked with the arrow keys", () => {
    const calls: Call[] = [];
    const input = render(["rdp://192.0.2.5"], calls);
    type(input, "192.0.2.5");
    key(input, "ArrowDown");
    key(input, "ArrowDown");
    key(input, "Enter");
    expect(calls).toEqual([["rdp", "192.0.2.5", 3389]]);
  });

  it("uses a suggestion that was clicked", () => {
    const calls: Call[] = [];
    const input = render(["rdp://192.0.2.5"], calls);
    type(input, "192.0.2.5");
    act(() => option("rdp://192.0.2.5").click());
    expect(calls).toEqual([["rdp", "192.0.2.5", 3389]]);
  });

  it("uses the protocol the person picked on the chip", () => {
    const calls: Call[] = [];
    const input = render([], calls);
    type(input, "192.0.2.5");
    act(() => chip().click());
    act(() => connectButton().click());
    // On its own port: this used to dial Remote Desktop on VNC's 5900.
    expect(calls).toEqual([["rdp", "192.0.2.5", 3389]]);
  });
});

describe("an address asked what it offers", () => {
  const ID = "ab".repeat(32);
  const PORT: Record<ProtocolKind, number> = { vnc: 5900, rdp: 3389, ssh: 22, boundary: 5940 };
  const row = (protocol: ProtocolKind, address = "192.168.50.7"): DiscoveredHost => ({
    id: `${address}:${PORT[protocol]}`,
    name: "FRONTDESK",
    address,
    port: PORT[protocol],
    osHint: "windows",
    serverHint: "",
    securityHint: null,
    security: "unknown",
    securityTypes: [],
    source: "manual",
    protocol,
    boundaryId: protocol === "boundary" ? ID : null,
    savedHostId: null,
  });
  const settle = (ms = 0) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it("lists a Boundary computer while the address is typed, and Enter opens it", async () => {
    const calls: Call[] = [];
    const identify = vi.fn<Identify>(async () => [row("boundary")]);
    const input = render([], calls, { identify });
    type(input, "192.168.50.7");
    await settle(400);
    expect(identify).toHaveBeenCalledExactlyOnceWith("192.168.50.7", null, false);
    expect(option("FRONTDESK").textContent).toContain("answering now");
    expect(chip().textContent?.toLowerCase()).toBe("boundary");
    key(input, "Enter");
    expect(calls).toEqual([["boundary", `${ID}@192.168.50.7`, 5940]]);
  });

  it("opens the saved computer when its machine ID is the one answering", async () => {
    const saved = { ...blankHostProfile("boundary"), id: "h1", friendlyName: "Desk", address: ID };
    const opened: string[] = [];
    const calls: Call[] = [];
    const input = render([], calls, {
      hosts: [saved],
      identify: async () => [row("boundary")],
      onHost: (h) => opened.push(h.id),
    });
    type(input, "192.168.50.7");
    await settle(400);
    expect(option("Desk").textContent).toContain("saved host");
    key(input, "Enter");
    expect([opened, calls]).toEqual([["h1"], []]);
  });

  it("asks on Enter when Enter comes before the answer", async () => {
    const calls: Call[] = [];
    const identify = vi.fn<Identify>(async () => [row("rdp")]);
    const input = render([], calls, { identify });
    type(input, "192.168.50.7");
    key(input, "Enter");
    await settle();
    expect(identify).toHaveBeenCalledExactlyOnceWith("192.168.50.7", null, true);
    expect(calls).toEqual([["rdp", "192.168.50.7", 3389]]);
  });

  it("keeps VNC first when several services answer, and lists the rest", async () => {
    const calls: Call[] = [];
    const input = render([], calls, { identify: async () => [row("rdp"), row("ssh"), row("vnc"), row("boundary")] });
    type(input, "192.168.50.7");
    await settle(400);
    expect(host.querySelectorAll("[role=option]")).toHaveLength(4);
    key(input, "Enter");
    expect(calls).toEqual([["vnc", "192.168.50.7", 5900]]);
  });

  it("says so when nothing answers, and goes ahead on the second try", async () => {
    const calls: Call[] = [];
    const input = render([], calls, { identify: async () => [] });
    type(input, "192.168.50.7");
    key(input, "Enter");
    await settle();
    expect(calls).toEqual([]);
    expect(host.textContent).toContain("Nothing answered there.");
    key(input, "Enter");
    expect(calls).toEqual([["vnc", "192.168.50.7", 5900]]);
  });

  it("connects as before when the shell cannot answer", async () => {
    const calls: Call[] = [];
    const input = render([], calls, { identify: async () => null });
    type(input, "192.168.50.7");
    key(input, "Enter");
    await settle();
    expect(calls).toEqual([["vnc", "192.168.50.7", 5900]]);
  });

  it("drops an answer for an address that has been edited since", async () => {
    const calls: Call[] = [];
    let reply: (rows: DiscoveredHost[]) => void = () => {};
    const input = render([], calls, { identify: () => new Promise((r) => (reply = r)) });
    type(input, "192.168.50.7");
    key(input, "Enter");
    type(input, "192.168.50.71");
    reply([row("rdp")]);
    await settle();
    expect(calls).toEqual([]);
    expect(host.textContent).not.toContain("FRONTDESK");
  });

  it("contacts neither a name nor a public address before Enter, and keeps the typed name", async () => {
    const calls: Call[] = [];
    const identify = vi.fn<Identify>(async () => [row("rdp")]);
    const input = render([], calls, { identify });
    type(input, "8.8.8.8");
    await settle(1000);
    type(input, "frontdesk");
    await settle(1000);
    expect(identify).not.toHaveBeenCalled();
    key(input, "Enter");
    await settle();
    expect(calls).toEqual([["rdp", "frontdesk", 3389]]);
  });

  it("does not ask when the protocol was named", async () => {
    const calls: Call[] = [];
    const identify = vi.fn<Identify>(async () => [row("vnc")]);
    const input = render([], calls, { identify });
    type(input, "rdp:192.168.50.7");
    await settle(1000);
    key(input, "Enter");
    expect(identify).not.toHaveBeenCalled();
    expect(calls).toEqual([["rdp", "192.168.50.7", 3389]]);
  });

  it("takes boundary: and pins the machine ID that answers", async () => {
    const calls: Call[] = [];
    const input = render([], calls, { identify: async () => [row("vnc"), row("boundary")] });
    type(input, "boundary:192.168.50.7");
    key(input, "Enter");
    await settle();
    expect(calls).toEqual([["boundary", `${ID}@192.168.50.7`, 5940]]);
  });
});
