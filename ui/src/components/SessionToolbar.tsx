/** Floating pill session toolbar (PRD/05 §2): draggable anywhere in the window
 *  and docking flush when dropped near an edge, never able to leave the
 *  viewport, auto-fades to a chevron after 3s idle or when collapsed by hand,
 *  recalled by hover-at-edge or Ctrl/Cmd+Shift+M, which also puts it away
 *  again. Its position is remembered and shared by every mounted toolbar. */
import { routeBadge, routeWords } from "../lib/boundaryRoute";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { t } from "../i18n";
import type {
  BoundaryRoute,
  BoundarySound,
  DisplayOption,
  ProtocolKind,
  QualityPreset,
  ScalingMode,
  SessionState,
  SessionStats,
} from "../lib/types";
import { switchingText } from "../lib/boundaryDisplays";
import { displayLabel } from "../lib/displays";
import type { LocalCursor } from "../state/SettingsContext";
import type { CaptureStatus } from "../lib/tauri";
import { classNames, formatBps, fullscreenHint, isMac, modKeyLabel } from "../lib/util";
import { usePaneVisible } from "./Pane";
import {
  IconActivity, IconCamera, IconChevronDown, IconClipboard, IconDisconnect, IconEye,
  IconFile, IconGripVertical, IconKeyboard, IconMaximize, IconMinimize, IconMonitor, IconPin,
  IconCursor, IconRefresh, IconSearch, IconSplitDown, IconSplitRight, IconTabs, IconTerminal,
  IconVolume, IconVolumeOff,
} from "./icons";
import {
  revealTabs,
  SESSION_INSET_EVENT,
  useChromeHidden,
  useWindowFullscreen,
} from "../lib/fullscreen";

type Edge = "top" | "bottom" | "left" | "right";

interface ToolbarPos {
  /** The edge it is docked to, or null when floating free. */
  edge: Edge | null;
  /** Where along that edge its centre sits, 0..1. Unused while floating. */
  ratio: number;
  /** Top-left as a fraction of the viewport. Unused while docked. */
  x: number;
  y: number;
}

const POS_KEY = "deskvnc.toolbar.pos";
const PIN_KEY = "deskvnc.toolbar.pin";
const IDLE_MS = 3000;
/** Gap kept between the toolbar and the edges of the window. */
const MARGIN = 12;
/** Drag within this many pixels of an edge and it docks there. */
const SNAP_PX = 40;
/** Travel before a press counts as a drag rather than a click. */
const DRAG_SLOP = 4;

const DEFAULT_POS: ToolbarPos = { edge: "top", ratio: 0.5, x: 0.5, y: 0 };

const clamp = (v: number, lo: number, hi: number): number =>
  Math.min(Math.max(v, lo), hi);

/**
 * Stored positions predate free placement and carry only `{edge, ratio}`, so
 * anything missing is filled from the default rather than trusted: a `NaN`
 * left over from an older shape would put the toolbar nowhere at all. Junk
 * that is not JSON, or not an object, gives the default too.
 */
export function readPos(): ToolbarPos {
  try {
    const raw = localStorage.getItem(POS_KEY);
    if (raw) {
      const p = JSON.parse(raw) as Partial<ToolbarPos>;
      const edge =
        p.edge === "top" || p.edge === "bottom" || p.edge === "left" || p.edge === "right"
          ? p.edge
          : p.edge === null
            ? null
            : DEFAULT_POS.edge;
      // Every stored number is a fraction of the window, so anything outside
      // 0..1 is pulled back to the nearest edge rather than trusted.
      const num = (v: unknown, fallback: number): number =>
        typeof v === "number" && Number.isFinite(v) ? clamp(v, 0, 1) : fallback;
      return {
        edge,
        ratio: num(p.ratio, DEFAULT_POS.ratio),
        x: num(p.x, DEFAULT_POS.x),
        y: num(p.y, DEFAULT_POS.y),
      };
    }
  } catch {
    /* default below */
  }
  return DEFAULT_POS;
}

const readPinned = (): boolean => localStorage.getItem(PIN_KEY) === "1";

/**
 * Where the toolbar sits, and whether it stays put, is one preference for the
 * whole app. In tabbed view several toolbars are mounted at once and each one
 * took its own snapshot when it mounted, so dragging the toolbar in one tab
 * left every other tab's where it was until the app restarted. A `storage`
 * event does not fire in the document that wrote the value, so the writer has
 * to tell its siblings itself.
 */
const layoutListeners = new Set<() => void>();

function storeLayout(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* storage unavailable, the position is simply not remembered */
  }
  for (const notify of layoutListeners) notify();
}

