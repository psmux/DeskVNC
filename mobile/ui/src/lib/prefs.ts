/**
 * Settings that live on this phone. Kept in localStorage because they are
 * conveniences: losing them only means the defaults come back.
 *
 * The session screen reads `touchMode` and `quality` from here as its
 * starting values (`usePrefs()` or `readPrefs()`).
 */
import { useSyncExternalStore } from "react";
import type { Quality } from "../api/contract";
import type { PointerStyle } from "../session/pointerStyle";
import type { ScreenFit } from "../session/screenFit";
import type { DisplayChoice } from "../session/displays";
import type { FullScreen, KeyBarShow } from "../session/chrome";

export type ThemeChoice = "system" | "light" | "dark";
export type TouchMode = "trackpad" | "direct";

export interface Prefs {
  theme: ThemeChoice;
  touchMode: TouchMode;
  quality: Quality;
  haptics: boolean;
  onboarded: boolean;
  helperName: string;
  showDemo: boolean;
  /** Save every computer connected to, if it is not on the list yet. */
  autoSave: boolean;
  /** The service picked last time at an address the quick field found
   *  several at, as `protocol:port` keyed by the address. */
  quickChoices: Record<string, string>;
  /** The display picked last on a Boundary computer with several, keyed by
   *  the saved computer's id (session/displays.ts). */
  displayChoices: Record<string, DisplayChoice>;
  /** Boundary never uses a relay or the address directory. */
  neverRelay: boolean;
  /** The round keyboard button on the session screen. */
  keyButton: boolean;
  /** Where that button sits: a side edge and a fraction of the free height
   *  (0 top, 1 bottom), so it survives turning and folding the phone. */
  keyButtonPos: { edge: "left" | "right"; y: number };
  /** What marks the pointer in trackpad mode (session/pointerStyle.ts). */
  pointerStyle: PointerStyle;
  /** How the computer's screen sits on the phone's (session/screenFit.ts). */
  screenFit: ScreenFit;
  /** When a session hides the status bar and navigation bar (session/chrome.ts). */
  fullScreen: FullScreen;
  /** When the row of extra keys shows (session/chrome.ts). */
  keyBar: KeyBarShow;
}

export const DEFAULT_PREFS: Prefs = {
  theme: "system",
  touchMode: "trackpad",
  quality: "auto",
  haptics: true,
  onboarded: false,
  helperName: "",
  showDemo: true,
  autoSave: true,
  quickChoices: {},
  displayChoices: {},
  neverRelay: false,
  keyButton: true,
  keyButtonPos: { edge: "right", y: 1 },
  pointerStyle: "ring",
  screenFit: "fit",
  fullScreen: "sideways",
  keyBar: "keyboard",
};

const KEY = "deskvnc.mobile.prefs";
let current: Prefs = load();
const listeners = new Set<() => void>();

function load(): Prefs {
  try {
    const raw = localStorage.getItem(KEY);
    if (raw) return { ...DEFAULT_PREFS, ...(JSON.parse(raw) as Partial<Prefs>) };
  } catch {
    // Blocked storage or a broken value: start from the defaults.
  }
  return { ...DEFAULT_PREFS };
}

export function readPrefs(): Prefs {
  return current;
}

export function setPrefs(patch: Partial<Prefs>): void {
  current = { ...current, ...patch };
  try {
    localStorage.setItem(KEY, JSON.stringify(current));
  } catch {
    // Not saved, but this run still uses the new value.
  }
  applyTheme(current.theme);
  listeners.forEach((fn) => fn());
}

/** What is remembered about a saved computer goes when the computer does. */
export function forgetDisplayChoice(hostId: string): void {
  const { [hostId]: gone, ...rest } = current.displayChoices ?? {};
  if (gone) setPrefs({ displayChoices: rest });
}

/** Call `fn` after every change to the settings. Returns the function that stops it. */
export function subscribePrefs(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

export function usePrefs(): Prefs {
  return useSyncExternalStore(subscribePrefs, readPrefs, readPrefs);
}

/** `system` removes the attribute so the media query decides. */
export function applyTheme(choice: ThemeChoice): void {
  if (typeof document === "undefined") return;
  const root = document.documentElement;
  if (choice === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", choice);
}
