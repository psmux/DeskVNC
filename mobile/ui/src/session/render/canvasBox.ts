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
 * together, so the box and the pixels always have the same shape.
 *
 * That alone was not enough on Android. A canvas that gets new pixels keeps
 * showing its last picture, scaled to the new box, until the GPU hands over
 * one drawn at the new size, and on a slow phone that took close to half a
 * second. So the canvas is made as tall as the stage can ever get at this
 * width (the screen's height, upright or sideways) and the stage clips it.
 * The keyboard opening or closing then changes nothing about the canvas,
 * only where the picture is drawn in it. Only a turn of the phone gives it
 * new pixels.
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

/**
 * How tall the stage can get at this width, in CSS pixels: the screen's
 * long side when the stage is no wider than its short side (upright), the
 * short side otherwise (sideways). Never less than the stage is now.
 */
export function stageReach(w: number, h: number, screenW: number, screenH: number): number {
  const long = Math.max(screenW, screenH);
  const short = Math.min(screenW, screenH);
  if (!(short > 0)) return h;
  return Math.max(h, w <= short + 1 ? long : short);
}

/**
 * The box and store for a stage of `w` by `h` CSS pixels, made `reach`
 * tall when the stage can grow that far.
 */
export function canvasBox(w: number, h: number, dpr: number, reach = h): CanvasBox {
  const d = dpr > 0 && Number.isFinite(dpr) ? dpr : 1;
  const tall = Math.max(h, Number.isFinite(reach) ? reach : h);
  const storeW = Math.max(1, Math.round(Math.max(0, w) * d));
  const storeH = Math.max(1, Math.round(Math.max(0, tall) * d));
  return { storeW, storeH, cssW: storeW / d, cssH: storeH / d };
}

/**
 * Size the canvas for the stage, `reach` tall: store and box in one go. Returns whether
 * anything changed (setting the store clears the picture, so the caller
 * draws again straight away).
 */
export function fitCanvas(canvas: CanvasLike, w: number, h: number, dpr: number, reach = h): boolean {
  const b = canvasBox(w, h, dpr, reach);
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
