/**
 * Whether the person wants the phone keyboard up, kept apart from whether
 * the hidden typing field has focus.
 *
 * The two drift apart on Android. Back, or the keyboard's own hide key,
 * takes the keyboard down and leaves the field focused. Chrome's WebView
 * then shows the keyboard again after any touch the page handled itself (the
 * stage takes every touch with preventDefault) and after any left click of a
 * mouse, as long as a text field has focus. So once the keyboard had been
 * used, every tap and every click on the computer's screen brought it back.
 *
 * The cure is to notice the keyboard going away while the person still
 * wanted it, take that as them closing it, and let go of the field. A turn
 * of the phone is the exception: the WebView can drop the field's focus and
 * flicker the page height while the keyboard stays up, and the keyboard
 * comes back on its own there (see `regain`).
 *
 * Pure, so it can be tested without a DOM or a phone.
 */
import { TURN_MS } from "../../lib/keyboard";

export class KeyboardIntent {
  /** The person asked for the keyboard and has not closed it. */
  private wanted = false;
  /** The keyboard has been measured on screen since they asked. */
  private seen = false;
  private lostAt = -Infinity;
  private turnedAt = -Infinity;

  get want(): boolean {
    return this.wanted;
  }

  /** The keyboard button, the toolbar or a three finger tap asked to open
   *  (true) or close (false) the keyboard. */
  ask(open: boolean): void {
    this.wanted = open;
    this.seen = false;
  }

  /** The page changed width: the phone turned, or a foldable opened. */
  turned(now: number): void {
    this.turnedAt = now;
  }

  /** The typing field lost its focus. True when that is worth undoing if
   *  it turns out to come from a turn of the phone. */
  blurred(now: number): boolean {
    if (!this.wanted) return false;
    this.lostAt = now;
    return true;
  }

  /** Whether to focus the field again: it lost focus to nothing around a
   *  turn of the phone while the person still wanted the keyboard. */
  regain(now: number, fieldFocused: boolean, somethingElseFocused: boolean): boolean {
    if (!this.wanted || fieldFocused || somethingElseFocused) return false;
    return now - this.lostAt <= TURN_MS && now - this.turnedAt <= TURN_MS;
  }

  /**
   * A new reading of whether the keyboard is on screen. Returns true when it
   * went away by the person's hand (Back, the hide key, a swipe down): the
   * caller then lets go of the typing field so no later tap or click can
   * bring the keyboard back.
   */
  measured(shown: boolean, now: number): boolean {
    if (!this.wanted) {
      this.seen = false;
      return false;
    }
    if (shown) {
      this.seen = true;
      return false;
    }
    if (!this.seen) return false;
    // Mid turn the page height jumps about and can read as no keyboard. Look
    // again once the turn is over (the caller measures again then).
    if (now - this.turnedAt <= TURN_MS) return false;
    this.wanted = false;
    this.seen = false;
    return true;
  }
}
