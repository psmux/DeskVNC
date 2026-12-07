import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Fragment, act, createElement, useEffect, useState, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { flushSync } from "react-dom";

// The shell, faked at the IPC boundary. Every command the UI sends is
// recorded, so a test can say what was never asked.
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
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, handler: (e: { payload: unknown }) => void) => {
    heard[event] = handler;
    return () => delete heard[event];
  },
}));

const { PasswordManagers, parseIdleMinutes, bindingTarget, useAddedProviderIds } = await import("./PasswordSource");
const { HostDialog, SavedCredentialDialog, draftFromHost } = await import("./HostDialog");
const { blankSavedCredential } = await import("../lib/savedCredentials");
const { Dialog, claimEscape, escapeIsForModal, useModalLayer, usePanelEscape } = await import(
  "./primitives"
);
const { resetProvidersForTests } = await import("../lib/providerStore");
const { CredentialUnlockHost } = await import("./CredentialUnlock");
const { ToastProvider } = await import("../state/ToastContext");

let root: Root | null = null;
let host: HTMLDivElement | null = null;

beforeEach(() => {
  // The provider list is shared and cached per window; each test starts cold.
  resetProvidersForTests();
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
  act(() => root!.render(createElement(ToastProvider, null, node)));
}

async function flush(): Promise<void> {
  for (let i = 0; i < 8; i++) await act(async () => await Promise.resolve());
}

/** One Escape on the window, as the capture-phase listeners see it. */
function escape(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
}

function button(text: string, scope: ParentNode = document): HTMLButtonElement {
  const b = [...scope.querySelectorAll<HTMLButtonElement>("button")].find((x) => x.textContent?.trim() === text);
  if (!b) throw new Error(`no ${text} button`);
  return b;
}

function maybeButton(text: string): HTMLButtonElement | undefined {
  return [...document.querySelectorAll<HTMLButtonElement>("button")].find((x) => x.textContent?.trim() === text);
}

function commands(): string[] {
  return calls.map((c) => c.cmd);
}

function typeInto(input: HTMLInputElement, value: string): void {
  act(() => {
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
    set.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

// ------------------------------------------------------------ test dialog

/** A dialog opened over something, standing in for any modal on top. */
let openOver: (open: boolean) => void = () => undefined;
function Over(): ReactNode {
  const [open, setOpen] = useState(false);
  openOver = (o) => act(() => setOpen(o));
  return open ? createElement(Dialog, { title: "Over", onClose: () => setOpen(false), children: "over" }) : null;
}
function overIsOpen(): boolean {
  return document.querySelector('[role="dialog"][aria-label="Over"]') !== null;
}

// ------------------------------------------------------------ none added

describe("with no password manager added", () => {
  beforeEach(() => {
    answers.secret_providers = () => [];
  });

  it("shows one quiet line with Add, and asks the shell for nothing but the empty list", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    const section = document.querySelector('[data-testid="password-managers"]')!;
    expect(section.textContent).toContain("Password managers");
    expect(button("Add", section)).toBeTruthy();
    expect(document.querySelector('[data-testid="provider-list"]')).toBeNull();
    expect(maybeButton("Unlock")).toBeUndefined();
    expect(maybeButton("Lock")).toBeUndefined();
    expect(maybeButton("Remove")).toBeUndefined();
    expect(maybeButton("Change")).toBeUndefined();
    // No catalog, no status, no bindings, no program detection, no search.
    expect(new Set(commands())).toEqual(new Set(["secret_providers"]));
  });

  it("offers no Stored in choice in the saved credential editor, and searches nothing", async () => {
    mount(
      createElement(SavedCredentialDialog, {
        initial: blankSavedCredential(),
        onSaved: () => undefined,
        onClose: () => undefined,
      }),
    );
    await flush();
    // The DeskVNC field hints say "Stored in your system keychain", which is not the choice.
    expect(document.querySelector('[role="radiogroup"][aria-label="Credential storage"]')).toBeNull();
    expect([...document.querySelectorAll('[role="radio"]')].map((r) => r.textContent)).not.toContain("Bitwarden");
    expect(document.querySelector('[data-testid="vault-item-picker"]')).toBeNull();
    for (const cmd of ["search_secret_provider", "secret_provider_catalog", "secret_provider_bindings"]) {
      expect(commands()).not.toContain(cmd);
    }
  });
});

// ------------------------------------------------------------ add flow

describe("adding a password manager", () => {
  beforeEach(() => {
    answers.secret_providers = () => [];
    answers.secret_provider_catalog = () => [{ id: "bitwarden", name: "Bitwarden" }];
    answers.detect_secret_provider_program = () => "/usr/local/bin/bw";
  });

  async function openAdd(): Promise<void> {
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Add").click());
    await flush();
  }

  function radio(name: string): HTMLButtonElement {
    const b = [...document.querySelectorAll<HTMLButtonElement>('[role="radio"]')].find(
      (x) => x.textContent?.trim() === name,
    );
    if (!b) throw new Error(`no ${name} choice`);
    return b;
  }

  function dialog(): Element | null {
    return document.querySelector('[role="dialog"][aria-label="Add a password manager"]');
  }

  it("reads the catalog only when Add is pressed, then fills the program it found", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    expect(commands()).not.toContain("secret_provider_catalog");
    act(() => button("Add").click());
    await flush();
    expect(commands()).toContain("secret_provider_catalog");
    expect(commands()).not.toContain("detect_secret_provider_program");

    act(() => radio("Bitwarden").click());
    await flush();
    expect(calls.find((c) => c.cmd === "detect_secret_provider_program")?.args).toEqual({ provider: "bitwarden" });
    const program = document.querySelector<HTMLInputElement>('input[aria-label="Bitwarden program"]')!;
    expect(program.value).toBe("/usr/local/bin/bw");
    const minutes = document.querySelector<HTMLInputElement>('input[aria-label="Minutes before it locks itself"]')!;
    expect(minutes.value).toBe("15");
    expect(maybeButton("Browse…")).toBeTruthy();
  });

  it("sends the provider, program and auto lock time, and closes once added", async () => {
    let added = false;
    answers.add_secret_provider = () => {
      added = true;
      return null;
    };
    await openAdd();
    act(() => radio("Bitwarden").click());
    await flush();
    const minutes = document.querySelector<HTMLInputElement>('input[aria-label="Minutes before it locks itself"]')!;
    typeInto(minutes, "30");
    act(() => button("Add", dialog()!).click());
    await flush();
    expect(added).toBe(true);
    expect(calls.find((c) => c.cmd === "add_secret_provider")?.args).toEqual({
      provider: "bitwarden",
      program: "/usr/local/bin/bw",
      idleLockMinutes: 30,
    });
    expect(dialog()).toBeNull();
  });

  it("stays open and says nothing when the shell's confirmation is cancelled", async () => {
    answers.add_secret_provider = () => {
      throw "provider-add-cancelled";
    };
    await openAdd();
    act(() => radio("Bitwarden").click());
    await flush();
    act(() => button("Add", dialog()!).click());
    await flush();
    expect(dialog()).not.toBeNull();
    expect(dialog()!.querySelector('[role="alert"]')).toBeNull();
  });

  it("shows any other refusal", async () => {
    answers.add_secret_provider = () => {
      throw "the program must be an absolute path to a file";
    };
    await openAdd();
    act(() => radio("Bitwarden").click());
    await flush();
    act(() => button("Add", dialog()!).click());
    await flush();
    expect(dialog()!.querySelector('[role="alert"]')?.textContent).toContain("absolute path");
  });

  it("will not add with an auto lock time out of range", async () => {
    await openAdd();
    act(() => radio("Bitwarden").click());
    await flush();
    const minutes = document.querySelector<HTMLInputElement>('input[aria-label="Minutes before it locks itself"]')!;
    typeInto(minutes, "0");
    expect(button("Add", dialog()!).disabled).toBe(true);
    expect(parseIdleMinutes("1441")).toBeNull();
    expect(parseIdleMinutes("1.5")).toBeNull();
    expect(parseIdleMinutes(" 15 ")).toBe(15);
  });
});

// ------------------------------------------------------------ store locked

describe("changing password managers while saved passwords are locked", () => {
  const LOCKED = "credential store is locked; unlock it with the master password first";
  let storeLocked = false;

  beforeEach(() => {
    // Open when the window starts, so the host does not ask on its own; it
    // turns out locked when the change is written, as on a computer whose
    // keychain read fine and then refused the write.
    storeLocked = false;
    answers.credential_status = () => ({
      backend: storeLocked ? "Locked" : "EncryptedFile",
      vaultExists: true,
      parkedSaves: 0,
    });
    answers.unlock_credentials = () => {
      storeLocked = false;
      return [];
    };
    answers.secret_providers = () => [];
    answers.secret_provider_catalog = () => [{ id: "bitwarden", name: "Bitwarden" }];
    answers.detect_secret_provider_program = () => "/usr/local/bin/bw";
    answers.add_secret_provider = () => {
      if (storeLocked) throw LOCKED;
      return null;
    };
  });

  function mountWithHost(): void {
    mount(createElement(Fragment, null, createElement(CredentialUnlockHost), createElement(PasswordManagers)));
  }

  function addDialog(): Element | null {
    return document.querySelector('[role="dialog"][aria-label="Add a password manager"]');
  }

  function unlockDialog(): Element | null {
    return document.querySelector('[role="dialog"][aria-label="Unlock saved passwords"]');
  }

  async function pressAdd(): Promise<void> {
    mountWithHost();
    await flush();
    act(() => button("Add").click());
    await flush();
    const bitwarden = [...document.querySelectorAll<HTMLButtonElement>('[role="radio"]')].find(
      (x) => x.textContent?.trim() === "Bitwarden",
    )!;
    act(() => bitwarden.click());
    await flush();
    storeLocked = true;
    act(() => button("Add", addDialog()!).click());
    await flush();
  }

  function adds(): number {
    return commands().filter((c) => c === "add_secret_provider").length;
  }

  it("asks for the master password, then adds once it is unlocked", async () => {
    await pressAdd();
    expect(unlockDialog()).not.toBeNull();
    // The shell's sentence is not shown.
    expect(document.body.textContent).not.toContain(LOCKED);
    expect(adds()).toBe(1);

    const [pw] = [...unlockDialog()!.querySelectorAll<HTMLInputElement>("input[type=password]")];
    typeInto(pw, "the master password");
    await act(async () => button("Unlock", unlockDialog()!).click());
    await flush();

    expect(calls.find((c) => c.cmd === "unlock_credentials")?.args).toEqual({
      masterPassword: "the master password",
    });
    expect(adds()).toBe(2);
    expect(unlockDialog()).toBeNull();
    expect(addDialog()).toBeNull();
  });

  it("says so plainly and sends nothing more when the master password dialog is closed", async () => {
    await pressAdd();
    act(() => button("Not now", unlockDialog()!).click());
    await flush();
    expect(unlockDialog()).toBeNull();
    expect(adds()).toBe(1);
    const alert = addDialog()!.querySelector('[role="alert"]')?.textContent ?? "";
    expect(alert).toContain("Saved passwords are locked, so nothing was changed.");
    expect(alert).not.toContain("Error:");
    expect(alert).not.toContain(LOCKED);
  });

  it("asks for the master password before a removal too, then removes", async () => {
    answers.secret_providers = () => [
      { id: "bitwarden", name: "Bitwarden", state: "locked", account: null, detail: null, idleLockMinutes: 15 },
    ];
    answers.secret_provider_bindings = () => [];
    answers.remove_secret_provider = () => {
      if (storeLocked) throw LOCKED;
      return null;
    };
    mountWithHost();
    await flush();
    storeLocked = true;
    act(() => button("Remove").click());
    await flush();
    expect(unlockDialog()).not.toBeNull();
    const [pw] = [...unlockDialog()!.querySelectorAll<HTMLInputElement>("input[type=password]")];
    typeInto(pw, "the master password");
    await act(async () => button("Unlock", unlockDialog()!).click());
    await flush();
    expect(commands().filter((c) => c === "remove_secret_provider").length).toBe(2);
  });
});

// ------------------------------------------------------------ one added

describe("a password manager that was added", () => {
  const binding = { provider: "bitwarden", itemId: "item-1", itemName: "Front desk", address: "192.0.2.7", port: 3389 };

  beforeEach(() => {
    answers.secret_providers = () => [
      { id: "bitwarden", name: "Bitwarden", state: "locked", account: null, detail: null, idleLockMinutes: 15 },
    ];
    answers.secret_provider_bindings = () => [binding];
    answers.request_secret_provider_unlock = () => null;
    answers.remove_secret_provider = () => null;
    answers.revoke_secret_provider_binding = () => null;
  });

  it("asks the shell for its unlock window and never shows a master password box", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Unlock").click());
    await flush();
    expect(calls.find((c) => c.cmd === "request_secret_provider_unlock")?.args).toEqual({ provider: "bitwarden" });
    expect(document.querySelector('input[type="password"]')).toBeNull();
    expect(commands()).not.toContain("unlock_secret_provider");
  });

  it("lists the logins allowed on other computers, and revokes one", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    expect(document.body.textContent).toContain("Front desk");
    expect(document.body.textContent).toContain("192.0.2.7:3389");
    act(() => button("Revoke").click());
    await flush();
    expect(calls.find((c) => c.cmd === "revoke_secret_provider_binding")?.args).toEqual({
      provider: "bitwarden",
      itemId: "item-1",
      address: "192.0.2.7",
      port: 3389,
      via: null,
    });
  });

  it("names the gateway of an approval given through one, and revokes that one", async () => {
    answers.secret_provider_bindings = () => [{ ...binding, via: { address: "2001:db8::1", port: 22 } }];
    mount(createElement(PasswordManagers));
    await flush();
    expect(document.body.textContent).toContain("192.0.2.7:3389 through [2001:db8::1]:22");
    act(() => button("Revoke").click());
    await flush();
    expect(calls.find((c) => c.cmd === "revoke_secret_provider_binding")?.args).toEqual({
      provider: "bitwarden",
      itemId: "item-1",
      address: "192.0.2.7",
      port: 3389,
      via: { address: "2001:db8::1", port: 22 },
    });
  });

  it("removes it through the shell, which confirms on its own", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Remove").click());
    await flush();
    expect(calls.find((c) => c.cmd === "remove_secret_provider")?.args).toEqual({ provider: "bitwarden" });
  });

  it("reads the list again when the shell says it changed", async () => {
    mount(createElement(PasswordManagers));
    await flush();
    const before = commands().filter((c) => c === "secret_providers").length;
    expect(heard["secret-providers-changed"]).toBeTypeOf("function");
    act(() => heard["secret-providers-changed"]({ payload: { provider: "bitwarden" } }));
    await flush();
    expect(commands().filter((c) => c === "secret_providers").length).toBeGreaterThan(before);
  });

  it("changes its program and auto lock time in the same form, filled in, through the shell's Change", async () => {
    answers.secret_providers = () => [
      {
        id: "bitwarden",
        name: "Bitwarden",
        state: "locked",
        account: null,
        detail: null,
        idleLockMinutes: 15,
        program: "/opt/bw/bw",
      },
    ];
    answers.add_secret_provider = () => null;
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Change").click());
    await flush();
    const dialog = document.querySelector('[role="dialog"][aria-label="Change Bitwarden"]');
    expect(dialog).not.toBeNull();
    const program = dialog!.querySelector<HTMLInputElement>('input[aria-label="Bitwarden program"]')!;
    const minutes = dialog!.querySelector<HTMLInputElement>('input[aria-label="Minutes before it locks itself"]')!;
    expect(program.value).toBe("/opt/bw/bw");
    expect(minutes.value).toBe("15");
    // Nothing to choose and nothing to look for: it is the one already added.
    expect(dialog!.querySelector('[role="radiogroup"]')).toBeNull();
    expect(commands()).not.toContain("secret_provider_catalog");
    expect(commands()).not.toContain("detect_secret_provider_program");

    typeInto(minutes, "60");
    act(() => button("Change", dialog!).click());
    await flush();
    expect(calls.find((c) => c.cmd === "add_secret_provider")?.args).toEqual({
      provider: "bitwarden",
      program: "/opt/bw/bw",
      idleLockMinutes: 60,
    });
    expect(document.querySelector('[role="dialog"][aria-label="Change Bitwarden"]')).toBeNull();
  });

  it("keeps the change form open and quiet when the shell's Change is cancelled", async () => {
    answers.add_secret_provider = () => {
      throw "provider-add-cancelled: nothing was changed";
    };
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Change").click());
    await flush();
    const dialog = document.querySelector('[role="dialog"][aria-label="Change Bitwarden"]')!;
    const program = dialog.querySelector<HTMLInputElement>('input[aria-label="Bitwarden program"]')!;
    typeInto(program, "/usr/bin/bw");
    act(() => button("Change", dialog).click());
    await flush();
    expect(document.querySelector('[role="dialog"][aria-label="Change Bitwarden"]')).not.toBeNull();
    expect(dialog.querySelector('[role="alert"]')).toBeNull();
  });

  it("points Add at Change once every password manager is added", async () => {
    answers.secret_provider_catalog = () => [{ id: "bitwarden", name: "Bitwarden" }];
    mount(createElement(PasswordManagers));
    await flush();
    act(() => button("Add").click());
    await flush();
    expect(document.querySelector('[data-testid="provider-catalog-empty"]')?.textContent).toContain(
      "use Change on its row",
    );
  });

  it("writes an IPv6 address in brackets", () => {
    expect(bindingTarget({ address: "fe80::1", port: 22 })).toBe("[fe80::1]:22");
  });
});

