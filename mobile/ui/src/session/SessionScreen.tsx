/**
 * The remote desktop screen of the phone app.
 *
 * Full screen, inside the safe areas, portrait or landscape. Until the first
 * picture arrives it shows the connecting scene; then the desktop, drawn by
 * the WebGL renderer copied from the desktop app, with touch gestures
 * (input/gestures.ts), zoom and pan (input/viewport.ts), a floating toolbar,
 * a key bar over the phone keyboard and the sign in and certificate sheets.
 */
import { nativeImeUp, onNativeIme } from "../lib/ime";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { Api, ConnectTarget, HostOs, Quality } from "../api/contract";
import { GestureRecognizer, type GestureAction, type Pt, type TouchInput, type TouchMode } from "./input/gestures";
import { BUTTON } from "./input/packets";
import {
  KEYSYM_BACKSPACE,
  KEYSYM_ENTER,
  HiddenField,
  MODIFIERS,
  SENTINEL,
  afterKey,
  charIds,
  heldModifiers,
  namedKeyIds,
  nextModState,
  type ModState,
  type ModifierKey,
  type NamedKey,
  type FieldOp,
} from "./input/keys";
import { keyEventToIds } from "./input/keysyms";
import { HardwareKeys, routeKeyDown } from "./input/hardwareKeys";
import {
  clampToFb,
  clampView,
  ensureVisible,
  fbToScreen,
  initialView,
  isFit,
  KEYBAR_COMPACT,
  KEYBAR_FULL,
  keyboardIsTight,
  keyboardShown,
  lerpView,
  momentumStep,
  overflows,
  panBy,
  placement,
  screenToFb,
  trackpadStep,
  viewForStage,
  zoomAt,
  type ScreenFit,
  type Size,
  type View,
} from "./input/viewport";
import { fitCanvas, stageReach } from "./render/canvasBox";
import { backWords, sanitizeScreenFit } from "./screenFit";
import { haptic } from "./haptics";
import { badgeLevel, stepOf, stepWords, LEVEL_WORDS } from "./status";
import { hasVideoDecoder, useRemoteSession } from "./useRemoteSession";
import { Coach, coachSeen } from "./ui/Coach";
import { ConnectingScreen, ErrorScreen, ReconnectCard } from "./ui/ConnectingScreen";
import { IconRotate, IconZoomOut } from "./ui/icons";
import { KeyBar, type KeyBarPress } from "./ui/KeyBar";
import { ClipboardSheet, ModeSheet, QualitySheet, StatsSheet } from "./ui/Panels";
import { DisplaySheet } from "./ui/DisplaySheet";
import { Sheet as SessionSheet } from "./ui/Sheet";
import { CertificateSheet } from "../components/sheets/CertificateSheet";
import { CredentialSheet } from "../components/sheets/CredentialSheet";
import { LAYER, useBack } from "../lib/back";
import { TURN_MS } from "../lib/keyboard";
import { holdDarkCover, sessionCoversDark } from "../lib/systemBars";
import { sessionBackStep } from "./back";
import { readPrefs, setPrefs, usePrefs } from "../lib/prefs";
import { KeyButton } from "./ui/KeyButton";
import { keyButtonTap } from "./input/keyButton";
import { KeyboardIntent } from "./input/keyboardIntent";
import { pointerLook, sanitizePointerStyle } from "./pointerStyle";
import { Toolbar, type ToolbarAction } from "./ui/Toolbar";
import { QUIET_AFTER_MS, isSideways, keyBarShown, keysStartOn, sanitizeFullScreen, sanitizeKeyBar, toolbarQuiet, wantsFullScreen } from "./chrome";
import { fullScreenBridge } from "../lib/fullScreen";
import "./session.css";

export interface SessionScreenProps {
  api: Api;
  target: ConnectTarget;
  /** The computer's name. Optional: without it the saved host's name, the helper's name or the address is used. */
  title?: string;
  onExit(): void;
  /** Called once per session when it reaches connected, with what the
   *  computer said its name is, so the shell can save it. */
  onConnected?(info: ConnectedInfo): void;
}

export interface ConnectedInfo {
  sessionId: string;
  /** The desktop name the computer sent, if it sent one. */
  desktopName: string | null;
  /** The subject of the certificate the person was asked to trust, if any. */
  certSubject: string | null;
}

/** A name for the computer from the target alone, before anything is looked up. */
export function targetName(target: ConnectTarget): string {
  switch (target.kind) {
    case "demo":
      return "Demo computer";
    case "boundary":
      return target.helperName || "Their computer";
    case "adhoc":
      return target.address;
    default:
      return "Your computer";
  }
}

type SheetKind = "mode" | "quality" | "display" | "clipboard" | "stats" | null;

const NO_MODS: Record<ModifierKey, ModState> = { ctrl: "off", alt: "off", meta: "off", shift: "off" };
/** Screen pixels of finger travel per mouse wheel notch. */
const SCROLL_STEP = 22;
/** How close to an edge the pointer may get before a zoomed view follows it. */
const FOLLOW_MARGIN = 44;
/** A finger this close to an edge while dragging pans a zoomed view. */
const EDGE_ZONE = 36;

function metaLabelFor(os: HostOs | null): string {
  if (os === "mac") return "Cmd";
  if (os === "linux" || os === "raspberry") return "Super";
  return "Win";
}

