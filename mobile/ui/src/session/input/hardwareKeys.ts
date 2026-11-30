/**
 * Key events that come as real key presses rather than as text: a Bluetooth
 * or USB keyboard, and soft keyboards with their own Ctrl, Alt, Tab, Esc and
 * arrow keys (LeanType, HeliBoard, Hacker's Keyboard).
 *
 * Such a soft keyboard does not press Ctrl. It keeps Ctrl to itself and
 * sends the next key with Ctrl in its meta state (an Android KeyEvent for C
 * with META_CTRL_ON), so the WebView sees one keydown for C with `ctrlKey`
 * set and never a keydown for Control. That event can also come without a
 * usable `key`: Android looks the character up with Ctrl held, gets none,
 * and the WebView reports "Unidentified" with only `keyCode` 67 to go on.
 * The session used to send such a key as a bare C, or drop it.
 *
 * A real keyboard does press Ctrl first, and that keydown already goes to
 * the computer, so a modifier held that way is not pressed a second time.
 */
import { CODE_TO_XT_SCANCODE, codePointToKeysym, keyEventToIds, type KeyIds } from "./keysyms";
import type { ModifierKey } from "./keys";

/** The parts of a KeyboardEvent read here. */
export interface HardwareKey {
  key: string;
  code?: string;
  keyCode?: number;
  ctrlKey?: boolean;
  altKey?: boolean;
  metaKey?: boolean;
  shiftKey?: boolean;
}

/** Keys that go to the computer as keys whatever modifiers are held. */
export const NAMED_KEYS = new Set<string>([
  "Escape", "Tab", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown",
  "Backspace", "Delete", "Enter", "Insert",
  "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12",
]);

/** The modifier a modifier key's own keydown stands for. */
const MODIFIER_OF_KEY: Record<string, ModifierKey> = {
  Control: "ctrl",
  Alt: "alt",
  Meta: "meta",
  OS: "meta",
};

const PUNCTUATION: Record<number, [string, string]> = {
  186: [";", "Semicolon"],
  187: ["=", "Equal"],
  188: [",", "Comma"],
  189: ["-", "Minus"],
  190: [".", "Period"],
  191: ["/", "Slash"],
  192: ["`", "Backquote"],
  219: ["[", "BracketLeft"],
  220: ["\\", "Backslash"],
  221: ["]", "BracketRight"],
  222: ["'", "Quote"],
};

const NAMED_BY_KEYCODE: Record<number, string> = {
  8: "Backspace", 9: "Tab", 13: "Enter", 27: "Escape", 32: " ",
  33: "PageUp", 34: "PageDown", 35: "End", 36: "Home",
  37: "ArrowLeft", 38: "ArrowUp", 39: "ArrowRight", 40: "ArrowDown",
  45: "Insert", 46: "Delete",
};

/**
 * The unshifted key and its DOM `code` for a Windows style `keyCode`, the
 * numbering the WebView gives every key event, Android's included.
 */
export function keyFromKeyCode(keyCode: number): { key: string; code: string } | null {
  if (keyCode >= 65 && keyCode <= 90) {
    const ch = String.fromCharCode(keyCode);
    return { key: ch.toLowerCase(), code: `Key${ch}` };
  }
  if (keyCode >= 48 && keyCode <= 57) {
    const ch = String.fromCharCode(keyCode);
    return { key: ch, code: `Digit${ch}` };
  }
  if (keyCode >= 112 && keyCode <= 123) {
    const f = `F${keyCode - 111}`;
    return { key: f, code: f };
  }
  const p = PUNCTUATION[keyCode];
  if (p) return { key: p[0], code: p[1] };
  const named = NAMED_BY_KEYCODE[keyCode];
  if (named) return { key: named, code: named === " " ? "Space" : named };
  return null;
}

/** Whether the event says Ctrl, Alt or the system key is held. */
export function hasCommandModifier(e: HardwareKey): boolean {
  return e.ctrlKey === true || e.altKey === true || e.metaKey === true;
}

/**
 * keysym and scancode for a key pressed with modifiers. The event's own key
 * when it names one, otherwise its keyCode. A letter goes lower case, as a
 * real keyboard sends Ctrl+C, and the scancode comes from the keyCode when
 * the event carries no `code` (a soft keyboard's events have none).
 */
export function hardwareKeyIds(e: HardwareKey): KeyIds | null {
  const fallback = e.keyCode ? keyFromKeyCode(e.keyCode) : null;
  const usable = e.key !== "" && e.key !== "Unidentified" && !isControlChar(e.key);
  let ids = usable ? keyEventToIds({ key: e.key, code: e.code ?? "" }) : null;
  if (!ids && fallback) ids = keyEventToIds({ key: fallback.key, code: fallback.code });
  if (!ids) return null;
  if (hasCommandModifier(e) && Array.from(e.key).length === 1 && e.key >= "A" && e.key <= "Z") {
    ids = { ...ids, keysym: codePointToKeysym(e.key.toLowerCase().codePointAt(0) ?? 0) };
  }
  if (!ids.keycode && fallback) ids = { ...ids, keycode: CODE_TO_XT_SCANCODE[fallback.code] ?? 0 };
  return ids;
}

