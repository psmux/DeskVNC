/**
 * The password manager's unlock window, and the rule that no other window
 * ever asks for a master password.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";

const calls: { cmd: string; args: unknown }[] = [];
const answers: Record<string, (args: unknown) => unknown> = {};
const heard: Record<string, (e: { payload: unknown }) => void> = {};

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: async (cmd: string, args?: unknown) => {
    calls.push({ cmd, args });
    const answer = answers[cmd];
    if (!answer) throw new Error(`no fake for ${cmd}`);
    return answer(args);
  },
  Channel: class {
    onmessage: unknown = null;
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, handler: (e: { payload: unknown }) => void) => {
    heard[event] = handler;
    return () => delete heard[event];
  },
  emit: async () => undefined,
}));

const { ProviderUnlockWindow } = await import("./ProviderUnlockWindow");
const { DisconnectedOverlay } = await import("./SessionOverlays");

let root: Root | null = null;
let host: HTMLDivElement | null = null;

beforeEach(() => {
  calls.length = 0;
  for (const k of Object.keys(answers)) delete answers[k];
  for (const k of Object.keys(heard)) delete heard[k];
  (globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
});
afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  root = null;
});

function mount(node: ReactNode): void {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  act(() => root!.render(node));
}

async function flush(): Promise<void> {
  for (let i = 0; i < 8; i++) await act(async () => await Promise.resolve());
}

function typeInto(input: HTMLInputElement, value: string): void {
  act(() => {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    set.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function button(text: string): HTMLButtonElement {
  const b = [...document.querySelectorAll<HTMLButtonElement>("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no ${text} button`);
  return b;
}

function submit(): void {
  act(() => {
    document.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
  });
}

const FIELDS = {
  kind: "fields",
  fields: [
    { id: "masterPassword", label: "Master password", kind: "secret" },
    { id: "server", label: "Server", kind: "text" },
    { id: "keyFile", label: "Key file", kind: "filePath" },
  ],
};

describe("the unlock window", () => {
  it("names the provider the way the shell's prompt does", async () => {
    answers.secret_provider_unlock_prompt = () => ({ ...FIELDS, name: "Bitwarden (work)" });
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: () => undefined }));
    await flush();
    expect(document.body.textContent).toContain("Unlock Bitwarden (work)");
  });

  it("renders the provider's fields, a secret one as a password box", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: () => undefined }));
    await flush();
    expect(calls[0]).toEqual({ cmd: "secret_provider_unlock_prompt", args: { provider: "bitwarden" } });
    expect(document.body.textContent).toContain("Unlock Bitwarden");
    expect(document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!.type).toBe("password");
    expect(document.querySelector<HTMLInputElement>('input[aria-label="Server"]')!.type).toBe("text");
    expect(document.querySelector('input[aria-label="Key file"]')).not.toBeNull();
    expect(button("Browse…")).toBeTruthy();
  });

  it("sends the fields by id, clears them at once, and closes on success", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    let release: () => void = () => undefined;
    answers.unlock_secret_provider = () => new Promise<null>((r) => (release = () => r(null)));
    const done = vi.fn();
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: done }));
    await flush();
    const pw = (): HTMLInputElement => document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!;
    typeInto(pw(), "correct horse");
    typeInto(document.querySelector<HTMLInputElement>('input[aria-label="Key file"]')!, "/keys/a.key");
    submit();
    await flush();
    // Out of the box before the shell has answered.
    expect(pw().value).toBe("");
    expect(calls.find((c) => c.cmd === "unlock_secret_provider")?.args).toEqual({
      provider: "bitwarden",
      fields: { masterPassword: "correct horse", server: "", keyFile: "/keys/a.key" },
    });
    expect(done).not.toHaveBeenCalled();
    release();
    await flush();
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("shows the provider's refusal, keeps the window open, and leaves the box empty", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    answers.unlock_secret_provider = () => {
      throw "Bitwarden: that master password was not accepted";
    };
    const done = vi.fn();
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: done }));
    await flush();
    const pw = document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!;
    typeInto(pw, "wrong");
    typeInto(document.querySelector<HTMLInputElement>('input[aria-label="Key file"]')!, "/k");
    submit();
    await flush();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain("not accepted");
    expect(done).not.toHaveBeenCalled();
    expect(document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!.value).toBe("");
  });

  it("does not send until every secret is filled in", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: () => undefined }));
    await flush();
    expect(button("Unlock").disabled).toBe(true);
    submit();
    await flush();
    expect(calls.map((c) => c.cmd)).not.toContain("unlock_secret_provider");
  });

  it("forgets what was typed when it goes away", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: () => undefined }));
    await flush();
    typeInto(document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!, "typed");
    act(() => root!.unmount());
    root = null;
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: () => undefined }));
    await flush();
    expect(document.querySelector<HTMLInputElement>('input[aria-label="Master password"]')!.value).toBe("");
  });

  it("says the provider's own app asks when unlocking is delegated", async () => {
    answers.secret_provider_unlock_prompt = () => ({ kind: "delegated" });
    answers.unlock_secret_provider = () => null;
    const done = vi.fn();
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: done }));
    await flush();
    expect(document.querySelector("input")).toBeNull();
    expect(document.body.textContent).toContain("in its own app");
    act(() => button("Continue").click());
    await flush();
    expect(calls.find((c) => c.cmd === "unlock_secret_provider")?.args).toEqual({ provider: "bitwarden", fields: {} });
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("closes on Cancel without unlocking", async () => {
    answers.secret_provider_unlock_prompt = () => FIELDS;
    const done = vi.fn();
    mount(createElement(ProviderUnlockWindow, { provider: "bitwarden", onDone: done }));
    await flush();
    act(() => button("Cancel").click());
    await flush();
    expect(done).toHaveBeenCalledTimes(1);
    expect(calls.map((c) => c.cmd)).not.toContain("unlock_secret_provider");
  });
});

describe("a session that found the vault locked", () => {
  const LOCKED = "provider-locked: Bitwarden is locked; unlock it to use the passwords it holds";

  function overlay(reason: string, onReconnect: () => void): ReactNode {
    return createElement(DisconnectedOverlay, {
      name: "Front desk",
      reason,
      canRetry: true,
      profileId: "h1",
      onEditSecurity: null,
      onReconnect,
      onClose: () => undefined,
    });
  }

  it("offers Unlock and retry, never a master password box", async () => {
    const reconnect = vi.fn();
    mount(overlay(LOCKED, reconnect));
    await flush();
    expect(document.body.textContent).toContain("password manager is locked");
    expect(document.querySelector('input[type="password"]')).toBeNull();
    act(() => button("Unlock and retry").click());
    expect(reconnect).toHaveBeenCalledTimes(1);
    // A plain reconnect: the vault link is used again, nothing is prompted.
    expect(reconnect.mock.calls[0][0]).toBeUndefined();
    expect(calls.map((c) => c.cmd)).not.toContain("unlock_secret_provider");
  });

  it("opens the named provider's unlock window when the shell names it", async () => {
    answers.request_secret_provider_unlock = () => undefined;
    const reconnect = vi.fn();
    mount(overlay("provider-locked:bitwarden Bitwarden is locked; unlock it to use the passwords it holds", reconnect));
    await flush();
    act(() => button("Unlock and retry").click());
    await flush();
    const asked = calls.filter((c) => c.cmd === "request_secret_provider_unlock");
    expect(asked).toHaveLength(1);
    expect(asked[0].args).toEqual({ provider: "bitwarden" });
    // The retry waits for the unlock instead of failing on a still locked vault.
    expect(reconnect).not.toHaveBeenCalled();
  });

  it("retries by itself, once, when the provider is unlocked in its window", async () => {
    const reconnect = vi.fn();
    mount(overlay(LOCKED, reconnect));
    await flush();
    expect(heard["secret-providers-changed"]).toBeTypeOf("function");
    act(() => heard["secret-providers-changed"]({ payload: { provider: "bitwarden" } }));
    act(() => heard["secret-providers-changed"]?.({ payload: { provider: "bitwarden" } }));
    expect(reconnect).toHaveBeenCalledTimes(1);
  });

  it("does not listen for anything for other failures", async () => {
    mount(overlay("connection refused", () => undefined));
    await flush();
    expect(heard["secret-providers-changed"]).toBeUndefined();
    expect(document.body.textContent).toContain("Reconnect");
  });
});

// Every source file's text, read by Vite at test time, keyed by its path
// under `ui/src` (Vite names files beside this one "./X.tsx").
const SOURCES = Object.fromEntries(
  Object.entries(
    import.meta.glob<string>(["../**/*.tsx", "../**/*.ts", "!../**/*.test.ts"], {
      query: "?raw",
      import: "default",
      eager: true,
    }),
  ).map(([file, text]) => [file.startsWith("./") ? `components/${file.slice(2)}` : file.replace(/^\.\.\//, ""), text]),
);

describe("where a master password can be typed", () => {
  it("is sent to the shell from the unlock window only", () => {
    const senders = Object.entries(SOURCES)
      .filter(([, text]) => /\bunlockSecretProvider\(|["']unlock_secret_provider["']/.test(text))
      .map(([file]) => file)
      .sort();
    // secretProviders.ts defines the call; ProviderUnlockWindow.tsx is the one user.
    expect(senders).toEqual(["components/ProviderUnlockWindow.tsx", "lib/secretProviders.ts"]);
  });

  it("is never asked for by a session window's screens", () => {
    for (const file of ["screens/Session.tsx", "screens/SshSession.tsx", "components/SessionOverlays.tsx"]) {
      const text = SOURCES[file];
      expect(text, file).toBeDefined();
      expect(text, file).not.toMatch(/ProviderUnlockWindow|unlockSecretProvider|master password/i);
    }
  });
});
