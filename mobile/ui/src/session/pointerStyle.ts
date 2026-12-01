/**
 * How the pointer looks in trackpad mode.
 *
 * The ring is what the app always drew: a soft 44 pixel circle round the
 * pointer so a finger can see where it is. Some people find it in the way,
 * so there are a few others, and one with no marker at all.
 */
export type PointerStyle = "ring" | "dot" | "none" | "bold";

export const POINTER_STYLES: { value: PointerStyle; label: string; text: string }[] = [
  { value: "ring", label: "Ring", text: "A soft circle round the pointer" },
  { value: "dot", label: "Dot", text: "A small dot on the pointer's tip" },
  { value: "none", label: "None", text: "Just the pointer, nothing round it" },
  { value: "bold", label: "Bold", text: "A big black and white ring, easy to spot" },
];

export const DEFAULT_POINTER_STYLE: PointerStyle = "ring";

/** A stored value back into a style; anything odd gives the default. */
export function sanitizePointerStyle(raw: unknown): PointerStyle {
  return POINTER_STYLES.some((s) => s.value === raw) ? (raw as PointerStyle) : DEFAULT_POINTER_STYLE;
}

export interface PointerLook {
  /** The marker drawn round the pointer, or null for none. */
  marker: Exclude<PointerStyle, "none"> | null;
  /** Draw the app's own arrow. The computer's own pointer shape, when it
   *  sends one, is drawn into the picture and needs no arrow. */
  arrow: boolean;
}

/** What to draw over the picture. Direct touch draws neither: the finger is the pointer. */
export function pointerLook(style: unknown, mode: "trackpad" | "direct", hasCursorShape: boolean): PointerLook {
  if (mode !== "trackpad") return { marker: null, arrow: false };
  const s = sanitizePointerStyle(style);
  return { marker: s === "none" ? null : s, arrow: !hasCursorShape };
}
