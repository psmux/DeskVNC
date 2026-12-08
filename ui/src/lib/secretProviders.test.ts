import { describe, expect, it } from "vitest";
import {
  addressFromItem,
  canUnlock,
  describeProvider,
  inMainWindow,
  isCancelled,
  isProviderLockedError,
  itemLabel,
  providerIdFromError,
  unlockWindowProvider,
  vaultRefFromItem,
  windowKind,
  type ProviderInfo,
  type VaultItem,
  type VaultTarget,
} from "./secretProviders";

function provider(patch: Partial<ProviderInfo>): ProviderInfo {
  return { id: "bitwarden", name: "Bitwarden", state: "ready", account: null, detail: null, ...patch };
}

function item(targets: VaultTarget[], patch: Partial<VaultItem> = {}): VaultItem {
  return { id: "abc", name: "Front desk", username: "reception", targets, matchesHost: false, ...patch };
}

const target = (scheme: string | null, address: string, port: number | null = null): VaultTarget => ({
  scheme,
  address,
  port,
});

describe("a picked vault item", () => {
  it("builds a vault reference from a picked item", () => {
    expect(vaultRefFromItem("bitwarden", item([]))).toEqual({
      provider: "bitwarden",
      itemId: "abc",
      itemName: "Front desk",
    });
    expect(vaultRefFromItem("bitwarden", item([], { name: "" })).itemName).toBeNull();
  });

  it("takes the address from the target of the host's protocol first", () => {
    const it = item([
      target("https", "portal.example", 443),
      target(null, "plain.example"),
      target("rdp", "srv01.corp.example", 3390),
      target("ssh", "jump.example", 2222),
    ]);
    expect(addressFromItem(it, "rdp")).toEqual({ address: "srv01.corp.example", port: 3390 });
    expect(addressFromItem(it, "ssh")).toEqual({ address: "jump.example", port: 2222 });
    // No VNC link: the one with no scheme comes before an https one.
    expect(addressFromItem(it, "vnc")).toEqual({ address: "plain.example", port: null });
    expect(addressFromItem(item([target("rdps", "gw.example", 3391)]), "rdp")).toEqual({
      address: "gw.example",
      port: 3391,
    });
  });

  it("takes a port only from a target of that protocol or with no scheme", () => {
    expect(addressFromItem(item([target("https", "portal.example", 8443)]), "rdp")).toEqual({
      address: "portal.example",
      port: null,
    });
    expect(addressFromItem(item([target("ssh", "box.example", 2222)]), "rdp")).toEqual({
      address: "box.example",
      port: null,
    });
    expect(addressFromItem(item([target(null, "box.example", 3390)]), "rdp")).toEqual({
      address: "box.example",
      port: 3390,
    });
    // A bare IPv6 address keeps its port when it gets one.
    expect(addressFromItem(item([target("rdp", "fe80::1", 3390)]), "rdp")).toEqual({
      address: "fe80::1",
      port: 3390,
    });
  });

  it("reads a VNC display number in a target as the editor does", () => {
    expect(addressFromItem(item([target("vnc", "lab.example", 1)]), "vnc")).toEqual({
      address: "lab.example",
      port: 5901,
    });
    expect(addressFromItem(item([target("vnc", "lab.example", 5902)]), "vnc")).toEqual({
      address: "lab.example",
      port: 5902,
    });
  });

  it("gives nothing for an item with no usable target", () => {
    expect(addressFromItem(item([]), "rdp")).toBeNull();
    expect(addressFromItem(item([target(null, "has space")]), "rdp")).toBeNull();
  });
});

describe("what a provider's state means to the person", () => {
  it("offers Unlock only for a locked provider", () => {
    expect(canUnlock(provider({ state: "locked" }))).toBe(true);
    for (const state of ["ready", "signedOut", "notInstalled", "error"] as const) {
      expect(canUnlock(provider({ state }))).toBe(false);
    }
  });

  it("names the account when there is one", () => {
    expect(describeProvider(provider({ state: "ready", account: "me@example.com" }))).toContain(
      "as me@example.com",
    );
    expect(describeProvider(provider({ state: "locked" }))).toContain("Unlock it");
  });

  it("prefers the shell's own sentence where it has one", () => {
    expect(describeProvider(provider({ state: "signedOut", detail: "Run `bw login` once." }))).toBe(
      "Run `bw login` once.",
    );
    expect(describeProvider(provider({ state: "error", detail: "boom" }))).toBe("It could not be read: boom");
  });
});

