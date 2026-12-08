/**
 * The password boxes say where a saved password goes.
 *
 * On a computer with no usable keychain the shell keeps passwords in its
 * encrypted file behind a master password, so a hint that says "system
 * keychain, never in a file" there is wrong. The shell is faked at the IPC
 * boundary: `credential_status` answers with the backend under test and
 * every other command is missing, which `safeInvoke` turns into its fallback.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import type { CredentialBackend } from "../lib/credentialStore";

let backend: CredentialBackend | null = null;

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: async (cmd: string) => {
    if (cmd === "credential_status" && backend) {
      return { backend, vaultExists: true, parkedSaves: 0 };
    }
    throw new Error(`no fake for ${cmd}`);
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async () => () => undefined,
}));

const { keptInFile } = await import("../lib/credentialStore");
const { CredentialPrompt } = await import("./CredentialPrompt");
const { HostDialog, draftFromHost } = await import("./HostDialog");
const { blankHostProfile } = await import("../lib/types");

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const KEYCHAIN = "Stored in your system keychain, never in a file";
const FILE = "Stored in DeskVNC's encrypted file, protected by your master password";

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  backend = null;
  vi.spyOn(console, "warn").mockImplementation(() => undefined);
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

async function settle(): Promise<void> {
  for (let i = 0; i < 5; i++) await act(async () => await Promise.resolve());
}

async function prompt(): Promise<string> {
  await act(async () => {
    root.render(
      createElement(CredentialPrompt, {
        request: {
          method: "VNC Authentication",
          kind: "password-only",
          attempt: 1,
          error: null,
          truncatesPassword: false,
          usernameHint: null,
        },
        hostName: "Box",
        protocol: "vnc",
        onSubmit: () => {},
        onCancel: () => {},
      }),
    );
  });
  await settle();
  return document.body.textContent ?? "";
}

async function editor(): Promise<string> {
  const draft = draftFromHost({
    ...blankHostProfile("vnc"),
    id: "host-vnc",
    friendlyName: "Box",
    address: "192.0.2.20",
  });
  await act(async () => {
    root.render(
      createElement(HostDialog, { draft, groups: [], tags: [], onSave: () => {}, onClose: () => {} }),
    );
  });
  await settle();
  return document.body.textContent ?? "";
}

describe("keptInFile", () => {
  it("is the file for both file backends and the keychain otherwise", () => {
    const status = (b: CredentialBackend) => ({ backend: b, vaultExists: true, parkedSaves: 0 });
    expect(keptInFile(status("EncryptedFile"))).toBe(true);
    expect(keptInFile(status("Locked"))).toBe(true);
    expect(keptInFile(status("OsKeychain"))).toBe(false);
    expect(keptInFile(null)).toBe(false);
  });
});

describe("the password prompt's Remember hint", () => {
  it("names the keychain when the keychain is in use", async () => {
    backend = "OsKeychain";
    const text = await prompt();
    expect(text).toContain(KEYCHAIN);
    expect(text).not.toContain(FILE);
  });

  it("names the encrypted file when there is no keychain", async () => {
    backend = "EncryptedFile";
    const text = await prompt();
    expect(text).toContain(FILE);
    expect(text).not.toContain("system keychain");
  });

  it("names the encrypted file while it is locked", async () => {
    backend = "Locked";
    const text = await prompt();
    expect(text).toContain(FILE);
    expect(text).not.toContain("system keychain");
  });

  it("keeps the keychain wording when the shell does not say", async () => {
    const text = await prompt();
    expect(text).toContain(KEYCHAIN);
  });
});

describe("the host editor's password hint", () => {
  it("names the keychain when the keychain is in use", async () => {
    backend = "OsKeychain";
    const text = await editor();
    expect(text).toContain(KEYCHAIN);
    expect(text).not.toContain(FILE);
  });

  it("names the encrypted file when there is no keychain", async () => {
    backend = "EncryptedFile";
    const text = await editor();
    expect(text).toContain(FILE);
    expect(text).not.toContain("system keychain");
  });
});
