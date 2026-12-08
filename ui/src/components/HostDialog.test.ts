import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { act } from "react";
import { HostDialog, draftFromHost, type HostDraft } from "./HostDialog";
import { blankHostProfile } from "../lib/types";
import { rdpCredentialPayload, vncCredentialPayload, vncTakesUsername } from "../lib/hostDraft";
import { savedUserNames } from "../lib/tauri";

// The editor asks the keychain for saved names and whether a password is
// there. Those answers are what a host saved by 0.29.0 would give.
vi.mock("../lib/tauri", async (orig) => ({
  ...(await orig<typeof import("../lib/tauri")>()),
  savedUserNames: vi.fn(async () => ({ vncUser: "alice", rdpUser: null, rdpDomain: null, sshUser: null })),
  hasSavedPassword: vi.fn(async () => true),
}));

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

/** A Mac saved with Apple Screen Sharing whose library row says "no password". */
function savedMac(): HostDraft {
  return draftFromHost({
    ...blankHostProfile(),
    id: "mac-1",
    friendlyName: "Office Mac",
    address: "192.168.1.3",
    port: 5900,
    osHint: "macos",
    securityPref: "apple-dh",
    hasPassword: false,
  });
}

function field(label: string): HTMLInputElement {
  const labels = [...document.querySelectorAll("label")];
  const found = labels.find((l) => l.textContent?.startsWith(label));
  const input = found?.querySelector("input") ?? found?.parentElement?.querySelector("input");
  if (!input) throw new Error(`no field ${label}`);
  return input as HTMLInputElement;
}

