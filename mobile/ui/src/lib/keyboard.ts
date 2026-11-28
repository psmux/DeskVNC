/**
 * Keep the field being typed in above the phone keyboard.
 *
 * The keyboard takes the bottom half of the screen. On Android MainActivity
 * shrinks the WebView for it, on iOS the visual viewport shrinks; either way
 * a field near the bottom (a sign in sheet's password, its Sign in button
 * under it) can end up behind the keyboard until something scrolls it into
 * view. This does, once the keyboard has finished opening.
 *
 * The session screen's hidden typing field is left alone: it is meant to sit
 * off screen, and scrolling to it would move the desktop.
 */

/** Fields that bring up a keyboard, and are not the session's hidden one. */
export function wantsKeyboardRoom(el: Element | null): el is HTMLElement {
  if (!el || !(el instanceof HTMLElement)) return false;
  if (el.closest(".dv-session") && el.classList.contains("dv-s-hidden-input")) return false;
  if (el instanceof HTMLTextAreaElement) return !el.readOnly;
  if (el instanceof HTMLInputElement) {
    if (el.readOnly || el.disabled) return false;
    return !["button", "checkbox", "radio", "range", "submit", "reset", "file", "color", "hidden", "image"].includes(el.type);
  }
  return el.isContentEditable === true;
}

/**
 * Below this much visible height, with a field being typed in (a phone held
 * sideways with the keyboard up), a screen with a fixed header and footer
 * leaves no room between them for the field. Such screens mark themselves
 * `dv-kb-flow` and then scroll as one piece (index.css).
 */
export const SHORT_VIEW = 360;

/**
 * How close together a blur of a field and a turn of the phone must come to
 * count as the turn taking the focus. A slow phone takes seconds to turn.
 */
export const TURN_MS = 4000;

export function keyboardLeavesLittleRoom(focused: Element | null, visibleHeight: number): boolean {
  return wantsKeyboardRoom(focused) && visibleHeight < SHORT_VIEW;
}

/** Scroll the focused field into the middle of what is left, and again as the keyboard settles. */
export function installKeyboardRoom(win: Window = window): () => void {
  let timers: ReturnType<typeof setTimeout>[] = [];
  const short = (): void => {
    const h = win.visualViewport ? win.visualViewport.height : win.innerHeight;
    win.document.documentElement.classList.toggle("kb-short", keyboardLeavesLittleRoom(win.document.activeElement, h));
  };
  const reveal = (): void => {
    short();
    const el = win.document.activeElement;
    if (!wantsKeyboardRoom(el)) return;
    el.scrollIntoView({ block: "center", behavior: "smooth" });
    // Bring the form's submit button along when there is room for it.
    const submit = el.closest("form")?.querySelector<HTMLElement>('button[type="submit"]');
    if (submit) {
      const r = submit.getBoundingClientRect();
      const bottom = win.visualViewport ? win.visualViewport.height + win.visualViewport.offsetTop : win.innerHeight;
      const top = el.getBoundingClientRect().top;
      if (r.bottom > bottom && r.bottom - top < bottom * 0.8) submit.scrollIntoView({ block: "end", behavior: "smooth" });
    }
  };
  const onFocus = (e: FocusEvent): void => {
    short();
    if (!wantsKeyboardRoom(e.target as Element)) return;
    timers.forEach(clearTimeout);
    // The keyboard animates in over about a quarter of a second.
    timers = [setTimeout(reveal, 120), setTimeout(reveal, 400)];
  };
  // A turn of the phone resizes the page several times while the sheet or
  // screen under the field is still being laid out, and a smooth scroll
  // started then is cut short: the sign in sheet held sideways stayed
  // scrolled to its title with the password field under the keyboard. Look
  // again once things have settled, as after a focus.
  const onResize = (): void => {
    if (win.innerWidth !== width) {
      width = win.innerWidth;
      turnedAt = Date.now();
      refocus();
    }
    reveal();
    timers.forEach(clearTimeout);
    timers = [setTimeout(reveal, 150), setTimeout(reveal, 500), setTimeout(reveal, 1000)];
  };
  // Turning the phone with the keyboard up, Android's WebView can drop the
  // field's focus while the keyboard stays on screen, and the field was then
  // not scrolled into the strip left above it. A field that lost its focus
  // to nothing around a turn gets it back.
  let width = win.innerWidth;
  let turnedAt = -Infinity;
  let lost: { el: HTMLElement; at: number } | null = null;
  const refocus = (): void => {
    if (!lost || !lost.el.isConnected) return;
    const a = win.document.activeElement;
    if (a && a !== win.document.body) return;
    const now = Date.now();
    if (now - lost.at > TURN_MS || now - turnedAt > TURN_MS) return;
    const el = lost.el;
    lost = null;
    el.focus({ preventScroll: true });
  };
  const onBlur = (e: FocusEvent): void => {
    // Focus moves on after focusout; look once it has landed.
    setTimeout(short, 0);
    if (wantsKeyboardRoom(e.target as Element)) {
      lost = { el: e.target as HTMLElement, at: Date.now() };
      for (const ms of [700, 2000, 3500]) setTimeout(refocus, ms);
    }
  };
  win.document.addEventListener("focusin", onFocus);
  win.document.addEventListener("focusout", onBlur);
  win.addEventListener("resize", onResize);
  win.visualViewport?.addEventListener("resize", onResize);
  return () => {
    timers.forEach(clearTimeout);
    win.document.removeEventListener("focusin", onFocus);
    win.document.removeEventListener("focusout", onBlur);
    win.document.documentElement.classList.remove("kb-short");
    win.removeEventListener("resize", onResize);
    win.visualViewport?.removeEventListener("resize", onResize);
  };
}
