import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { IME_SETTLE_MS, installIme, nativeImeUp, onNativeIme } from "./ime";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

it("says nothing until Android does, then follows it, a close after it settles", () => {
  const win: { __deskvncIme?: (up: boolean) => void } = {};
  installIme(win);
  const heard = vi.fn();
  const stop = onNativeIme(heard);
  expect(nativeImeUp()).toBe(null);
  win.__deskvncIme!(true);
  expect(nativeImeUp()).toBe(true);
  // A turn of the phone: down and up again is not a close.
  win.__deskvncIme!(false);
  win.__deskvncIme!(true);
  vi.advanceTimersByTime(IME_SETTLE_MS * 2);
  expect(nativeImeUp()).toBe(true);
  win.__deskvncIme!(false);
  expect(nativeImeUp()).toBe(true);
  vi.advanceTimersByTime(IME_SETTLE_MS);
  expect(nativeImeUp()).toBe(false);
  expect(heard).toHaveBeenCalledTimes(3);
  stop();
});
