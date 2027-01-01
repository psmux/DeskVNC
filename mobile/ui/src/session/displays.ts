/**
 * The displays of a Boundary computer, which sends one of them at a time:
 * what each is called here, which one a remembered choice means now, and the
 * asking and answering of a switch.
 *
 * The ids a computer gives its displays hold for one connection only, so a
 * choice is remembered by what the display was like, never by its id.
 */
import type { HostDisplay } from "../api/contract";

/** What is kept about a chosen display, to find it again next time. */
export interface DisplayChoice {
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  primary: boolean;
}

/** The displays in reading order, and the id of the one being shown. */
export interface Displays {
  list: HostDisplay[];
  shown: number;
}

/** Left to right, then top to bottom, so "Display 1" is the leftmost one. */
export function readingOrder(displays: HostDisplay[]): HostDisplay[] {
  return [...displays].sort((a, b) => a.x - b.x || a.y - b.y);
}

/** What the display at this place in reading order is called. */
export function displayLabel(index: number): string {
  return `Display ${index + 1}`;
}

export function displaySize(d: { width: number; height: number }): string {
  return `${d.width} \u00d7 ${d.height}`;
}

export function toChoice(d: HostDisplay): DisplayChoice {
  return { name: d.name, x: d.x, y: d.y, width: d.width, height: d.height, primary: d.primary };
}

/** A choice read back from storage, or null when it is not one. */
export function sanitizeChoice(v: unknown): DisplayChoice | null {
  if (!v || typeof v !== "object") return null;
  const { name, x, y, width, height, primary } = v as Record<string, unknown>;
  if (typeof name !== "string") return null;
  if (![x, y, width, height].every((n) => typeof n === "number" && Number.isFinite(n))) return null;
  return { name, x: x as number, y: y as number, width: width as number, height: height as number, primary: primary === true };
}

/**
 * The display a remembered choice means now: the one with its name and size,
 * else the one with its position and size, else none. Two monitors of the
 * same model share a name and a size, so then the position decides, and after
 * that whether it was the main one. If they still cannot be told apart it is
 * none, rather than a guess.
 */
export function matchDisplay(want: DisplayChoice, displays: HostDisplay[]): HostDisplay | null {
  const sized = displays.filter((d) => d.width === want.width && d.height === want.height);
  const placed = sized.find((d) => d.x === want.x && d.y === want.y) ?? null;
  const named = want.name ? sized.filter((d) => d.name === want.name) : [];
  if (named.length === 0) return placed;
  if (named.length === 1) return named[0];
  if (placed && named.includes(placed)) return placed;
  const alike = named.filter((d) => d.primary === want.primary);
  return alike.length === 1 ? alike[0] : null;
}

function same(a: HostDisplay, b: HostDisplay): boolean {
  return a.name === b.name && a.x === b.x && a.y === b.y && a.width === b.width && a.height === b.height;
}

function sameList(a: HostDisplay[], b: HostDisplay[]): boolean {
  return a.length === b.length && a.every((d, i) => d.id === b[i].id && d.primary === b[i].primary && same(d, b[i]));
}

/** How long a computer gets to answer before the switch counts as failed. */
export const SWITCH_TIMEOUT_MS = 10_000;

export interface DisplaySwitcherDeps {
  /** Ask the computer for a display. A rejection means it was never asked. */
  ask(id: number): Promise<void>;
  /** The list or the shown display changed. Null takes the choice away. */
  onDisplays(d: Displays | null): void;
  /** The picture is now that of another display. */
  onSwitched(): void;
  /** A display the person picked is not being shown. `label` is its name here. */
  onFailed(label: string): void;
  /** The choice to go back to on a new connection, if there is one. */
  recall(): DisplayChoice | null;
  /** The person picked this display and it is being shown. */
  remember(choice: DisplayChoice): void;
}

/**
 * One per session. Keeps one request on its way at a time, because an answer
 * only says what is shown and not which request it answers. A pick made in
 * the meantime waits for that answer, and the newest pick wins.
 */
export class DisplaySwitcher {
  private now: Displays | null = null;
  /** What the picture last showed, kept while the link is down. */
  private last: HostDisplay | null = null;
  private recalled = false;
  private asked: { id: number; label: string; person: boolean; timer: ReturnType<typeof setTimeout> } | null = null;
  private next: number | null = null;

  constructor(private readonly deps: DisplaySwitcherDeps) {}

  /** The computer said what it has and what it shows. */
  onList(displays: HostDisplay[], shown: number): void {
    if (displays.length === 0) {
      this.clear();
      return;
    }
    const before = this.now;
    const list = readingOrder(displays);
    this.now = { list, shown };
    this.deps.onDisplays(this.now);

    const at = list.find((d) => d.id === shown) ?? null;
    // Within one connection the id tells displays apart, so one that only
    // moved or changed size is not a switch. Across a reconnect it does not.
    const switched = before ? before.shown !== shown : !!at && !!this.last && !same(at, this.last);
    if (at) this.last = at;
    if (switched) this.deps.onSwitched();

    if (!this.recalled) {
      // Once per connection, whatever comes of it, so a computer that says
      // no is not asked again and again.
      this.recalled = true;
      const want = this.deps.recall();
      const found = want && matchDisplay(want, list);
      if (found && found.id !== shown) this.send(found.id, false);
      return;
    }

    const asked = this.asked;
    if (!asked) return;
    if (asked.id === shown) this.settle(true);
    // A list that changed while the request was on its way is news and not
    // the answer, unless the display asked for is gone from it.
    else if (!list.some((d) => d.id === asked.id) || (before && sameList(before.list, list))) this.settle(false);
  }

  /** The person picked a display. */
  pick(id: number): void {
    const d = this.now?.list.find((x) => x.id === id);
    if (!this.now || !d) return;
    if (this.asked) this.next = id;
    else if (id === this.now.shown) this.deps.remember(toChoice(d));
    else this.send(id, true);
  }

  /** The link is gone, and with it the list, its ids and any request. */
  clear(): void {
    if (this.asked) clearTimeout(this.asked.timer);
    this.asked = null;
    this.next = null;
    this.recalled = false;
    if (this.now) {
      this.now = null;
      this.deps.onDisplays(null);
    }
  }

  private send(id: number, person: boolean): void {
    const label = displayLabel(this.now?.list.findIndex((d) => d.id === id) ?? 0);
    const asked = { id, label, person, timer: setTimeout(() => this.asked === asked && this.settle(false), SWITCH_TIMEOUT_MS) };
    this.asked = asked;
    this.deps.ask(id).catch(() => {
      if (this.asked === asked) this.settle(false);
    });
  }

  private settle(ok: boolean): void {
    const asked = this.asked;
    if (!asked || !this.now) return;
    clearTimeout(asked.timer);
    this.asked = null;
    const next = this.next;
    this.next = null;
    // A newer pick is what the person wants now, so this one's outcome is
    // neither kept nor complained about.
    if (next !== null && next !== asked.id) {
      this.pick(next);
      return;
    }
    const d = this.now.list.find((x) => x.id === asked.id);
    // Picking the display that was already being asked for makes it theirs.
    const person = asked.person || next !== null;
    if (!person) return;
    if (ok && d) this.deps.remember(toChoice(d));
    else if (!ok) this.deps.onFailed(asked.label);
  }
}
