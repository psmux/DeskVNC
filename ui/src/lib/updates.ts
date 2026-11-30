/**
 * Updates from GitHub Releases: the shape of what Rust reports
 * (`src-tauri/src/commands/updates.rs`) and the choices the Updates pane
 * makes from it. The pane only draws; what to say and which buttons to show
 * is decided here, where it can be tested without a window.
 */
import { t } from "../i18n";
import { safeInvoke, safeListen } from "./tauri";

export const UPDATE_STATUS_EVENT = "update://status";
export const UPDATE_AVAILABLE_EVENT = "update://available";
export const AUTO_CHECK_KEY = "update_auto_check";
export const AUTO_INSTALL_KEY = "update_auto_install";
/** Fired on `window` to open Preferences at Updates and check straight away. */
export const OPEN_UPDATES = "deskvnc:open-updates";

export type UpdateSupport = "nsis" | "windowsOther" | "otherPlatform";

export interface UpdateError {
  kind: "offline" | "rateLimited" | "http" | "invalid" | "missingAssets" | "verify" | "install";
  detail: string;
  resetAt: number | null;
}

export interface UpdateStatus {
  currentVersion: string;
  support: UpdateSupport;
  installBlocker: string | null;
  canInstall: boolean;
  autoCheck: boolean;
  autoInstall: boolean;
  checking: boolean;
  downloading: { received: number; total: number | null } | null;
  /** Unix seconds. */
  checkedAt: number | null;
  latest: {
    version: string;
    notesUrl: string;
    publishedAt: string | null;
    installerAttached: boolean;
  } | null;
  updateAvailable: boolean;
  pending: { version: string; notesUrl: string } | null;
  outcome: { installed: string | null; failed: string | null };
  error: UpdateError | null;
  releasesPage: string;
}

export function readUpdateStatus(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_status", undefined, null);
}

export function checkForUpdates(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_check", undefined, null);
}

export function downloadUpdate(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_download", undefined, null);
}

export function discardUpdate(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_discard", undefined, null);
}

/** Quits the app; the installer starts it again. */
export function restartToUpdate(): Promise<null> {
  return safeInvoke<null>("update_restart", undefined, null);
}

export function onUpdateStatus(handler: (s: UpdateStatus) => void): Promise<() => void> {
  return safeListen<UpdateStatus>(UPDATE_STATUS_EVENT, handler);
}

export function onUpdateAvailable(
  handler: (e: { version: string; notesUrl: string }) => void,
): Promise<() => void> {
  return safeListen<{ version: string; notesUrl: string }>(UPDATE_AVAILABLE_EVENT, handler);
}

/**
 * What the pane says about the state, most pressing first: a download in
 * progress, an install waiting, a failure, then what the last check found.
 */
export function headline(s: UpdateStatus): string {
  if (s.downloading) {
    const { received, total } = s.downloading;
    const version = s.latest?.version ?? "";
    if (total && total > 0) {
      const percent = Math.min(100, Math.floor((received / total) * 100));
      return t("Downloading version {version}: {percent}%", { version, percent });
    }
    return t("Downloading version {version}", { version });
  }
  if (s.checking) return t("Checking for updates");
  if (s.pending) {
    return t(
      "Version {version} is downloaded and verified. It will be installed when you quit DeskVNCViewer, or the next time it starts.",
      { version: s.pending.version },
    );
  }
  if (s.error) return errorLine(s.error);
  if (s.updateAvailable && s.latest) {
    return t("Version {version} is available.", { version: s.latest.version });
  }
  if (s.checkedAt !== null) return t("You have the newest version.");
  return t("Not checked yet.");
}

export function errorLine(e: UpdateError): string {
  switch (e.kind) {
    case "offline":
      return t("GitHub could not be reached. Check the connection and try again.");
    case "rateLimited":
      return t("GitHub is limiting requests from this network for now. Try again in an hour.");
    case "missingAssets":
      return t("The new release is missing its installer or checksums, so it can not be installed from here. Download it from the release page instead.");
    case "verify":
      return t("The downloaded installer did not pass its checks, so it was deleted and nothing was installed.");
    case "install":
      return t("The update could not be installed. Download it from the release page instead.");
    default:
      return t("The update check did not work. Try again later.");
  }
}

/** What the person can do from here. */
export interface Actions {
  /** Download and verify, to install at the next quit or start. */
  download: boolean;
  /** Quit, install and start again. */
  restart: boolean;
  /** Drop the waiting installer. */
  discard: boolean;
  /** Link to the release notes. */
  notes: string | null;
  /** This install updates some other way; say how. */
  elsewhere: string | null;
}

export function actions(s: UpdateStatus): Actions {
  const busy = s.checking || s.downloading !== null;
  const notes = s.pending?.notesUrl ?? (s.updateAvailable ? (s.latest?.notesUrl ?? null) : null);
  const installable = s.canInstall && s.updateAvailable && (s.latest?.installerAttached ?? false);
  return {
    download: !busy && installable && s.pending === null,
    restart: !busy && s.pending !== null,
    discard: !busy && s.pending !== null,
    notes,
    elsewhere: s.updateAvailable && !installable && s.pending === null ? elsewhereLine(s) : null,
  };
}

/** How this install gets the new version, when it is not from here. */
export function elsewhereLine(s: UpdateStatus): string {
  if (s.support === "otherPlatform") {
    return t("Update the way you installed it: download it from the release page, or use Homebrew, your package manager, the AppImage or the AUR.");
  }
  if (s.support === "windowsOther") {
    return t("This copy was not installed with the setup program, so it can not update itself. Download the new version from the release page.");
  }
  if (s.installBlocker !== null) {
    return t("This build is not signed, so it can not check an installer's signature. Download the new version from the release page.");
  }
  return t("Download the new version from the release page.");
}

/** Whether the automatic install switch means anything on this install. */
export function offersAutoInstall(s: UpdateStatus): boolean {
  return s.canInstall;
}

/** A line about the last install, worth showing after it happened. */
export function outcomeLine(s: UpdateStatus): string | null {
  if (s.outcome.installed && s.outcome.installed === s.currentVersion) {
    return t("Updated to version {version}.", { version: s.outcome.installed });
  }
  if (s.outcome.failed && !s.pending) {
    return t(
      "The update to version {version} did not install, so it was dropped. Download it from the release page instead.",
      { version: s.outcome.failed },
    );
  }
  return null;
}