export interface SessionToolbarProps {
  desktopName: string;
  /**
   * Which protocol this session speaks. Four rows differ, and each for its
   * own reason, written out where it is gated rather than as a list here.
   */
  protocol: ProtocolKind;
  state: SessionState;
  stats: SessionStats | null;
  /** A Boundary session's route, shown with the status figures. */
  boundaryRoute?: BoundaryRoute | null;
  /** A Boundary session's sound: a mute button while its computer offers any. */
  boundarySound?: BoundarySound | null;
  onBoundarySound?: (on: boolean) => void;
  scalingMode: ScalingMode;
  zoom: number;
  quality: QualityPreset;
  bwLevels: number;
  passthrough: boolean;
  /** Live native-capture state from the shell (PRD/06 §3 Tier 2). */
  captureStatus: CaptureStatus;
  viewOnly: boolean;
  recallSignal: number;
  onScalingMode: (m: ScalingMode) => void;
  onZoom: (z: number) => void;
  zoomLocked: boolean;
  onZoomLocked: (locked: boolean) => void;
  edgePan: boolean;
  onEdgePan: (on: boolean) => void;
  /**
   * Rows for the Displays menu: real monitors, or synthetic splits, already
   * in the order to show them. Ordered by the caller so this menu and the
   * native View ▸ Displays submenu number the monitors the same way.
   */
  screens: DisplayOption[];
  /** True when `screens` is the server's own layout rather than guesses. */
  layoutKnown: boolean;
  /** Selected option id, or null for the whole desktop. */
  displayId: number | null;
  onDisplay: (id: number | null) => void;
  /** Boundary only: the display asked for, until the computer answers. */
  displayBusyId?: number | null;
  /** Boundary only: what to say when there is no display to choose. */
  displaysNote?: string | null;
  /** Scrollbars over a desktop bigger than the window (issue #139). */
  scrollbars: boolean;
  onScrollbars: (on: boolean) => void;
  /** Re-run the monitor-seam detector (only offered when the layout is guessed). */
  onDetectDisplays: () => void;
  showRemoteCursor: boolean;
  onShowRemoteCursor: (show: boolean) => void;
  localCursor: LocalCursor;
  onLocalCursor: (mode: LocalCursor) => void;
  onQuality: (q: QualityPreset) => void;
  alwaysRefresh: boolean;
  onAlwaysRefresh: (enabled: boolean) => void;
  onBwLevels: (levels: number) => void;
  onPassthrough: (v: boolean) => void;
  /** Open the "why we need Accessibility" explainer before any OS prompt. */
  onCapturePermission: () => void;
  onSendCombo: (combo: "ctrl-alt-del" | "cmd-tab" | "win" | "alt-f4" | "escape") => void;
  onClipboardSend: () => void;
  /** Open the dual-pane file manager (PRD/08 §3.2). */
  onFiles: () => void;
  /**
   * `null` while the SSH probe is still running, `false` when SSH is
   * unreachable, the button is then disabled with an explanation rather than
   * hidden, so "why can't I send files?" has an answer (PRD/08 §5).
   */
  filesAvailable: boolean | null;
  /** Open a remote shell (ssh-core). Same reachability gate as `onFiles`. */
  onTerminal: () => void;
  terminalAvailable: boolean | null;
  onFullscreen: () => void;
  onViewOnly: (v: boolean) => void;
  onScreenshot: () => void;
  onRefresh: () => void;
  onDisconnect: () => void;
  /**
   * Divide this pane, putting the new one to the right or underneath.
   *
   * Absent for a session in a window of its own, where there are no panes to
   * divide and the buttons are simply not drawn.
   */
  onSplit?: (dir: "row" | "column") => void;
  /**
   * The box the toolbar has to stay inside, in viewport coordinates.
   *
   * Omitted for a session that has the window to itself, where the box is the
   * window less whatever `--session-inset-top` reserves at the top. A session
   * in a split pane passes its pane's rectangle instead, so the bar belongs to
   * the view it controls rather than floating over a neighbour and offering
   * that machine's disconnect button to the wrong desktop.
   */
  frame?: { x: number; y: number; width: number; height: number };
}

