// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { installKeyboardRoom, keyboardLeavesLittleRoom, wantsKeyboardRoom } from "./keyboard";

function make(html: string): HTMLElement {
  document.body.innerHTML = html;
  return document.body.querySelector("#it") as HTMLElement;
}

describe("which fields get scrolled above the keyboard", () => {
  it("includes text, password and text areas", () => {
    expect(wantsKeyboardRoom(make('<input id="it" type="password">'))).toBe(true);
    expect(wantsKeyboardRoom(make('<input id="it">'))).toBe(true);
    expect(wantsKeyboardRoom(make('<textarea id="it"></textarea>'))).toBe(true);
  });

  it("leaves out buttons, read only fields and the session's hidden typing field", () => {
    expect(wantsKeyboardRoom(make('<input id="it" type="checkbox">'))).toBe(false);
    expect(wantsKeyboardRoom(make('<input id="it" readonly>'))).toBe(false);
    expect(wantsKeyboardRoom(make('<div class="dv-session"><input id="it" class="dv-s-hidden-input"></div>'))).toBe(false);
    expect(wantsKeyboardRoom(make('<button id="it">Go</button>'))).toBe(false);
    expect(wantsKeyboardRoom(null)).toBe(false);
  });
});

describe("a screen squeezed by the keyboard", () => {
  it("is short with a field in focus and a phone held sideways with the keyboard up", () => {
    // Pixel 7 sideways with Gboard up leaves about 150 CSS pixels.
    expect(keyboardLeavesLittleRoom(make('<input id="it">'), 150)).toBe(true);
    // Upright, or sideways with the keyboard closed, there is room.
    expect(keyboardLeavesLittleRoom(make('<input id="it">'), 578)).toBe(false);
    expect(keyboardLeavesLittleRoom(make('<input id="it">'), 412)).toBe(false);
  });
  it("is not short for the session's hidden field or nothing in focus", () => {
    expect(keyboardLeavesLittleRoom(make('<div class="dv-session"><input id="it" class="dv-s-hidden-input"></div>'), 150)).toBe(false);
    expect(keyboardLeavesLittleRoom(null, 150)).toBe(false);
  });
});

describe("a turn of the phone that drops the field's focus", () => {
  it("gives the field its focus back", () => {
    vi.useFakeTimers();
    const stop = installKeyboardRoom(window);
    const field = make('<input id="it">');
    field.focus();
    // The WebView blurs the field as the phone turns, then the page gets wider.
    field.blur();
    expect(document.activeElement).toBe(document.body);
    Object.defineProperty(window, "innerWidth", { configurable: true, value: window.innerWidth + 400 });
    window.dispatchEvent(new Event("resize"));
    expect(document.activeElement).toBe(field);
    stop();
    vi.useRealTimers();
  });
  it("leaves a field alone that was left on purpose, with no turn", () => {
    vi.useFakeTimers();
    const stop = installKeyboardRoom(window);
    const field = make('<input id="it">');
    field.focus();
    field.blur();
    vi.advanceTimersByTime(1000);
    expect(document.activeElement).toBe(document.body);
    stop();
    vi.useRealTimers();
  });
});
