/**
 * The displays of a Boundary computer, which sends ONE of them at a time.
 *
 * Nothing like the displays of a VNC desktop (see `displays.ts`), where every
 * monitor is in one wide picture and choosing one crops it here. A choice
 * here is a request: the computer starts sending another display, the whole
 * picture is replaced, often by one of another size, and the list it sends
 * back says which display is in it now. So nothing is shown as chosen until
 * the computer has said so.
 *
 * Kept out of the session view, and out of React, because the order of the
 * computer's messages matters: an empty list followed at once by a new one
 * (the link came back) must be seen as two, and state updates may merge them.
 */
import { t } from "../i18n";
import { orderDisplays, type DisplayChoice } from "./displays";
import type { BoundaryDisplay, DisplayOption } from "./types";

/**
 * The id a remembered Boundary display is stored under. The computer numbers
 * its displays afresh for every connection, so its own id would mean nothing
 * later. Clear of every id `displays.ts` uses.
 */
export const BOUNDARY_CHOICE_ID = -301;

/** How long a computer gets to answer a request to show another display. */
export const SWITCH_TIMEOUT_MS = 10_000;

/** What to remember of a display: everything that can find it again. */
export function rememberDisplay(d: BoundaryDisplay): DisplayChoice {
  return { id: BOUNDARY_CHOICE_ID, name: d.name, x: d.x, y: d.y, width: d.width, height: d.height };
}

/**
 * The display a remembered choice means among the ones a computer has now:
 * the one of that name and size, else the one at that place with that size,
 * else none. Two displays of one name and size (a pair of the same monitor)
 * are told apart by their place.
 *
 * A choice without a name was made before Boundary displays could be chosen,
 * when this app offered guessed cuts of the picture. It matches nothing.
 */
export function findRemembered(
  want: DisplayChoice | null,
  displays: BoundaryDisplay[],
): BoundaryDisplay | null {
  if (!want || want.name === undefined) return null;
  const sized = displays.filter((d) => d.width === want.width && d.height === want.height);
  const named = want.name.trim() === "" ? [] : sized.filter((d) => d.name === want.name);
  if (named.length === 1) return named[0];
  const pool = named.length > 1 ? named : sized;
  return pool.find((d) => d.x === want.x && d.y === want.y) ?? null;
}

/** The list in a `boundary-displays` event, less anything that is not a display. */
export function readDisplays(value: unknown): BoundaryDisplay[] {
  if (!Array.isArray(value)) return [];
  const out: BoundaryDisplay[] = [];
  for (const raw of value as Partial<BoundaryDisplay>[]) {
    if (!raw || typeof raw !== "object") continue;
    const { id, x, y, width, height } = raw;
    if (![id, x, y, width, height].every((n) => typeof n === "number" && Number.isFinite(n))) continue;
    out.push({
      id: id!,
      x: x!,
      y: y!,
      width: width!,
      height: height!,
      name: typeof raw.name === "string" ? raw.name : "",
      primary: raw.primary === true,
    });
  }
  return out;
}

/** Longest part of a display's name a menu row shows. */
const NAME_MAX = 40;

/**
 * A display's name when it tells a person anything, else null. Windows calls
 * its displays DISPLAY1 and DISPLAY2, in an order of its own, which beside
 * our own number would only confuse. Marks that turn the direction of text
 * are taken out: the name is the other computer's, and must not be able to
 * rearrange the rest of the row.
 */
export function usefulName(name: string): string | null {
  const clean = name
    .replace(/[\u0000-\u001f\u007f-\u009f\u061c\u200b-\u200f\u2028-\u202e\u2066-\u2069\ufeff]/g, "")
    .trim();
  if (clean === "" || /^[^\p{L}\p{N}]*(display|screen|monitor)[\s_-]*\d*$/iu.test(clean)) return null;
  const chars = [...clean];
  return chars.length > NAME_MAX ? `${chars.slice(0, NAME_MAX - 1).join("")}…` : clean;
}

/** A row's text: "Display 1 (1920×1080, main)". */
export function boundaryDisplayLabel(d: BoundaryDisplay, index: number): string {
  const n = String(index + 1);
  const size = `${d.width}×${d.height}`;
  const name = usefulName(d.name);
  if (name) {
    return d.primary
      ? t("Display {n}: {name} ({size}, main)", { n, name, size })
      : t("Display {n}: {name} ({size})", { n, name, size });
  }
  return d.primary ? t("Display {n} ({size}, main)", { n, size }) : t("Display {n} ({size})", { n, size });
}

/**
 * The rows both Displays menus show, numbered in reading order like every
 * other session's. None for a computer with fewer than two displays, or one
 * that never said: there is nothing to choose.
 */
export function boundaryRows(displays: BoundaryDisplay[]): DisplayOption[] {
  if (displays.length < 2) return [];
  const byId = new Map(displays.map((d) => [d.id, d]));
  return orderDisplays(displays, true).map(({ id, x, y, width, height }, i) => ({
    id,
    x,
    y,
    width,
    height,
    label: boundaryDisplayLabel(byId.get(id)!, i),
  }));
}

/** What the Displays menus say when there are no rows. */
export function boundaryDisplaysNote(displays: BoundaryDisplay[]): string {
  return displays.length === 1
    ? t("This computer has one display.")
    : t("This computer does not offer a choice of displays.");
}

/** Said once a display was asked for and another is still the one shown. */
export function switchFailedText(number: number | null): string {
  return number === null
    ? t("The computer could not switch to that display.")
    : t("The computer could not switch to display {n}.", { n: String(number) });
}

