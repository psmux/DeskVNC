/**
 * A saved credential kept in a password manager, in the host editor: how the
 * picker names it, what the editor hides for it, and making one from the
 * editor with "New saved credential…", where the item picked can also fill
 * an empty Address.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createElement, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { HostDialog, draftFromHost, type HostDraft } from "./HostDialog";
import { blankHostProfile, type HostProfile, type ProtocolKind } from "../lib/types";
import type { SavedCredential } from "../lib/savedCredentials";
import type { ProviderInfo, VaultItem, VaultNear } from "../lib/secretProviders";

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
const LAB_KEY: SavedCredential = {
  id: "cred-key",
  name: "Lab key",
  kind: "ssh-key",
  username: "ops",
  domain: null,
  keyPath: "/home/you/.ssh/id_ed25519",
  hasSecret: false,
  createdAt: 1,
  updatedAt: 1,
};
const FRONT_DESK: SavedCredential = {
  id: "cred-front-desk",
  name: "Front desk",
  kind: "password",
  username: null,
  domain: null,
  keyPath: null,
  hasSecret: false,
  vault: { provider: "bitwarden", itemId: "item-front", itemName: "Front desk" },
  createdAt: 1,
  updatedAt: 1,
};
const BITWARDEN: ProviderInfo = {
  id: "bitwarden",
  name: "Bitwarden",
  state: "ready",
  account: null,
  detail: null,
};

/** An item whose one link names `scheme://address:port`. */
function vaultItem(id: string, name: string, scheme: string | null, address: string, port: number | null): VaultItem {
  return { id, name, username: "reception", targets: [{ scheme, address, port }], matchesHost: false };
}

const SRV = vaultItem("item-srv", "Server room", "rdp", "srv01.corp.example", 3390);
const PORTAL = vaultItem("item-portal", "Web portal", "https", "portal.corp.example", 443);

let providerList: ProviderInfo[] = [BITWARDEN];
let found: VaultItem[] = [SRV];

vi.mock("../lib/tauri", async (orig) => ({
  ...(await orig<typeof import("../lib/tauri")>()),
  savedUserNames: vi.fn(async () => null),
  hasSavedPassword: vi.fn(async () => false),
}));

const saveSavedCredential = vi.fn(async (c: SavedCredential, secret: string) => ({
  saved: { ...c, hasSecret: Boolean(secret), createdAt: 5, updatedAt: 5 },
  outcome: "saved" as const,
}));

vi.mock("../lib/savedCredentials", async (orig) => ({
  ...(await orig<typeof import("../lib/savedCredentials")>()),
  listSavedCredentials: vi.fn(async () => [ADMIN, LAB_KEY, FRONT_DESK]),
  saveSavedCredential: (c: SavedCredential, s: string) => saveSavedCredential(c, s),
}));

const searchSecretProvider = vi.fn(async (_provider: string, _query: string, _near?: VaultNear | null) => found);

vi.mock("../lib/secretProviders", async (orig) => ({
  ...(await orig<typeof import("../lib/secretProviders")>()),
  searchSecretProvider: (p: string, q: string, n?: VaultNear | null) => searchSecretProvider(p, q, n),
}));

