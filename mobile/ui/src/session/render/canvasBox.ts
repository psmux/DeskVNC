/**
 * The canvas's size on screen and the size of its pixels behind it.
 *
 * The canvas used to be sized by CSS, 100% of the stage, and its backing
 * store (canvas.width and height) set later, when the ResizeObserver came
 * round to it. In between, the browser scales the old picture to the new
 * box, one way across and another way down. When the phone keyboard closes
 * the stage grows by the keyboard's height in one go, and the remote screen
 * showed stretched tall until the next measure and draw, for a second or
 * more on a busy phone.
 *
 * Now the canvas has no size of its own in CSS. Both sizes are set here,
 * together, from one measure of the stage, so the box and the pixels always
 * have the same shape. If the stage grows before the next measure, the
 * picture stays as it was and the new space is black for that moment.
 */

/** The bits of a canvas this touches, so a test can pass a plain object. */
export interface CanvasLike {
  width: number;
  height: number;
  style: { width: string; height: string };
}

export interface CanvasBox {
  /** Backing store, device pixels. */
  storeW: number;
  storeH: number;
  /** Box on screen, CSS pixels: the store at the page's pixel ratio. */
  cssW: number;
  cssH: number;
}

/** The box and store for a stage of `w` by `h` CSS pixels. */
export function canvasBox(w: number, h: number, dpr: number): CanvasBox {
  const d = dpr > 0 && Number.isFinite(dpr) ? dpr : 1;
  const storeW = Math.max(1, Math.round(Math.max(0, w) * d));
  const storeH = Math.max(1, Math.round(Math.max(0, h) * d));
  return { storeW, storeH, cssW: storeW / d, cssH: storeH / d };
}

/**
 * Size the canvas for the stage: store and box in one go. Returns whether
 * anything changed (setting the store clears the picture, so the caller
 * draws again straight away).
 */
export function fitCanvas(canvas: CanvasLike, w: number, h: number, dpr: number): boolean {
  const b = canvasBox(w, h, dpr);
  const cw = `${b.cssW}px`;
  const ch = `${b.cssH}px`;
  let changed = false;
  if (canvas.width !== b.storeW || canvas.height !== b.storeH) {
    canvas.width = b.storeW;
    canvas.height = b.storeH;
    changed = true;
  }
  if (canvas.style.width !== cw || canvas.style.height !== ch) {
    canvas.style.width = cw;
    canvas.style.height = ch;
    changed = true;
  }
  return changed;
}
