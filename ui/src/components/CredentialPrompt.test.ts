import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { CredentialPrompt } from "./CredentialPrompt";
import type { CredentialRequest, ProtocolKind } from "../lib/types";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root;
let host: HTMLDivElement;

beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const REQUEST: CredentialRequest = {
  method: "Network Level Authentication (NTLM)",
  kind: "username-and-password",
  attempt: 1,
  error: null,
  truncatesPassword: false,
  usernameHint: "alice",
};

type Submit = (user: string | null, domain: string | null, password: string, save: boolean) => void;

function open(protocol: ProtocolKind, onSubmit: Submit): void {
  act(() => {
    root.render(
      createElement(CredentialPrompt, {
        request: REQUEST,
        hostName: "Office PC",
        protocol,
        onSubmit,
        onCancel: () => {},
      }),
    );
  });
}

function noPasswordBox(): HTMLInputElement | null {
  return document.querySelector<HTMLInputElement>('input[name="no-password"]');
}

function passwordBox(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>('input[name="password"]')!;
}

function connect(): HTMLButtonElement {
  return [...document.querySelectorAll("button")].find((b) => b.textContent?.trim() === "Connect")!;
}

// Issue #124: a Windows account with no password.
describe("the no password box", () => {
  it("is not ticked, and an empty password still cannot be sent", () => {
    const onSubmit = vi.fn<Submit>();
    open("rdp", onSubmit);
    expect(noPasswordBox()?.checked).toBe(false);
    expect(connect().disabled).toBe(true);
    act(() => {
      passwordBox().form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("sends an empty password when ticked on purpose", () => {
    const onSubmit = vi.fn<Submit>();
    open("rdp", onSubmit);
    act(() => noPasswordBox()!.click());
    expect(passwordBox().disabled).toBe(true);
    expect(connect().disabled).toBe(false);
    act(() => connect().click());
    expect(onSubmit).toHaveBeenCalledWith("alice", null, "", false);
  });

  it("is offered for RDP only", () => {
    open("vnc", vi.fn<Submit>());
    expect(noPasswordBox()).toBeNull();
  });
});