/** Beside the display that was asked for, until the computer answers. */
export function switchingText(): string {
  return t("Switching…");
}

export interface BoundaryDisplaysState {
  displays: BoundaryDisplay[];
  /** The display in the picture, or null while the computer has not said. */
  shown: number | null;
  /** The display asked for, until the computer answers. */
  busy: number | null;
}

export interface BoundaryDisplaysHandlers {
  /** Ask the computer. False when there is no session to ask. */
  send: (id: number) => Promise<boolean>;
  changed: (state: BoundaryDisplaysState) => void;
  /** The person's choice is in the picture: keep it for next time. */
  remember: (choice: DisplayChoice) => void;
  /** The display asked for, by its number in the menu, is not being shown. */
  failed: (number: number | null) => void;
  /** Another display is in the picture, so a scroll position means nothing now. */
  switched: () => void;
}

interface Request {
  id: number;
  number: number | null;
  /** Put back from last time rather than picked just now. */
  automatic: boolean;
  timer: ReturnType<typeof setTimeout>;
}

const sameDisplay = (a: BoundaryDisplay, b: BoundaryDisplay): boolean =>
  a.name === b.name && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;

const sameList = (a: BoundaryDisplay[], b: BoundaryDisplay[]): boolean =>
  a.length === b.length &&
  a.every((d, i) => d.id === b[i].id && d.primary === b[i].primary && sameDisplay(d, b[i]));

/** One Boundary session's displays: what it has, what it shows, what was asked. */
export class BoundaryDisplays {
  private state: BoundaryDisplaysState = { displays: [], shown: null, busy: null };
  private request: Request | null = null;
  /** The remembered choice was tried on this connection, or overruled. */
  private settled = false;
  /** A choice that could not be put back was mentioned once already. */
  private automaticFailureTold = false;
  /** The display last in the picture, kept over a lost link. */
  private last: BoundaryDisplay | null = null;

  constructor(
    private wanted: DisplayChoice | null,
    private readonly on: BoundaryDisplaysHandlers,
    private readonly timeoutMs = SWITCH_TIMEOUT_MS,
  ) {}

  /** The computer's list arrived. An empty one means the link is gone. */
  told(shown: number, displays: BoundaryDisplay[]): void {
    if (displays.length === 0) {
      this.dropRequest();
      this.settled = false;
      if (this.state.displays.length > 0) this.set({ displays: [], shown: null, busy: null });
      return;
    }

    const before = this.state;
    const now = displays.find((d) => d.id === shown) ?? null;
    // Ids hold for one connection only, so over a lost link the display is
    // recognised by what it is.
    const moved =
      now !== null &&
      this.last !== null &&
      (before.displays.length > 0 ? this.last.id !== now.id : !sameDisplay(this.last, now));
    if (now) this.last = now;

    const request = this.request;
    let failed = false;
    if (request) {
      if (shown === request.id) {
        this.dropRequest();
        if (now && !request.automatic) this.keep(now);
      } else if (!displays.some((d) => d.id === request.id) || sameList(before.displays, displays)) {
        // Gone, or the same list again with another display still shown,
        // which is how a computer says it could not. A list that changed is
        // news of its own and the answer may still be on its way.
        this.dropRequest();
        failed = true;
      }
    }
    this.set({ displays, shown: now ? shown : null, busy: this.request?.id ?? null });
    if (moved) this.on.switched();
    if (failed && request) this.fail(request);

    // Once a connection, on its first list, and never again: a computer that
    // refuses is not asked in a loop, and a choice made since is not undone.
    if (!this.settled) {
      this.settled = true;
      const want = findRemembered(this.wanted, displays);
      if (want && want.id !== shown) this.ask(want.id, true);
    }
  }

  /** The person picked a display. */
  choose(id: number): void {
    // One question at a time: the answer does not say which it belongs to.
    if (this.request) return;
    const display = this.state.displays.find((d) => d.id === id);
    if (!display) return;
    this.settled = true;
    if (id === this.state.shown) this.keep(display);
    else this.ask(id, false);
  }

  /** The view is going away. */
  stop(): void {
    this.dropRequest();
  }

  private keep(display: BoundaryDisplay): void {
    this.wanted = rememberDisplay(display);
    this.on.remember(this.wanted);
  }

  private ask(id: number, automatic: boolean): void {
    const index = orderDisplays(this.state.displays, true).findIndex((d) => d.id === id);
    const request: Request = {
      id,
      number: index < 0 ? null : index + 1,
      automatic,
      // A computer that says nothing at all must not leave the menu waiting.
      timer: setTimeout(() => this.giveUp(request), this.timeoutMs),
    };
    this.request = request;
    this.set({ ...this.state, busy: id });
    void this.on.send(id).then(
      (sent) => {
        if (!sent) this.giveUp(request);
      },
      () => this.giveUp(request),
    );
  }

  private giveUp(request: Request): void {
    if (this.request !== request) return;
    this.dropRequest();
    this.set({ ...this.state, busy: null });
    this.fail(request);
  }

  private fail(request: Request): void {
    // A choice put back on its own is mentioned once, not on every reconnect.
    if (request.automatic && this.automaticFailureTold) return;
    if (request.automatic) this.automaticFailureTold = true;
    this.on.failed(request.number);
  }

  private dropRequest(): void {
    if (this.request) clearTimeout(this.request.timer);
    this.request = null;
  }

  private set(state: BoundaryDisplaysState): void {
    this.state = state;
    this.on.changed(state);
  }
}
