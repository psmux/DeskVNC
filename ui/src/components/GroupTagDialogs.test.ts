import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { act, createElement, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { DeleteGroupDialog, DeleteTagDialog, MergeDialog, NameDialog } from "./GroupTagDialogs";
import type { HostGroup } from "../lib/types";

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

function render(el: ReactElement): void {
  act(() => root.render(el));
}

function button(text: string): HTMLButtonElement {
  const found = [...document.body.querySelectorAll("button")].find((b) => b.textContent?.trim() === text);
  if (!found) throw new Error(`no button "${text}"`);
  return found;
}

function click(el: HTMLElement): void {
  act(() => el.click());
}

const lab: HostGroup = { id: "lab", name: "Lab", parentId: null, sort: 0 };
const office: HostGroup = { id: "office", name: "Office", parentId: null, sort: 1 };
const home: HostGroup = { id: "home", name: "Home", parentId: null, sort: 2 };

describe("DeleteGroupDialog", () => {
  it("deletes an empty group after a plain confirm", () => {
    const calls: Array<string | null> = [];
    render(
      createElement(DeleteGroupDialog, {
        group: lab, hostCount: 0, subgroupCount: 0, targets: [office],
        onConfirm: (into) => calls.push(into), onClose: () => {},
      }),
    );
    expect(document.body.textContent).toContain("It has no hosts in it");
    expect(document.body.querySelector("select")).toBeNull();
    click(button("Delete group"));
    expect(calls).toEqual([null]);
  });

  it("asks where the hosts of a non empty group go, and sends the group picked", () => {
    const calls: Array<string | null> = [];
    render(
      createElement(DeleteGroupDialog, {
        group: lab, hostCount: 3, subgroupCount: 0, targets: [home, office],
        onConfirm: (into) => calls.push(into), onClose: () => {},
      }),
    );
    expect(document.body.textContent).toContain("Lab still has 3 hosts in it");
    expect(document.body.textContent).toContain("No host is deleted");
    const select = document.body.querySelector("select")!;
    act(() => {
      select.value = "office";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    click(button("Move hosts and delete group"));
    expect(calls).toEqual(["office"]);
  });

  it("can take the hosts out of every group instead", () => {
    const calls: Array<string | null> = [];
    render(
      createElement(DeleteGroupDialog, {
        group: lab, hostCount: 1, subgroupCount: 2, targets: [office],
        onConfirm: (into) => calls.push(into), onClose: () => {},
      }),
    );
    expect(document.body.textContent).toContain("Its 2 subgroups are kept.");
    const none = [...document.body.querySelectorAll<HTMLInputElement>('input[type="radio"]')][1];
    click(none);
    click(button("Move hosts and delete group"));
    expect(calls).toEqual([null]);
  });

  it("with no other group, offers only no group", () => {
    const calls: Array<string | null> = [];
    render(
      createElement(DeleteGroupDialog, {
        group: lab, hostCount: 2, subgroupCount: 0, targets: [],
        onConfirm: (into) => calls.push(into), onClose: () => {},
      }),
    );
    expect(document.body.querySelector("select")).toBeNull();
    click(button("Move hosts and delete group"));
    expect(calls).toEqual([null]);
  });
});

describe("DeleteTagDialog", () => {
  const tag = { id: "t", name: "prod", color: "#4f8ef7" };

  it("says how many hosts lose a tag in use", () => {
    let confirmed = 0;
    render(createElement(DeleteTagDialog, { tag, hostCount: 4, onConfirm: () => confirmed++, onClose: () => {} }));
    expect(document.body.textContent).toContain("prod is on 4 hosts");
    click(button("Remove from 4 hosts and delete"));
    expect(confirmed).toBe(1);
  });

  it("deletes an unused tag after a plain confirm", () => {
    let confirmed = 0;
    render(createElement(DeleteTagDialog, { tag, hostCount: 0, onConfirm: () => confirmed++, onClose: () => {} }));
    expect(document.body.textContent).toContain("No host uses it");
    click(button("Delete tag"));
    expect(confirmed).toBe(1);
  });
});

describe("MergeDialog", () => {
  it("names both sides and the hosts that move before merging", () => {
    let confirmed = 0;
    render(
      createElement(MergeDialog, {
        kind: "group", from: "Lab", into: "Office", hostCount: 5,
        onConfirm: () => confirmed++, onClose: () => {},
      }),
    );
    expect(document.body.textContent).toContain("A group called Office already exists. Merge Lab into it?");
    expect(document.body.textContent).toContain("Its 5 hosts move to Office");
    click(button("Merge"));
    expect(confirmed).toBe(1);
  });
});

describe("NameDialog", () => {
  it("starts from the current name when renaming, and saves the new one", () => {
    const got: Array<[string, string]> = [];
    render(
      createElement(NameDialog, {
        kind: "tag", initial: { name: "prod", color: "#123456" },
        onSubmit: (name, color) => got.push([name, color]), onClose: () => {},
      }),
    );
    const input = document.body.querySelector("input")!;
    expect(input.value).toBe("prod");
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    act(() => {
      setter.call(input, "  production ");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    click(button("Save"));
    // A colour from an old file that is not one of the swatches is kept.
    expect(got).toEqual([["production", "#123456"]]);
  });
});
