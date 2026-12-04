import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { Sidebar } from "./Sidebar";
import type { HostGroup, HostTag } from "../lib/types";

vi.mock("./AgentConnect", () => ({ AgentConnect: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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

const groups: HostGroup[] = [{ id: "g1", name: "Office", parentId: null, sort: 0 }];
const tags: HostTag[] = [{ id: "t1", name: "prod", color: "#4f8ef7" }];

function render(calls: { group: string[]; tag: string[]; toggled: string[] }): void {
  act(() =>
    root.render(
      createElement(Sidebar, {
        hosts: [],
        groups,
        tags,
        nearbyCount: 0,
        selection: { kind: "all" },
        onSelect: () => {},
        activeTagIds: new Set<string>(),
        tagMode: "or",
        onToggleTag: (id) => calls.toggled.push(id),
        onToggleTagMode: () => {},
        onNewGroup: () => {},
        onNewTag: () => {},
        onOpenPreferences: () => {},
        onGroupContextMenu: (g) => calls.group.push(g.id),
        onTagContextMenu: (t) => calls.tag.push(t.id),
      }),
    ),
  );
}

const byLabel = (label: string): HTMLButtonElement =>
  host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;

describe("Sidebar edit controls", () => {
  it("gives each group a button that opens its menu, reachable without a right click", () => {
    const calls = { group: [] as string[], tag: [] as string[], toggled: [] as string[] };
    render(calls);
    const more = byLabel("Actions for Office");
    expect(more).not.toBeNull();
    expect(more.getAttribute("aria-haspopup")).toBe("menu");
    act(() => more.click());
    expect(calls.group).toEqual(["g1"]);
  });

  it("filters by a tag normally, and opens its menu while editing tags", () => {
    const calls = { group: [] as string[], tag: [] as string[], toggled: [] as string[] };
    render(calls);
    const chip = (): HTMLButtonElement =>
      [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "prod")!;
    act(() => chip().click());
    expect(calls.toggled).toEqual(["t1"]);

    act(() => byLabel("Edit tags").click());
    expect(byLabel("Done editing tags").getAttribute("aria-pressed")).toBe("true");
    act(() => byLabel("Edit the tag prod").click());
    expect(calls.tag).toEqual(["t1"]);
    expect(calls.toggled).toEqual(["t1"]);
  });

  it("opens a tag's menu on right click", () => {
    const calls = { group: [] as string[], tag: [] as string[], toggled: [] as string[] };
    render(calls);
    const chip = [...host.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "prod")!;
    act(() => {
      chip.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 40, clientY: 50 }));
    });
    expect(calls.tag).toEqual(["t1"]);
  });
});
