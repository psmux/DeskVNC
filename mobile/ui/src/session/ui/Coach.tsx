/**
 * First run gesture tips: a card of animated hands for the touch mode in use.
 * Shown once per mode (remembered on the phone) and again from the touch mode
 * sheet.
 */
import { useEffect } from "react";
import type { TouchMode } from "../input/gestures";
import { load, save } from "../storage";
import { GestureScene, type CoachGesture } from "./art";

const TIPS: Record<TouchMode, { g: CoachGesture; text: string }[]> = {
  trackpad: [
    { g: "tp-move", text: "Slide one finger to move the pointer" },
    { g: "tp-click", text: "Tap to click" },
    { g: "double", text: "Tap twice to double click" },
    { g: "tp-right", text: "Tap with two fingers to right click" },
    { g: "tp-drag", text: "Tap, then slide to select or drag" },
    { g: "scroll", text: "Slide two fingers to scroll" },
    { g: "pinch", text: "Pinch to zoom in and out" },
  ],
  direct: [
    { g: "dt-click", text: "Tap where you want to click" },
    { g: "double", text: "Tap twice to double click" },
    { g: "dt-right", text: "Press and hold, then let go, to right click" },
    { g: "scroll", text: "Slide two fingers to scroll" },
    { g: "pinch", text: "Pinch to zoom in and out" },
    { g: "keyboard", text: "Tap with three fingers for the keyboard" },
  ],
};

// Also kept in memory, so a webview whose storage throws still shows the
// tips once per app run rather than on every reconnect.
const seenThisRun = new Set<TouchMode>();

export function coachSeen(mode: TouchMode): boolean {
  return seenThisRun.has(mode) || load(`coach.${mode}`) === "1";
}

export function markCoachSeen(mode: TouchMode): void {
  seenThisRun.add(mode);
  save(`coach.${mode}`, "1");
}

export function Coach({ mode, onDone }: { mode: TouchMode; onDone(): void }) {
  // Seen once it is on screen. Marking only on "Got it" brought the card back
  // on every reconnect after Back closed it, or after the session dropped
  // while it was open.
  useEffect(() => markCoachSeen(mode), [mode]);
  return (
    <div className="dv-s-coach" role="dialog" aria-modal="true" aria-label="How to use your fingers">
      <div className="dv-s-coach-card">
        <h2>{mode === "trackpad" ? "Using the trackpad" : "Using touch"}</h2>
        <p className="dv-s-lead">{mode === "trackpad" ? "Your screen works like a laptop trackpad." : "Touch the computer's screen as if it were your phone's."}</p>
        <ul className="dv-s-tips">
          {TIPS[mode].map((t) => (
            <li key={t.g}>
              <GestureScene kind={t.g} pad={mode === "trackpad"} />
              <span>{t.text}</span>
            </li>
          ))}
        </ul>
        <button
          type="button"
          className="dv-s-big"
          onClick={() => {
            markCoachSeen(mode);
            onDone();
          }}
        >
          Got it
        </button>
      </div>
    </div>
  );
}