export function SessionScreen({ api, target, title, onExit, onConnected }: SessionScreenProps) {
  // Settings give the starting touch mode and quality; switching them here
  // lasts for this session only.
  const prefs = usePrefs();
  const s = useRemoteSession(api, target, readPrefs().quality);

  // Light status and navigation bar icons over the black stage, whatever the
  // theme. The connecting and error screens draw the theme's background, so
  // the icons follow the theme there.
  const darkStage = sessionCoversDark(s.phase);
  useEffect(() => (darkStage ? holdDarkCover() : undefined), [darkStage]);
  const [mode, setModeState] = useState<TouchMode>(() => readPrefs().touchMode);
  const [sheet, setSheet] = useState<SheetKind>(null);
  const [toolbarOpen, setToolbarOpen] = useState(false);
  // The toolbar's Keys button. It starts on when the key bar is set to
  // show always, and goes with the setting when that changes.
  const [keysOn, setKeysOn] = useState(() => keysStartOn(readPrefs().keyBar));
  const [keyboardOn, setKeyboardOn] = useState(false);
  const [mods, setMods] = useState<Record<ModifierKey, ModState>>(NO_MODS);
  const [quality, setQualityState] = useState<Quality>(() => readPrefs().quality);
  const hapticsOn = useRef(prefs.haptics);
  hapticsOn.current = prefs.haptics;
  const tick = (kind: Parameters<typeof haptic>[0]): void => {
    if (hapticsOn.current) haptic(kind);
  };
  const [coach, setCoach] = useState<TouchMode | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [ring, setRing] = useState<{ x: number; y: number; key: number } | null>(null);
  const [zoomed, setZoomed] = useState(false);
  const [stage, setStage] = useState<Size>({ w: 0, h: 0 });
  const [os, setOs] = useState<HostOs | null>(null);
  const [hostName, setHostName] = useState<string | null>(null);
  const [clipSeen, setClipSeen] = useState<string | null>(null);
  const [askLeave, setAskLeave] = useState(false);
  /** The phone keyboard as last measured: pixels it overlays the page by
   *  (iOS; 0 on Android, which shrinks the page) and whether it is up. */
  const [kb, setKb] = useState({ px: 0, shown: false, tight: false });
  // The same, for the stage measure: what the keyboard was at the last
  // measure, and the view to go back to when it closes.
  const kbNow = useRef({ shown: false, tight: false, safeTop: 0 });
  const kbMeasured = useRef(false);
  const kbRead = useRef<() => void>(() => {});
  // Whether the person wants the keyboard, apart from where the focus is
  // (input/keyboardIntent.ts says why the two differ).
  const intent = useRef(new KeyboardIntent());
  const viewBeforeKb = useRef<View | null>(null);
  const safeProbeRef = useRef<HTMLDivElement | null>(null);

  const rootRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLInputElement | null>(null);
  // The hidden field that catches the phone keyboard. It sends through
  // whatever applyTextOps is current, set further down.
  const applyRef = useRef<(ops: FieldOp[]) => void>(() => {});
  const hwKeys = useRef(new HardwareKeys());
  const hidden = useRef(new HiddenField(() => inputRef.current, (ops) => applyRef.current(ops)));
  const pointerRef = useRef<HTMLDivElement | null>(null);
  const haloRef = useRef<HTMLDivElement | null>(null);

  const view = useRef<View>({ zoom: 1, cx: 0, cy: 0 });
  const stageSize = useRef<Size>({ w: 0, h: 0 });
  const fb = useRef<Size>({ w: 0, h: 0 });
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const attachCanvas = s.attachCanvas;
  const setCanvas = useCallback(
    (el: HTMLCanvasElement | null) => {
      canvasRef.current = el;
      attachCanvas(el);
    },
    [attachCanvas],
  );
  // How the picture sits on the stage before any pinch (Settings, and the
  // touch sheet here). Read through a ref so the view math always has the
  // current one.
  const screenFit = sanitizeScreenFit(prefs.screenFit);
  const fitRef = useRef<ScreenFit>(screenFit);
  fitRef.current = screenFit;
  /** The view a desktop starts at, and that "back" goes to. */
  const homeView = (): View => initialView(fb.current, fitRef.current, window.devicePixelRatio || 1);
  const pointer = useRef({ x: 0, y: 0, movedAt: 0 });
  const mask = useRef(0);
  const scrollAcc = useRef({ x: 0, y: 0 });
  /** What trackpad steps left over below a desktop pixel. */
  const pointerRest = useRef({ x: 0, y: 0 });
  const modsRef = useRef(mods);
  modsRef.current = mods;
  const modeRef = useRef(mode);
  modeRef.current = mode;
  const anim = useRef<{ raf: number; kind: "none" | "momentum" | "zoom" | "edge"; vx: number; vy: number; from?: View; to?: View; t0?: number; last?: number; ex?: number; ey?: number }>({
    raf: 0,
    kind: "none",
    vx: 0,
    vy: 0,
  });
  const tickTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const toastTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const recognizer = useMemo(
    () => new GestureRecognizer(mode),
    // The recognizer lives for the screen; its mode is updated below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  useEffect(() => recognizer.setMode(mode), [mode, recognizer]);

  const showToast = useCallback((text: string, ms = 2600) => {
    setToast(text);
    if (toastTimer.current) clearTimeout(toastTimer.current);
    toastTimer.current = setTimeout(() => setToast(null), ms);
  }, []);

  // The host's operating system, for the Win or Cmd key label.
  useEffect(() => {
    if (target.kind !== "saved") return;
    let live = true;
    api
      .hostsList()
      .then((hosts) => {
        const h = hosts.find((x) => x.id === target.hostId);
        if (live && h) {
          setOs(h.os);
          setHostName(h.name);
        }
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [api, target]);

  // ------------------------------------------------------------ view

  /** Push the view to the renderer and move the overlays that follow it. */
  const applyView = useCallback(() => {
    const r = s.renderer.current;
    const st = stageSize.current;
    const f = fb.current;
    const dpr = window.devicePixelRatio || 1;
    // The canvas's box and its pixels change together, here and only here
    // (render/canvasBox.ts says why).
    // As tall as the stage can get, so the keyboard never resizes it.
    const reach = stageReach(st.w, st.h, window.screen?.width ?? 0, window.screen?.height ?? 0);
    const resized = canvasRef.current && st.w > 0 && st.h > 0 ? fitCanvas(canvasRef.current, st.w, st.h, dpr, reach) : false;
    if (!r || st.w === 0 || f.w === 0) return;
    const p = placement(view.current, st, f);
    r.setTransformOverride({ x: p.x * dpr, y: p.y * dpr, scaleX: p.sx * dpr, scaleY: p.sy * dpr });
    // A new size cleared the canvas: put the picture back before it is shown.
    if (resized) r.drawNow();
    const z = !isFit(view.current);
    setZoomed((prev) => (prev === z ? prev : z));
    placePointerOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.renderer]);

  const placePointerOverlay = (): void => {
    const st = stageSize.current;
    const f = fb.current;
    if (f.w === 0) return;
    const p = fbToScreen(view.current, st, f, pointer.current.x, pointer.current.y);
    const t = `translate3d(${p.x}px, ${p.y}px, 0)`;
    if (pointerRef.current) pointerRef.current.style.transform = t;
    if (haloRef.current) haloRef.current.style.transform = t;
  };

  const setView = useCallback(
    (v: View) => {
      view.current = clampView(v, stageSize.current, fb.current);
      applyView();
    },
    [applyView],
  );

  const stopAnim = useCallback(() => {
    cancelAnimationFrame(anim.current.raf);
    anim.current = { raf: 0, kind: "none", vx: 0, vy: 0 };
  }, []);

  /**
   * Put the picture where it starts, for a desktop, a display or a screen fit
   * that is new. With the phone keyboard up that is the view to go back to
   * when it closes, and until then the keyboard's rules place the picture
   * around the pointer (input/viewport.ts).
   */
  const goHome = useCallback(() => {
    const f = fb.current;
    const st = stageSize.current;
    stopAnim();
    const start = homeView();
    const home = st.w > 0 ? clampView(start, st, f) : start;
    if (kbMeasured.current && st.w > 0) {
      const k = kbNow.current;
      const next = viewForStage({
        view: home,
        from: st,
        to: st,
        fb: f,
        kbBefore: false,
        kbAfter: true,
        saved: null,
        spot: pointer.current,
        topInset: k.tight ? k.safeTop : 0,
        margin: FOLLOW_MARGIN,
      });
      viewBeforeKb.current = next.saved;
      view.current = next.view;
    } else {
      view.current = home;
    }
    applyView();
    // homeView reads refs only.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [applyView, stopAnim]);

  /** Another picture altogether: the pointer in its middle, seen from the start. */
  const startOver = useCallback(() => {
    const f = fb.current;
    pointer.current = { x: Math.round(f.w / 2), y: Math.round(f.h / 2), movedAt: 0 };
    pointerRest.current = { x: 0, y: 0 };
    scrollAcc.current = { x: 0, y: 0 };
    s.renderer.current?.setCursorPosition(pointer.current.x, pointer.current.y);
    goHome();
  }, [goHome, s.renderer]);

  // Desktop size from the session.
  useEffect(() => {
    if (s.desktop.w === 0) return;
    const changed = fb.current.w !== s.desktop.w || fb.current.h !== s.desktop.h;
    fb.current = { w: s.desktop.w, h: s.desktop.h };
    if (changed) startOver();
    else applyView();
  }, [s.desktop, applyView, startOver]);

  // Another display of the same computer. Two of the same size bring no new
  // desktop size, so the switch itself has to start the picture over. The
  // computer let go of whatever was held down on the display before.
  useEffect(() => {
    if (s.displaySwitches === 0 || fb.current.w === 0) return;
    mask.current = 0;
    startOver();
  }, [s.displaySwitches, startOver]);

  // Stage size, and the canvas backing store in device pixels.
  useLayoutEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const measure = (): void => {
      const rect = el.getBoundingClientRect();
      const w = Math.round(rect.width);
      const h = Math.round(rect.height);
      const from = stageSize.current;
      stageSize.current = { w, h };
      setStage((prev) => (prev.w === w && prev.h === h ? prev : { w, h }));
      // applyView below sizes the canvas for the new stage (only a turn of
      // the phone gives it new pixels) and draws straight away.
      // The keyboard opening or closing changes the stage: keep the picture
      // its size and the spot being typed into on screen (input/viewport.ts).
      // Read the keyboard now rather than trust the last resize event, which
      // may not have come yet when the phone turns with the keyboard up.
      kbRead.current();
      const k = kbNow.current;
      const next = viewForStage({
        view: view.current,
        from,
        to: stageSize.current,
        fb: fb.current,
        kbBefore: kbMeasured.current,
        kbAfter: k.shown,
        saved: viewBeforeKb.current,
        spot: pointer.current,
        topInset: k.tight ? k.safeTop : 0,
        margin: FOLLOW_MARGIN,
      });
      // Before the first picture there is no desktop to place, so the
      // keyboard's state waits for one.
      if (fb.current.w > 0 && w > 0 && h > 0) {
        kbMeasured.current = k.shown;
        viewBeforeKb.current = next.saved;
      }
      view.current = next.view;
      applyView();
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [applyView, s.renderer, s.phase]);

  // The phone keyboard: keep the key bar and the desktop above it.
  useEffect(() => {
    const vv = window.visualViewport;
    const root = rootRef.current;
    if (!vv || !root) return;
    // Two ways a keyboard shows. iOS overlays it, so the visual viewport
    // shrinks inside the layout one. Android, where MainActivity pads the
    // WebView by the keyboard's height, shrinks the whole page instead, which
    // only shows as the page being shorter than it is at this width without
    // the keyboard (input/viewport.ts, keyboardShown).
    const tallest = new Map<number, number>();
    let lastWidth = window.innerWidth;
    const update = (): void => {
      const w = window.innerWidth;
      const h = window.innerHeight;
      if (w !== lastWidth) {
        lastWidth = w;
        intent.current.turned(performance.now());
        regainRef.current();
        // A keyboard closed during the turn only counts once the turn is over.
        setTimeout(() => kbRead.current(), TURN_MS + 100);
      }
      const t = Math.max(tallest.get(w) ?? 0, h);
      tallest.set(w, t);
      const a = document.activeElement;
      const editing = intent.current.want || a instanceof HTMLInputElement || a instanceof HTMLTextAreaElement || (a instanceof HTMLElement && a.isContentEditable);
      const { shown, overlay: kb } = keyboardShown({
        width: w,
        height: h,
        tallest: t,
        vvHeight: vv.height,
        vvTop: vv.offsetTop,
        screenW: window.screen.width,
        screenH: window.screen.height,
        editing,
      });
      const px = Math.round(kb);
      // How far down the status bar reaches, read off an element placed at
      // the safe area's top edge.
      const safeTop = safeProbeRef.current?.offsetTop ?? 0;
      const tight = keyboardIsTight(shown, vv.height, safeTop, root.classList.contains("has-keybar"));
      kbNow.current = { shown, tight, safeTop };
      root.style.setProperty("--s-kb", `${px}px`);
      root.classList.toggle("kb-open", shown);
      root.classList.toggle("kb-tight", tight);
      setKb((prev) => (prev.px === px && prev.shown === shown && prev.tight === tight ? prev : { px, shown, tight }));
      // The keyboard went away by the person's hand (Back, its hide key).
      // Let go of the field: while it keeps focus, Android brings the
      // keyboard back after every tap or click on the stage.
      const field = inputRef.current;
      if (intent.current.measured(nativeImeUp() ?? shown, performance.now()) && field && document.activeElement === field) field.blur();
    };
    update();
    kbRead.current = update;
    vv.addEventListener("resize", update);
    vv.addEventListener("scroll", update);
    window.addEventListener("resize", update);
    document.addEventListener("focusin", update);
    document.addEventListener("focusout", update);
    const stopIme = onNativeIme(update);
    return () => {
      kbRead.current = () => {};
      stopIme();
      window.removeEventListener("resize", update);
      vv.removeEventListener("resize", update);
      vv.removeEventListener("scroll", update);
      document.removeEventListener("focusin", update);
      document.removeEventListener("focusout", update);
    };
  }, []);

  // ------------------------------------------------------------ pointer out

  const sendPointer = useCallback(() => {
    s.sender.current?.pointer(pointer.current.x, pointer.current.y, mask.current);
    s.renderer.current?.setCursorPosition(pointer.current.x, pointer.current.y);
    placePointerOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.sender, s.renderer]);

  const movePointerTo = useCallback(
    (fx: number, fy: number) => {
      const c = clampToFb(fb.current, Math.round(fx), Math.round(fy));
      pointer.current = { x: c.x, y: c.y, movedAt: performance.now() };
      sendPointer();
    },
    [sendPointer],
  );

  // Follow the computer's own pointer when it moves it (and we did not just).
  useEffect(() => {
    const c = s.serverCursor;
    if (!c) return;
    if (performance.now() - pointer.current.movedAt < 600) return;
    pointer.current = { x: c.x, y: c.y, movedAt: pointer.current.movedAt };
    placePointerOverlay();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.serverCursor]);

  const wheel = useCallback(
    (bit: number) => {
      const snd = s.sender.current;
      if (!snd) return;
      snd.pointer(pointer.current.x, pointer.current.y, mask.current | bit);
      snd.pointer(pointer.current.x, pointer.current.y, mask.current);
    },
    [s.sender],
  );

  // ------------------------------------------------------------ animation

  const runAnim = useCallback(() => {
    const step = (now: number): void => {
      const a = anim.current;
      if (a.kind === "momentum") {
        const dt = Math.min(48, now - (a.last ?? now));
        a.last = now;
        const m = momentumStep(a.vx, a.vy, dt || 16);
        a.vx = m.vx;
        a.vy = m.vy;
        setView(panBy(view.current, stageSize.current, fb.current, m.dx, m.dy));
        if (m.vx === 0 && m.vy === 0) return stopAnim();
      } else if (a.kind === "zoom" && a.from && a.to && a.t0 !== undefined) {
        const t = (now - a.t0) / 260;
        setView(lerpView(a.from, a.to, t));
        if (t >= 1) return stopAnim();
      } else if (a.kind === "edge") {
        const dt = Math.min(48, now - (a.last ?? now)) || 16;
        a.last = now;
        setView(panBy(view.current, stageSize.current, fb.current, -(a.ex ?? 0) * dt * 0.6, -(a.ey ?? 0) * dt * 0.6));
        // Keep the held button under the finger while the picture slides.
        const finger = screenToFb(view.current, stageSize.current, fb.current, edgeFinger.current.x, edgeFinger.current.y);
        movePointerTo(finger.x, finger.y);
      } else {
        return;
      }
      a.raf = requestAnimationFrame(step);
    };
    cancelAnimationFrame(anim.current.raf);
    anim.current.raf = requestAnimationFrame(step);
  }, [setView, stopAnim, movePointerTo]);

  const edgeFinger = useRef({ x: 0, y: 0 });

  // A new screen fit applies at once, from its starting zoom. With the phone
  // keyboard up the picture follows the keyboard's rules (input/viewport.ts)
  // and the new fit shows when it closes.
  const fitApplied = useRef(screenFit);
  useEffect(() => {
    if (fitApplied.current === screenFit) return;
    fitApplied.current = screenFit;
    if (fb.current.w === 0 || stageSize.current.w === 0) return;
    goHome();
  }, [screenFit, goHome]);

  // ------------------------------------------------------------ gestures

  const openKeyboard = useCallback((open: boolean) => {
    const el = inputRef.current;
    if (!el) return;
    intent.current.ask(open);
    // "none" tells the WebView not to show a keyboard for this field, so a
    // focus nobody asked for cannot bring one up.
    el.inputMode = open ? "text" : "none";
    if (open) {
      hidden.current.open();
      el.focus({ preventScroll: true });
      try {
        el.setSelectionRange(el.value.length, el.value.length);
      } catch {
        // Some inputs refuse a selection; the caret position does not matter much.
      }
    } else {
      el.blur();
    }
  }, []);

  /** Focus the typing field again when a turn of the phone took it away. */
  const regainFocus = useCallback(() => {
    const el = inputRef.current;
    if (!el) return;
    const a = document.activeElement;
    if (!intent.current.regain(performance.now(), a === el, !!a && a !== el && a !== document.body)) return;
    openKeyboard(true);
  }, [openKeyboard]);
  const regainRef = useRef(regainFocus);
  regainRef.current = regainFocus;

  const handle = useCallback(
    (acts: GestureAction[]) => {
      const st = stageSize.current;
      const f = fb.current;
      for (const a of acts) {
        switch (a.type) {
          case "move": {
            const pl = placement(view.current, st, f);
            const r = pointerRest.current;
            const step = trackpadStep(f, pointer.current.x, pointer.current.y, r.x, r.y, a.dx, a.dy, pl.sx, pl.sy);
            movePointerTo(step.x, step.y);
            pointerRest.current = { x: step.rx, y: step.ry };
            if (overflows(view.current, st, f)) {
              setView(ensureVisible(view.current, st, f, pointer.current.x, pointer.current.y, FOLLOW_MARGIN));
            }
            break;
          }
          case "point": {
            const p = screenToFb(view.current, st, f, a.x, a.y);
            movePointerTo(p.x, p.y);
            if (mask.current & BUTTON.left && overflows(view.current, st, f)) {
              const ex = a.x < EDGE_ZONE ? -1 : a.x > st.w - EDGE_ZONE ? 1 : 0;
              const ey = a.y < EDGE_ZONE ? -1 : a.y > st.h - EDGE_ZONE ? 1 : 0;
              edgeFinger.current = { x: a.x, y: a.y };
              if (ex || ey) {
                anim.current.ex = ex;
                anim.current.ey = ey;
                if (anim.current.kind !== "edge") {
                  anim.current.kind = "edge";
                  anim.current.last = undefined;
                  runAnim();
                }
              } else if (anim.current.kind === "edge") stopAnim();
            }
            break;
          }
          case "click": {
            if (a.x !== undefined && a.y !== undefined) {
              const p = screenToFb(view.current, st, f, a.x, a.y);
              const c = clampToFb(f, Math.round(p.x), Math.round(p.y));
              pointer.current = { x: c.x, y: c.y, movedAt: performance.now() };
            }
            const bit = a.button === "right" ? BUTTON.right : BUTTON.left;
            mask.current |= bit;
            sendPointer();
            mask.current &= ~bit;
            sendPointer();
            tick(a.button === "right" ? "right" : "click");
            flashClick(a.button);
            break;
          }
          case "down":
            if (a.x !== undefined && a.y !== undefined) {
              const p = screenToFb(view.current, st, f, a.x, a.y);
              movePointerTo(p.x, p.y);
            }
            mask.current |= BUTTON.left;
            sendPointer();
            tick("soft");
            break;
          case "up":
            if (anim.current.kind === "edge") stopAnim();
            mask.current &= ~BUTTON.left;
            sendPointer();
            break;
          case "scroll": {
            const acc = scrollAcc.current;
            acc.y += -a.dy;
            acc.x += -a.dx;
            while (acc.y >= SCROLL_STEP) {
              wheel(BUTTON.wheelDown);
              acc.y -= SCROLL_STEP;
            }
            while (acc.y <= -SCROLL_STEP) {
              wheel(BUTTON.wheelUp);
              acc.y += SCROLL_STEP;
            }
            while (acc.x >= SCROLL_STEP) {
              wheel(BUTTON.wheelRight);
              acc.x -= SCROLL_STEP;
            }
            while (acc.x <= -SCROLL_STEP) {
              wheel(BUTTON.wheelLeft);
              acc.x += SCROLL_STEP;
            }
            break;
          }
          case "zoom":
            stopAnim();
            setView(zoomAt(view.current, st, f, a.factor, a.x, a.y));
            break;
          case "pan":
            setView(panBy(view.current, st, f, a.dx, a.dy));
            break;
          case "panEnd":
            if (Math.hypot(a.vx, a.vy) > 0.15) {
              anim.current = { raf: 0, kind: "momentum", vx: a.vx, vy: a.vy, last: undefined };
              runAnim();
            }
            break;
          case "ring":
            if (a.state === "start") setRing({ x: a.x, y: a.y, key: performance.now() });
            else setRing(null);
            break;
        }
      }
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [movePointerTo, sendPointer, setView, wheel, runAnim, stopAnim],
  );

  const [clickFlash, setClickFlash] = useState<{ key: number; right: boolean } | null>(null);
  const flashClick = (button: "left" | "right"): void => setClickFlash({ key: performance.now(), right: button === "right" });

  const scheduleTick = useCallback(() => {
    if (tickTimer.current) return;
    const loop = (): void => {
      tickTimer.current = null;
      handle(recognizer.tick(performance.now()));
      if (recognizer.wantsTick()) tickTimer.current = setTimeout(loop, 40);
    };
    if (recognizer.wantsTick()) tickTimer.current = setTimeout(loop, 40);
  }, [handle, recognizer]);

  const feed = useCallback(
    (e: TouchInput) => {
      if (e.type === "start" && anim.current.kind === "momentum") stopAnim();
      handle(recognizer.feed(e));
      scheduleTick();
    },
    [handle, recognizer, scheduleTick, stopAnim],
  );

  // Native listeners: React's touch handlers are passive, and the page must
  // not scroll or zoom under the fingers.
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const pts = (list: TouchList): Pt[] => {
      const r = el.getBoundingClientRect();
      const out: Pt[] = [];
      for (let i = 0; i < list.length; i++) {
        const t = list[i];
        out.push({ id: t.identifier, x: t.clientX - r.left, y: t.clientY - r.top });
      }
      return out;
    };
    const on = (type: TouchInput["type"]) => (ev: TouchEvent) => {
      ev.preventDefault();
      feed({ type, t: performance.now(), touches: pts(ev.touches) });
    };
    const start = on("start");
    const move = on("move");
    const end = on("end");
    const cancel = on("cancel");
    el.addEventListener("touchstart", start, { passive: false });
    el.addEventListener("touchmove", move, { passive: false });
    el.addEventListener("touchend", end, { passive: false });
    el.addEventListener("touchcancel", cancel, { passive: false });

    // A mouse (dev in a browser, a mouse on a tablet) acts as one finger, and
    // its wheel scrolls.
    let mouseDown = false;
    const mpt = (ev: PointerEvent): Pt[] => {
      const r = el.getBoundingClientRect();
      return [{ id: 999, x: ev.clientX - r.left, y: ev.clientY - r.top }];
    };
    const pd = (ev: PointerEvent): void => {
      if (ev.pointerType !== "mouse") return;
      mouseDown = true;
      feed({ type: "start", t: performance.now(), touches: mpt(ev) });
    };
    const pm = (ev: PointerEvent): void => {
      if (ev.pointerType !== "mouse" || !mouseDown) return;
      feed({ type: "move", t: performance.now(), touches: mpt(ev) });
    };
    const pu = (ev: PointerEvent): void => {
      if (ev.pointerType !== "mouse" || !mouseDown) return;
      mouseDown = false;
      feed({ type: "end", t: performance.now(), touches: [] });
    };
    const wh = (ev: WheelEvent): void => {
      ev.preventDefault();
      if (ev.ctrlKey) {
        const r = el.getBoundingClientRect();
        setView(zoomAt(view.current, stageSize.current, fb.current, Math.exp(-ev.deltaY / 200), ev.clientX - r.left, ev.clientY - r.top));
        return;
      }
      handle([{ type: "scroll", dx: -ev.deltaX, dy: -ev.deltaY }]);
    };
    el.addEventListener("pointerdown", pd);
    window.addEventListener("pointermove", pm);
    window.addEventListener("pointerup", pu);
    el.addEventListener("wheel", wh, { passive: false });
    return () => {
      el.removeEventListener("touchstart", start);
      el.removeEventListener("touchmove", move);
      el.removeEventListener("touchend", end);
      el.removeEventListener("touchcancel", cancel);
      el.removeEventListener("pointerdown", pd);
      window.removeEventListener("pointermove", pm);
      window.removeEventListener("pointerup", pu);
      el.removeEventListener("wheel", wh);
    };
  }, [feed, handle, setView]);

  useEffect(
    () => () => {
      if (tickTimer.current) clearTimeout(tickTimer.current);
      if (toastTimer.current) clearTimeout(toastTimer.current);
      cancelAnimationFrame(anim.current.raf);
    },
    [],
  );

  // ------------------------------------------------------------ keys

  const tapKey = useCallback(
    (ids: { keysym: number; keycode: number }, extraMods: ModifierKey[] = []) => {
      const snd = s.sender.current;
      if (!snd) return;
      const held = Array.from(new Set([...heldModifiers(modsRef.current), ...extraMods]));
      for (const m of held) snd.key(true, MODIFIERS[m].keysym, MODIFIERS[m].keycode);
      snd.key(true, ids.keysym, ids.keycode);
      snd.key(false, ids.keysym, ids.keycode);
      for (const m of held.slice().reverse()) snd.key(false, MODIFIERS[m].keysym, MODIFIERS[m].keycode);
      if (held.length) setMods((cur) => afterKey(cur));
    },
    [s.sender],
  );

  const applyTextOps = useCallback(
    (ops: FieldOp[]) => {
      for (const op of ops) {
        if (op.type === "enter") {
          tapKey(KEYSYM_ENTER);
        } else if (op.type === "backspace") {
          for (let i = 0; i < op.count; i++) tapKey(KEYSYM_BACKSPACE);
        } else if (heldModifiers(modsRef.current).length > 0) {
          // Ctrl+C and friends: characters go as keys with the modifiers held.
          for (const ch of Array.from(op.text)) tapKey(charIds(ch, true));
        } else {
          // Typed text goes after anything already queued, such as a backspace.
          s.sendText(op.text);
        }
      }
    },
    [s.sendText, tapKey],
  );

  applyRef.current = applyTextOps;

  const onInput = (e: React.FormEvent<HTMLInputElement>): void => {
    const native = e.nativeEvent as InputEvent;
    hidden.current.input(native.isComposing === true);
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>): void => {
    const ne = e.nativeEvent;
    // Enter first: while Gboard composes a word it comes flagged as composing.
    // Backspace is the field's too, so the field keeps what the keyboard sees.
    // A combo (Ctrl+Enter, Ctrl+Backspace) is the computer's, not the field's.
    const act = routeKeyDown(ne, (k) => hidden.current.keyDown(k), hwKeys.current);
    if (act.kind === "none" || act.kind === "field") return;
    e.preventDefault();
    if (act.kind === "cancel") return;
    const snd = s.sender.current;
    if (!snd) return;
    if (act.kind === "modifier") {
      snd.key(true, act.ids.keysym, act.ids.keycode);
      hwKeys.current.pressed(act.mod);
      return;
    }
    // Named keys, and keys a hardware keyboard or a soft keyboard's own Ctrl
    // or Alt key sent with a modifier. Those soft keyboards send Ctrl only as
    // a flag on the next key, so the modifier is pressed around it here.
    tapKey(act.plan.ids, act.plan.wrap);
  };

  const onKeyUp = (e: React.KeyboardEvent<HTMLInputElement>): void => {
    hidden.current.keyUp(e.nativeEvent);
    const mod = HardwareKeys.modifierOf(e.nativeEvent);
    if (mod) {
      const ids = keyEventToIds(e.nativeEvent);
      if (ids) s.sender.current?.key(false, ids.keysym, ids.keycode);
      hwKeys.current.released(mod);
    }
  };

  // Some keyboards report Enter only as a line break beforeinput (React's
  // onBeforeInput is a different, synthetic event without inputType).
  useEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    const onBeforeInput = (e: InputEvent): void => {
      if (hidden.current.beforeInput(e.inputType)) e.preventDefault();
    };
    el.addEventListener("beforeinput", onBeforeInput);
    return () => el.removeEventListener("beforeinput", onBeforeInput);
  }, []);

  const onKeyBar = useCallback(
    (p: KeyBarPress) => {
      tick("soft");
      if (p.kind === "mod") {
        setMods((cur) => ({ ...cur, [p.mod]: nextModState(cur[p.mod], p.doubleTap) }));
        return;
      }
      if (p.kind === "cad") {
        if (s.sessionId) void api.sessionKeyCombo(s.sessionId, "ctrl-alt-del").catch(() => {});
        showToast("Sent Ctrl Alt Del");
        return;
      }
      tapKey(namedKeyIds(p.key as NamedKey));
    },
    [api, s.sessionId, showToast, tapKey],
  );

  // ------------------------------------------------------------ mode and coach

  const setMode = useCallback((m: TouchMode) => {
    setModeState(m);
    if (!coachSeen(m)) setCoach(m);
  }, []);

  useEffect(() => {
    if (s.phase === "connected" && !coachSeen(modeRef.current)) setCoach(modeRef.current);
  }, [s.phase]);

  // Tell the shell, once per session, that the computer accepted it. The
  // desktop name usually comes with the first picture, so it gets a moment
  // to arrive. No cleanup on purpose: a session that ends inside that moment
  // still connected, and the shell decides what to do with it.
  const onConnectedRef = useRef(onConnected);
  onConnectedRef.current = onConnected;
  const desktopNameRef = useRef(s.desktopName);
  desktopNameRef.current = s.desktopName;
  const certSubject = useRef<string | null>(null);
  if (s.cert?.subject) certSubject.current = s.cert.subject;
  const reported = useRef<string | null>(null);
  useEffect(() => {
    const id = s.sessionId;
    if (s.phase !== "connected" || !id || reported.current === id || !onConnectedRef.current) return;
    reported.current = id;
    setTimeout(
      () => onConnectedRef.current?.({ sessionId: id, desktopName: desktopNameRef.current, certSubject: certSubject.current }),
      desktopNameRef.current ? 0 : 1000,
    );
  }, [s.phase, s.sessionId]);

  // A picture format this phone cannot show: ask for one it can.
  useEffect(() => {
    if (s.notice === "no-h264") {
      setQualityState("quality");
      s.setQuality("quality");
      showToast("Switched to sharp still pictures for this phone");
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.notice]);

  // The computer cannot take taps and keys right now, such as a Mac at its
  // lock screen. The screen is still live, so this is said and not shown as
  // an error.
  useEffect(() => {
    if (s.inputTrouble) showToast(s.inputTrouble, 8000);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.inputTrouble]);

  // Taps and keys keep failing to reach Rust: say so instead of going quiet.
  useEffect(() => {
    if (s.inputFailure) showToast(`Taps and keys are not reaching the computer: ${s.inputFailure.message}`, 6000);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.inputFailure]);

  // A display was picked and the computer still shows another.
  useEffect(() => {
    if (s.displayFailure) showToast(`Could not switch to ${s.displayFailure.label}`, 5000);
  }, [s.displayFailure, showToast]);

  // One display is nothing to choose from, and a list can shrink or go while
  // its sheet is open.
  const displays = s.displays && s.displays.list.length > 1 ? s.displays : null;
  useEffect(() => {
    if (!displays) setSheet((open) => (open === "display" ? null : open));
  }, [displays]);

  useEffect(() => {
    if (s.remoteClipboard && s.remoteClipboard !== clipSeen && s.phase === "connected") showToast("Something was copied on the computer");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.remoteClipboard]);

  // A wide desktop on an upright phone is small: suggest turning it, once.
  const [sidewaysHint, setSidewaysHint] = useState(false);
  const hintDone = useRef(false);
  useEffect(() => {
    if (hintDone.current || s.phase !== "connected" || coach || s.desktop.w === 0 || stage.w === 0) return;
    if (!(stage.h > stage.w * 1.2 && s.desktop.w > s.desktop.h)) return;
    hintDone.current = true;
    setSidewaysHint(true);
    const id = setTimeout(() => setSidewaysHint(false), 6000);
    return () => clearTimeout(id);
  }, [s.phase, coach, s.desktop, stage]);
  useEffect(() => {
    if (stage.w > stage.h) setSidewaysHint(false);
  }, [stage]);

  // Full screen: the system bars hide over the computer's screen, always or
  // only sideways (session/chrome.ts). The stage measure follows the new
  // safe area on its own; a turn of the phone changes the stage, which
  // brings this back round.
  const desktopShown = s.phase === "connected" || s.phase === "ended";
  const fullScreenChoice = sanitizeFullScreen(prefs.fullScreen);
  const sideways = isSideways(window.screen?.width ?? 0, window.screen?.height ?? 0, stage.w, stage.h);
  const fullScreen = wantsFullScreen(fullScreenChoice, desktopShown, sideways);
  useEffect(() => {
    fullScreenBridge().set(fullScreen);
  }, [fullScreen]);
  useEffect(() => () => fullScreenBridge().set(false), []);

  // The key bar setting changed, here or in Settings: Keys follows it.
  const keyBarChoice = sanitizeKeyBar(prefs.keyBar);
  const keyBarApplied = useRef(keyBarChoice);
  useEffect(() => {
    if (keyBarApplied.current === keyBarChoice) return;
    keyBarApplied.current = keyBarChoice;
    setKeysOn(keysStartOn(keyBarChoice));
  }, [keyBarChoice]);

  // The toolbar pill shrinks to a tab once nothing of the session's has been
  // open for a few seconds.
  const chromeBusy = !desktopShown || toolbarOpen || sheet !== null || coach !== null || askLeave;
  const [settled, setSettled] = useState(false);
  useEffect(() => {
    if (chromeBusy) {
      setSettled(false);
      return;
    }
    const id = setTimeout(() => setSettled(true), QUIET_AFTER_MS);
    return () => clearTimeout(id);
  }, [chromeBusy]);
  const quiet = toolbarQuiet({ open: toolbarOpen, settled, keyboardTight: kb.tight });

  // ------------------------------------------------------------ toolbar

  const leave = useCallback(async () => {
    openKeyboard(false);
    await s.disconnect();
    onExit();
  }, [onExit, openKeyboard, s]);

  // Once the desktop is gone the phone keyboard has nothing to type into.
  // The hidden field kept its focus, and Android brought the keyboard back
  // up over the card that says the session ended.
  useEffect(() => {
    if (s.phase === "connected") return;
    openKeyboard(false);
    setAskLeave(false);
  }, [s.phase, openKeyboard]);

  // Leaving for another app puts the keyboard away for good. With the field
  // still focused, Android showed it again on coming back. Both ways, since
  // the page can be frozen before it hears that it was hidden.
  useEffect(() => {
    const onVis = (): void => {
      openKeyboard(false);
    };
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, [openKeyboard]);

  // Android Back: see `sessionBackStep`. Back on the Leave prompt closes it
  // and stays; only its Leave button leaves.
  useBack(true, LAYER.session, () => {
    switch (sessionBackStep({ askLeave, sheet: sheet !== null, toolbarOpen, coach: coach !== null, connected: s.phase === "connected" })) {
      case "close-leave":
        return setAskLeave(false);
      case "close-sheet":
        return setSheet(null);
      case "close-toolbar":
        return setToolbarOpen(false);
      case "close-coach":
        return setCoach(null);
      case "ask-leave":
        return setAskLeave(true);
      case "leave":
        return void leave();
    }
  });

  const onTool = useCallback(
    (a: ToolbarAction) => {
      switch (a) {
        case "keyboard":
          openKeyboard(!keyboardOn);
          break;
        case "mode":
          setSheet("mode");
          break;
        case "keys":
          setKeysOn((v) => !v);
          break;
        case "quality":
          setSheet("quality");
          break;
        case "display":
          setSheet("display");
          break;
        case "clipboard":
          setClipSeen(s.remoteClipboard);
          setSheet("clipboard");
          break;
        case "snapshot":
          void s.snapshot().then((ok) => showToast(ok ? "Saved as this computer's picture" : "No picture to save yet"));
          break;
        case "disconnect":
          void leave();
          break;
      }
      setToolbarOpen(false);
    },
    [keyboardOn, leave, openKeyboard, s, showToast],
  );

  // The floating keyboard button: same path as the toolbar's Keyboard.
  const onKeyButton = useCallback(() => {
    tick("soft");
    const focused = document.activeElement === inputRef.current;
    switch (keyButtonTap(focused, nativeImeUp() ?? kb.shown)) {
      case "hide":
        openKeyboard(false);
        break;
      case "reshow":
        openKeyboard(false);
        openKeyboard(true);
        break;
      case "show":
        openKeyboard(true);
        break;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [kb.shown, openKeyboard]);

  // ------------------------------------------------------------ render

  const name = title?.trim() || hostName || (target.kind === "saved" && s.desktopName) || targetName(target);
  const level = badgeLevel(s.state, s.stats);
  const showDesktop = s.phase === "connected" || s.phase === "ended";
  const reconnecting = s.state.state === "reconnecting";
  const keyBarVisible = keyBarShown(keyBarChoice, { desktopShown: showDesktop, keyboardOn, keysOn });
  const keyButtonVisible = prefs.keyButton && s.phase === "connected" && !toolbarOpen && !coach && !sheet && !askLeave;
  const ringStyle = ring ? { left: ring.x, top: ring.y } : undefined;
  const look = pointerLook(prefs.pointerStyle, mode, s.hasCursorShape);

  return (
    // kb-open and kb-tight are set straight on the element as the keyboard
    // moves, and named here too: React writes the whole class list whenever
    // it changes (the key bar showing does), which wiped them, and the stage
    // went back to its size without the keyboard until the next resize.
    <div
      ref={rootRef}
      className={`dv-session mode-${mode}${keyBarVisible ? " has-keybar" : ""}${keyButtonVisible ? " has-keybtn" : ""}${kb.shown ? " kb-open" : ""}${kb.tight ? " kb-tight" : ""}`}
    >
      <div ref={safeProbeRef} className="dv-s-safe-probe" aria-hidden="true" />
      <div ref={stageRef} className="dv-s-stage" aria-label="The computer's screen" role="application">
        <canvas ref={setCanvas} className="dv-s-canvas" />
        {showDesktop ? (
          <>
            <div ref={haloRef} className={`dv-s-halo${look.marker ? ` is-${look.marker}` : " is-hidden"}`} aria-hidden="true" />
            <div ref={pointerRef} className={`dv-s-pointer${look.arrow ? "" : " is-hidden"}`} aria-hidden="true">
              <svg width="22" height="30" viewBox="0 0 11 15.5">
                <path d="M0.5 0.5 L0.5 13 L3.8 9.9 L6.2 15 L8.2 14.1 L5.9 9.1 L10.3 9.1 Z" fill="#fff" stroke="#111" strokeWidth="0.9" strokeLinejoin="round" />
              </svg>
            </div>
            {clickFlash ? <ClickFlash key={clickFlash.key} pointer={pointer.current} view={view.current} stage={stage} fb={fb.current} right={clickFlash.right} /> : null}
            {ring ? (
              <svg key={ring.key} className="dv-s-ring" style={ringStyle} viewBox="0 0 80 80" aria-hidden="true">
                <circle cx="40" cy="40" r="32" className="track" />
                <circle cx="40" cy="40" r="32" className="fill" />
              </svg>
            ) : null}
          </>
        ) : null}
      </div>

      {showDesktop ? (
        <>
          <button
            type="button"
            className={`dv-s-quality level-${level}${quiet ? " is-quiet" : ""}`}
            onClick={() => setSheet("stats")}
            aria-label={`${LEVEL_WORDS[level]}. Tap for details`}
          >
            <span className="bars" aria-hidden="true">
              <i />
              <i />
              <i />
            </span>
          </button>
          <Toolbar
            open={toolbarOpen}
            title={name}
            mode={mode}
            keyboardOn={keyboardOn}
            keysOn={keysOn}
            hasClipboard={!!s.remoteClipboard && s.remoteClipboard !== clipSeen}
            hasDisplays={displays !== null}
            quiet={quiet}
            onToggle={() => setToolbarOpen((v) => !v)}
            onAction={onTool}
          />
          {zoomed && !kb.shown ? (
            <button type="button" className="dv-s-zoomchip" onClick={() => {
              anim.current = { raf: 0, kind: "zoom", vx: 0, vy: 0, from: { ...view.current }, to: clampView(homeView(), stageSize.current, fb.current), t0: performance.now() };
              runAnim();
            }}>
              <IconZoomOut size={20} /> {backWords(prefs.screenFit)}
            </button>
          ) : null}
          {keyButtonVisible ? (
            <KeyButton
              pos={prefs.keyButtonPos}
              bottomInset={kb.px + (keyBarVisible ? (kb.tight ? KEYBAR_COMPACT : KEYBAR_FULL) : 0)}
              open={keyboardOn && (nativeImeUp() ?? kb.shown)}
              onTap={onKeyButton}
              onMoved={(keyButtonPos) => setPrefs({ keyButtonPos })}
            />
          ) : null}
          {sidewaysHint && !zoomed && !kb.shown ? (
            <button type="button" className="dv-s-hint" onClick={() => setSidewaysHint(false)}>
              <IconRotate size={30} />
              <span>
                Turn your phone sideways for a bigger picture, or pinch to zoom in
              </span>
            </button>
          ) : null}
          {reconnecting ? (
            <div className="dv-s-banner" role="status">
              <span className="dv-s-spinner" aria-hidden="true" /> Reconnecting, hold on
            </div>
          ) : null}
        </>
      ) : null}

      <input
        ref={inputRef}
        className="dv-s-hidden-input"
        defaultValue={SENTINEL}
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        aria-label="Type on the computer"
        readOnly={s.phase !== "connected"}
        enterKeyHint="send"
        onFocus={(e) => {
          // Only the keyboard button and the toolbar's Keyboard put the focus
          // here. Anything else (a WebView restoring focus) is let go again.
          if (intent.current.want) setKeyboardOn(true);
          else e.currentTarget.blur();
        }}
        onBlur={() => {
          setKeyboardOn(false);
          s.sender.current?.flush();
          // Turning the phone with the keyboard up, Android's WebView can
          // drop the field's focus while the keyboard stays on screen: the
          // key bar went away and the keyboard read as closed until the next
          // key. Nobody asked for that blur, so take the focus back.
          if (intent.current.blurred(performance.now())) {
            for (const ms of [700, 2000, 3500]) setTimeout(() => regainRef.current(), ms);
          }
        }}
        onInput={onInput}
        onKeyDown={onKeyDown}
        onKeyUp={onKeyUp}
        onCompositionStart={() => {
          hidden.current.compositionStart();
        }}
        onCompositionEnd={() => {
          hidden.current.compositionEnd();
        }}
      />

      {keyBarVisible ? <KeyBar mods={mods} metaLabel={metaLabelFor(os)} onPress={onKeyBar} /> : null}

      {s.phase === "connecting" ? <ConnectingScreen title={name} step={stepOf(s.state)} words={stepWords(s.state)} reconnecting={reconnecting} onCancel={() => void leave()} /> : null}
      {s.phase === "error" ? <ErrorScreen title={name} message={s.error} lanBlocked={s.lanBlocked} onRetry={s.reconnect} onExit={() => void leave()} onOpenSettings={s.openSettings} /> : null}
      {s.phase === "ended" && s.needsReconnect ? (
        <ReconnectCard
          title={name}
          kind={s.ended?.kind ?? "lost"}
          reason={s.ended?.reason ?? null}
          // A Boundary invitation is good for one session only.
          canReconnect={target.kind !== "boundary"}
          onReconnect={s.reconnect}
          onExit={() => void leave()}
        />
      ) : null}

      {s.credentials ? (
        <CredentialSheet
          open
          request={s.credentials}
          hostName={name}
          onSubmit={s.answerCredentials}
          onCancel={() => {
            s.cancelCredentials();
            void leave();
          }}
        />
      ) : null}
      {s.macChoice ? (
        <SessionSheet
          title={s.macChoice.consoleUser ? `${s.macChoice.consoleUser} is using this Mac` : "This Mac offers a choice"}
          onClose={() => {
            s.cancelCredentials();
            void leave();
          }}
        >
          <div className="dv-s-form">
            <p className="dv-s-lead">
              Ask them to share their screen, or log in to a separate session of your own. A separate session does not
              disturb them.
            </p>
            {s.macChoice.canShare ? (
              <button type="button" className="dv-s-big" onClick={() => s.chooseMacSession(true)}>
                Ask to share their screen
              </button>
            ) : null}
            {s.macChoice.canSeparate ? (
              <button type="button" className={s.macChoice.canShare ? "dv-s-plain" : "dv-s-big"} onClick={() => s.chooseMacSession(false)}>
                Log in separately
              </button>
            ) : null}
            <button
              type="button"
              className="dv-s-plain"
              onClick={() => {
                s.cancelCredentials();
                void leave();
              }}
            >
              Cancel
            </button>
          </div>
        </SessionSheet>
      ) : null}
      {s.macWaiting && s.phase === "connecting" ? (
        <SessionSheet
          title={`Waiting for ${s.macWaiting}`}
          onClose={() => {
            s.cancelCredentials();
            void leave();
          }}
        >
          <div className="dv-s-form">
            <p className="dv-s-lead">The Mac is asking {s.macWaiting} to share their screen. The picture appears once they accept.</p>
            <button
              type="button"
              className="dv-s-plain"
              onClick={() => {
                s.cancelCredentials();
                void leave();
              }}
            >
              Cancel request
            </button>
          </div>
        </SessionSheet>
      ) : null}
      {askLeave ? (
        <SessionSheet title={`Leave ${name}?`} onClose={() => setAskLeave(false)}>
          <div className="dv-s-form">
            <p className="dv-s-lead">The session ends. You can connect again from your computers.</p>
            <button type="button" className="dv-s-big" onClick={() => void leave()}>
              Leave
            </button>
            <button type="button" className="dv-s-plain" onClick={() => setAskLeave(false)}>
              Stay
            </button>
          </div>
        </SessionSheet>
      ) : null}
      {s.cert ? <CertificateSheet open prompt={s.cert} hostName={name} onAnswer={s.answerCert} /> : null}

      {sheet === "mode" ? (
        <ModeSheet
          mode={mode}
          pointer={sanitizePointerStyle(prefs.pointerStyle)}
          screenFit={sanitizeScreenFit(prefs.screenFit)}
          fullScreen={fullScreenChoice}
          keyBar={keyBarChoice}
          // Applies at once, behind the sheet, like the pointer.
          onScreenFit={(screenFit) => setPrefs({ screenFit })}
          onFullScreen={(fullScreen) => setPrefs({ fullScreen })}
          onKeyBar={(keyBar) => setPrefs({ keyBar })}
          onPick={(m) => {
            setMode(m);
            setSheet(null);
          }}
          // The sheet stays open: the pointer behind it changes as you pick.
          onPointer={(pointerStyle) => setPrefs({ pointerStyle })}
          onClose={() => setSheet(null)}
          onShowTips={() => {
            setSheet(null);
            setCoach(mode);
          }}
        />
      ) : null}
      {sheet === "quality" ? (
        <QualitySheet
          quality={quality}
          videoOk={hasVideoDecoder()}
          onPick={(q) => {
            setQualityState(q);
            s.setQuality(q);
            setSheet(null);
          }}
          onClose={() => setSheet(null)}
        />
      ) : null}
      {sheet === "display" && displays ? (
        <DisplaySheet
          displays={displays}
          onPick={(id) => {
            s.showDisplay(id);
            setSheet(null);
          }}
          onClose={() => setSheet(null)}
        />
      ) : null}
      {sheet === "clipboard" ? (
        <ClipboardSheet
          fromComputer={s.remoteClipboard}
          onSend={(text) => {
            if (s.sessionId) void api.sessionClipboard(s.sessionId, text).catch(() => {});
            setSheet(null);
            showToast("Sent. Paste it on the computer");
          }}
          onClose={() => setSheet(null)}
        />
      ) : null}
      {sheet === "stats" ? <StatsSheet stats={s.stats} route={s.route} onClose={() => setSheet(null)} onQuality={() => setSheet("quality")} /> : null}

      {coach && showDesktop && !s.credentials && !s.cert ? <Coach mode={coach} onDone={() => setCoach(null)} /> : null}

      {toast ? (
        <div className="dv-s-toast" role="status">
          {toast}
        </div>
      ) : null}
    </div>
  );
}

function ClickFlash({ pointer, view, stage, fb, right }: { pointer: { x: number; y: number }; view: View; stage: Size; fb: Size; right: boolean }) {
  if (fb.w === 0 || stage.w === 0) return null;
  const p = fbToScreen(view, stage, fb, pointer.x, pointer.y);
  return <span className={`dv-s-clickflash${right ? " right" : ""}`} style={{ left: p.x, top: p.y }} aria-hidden="true" />;
}

export default SessionScreen;
