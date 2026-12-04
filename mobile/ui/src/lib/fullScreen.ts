/**
 * Hiding Android's status bar and navigation bar while a session shows the
 * computer's screen.
 *
 * MainActivity adds window.DeskVNCSystemBars.fullScreen(on). Hidden, the
 * bars come back for a moment when the person swipes in from an edge, then
 * hide again. While the phone keyboard is up MainActivity shows the
 * navigation bar, so Back and the keyboard's own hide key are one tap away.
 * When the bars hide, MainActivity sends new insets (src/lib/safeArea.ts)
 * with only the display cutout left, and the session's stage grows into the
 * space through --dv-safe-*.
 *
 * Off Android (iOS, a browser) this does nothing.
 */

export interface FullScreenWindow {
  DeskVNCSystemBars?: { fullScreen?(on: boolean): void };
}

/** Sends a full screen wish to the phone, once per change. */
export class FullScreenBridge {
  private sent: boolean | null = null;

  constructor(private readonly win: FullScreenWindow) {}

  set(on: boolean): void {
    if (on === this.sent) return;
    const bars = this.win.DeskVNCSystemBars;
    if (!bars || typeof bars.fullScreen !== "function") return;
    this.sent = on;
    try {
      bars.fullScreen(on);
    } catch {
      // The bars stay as they are; the session still works under them.
      this.sent = null;
    }
  }
}

let shared: FullScreenBridge | null = null;

/** The app's one bridge, on the real window. */
export function fullScreenBridge(): FullScreenBridge {
  if (!shared) shared = new FullScreenBridge(typeof window === "undefined" ? {} : (window as unknown as FullScreenWindow));
  return shared;
}
