/**
 * Full screen in the tabbed window (issue #104).
 *
 * Full screen itself is the window's: native full screen through Tauri (see
 * `toggleFullscreen` in `screens/Session.tsx` and `windows.rs`), or the
 * browser's own in the dev build. What this file adds is what the shell does
 * about it. A session in full screen should show the remote desktop and
 * nothing else, so with a session in front the tab strip and the agent
 * activity strip at the bottom step aside, and a lone pane drops the header it
 * only keeps for the agent plane. The floating session toolbar stays, because
 * it holds the way back out.
 *
 * The tabs come back for a moment when the pointer reaches the top edge of the
 * window, or from the toolbar's Show tabs button. They come back drawn over
 * the desktop rather than pushing it down, so the remote desktop is never
 * resized just because somebody looked at their tabs.
 *
 * The library in front is not a session, so it keeps its chrome: that is the
 * screen a person goes to in order to find their way around.
 */
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { inTauri, safeInvoke } from "./tauri";

/** How the tab strip is drawn. */
export type StripMode = "inline" | "overlay" | "hidden";

export interface ShellChrome {
  strip: StripMode;
  /** The agent activity strip along the bottom. */
  wall: boolean;
  /** Whether the shell's chrome is out of the way right now. */
  hidden: boolean;
}

/**
 * What the shell shows, from the four things that decide it.
 *
 * `keepChrome` is the Preferences switch "In full screen, show tabs and status
 * bar". `revealed` is the top edge or the toolbar button asking for the tabs.
 */
export function shellChrome(opts: {
  fullscreen: boolean;
  libraryInFront: boolean;
  keepChrome: boolean;
  revealed: boolean;
}): ShellChrome {
  if (!opts.fullscreen || opts.libraryInFront || opts.keepChrome) {
    return { strip: "inline", wall: true, hidden: false };
  }
  return { strip: opts.revealed ? "overlay" : "hidden", wall: false, hidden: true };
}

/** Within this many pixels of the top of the window counts as the top edge. */
export const TOP_EDGE_PX = 2;
/** How long the tabs stay after the pointer leaves them, or nobody comes. */
export const REVEAL_MS = 2500;

/** Fired on `window` by the toolbar's Show tabs button. */
export const REVEAL_TABS_EVENT = "deskvnc://reveal-tabs";
/**
 * Fired on `window` after the shell changes `--session-inset-top`.
 *
 * The toolbar only measured the inset on a resize. Going full screen is a
 * resize, but the shell changes the inset a render later, so the toolbar read
 * the old value and stayed parked under a tab strip that was gone.
 */
export const SESSION_INSET_EVENT = "deskvnc://session-inset";

export function revealTabs(): void {
  window.dispatchEvent(new Event(REVEAL_TABS_EVENT));
}

// Whether the shell's chrome is hidden, for the parts of the window that are
// not below the shell in the tree: the toolbar's Show tabs button, and the
// pane header of a lone pane. A session in a window of its own never sets it,
// which is right, since that window has no tabs to show.
let chromeHidden = false;
const listeners = new Set<() => void>();

export function setChromeHidden(value: boolean): void {
  if (chromeHidden === value) return;
  chromeHidden = value;
  for (const l of listeners) l();
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function useChromeHidden(): boolean {
  return useSyncExternalStore(
    subscribe,
    () => chromeHidden,
    () => false,
  );
}

async function readFullscreen(): Promise<boolean> {
  if (inTauri()) {
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      return await getCurrentWindow().isFullscreen();
    } catch {
      /* fall through to the page's own answer */
    }
  }
  return document.fullscreenElement != null;
}

/**
 * Is this window in full screen?
 *
 * Asked again on every resize, which is what entering or leaving full screen
 * looks like from inside the page whichever way it happened: the toolbar
 * button, the shortcut, the menu, or the green button and the menu bar on
 * macOS. macOS answers late while its animation runs, so a resize is asked
 * about twice.
 */