// ------------------------------------------------------------ removed provider

describe("knowing a password manager was removed", () => {
  let seen: (string[] | null)[] = [];
  function Probe({ needed }: { needed: boolean }): ReactNode {
    seen.push(useAddedProviderIds(needed));
    return null;
  }
  const last = (): string[] | null | undefined => seen[seen.length - 1];

  beforeEach(() => {
    seen = [];
    answers.secret_providers = () => [];
    answers.credential_status = () => ({ backend: "OsKeychain", vaultExists: false, parkedSaves: 0 });
  });

  it("asks nothing when no credential is kept in a password manager", async () => {
    mount(createElement(Probe, { needed: false }));
    await flush();
    expect(last()).toBeNull();
    expect(commands()).toEqual([]);
  });

  it("gives the added ids once the list arrives", async () => {
    mount(createElement(Probe, { needed: true }));
    await flush();
    expect(last()).toEqual([]);
    expect(commands()).toContain("secret_providers");
  });

  it("does not call a provider removed while the credential store is locked", async () => {
    answers.credential_status = () => ({ backend: "Locked", vaultExists: true, parkedSaves: 0 });
    mount(createElement(Probe, { needed: true }));
    await flush();
    expect(last()).toBeNull();
  });
});

// ------------------------------------------------------------ escape

