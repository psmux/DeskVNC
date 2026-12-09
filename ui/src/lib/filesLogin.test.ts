import { describe, expect, it } from "vitest";
import { blankSshTunnel, filesLogin, parseSshTunnel, serializeSshTunnel } from "./types";
import { filesLoginPayload } from "./hostDraft";

// Issue #135: a VNC or RDP host can keep an SSH login for its Files panel,
// and a host behind its tunnel's gateway gets its files through that gateway.
describe("filesLogin", () => {
  it("is the old side channel login when no Files login is saved", () => {
    expect(filesLogin("192.0.2.4", null)).toEqual({
      host: "192.0.2.4",
      port: 22,
      username: "",
      auth: "stored",
      keyPath: null,
      viaGateway: false,
    });
    const tunnel = parseSshTunnel(
      '{"enabled":true,"host":"","port":2222,"user":"ops","auth":"agent"}',
    );
    expect(filesLogin("192.0.2.4", tunnel)).toMatchObject({
      port: 2222,
      username: "ops",
      auth: "agent",
    });
  });

  it("uses the saved port and leaves the sign in to Rust", () => {
    const tunnel = parseSshTunnel('{"files":{"port":2022,"auth":"key-file","keyPath":"/k"}}');
    expect(filesLogin("192.0.2.4", tunnel)).toEqual({
      host: "192.0.2.4",
      port: 2022,
      username: "",
      auth: "stored",
      keyPath: null,
      viaGateway: false,
    });
  });

  it("goes through a tunnel whose server is another machine", () => {
    const tunnel = parseSshTunnel(
      '{"enabled":true,"host":"gate.example.com","port":2222,"files":{"auth":"password"}}',
    )!;
    const target = filesLogin("192.0.2.4", tunnel);
    expect(target.viaGateway).toBe(true);
    // The host's own SSH port, not the gateway's.
    expect(target.port).toBe(22);
    // Switched off, or pointed at the host itself, it is not a jump.
    expect(filesLogin("192.0.2.4", { ...tunnel, enabled: false }).viaGateway).toBe(false);
    expect(
      filesLogin("box.example.com", { ...tunnel, host: "Box.Example.com." }).viaGateway,
    ).toBe(false);
  });

  it("reads an unknown Files sign in as no login, as Rust does", () => {
    expect(parseSshTunnel('{"files":{"auth":"smartcard"}}')?.files).toBeNull();
    expect(parseSshTunnel('{"files":"x"}')?.files).toBeNull();
    expect(parseSshTunnel('{"files":{}}')?.files).toEqual({
      port: null,
      auth: "password",
      keyPath: null,
      credentialId: null,
    });
  });

  it("stores a Files login even when the tunnel itself is untouched", () => {
    expect(serializeSshTunnel(blankSshTunnel())).toBeNull();
    const withFiles = {
      ...blankSshTunnel(),
      files: { port: null, auth: "agent" as const, keyPath: null, credentialId: null },
    };
    expect(parseSshTunnel(serializeSshTunnel(withFiles))?.files?.auth).toBe("agent");
  });
});

describe("filesLoginPayload", () => {
  const files = { port: null, auth: "password" as const, keyPath: null, credentialId: null };
  const tunnel = { ...blankSshTunnel(), files };

  it("sends only the boxes that were filled", () => {
    expect(
      filesLoginPayload({ protocol: "vnc", sshTunnel: tunnel, sftpUser: " ops ", sftpPassword: "" }),
    ).toEqual({ sftpUser: "ops" });
    expect(
      filesLoginPayload({ protocol: "rdp", sshTunnel: tunnel, sftpUser: "", sftpPassword: "pw" }),
    ).toEqual({ sftpPassword: "pw" });
    expect(
      filesLoginPayload({ protocol: "vnc", sshTunnel: tunnel, sftpUser: "", sftpPassword: "" }),
    ).toBeNull();
  });

  it("sends nothing without a Files login or for another protocol", () => {
    expect(
      filesLoginPayload({
        protocol: "vnc",
        sshTunnel: blankSshTunnel(),
        sftpUser: "ops",
        sftpPassword: "pw",
      }),
    ).toBeNull();
    expect(
      filesLoginPayload({ protocol: "ssh", sshTunnel: tunnel, sftpUser: "ops", sftpPassword: "pw" }),
    ).toBeNull();
  });
});
