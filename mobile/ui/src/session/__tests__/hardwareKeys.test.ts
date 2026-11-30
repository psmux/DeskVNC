import { describe, expect, it } from "vitest";
import { HardwareKeys, hardwareKeyIds, keyFromKeyCode, routeKeyDown, type HardwareKey, type KeyDownAction } from "../input/hardwareKeys";
import { HiddenField, MODIFIERS, SENTINEL, type FieldOp, type ModifierKey } from "../input/keys";

/**
 * The events below are what Android's WebView fires. A soft keyboard with
 * its own Ctrl key (LeanType, HeliBoard) sends the next key through
 * InputConnection.sendKeyEvent with META_CTRL_ON and no scancode, so the page
 * sees one keydown with `ctrlKey`, an empty `code`, and a `key` that may be
 * the letter or "Unidentified". It never sees a keydown for Control.
 */

/** A pretend computer: what went over the wire, as readable names. */
class Wire {
  readonly sent: string[] = [];
  private readonly names = new Map<number, string>([
    [MODIFIERS.ctrl.keysym, "Ctrl"],
    [MODIFIERS.alt.keysym, "Alt"],
    [MODIFIERS.meta.keysym, "Meta"],
    [MODIFIERS.shift.keysym, "Shift"],
    [0xff09, "Tab"],
    [0xff1b, "Esc"],
    [0xff51, "Left"],
    [0xff52, "Up"],
    [0xff53, "Right"],
    [0xff54, "Down"],
    [0xff0d, "Return"],
    [0xff08, "BackSpace"],
  ]);

  key(down: boolean, keysym: number): void {
    const name = this.names.get(keysym) ?? String.fromCodePoint(keysym);
    this.sent.push(`${down ? "+" : "-"}${name}`);
  }

  text(t: string): void {
    this.sent.push(`text:${t}`);
  }
}

/** The session screen's keydown, keyup and input handling, minus React. */
class Session {
  readonly wire = new Wire();
  readonly keys = new HardwareKeys();
  readonly el = { value: SENTINEL, setSelectionRange: () => {} };
  readonly field = new HiddenField(
    () => this.el,
    (ops: FieldOp[]) => {
      for (const op of ops) {
        if (op.type === "enter") this.tap(0xff0d);
        else if (op.type === "backspace") for (let i = 0; i < op.count; i++) this.tap(0xff08);
        else this.wire.text(op.text);
      }
    },
    { set: () => 0, clear: () => {} },
  );
  /** Events the page did not cancel. */
  readonly passedOn: string[] = [];

  private tap(keysym: number, wrap: ModifierKey[] = []): void {
    for (const m of wrap) this.wire.key(true, MODIFIERS[m].keysym);
    this.wire.key(true, keysym);
    this.wire.key(false, keysym);
    for (const m of wrap.slice().reverse()) this.wire.key(false, MODIFIERS[m].keysym);
  }

  down(e: HardwareKey & { isComposing?: boolean }): KeyDownAction {
    const act = routeKeyDown(e, (k) => this.field.keyDown(k), this.keys);
    if (act.kind === "modifier") {
      this.wire.key(true, act.ids.keysym);
      this.keys.pressed(act.mod);
    } else if (act.kind === "tap") {
      this.tap(act.plan.ids.keysym, act.plan.wrap);
    } else if (act.kind === "none" || act.kind === "field") {
      this.passedOn.push(e.key);
    }
    return act;
  }

  up(e: HardwareKey): void {
    this.field.keyUp(e);
    const mod = HardwareKeys.modifierOf(e);
    if (mod) {
      this.wire.key(false, MODIFIERS[mod].keysym);
      this.keys.released(mod);
    }
  }

  /** Gboard typing a letter: a 229 keydown, then the field changes. */
  gboardLetter(ch: string): void {
    this.down({ key: "Unidentified", code: "", keyCode: 229, isComposing: true });
    this.el.value += ch;
    this.field.input(true);
    this.up({ key: "Unidentified", keyCode: 229 });
  }
}

