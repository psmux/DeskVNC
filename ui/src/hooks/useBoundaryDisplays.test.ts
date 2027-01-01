import { act, createElement, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { rememberDisplay } from "../lib/boundaryDisplays";
import { setLanguage } from "../i18n";
import { useBoundaryDisplays, type BoundaryDisplaysView } from "./useBoundaryDisplays";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const main = { id: 1, name: "", x: 0, y: 0, width: 1920, height: 1080, primary: true };
const side = { ...main, id: 2, x: 1920, primary: false };

let view: BoundaryDisplaysView;
let root: Root;
const send = vi.fn(async () => true);
const handlers = { send, remember: vi.fn(), failed: vi.fn(), switched: vi.fn() };

function View(): ReactNode {
  view = useBoundaryDisplays(rememberDisplay(side), handlers);
  return null;
}

beforeEach(() => {
  vi.clearAllMocks();
  root = createRoot(document.createElement("div"));
  act(() => root.render(createElement(View)));
});
afterEach(() => {
  act(() => root.unmount());
  act(() => setLanguage("en"));
});

it("has a note and no rows until there is a choice", () => {
  expect(view).toMatchObject({ rows: [], shownId: null, note: "This computer does not offer a choice of displays." });
  act(() => view.told(1, [main]));
  expect(view).toMatchObject({ rows: [], shownId: null, busyId: null, note: "This computer has one display." });
});

it("puts the remembered display back, also when the link drops and returns in one update", () => {
  act(() => view.told(1, [main, side]));
  expect(send).toHaveBeenLastCalledWith(2);
  expect(view).toMatchObject({ shownId: 1, busyId: 2, note: null });
  act(() => view.told(2, [main, side]));
  expect(view).toMatchObject({ shownId: 2, busyId: null });
  act(() => {
    view.told(0, []);
    view.told(1, [main, side]);
  });
  expect(send).toHaveBeenCalledTimes(2);
});

it("writes its rows again in another language", () => {
  act(() => view.told(2, [main, side]));
  expect(view.rows[0].label).toBe("Display 1 (1920×1080, main)");
  act(() => setLanguage("ja"));
  expect(view.rows[0].label).toBe("ディスプレイ 1（1920×1080、メイン）");
});
