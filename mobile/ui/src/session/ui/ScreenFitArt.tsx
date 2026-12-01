/**
 * A small picture of each screen fit: a phone held sideways with the
 * computer's screen on it. Fixed colours, like PointerArt: it sits on both
 * the app's and the session's surfaces, light or dark.
 */
import type { ScreenFit } from "../screenFit";

/** The desktop as drawn on the phone, and a circle on it to show its shape. */
const DESKTOP: Record<ScreenFit, { x: number; y: number; w: number; h: number; rx: number; ry: number }> = {
  fit: { x: 9, y: 12, w: 22, h: 16, rx: 4, ry: 4 },
  width: { x: 4, y: 7, w: 32, h: 23, rx: 5.8, ry: 5.8 },
  stretch: { x: 4, y: 12, w: 32, h: 16, rx: 5.8, ry: 4 },
  original: { x: -4, y: 2, w: 48, h: 35, rx: 8.7, ry: 8.7 },
};

export function ScreenFitArt({ fit }: { fit: ScreenFit }) {
  const d = DESKTOP[fit];
  const id = `dv-fit-${fit}`;
  return (
    <svg viewBox="0 0 40 40" width="40" height="40" aria-hidden="true">
      <defs>
        <clipPath id={id}>
          <rect x="4" y="12" width="32" height="16" />
        </clipPath>
      </defs>
      <rect x="1" y="1" width="38" height="38" rx="8" fill="#5a6475" />
      <rect x="3" y="11" width="34" height="18" rx="2.5" fill="#111" stroke="#fff" strokeWidth="1" />
      <g clipPath={`url(#${id})`}>
        <rect x={d.x} y={d.y} width={d.w} height={d.h} fill="#2f6fe4" />
        <ellipse cx={d.x + d.w / 2} cy={d.y + d.h / 2} rx={d.rx} ry={d.ry} fill="none" stroke="#fff" strokeWidth="1.3" />
      </g>
    </svg>
  );
}