// The providers this test says there are, without a shell to ask.
vi.mock("../lib/providerStore", async (orig) => ({
  ...(await orig<typeof import("../lib/providerStore")>()),
  cachedProviders: () => providerList,
  subscribeProviders: (listener: (p: ProviderInfo[]) => void) => {
    listener(providerList);
    return () => {};
  },
  providersChanged: () => {},
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  providerList = [BITWARDEN];
  found = [SRV];
  saveSavedCredential.mockClear();
  searchSecretProvider.mockClear();
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function profile(protocol: ProtocolKind, extra: Partial<HostProfile> = {}): HostProfile {
  return {
    ...blankHostProfile(protocol),
    id: `host-${protocol}`,
    friendlyName: "Box",
    address: "192.0.2.20",
    ...extra,
  };
}

/** A new host with nothing typed into it yet. */
const blankDraft = (protocol: ProtocolKind): HostDraft => draftFromHost(null, { protocol });

async function open(d: HostDraft, onSave: (d: HostDraft) => void = () => {}): Promise<void> {
  await act(async () => {
    root.render(createElement(HostDialog, { draft: d, groups: [], tags: [], onSave, onClose: () => {} }));
  });
  await act(async () => {
    await Promise.resolve();
  });
}

function picker(): HTMLSelectElement {
  const s = document.querySelector('select[aria-label="Credential"]');
  if (!s) throw new Error("no credential picker");
  return s as HTMLSelectElement;
}

function options(): string[] {
  return [...picker().options].map((o) => o.textContent ?? "");
}

function choose(select: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")!.set!;
  act(() => {
    setter.call(select, value);
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

function type(input: HTMLInputElement, text: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  act(() => {
    setter.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function button(text: string, within: ParentNode = document): HTMLButtonElement {
  const b = [...within.querySelectorAll("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no button ${text}`);
  return b as HTMLButtonElement;
}

/** The field names on screen, exactly. */
function fields(within: ParentNode = document): string[] {
  return [...within.querySelectorAll("label > span:first-child")].map((s) => s.textContent ?? "");
}

/** The input of the field called `label`. */
function field(label: string, within: ParentNode = document): HTMLInputElement {
  const l = [...within.querySelectorAll("label")].find(
    (x) => x.querySelector("span")?.textContent === label,
  );
  const input = l?.querySelector("input");
  if (!input) throw new Error(`no ${label} field`);
  return input;
}

function credentialDialog(): HTMLElement | null {
  return document.querySelector('[role="dialog"][aria-label="New Saved Credential"]');
}

function dialog(): HTMLElement {
  const d = credentialDialog();
  if (!d) throw new Error("the credential dialog is not open");
  return d;
}

function storedIn(): HTMLElement | null {
  return document.querySelector('[role="radiogroup"][aria-label="Credential storage"]');
}

function radio(name: string): HTMLButtonElement {
  const b = [...dialog().querySelectorAll<HTMLButtonElement>('[role="radio"]')].find(
    (x) => x.textContent?.trim() === name,
  );
  if (!b) throw new Error(`no ${name} choice`);
  return b;
}

function newCredential(): void {
  choose(picker(), "__new__");
  expect(credentialDialog()).not.toBeNull();
}

function storeInBitwarden(): void {
  act(() => radio("Bitwarden").click());
}

/** Type into the item search and pick the result named `name`. */
async function pick(query: string, name: string): Promise<void> {
  const search = dialog().querySelector<HTMLInputElement>('input[type="search"]');
  if (!search) throw new Error("no item search");
  type(search, query);
  const row = await vi.waitFor(() => {
    const b = [...dialog().querySelectorAll<HTMLButtonElement>('[aria-label="Matching logins"] button')].find((x) =>
      x.textContent?.includes(name),
    );
    if (!b) throw new Error(`no result ${name}`);
    return b;
  });
  act(() => row.click());
}

async function addCredential(): Promise<void> {
  await act(async () => {
    button("Add Credential", dialog()).click();
  });
}

describe("a saved credential kept in Bitwarden, in the host editor", () => {
  it("labels a credential kept in Bitwarden", async () => {
    await open(draftFromHost(profile("rdp")));
    expect(options()).toEqual([
      "Enter for this host only",
      "Front desk (Bitwarden)",
      "Office admin",
      "New saved credential…",
    ]);
  });

  it("hides the host's own login for a Bitwarden credential and names the item", async () => {
    await open(draftFromHost(profile("rdp", { credentialId: FRONT_DESK.id })));
    expect(picker().value).toBe(FRONT_DESK.id);
    expect(fields()).not.toContain("User name");
    expect(fields()).not.toContain("Password");
    expect(document.body.textContent).toContain("Signs in with the Bitwarden item Front desk.");
  });

  it("has no Password from field and never disables the credential picker", async () => {
    await open(draftFromHost(profile("rdp", { credentialId: FRONT_DESK.id })));
    expect(document.body.textContent).not.toContain("Password from");
    expect(document.querySelector('[data-testid="password-source"]')).toBeNull();
    expect(picker().disabled).toBe(false);
    choose(picker(), ADMIN.id);
    expect(picker().disabled).toBe(false);
    choose(picker(), "");
    expect(picker().disabled).toBe(false);
  });

  it("lists the logins for the host's address before anything is typed", async () => {
    found = [];
    await open(draftFromHost(profile("rdp")));
    newCredential();
    storeInBitwarden();
    await vi.waitFor(() =>
      expect(searchSecretProvider).toHaveBeenCalledWith("bitwarden", "", { address: "192.0.2.20", port: 3389 }),
    );
    await vi.waitFor(() =>
      expect(dialog().textContent).toContain("No Bitwarden login names 192.0.2.20. Type part of its name."),
    );
  });

  it("sends a port outside 1-65535 as unknown, so the search still runs", async () => {
    found = [];
    await open(draftFromHost(profile("rdp", { port: 70000 })));
    newCredential();
    storeInBitwarden();
    await vi.waitFor(() =>
      expect(searchSecretProvider).toHaveBeenCalledWith("bitwarden", "", { address: "192.0.2.20", port: null }),
    );
  });

  it("makes a Bitwarden credential from the editor and saves no secret", async () => {
    const saved: HostDraft[] = [];
    await open(draftFromHost(profile("rdp")), (d) => saved.push(d));
    newCredential();
    storeInBitwarden();
    await pick("server", "Server room");
    expect(dialog().querySelector('[data-testid="vault-item-linked"]')?.textContent).toBe("Server room");
    await addCredential();

    expect(saveSavedCredential).toHaveBeenCalledTimes(1);
    const [sent, secret] = saveSavedCredential.mock.calls[0];
    expect(sent.vault?.provider).toBe("bitwarden");
    expect(sent.vault?.itemId).toBe("item-srv");
    expect(sent.kind).toBe("password");
    expect(sent.username).toBeNull();
    expect(sent.domain).toBeNull();
    expect(secret).toBe("");
    expect(credentialDialog()).toBeNull();
    expect(picker().value).toBe(sent.id);
    expect(options()).toContain("Server room (Bitwarden)");

    await act(async () => {
      button("Save Changes").click();
    });
    expect(saved[0].credentialId).toBe(sent.id);
  });

  it("names the credential after the picked item when Name is blank", async () => {
    await open(draftFromHost(profile("rdp")));
    newCredential();
    storeInBitwarden();
    await pick("server", "Server room");
    expect(field("Name", dialog()).value).toBe("Server room");

    // Picking another replaces a name that was filled in this way.
    found = [PORTAL];
    act(() => button("Change", dialog()).click());
    await pick("portal", "Web portal");
    expect(field("Name", dialog()).value).toBe("Web portal");

    // A name the user typed stays.
    type(field("Name", dialog()), "Reception PC");
    act(() => button("Change", dialog()).click());
    found = [SRV];
    await pick("server", "Server room");
    expect(field("Name", dialog()).value).toBe("Reception PC");
  });

  it("fills an empty Address and port from the picked item", async () => {
    const saved: HostDraft[] = [];
    await open(blankDraft("rdp"), (d) => saved.push(d));
    newCredential();
    storeInBitwarden();
    // With no address there is no host to list logins for.
    expect(searchSecretProvider).not.toHaveBeenCalled();
    await pick("srv", "Server room");
    expect(searchSecretProvider).toHaveBeenLastCalledWith("bitwarden", "srv", null);
    await addCredential();

    expect(field("Address").value).toBe("srv01.corp.example");
    expect(field("Port").value).toBe("3390");
    await act(async () => {
      button("Add Host").click();
    });
    expect(saved[0].address).toBe("srv01.corp.example");
    expect(saved[0].port).toBe(3390);
    expect(saved[0].protocol).toBe("rdp");
  });

  it("takes only the address from an https link", async () => {
    found = [PORTAL];
    await open(blankDraft("rdp"));
    newCredential();
    storeInBitwarden();
    await pick("portal", "Web portal");
    await addCredential();
    expect(field("Address").value).toBe("portal.corp.example");
    expect(field("Port").value).toBe("3389");
  });

  it("leaves a typed Address alone", async () => {
    await open(draftFromHost(profile("rdp")));
    newCredential();
    storeInBitwarden();
    await pick("srv", "Server room");
    await addCredential();
    expect(field("Address").value).toBe("192.0.2.20");
    expect(field("Port").value).toBe("3389");
  });

  it("changes nothing in the host when the credential dialog is cancelled", async () => {
    await open(blankDraft("rdp"));
    newCredential();
    storeInBitwarden();
    await pick("srv", "Server room");
    act(() => button("Cancel", dialog()).click());
    expect(credentialDialog()).toBeNull();
    expect(saveSavedCredential).not.toHaveBeenCalled();
    expect(field("Address").value).toBe("");
    expect(field("Port").value).toBe("3389");
    expect(picker().value).toBe("");
  });

  it("asks for an item before saving a credential stored in Bitwarden", async () => {
    await open(draftFromHost(profile("rdp")));
    newCredential();
    storeInBitwarden();
    type(field("Name", dialog()), "Reception");
    await addCredential();
    expect(saveSavedCredential).not.toHaveBeenCalled();
    expect(dialog().querySelector('[role="alert"]')?.textContent).toBe("Choose the Bitwarden item to sign in with.");
  });

  it("offers only DeskVNC for an SSH key, and switching to a key drops a picked item", async () => {
    await open(draftFromHost(profile("ssh")));
    newCredential();
    storeInBitwarden();
    await pick("srv", "Server room");
    expect(dialog().querySelector('[data-testid="vault-item-linked"]')).not.toBeNull();

    act(() => radio("SSH key").click());
    expect(storedIn()).toBeNull();
    expect(dialog().querySelector('[data-testid="vault-item-picker"]')).toBeNull();
    expect(fields(dialog())).toContain("Key passphrase");

    act(() => radio("User name and password").click());
    expect(storedIn()).not.toBeNull();
    expect(radio("DeskVNC").getAttribute("aria-checked")).toBe("true");
    expect(dialog().querySelector('[data-testid="vault-item-picker"]')).toBeNull();
    expect(fields(dialog())).toContain("User name");
  });

  it("shows no Stored in choice when there is no password manager", async () => {
    providerList = [];
    await open(draftFromHost(profile("rdp")));
    newCredential();
    expect(storedIn()).toBeNull();
    expect(fields(dialog())).toContain("User name");
    expect(fields(dialog())).toContain("Password");
  });

  it("shows the user name and password boxes again when Stored in goes back to DeskVNC", async () => {
    await open(draftFromHost(profile("rdp")));
    newCredential();
    expect(radio("DeskVNC").getAttribute("aria-checked")).toBe("true");
    storeInBitwarden();
    expect(fields(dialog())).not.toContain("User name");
    expect(fields(dialog())).not.toContain("Password");
    expect(dialog().textContent).toContain(
      "The user name and password are read from Bitwarden each time you connect. DeskVNC keeps neither.",
    );

    act(() => radio("DeskVNC").click());
    expect(fields(dialog())).toContain("User name");
    expect(fields(dialog())).toContain("Password");
    expect(dialog().querySelector('[data-testid="vault-item-picker"]')).toBeNull();
  });
});