/** Type the way a person does: React only hears a native input event. */
function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setter.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function button(text: string): HTMLButtonElement {
  const b = [...document.querySelectorAll("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no button ${text}`);
  return b as HTMLButtonElement;
}

async function open(onSave: (d: HostDraft) => void): Promise<void> {
  await act(async () => {
    root.render(
      createElement(HostDialog, { draft: savedMac(), groups: [], tags: [], onSave, onClose: () => {} }),
    );
  });
  // let the keychain answers land
  await act(async () => {
    await Promise.resolve();
  });
}

describe("editing a saved Mac", () => {
  it("shows the saved user name and says a password is kept", async () => {
    await open(() => {});
    expect(field("User name").value).toBe("alice");
    expect(field("Password").placeholder).toContain("unchanged");
  });

  it("saves a new user name and password typed over the old ones", async () => {
    const saved: HostDraft[] = [];
    await open((d) => saved.push(d));
    type(field("User name"), "bob");
    type(field("Password"), "new-secret");
    await act(async () => {
      button("Save Changes").click();
    });
    expect(saved).toHaveLength(1);
    const d = saved[0];
    // The exact payload Library sends to `save_password` for this draft.
    expect(vncCredentialPayload(d.vncUser, d.password, vncTakesUsername(d.securityPref, d.osHint))).toEqual({
      vencryptUser: "bob",
      vencryptPass: "new-secret",
    });
  });

  it("keeps the saved login when the boxes are left alone", async () => {
    const saved: HostDraft[] = [];
    await open((d) => saved.push(d));
    await act(async () => {
      button("Save Changes").click();
    });
    const d = saved[0];
    expect(d.password).toBe("");
    // Only the name goes back, and the Rust merge keeps the stored password.
    expect(vncCredentialPayload(d.vncUser, d.password, true)).toEqual({ vencryptUser: "alice" });
  });

  it("asks each time by default and saves a chosen session for someone at the Mac", async () => {
    const saved: HostDraft[] = [];
    await open((d) => saved.push(d));
    act(() => button("Advanced").click());
    const label = [...document.querySelectorAll("label")].find((l) =>
      l.textContent?.startsWith("When someone is using the Mac"),
    );
    const select = (label?.querySelector("select") ??
      label?.parentElement?.querySelector("select")) as HTMLSelectElement | null;
    if (!select) throw new Error("no Mac session field");
    expect(select.value).toBe("ask");
    act(() => {
      select.value = "share";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await act(async () => {
      button("Save Changes").click();
    });
    expect(saved[0]?.macSession).toBe("share");
  });
});

describe("a host imported from a .rdp file", () => {
  function importedDraft(): HostDraft {
    const d = draftFromHost(null, {
      protocol: "rdp",
      friendlyName: "Imported",
      address: "192.0.2.10",
      port: 3390,
      importNotes: [
        "the file uses an RD Gateway. The setting is kept, and connecting through a gateway is not supported yet",
      ],
    });
    return { ...d, rdp: d.rdp ? { ...d.rdp, fullscreen: true } : null };
  }

  it("says what did not come across, above the form", async () => {
    await act(async () => {
      root.render(
        createElement(HostDialog, { draft: importedDraft(), groups: [], tags: [], onSave: () => {}, onClose: () => {} }),
      );
    });
    const note = document.querySelector('[role="note"]');
    expect(note?.textContent).toContain("Imported from a Remote Desktop file");
    expect(note?.textContent).toContain("The file uses an RD Gateway");
    expect(note?.textContent).toContain("not supported yet.");
  });

  it("shows and saves Open full screen", async () => {
    const saved: HostDraft[] = [];
    await act(async () => {
      root.render(
        createElement(HostDialog, {
          draft: importedDraft(),
          groups: [],
          tags: [],
          onSave: (d: HostDraft) => saved.push(d),
          onClose: () => {},
        }),
      );
    });
    const box = field("Open full screen");
    expect(box.checked).toBe(true);
    act(() => box.click());
    act(() => button("Add Host").click());
    expect(saved[0]?.rdp?.fullscreen).toBe(false);
  });

  it("shows no note for a host typed in by hand", async () => {
    await open(() => {});
    expect(document.querySelector('[role="note"]')).toBeNull();
  });
});

// Issue #124: a Windows account with no password.
describe("the RDP no password box", () => {
  function savedPc(): HostDraft {
    return draftFromHost({
      ...blankHostProfile("rdp"),
      id: "pc-1",
      friendlyName: "Office PC",
      address: "192.0.2.30",
      hasPassword: false,
    });
  }

  async function openPc(onSave: (d: HostDraft) => void): Promise<void> {
    await act(async () => {
      root.render(createElement(HostDialog, { draft: savedPc(), groups: [], tags: [], onSave, onClose: () => {} }));
    });
    await act(async () => {
      await Promise.resolve();
    });
  }

  function box(): HTMLInputElement {
    const b = document.querySelector<HTMLInputElement>('input[name="rdp-no-password"]');
    if (!b) throw new Error("no 'This account has no password' box");
    return b;
  }

  function forget(d: HostDraft): boolean {
    // The rule Library applies when it saves the draft.
    return Boolean(d.rdpBlankSaved && !d.rdpNoPassword && !d.password);
  }

  it("starts unticked, so an empty box still means nothing is saved", async () => {
    const saved: HostDraft[] = [];
    await openPc((d) => saved.push(d));
    expect(box().checked).toBe(false);
    await act(async () => {
      button("Save Changes").click();
    });
    const d = saved[0];
    expect(d.rdpNoPassword).toBeFalsy();
    expect(rdpCredentialPayload({ user: d.rdpUser, domain: d.rdpDomain, password: d.password }).payload).toEqual({});
  });

  it("saves an explicit blank when ticked", async () => {
    const saved: HostDraft[] = [];
    await openPc((d) => saved.push(d));
    type(field("User name"), "alice");
    act(() => box().click());
    expect(field("Password").disabled).toBe(true);
    await act(async () => {
      button("Save Changes").click();
    });
    const d = saved[0];
    expect(d.rdpNoPassword).toBe(true);
    expect(
      rdpCredentialPayload({ user: d.rdpUser, domain: d.rdpDomain, password: d.password, noPassword: d.rdpNoPassword })
        .payload,
    ).toEqual({ rdpUser: "alice", rdpPassword: "" });
  });

  it("shows a saved blank ticked, and unticking it forgets the blank", async () => {
    vi.mocked(savedUserNames).mockResolvedValueOnce({
      vncUser: null,
      rdpUser: "alice",
      rdpDomain: null,
      sshUser: null,
      rdpBlankPassword: true,
    });
    const saved: HostDraft[] = [];
    await openPc((d) => saved.push(d));
    expect(box().checked).toBe(true);
    act(() => box().click());
    expect(document.body.textContent).toContain("you will be asked when you connect");
    await act(async () => {
      button("Save Changes").click();
    });
    const d = saved[0];
    expect(d.rdpNoPassword).toBe(false);
    expect(forget(d)).toBe(true);
    expect(
      rdpCredentialPayload({ user: d.rdpUser, domain: d.rdpDomain, password: d.password, forgetPassword: forget(d) }),
    ).toEqual({ payload: { rdpUser: "alice" }, forgetPassword: true });
  });

  it("is not offered for a VNC host", async () => {
    await open(() => {});
    expect(document.querySelector('input[name="rdp-no-password"]')).toBeNull();
  });
});