describe("soft keyboards with their own Ctrl key (LeanType)", () => {
  it("sends Ctrl+C when the keyboard reports the letter with ctrlKey and nothing else", () => {
    const s = new Session();
    s.down({ key: "c", code: "", keyCode: 67, ctrlKey: true });
    s.up({ key: "c", code: "", keyCode: 67, ctrlKey: true });
    expect(s.wire.sent).toEqual(["+Ctrl", "+c", "-c", "-Ctrl"]);
  });

  it("sends Ctrl+C when Android could not name the key under Ctrl", () => {
    const s = new Session();
    s.down({ key: "Unidentified", code: "", keyCode: 67, ctrlKey: true });
    expect(s.wire.sent).toEqual(["+Ctrl", "+c", "-c", "-Ctrl"]);
  });

  it("sends Alt+Tab", () => {
    const s = new Session();
    s.down({ key: "Tab", code: "", keyCode: 9, altKey: true });
    expect(s.wire.sent).toEqual(["+Alt", "+Tab", "-Tab", "-Alt"]);
  });

  it("sends its Tab, Esc and arrow keys", () => {
    const s = new Session();
    s.down({ key: "Tab", code: "", keyCode: 9 });
    s.down({ key: "Escape", code: "", keyCode: 27 });
    s.down({ key: "ArrowLeft", code: "", keyCode: 37 });
    s.down({ key: "Unidentified", code: "", keyCode: 40 });
    expect(s.wire.sent).toEqual(["+Tab", "-Tab", "+Esc", "-Esc", "+Left", "-Left", "+Down", "-Down"]);
  });

  it("holds Shift around Shift+arrow, so text gets selected", () => {
    const s = new Session();
    s.down({ key: "ArrowRight", code: "", keyCode: 39, shiftKey: true });
    expect(s.wire.sent).toEqual(["+Shift", "+Right", "-Right", "-Shift"]);
  });

  it("sends Ctrl+Shift+T with the letter lower case", () => {
    const s = new Session();
    s.down({ key: "T", code: "", keyCode: 84, ctrlKey: true, shiftKey: true });
    expect(s.wire.sent).toEqual(["+Ctrl", "+Shift", "+t", "-t", "-Shift", "-Ctrl"]);
  });

  it("sends Ctrl+Backspace and Ctrl+Enter as combos, not as field edits", () => {
    const s = new Session();
    s.el.value = SENTINEL + "word";
    s.down({ key: "Backspace", code: "", keyCode: 8, ctrlKey: true });
    s.down({ key: "Enter", code: "", keyCode: 13, ctrlKey: true });
    expect(s.wire.sent).toEqual(["+Ctrl", "+BackSpace", "-BackSpace", "-Ctrl", "+Ctrl", "+Return", "-Return", "-Ctrl"]);
  });
});

describe("a Bluetooth or USB keyboard", () => {
  it("presses Ctrl once for Ctrl+C: on its own keydown, not again around the C", () => {
    const s = new Session();
    s.down({ key: "Control", code: "ControlLeft", keyCode: 17, ctrlKey: true });
    s.down({ key: "c", code: "KeyC", keyCode: 67, ctrlKey: true });
    s.up({ key: "c", code: "KeyC", keyCode: 67, ctrlKey: true });
    s.up({ key: "Control", code: "ControlLeft", keyCode: 17 });
    expect(s.wire.sent).toEqual(["+Ctrl", "+c", "-c", "-Ctrl"]);
  });

  it("wraps the C in Ctrl again once Ctrl came up", () => {
    const s = new Session();
    s.down({ key: "Control", code: "ControlLeft", keyCode: 17, ctrlKey: true });
    s.up({ key: "Control", code: "ControlLeft", keyCode: 17 });
    s.down({ key: "c", code: "KeyC", keyCode: 67, ctrlKey: true });
    expect(s.wire.sent).toEqual(["+Ctrl", "-Ctrl", "+Ctrl", "+c", "-c", "-Ctrl"]);
  });

  it("sends Shift+Tab with Shift held, and leaves plain typing to the field", () => {
    const s = new Session();
    s.down({ key: "Shift", code: "ShiftLeft", keyCode: 16, shiftKey: true });
    s.down({ key: "Tab", code: "Tab", keyCode: 9, shiftKey: true });
    s.down({ key: "H", code: "KeyH", keyCode: 72, shiftKey: true });
    expect(s.wire.sent).toEqual(["+Shift", "+Tab", "-Tab", "-Shift"]);
    expect(s.passedOn).toEqual(["Shift", "H"]);
  });
});

describe("Gboard typing is unchanged", () => {
  it("types letters as text and Enter as Return", () => {
    const s = new Session();
    for (const ch of "hi") s.gboardLetter(ch);
    s.down({ key: "Enter", code: "", keyCode: 13 });
    expect(s.wire.sent).toEqual(["text:h", "text:i", "+Return", "-Return"]);
  });

  it("leaves a Backspace on text to the field, which then sends it", () => {
    const s = new Session();
    s.gboardLetter("a");
    expect(s.down({ key: "Backspace", code: "", keyCode: 8 }).kind).toBe("field");
    s.el.value = SENTINEL;
    s.field.input(false);
    expect(s.wire.sent).toEqual(["text:a", "+BackSpace", "-BackSpace"]);
  });

  it("does not turn an IME key with a modifier flag into a combo", () => {
    const s = new Session();
    expect(s.down({ key: "Unidentified", code: "", keyCode: 229, ctrlKey: true, isComposing: true }).kind).toBe("none");
    expect(s.wire.sent).toEqual([]);
  });
});

describe("key lookup by keyCode", () => {
  it("names letters, digits, punctuation and named keys", () => {
    expect(keyFromKeyCode(67)).toEqual({ key: "c", code: "KeyC" });
    expect(keyFromKeyCode(49)).toEqual({ key: "1", code: "Digit1" });
    expect(keyFromKeyCode(190)).toEqual({ key: ".", code: "Period" });
    expect(keyFromKeyCode(27)).toEqual({ key: "Escape", code: "Escape" });
    expect(keyFromKeyCode(229)).toBeNull();
  });

  it("gives a soft keyboard's key a scancode from its keyCode", () => {
    expect(hardwareKeyIds({ key: "c", code: "", keyCode: 67, ctrlKey: true })).toEqual({ keysym: 0x63, keycode: 0x2e });
    expect(hardwareKeyIds({ key: "\u0003", code: "", keyCode: 67, ctrlKey: true })).toEqual({ keysym: 0x63, keycode: 0x2e });
  });
});
