import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createElement, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import {
  HostDialog,
  draftFromHost,
  filesCredentialToMake,
  withFilesCredential,
  type HostDraft,
} from "./HostDialog";
import { FilesLoginForm } from "./FilePanel";
import { blankHostProfile } from "../lib/types";
import { defaultCredentialName, type SavedCredential } from "../lib/savedCredentials";

// Issue #135: a login entered for file transfer is named, stored and reused
// as a saved credential, from the host editor and from the Files panel.

const ADMIN: SavedCredential = {
  id: "cred-admin",
  name: "Office admin",
  kind: "password",
  username: "admin",
  domain: null,
  keyPath: null,
  hasSecret: true,
  createdAt: 1,
  updatedAt: 1,
};

vi.mock("../lib/tauri", async (orig) => ({
  ...(await orig<typeof import("../lib/tauri")>()),
  savedUserNames: vi.fn(async () => null),
  hasSavedPassword: vi.fn(async () => false),
}));

let listed: SavedCredential[] = [ADMIN];
const saveSavedCredential = vi.fn(async (c: SavedCredential, secret: string) => ({
  saved: { ...c, hasSecret: Boolean(secret), createdAt: 5, updatedAt: 5 },
  outcome: "saved" as const,
}));

vi.mock("../lib/savedCredentials", async (orig) => ({
  ...(await orig<typeof import("../lib/savedCredentials")>()),
  listSavedCredentials: vi.fn(async () => listed),
  saveSavedCredential: (c: SavedCredential, s: string) => saveSavedCredential(c, s),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  saveSavedCredential.mockClear();
  listed = [ADMIN];
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

/** A VNC host whose Files login is a password, so Advanced opens on it. */
function draft(files: Record<string, unknown> = { auth: "password" }): HostDraft {
  return draftFromHost({
    ...blankHostProfile("vnc"),
    id: "host-vnc",
    friendlyName: "Box",
    address: "192.0.2.20",
    sshTunnel: JSON.stringify({ enabled: false, host: "", port: 22, user: "", auth: "stored", files }),
  });
}

async function open(d: HostDraft, onSave: (d: HostDraft) => void): Promise<void> {
  await act(async () => {
    root.render(createElement(HostDialog, { draft: d, groups: [], tags: [], onSave, onClose: () => {} }));
  });
  await act(async () => {
    await Promise.resolve();
  });
}

function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setter.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function choose(select: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  act(() => {
    setter.call(select, value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

function field<T extends Element = HTMLInputElement>(label: string): T {
  const el = document.querySelector(`[aria-label="${label}"]`);
  if (!el) throw new Error(`no field ${label}`);
  return el as T;
}

function button(text: string, within: ParentNode = document): HTMLButtonElement {
  const b = [...within.querySelectorAll("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no button ${text}`);
  return b as HTMLButtonElement;
}

function checkbox(label: string): HTMLInputElement {
  const l = [...document.querySelectorAll("label")].find((x) => x.textContent?.trim() === label);
  const box = l?.querySelector('input[type="checkbox"]');
  if (!box) throw new Error(`no checkbox ${label}`);
  return box as HTMLInputElement;
}

function signInChoices(): string[] {
  const group = field<HTMLElement>("File transfer sign in");
  return [...group.querySelectorAll("button")].map((b) => b.textContent ?? "");
}

async function save(): Promise<void> {
  await act(async () => {
    button("Save Changes").click();
  });
  await act(async () => {
    await Promise.resolve();
  });
}

describe("the Files login section and saved credentials", () => {
  it("offers a saved credential first", async () => {
    await open(draft(), () => {});
    expect(signInChoices()).toEqual(["Saved credential", "Password", "Key file", "SSH agent"]);
  });

  it("keeps the SSH port box for a saved credential, and saves the port", async () => {
    const saved: HostDraft[] = [];
    await open(draft(), (d) => saved.push(d));
    act(() => button("Saved credential", field("File transfer sign in")).click());
    expect(field<HTMLSelectElement>("File transfer credential").value).toBe(ADMIN.id);
    type(field("File transfer SSH port"), "2022");
    await save();
    expect(saved[0].sshTunnel?.files).toMatchObject({ port: 2022, credentialId: ADMIN.id });
  });

  it("makes a new saved credential from the section and picks it", async () => {
    const saved: HostDraft[] = [];
    await open(draft({ auth: "password", credentialId: ADMIN.id }), (d) => saved.push(d));
    const options = [...field<HTMLSelectElement>("File transfer credential").options].map((o) => o.textContent);
    expect(options).toEqual(["None", "Office admin", "New saved credential…"]);
    choose(field<HTMLSelectElement>("File transfer credential"), "__new__");
    const dialog = document.querySelector('[role="dialog"][aria-label="New Saved Credential"]');
    expect(dialog).not.toBeNull();
    // A file transfer is an SSH login, so a key is offered too.
    expect(dialog!.textContent).toContain("SSH key");
    const inputs = [...dialog!.querySelectorAll("input")] as HTMLInputElement[];
    type(inputs[0], "Files login");
    type(dialog!.querySelector('input[type="password"]') as HTMLInputElement, "typed-secret");
    await act(async () => {
      button("Add Credential", dialog!).click();
    });
    expect(saveSavedCredential).toHaveBeenCalledTimes(1);
    const [sent, secret] = saveSavedCredential.mock.calls[0];
    expect(sent.name).toBe("Files login");
    expect(secret).toBe("typed-secret");
    expect(document.querySelector('[aria-label="New Saved Credential"]')).toBeNull();
    expect(field<HTMLSelectElement>("File transfer credential").value).toBe(sent.id);
    await save();
    expect(saved[0].sshTunnel?.files?.credentialId).toBe(sent.id);
  });

  it("opens the new credential dialog when there is none to pick yet", async () => {
    listed = [];
    await open(draft(), () => {});
    act(() => button("Saved credential", field("File transfer sign in")).click());
    expect(document.querySelector('[role="dialog"][aria-label="New Saved Credential"]')).not.toBeNull();
  });

  it("saves a typed password as a named saved credential when ticked", async () => {
    const saved: HostDraft[] = [];
    await open(draft(), (d) => saved.push(d));
    expect(document.querySelector('[aria-label="Saved credential name"]')).toBeNull();
    type(field("File transfer user"), "ops");
    type(field("File transfer password"), "typed-secret");
    expect(field("Saved credential name").value).toBe("ops@192.0.2.20");
    act(() => checkbox("Save as a saved credential").click());
    await save();
    expect(saveSavedCredential).toHaveBeenCalledTimes(1);
    const [sent, secret] = saveSavedCredential.mock.calls[0];
    expect(sent).toMatchObject({ name: "ops@192.0.2.20", kind: "password", username: "ops", keyPath: null });
    expect(secret).toBe("typed-secret");
    expect(saved[0].sshTunnel?.files?.credentialId).toBe(sent.id);
    // The password went to the saved credential, not to the host.
    expect(saved[0].sftpPassword).toBe("");
  });

  it("keeps the password on the host when the box is left unticked", async () => {
    const saved: HostDraft[] = [];
    await open(draft(), (d) => saved.push(d));
    type(field("File transfer user"), "ops");
    type(field("File transfer password"), "typed-secret");
    await save();
    expect(saveSavedCredential).not.toHaveBeenCalled();
    expect(saved[0].sftpPassword).toBe("typed-secret");
    expect(saved[0].sshTunnel?.files?.credentialId).toBeNull();
  });
});

describe("filesCredentialToMake", () => {
  const base = {
    protocol: "vnc" as const,
    address: "192.0.2.20",
    sftpUser: "ops",
    sftpPassword: "pw",
    sshTunnel: draft().sshTunnel,
  };

  it("makes a key credential from a key file login and its passphrase", () => {
    const d = {
      ...base,
      sshTunnel: draft({ auth: "key-file", keyPath: "/keys/id" }).sshTunnel,
    };
    const made = filesCredentialToMake(d, { on: true, name: "Lab key" });
    expect(made?.credential).toMatchObject({ name: "Lab key", kind: "ssh-key", username: "ops", keyPath: "/keys/id" });
    expect(made?.secret).toBe("pw");
  });

  it("makes nothing unticked, without a password, for the agent or another protocol", () => {
    expect(filesCredentialToMake(base, { on: false, name: null })).toBeNull();
    expect(filesCredentialToMake({ ...base, sftpPassword: "" }, { on: true, name: null })).toBeNull();
    expect(
      filesCredentialToMake({ ...base, sshTunnel: draft({ auth: "agent" }).sshTunnel }, { on: true, name: null }),
    ).toBeNull();
    expect(
      filesCredentialToMake({ ...base, sshTunnel: draft({ auth: "key-file" }).sshTunnel }, { on: true, name: null }),
    ).toBeNull();
    expect(filesCredentialToMake({ ...base, protocol: "ssh" }, { on: true, name: null })).toBeNull();
  });

  it("names it user@address unless a name was typed", () => {
    expect(filesCredentialToMake(base, { on: true, name: null })?.credential.name).toBe("ops@192.0.2.20");
    expect(filesCredentialToMake(base, { on: true, name: "  " })?.credential.name).toBe("ops@192.0.2.20");
    expect(filesCredentialToMake({ ...base, sftpUser: "" }, { on: true, name: null })?.credential.name).toBe(
      "192.0.2.20",
    );
  });

  it("points the Files login at the new credential and clears the host's own", () => {
    const d = { ...draft(), sftpUser: "ops", sftpPassword: "pw" };
    const out = withFilesCredential(d, "c9");
    expect(out.sshTunnel?.files).toMatchObject({ auth: "password", credentialId: "c9" });
    expect(out.sftpUser).toBe("");
    expect(out.sftpPassword).toBe("");
  });

  it("suggests user@address, or the address alone", () => {
    expect(defaultCredentialName(" ops ", "192.0.2.20")).toBe("ops@192.0.2.20");
    expect(defaultCredentialName("", "192.0.2.20")).toBe("192.0.2.20");
  });
});

describe("the Files panel login prompt", () => {
  function form(canRemember: boolean, onSubmit: (u: string, p: string, saveAs: string | null) => void): void {
    act(() => {
      root.render(
        createElement(FilesLoginForm, {
          host: "192.0.2.4",
          port: 22,
          username: "ops",
          reason: "none-saved",
          detail: "",
          canRemember,
          onSubmit,
          onCancel: () => {},
        }),
      );
    });
  }

  it("offers to save the login as a saved credential named user@host", () => {
    const calls: Array<[string, string, string | null]> = [];
    form(true, (u, p, s) => calls.push([u, p, s]));
    expect(document.body.textContent).not.toContain("Remember for this host");
    expect(field("Saved credential name").value).toBe("ops@192.0.2.4");
    type(field("SSH user name"), "admin");
    expect(field("Saved credential name").value).toBe("admin@192.0.2.4");
    type(field("SSH password"), "typed-secret");
    act(() => button("Sign in").click());
    expect(calls).toEqual([["admin", "typed-secret", "admin@192.0.2.4"]]);
  });

  it("keeps a typed name, and keeps nothing when unticked", () => {
    const calls: Array<[string, string, string | null]> = [];
    form(true, (u, p, s) => calls.push([u, p, s]));
    type(field("Saved credential name"), "Lab box");
    type(field("SSH password"), "one");
    act(() => button("Sign in").click());
    act(() => checkbox("Save as a saved credential named").click());
    type(field("SSH password"), "two");
    act(() => button("Sign in").click());
    expect(calls).toEqual([
      ["ops", "one", "Lab box"],
      ["ops", "two", null],
    ]);
  });

  it("offers no save where nothing can be saved", () => {
    const calls: Array<[string, string, string | null]> = [];
    form(false, (u, p, s) => calls.push([u, p, s]));
    expect(document.querySelector('[aria-label="Saved credential name"]')).toBeNull();
    type(field("SSH password"), "typed-secret");
    act(() => button("Sign in").click());
    expect(calls).toEqual([["ops", "typed-secret", null]]);
  });
});
