import { describe, expect, it } from "vitest";
import { connStateFor, withTypedLogin } from "./useFiles";

// Issue #135: with nothing saved, the Files panel asks for a login instead
// of showing "no ssh agent is available".
describe("Files login prompt", () => {
  it("turns login-needed into the form's state", () => {
    const detail = "no ssh agent is available: the ssh agent holds no identities";
    expect(
      connStateFor({
        status: "login-needed",
        host: "192.0.2.4",
        port: 22,
        username: "",
        reason: "none-saved",
        detail,
        canRemember: true,
      }),
    ).toEqual({
      state: "login-needed",
      host: "192.0.2.4",
      port: 22,
      username: "",
      reason: "none-saved",
      detail,
      canRemember: true,
    });
    expect(
      connStateFor({
        status: "host-key-prompt",
        host: "h",
        port: 22,
        keyType: "k",
        fingerprint: "f",
      }).state,
    ).toBe("host-key-prompt");
  });

  it("retries the same endpoint with the typed login", () => {
    const last = {
      host: "192.0.2.4",
      port: 2022,
      username: "",
      auth: "stored" as const,
      profileId: "p1",
    };
    expect(withTypedLogin(last, " ops ", "pw", " ops@192.0.2.4 ")).toEqual({
      ...last,
      username: "ops",
      password: "pw",
      remember: true,
      rememberName: "ops@192.0.2.4",
    });
  });

  it("keeps nothing when no saved credential name is given", () => {
    const last = {
      host: "192.0.2.4",
      username: "",
      remember: true,
      rememberName: "old",
    };
    expect(withTypedLogin(last, "ops", "pw", null)).toEqual({
      host: "192.0.2.4",
      username: "ops",
      password: "pw",
      remember: false,
    });
    expect(withTypedLogin(last, "ops", "pw", "  ").remember).toBe(false);
  });
});
