/**
 * Tells Rust how many frame messages the screen took, so it sends the next
 * one (`session_frames_taken`, see mobile/src-tauri/src/frames.rs). Rust keeps
 * at most two on the way and holds newer pixels until one is taken, so a
 * phone that draws slower than the computer changes its screen sees the
 * newest picture rather than a queue of old ones.
 *
 * Messages that arrive together are acknowledged with one call. Messages
 * that arrive before the session id is known are counted, and acknowledged
 * as soon as it is.
 */
export class FrameReceipts {
  private pending = 0;
  private scheduled = false;
  private id: string | null = null;

  constructor(
    private readonly send: (sessionId: string, count: number) => void,
    // Wrapped, not passed as is: a WebView throws "Illegal invocation" when
    // queueMicrotask runs with this object as its `this`, and the first
    // frame's receipt then never went out.
    private readonly schedule: (run: () => void) => void = (run) => queueMicrotask(run),
  ) {}

  /** One frame message reached the screen. */
  took(): void {
    this.pending++;
    this.flushSoon();
  }

  /** The session id, once the connect call returned it. */
  setSession(id: string): void {
    this.id = id;
    if (this.pending > 0) this.flushSoon();
  }

  private flushSoon(): void {
    if (this.scheduled || this.id === null) return;
    this.scheduled = true;
    this.schedule(() => {
      this.scheduled = false;
      const n = this.pending;
      if (n === 0 || this.id === null) return;
      this.pending = 0;
      this.send(this.id, n);
    });
  }
}