describe("Escape with a dialog open", () => {
  /**
   * What a disconnected session does with Escape: a capture-phase listener
   * on the window that closes the view, unless the Escape is a modal's.
   */
  function sessionUnderneath(): { dismissed: () => number; stop: () => void } {
    let count = 0;
    const onKey = (e: KeyboardEvent): void => {
      if (e.key !== "Escape" || escapeIsForModal(e)) return;
      count += 1;
    };
    window.addEventListener("keydown", onKey, true);
    return { dismissed: () => count, stop: () => window.removeEventListener("keydown", onKey, true) };
  }

  it("closes the dialog and not the session it opened over", () => {
    // Registered before the dialog exists, so it runs first.
    const session = sessionUnderneath();
    mount(createElement(Over));
    openOver(true);
    expect(overIsOpen()).toBe(true);

    escape();
    expect(overIsOpen()).toBe(false);
    expect(session.dismissed()).toBe(0);

    // With no dialog left, Escape is the session's again.
    escape();
    expect(session.dismissed()).toBe(1);
    session.stop();
  });

  it("does the same when the session's listener runs after the dialog's", () => {
    mount(createElement(Over));
    openOver(true);
    const session = sessionUnderneath();

    escape();
    expect(overIsOpen()).toBe(false);
    expect(session.dismissed()).toBe(0);
    session.stop();
  });

  it("closes only the dialog on top, even when its close commits at once", () => {
    const closed: string[] = [];
    let rerenderLower: () => void = () => undefined;
    let closeUpper: () => void = () => undefined;
    // The host editor: its parent passes a new `onClose` on every render,
    // and each time the dialog listens again, behind whatever was opened
    // over it since.
    function Lower(): ReactNode {
      const [, setTick] = useState(0);
      rerenderLower = () => setTick((n) => n + 1);
      return createElement(Dialog, {
        title: "Lower",
        onClose: () => closed.push("lower"),
        children: "lower",
      });
    }
    // A dialog with a host of its own. Its close is committed before the
    // lower dialog's listener runs, as React does between two listeners of
    // a real key press, which leaves the lower dialog on top by the time
    // its listener asks.
    function Upper(): ReactNode {
      const [open, setOpen] = useState(true);
      closeUpper = () => {
        closed.push("upper");
        flushSync(() => setOpen(false));
      };
      return open
        ? createElement(Dialog, { title: "Upper", onClose: () => closeUpper(), children: "upper" })
        : null;
    }
    mount(createElement("div", null, createElement(Lower), createElement(Upper)));
    act(() => rerenderLower());

    escape();
    expect(closed).toEqual(["upper"]);
    // The next one is the lower dialog's.
    escape();
    expect(closed).toEqual(["upper", "lower"]);
  });

  it("puts a modal that is not a Dialog on the same stack", () => {
    const closed: string[] = [];
    // Preferences: an Escape listener of its own, and a dialog opened over it.
    function Prefs(): ReactNode {
      const onTop = useModalLayer(true);
      const [dialog, setDialog] = useState(true);
      useEffect(() => {
        const onKey = (e: KeyboardEvent): void => {
          if (e.key === "Escape" && onTop() && claimEscape(e)) closed.push("preferences");
        };
        window.addEventListener("keydown", onKey, true);
        return () => window.removeEventListener("keydown", onKey, true);
      }, [onTop]);
      return dialog
        ? createElement(Dialog, {
            title: "Add",
            onClose: () => {
              closed.push("dialog");
              setDialog(false);
            },
            children: "add",
          })
        : null;
    }
    mount(createElement(Prefs));

    escape();
    expect(closed).toEqual(["dialog"]);
    escape();
    expect(closed).toEqual(["dialog", "preferences"]);
  });
});

