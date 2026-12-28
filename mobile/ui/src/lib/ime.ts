/**
 * Whether the phone keyboard is on screen, as Android itself says it.
 *
 * The page can work it out from its own height, and does on iOS and until
 * Android has said something. That misses a keyboard that floats or takes
 * little room, and a missed close is what lets the keyboard pop up again: the
 * typing field keeps its focus, and Android's WebView shows the keyboard on
 * the next tap. MainActivity calls window.__deskvncIme() on every change.
 */

/** Turning the phone can take the keyboard down and straight up again. */
export const IME_SETTLE_MS = 300;

let up: boolean | null = null;
let timer: ReturnType<typeof setTimeout> | undefined;
const listeners = new Set<() => void>();

/** True or false as Android last said, null when it never has. */
export function nativeImeUp(): boolean | null {
  return up;
}

export function onNativeIme(fn: () => void): () => void {
  listeners.add(fn);
  return () => void listeners.delete(fn);
}

function set(next: boolean): void {
  up = next;
  for (const fn of [...listeners]) fn();
}

export function installIme(win: { __deskvncIme?: (up: boolean) => void } = window as never): void {
  win.__deskvncIme = (next) => {
    clearTimeout(timer);
    if (next) set(true);
    else timer = setTimeout(() => set(false), IME_SETTLE_MS);
  };
}
