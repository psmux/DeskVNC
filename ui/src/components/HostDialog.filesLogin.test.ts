import { describe, expect, it } from "vitest";
import { carrySshLoginToFiles, draftFromHost } from "./HostDialog";
import { blankSshSettings } from "../lib/ssh";
import type { SavedCredential } from "../lib/savedCredentials";

// Issue #135: "the SSH tab resets when you select the VNC connection type".
// An SSH login entered before switching to VNC or RDP now becomes that host's
// Files login instead of vanishing.
function sshDraft() {
  return {
    ...draftFromHost(null, { protocol: "ssh", address: "192.0.2.9", port: 2022 }),
    sshUser: "ops",
    password: "typed",
    ssh: { ...blankSshSettings(), auth: "password" as const },
  };
}

const key: SavedCredential = {
  id: "k1",
  name: "Lab key",
  kind: "ssh-key",
  username: "ops",
  domain: null,
  keyPath: "/keys/id",
  hasSecret: false,
  createdAt: 0,
  updatedAt: 0,
} as SavedCredential;

describe("carrySshLoginToFiles", () => {
  it("keeps the user, password, auth and port as the Files login", () => {
    const patch = carrySshLoginToFiles(sshDraft(), "vnc", []);
    expect(patch.sshTunnel?.files).toEqual({
      port: 2022,
      auth: "password",
      keyPath: null,
      credentialId: null,
    });
    expect(patch.sshTunnel?.enabled).toBe(false);
    expect(patch.sftpUser).toBe("ops");
    expect(patch.sftpPassword).toBe("typed");
    // The password box is the desktop's own from now on.
    expect(patch.password).toBe("");
  });

  it("moves a key credential to the Files login, where it still fits", () => {
    const d = { ...sshDraft(), sshUser: "", password: "", credentialId: "k1" };
    const patch = carrySshLoginToFiles(d, "rdp", [key]);
    expect(patch.sshTunnel?.files?.credentialId).toBe("k1");
    expect(patch.credentialId).toBeNull();
  });

  it("carries nothing that was not entered, and never overwrites a Files login", () => {
    const blank = { ...sshDraft(), sshUser: "", password: "" };
    expect(carrySshLoginToFiles(blank, "vnc", [])).toEqual({});
    const d = sshDraft();
    const kept = {
      ...d,
      sshTunnel: {
        enabled: false,
        host: "",
        port: 22,
        user: "",
        auth: "stored" as const,
        keyPath: null,
        files: { port: null, auth: "agent" as const, keyPath: null, credentialId: null },
      },
    };
    expect(carrySshLoginToFiles(kept, "vnc", [])).toEqual({});
    expect(carrySshLoginToFiles({ ...d, protocol: "vnc" }, "rdp", [])).toEqual({});
    expect(carrySshLoginToFiles(d, "boundary", [])).toEqual({});
  });
});
