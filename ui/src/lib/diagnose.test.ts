import { describe, expect, it } from "vitest";
import { diagnose, isAuthFailure, needsProviderUnlock, providerSymbol, retriesWithoutPrompt } from "./diagnose";

describe("a host linked to a password manager item that could not be fetched", () => {
  // `commands::providers::LINK_ERROR` followed by the text of the
  // `vnc_store::Error` it wraps. Every one of these says "password".
  const LOCKED = "password-manager-link: Bitwarden is locked; unlock it to use the passwords it holds";
  const GONE =
    "password-manager-link: Bitwarden: the linked item is no longer in the vault; choose it again in the saved credential";
  const UNKNOWN = 'password-manager-link: this version of the app knows no password manager called "keepass"';

  it("is never read as a rejected password", () => {
    for (const reason of [LOCKED, GONE, UNKNOWN]) {
      expect(diagnose(reason), reason).not.toContain("Incorrect password");
      // Reconnect must not ask to be prompted: a connect that prompts skips
      // the vault, so the link would never be used again.
      expect(isAuthFailure(reason), reason).toBe(false);
      // The plain Reconnect is what uses the link again once it is unlocked.
      expect(retriesWithoutPrompt(reason), reason).toBe(true);
    }
  });

  it("says to unlock a locked vault and reconnect", () => {
    expect(diagnose(LOCKED)).toBe(
      "Bitwarden is locked; unlock it to use the passwords it holds, then reconnect.",
    );
  });

  it("passes on the provider's own sentence for anything else", () => {
    const said = diagnose(GONE);
    expect(said).toContain("could not be read");
    expect(said).toContain("the linked item is no longer in the vault");
    expect(diagnose("password-manager-link")).toBe(
      "This computer signs in with a login kept in a password manager, and it could not be read.",
    );
  });

  it("is found inside a longer reason, in any case", () => {
    expect(retriesWithoutPrompt(`SSH: Password-Manager-Link: ${GONE.slice(23)}`)).toBe(true);
  });
});

describe("the password manager symbols", () => {
  it("says the vault is locked and offers Unlock and retry", () => {
    const reason = "provider-locked: Bitwarden is locked; unlock it to use the passwords it holds";
    expect(providerSymbol(reason)).toBe("provider-locked");
    expect(needsProviderUnlock(reason)).toBe(true);
    expect(diagnose(reason)).toBe(
      "This computer signs in with a login kept in a password manager, and the password manager is locked. Unlock it, then retry.",
    );
  });

  it("explains a login that is not meant for this address, and is not a refused port", () => {
    const said = diagnose("provider-binding-refused");
    expect(said).not.toContain("nothing is listening");
    expect(said).toContain("was not used");
    expect(said).toContain("connect again and choose Use it when asked");
    expect(said).not.toContain("by hand");
    expect(needsProviderUnlock("provider-binding-refused")).toBe(false);
  });

  it("says where to add a removed or missing provider again", () => {
    expect(diagnose("provider-removed")).toContain("removed from DeskVNC");
    expect(diagnose("provider-not-enabled")).toContain("Preferences, Security, Password managers");
  });

  it("never reads one as a rejected password, and always offers to retry without a prompt", () => {
    for (const reason of [
      "provider-locked",
      "provider-binding-refused",
      "provider-removed: the password it held is gone",
      "provider-not-enabled",
    ]) {
      expect(diagnose(reason), reason).not.toContain("Incorrect password");
      expect(isAuthFailure(reason), reason).toBe(false);
      expect(retriesWithoutPrompt(reason), reason).toBe(true);
    }
  });

  it("knows nothing of reasons without a symbol", () => {
    expect(providerSymbol("connection refused")).toBeNull();
    expect(needsProviderUnlock("ssh authentication failed")).toBe(false);
  });
});

describe("what the password manager arm must not have changed", () => {
  it("still reads a rejected password as one", () => {
    expect(diagnose("ssh authentication failed for user ops")).toBe(
      "Incorrect password, the server did not accept it.",
    );
    expect(isAuthFailure("ssh authentication failed for user ops")).toBe(true);
  });

  it("still reads a refused connection as one", () => {
    expect(diagnose("connection refused")).toBe("Connection refused, nothing is listening on that port.");
  });

  it("keeps the reconnect that does not ask to a vault failure", () => {
    for (const reason of [
      "ssh authentication failed for user ops",
      "the ssh host key for h:22 changed (expected a, got b)",
      "the ssh host key was rejected",
      "ntlm-refused-by-policy",
      "connection refused",
    ]) {
      expect(retriesWithoutPrompt(reason), reason).toBe(false);
    }
  });
});
