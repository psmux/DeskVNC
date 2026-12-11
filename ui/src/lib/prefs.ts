/**
 * Webview-local preferences (`localStorage`), shared between the Preferences
 * screen that writes them and the code that acts on them.
 *
 * These are deliberately NOT the Rust-store settings in `useAppSetting`: those
 * exist because the backend has to consult them while building a connection.
 * Everything here is decided in the webview.
 *
 * Readers call [`readBoolPref`] at the moment they need the value rather than
 * holding it in React state. Preferences is its own window, so a cached copy
 * would need a cross-window change notification to stay honest; reading on use
 * means a toggle applies to the very next action with no plumbing at all.
 */

import { useEffect, useState } from "react";

const PREFIX = "deskvnc.pref.";

/** Send the local clipboard to the remote automatically (master switch). */
export const PREF_CLIPBOARD_AUTO = "clipboardAuto";
/** Push the local clipboard when the session window regains focus. */
export const PREF_CLIPBOARD_ON_FOCUS = "clipboardOnFocus";
/**
 * Scroll the remote desktop the way this computer scrolls. On by default: the
 * wheel delta the webview reports has already been through the OS, so passing
 * it straight to the remote is what makes the gesture agree with every local
 * window. Off reverses it, for anyone who wants the remote to go the other way.
 */
export const PREF_NATURAL_SCROLL = "naturalScroll";
/**
 * Keys type what they type on THIS keyboard's layout, rather than what the
 * remote machine's layout assigns to the same physical key. Off by default:
 * scancode mode is what makes remote shortcuts and games behave, and the two
 * only disagree when the machines' layouts differ.
 */
export const PREF_MATCH_LOCAL_LAYOUT = "matchLocalKeyboardLayout";
/**
 * Type text that dictation and automation tools insert (rather than press
 * keys for) into the remote desktop. Dead keys and CJK input methods are NOT
 * behind this switch: those are the user physically typing.
 */
export const PREF_FORWARD_INSERTED_TEXT = "forwardInsertedText";
/**
 * Type the clipboard on the remote when a paste happens locally in a session:
 * a Cmd+V that pass-through leaves to macOS, or Edit ▸ Paste. This is how
 * dictation tools that paste (Wispr Flow) reach the remote desktop. Off, the
 * paste is cancelled and nothing is sent.
 */
export const PREF_TYPE_LOCAL_PASTE = "typeLocalPaste";
/**
 * Push the local clipboard to the remote right before a forwarded paste
 * chord, so Cmd/Ctrl+V pastes what the clipboard holds at that moment.
 */
export const PREF_CLIPBOARD_ON_PASTE = "clipboardOnPaste";
/**
 * Ignore pinch-to-zoom in a session. The gesture is easy to trigger by
 * accident mid-scroll on a trackpad, and rescaling the view is rarely what
 * was meant; the toolbar's zoom controls still work while it is on.
 */
export const PREF_ZOOM_LOCKED = "zoomLocked";
/**
 * Scroll the view when the pointer reaches an edge, for a desktop larger
 * than the window. On by default, because without it the part of the screen
 * past the edge cannot be reached at all; off for anyone who finds the view
 * moving under them distracting. Space-drag panning works either way.
 */
export const PREF_EDGE_PAN = "edgePan";
/**
 * Scrollbars along the right and bottom of a session whose desktop is bigger
 * than the window: 1:1, zoomed in, or a row of monitors served as one wide
 * picture (issue #139). On by default; off for anyone who would rather pan.
 */
export const PREF_SCROLLBARS = "scrollbars";
/**
 * Take the floating toolbar out of the session view altogether.
 *
 * Everything it offers is also on the View and Session menus, which is what
 * makes switching it off a real choice rather than a loss: some people would
 * rather have nothing at all over the remote desktop, and a bar that fades to
 * a chevron still leaves the chevron. Off by default.
 */
export const PREF_HIDE_TOOLBAR = "hideToolbar";
/**
 * Unmute a Boundary support session's sound as soon as its computer offers
 * it. Off by default: every session starts muted, and while muted the
 * computer captures and sends no sound at all. The toolbar mutes or unmutes
 * one session either way, and that is not remembered for the computer.
 */
export const PREF_BOUNDARY_SOUND = "boundarySound";
/**
 * Take the agent counts out of the activity strip.
 *
 * Off by default, so the counts show wherever there is a plane to count: a
 * number of remote machines being driven by something other than the person
 * watching is not a thing to make somebody go looking for. With the plane
 * switched off there is no strip and this preference decides nothing.
 *
 * The strip is not the only way back: this switch lives in Preferences, which
 * is where it stays reachable after the counts are gone.
 */
