import { describe, expect, it } from "vitest";
import { blankGateway, blankRdpSettings, parseRdpSettings, serializeRdpSettings } from "./rdp";
import { diagnose, isAuthFailure, opensSecuritySettings } from "./diagnose";

describe("parseRdpSettings", () => {
  it("reads nothing as nothing", () => {
    expect(parseRdpSettings(null)).toBeNull();
    expect(parseRdpSettings("")).toBeNull();
    expect(parseRdpSettings("null")).toBeNull();
    expect(parseRdpSettings("not json")).toBeNull();
    expect(parseRdpSettings("[]")).toBeNull();
  });

  it("reads an empty object as the defaults", () => {
    expect(parseRdpSettings("{}")).toEqual(blankRdpSettings());
  });

  it("refuses to relax network level authentication on a value it does not know", () => {
    // Security relevant: an unrecognised NLA value must never read as the
    // fallback policy.
    expect(parseRdpSettings('{"nla":"nonsense"}')?.nla).toBe("required");
    expect(parseRdpSettings('{"nla":"allow-fallback"}')?.nla).toBe("allow-fallback");
  });

  it("reads legacy TLS off unless it is literally true", () => {
    expect(parseRdpSettings("{}")?.legacyTls).toBe(false);
    // "yes" is a string, JavaScript calls it truthy, and a blob written by
    // another tool must not turn a relaxation on by being sloppy.
    expect(parseRdpSettings('{"legacyTls":"yes"}')?.legacyTls).toBe(false);
    expect(parseRdpSettings('{"legacyTls":1}')?.legacyTls).toBe(false);
    expect(parseRdpSettings('{"legacyTls":true}')?.legacyTls).toBe(true);
  });

  it("never lets the uncompressed fallback be turned off", () => {
    expect(parseRdpSettings('{"codecs":{"uncompressed":false}}')?.codecs.uncompressed).toBe(true);
  });
});

describe("serializeRdpSettings", () => {
  it("writes null for an untouched object, so the column stays empty", () => {
    expect(serializeRdpSettings(null)).toBeNull();
    expect(serializeRdpSettings(blankRdpSettings())).toBeNull();
  });

  it("round trips a change", () => {
    const s = { ...blankRdpSettings(), domain: "CORP" };
    const text = serializeRdpSettings(s);
    expect(text).not.toBeNull();
    expect(parseRdpSettings(text)).toEqual(s);
  });

  it("re-emits a field this build has never heard of", () => {
    // The editor parses into a typed object and writes a fresh one, so
    // without this a UI predating a field drops it on every save. The field
    // that makes that bite is a security relaxation.
    const parsed = parseRdpSettings('{"v":1,"domain":"CORP","somethingNewer":{"a":1}}');
    const text = serializeRdpSettings(parsed);
    expect(text).toContain("somethingNewer");
    expect(JSON.parse(text as string).somethingNewer).toEqual({ a: 1 });
  });
});