export function useWindowFullscreen(): boolean {
  const [fullscreen, setFullscreen] = useState(false);
  useEffect(() => {
    let alive = true;
    let later: ReturnType<typeof setTimeout> | undefined;
    const check = (): void => {
      void readFullscreen().then((v) => {
        if (alive) setFullscreen(v);
      });
    };
    const onChange = (): void => {
      check();
      clearTimeout(later);
      later = setTimeout(check, 400);
    };
    check();
    window.addEventListener("resize", onChange);
    document.addEventListener("fullscreenchange", onChange);
    return () => {
      alive = false;
      clearTimeout(later);
      window.removeEventListener("resize", onChange);
      document.removeEventListener("fullscreenchange", onChange);
    };
  }, []);
  return fullscreen;
}

/**
 * The tabs shown for a moment while full screen hides them.
 *
 * `armed` is whether there is anything to reveal. The pointer at the top edge,
 * or `revealTabs()`, shows them; they go `REVEAL_MS` after the pointer leaves
 * them, or after showing them if the pointer never arrives. `hold` and
 * `release` belong on the strip's pointer enter and leave.
 */
export function useTabReveal(armed: boolean): {
  revealed: boolean;
  hold: () => void;
  release: () => void;
  hide: () => void;
} {
  const [revealed, setRevealed] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const held = useRef(false);

  const hide = useCallback(() => {
    clearTimeout(timer.current);
    held.current = false;
    setRevealed(false);
  }, []);
  const release = useCallback(() => {
    held.current = false;
    clearTimeout(timer.current);
    timer.current = setTimeout(() => setRevealed(false), REVEAL_MS);
  }, []);
  const hold = useCallback(() => {
    held.current = true;
    clearTimeout(timer.current);
  }, []);
  const reveal = useCallback(() => {
    setRevealed(true);
    if (!held.current) release();
  }, [release]);

  useEffect(() => {
    if (!armed) {
      hide();
      return;
    }
    // Capture phase on `window`, so it hears the pointer before a session's
    // canvas does anything with it. It only ever looks.
    const onMove = (e: PointerEvent): void => {
      if (e.clientY <= TOP_EDGE_PX) reveal();
    };
    window.addEventListener("pointermove", onMove, true);
    window.addEventListener(REVEAL_TABS_EVENT, reveal);
    return () => {
      window.removeEventListener("pointermove", onMove, true);
      window.removeEventListener(REVEAL_TABS_EVENT, reveal);
    };
  }, [armed, reveal, hide]);

  useEffect(() => () => clearTimeout(timer.current), []);

  return { revealed, hold, release, hide };
}

/**
 * Whether the window should leave full screen now (issue #156).
 *
 * True on the render where the library comes to the front while the window is
 * in full screen: the session in front was closed or ended, or somebody
 * picked the library tab. On Windows and Linux full screen hides the menu bar
 * and the title bar, and the way out (the toolbar button and its shortcut)
 * belongs to the session, so the library would have been stuck filling the
 * screen with no way to leave it or close the window. A window put in full
 * screen with the library already in front is left alone: nothing changed
 * under the person who did that.
 */
export function leaveFullscreenNow(opts: {
  fullscreen: boolean;
  libraryWasInFront: boolean;
  libraryInFront: boolean;
}): boolean {
  return opts.fullscreen && opts.libraryInFront && !opts.libraryWasInFront;
}

async function leaveFullscreen(): Promise<void> {
  if (inTauri()) {
    // The backend also brings the menu bar back, which the webview cannot.
    const done = await safeInvoke<null | undefined>("leave_fullscreen", undefined, undefined);
    if (done !== undefined) return;
    try {
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      await getCurrentWindow().setFullscreen(false);
      return;
    } catch {
      /* fall through to the page's own full screen */
    }
  }
  if (document.fullscreenElement) await document.exitFullscreen().catch(() => undefined);
}

/** Leaves full screen when the library comes back to the front. */
export function useLeaveFullscreenForLibrary(fullscreen: boolean, libraryInFront: boolean): void {
  const was = useRef(libraryInFront);
  useEffect(() => {
    const libraryWasInFront = was.current;
    was.current = libraryInFront;
    if (leaveFullscreenNow({ fullscreen, libraryWasInFront, libraryInFront })) void leaveFullscreen();
  }, [fullscreen, libraryInFront]);
}