export const PREF_HIDE_AGENT_STATUS = "hideAgentStatus";

/**
 * Keep the tab strip and the agent activity strip while a session is in full
 * screen (issue #104). Off by default: full screen shows the remote desktop
 * and the floating toolbar, and the tabs come back at the top edge. See
 * `lib/fullscreen`.
 */
export const PREF_FULLSCREEN_SHOW_CHROME = "fullscreenShowChrome";

/**
 * Keep the agent activity strip to a single line, with a small chip per driven
 * machine in place of the cards.
 *
 * Either way the strip keeps one height whether or not an agent is driving.
 * That matters because the strip takes its height from the panes, and with
 * "resize remote to fit" a pane that changed height resized the remote desktop
 * between an agent's screenshot and its click (issue #52). This switch only
 * picks which of the two fixed heights it keeps.
 *
 * ON by default, so read it with a fallback of `true`. The one line strip is
 * about the height the old idle strip was, so it changes almost nothing for a
 * person with agents turned on, and the cards are the opt in. Preferences
 * shows it inverted, as "Show a card for each machine an agent drives". A
 * value somebody already stored keeps meaning what they chose.
 */
export const PREF_COMPACT_AGENT_ROW = "compactAgentRow";

/**
 * Listen for computers advertising VNC or Boundary over mDNS (Bonjour) while
 * the library is open. On by default, read with a fallback of `true`.
 *
 * This one stays on because it is not a scan: it sends the same small
 * multicast questions every Mac and printer on a network already sends, to
 * the local multicast group only, and opens no connection to anyone. The
 * Preferences switch existed before anything read it; the library now does.
 */
export const PREF_MDNS = "mdnsEnabled";

/**
 * Show what a network scan sends, and ask, before a scan starts (#134).
 *
 * On by default, read with a fallback of `true`. A scan touches every address
 * on the network and network monitoring reports it as a port scan, so the
 * person sees that once before the first one. Ticking "Don't ask again" in
 * that dialog stores false here; Preferences turns it back on.
 */
export const PREF_ASK_BEFORE_SCAN = "askBeforeScan";

/**
 * Fired on `window` when a boolean preference is written in THIS window.
 *
 * Preferences and the shell chrome share a window here, so a switch flipped in
 * one has to reach the other without a reload. Readers that want to follow a
 * preference live listen for this and re-read; readers that only need the
 * value at the moment they act, which is most of them, carry on calling
 * [`readBoolPref`] and ignore it entirely. `detail` carries the key so a
 * listener can drop the events that are not about it.
 */
export const PREF_CHANGED_EVENT = "deskvnc://pref-changed";

export interface PrefChanged {
  key: string;
  value: boolean;
}

export function prefStorageKey(key: string): string {
  return `${PREFIX}${key}`;
}

/**
 * Read a boolean preference, falling back to `fallback` when it has never been
 * set (or when storage is unavailable, as in a locked-down webview).
 */
export function readBoolPref(key: string, fallback: boolean): boolean {
  try {
    const raw = localStorage.getItem(prefStorageKey(key));
    return raw === null ? fallback : raw === "1";
  } catch {
    return fallback;
  }
}

export function writeBoolPref(key: string, value: boolean): void {
  try {
    localStorage.setItem(prefStorageKey(key), value ? "1" : "0");
  } catch {
    /* storage unavailable; the preference simply does not persist */
  }
  // Outside the try above on purpose: a webview that refuses storage still has
  // the value for as long as this window lives, and a listener that acts on it
  // should get the same answer either way.
  try {
    window.dispatchEvent(
      new CustomEvent<PrefChanged>(PREF_CHANGED_EVENT, { detail: { key, value } }),
    );
  } catch {
    /* no DOM (a unit test); nothing is listening in that case either */
  }
}

/**
 * A preference read on mount and then followed.
 *
 * Most of this file is read on use. This is for chrome that is already on
 * screen when the switch is flipped: Preferences shares the window with it, so
 * it has to change under the person who changed it. `PREF_CHANGED_EVENT` is
 * that push and it is window local, which is all this needs.
 */
export function useLivePref(key: string, fallback: boolean): boolean {
  const [value, setValue] = useState(() => readBoolPref(key, fallback));
  useEffect(() => {
    const onChange = (e: Event): void => {
      const detail = (e as CustomEvent<PrefChanged>).detail;
      if (detail?.key === key) setValue(detail.value);
    };
    window.addEventListener(PREF_CHANGED_EVENT, onChange);
    return () => window.removeEventListener(PREF_CHANGED_EVENT, onChange);
  }, [key]);
  return value;
}