describe("the disconnect copy", () => {
  it("names both Group Policy settings and says Kerberos comes later", () => {
    const text = diagnose("ntlm-refused-by-policy");
    expect(text).toContain("Restrict NTLM");
    expect(text).toContain("LAN Manager authentication level");
    expect(text).toContain("later release");
  });

  it("names the setting and where to find it for a legacy TLS failure", () => {
    const text = diagnose("legacy-tls-required");
    expect(text).toContain("Advanced");
    expect(text).toContain("Allow legacy TLS");
  });

  it("says there is no local fix when the build cannot do it", () => {
    const text = diagnose("legacy-tls-unavailable");
    expect(text).toContain("built without");
    expect(text).toContain("Nothing you change here will help");
    expect(text).not.toContain("Advanced");
  });

  it("points an NLA refusal at the per-host switch", () => {
    expect(diagnose("nla-refused")).toContain("without network level authentication");
    // The driver currently sends its English sentence rather than the token,
    // so the same branch has to catch that too.
    expect(diagnose("the server would not accept network level authentication")).toContain(
      "without network level authentication",
    );
  });

  // Issue #124: the exact reason the RDP driver sends when Windows refuses a
  // blank password by policy (`BLANK_PASSWORD_REFUSED` in rdp-core's nla.rs).
  it("explains the Windows policy when a blank password is refused", () => {
    const reason =
      "authentication failed: the remote computer does not accept a blank password over " +
      'remote desktop. Its policy "Accounts: Limit local account use of blank passwords ' +
      'to console logon only" is enabled';
    const text = diagnose(reason);
    expect(text).toContain("Limit local account use of blank passwords to console logon only");
    expect(text).toContain("Disabled");
    expect(text).not.toContain("Incorrect password");
    // Reconnecting asks again, where a real password can be typed instead.
    expect(isAuthFailure(reason)).toBe(true);
  });

  it("does not report a policy refusal as a wrong password", () => {
    expect(diagnose("ntlm-refused-by-policy")).not.toContain("Incorrect password");
  });

  // The message the core actually sends, fingerprint and all. It used to
  // arrive verbatim, so the user read a base64 blob and a colon.
  it("turns an untrusted ssh host key into something to do about it", () => {
    const text = diagnose(
      "unknown ssh host key for 192.168.50.133:2222: ssh-ed25519 SHA256:uc22JZO9QG",
    );
    expect(text).toContain("Reconnect");
    expect(text).not.toContain("SHA256");
  });

  it("says what a changed ssh host key means and what to do", () => {
    const text = diagnose(
      "the ssh host key for box.local:22 changed (expected SHA256:a, got SHA256:b)",
    );
    expect(text).toContain("different SSH identity");
    expect(text).toContain("forget the saved key");
    // Never the reassuring reading: a changed key is not a wrong password.
    expect(text).not.toContain("Incorrect password");
  });

  it("is still protocol neutral about a refused port", () => {
    expect(diagnose("connection refused")).toBe(
      "Connection refused, nothing is listening on that port.",
    );
  });

  it("keeps its old branches", () => {
    expect(diagnose("cancelled")).toMatch(/cancelled/);
    expect(diagnose("authentication failed")).toBe("Incorrect password, the server did not accept it.");
    expect(diagnose("tls handshake")).toBe("The secure connection could not be verified.");
    expect(diagnose(undefined)).toBe("The connection ended.");
  });
});

describe("isAuthFailure", () => {
  // Re-prompting after a refusal nothing the user types can fix walks them
  // through typing a password three times into a lockout counter.
  it("is false for every failure a password cannot fix", () => {
    expect(isAuthFailure("ntlm-refused-by-policy")).toBe(false);
    expect(isAuthFailure("legacy-tls-required")).toBe(false);
    expect(isAuthFailure("legacy-tls-unavailable")).toBe(false);
    expect(isAuthFailure("nla-refused")).toBe(false);
  });

  it("is still true for the failures it was always true for", () => {
    expect(isAuthFailure("cancelled")).toBe(true);
    expect(isAuthFailure("authentication failed")).toBe(true);
    expect(isAuthFailure("bad password")).toBe(true);
  });
});

describe("opensSecuritySettings", () => {
  it("offers the editor only where the editor holds the fix", () => {
    expect(opensSecuritySettings("legacy-tls-required")).toBe(true);
    expect(opensSecuritySettings("nla-refused")).toBe(true);
    // The build is the fix here, not a setting, and the copy says so.
    expect(opensSecuritySettings("legacy-tls-unavailable")).toBe(false);
    expect(opensSecuritySettings("authentication failed")).toBe(false);
  });
});

describe("the RD Gateway block", () => {
  it("round trips, and reads a bad transport as automatic", () => {
    const gateway = {
      host: "gw.example",
      port: 8443,
      separateCredentials: true,
      username: "CORP\ops",
      transport: "http",
      accessToken: null,
    };
    const parsed = parseRdpSettings(JSON.stringify({ gateway }));
    expect(parsed?.gateway).toEqual(gateway);
    const again = parseRdpSettings(serializeRdpSettings(parsed));
    expect(again?.gateway).toEqual(gateway);

    const odd = parseRdpSettings(JSON.stringify({ gateway: { host: "gw", transport: "rpc" } }));
    expect(odd?.gateway).toEqual({ ...blankGateway("gw") });
  });

  it("reads anything without a host as no gateway, and never invents a password", () => {
    expect(parseRdpSettings(JSON.stringify({ gateway: "gw" }))?.gateway).toBeNull();
    expect(parseRdpSettings(JSON.stringify({ gateway: {} }))?.gateway).toBeNull();
    const withPassword = parseRdpSettings(
      JSON.stringify({ gateway: { host: "gw", password: "secret" } }),
    );
    expect(JSON.stringify(withPassword)).not.toContain("secret");
  });
});
