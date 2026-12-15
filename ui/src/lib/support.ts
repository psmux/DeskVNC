/**
 * Get help: this computer shared over Boundary, from inside DeskVNC.
 *
 * Rust owns everything (`src-tauri/src/commands/support.rs`). It sends the
 * whole picture as one `SupportView` on `support://state` whenever anything
 * changes, and every action is a command. The window keeps nothing of its own
 * apart from the code service URL, which is remembered here and handed to
 * Rust when the main window starts.
 */
import { useEffect, useState } from "react";
import { mustInvoke, safeInvoke, safeListen } from "./tauri";

export type NetworkProfile =
  | { mode: "Automatic" }
  | { mode: "Private"; address: string }
  | { mode: "Relay"; url: string };

/** What a helper may do, as Rust's `Permissions` travels. */
export interface Permissions {
  control: boolean;
  secure_desktop: boolean;
  elevated: boolean;
  tools: boolean;
  clipboard: boolean;
  sound: boolean;
  system_tools: boolean;
}
export type PermissionKey = keyof Permissions;
/** Which account helpers' commands and files run as, as Rust's `RunAs` travels. */
export type RunAs = "person" | "administrator" | "system";

export interface PairedHelper extends Permissions {
  id: string;
  name: string;
  by_password?: boolean;
  added: number;
}

/** What DeskVNC Support says is set up, from `--status-json`. */
export interface SetupStatus {
  version: string;
  loginSupported: boolean;
  login: boolean;
  firewall: boolean;
  startsElevated: boolean;
  elevatedWanted: boolean;
  /** The service's SYSTEM copy answers, so a helper allowed every window reaches all of them. Absent from Support before 0.38. */
  everyWindow?: boolean;
  autostart: "off" | "current" | "stale";
  autostartProgram: string | null;
  systemToolsPassword: boolean;
  systemToolsHelpers: string[];
  /** The service keeps answering helpers for this computer. Absent from older Support. */
  keepAnswering?: boolean;
  /** Which account helpers' commands and files run as. Absent from older Support. */
  runAs?: RunAs;
  /** An administrator agreed to full administrator rights for helpers' commands, and whether the choice wants it. */
  toolsElevated?: boolean;
  toolsElevatedWanted?: boolean;
  /** Why the copy at the sign in screen should be set up again, in Support's words. */
  refresh: { title: string; detail: string; button: string } | null;
  program: string;
}

/** What DeskVNC did with the DeskVNC Support it carries. */
export interface SupportSync {
  state: "working" | "done";
  version: string | null;
  /** "DeskVNC Support X, updated with DeskVNC", or what is left to do. */
  summary: string;
  /** A copy needs an administrator once: Set up does it. */
  needsAdmin: boolean;
  /** Something did not work: try again. */
  failed: boolean;
}

export interface SupportView {
  displays: { id: number; name: string }[];
  display: number | null;
  screenPermission: boolean;
  inputPermission: boolean;
  status: string;
  error: boolean;
  sharing: boolean;
  connected: boolean;
  invitation: string | null;
  code: string | null;
  codeBusy: boolean;
  codesAvailable: boolean;
  codeMessage: string;
  codeService: string;
  pending: { name: string; peer: string; tools: boolean; clipboard: boolean } | null;
  /** The helper can take what this computer copies, and whether the person lets them now. */
  clipboardOffered: boolean;
  clipboard: boolean;
  /** Why the desktop's remembered permission leaves the clipboard out; Share again fixes it. */
  clipboardNote: string | null;
  soundAllowed: boolean;
  soundSending: boolean;
  helper: { name: string; peer: string; paired: boolean } | null;
  control: boolean;
  toolsOffered: boolean;
  tools: boolean;
  activity: string[];
  route: string | null;
  warning: string | null;
  network: NetworkProfile;
  networkLabel: string;
  networkError: string | null;
  unattended: {
    enabled: boolean;
    reachable: boolean;
    machineId: string;
    /** What a helper on a network that routes here can type instead of the ID. */
    addresses: string[];
    autostart: boolean;
    helpers: PairedHelper[];
    /** What each helper may do now, in a few words. */
    helperSummaries: { id: string; summary: string }[];
    hasPassword: boolean;
    minPassword: number;
    computer: Permissions;
    computerSummary: string;
    passwordPermissions: Permissions | null;
    passwordSummary: string;
    /** The list's lines, in the same words DeskVNC Support uses. */
    permissionList: { key: PermissionKey; label: string; detail: string }[];
    /** The line for running commands as the system account, on a helper's or the password's list. */
    systemRow: { key: PermissionKey; label: string; detail: string };
    /** The service keeps answering helpers for this computer. */
    keepAnswering: boolean;
    /** Which account helpers' commands and files run as. */
    runAs: RunAs;
    /** DeskVNC Support runs and answers for this computer instead of DeskVNC. */
    supportAnswers: boolean;
    supportInstalled: boolean;
    /** The installed DeskVNC Support is too old to be asked, and no newer copy runs. */
    supportTooOld: boolean;
    /** DeskVNC bringing the installed DeskVNC Support up to the copy it carries. */
    supportSync: SupportSync | null;

    setup: SetupStatus | null;
    setupBusy: boolean;
    /** Helpers the copy at the sign in screen still serves since before sign in or unlock. */
    signInSessions: { peer: string; name: string }[];
    /** What helpers ran as the system account there, newest last. */
    systemCommands: string[];
    /** The password predates the list of what it allows, and nobody chose yet. */
    passwordNotice: boolean;
    loginNoticeDismissed: boolean;
    message: string;
    error: boolean;
    /** Every helper connected unattended right now. */
    active: { id: number; name: string; control: boolean; tools: boolean; activity: string[] }[];
    /** A helper that is not paired asking to come in by this computer's ID. */
    ask: { name: string; peer: string; tools: boolean } | null;
  };
}

