import { describe, expect, it } from "vitest";
import { TURN_MS } from "../../lib/keyboard";
import { KeyboardIntent } from "../input/keyboardIntent";

// Times in milliseconds, as performance.now() gives them.
function opened(at = 1000): KeyboardIntent {
  const k = new KeyboardIntent();
  k.ask(true);
  // Not up yet: the keyboard animates in.
  expect(k.measured(false, at)).toBe(false);
  expect(k.measured(true, at + 300)).toBe(false);
  return k;
}

describe("the phone keyboard stays closed once the person closes it", () => {
  // On 0.36.11 the app kept wanting the keyboard after Back took it down,
  // and the field kept its focus, so the next tap on the computer's screen
  // brought it back (seen on an Android 14 emulator with Gboard).
  it("Back or the hide key closing it lets go of the field", () => {
    const k = opened();
    expect(k.measured(false, 5000)).toBe(true);
    expect(k.want).toBe(false);
  });

  it("and nothing brings it back afterwards", () => {
    const k = opened();
    k.measured(false, 5000);
    // The field's blur is not one to undo, and a later turn does not undo it.
    expect(k.blurred(5010)).toBe(false);
    k.turned(5500);
    expect(k.regain(5800, false, false)).toBe(false);
    expect(k.measured(false, 6000)).toBe(false);
  });

  it("closing it with the app's own button is not a second close", () => {
    const k = opened();
    k.ask(false);
    expect(k.measured(false, 5000)).toBe(false);
    expect(k.want).toBe(false);
  });

  it("a keyboard that never showed (a hardware keyboard, a floating one) is left alone", () => {
    const k = new KeyboardIntent();
    k.ask(true);
    expect(k.measured(false, 1000)).toBe(false);
    expect(k.measured(false, 9000)).toBe(false);
    expect(k.want).toBe(true);
  });

  it("opening it again starts fresh", () => {
    const k = opened();
    k.measured(false, 5000);
    k.ask(true);
    expect(k.want).toBe(true);
    expect(k.measured(false, 5100)).toBe(false);
    expect(k.measured(true, 5400)).toBe(false);
    expect(k.measured(false, 8000)).toBe(true);
  });
});

describe("turning the phone with the keyboard up", () => {
  it("a reading of no keyboard mid turn does not count as closing it", () => {
    const k = opened();
    k.turned(5000);
    expect(k.measured(false, 5100)).toBe(false);
    expect(k.want).toBe(true);
    // Settled, and the keyboard is still up.
    expect(k.measured(true, 5100 + TURN_MS)).toBe(false);
    expect(k.want).toBe(true);
  });

  it("the WebView dropping the field's focus in a turn is undone", () => {
    const k = opened();
    k.turned(5000);
    expect(k.blurred(5050)).toBe(true);
    expect(k.regain(5750, false, false)).toBe(true);
    // Not when the focus went to something else, or came back already.
    expect(k.regain(5750, false, true)).toBe(false);
    expect(k.regain(5750, true, false)).toBe(false);
  });

  it("a blur with no turn near it is left alone", () => {
    const k = opened();
    expect(k.blurred(5000)).toBe(true);
    expect(k.regain(5700, false, false)).toBe(false);
    k.turned(5000 + TURN_MS + 2000);
    expect(k.regain(5000 + TURN_MS + 2100, false, false)).toBe(false);
  });

  it("a keyboard closed during the turn counts once the turn is over", () => {
    const k = opened();
    k.turned(5000);
    expect(k.measured(false, 5500)).toBe(false);
    expect(k.measured(false, 5000 + TURN_MS + 100)).toBe(true);
    expect(k.want).toBe(false);
  });
});