describe("Escape in the file panel and the toolbar terminal", () => {
  /**
   * A panel as `FilePanel` and `SshTerminal` are: `usePanelEscape` and
   * nothing else, so what is under test is the hook both of them use. The
   * nested prompt is `FilePanel`'s rename box, which an Escape closes first.
   */
  function Panel({
    closed,
    nested,
    active = true,
  }: {
    closed: string[];
    nested?: { open: boolean };
    active?: boolean;
  }): ReactNode {
    usePanelEscape(active, (e) => {
      if (nested?.open) {
        nested.open = false;
        closed.push("rename box");
        e.stopPropagation();
        return;
      }
      closed.push("panel");
    });
    return createElement("div", null, "files");
  }

  it("leaves an Escape meant for a dialog open over the panel alone", () => {
    const closed: string[] = [];
    mount(createElement("div", null, createElement(Panel, { closed }), createElement(Over)));
    openOver(true);
    expect(overIsOpen()).toBe(true);

    escape();
    expect(overIsOpen()).toBe(false);
    expect(closed).toEqual([]);

    // With the dialog gone, Escape is the panel's again.
    escape();
    expect(closed).toEqual(["panel"]);
  });

  it("does the same when the dialog was listening before the panel was", () => {
    const closed: string[] = [];
    mount(createElement(Over));
    openOver(true);
    // A panel opened while the dialog is up listens after it, and by the
    // time its listener runs the dialog may already have closed.
    const lateHost = document.createElement("div");
    document.body.append(lateHost);
    const lateRoot = createRoot(lateHost);
    act(() => lateRoot.render(createElement(Panel, { closed })));

    escape();
    expect(overIsOpen()).toBe(false);
    expect(closed).toEqual([]);
    act(() => lateRoot.unmount());
    lateHost.remove();
  });

  it("still closes the panel's own prompt first, and the panel after it", () => {
    const closed: string[] = [];
    const nested = { open: true };
    mount(createElement(Panel, { closed, nested }));
    escape();
    escape();
    expect(closed).toEqual(["rename box", "panel"]);
  });

  it("answers nothing while its pane is not the one in use", () => {
    const closed: string[] = [];
    mount(createElement(Panel, { closed, active: false }));
    escape();
    expect(closed).toEqual([]);
  });
});