export const SUPPORT_EVENT = "support://state";
const CODE_SERVICE_KEY = "deskvnc.support.codeService";

/** The latest view, or null until Rust has answered. */
export function useSupport(): SupportView | null {
  const [view, setView] = useState<SupportView | null>(null);
  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;
    void safeListen<SupportView>(SUPPORT_EVENT, (next) => {
      if (alive) setView(next);
    }).then((fn) => {
      if (alive) unlisten = fn;
      else fn();
    });
    void safeInvoke<SupportView | null>("support_state", undefined, null).then((first) => {
      if (alive && first) setView((current) => current ?? first);
    });
    return () => {
      alive = false;
      unlisten?.();
    };
  }, []);
  return view;
}

export function rememberedCodeService(): string {
  try {
    return localStorage.getItem(CODE_SERVICE_KEY) ?? "";
  } catch {
    return "";
  }
}

export async function setCodeService(url: string): Promise<void> {
  await mustInvoke("support_set_code_service", { url });
  try {
    localStorage.setItem(CODE_SERVICE_KEY, url.trim());
  } catch {
    // Blocked storage: the setting lasts until DeskVNC quits.
  }
}

/** An ID shortened for display; Copy gives the whole one. */
export function shortId(id: string): string {
  return id.length > 16 ? `${id.slice(0, 8)}…${id.slice(-8)}` : id;
}

export const support = {
  share: () => mustInvoke("support_share"),
  stop: () => mustInvoke("support_stop"),
  fullInvitation: () => mustInvoke("support_full_invitation"),
  refreshDisplays: () => mustInvoke("support_refresh_displays"),
  setDisplay: (id: number) => mustInvoke("support_set_display", { id }),
  answer: (decision: "control" | "view" | "deny", allowTools: boolean, allowClipboard = false) =>
    mustInvoke("support_answer", { decision, allowTools, allowClipboard }),
  setClipboard: (allowed: boolean) => mustInvoke("support_set_clipboard", { allowed }),
  setSound: (allowed: boolean) => mustInvoke("support_set_sound", { allowed }),
  /** End, forget the desktop's remembered grant and share again (Wayland). */
  shareAgain: () => mustInvoke("support_share_again"),
  endSignInSession: (peer: string) => mustInvoke("support_end_sign_in_session", { peer }),
  dismissNotice: (which: "password" | "login") => mustInvoke("support_dismiss_notice", { which }),

  answerAsk: (decision: "control" | "view" | "deny", allowTools: boolean, pair: boolean) =>
    mustInvoke("support_answer_ask", { decision, allowTools, pair }),
  setControl: (allowed: boolean) => mustInvoke("support_set_control", { allowed }),
  setTools: (allowed: boolean) => mustInvoke("support_set_tools", { allowed }),
  pair: () => mustInvoke("support_pair"),
  setUnattended: (enabled: boolean) => mustInvoke("support_set_unattended", { enabled }),
  /** Windows only: whether the firewall lets helpers in by address. Null elsewhere. */
  directAllowed: () => mustInvoke<boolean | null>("support_direct_allowed"),
  /** Windows only: one administrator prompt to let helpers in by address. */
  allowDirect: () => mustInvoke("support_allow_direct"),
  setHelper: (id: string, control: boolean, tools: boolean) =>
    mustInvoke("support_set_helper", { id, control, tools }),
  removeHelper: (id: string) => mustInvoke("support_remove_helper", { id }),
  setPassword: (password: string | null) => mustInvoke("support_set_password", { password }),
  setAutostart: (enabled: boolean) => mustInvoke("support_set_autostart", { enabled }),
  setComputerPermissions: (permissions: Permissions) =>
    mustInvoke("support_set_computer_permissions", { permissions }),
  setHelperPermissions: (id: string, permissions: Permissions) =>
    mustInvoke("support_set_helper_permissions", { id, permissions }),
  setPasswordPermissions: (permissions: Permissions) =>
    mustInvoke("support_set_password_permissions", { permissions }),
  /** Ask DeskVNC Support what is set up; the answer arrives in the view. */
  setupStatus: () => mustInvoke("support_setup_status"),
  /**
   * Set up everything missing through DeskVNC Support, one administrator prompt.
   * `system` ("password" or a helper's key) with `on` also changes who may run
   * commands as the system account.
   */
  setUp: (system?: { who: string; on: boolean }) =>
    mustInvoke("support_set_up", system ? { system: system.who, on: system.on } : {}),
  /** Whether the service keeps answering, and which account helpers' commands run as. */
  setServiceChoices: (keepAnswering: boolean, runAs: RunAs) =>
    mustInvoke("support_set_service_choices", { keepAnswering, runAs }),
  /** Bring DeskVNC Support forward on its Permissions page. */
  openSupport: () => mustInvoke("support_open_support"),
  /** Bring the installed DeskVNC Support up to the copy DeskVNC carries, again. */
  syncInstalled: () => mustInvoke("support_sync_installed"),

  endUnattended: (id: number) => mustInvoke("support_end_unattended", { id }),
  stopUnattendedTools: (id: number) => mustInvoke("support_stop_unattended_tools", { id }),
  requestScreenPermission: () => mustInvoke("support_request_screen_permission"),
  openInputSettings: () => mustInvoke("support_open_input_settings"),
  saveNetwork: (profile: NetworkProfile) => mustInvoke("support_save_network", { profile }),
};