describe("small things", () => {
  it("labels an item with who it signs in as", () => {
    expect(itemLabel({ name: "Front desk", username: "reception" })).toBe("Front desk (reception)");
    expect(itemLabel({ name: "Front desk", username: null })).toBe("Front desk");
  });

  it("recognises the shell's locked provider message", () => {
    // The text of `vnc_store::Error::ProviderLocked`.
    expect(isProviderLockedError("Bitwarden is locked; unlock it to use the passwords it holds")).toBe(true);
    expect(isProviderLockedError("Bitwarden: that master password was not accepted")).toBe(false);
  });
});

describe("the shell's symbols", () => {
  it("recognises a locked provider by its symbol", () => {
    expect(isProviderLockedError("provider-locked: Bitwarden is locked")).toBe(true);
    expect(isProviderLockedError(new Error("provider-locked"))).toBe(true);
    expect(isProviderLockedError("provider-binding-refused")).toBe(false);
  });

  it("reads the provider id the shell puts after a connect symbol", () => {
    expect(providerIdFromError("provider-locked:bitwarden Bitwarden is locked")).toBe("bitwarden");
    expect(providerIdFromError(new Error("provider-binding-refused:bitwarden not allowed"))).toBe("bitwarden");
    expect(providerIdFromError("provider-removed:unknown gone")).toBeNull();
    expect(providerIdFromError("provider-locked: Bitwarden is locked")).toBeNull();
    expect(providerIdFromError("connection refused")).toBeNull();
  });

  it("treats a cancelled native confirmation as a quiet no", () => {
    expect(isCancelled("provider-add-cancelled")).toBe(true);
    expect(isCancelled(new Error("provider-remove-cancelled"))).toBe(true);
    expect(isCancelled("provider-locked")).toBe(false);
    expect(isCancelled("the program is not an absolute path")).toBe(false);
  });

  it("states the auto lock time of an unlocked provider", () => {
    expect(describeProvider(provider({ state: "ready", idleLockMinutes: 15 }))).toContain(
      "It locks itself after 15 minutes unused.",
    );
    expect(describeProvider(provider({ state: "ready", idleLockMinutes: 1 }))).toContain("after a minute unused");
  });

  it("does not promise an unlocked provider signs in everywhere without asking", () => {
    const said = describeProvider(provider({ state: "ready" }));
    expect(said).toContain("on the computers its item's links name");
    expect(said).toContain("asks first anywhere else");
    expect(said).not.toContain("Saved credentials kept in it sign in without asking.");
  });
});

describe("which window this is", () => {
  it("is the unlock window only with its query parameter", () => {
    expect(windowKind("?providerUnlock=bitwarden")).toBe("unlock");
    expect(windowKind("?sessionId=abc")).toBe("session");
    expect(windowKind("")).toBe("main");
    expect(windowKind("?other=1")).toBe("main");
  });

  it("accepts only a plain provider id", () => {
    expect(unlockWindowProvider("?providerUnlock=bitwarden")).toBe("bitwarden");
    expect(unlockWindowProvider("?providerUnlock=Bit%20warden")).toBeNull();
    expect(unlockWindowProvider("?providerUnlock=../x")).toBeNull();
    expect(unlockWindowProvider("?providerUnlock=")).toBeNull();
    expect(unlockWindowProvider("")).toBeNull();
    // A bad id is still not the main window.
    expect(windowKind("?providerUnlock=../x")).toBe("unlock");
  });

  it("searches a vault from the main window only", () => {
    expect(inMainWindow("")).toBe(true);
    expect(inMainWindow("?sessionId=abc")).toBe(false);
    expect(inMainWindow("?providerUnlock=bitwarden")).toBe(false);
  });
});
