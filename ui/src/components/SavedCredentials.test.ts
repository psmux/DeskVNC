/**
 * The saved credentials list in Preferences, for a credential kept in a
 * password manager: it is never copied onto its hosts, and deleting it
 * changes nothing in the vault.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createElement, act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { blankHostProfile, type HostProfile } from "../lib/types";
import type { SavedCredential } from "../lib/savedCredentials";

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

const RECEPTION: HostProfile = {
  ...blankHostProfile("rdp"),
  id: "host-reception",
  friendlyName: "Reception",
  address: "192.0.2.20",
  credentialId: FRONT_DESK.id,
};

const refresh = vi.fn(async () => {});
vi.mock("../state/HostsContext", () => ({
  useHosts: () => ({ hosts: [RECEPTION], savedCredentials: [FRONT_DESK], refresh }),
}));

const deleteSavedCredential = vi.fn(async (_id: string, _keep: boolean) => [RECEPTION.id as string]);
vi.mock("../lib/savedCredentials", async (orig) => ({
  ...(await orig<typeof import("../lib/savedCredentials")>()),
  deleteSavedCredential: (id: string, keep: boolean) => deleteSavedCredential(id, keep),
}));

const { SavedCredentialsSection } = await import("./SavedCredentials");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  deleteSavedCredential.mockClear();
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function buttons(): string[] {
  return [...document.querySelectorAll("button")].map((b) => b.textContent?.trim() ?? "");
}

function button(text: string): HTMLButtonElement {
  const b = [...document.querySelectorAll("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no button ${text}`);
  return b as HTMLButtonElement;
}

describe("deleting a saved credential kept in Bitwarden", () => {
  it("offers no keep-a-copy delete for a Bitwarden credential and says Bitwarden is untouched", async () => {
    await act(async () => {
      root.render(createElement(SavedCredentialsSection));
    });
    expect(document.body.textContent).toContain("Signs in with the Bitwarden item Front desk.");
    act(() => button("Delete").click());

    const summary = document.querySelector('[data-testid="delete-credential-summary"]')?.textContent ?? "";
    expect(summary).toContain("1 host uses it: Reception.");
    expect(summary).toContain("Nothing is removed from Bitwarden.");
    expect(summary).not.toContain("Keep a copy");
    expect(buttons()).toContain("Delete, hosts will ask");
    expect(buttons()).not.toContain("Delete, keep a copy on each host");

    await act(async () => {
      button("Delete, hosts will ask").click();
    });
    expect(deleteSavedCredential).toHaveBeenCalledWith(FRONT_DESK.id, false);
  });
});
