import { describe, expect, it } from "vitest";
import { diagnose, isAuthFailure, retriesWithoutPrompt } from "./diagnose";

/**
 * `ssh_transport::Error::Agent`, as the SSH layer words it. The details after
 * the colon are the real ones `authenticate_with_agent_inner` builds, chosen
 * because each contains a word a later arm of `diagnose` matches.
 */
const NO_AGENT = "no ssh agent is available: ";
const CASES = [
  // "refused" would read as "nothing is listening on that port".
  `${NO_AGENT}SSH_AUTH_SOCK: Connection refused (os error 111)`,
  // "password" would read as "Incorrect password".
  `${NO_AGENT}the Bitwarden SSH agent would not list its keys (if it is a password manager, unlock it): early eof`,
  // What a locked vault that refused to list its keys, and an agent with
  // none, both come out as.
  `${NO_AGENT}the Bitwarden SSH agent listed no keys (it holds none, or it is locked and has to be unlocked first)`,
  // "Authentication" would make Reconnect ask for a password.
  `${NO_AGENT}neither the OpenSSH agent pipe nor Pageant answered. For Bitwarden, switch on its SSH agent and disable the Windows service "OpenSSH Authentication Agent", which otherwise holds the pipe`,
  `${NO_AGENT}SSH_AUTH_SOCK is not set and the Bitwarden desktop app's SSH agent is not running`,
];

/**
 * `ssh_transport::Error::AgentDeclined`: the agent was there, held a key the
 * server accepted, and did not sign with it.
 */
const DECLINED = "the ssh agent did not sign: ";
const DECLINED_CASES = [
  // The server took the key and the agent would not sign with it. Without a
  // prefix of its own this was "ssh authentication failed", an incorrect
  // password, and then "no ssh agent is available", which said to start an
  // agent that was running.
  `${DECLINED}the Bitwarden SSH agent would not sign with a key the server accepted (approve the request, or unlock it): Agent failure`,
  `${DECLINED}the Bitwarden SSH agent did not sign in time; it may be waiting for you to unlock it or to approve the use of the key`,
];

describe("an SSH agent that did not sign", () => {
  it("is not told to start an agent it is already running", () => {
    for (const reason of DECLINED_CASES) {
      const said = diagnose(reason);
      // The explanation, not the raw sentence passed through: that one also
      // says "did not sign" and "approve", and would pass a weaker check.
      expect(said, reason).toMatch(/^Your SSH agent has a key this computer accepts, and did not sign with it\./);
      expect(said, reason).not.toContain("none could be used");
      expect(said, reason).not.toContain("Start your agent");
      expect(said, reason).not.toContain("Incorrect password");
    }
  });

  it("keeps the agent's own words", () => {
    expect(diagnose(DECLINED_CASES[0])).toContain("(the Bitwarden SSH agent would not sign");
    expect(diagnose("the ssh agent did not sign")).not.toContain("(");
  });

  it("gets a plain Reconnect, which asks the agent again rather than for a password", () => {
    for (const reason of DECLINED_CASES) {
      expect(isAuthFailure(reason), reason).toBe(false);
      expect(retriesWithoutPrompt(reason), reason).toBe(true);
    }
  });
});

describe("a missing or locked SSH agent", () => {
  it("is explained as an agent problem, whatever words its detail contains", () => {
    for (const reason of CASES) {
      const said = diagnose(reason);
      expect(said, reason).toContain("SSH agent");
      expect(said, reason).toContain("Bitwarden");
      expect(said, reason).not.toContain("Incorrect password");
      expect(said, reason).not.toContain("nothing is listening");
    }
  });

  it("keeps what the SSH layer said about which agents it tried", () => {
    expect(diagnose(`${NO_AGENT}Pageant holds no keys`)).toContain("(Pageant holds no keys)");
    // With nothing after the colon there is nothing to put in brackets.
    expect(diagnose("no ssh agent is available")).not.toContain("(");
  });

  it("is found inside a longer reason, in any case", () => {
    expect(diagnose(`SSH: No SSH agent is available: Pageant holds no keys`)).toContain(
      "(Pageant holds no keys)",
    );
  });

  it("does not make Reconnect ask for a password", () => {
    for (const reason of CASES) expect(isAuthFailure(reason), reason).toBe(false);
  });

  it("still gets a Reconnect button, the one that does not ask", () => {
    // The core reports these with `can_retry: false`, and the sentence above
    // ends "then reconnect": the panel needs something other than Close.
    for (const reason of CASES) expect(retriesWithoutPrompt(reason), reason).toBe(true);
  });
});

describe("a sign in the server hung up on", () => {
  // `closed_during_sign_in` in ssh-transport, as the tunnel hands it over.
  const CLOSED =
    "ssh error: the server closed the connection during sign in, before it had turned down a key; it may have stopped waiting for the agent (LoginGraceTime)";

  it("is not read as a rejected password or as a closed port", () => {
    // Reconnect must not ask for a password that was never wrong, and the
    // sentence is shown as it is: no arm of `diagnose` has a better one.
    expect(isAuthFailure(CLOSED)).toBe(false);
    expect(diagnose(CLOSED)).toBe(CLOSED);
  });
});

describe("what the agent arm must not have changed", () => {
  it("still reads a rejected password as one", () => {
    expect(diagnose("ssh authentication failed for user ops")).toBe(
      "Incorrect password, the server did not accept it.",
    );
    expect(isAuthFailure("ssh authentication failed for user ops")).toBe(true);
  });

  it("still reads a refused connection as one", () => {
    expect(diagnose("connection refused")).toBe("Connection refused, nothing is listening on that port.");
  });

  it("keeps the reconnect that does not ask to those two failures", () => {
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