// ------------------------------------------------------------ item search

describe("the vault item search in the saved credential editor", () => {
  function oneReadyBitwarden(): void {
    answers.secret_providers = () => [
      { id: "bitwarden", name: "Bitwarden", state: "ready", account: null, detail: null },
    ];
    answers.search_secret_provider = () => [];
  }

  function radio(name: string): HTMLButtonElement {
    const b = [...document.querySelectorAll<HTMLButtonElement>('[role="radio"]')].find(
      (x) => x.textContent?.trim() === name,
    );
    if (!b) throw new Error(`no ${name} choice`);
    return b;
  }

  it("does not let Enter in the item search submit the saved-credential form", async () => {
    oneReadyBitwarden();
    const saved: unknown[] = [];
    mount(
      createElement(SavedCredentialDialog, {
        initial: blankSavedCredential(),
        onSaved: (c: unknown) => saved.push(c),
        onClose: () => undefined,
      }),
    );
    await vi.waitFor(() => radio("Bitwarden"));
    act(() => radio("Bitwarden").click());
    const search = document.querySelector<HTMLInputElement>('input[type="search"]');
    expect(search).not.toBeNull();
    expect(document.body.textContent).toContain(
      "This credential stores only which Bitwarden item to use, never its password.",
    );

    // Enter in a form's text box clicks the form's default button unless the
    // keydown is cancelled. Here that button is the editor's Add Credential,
    // and the credential would be saved with no item picked.
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    act(() => {
      search!.dispatchEvent(enter);
    });
    expect(enter.defaultPrevented).toBe(true);

    // Every other key is the box's own.
    const letter = new KeyboardEvent("keydown", { key: "a", bubbles: true, cancelable: true });
    act(() => {
      search!.dispatchEvent(letter);
    });
    expect(letter.defaultPrevented).toBe(false);
    expect(saved).toEqual([]);
  });

  it("offers Unlock for a locked provider through the shell's unlock window", async () => {
    answers.secret_providers = () => [
      { id: "bitwarden", name: "Bitwarden", state: "locked", account: null, detail: null },
    ];
    answers.request_secret_provider_unlock = () => null;
    mount(
      createElement(SavedCredentialDialog, {
        initial: blankSavedCredential(),
        onSaved: () => undefined,
        onClose: () => undefined,
      }),
    );
    await vi.waitFor(() => radio("Bitwarden"));
    act(() => radio("Bitwarden").click());
    act(() => button("Unlock").click());
    await flush();
    expect(calls.find((c) => c.cmd === "request_secret_provider_unlock")?.args).toEqual({ provider: "bitwarden" });
    expect(commands()).not.toContain("search_secret_provider");
    expect(document.querySelector('input[type="password"]')).toBeNull();
  });

  it("closes only the saved-credential dialog on Escape while the item search is open", async () => {
    oneReadyBitwarden();
    answers.list_saved_credentials = () => [];
    let editorClosed = 0;
    mount(
      createElement(HostDialog, {
        draft: draftFromHost(null, { protocol: "rdp" }),
        groups: [],
        tags: [],
        onSave: () => undefined,
        onClose: () => {
          editorClosed += 1;
        },
      }),
    );
    await flush();
    const picker = document.querySelector<HTMLSelectElement>('select[aria-label="Credential"]')!;
    act(() => {
      picker.value = "__new__";
      picker.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const credentialDialog = (): Element | null =>
      document.querySelector('[role="dialog"][aria-label="New Saved Credential"]');
    expect(credentialDialog()).not.toBeNull();
    await vi.waitFor(() => radio("Bitwarden"));
    act(() => radio("Bitwarden").click());
    const search = document.querySelector<HTMLInputElement>('input[type="search"]')!;
    search.focus();

    escape();
    expect(credentialDialog()).toBeNull();
    expect(editorClosed).toBe(0);
    expect(document.querySelector('[role="dialog"][aria-label="New Host"]')).not.toBeNull();

    // The next one is the host editor's.
    escape();
    expect(editorClosed).toBe(1);
  });
});
