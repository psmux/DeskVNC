/**
 * How the computer's screen is fitted to the phone: the words for each
 * choice, and reading a stored value back. The math is in input/viewport.ts.
 *
 * Fit is what the app always did. People asked for the others: a wide
 * desktop on a phone is small, and some would rather fill the phone, give
 * up the desktop's shape, or see its pixels as they are.
 */
import type { ScreenFit } from "./input/viewport";

export type { ScreenFit };

export const SCREEN_FITS: { value: ScreenFit; label: string; text: string; back: string }[] = [
  { value: "fit", label: "Fit", text: "The whole screen, in its own shape", back: "Show the whole screen" },
  { value: "width", label: "Fill width", text: "As wide as the phone, drag for the rest", back: "Back to fill width" },
  { value: "stretch", label: "Stretch", text: "Fills the phone, shapes get squashed", back: "Show the whole screen" },
  { value: "original", label: "Original", text: "One computer pixel to one phone pixel", back: "Back to original size" },
];

export const DEFAULT_SCREEN_FIT: ScreenFit = "fit";

/** A stored value back into a screen fit; anything odd gives the default. */
export function sanitizeScreenFit(raw: unknown): ScreenFit {
  return SCREEN_FITS.some((f) => f.value === raw) ? (raw as ScreenFit) : DEFAULT_SCREEN_FIT;
}

/** What the button that undoes a zoom says. */
export function backWords(fit: unknown): string {
  const f = sanitizeScreenFit(fit);
  return SCREEN_FITS.find((x) => x.value === f)?.back ?? "Show the whole screen";
}
