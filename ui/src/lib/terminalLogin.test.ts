import { describe, expect, it } from "vitest";
import { filesLogin, parseSshTunnel, terminalLogin } from "./types";

// Issue #154: the session terminal of a VNC or RDP host with a saved SSH login
// for file transfer signs in the way the Files panel does, on the same port
// and with the login Rust reads from the host, not with the SSH agent.
describe("terminalLogin", () => {
  it("dials the saved Files port and leaves the sign in to Rust", () => {
    const tunnel = parseSshTunnel('{"files":{"port":2022,"auth":"password"}}');
    expect(terminalLogin("192.0.2.4", tunnel)).toEqual({
      host: "192.0.2.4",
      port: 2022,
      username: "",
      auth: "stored",
      keyPath: null,
    });
  });

  it("does not take the tunnel's agent sign in over a saved Files login", () => {
    const tunnel = parseSshTunnel(
      '{"enabled":true,"host":"","port":2222,"user":"ops","auth":"agent","files":{"auth":"password"}}',
    );
    expect(terminalLogin("192.0.2.4", tunnel)).toMatchObject({
      port: 2222,
      username: "",
      auth: "stored",
    });
  });

  it("matches the Files panel for every kind of host", () => {
    const tunnels = [
      null,
      parseSshTunnel('{"enabled":true,"host":"","port":2222,"user":"ops","auth":"agent"}'),
      parseSshTunnel('{"files":{"port":2022,"auth":"key-file","keyPath":"/k"}}'),
      parseSshTunnel('{"enabled":true,"host":"gate.example.com","files":{"auth":"agent"}}'),
    ];
    for (const tunnel of tunnels) {
      const { viaGateway: _via, ...files } = filesLogin("192.0.2.4", tunnel);
      expect(terminalLogin("192.0.2.4", tunnel)).toEqual(files);
    }
  });
});
