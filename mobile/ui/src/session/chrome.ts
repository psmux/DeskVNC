/**
 * How much of the phone the session gives the computer's screen: whether
 * Android's status bar and navigation bar hide (full screen), whether the
 * row of extra keys shows, and when the session's own floating controls
 * shrink out of the way.
 *
 * People asked for both. Held sideways, the status bar took a strip off the
 * top of a screen that is short already, and the key bar showed whenever
 * the phone keyboard did, even with a keyboard that has its own Ctrl, Esc,
 * Tab and arrows. Both are settings now, in Settings and in the session's
 * Touch and screen sheet. The pure parts live here so they can be tested.
 */

/** When the session hides the system bars. */
export type FullScreen = "always" | "sideways" | "never";

/** When the row of extra keys shows. */
export type KeyBarShow = "keyboard" | "always" | "never";

export const FULL_SCREENS: { value: FullScreen; label: string; text: string }[] = [
  { value: "always", label: "Always", text: "The status bar and navigation bar hide during a session. Swipe in from an edge to see them" },
  { value: "sideways", label: "Sideways", text: "The bars hide while the phone is held sideways, where height is short" },
  { value: "never", label: "Never", text: "The status bar and navigation bar stay on screen" },
];

export const KEY_BAR_SHOWS: { value: KeyBarShow; label: string; text: string }[] = [
  { value: "keyboard", label: "With keyboard", text: "The extra keys sit above the phone keyboard while it is up" },
  { value: "always", label: "Always", text: "The extra keys stay at the bottom, keyboard or not" },
  { value: "never", label: "Never", text: "No extra keys unless you ask for them with Keys in the toolbar. Good with a keyboard that has its own Ctrl, Esc and arrows" },
];

export const DEFAULT_FULL_SCREEN: FullScreen = "sideways";
export const DEFAULT_KEY_BAR: KeyBarShow = "keyboard";

/** A stored value back into a full screen choice; anything odd gives the default. */
export function sanitizeFullScreen(raw: unknown): FullScreen {
  return FULL_SCREENS.some((f) => f.value === raw) ? (raw as FullScreen) : DEFAULT_FULL_SCREEN;
}

/** A stored value back into a key bar choice; anything odd gives the default. */
export function sanitizeKeyBar(raw: unknown): KeyBarShow {
  return KEY_BAR_SHOWS.some((k) => k.value === raw) ? (raw as KeyBarShow) : DEFAULT_KEY_BAR;
}

/**
 * Whether the phone is held sideways, from the screen's own size. Not from
 * the page's: with the keyboard up the page is short and wide on a small
 * phone held upright, and the bars would come and go with the keyboard.
 */
export function isSideways(screenW: number, screenH: number, pageW: number, pageH: number): boolean {
  if (screenW > 0 && screenH > 0 && screenW !== screenH) return screenW > screenH;
  return pageW > pageH;
}

/**
 * Whether the system bars should hide now. Only over the computer's screen:
 * the connecting screen, the sign in sheet and the error screen keep them,
 * as the rest of the app does.
 */
export function wantsFullScreen(choice: unknown, desktopShown: boolean, sideways: boolean): boolean {
  if (!desktopShown) return false;
  const c = sanitizeFullScreen(choice);
  return c === "always" || (c === "sideways" && sideways);
}

/** Whether Keys in the toolbar starts out on, for a choice. */
export function keysStartOn(choice: unknown): boolean {
  return sanitizeKeyBar(choice) === "always";
}

/**
 * Whether the key bar shows. `keysOn` is the toolbar's Keys button, which
 * shows the bar whatever the setting, so the keys are never out of reach;
 * the phone keyboard brings it up too unless the setting is Never.
 */
export function keyBarShown(choice: unknown, s: { desktopShown: boolean; keyboardOn: boolean; keysOn: boolean }): boolean {
  if (!s.desktopShown) return false;
  if (s.keysOn) return true;
  return s.keyboardOn && sanitizeKeyBar(choice) !== "never";
}

/** How long the toolbar pill shows the computer's name before it shrinks to a tab. */
export const QUIET_AFTER_MS = 4000;

/**
 * Whether the toolbar pill is quiet: shrunk to a small tab, with the
 * connection badge hidden unless the connection is not good. It is full
 * size while the toolbar is open and for a few seconds after anything of
 * the session's was last open (`settled` is false until then). With the
 * keyboard up and little height left it is always the tab, which used to
 * mean no way to the toolbar at all until the keyboard closed.
 */
export function toolbarQuiet(s: { open: boolean; settled: boolean; keyboardTight: boolean }): boolean {
  if (s.open) return false;
  return s.settled || s.keyboardTight;
}