export function SessionToolbar(props: SessionToolbarProps): ReactNode {
  const [pos, setPos] = useState<ToolbarPos>(readPos);
  const [pinned, setPinned] = useState<boolean>(readPinned);
  /** Latest position, for the drag handler to persist on drop. */
  const posRef = useRef(pos);
  posRef.current = pos;
  const owns = usePaneVisible();
  const fullscreen = useWindowFullscreen();
  const chromeHidden = useChromeHidden();

  // Follow the shared layout while other tabs' toolbars are mounted alongside.
  useEffect(() => {
    const sync = (): void => {
      setPos(readPos());
      setPinned(readPinned());
    };
    layoutListeners.add(sync);
    return () => {
      layoutListeners.delete(sync);
    };
  }, []);

  const [collapsed, setCollapsed] = useState(false);
  const [openMenu, setOpenMenu] = useState<string | null>(null);
  const switchingDisplay = props.displayBusyId != null;
  const idleTimer = useRef(0);
  const dragging = useRef(false);
  /** Read inside callbacks that must not collapse an already-collapsed bar. */
  const collapsedRef = useRef(collapsed);
  collapsedRef.current = collapsed;

  /**
   * Keeping the toolbar on screen needs three numbers the CSS cannot supply:
   * how big the window is, how big the toolbar is, and how much room the shell
   * chrome takes at the top. Clamping the anchor point alone is not enough,
   * because the anchor is the toolbar's centre; the box around it is what has
   * to stay inside, and it changes width as buttons appear and disappear.
   */
  const [windowSize, setWindowSize] = useState(() => ({
    w: window.innerWidth,
    h: window.innerHeight,
  }));
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [windowInsetTop, setWindowInsetTop] = useState(0);

  useEffect(() => {
    const measure = (): void => {
      setWindowSize({ w: window.innerWidth, h: window.innerHeight });
      const raw = getComputedStyle(document.documentElement).getPropertyValue(
        "--session-inset-top",
      );
      setWindowInsetTop(parseFloat(raw) || 0);
    };
    measure();
    window.addEventListener("resize", measure);
    window.addEventListener(SESSION_INSET_EVENT, measure);
    return () => {
      window.removeEventListener("resize", measure);
      window.removeEventListener(SESSION_INSET_EVENT, measure);
    };
  }, [owns]);

  /**
   * Everything below works in coordinates local to whatever the toolbar is
   * confined to, so a pane and a whole window are the same problem with
   * different numbers. `origin` is what turns the answer back into the
   * viewport coordinates a `position: fixed` box wants.
   *
   * A pane rectangle already starts below the tab strip, so a framed toolbar
   * normally needs no inset of its own; the shell's inset only exists to keep a
   * window-wide toolbar off the tabs. In full screen the tabs come back drawn
   * over the panes (issue #104), and then the part of the inset that reaches
   * into the pane is what a framed toolbar has to keep clear of.
   */
  const { frame } = props;
  const origin = useMemo(
    () => (frame ? { x: frame.x, y: frame.y } : { x: 0, y: 0 }),
    [frame],
  );
  const viewport = useMemo(
    () => (frame ? { w: frame.width, h: frame.height } : windowSize),
    [frame, windowSize],
  );
  const insetTop = frame ? Math.max(0, windowInsetTop - frame.y) : windowInsetTop;

  // The collapsed chevron is a fraction of the width of the open toolbar, and
  // the open one grows and shrinks with the capture badge, so the box is
  // measured as it renders rather than assumed.
  const rootRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const ro = new ResizeObserver(([entry]) => {
      const r = entry.contentRect;
      setSize((prev) =>
        Math.abs(prev.w - r.width) < 0.5 && Math.abs(prev.h - r.height) < 0.5
          ? prev
          : { w: r.width, h: r.height },
      );
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [collapsed]);

  /**
   * Measure after every render as well, not only when the observer says so.
   *
   * The observer covers a box that changes without us re-rendering (a font
   * finishing loading, say). This covers the reverse, and it is the case that
   * matters: the width decides whether the bar fits its pane at all, and a
   * measurement that never arrives leaves it drawn across the pane next door.
   * `setSize` returns the previous object when nothing moved, so a render that
   * changes nothing costs one `getBoundingClientRect` and no second pass.
   */
  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    setSize((prev) =>
      Math.abs(prev.w - r.width) < 0.5 && Math.abs(prev.h - r.height) < 0.5
        ? prev
        : { w: r.width, h: r.height },
    );
  });

  const collapse = useCallback((): void => {
    if (collapsedRef.current) return;
    window.clearTimeout(idleTimer.current);
    setOpenMenu(null);
    setCollapsed(true);
  }, []);

  const expand = useCallback((): void => setCollapsed(false), []);

  /**
   * True while the pointer is over the toolbar.
   *
   * Auto-hide is driven by `pointermove`, so a pointer RESTING on the
   * toolbar generates no events and the thing collapsed out from under the
   * cursor, which is the one moment it is obviously wanted.
   */
  const hovering = useRef(false);

  const armIdle = useCallback((): void => {
    window.clearTimeout(idleTimer.current);
    idleTimer.current = window.setTimeout(() => {
      if (!pinned && !dragging.current && !hovering.current) collapse();
    }, IDLE_MS);
  }, [pinned, collapse]);

  // Only the focused pane's toolbar watches the pointer. A toolbar belonging to
  // any other pane is not drawn at all, and one that still ran this would reset
  // an idle timer on every mouse move for a bar nobody can see.
  useEffect(() => {
    if (!owns) return;
    armIdle();
    const wake = (): void => armIdle();
    window.addEventListener("pointermove", wake);
    return () => {
      window.removeEventListener("pointermove", wake);
      window.clearTimeout(idleTimer.current);
    };
  }, [armIdle, owns]);

  /**
   * Show/hide via the hotkey (the parent bumps `recallSignal`). It toggles, so
   * the chord that calls the toolbar back also puts it away; the effect has to
   * act only on a genuine bump, since `armIdle` and `collapsed` change its
   * identity too and re-running on those would flip the toolbar unbidden.
   */
  const lastRecall = useRef(props.recallSignal);
  useEffect(() => {
    if (props.recallSignal === lastRecall.current) return;
    lastRecall.current = props.recallSignal;
    if (collapsed) {
      expand();
      armIdle();
    } else {
      collapse();
    }
  }, [props.recallSignal, collapsed, expand, collapse, armIdle]);

  useEffect(() => {
    if (openMenu === null) return;
    const close = (e: PointerEvent): void => {
      if (!rootRef.current?.contains(e.target as Node)) setOpenMenu(null);
    };
    window.addEventListener("pointerdown", close);
    return () => window.removeEventListener("pointerdown", close);
  }, [openMenu]);

  // ------------------------------------------------------------------ drag

  /**
   * The rectangle the toolbar's top-left corner is allowed to occupy.
   *
   * `--session-inset-top` is how much room the shell's own chrome takes: in
   * tabbed view the top of the viewport is the tab strip, and a toolbar placed
   * over it would swallow the clicks meant for the tabs. A session window
   * publishes nothing and the inset is simply zero.
   *
   * The `Math.max` guards a window narrower than the toolbar, where the lower
   * bound would otherwise exceed the upper one and clamp would return the
   * wrong end. Pinning it to the near edge at least keeps the drag handle
   * reachable.
   */
  const bounds = useMemo(() => {
    const minX = MARGIN;
    const minY = insetTop + MARGIN;
    return {
      minX,
      minY,
      maxX: Math.max(minX, viewport.w - size.w - MARGIN),
      maxY: Math.max(minY, viewport.h - size.h - MARGIN),
    };
  }, [viewport, size, insetTop]);

  const boundsRef = useRef(bounds);
  boundsRef.current = bounds;
  const sizeRef = useRef(size);
  sizeRef.current = size;
  const viewportRef = useRef(viewport);
  viewportRef.current = viewport;
  const originRef = useRef(origin);
  originRef.current = origin;

  /**
   * Drag the whole toolbar by whatever was grabbed: the grip when open, the
   * chevron itself when collapsed.
   *
   * The chevron is also the button that reopens the toolbar, so a press has to
   * mean one thing or the other. Nothing moves until the pointer has travelled
   * `DRAG_SLOP`, and a press that never gets that far is left alone to become
   * an ordinary click. `draggedRef` then tells that click to stand down, since
   * the browser still fires one after a drag that begins and ends on the same
   * element. It is cleared on a timer rather than in the click handler so a
   * drag which ends elsewhere, firing no click at all, cannot leave the flag
   * raised and swallow the next real one.
   */
  const draggedRef = useRef(false);

  const beginDrag = (e: React.PointerEvent): void => {
    e.preventDefault();
    dragging.current = true;
    draggedRef.current = false;
    (e.target as HTMLElement).setPointerCapture?.(e.pointerId);
    // Grab the toolbar where it was actually taken hold of, so it does not
    // jump to centre itself under the pointer on the first move.
    const rect = rootRef.current?.getBoundingClientRect();
    const grabX = rect ? e.clientX - rect.left : 0;
    const grabY = rect ? e.clientY - rect.top : 0;
    const fromX = e.clientX;
    const fromY = e.clientY;

    const move = (ev: PointerEvent): void => {
      if (!draggedRef.current) {
        if (Math.hypot(ev.clientX - fromX, ev.clientY - fromY) < DRAG_SLOP) return;
        draggedRef.current = true;
      }
      const { w: W, h: H } = viewportRef.current;
      const { w, h } = sizeRef.current;
      const b = boundsRef.current;
      // The pointer speaks viewport coordinates; the bounds are local to
      // whatever the toolbar is confined to, so meet in the middle.
      const o = originRef.current;
      const left = clamp(ev.clientX - grabX - o.x, b.minX, b.maxX);
      const top = clamp(ev.clientY - grabY - o.y, b.minY, b.maxY);

      // Distance from each edge of the window to the matching edge of the box.
      const dTop = top - b.minY;
      const dBottom = b.maxY - top;
      const dLeft = left - b.minX;
      const dRight = b.maxX - left;
      const nearest = Math.min(dTop, dBottom, dLeft, dRight);

      // Fractions of a window that has no size yet would be NaN or Infinity.
      const x = W > 0 ? clamp(left / W, 0, 1) : DEFAULT_POS.x;
      const y = H > 0 ? clamp(top / H, 0, 1) : DEFAULT_POS.y;

      if (nearest > SNAP_PX) {
        setPos({ edge: null, ratio: 0, x, y });
        return;
      }
      let edge: Edge = "top";
      if (nearest === dBottom) edge = "bottom";
      else if (nearest === dLeft) edge = "left";
      else if (nearest === dRight) edge = "right";
      // Store the centre along the edge, so the dock survives a resize.
      const span = edge === "top" || edge === "bottom" ? W : H - insetTop;
      const centre =
        edge === "top" || edge === "bottom" ? left + w / 2 : top + h / 2 - insetTop;
      setPos({ edge, ratio: clamp(span > 0 ? centre / span : 0.5, 0, 1), x, y });
    };

    const up = (): void => {
      dragging.current = false;
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (draggedRef.current) {
        // Through a ref, not a `setPos` updater: an updater has to be pure,
        // and this one now tells the other mounted toolbars about the move.
        storeLayout(POS_KEY, JSON.stringify(posRef.current));
        // Outlives the click the browser is about to fire, then stops being
        // able to suppress anything.
        window.setTimeout(() => {
          draggedRef.current = false;
        }, 0);
      }
      armIdle();
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  };

  /**
   * Absolute placement, always clamped to `bounds`.
   *
   * Everything resolves to a plain left/top with no centring transform: the
   * old version anchored the toolbar's *centre* and clamped that, which let
   * half the box hang outside the window with the drag handle out of reach.
   * Clamping the corner is what actually keeps it on screen.
   */
  const style = useMemo((): React.CSSProperties => {
    const { w: W, h: H } = viewport;
    const { w, h } = size;
    const b = bounds;
    let left: number;
    let top: number;
    switch (pos.edge) {
      case "top":
      case "bottom":
        left = clamp(pos.ratio * W - w / 2, b.minX, b.maxX);
        top = pos.edge === "top" ? b.minY : b.maxY;
        break;
      case "left":
      case "right":
        left = pos.edge === "left" ? b.minX : b.maxX;
        top = clamp(insetTop + pos.ratio * (H - insetTop) - h / 2, b.minY, b.maxY);
        break;
      default:
        left = clamp(pos.x * W, b.minX, b.maxX);
        top = clamp(pos.y * H, b.minY, b.maxY);
    }
    // `max-content` keeps the toolbar's width from depending on where it sits.
    // With an automatic width a fixed box only gets the room between `left`
    // and the right side of the window, and this bar wraps to fit it. Docked
    // right, `left` is the window width less the measured width, so each
    // measurement handed the bar a little more room, it grew into it, was
    // measured again, and React gave up after fifty rounds with error #185
    // (issue #35). The inner `maxWidth` still folds it in a narrow window.
    return {
      position: "fixed",
      zIndex: 30,
      left: origin.x + left,
      top: origin.y + top,
      width: "max-content",
    };
  }, [pos, viewport, size, insetTop, bounds, origin]);

  // Floating toolbars open their menus downwards unless they sit low enough
  // that the menu would run off the bottom.
  const menuBelow =
    pos.edge === "bottom"
      ? false
      : pos.edge !== null || style.top === undefined
        ? true
        : Number(style.top) - origin.y < viewport.h * 0.6;

  // Zero means "never measured", not "instant": the core leaves it at 0 until
  // a probe completes, and a session showing a confident "0ms" while the real
  // round trip was ~290ms is worse than showing nothing (issue #1).
  const rtt = props.stats?.rtt_ms ?? null;
  const latency = rtt !== null && rtt > 0 ? rtt : null;
  const latencyColor =
    latency === null ? "bg-tertiary/50" : latency < 40 ? "bg-success" : latency < 120 ? "bg-warning" : "bg-danger";

  const capturing = props.captureStatus.state === "active";

  if (collapsed) {
    // The capture indicator survives collapse on purpose: PRD/06 §3 requires
    // the user to always be able to see that their keyboard is grabbed.
    return (
      <div ref={rootRef} style={style} className="flex items-center gap-1.5">
        <button
          type="button"
          aria-label={`Show session toolbar (${modKeyLabel}⇧M), drag to move`}
          title={`Show session toolbar (${modKeyLabel}⇧M), drag to move`}
          className="fade-in cursor-grab touch-none rounded-pill border border-subtle bg-raised/90 px-3 py-0.5 text-tertiary shadow-(--shadow-tile) backdrop-blur transition-shadow duration-150 hover:text-primary hover:shadow-(--shadow-glow) active:cursor-grabbing"
          onPointerDown={beginDrag}
          onClick={() => {
            // A drag that began here also ends in a click; only a real one
            // reopens the toolbar. Keyboard activation fires no pointer
            // events, so the flag is false and Enter/Space still work.
            if (!draggedRef.current) expand();
          }}
        >
          <IconChevronDown size={14} className={menuBelow ? "" : "rotate-180"} />
        </button>
        {capturing ? <CaptureIndicator compact /> : null}
      </div>
    );
  }

  return (
    <div ref={rootRef} style={style}>
      <div
        role="toolbar"
        aria-label="Session controls"
        onPointerEnter={() => {
          hovering.current = true;
          window.clearTimeout(idleTimer.current);
        }}
        onPointerLeave={() => {
          hovering.current = false;
          armIdle();
        }}
        /*
         * Wrap onto a second row rather than run off the edge.
         *
         * The bar is a single flex row of two dozen controls and is `position:
         * fixed`, so nothing about the layout stops it growing straight past
         * the side of its pane and then past the side of the window, taking
         * the controls at that end out of reach. Clamping the corner keeps the
         * left of it on screen, which is not the same as keeping all of it on
         * screen. Given a width to work within it now folds instead, which is
         * what the rounded pill was always able to do and never asked to.
         */
        style={{ maxWidth: Math.max(160, viewport.w - 2 * MARGIN) }}
        className="fade-in flex flex-wrap items-center justify-center gap-0.5 rounded-lg border border-subtle bg-raised/95 px-1.5 py-1 shadow-(--shadow-pop) backdrop-blur transition-shadow duration-150 hover:shadow-(--shadow-glow)"
      >
        <button
          type="button"
          aria-label="Drag to move toolbar"
          className="cursor-grab px-0.5 text-tertiary active:cursor-grabbing"
          onPointerDown={beginDrag}
        >
          <IconGripVertical size={14} />
        </button>

        {/* connection status */}
        <ToolButton
          label={props.boundaryRoute ? `Connection status: ${routeWords(props.boundaryRoute)}` : "Connection status"}
          active={openMenu === "status"}
          onClick={() => setOpenMenu(openMenu === "status" ? null : "status")}
        >
          <span className={`h-2 w-2 rounded-full ${latencyColor}`} />
          {/* Fixed width, right-aligned: the figure changes every second, and
              letting it size itself made the whole toolbar twitch sideways as
              the reading moved between "-", "9ms" and "290ms". */}
          <span className="inline-block w-[5ch] text-right text-xs tabular-nums text-secondary">
            {latency !== null ? `${Math.round(latency)}ms` : "-"}
          </span>
          {props.boundaryRoute ? (
            <span className="rounded border border-subtle px-1 text-[10px] font-medium leading-4 text-secondary">
              {routeBadge(props.boundaryRoute)}
            </span>
          ) : null}
        </ToolButton>

        {props.boundarySound?.available ? (
          <ToolButton
            label={soundLabel(props.boundarySound)}
            toggled={props.boundarySound.on && props.boundarySound.allowed}
            disabled={!props.boundarySound.allowed}
            onClick={() => props.onBoundarySound?.(!props.boundarySound?.on)}
          >
            {props.boundarySound.on && props.boundarySound.allowed ? <IconVolume size={15} /> : <IconVolumeOff size={15} />}
          </ToolButton>
        ) : null}

        <Divider />

        <ToolButton label="Scaling" active={openMenu === "scale"} onClick={() => setOpenMenu(openMenu === "scale" ? null : "scale")}>
          <IconSearch size={15} />
          <span className="text-xs text-secondary">
            {props.scalingMode === "custom" ? `${Math.round(props.zoom * 100)}%` : scaleLabel(props.scalingMode)}
          </span>
        </ToolButton>

        <ToolButton label="Displays" active={openMenu === "displays"} onClick={() => setOpenMenu(openMenu === "displays" ? null : "displays")}>
          <IconMonitor size={15} />
          {props.displayId !== null ? (
            <span
              className={classNames("text-xs text-secondary", switchingDisplay && "animate-pulse")}
              aria-busy={switchingDisplay || undefined}
            >
              {displayBadge(props.screens, props.displayId)}
            </span>
          ) : null}
        </ToolButton>

        <ToolButton
          label="Pointers"
          active={openMenu === "pointer"}
          onClick={() => setOpenMenu(openMenu === "pointer" ? null : "pointer")}
        >
          <IconCursor size={15} />
        </ToolButton>

        <ToolButton label="Quality" active={openMenu === "quality"} onClick={() => setOpenMenu(openMenu === "quality" ? null : "quality")}>
          <IconActivity size={15} />
          <span className="text-xs uppercase text-secondary">{props.quality === "bw" ? "B&W" : props.quality}</span>
        </ToolButton>

        <ToolButton
          label={captureButtonLabel(props.captureStatus, props.passthrough)}
          active={openMenu === "keyboard"}
          toggled={capturing}
          onClick={() => setOpenMenu(openMenu === "keyboard" ? null : "keyboard")}
        >
          <IconKeyboard size={15} />
          {props.passthrough ? (
            <span
              className={classNames(
                "h-1.5 w-1.5 rounded-full",
                capturing
                  ? "bg-accent"
                  : props.captureStatus.state === "inactive"
                    ? "bg-tertiary"
                    : "bg-warning",
              )}
            />
          ) : null}
        </ToolButton>

        {capturing ? <CaptureIndicator /> : null}

        <ToolButton label="Send clipboard to remote" onClick={props.onClipboardSend}>
          <IconClipboard size={15} />
        </ToolButton>

        <ToolButton
          label={
            props.filesAvailable === true
              ? "File transfer (SFTP)"
              : props.filesAvailable === null
                ? "Checking whether SSH is available on this computer…"
                : "File transfer needs SSH on the remote computer, and it isn't reachable on this one"
          }
          disabled={props.filesAvailable !== true}
          onClick={props.onFiles}
        >
          <IconFile size={15} />
        </ToolButton>

        <ToolButton
          label={
            props.terminalAvailable === true
              ? "Terminal (SSH)"
              : props.terminalAvailable === null
                ? "Checking whether SSH is available on this computer…"
                : "Terminal needs SSH on the remote computer, and it isn't reachable on this one"
          }
          disabled={props.terminalAvailable !== true}
          onClick={props.onTerminal}
        >
          <IconTerminal size={15} />
        </ToolButton>

        <Divider />

        <ToolButton
          label={
            fullscreen
              ? `${t("Exit full screen")} (${fullscreenHint})`
              : `Fullscreen (${fullscreenHint})`
          }
          onClick={props.onFullscreen}
        >
          {fullscreen ? <IconMinimize size={15} /> : <IconMaximize size={15} />}
        </ToolButton>

        {/* Full screen hides the tab strip (issue #104). The top edge of the
            window brings it back too, but on macOS the menu bar claims that
            edge, so the tabs are one click away here as well. */}
        {chromeHidden ? (
          <ToolButton label={t("Show tabs")} onClick={revealTabs}>
            <IconTabs size={15} />
          </ToolButton>
        ) : null}

        {/* Only a session shown in a tab has panes to divide. A window has
            nothing to put a second desktop beside. */}
        {props.onSplit ? (
          <>
            <ToolButton
              label={`Split right (${modKeyLabel}⌥D)`}
              onClick={() => props.onSplit?.("row")}
            >
              <IconSplitRight size={15} />
            </ToolButton>
            <ToolButton
              label={`Split down (${modKeyLabel}⌥⇧D)`}
              onClick={() => props.onSplit?.("column")}
            >
              <IconSplitDown size={15} />
            </ToolButton>
          </>
        ) : null}

        <ToolButton
          label={props.viewOnly ? "View only: on, click to allow input" : "View only: off, click to block input"}
          toggled={props.viewOnly}
          onClick={() => props.onViewOnly(!props.viewOnly)}
        >
          <IconEye size={15} />
        </ToolButton>

        <ToolButton label="Save screenshot" onClick={props.onScreenshot}>
          <IconCamera size={15} />
        </ToolButton>

        <ToolButton label="Request full screen refresh" onClick={props.onRefresh}>
          <IconRefresh size={15} />
        </ToolButton>

        <ToolButton
          label={pinned ? "Unpin toolbar (allow auto-hide)" : "Pin toolbar (stay visible)"}
          toggled={pinned}
          onClick={() => {
            const v = !pinned;
            setPinned(v);
            storeLayout(PIN_KEY, v ? "1" : "0");
          }}
        >
          <IconPin size={15} />
        </ToolButton>

        {/* Auto-hide only ever arrives on its own schedule, and a pinned
            toolbar never hides at all, so put it away by hand from here. */}
        <ToolButton label={`Collapse toolbar (${modKeyLabel}⇧M)`} onClick={collapse}>
          <IconChevronDown size={15} className={menuBelow ? "rotate-180" : ""} />
        </ToolButton>

        <Divider />

        <ToolButton
          label="Disconnect (leaves the remote machine running)"
          danger
          onClick={props.onDisconnect}
        >
          <IconDisconnect size={15} />
        </ToolButton>
      </div>

      {/* menus */}
      {openMenu ? (
        <div
          className={classNames(
            "absolute left-1/2 min-w-52 -translate-x-1/2 rounded-md border border-subtle bg-raised p-1.5 shadow-(--shadow-pop)",
            menuBelow ? "top-full mt-2" : "bottom-full mb-2",
          )}
          role="menu"
        >
          {openMenu === "status" ? (
            <div className="w-60 px-2.5 py-1.5">
              <SessionStatusDetails stats={props.stats} desktopName={props.desktopName} route={props.boundaryRoute ?? null} />
            </div>
          ) : null}
          {openMenu === "scale" ? (
            <div>
              {(["fit", "aspect-fit", "fit-height", "actual"] as ScalingMode[]).map((m) => (
                <MenuRow key={m} selected={props.scalingMode === m} onClick={() => props.onScalingMode(m)}>
                  {scaleLabel(m)}
                </MenuRow>
              ))}
              <MenuRow selected={props.scalingMode === "custom"} onClick={() => props.onScalingMode("custom")}>
                Custom zoom
              </MenuRow>
              <div className="flex items-center gap-2 px-2.5 py-1.5">
                <input
                  type="range"
                  min={25}
                  max={400}
                  step={5}
                  value={Math.round(props.zoom * 100)}
                  aria-label="Zoom percentage"
                  className="flex-1 accent-(--accent)"
                  onChange={(e) => props.onZoom(parseInt(e.target.value, 10) / 100)}
                />
                <span className="w-11 text-right text-xs tabular-nums text-secondary">
                  {Math.round(props.zoom * 100)}%
                </span>
              </div>
              {/*
                This was disabled for RDP with a note saying the Display Update
                channel was not spoken yet. It is: MS-RDPEDISP has been
                implemented and tested for a while, and the native View menu
                never gated the same row, so the two disagreed.
              */}
              <MenuRow
                selected={props.scalingMode === "remote-resize"}
                onClick={() => props.onScalingMode("remote-resize")}
              >
                Remote resize (match window)
              </MenuRow>
              {props.protocol === "rdp" ? (
                <p className="px-2.5 pb-1 text-2xs text-tertiary">
                  View, then Resolution, also sets the remote desktop to a fixed
                  size.
                </p>
              ) : null}
              <MenuRow
                selected={props.zoomLocked}
                onClick={() => props.onZoomLocked(!props.zoomLocked)}
              >
                Lock zoom (ignore pinch)
              </MenuRow>
              <MenuRow selected={props.edgePan} onClick={() => props.onEdgePan(!props.edgePan)}>
                Pan by moving to edges
              </MenuRow>
              <MenuRow
                selected={props.scrollbars}
                onClick={() => props.onScrollbars(!props.scrollbars)}
              >
                Show scrollbars
              </MenuRow>
              {props.scrollbars ? (
                <p className="px-2.5 pb-1 text-2xs text-tertiary">
                  {isMac ? "Cmd" : "Ctrl"}+Shift+wheel scrolls the view; the wheel
                  alone still scrolls the remote desktop.
                </p>
              ) : null}
            </div>
          ) : null}
          {openMenu === "pointer" ? (
            <div>
              <p className="px-2.5 pt-1.5 pb-1 text-2xs uppercase tracking-wide text-tertiary">
                Remote pointer
              </p>
              <MenuRow
                selected={props.showRemoteCursor}
                onClick={() => props.onShowRemoteCursor(!props.showRemoteCursor)}
              >
                Show the remote pointer
              </MenuRow>
              <p className="px-2.5 pt-2 pb-1 text-2xs uppercase tracking-wide text-tertiary">
                My pointer
              </p>
              {(
                [
                  ["standard", "Standard arrow"],
                  ["dot", "Dot"],
                  ["off", "Hidden"],
                ] as [LocalCursor, string][]
              ).map(([mode, label]) => (
                <MenuRow
                  key={mode}
                  selected={props.localCursor === mode}
                  onClick={() => props.onLocalCursor(mode)}
                >
                  {label}
                </MenuRow>
              ))}
            </div>
          ) : null}
          {openMenu === "displays" && props.protocol === "boundary" ? (
            // One display at a time, as the computer lists them: no whole
            // desktop to go back to, and nothing to detect or guess.
            <div>
              {props.screens.map((s, i) => (
                <MenuRow
                  key={s.id}
                  selected={props.displayId === s.id}
                  disabled={switchingDisplay}
                  onClick={() => props.onDisplay(s.id)}
                >
                  {displayLabel(s, i)}
                  {props.displayBusyId === s.id ? (
                    <span className="ml-auto pl-3 text-2xs text-tertiary">{switchingText()}</span>
                  ) : null}
                </MenuRow>
              ))}
              {props.displaysNote ? (
                <p className="px-2.5 py-1 text-2xs text-tertiary">{props.displaysNote}</p>
              ) : null}
            </div>
          ) : openMenu === "displays" ? (
            <div>
              <MenuRow selected={props.displayId === null} onClick={() => props.onDisplay(null)}>
                All displays
              </MenuRow>
              {!props.layoutKnown && props.screens.length > 0 ? (
                <p className="px-2.5 pt-2 pb-1 text-2xs uppercase tracking-wide text-tertiary">
                  Split this desktop
                </p>
              ) : null}
              {props.screens.map((s, i) => (
                <MenuRow
                  key={s.id}
                  selected={props.displayId === s.id}
                  onClick={() => props.onDisplay(s.id)}
                >
                  {displayLabel(s, i)}
                </MenuRow>
              ))}
              {/*
                A Remote Desktop session without multiple monitors negotiated
                is genuinely one display, not a wide framebuffer with monitors
                hidden inside it, so cutting it in half by width would be
                inventing monitors. The line that replaces the detector points
                at the setting that fills this menu instead of leaving it
                empty.
              */}
              {!props.layoutKnown && props.protocol === "rdp" ? (
                <p className="px-2.5 py-1 text-2xs text-tertiary">
                  This session is using a single display. Turn on “Use all of my
                  monitors” in this computer's settings to use more.
                </p>
              ) : !props.layoutKnown ? (
                <>
                  <MenuRow onClick={props.onDetectDisplays}>Detect displays again</MenuRow>
                  <p className="px-2.5 py-1 text-2xs text-tertiary">
                    {props.screens.length > 0
                      ? "This server does not say where its monitors meet: detection reads the picture, the other cuts are guesses by width."
                      : "This server has not described its monitors, so the whole desktop is one display."}
                  </p>
                </>
              ) : null}
            </div>
          ) : null}
          {openMenu === "quality" ? (
            <div>
              {/*
                One list, named for the trade the person is actually making.
                These used to be split into a "Network" list (Auto / LAN / WAN)
                and a "Quality" list (Auto / High / Medium / Low / B&W) that
                called the same setter with the same five values, so the same
                choice appeared twice under two different vocabularies and
                neither said what it costs you. They are named for the trade
                now: picture sharpness against how quickly the screen answers
                you.

                Auto is the honest default and does both. It keeps the picture
                sharp while the client can afford it, and steps down while the
                client is genuinely saturated (measured as the fraction of each
                second spent handling updates), then comes back up. A video
                playing on the remote is the case that needs it: measured on a
                real one, the menu you right-click for went from 2208 ms to
                346 ms because Auto dropped the quality on its own.
              */}
              <p className="px-2.5 py-1 text-2xs text-tertiary">Picture vs response</p>
              <MenuRow selected={props.quality === "auto"} onClick={() => props.onQuality("auto")}>
                Auto — sharp when idle, faster under load
              </MenuRow>
              <MenuRow selected={props.quality === "high"} onClick={() => props.onQuality("high")}>
                Sharp — best picture, never adapts
              </MenuRow>
              <MenuRow selected={props.quality === "medium"} onClick={() => props.onQuality("medium")}>
                Balanced
              </MenuRow>
              <MenuRow selected={props.quality === "low"} onClick={() => props.onQuality("low")}>
                Responsive — softer picture, lowest lag
              </MenuRow>
              <MenuRow selected={props.quality === "bw"} onClick={() => props.onQuality("bw")}>
                Black &amp; White
              </MenuRow>
              {/*
                Hidden for RDP rather than disabled, and that asymmetry with
                "Remote resize" above is deliberate. This switch exists for a
                failure that is specific to RFB: the client asks for an
                incremental update and gets back whatever the server thinks
                changed, so a server whose damage tracking cannot be trusted
                leaves a stale picture that a poll fixes. Remote Desktop
                pushes its own updates with its own ordering, so there is no
                equivalent state to poll out of. A switch that costs the whole
                desktop in bandwidth every second and fixes nothing is worse
                than no switch, and "disabled with a reason" would still be
                claiming the problem exists.
              */}
              {props.protocol === "rdp" ? null : (
                <div className="mt-1 border-t border-subtle pt-1">
                  <MenuRow
                    selected={props.alwaysRefresh}
                    onClick={() => props.onAlwaysRefresh(!props.alwaysRefresh)}
                  >
                    Always request fresh frames
                  </MenuRow>
                  <p className="px-2.5 pb-1 text-2xs text-tertiary">
                    Re-fetches the whole screen every second instead of trusting the
                    server to report what changed. Fixes a picture that stays stale
                    or smeared; uses more bandwidth.
                  </p>
                </div>
              )}
              {props.quality === "bw" ? (
                <div className="mt-1 border-t border-subtle pt-1">
                  <p className="px-2.5 py-1 text-2xs text-tertiary">Gray levels</p>
                  {[256, 16, 8, 4, 2, 1].map((n) => (
                    <MenuRow key={n} selected={props.bwLevels === n} onClick={() => props.onBwLevels(n)}>
                      {n === 1 ? "1-bit (dithered)" : `${n} levels`}
                    </MenuRow>
                  ))}
                </div>
              ) : null}
            </div>
          ) : null}
          {openMenu === "keyboard" ? (
            <div>
              <MenuRow selected={props.passthrough} onClick={() => props.onPassthrough(!props.passthrough)}>
                Pass system shortcuts to remote
              </MenuRow>
              <CaptureStatusNote
                status={props.captureStatus}
                passthrough={props.passthrough}
                onPermission={props.onCapturePermission}
              />
              <div className="mt-1 border-t border-subtle pt-1">
                <p className="px-2.5 py-1 text-2xs text-tertiary">Send to remote</p>
                <MenuRow onClick={() => props.onSendCombo("ctrl-alt-del")}>Ctrl+Alt+Del</MenuRow>
                <MenuRow onClick={() => props.onSendCombo("cmd-tab")}>Cmd/Alt+Tab</MenuRow>
                <MenuRow onClick={() => props.onSendCombo("win")}>Windows/Super key</MenuRow>
                <MenuRow onClick={() => props.onSendCombo("alt-f4")}>Alt+F4</MenuRow>
                <MenuRow onClick={() => props.onSendCombo("escape")}>Escape</MenuRow>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

// ------------------------------------------------------- capture indicator

/**
 * "Your keyboard is grabbed" badge.
 *
 * PRD/06 §3 makes this non-negotiable: a stuck grab that swallows the
 * keyboard is unforgivable, so whenever native capture is live the user can
 * see it *and* is told the release chord, even when the toolbar is collapsed.
 */
function CaptureIndicator({ compact }: { compact?: boolean }): ReactNode {
  const label = "System shortcuts are going to the remote. Press Ctrl+Alt+Shift+Esc to release.";
  return (
    <span
      role="status"
      aria-live="polite"
      title={label}
      aria-label={label}
      className={classNames(
        "flex items-center gap-1.5 rounded-pill bg-accent/15 text-accent",
        compact
          ? "border border-subtle bg-raised/90 px-2 py-1 shadow-(--shadow-tile) backdrop-blur"
          : "ml-0.5 px-2 py-1",
      )}
    >
      <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-accent" aria-hidden="true" />
      <IconKeyboard size={14} />
      {compact ? null : <span className="text-2xs font-medium uppercase tracking-wide">Captured</span>}
    </span>
  );
}

function captureButtonLabel(status: CaptureStatus, passthrough: boolean): string {
  switch (status.state) {
    case "active":
      return "Keyboard captured, system shortcuts go to the remote (release: Ctrl+Alt+Shift+Esc)";
    case "permission-required":
      return "Keyboard: pass-through needs permission";
    case "unsupported":
      return `Keyboard: pass-through unavailable, ${status.reason}`;
    default:
      return passthrough ? "Keyboard: pass-through waiting for focus" : "Keyboard";
  }
}

/**
 * The explanatory line under the pass-through toggle. Every non-active state
 * gets a plain-language reason and, where one exists, a way forward, never a
 * silently dead switch.
 */
function CaptureStatusNote({
  status,
  passthrough,
  onPermission,
}: {
  status: CaptureStatus;
  passthrough: boolean;
  onPermission: () => void;
}): ReactNode {
  if (status.state === "active") {
    return (
      <p className="px-2.5 pb-1 text-2xs text-accent">
        Captured. Press <span className="mono">Ctrl+Alt+Shift+Esc</span> to release.
      </p>
    );
  }
  if (status.state === "permission-required") {
    return (
      <div className="px-2.5 pb-1.5">
        <p className="text-2xs text-warning">
          Needs Accessibility permission to intercept system shortcuts.
        </p>
        <button
          type="button"
          className="mt-1 text-2xs font-medium text-accent underline underline-offset-2"
          onClick={onPermission}
        >
          How to enable it
        </button>
      </div>
    );
  }
  if (status.state === "unsupported") {
    return <p className="px-2.5 pb-1 text-2xs text-warning">{status.reason}</p>;
  }
  if (passthrough) {
    return (
      <p className="px-2.5 pb-1 text-2xs text-tertiary">
        Active only while this window is focused.
      </p>
    );
  }
  return (
    <p className="px-2.5 pb-1 text-2xs text-tertiary">
      {isMac
        ? "Sends Cmd+Tab, Cmd+Space and other system shortcuts to the remote instead of this computer."
        : "Sends Alt+Tab, the Windows key and other system shortcuts to the remote instead of this computer."}
    </p>
  );
}

/**
 * What the Displays button says while one monitor is showing: the row's own
 * badge ("2/3" for an even split), else its place in the list.
 */
export function displayBadge(screens: DisplayOption[], displayId: number | null): string {
  const i = screens.findIndex((s) => s.id === displayId);
  if (i < 0) return "";
  return screens[i].short ?? `${i + 1}/${screens.length}`;
}

function scaleLabel(m: ScalingMode): string {
  switch (m) {
    case "fit":
      return "Fit";
    case "aspect-fit":
      return "Aspect fit";
    case "fit-height":
      return "Fit height";
    case "actual":
      return "1:1";
    case "remote-resize":
      return "Remote";
    default:
      return "Zoom";
  }
}

/** What the sound button says it does, and why it cannot when it cannot. */
export function soundLabel(sound: BoundarySound): string {
  if (!sound.allowed) return t("The person at that computer has turned its sound off");
  return sound.on ? t("Mute sound") : t("Unmute sound");
}

function ToolButton({
  label,
  onClick,
  children,
  active,
  toggled,
  danger,
  disabled,
}: {
  label: string;
  onClick: () => void;
  children: ReactNode;
  active?: boolean;
  toggled?: boolean;
  danger?: boolean;
  disabled?: boolean;
}): ReactNode {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      disabled={disabled}
      aria-pressed={toggled}
      className={classNames(
        "flex items-center gap-1 rounded-pill px-2 py-1.5",
        disabled
          ? "cursor-default text-tertiary/50"
          : danger
            ? "text-danger hover:bg-danger-subtle"
            : active || toggled
              ? "bg-accent/15 text-accent"
              : "text-secondary hover:bg-inset hover:text-primary",
      )}
      onClick={onClick}
    >
      {children}
    </button>
  );
}

function Divider(): ReactNode {
  return <span className="mx-0.5 h-4 w-px bg-(--border-subtle)" aria-hidden="true" />;
}

function MenuRow({
  children,
  onClick,
  selected,
  disabled,
}: {
  children: ReactNode;
  onClick: () => void;
  selected?: boolean;
  disabled?: boolean;
}): ReactNode {
  return (
    <button
      type="button"
      role="menuitemradio"
      aria-checked={selected}
      disabled={disabled}
      className={classNames(
        "flex w-full items-center gap-2 rounded-sm px-2.5 py-1.5 text-left text-sm",
        disabled
          ? "cursor-default text-tertiary/60"
          : selected
            ? "font-medium text-accent"
            : "text-primary hover:bg-inset",
      )}
      onClick={onClick}
    >
      <span className="w-3 text-accent">{selected ? "✓" : ""}</span>
      {children}
    </button>
  );
}

/**
 * What the connection is doing. Exported because Session ▸ Connection Info
 * shows the same figures in a dialog: with the toolbar hidden there is no
 * status button to open, and the latency reading is the first thing anyone
 * looks for when a session feels slow.
 */
export function SessionStatusDetails({
  stats,
  desktopName,
  route = null,
}: {
  stats: SessionStats | null;
  desktopName: string;
  route?: BoundaryRoute | null;
}): ReactNode {
  return (
    <div className="text-sm">
      <p className="mb-2 truncate font-medium text-primary">{desktopName}</p>
      {route ? (
        <dl className="mb-1 grid grid-cols-2 gap-y-1 text-xs">
          <dt className="text-tertiary">Route</dt>
          <dd className="text-primary">{routeWords(route)}</dd>
        </dl>
      ) : null}
      {stats ? (
        <dl className="grid grid-cols-2 gap-y-1 text-xs">
          <dt className="text-tertiary">Latency</dt>
          <dd className="tabular-nums text-primary">
            {stats.rtt_ms > 0 ? `${Math.round(stats.rtt_ms)} ms` : "-"}
          </dd>
          <dt className="text-tertiary">Throughput</dt>
          <dd className="tabular-nums text-primary">{formatBps(stats.throughput_bps)}</dd>
          <dt className="text-tertiary">Frame rate</dt>
          <dd className="tabular-nums text-primary">{stats.fps.toFixed(0)} fps</dd>
          <dt className="text-tertiary">Decode</dt>
          <dd className="tabular-nums text-primary">{stats.decode_ms.toFixed(1)} ms</dd>
          <dt className="text-tertiary">Encoding</dt>
          <dd className="mono text-primary">{encodingName(stats.current_encoding)}</dd>
          <dt className="text-tertiary">Received</dt>
          <dd className="tabular-nums text-primary">{(stats.bytes_received / 1e6).toFixed(1)} MB</dd>
        </dl>
      ) : (
        <p className="text-xs text-tertiary">Statistics arrive once the session reports them.</p>
      )}
    </div>
  );
}

export { routeWords } from "../lib/boundaryRoute";

function encodingName(enc: number): string {
  switch (enc) {
    case 0: return "Raw";
    case 1: return "CopyRect";
    case 2: return "RRE";
    case 5: return "Hextile";
    case 7: return "Tight";
    case 16: return "ZRLE";
    case 50: return "H.264";
    default: return `#${enc}`;
  }
}
