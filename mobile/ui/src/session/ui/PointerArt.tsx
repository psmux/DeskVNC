/**
 * A small picture of each pointer style, for Settings and the touch sheet in
 * a session. Fixed colours: it sits on both the app's and the session's
 * surfaces, light or dark.
 */
import type { PointerStyle } from "../pointerStyle";

const ARROW = "M20 15 L20 30 L23.6 26.6 L26.2 32 L28.4 31 L25.9 25.6 L30.6 25.6 Z";

export function PointerArt({ style }: { style: PointerStyle }) {
  return (
    <svg viewBox="0 0 40 40" width="40" height="40" aria-hidden="true">
      <rect x="1" y="1" width="38" height="38" rx="8" fill="#5a6475" />
      {style === "ring" ? <circle cx="20" cy="15" r="9" fill="rgba(47,111,228,0.3)" stroke="#fff" strokeWidth="1.5" /> : null}
      {style === "dot" ? <circle cx="20" cy="15" r="3" fill="#2f6fe4" stroke="#fff" strokeWidth="1.2" /> : null}
      {style === "bold" ? (
        <>
          <circle cx="20" cy="15" r="12" fill="none" stroke="#000" strokeWidth="4.5" />
          <circle cx="20" cy="15" r="12" fill="none" stroke="#fff" strokeWidth="2" />
        </>
      ) : null}
      <path d={ARROW} fill="#fff" stroke="#111" strokeWidth="1" strokeLinejoin="round" />
    </svg>
  );
}
