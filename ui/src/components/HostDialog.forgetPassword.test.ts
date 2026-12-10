import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createElement, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { HostDialog, draftFromHost, type HostDraft } from "./HostDialog";
import { ForgetPasswordDialog } from "./ForgetPassword";
import { blankHostProfile, type ProtocolKind } from "../lib/types";
import type { SavedCredential } from "../lib/savedCredentials";

const ADMIN: SavedCredential = {
  id: "cred-admin",
  name: "Office admin",
  kind: "password",
  username: "admin",
  domain: "CORP",
  keyPath: null,
  hasSecret: true,
  createdAt: 1,
  updatedAt: 1,
};

// What the keychain says it holds for the host being edited.
let names: { rdpUser?: string; rdpDomain?: string; sshUser?: string } | null = null;

vi.mock("../lib/tauri", async (orig) => ({
  ...(await orig<typeof import("../lib/tauri")>()),
  savedUserNames: vi.fn(async () => names),
  hasSavedPassword: vi.fn(async () => false),
}));

vi.mock("../lib/savedCredentials", async (orig) => ({
  ...(await orig<typeof import("../lib/savedCredentials")>()),
  listSavedCredentials: vi.fn(async () => [ADMIN]),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  names = null;
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function draft(
  protocol: ProtocolKind,
  { saved = true, hasPassword = true, credentialId = null }: { saved?: boolean; hasPassword?: boolean; credentialId?: string | null } = {},
): HostDraft {
  return draftFromHost({
    ...blankHostProfile(protocol),
    // An empty id is what a host not saved yet has.
    id: saved ? `host-${protocol}` : "",
    friendlyName: "Box",
    address: "192.0.2.20",
    hasPassword,
    credentialId,
  });
}

async function open(
  d: HostDraft,
  onSave: (d: HostDraft) => void,
  onForgetPassword?: (id: string) => Promise<void>,
): Promise<void> {
  await act(async () => {
    root.render(createElement(HostDialog, { draft: d, groups: [], tags: [], onSave, onClose: () => {}, onForgetPassword }));
  });
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

function findButton(text: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll("button")].find((x) => x.textContent?.trim() === text) as
    | HTMLButtonElement
    | undefined;
}

function button(text: string): HTMLButtonElement {
  const b = findButton(text);
  if (!b) throw new Error(`no button ${text}`);
  return b;
}

async function click(text: string): Promise<void> {
  await act(async () => {
    button(text).click();
  });
  await act(async () => {
    await Promise.resolve();
  });
}

describe("forgetting a host's saved password in the editor", () => {
  it.each<ProtocolKind>(["vnc", "rdp", "ssh", "boundary"])(
    "offers it on a saved %s host that has one, and says what goes",
    async (protocol) => {
      await open(draft(protocol), () => {}, vi.fn(async () => {}));
      await click("Forget saved password…");
      const text = document.body.textContent ?? "";
      expect(text).toContain("This removes the passwords and any key passphrase");
      expect(text).toContain("The user names and domain stay saved.");
    },
  );

  it("is not offered when nothing is saved, for a new host, or without a handler", async () => {
    await open(draft("vnc", { hasPassword: false }), () => {}, vi.fn(async () => {}));
    expect(findButton("Forget saved password…")).toBeUndefined();
    await open(draft("vnc", { saved: false }), () => {}, vi.fn(async () => {}));
    expect(findButton("Forget saved password…")).toBeUndefined();
    await open(draft("vnc"), () => {});
    expect(findButton("Forget saved password…")).toBeUndefined();
  });

  it("does nothing until it is confirmed, and Keep it backs out", async () => {
    const forget = vi.fn(async () => {});
    await open(draft("vnc"), () => {}, forget);
    await click("Forget saved password…");
    await click("Keep it");
    expect(forget).not.toHaveBeenCalled();
    expect(findButton("Forget saved password…")).toBeDefined();
  });

  it("forgets on confirm, says so, and keeps the user name and domain", async () => {
    names = { rdpUser: "alice", rdpDomain: "CORP" };
    const forget = vi.fn(async () => {});
    const saved: HostDraft[] = [];
    await open(draft("rdp"), (d) => saved.push(d), forget);
    const user = document.querySelector<HTMLInputElement>('input[placeholder="(unchanged)"]');
    expect(user?.value).toBe("alice");

    const pass = document.querySelector<HTMLInputElement>('input[type="password"]')!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    act(() => {
      setter.call(pass, "typed-not-saved");
      pass.dispatchEvent(new Event("input", { bubbles: true }));
    });

    await click("Forget saved password…");
    await click("Forget");
    expect(forget).toHaveBeenCalledWith("host-rdp");
    expect(findButton("Forget saved password…")).toBeUndefined();
    expect(document.querySelector('[role="status"]')?.textContent).toContain("Saved password forgotten");
    expect(user?.value).toBe("alice");

    await click("Save Changes");
    expect(saved[0].hasPassword).toBe(false);
    // A secret typed but never saved goes with the saved ones.
    expect(saved[0].password).toBe("");
    expect(saved[0].rdpUser).toBe("alice");
    expect(saved[0].rdpDomain).toBe("CORP");
  });

  it("says why when the store could not forget it, and keeps the password", async () => {
    const forget = vi.fn(async () => {
      throw new Error("the credential store is locked");
    });
    const saved: HostDraft[] = [];
    await open(draft("vnc"), (d) => saved.push(d), forget);
    await click("Forget saved password…");
    await click("Forget");
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("the credential store is locked");
    expect(findButton("Forget saved password…")).toBeDefined();
    await click("Save Changes");
    expect(saved[0].hasPassword).toBe(true);
  });
});

describe("a host on a saved credential", () => {
  it("offers to stop using it rather than forgetting, and never touches the credential", async () => {
    const forget = vi.fn(async () => {});
    const saved: HostDraft[] = [];
    await open(draft("rdp", { credentialId: ADMIN.id }), (d) => saved.push(d), forget);
    expect(findButton("Forget saved password…")).toBeUndefined();
    expect(document.body.textContent).toContain("Office admin stays saved for other hosts");

    await click("Stop using the saved credential");
    // Its own password is there to forget now, and forgetting it is the
    // host's entry only.
    await click("Forget saved password…");
    await click("Forget");
    expect(forget).toHaveBeenCalledWith("host-rdp");
    expect(forget).not.toHaveBeenCalledWith(expect.stringContaining(ADMIN.id));

    await click("Save Changes");
    expect(saved[0].credentialId).toBeNull();
  });
});

describe("the library's confirmation", () => {
  async function show(props: Partial<Parameters<typeof ForgetPasswordDialog>[0]>): Promise<{ confirm: () => void }> {
    const confirm = vi.fn();
    await act(async () => {
      root.render(
        createElement(ForgetPasswordDialog, {
          hostName: "Box",
          inFile: false,
          credentialName: null,
          usesCredential: false,
          onConfirm: confirm,
          onClose: () => {},
          ...props,
        }),
      );
    });
    return { confirm };
  }

  it("names where the secrets live and what goes", async () => {
    await show({ inFile: true });
    const text = document.body.textContent ?? "";
    expect(text).toContain("Forget saved password for Box");
    expect(text).toContain("in its encrypted file");
    expect(text).not.toContain("saved credential");
  });

  it("says a linked saved credential stays as it is", async () => {
    await show({ usesCredential: true, credentialName: "Office admin" });
    expect(document.body.textContent).toContain(
      "The saved credential Office admin is not changed, and this host still signs in with it.",
    );
  });

  it("calls back only on Forget", async () => {
    const { confirm } = await show({});
    await act(async () => {
      button("Cancel").click();
    });
    expect(confirm).not.toHaveBeenCalled();
    await act(async () => {
      button("Forget").click();
    });
    expect(confirm).toHaveBeenCalledTimes(1);
  });
});