function isControlChar(key: string): boolean {
  return Array.from(key).length === 1 && (key.codePointAt(0) ?? 0x20) < 0x20;
}

/** What to send for one keydown: the key, and the modifiers to press around it. */
export interface KeyPlan {
  ids: KeyIds;
  wrap: ModifierKey[];
}

/**
 * Tracks which modifiers went to the computer through their own keydown,
 * and plans keys whose event says a modifier is held that was never pressed.
 */
export class HardwareKeys {
  private readonly down = new Set<ModifierKey>();

  /** The modifier a key's own keydown or keyup stands for, if it is one this tracks. */
  static modifierOf(e: HardwareKey): ModifierKey | null {
    return MODIFIER_OF_KEY[e.key] ?? null;
  }

  /** A modifier's own keydown was sent to the computer. */
  pressed(mod: ModifierKey): void {
    this.down.add(mod);
  }

  /** A modifier's own keyup was sent to the computer. */
  released(mod: ModifierKey): void {
    this.down.delete(mod);
  }

  /** Every modifier pressed through its own keydown is up again (focus lost, keys released). */
  clear(): void {
    this.down.clear();
  }

  held(): ModifierKey[] {
    return Array.from(this.down);
  }

  /**
   * The plan for a keydown, or null when the key is not one to send as a
   * key: plain typing goes through the text field, so a key without Ctrl,
   * Alt or the system key, and not one of the named keys, is left to it.
   *
   * Shift is pressed around a named key or a command combo when the event
   * has it (Shift+Tab, Shift+arrow to select, Ctrl+Shift+T), and is never
   * sent on its own keydown, since typed capitals come through as text.
   */
  plan(e: HardwareKey): KeyPlan | null {
    const command = hasCommandModifier(e);
    if (!command && !NAMED_KEYS.has(e.key)) {
      // A soft keyboard's Tab or arrow without a usable `key`.
      const fallback = e.keyCode ? keyFromKeyCode(e.keyCode) : null;
      if (e.key !== "Unidentified" || !fallback || !NAMED_KEYS.has(fallback.key)) return null;
    }
    const ids = hardwareKeyIds(e);
    if (!ids) return null;
    const wrap: ModifierKey[] = [];
    if (e.ctrlKey && !this.down.has("ctrl")) wrap.push("ctrl");
    if (e.altKey && !this.down.has("alt")) wrap.push("alt");
    if (e.metaKey && !this.down.has("meta")) wrap.push("meta");
    if (e.shiftKey) wrap.push("shift");
    return { ids, wrap };
  }
}

/** What the session does with one keydown on the hidden field. */
export type KeyDownAction =
  /** The field sent it (Enter, Backspace on an empty field): cancel the event. */
  | { kind: "cancel" }
  /** The browser should apply it to the field (Backspace on text). */
  | { kind: "field" }
  /** A modifier's own keydown: press it on the computer. */
  | { kind: "modifier"; mod: ModifierKey; ids: KeyIds }
  /** Tap this key with these modifiers pressed around it. */
  | { kind: "tap"; plan: KeyPlan }
  /** Not a key to send (typing, IME keys): leave it to the field. */
  | { kind: "none" };

/** The field's side of a keydown, as `HiddenField.keyDown` answers it. */
export type FieldKeyDown = (e: HardwareKey & { isComposing?: boolean }) => "cancel" | "field" | null;

/**
 * Route one keydown. The field gets the first look at Enter and Backspace,
 * which it keeps in step with the keyboard, except in a combo such as
 * Ctrl+Enter or Ctrl+Backspace, which is the computer's.
 */
export function routeKeyDown(
  e: HardwareKey & { isComposing?: boolean },
  field: FieldKeyDown,
  keys: HardwareKeys,
): KeyDownAction {
  const ime = e.isComposing === true || e.keyCode === 229 || e.key === "Process";
  if (!(hasCommandModifier(e) && !ime)) {
    const verdict = field(e);
    if (verdict) return { kind: verdict };
  }
  if (ime) return { kind: "none" };
  const mod = HardwareKeys.modifierOf(e);
  if (mod) {
    const ids = keyEventToIds({ key: e.key, code: e.code ?? "" });
    return ids ? { kind: "modifier", mod, ids } : { kind: "none" };
  }
  const plan = keys.plan(e);
  return plan ? { kind: "tap", plan } : { kind: "none" };
}
