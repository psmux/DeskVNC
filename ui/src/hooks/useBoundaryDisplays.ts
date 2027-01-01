import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useLanguage } from "../i18n";
import {
  BoundaryDisplays,
  boundaryDisplaysNote,
  boundaryRows,
  type BoundaryDisplaysHandlers,
  type BoundaryDisplaysState,
} from "../lib/boundaryDisplays";
import type { DisplayChoice } from "../lib/displays";
import type { BoundaryDisplay, DisplayOption } from "../lib/types";

export interface BoundaryDisplaysView {
  /** Rows for both Displays menus, in order. Empty when there is no choice. */
  rows: DisplayOption[];
  /** The row to tick, null when there are no rows. */
  shownId: number | null;
  /** The row that was asked for, until the computer answers. */
  busyId: number | null;
  /** What to say instead of rows, null when there are some. */
  note: string | null;
  /** Feed a `boundary-displays` event in. */
  told: (shown: number, displays: BoundaryDisplay[]) => void;
  choose: (id: number) => void;
}

/**
 * The displays of a Boundary session, for the session view. `remembered` is
 * read once, like the rest of what a computer is set to.
 */
export function useBoundaryDisplays(
  remembered: DisplayChoice | null,
  handlers: Omit<BoundaryDisplaysHandlers, "changed">,
): BoundaryDisplaysView {
  const [state, setState] = useState<BoundaryDisplaysState>({ displays: [], shown: null, busy: null });
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;
  const [displays] = useState(
    () =>
      new BoundaryDisplays(remembered, {
        send: (id) => handlersRef.current.send(id),
        remember: (choice) => handlersRef.current.remember(choice),
        failed: (number) => handlersRef.current.failed(number),
        switched: () => handlersRef.current.switched(),
        changed: setState,
      }),
  );
  useEffect(() => () => displays.stop(), [displays]);

  const told = useCallback(
    (shown: number, list: BoundaryDisplay[]): void => displays.told(shown, list),
    [displays],
  );
  const choose = useCallback((id: number): void => displays.choose(id), [displays]);

  const language = useLanguage();
  return useMemo(() => {
    const rows = boundaryRows(state.displays);
    return {
      rows,
      shownId: rows.length > 0 ? state.shown : null,
      busyId: rows.length > 0 ? state.busy : null,
      note: rows.length > 0 ? null : boundaryDisplaysNote(state.displays),
      told,
      choose,
    };
    // The rows are text, so a change of language makes them again.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state, language, told, choose]);
}
