import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement, useEffect, useState, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { flushSync } from "react-dom";

// The shell, faked at the IPC boundary. `listen` is the one every window
// hears; the webview window's own `listen` is the one only this window does.
// The two are kept apart because which of them a component uses is the thing
// under test.
const calls: { cmd: string; args: unknown }[] = [];
const answers: Record<string, (args: unknown) => unknown> = {};
const heardByEveryWindow: Record<string, (e: { payload: unknown }) => void> = {};
const heardByThisWindow: Record<string, (e: { payload: unknown }) => void> = {};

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
    heardByEveryWindow[event] = handler;
    return () => delete heardByEveryWindow[event];
  },
}));
vi.mock("@tauri-apps/api/webviewWindow", () => ({
  getCurrentWebviewWindow: () => ({
    label: "session-1",
    listen: async (event: string, handler: (e: { payload: unknown }) => void) => {
      heardByThisWindow[event] = handler;
      return () => delete heardByThisWindow[event];
    },
  }),
}));

const { ProviderUnlockHost } = await import("./PasswordSource");
const { HostDialog, SavedCredentialDialog, draftFromHost } = await import("./HostDialog");
const { blankSavedCredential } = await import("../lib/savedCredentials");
const { Dialog, claimEscape, escapeIsForModal, useModalLayer, usePanelEscape } = await import(
  "./primitives"
);
const { resetProvidersForTests } = await import("../lib/providerStore");
const { ToastProvider } = await import("../state/ToastContext");
const { OPEN_PROVIDER_UNLOCK, SECRET_PROVIDER_LOCKED } = await import("../lib/secretProviders");

let root: Root | null = null;
let host: HTMLDivElement | null = null;

beforeEach(() => {
  // The provider list is shared and cached per window; each test starts cold.
  resetProvidersForTests();
  calls.length = 0;
  for (const k of Object.keys(answers)) delete answers[k];
  for (const k of Object.keys(heardByEveryWindow)) delete heardByEveryWindow[k];
  for (const k of Object.keys(heardByThisWindow)) delete heardByThisWindow[k];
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
  for (let i = 0; i < 5; i++) await act(async () => await Promise.resolve());
}

/** One Escape on the window, as the capture-phase listeners see it. */
function escape(): void {
  act(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
}

function unlockDialogIsOpen(): boolean {
  return /Unlock Bitwarden/.test(document.body.textContent ?? "");
}

function askToUnlock(): void {
  act(() => {
    window.dispatchEvent(
      new CustomEvent(OPEN_PROVIDER_UNLOCK, { detail: { provider: "bitwarden", name: "Bitwarden" } }),
    );
  });
}

describe("ProviderUnlockHost", () => {
  it("hears a locked vault from its own window only", async () => {
    mount(createElement(ProviderUnlockHost));
    // The shell sends this to the window that connected. A listener every
    // window shares would open the dialog in all of them.
    await vi.waitFor(() => expect(heardByThisWindow[SECRET_PROVIDER_LOCKED]).toBeTypeOf("function"));
    expect(heardByEveryWindow[SECRET_PROVIDER_LOCKED]).toBeUndefined();

    expect(unlockDialogIsOpen()).toBe(false);
    act(() =>
      heardByThisWindow[SECRET_PROVIDER_LOCKED]({ payload: { provider: "bitwarden", name: "Bitwarden" } }),
    );
    await flush();
    expect(unlockDialogIsOpen()).toBe(true);
  });
});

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

  it("closes the master password dialog and not the session it opened over", () => {
    // Registered before the dialog exists, so it runs first.
    const session = sessionUnderneath();
    mount(createElement(ProviderUnlockHost));
    askToUnlock();
    expect(unlockDialogIsOpen()).toBe(true);

    escape();
    expect(unlockDialogIsOpen()).toBe(false);
    expect(session.dismissed()).toBe(0);

    // With no dialog left, Escape is the session's again.
    escape();
    expect(session.dismissed()).toBe(1);
    session.stop();
  });

  it("does the same when the session's listener runs after the dialog's", () => {
    mount(createElement(ProviderUnlockHost));
    askToUnlock();
    // Registered after the dialog's listener: by the time it runs the dialog
    // may already be gone, and it must still leave this Escape alone.
    const session = sessionUnderneath();

    escape();
    expect(unlockDialogIsOpen()).toBe(false);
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
    // The master password dialog, with a host of its own. Its close is
    // committed before the lower dialog's listener runs, as React does
    // between two listeners of a real key press, which leaves the lower
    // dialog on top by the time its listener asks.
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
            title: "Unlock",
            onClose: () => {
              closed.push("dialog");
              setDialog(false);
            },
            children: "unlock",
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

  // An Escape that closes the master password dialog must not also close
  // the file panel or the terminal under it.
  it("leaves an Escape meant for a dialog open over the panel alone", () => {
    const closed: string[] = [];
    mount(
      createElement(
        "div",
        null,
        createElement(Panel, { closed }),
        createElement(ProviderUnlockHost),
      ),
    );
    askToUnlock();
    expect(unlockDialogIsOpen()).toBe(true);

    escape();
    expect(unlockDialogIsOpen()).toBe(false);
    expect(closed).toEqual([]);

    // With the dialog gone, Escape is the panel's again.
    escape();
    expect(closed).toEqual(["panel"]);
  });

  it("does the same when the dialog was listening before the panel was", () => {
    const closed: string[] = [];
    mount(createElement(ProviderUnlockHost));
    askToUnlock();
    // A panel opened while the dialog is up listens after it, and by the
    // time its listener runs the dialog may already have closed.
    const lateHost = document.createElement("div");
    document.body.append(lateHost);
    const lateRoot = createRoot(lateHost);
    act(() => lateRoot.render(createElement(Panel, { closed })));

    escape();
    expect(unlockDialogIsOpen()).toBe(false);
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
