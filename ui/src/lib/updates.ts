/**
 * Updates from GitHub Releases: the shape of what Rust reports
 * (`src-tauri/src/commands/updates.rs`) and the choices the Updates pane
 * makes from it. The pane only draws; what to say and where to link is
 * decided here, where it can be tested without a window.
 *
 * Nothing is downloaded or installed by the app. A new release is announced,
 * and people get it from its page on GitHub.
 */
import { t } from "../i18n";
import { safeInvoke, safeListen } from "./tauri";

export const UPDATE_STATUS_EVENT = "update://status";
export const UPDATE_AVAILABLE_EVENT = "update://available";
export const AUTO_CHECK_KEY = "update_auto_check";

export interface UpdateError {
  kind: "offline" | "rateLimited" | "http" | "invalid";
  detail: string;
  resetAt: number | null;
}

export interface UpdateStatus {
  currentVersion: string;
  autoCheck: boolean;
  checking: boolean;
  /** Unix seconds. */
  checkedAt: number | null;
  latest: {
    version: string;
    /** The release page on GitHub, where the downloads are. */
    notesUrl: string;
    publishedAt: string | null;
  } | null;
  updateAvailable: boolean;
  error: UpdateError | null;
  releasesPage: string;
}

export function readUpdateStatus(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_status", undefined, null);
}

export function checkForUpdates(): Promise<UpdateStatus | null> {
  return safeInvoke<UpdateStatus | null>("update_check", undefined, null);
}

export function onUpdateStatus(handler: (s: UpdateStatus) => void): Promise<() => void> {
  return safeListen<UpdateStatus>(UPDATE_STATUS_EVENT, handler);
}

export function onUpdateAvailable(
  handler: (e: { version: string; notesUrl: string }) => void,
): Promise<() => void> {
  return safeListen<{ version: string; notesUrl: string }>(UPDATE_AVAILABLE_EVENT, handler);
}

/** What the pane says about the state: a check running, a failure, then what the last check found. */
export function headline(s: UpdateStatus): string {
  if (s.checking) return t("Checking for updates");
  if (s.error) return errorLine(s.error);
  if (s.updateAvailable && s.latest) {
    return t("Version {version} is available. Download it from the release page on GitHub.", {
      version: s.latest.version,
    });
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
    default:
      return t("The update check did not work. Try again later.");
  }
}

/**
 * The page the release button opens: the new release when there is one,
 * otherwise the list of releases.
 */
export function releasePage(s: UpdateStatus): string {
  return s.updateAvailable && s.latest ? s.latest.notesUrl : s.releasesPage;
}
