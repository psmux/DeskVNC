import { describe, expect, it } from "vitest";
import { diagnose, isAuthFailure, retriesWithoutPrompt } from "./diagnose";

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
