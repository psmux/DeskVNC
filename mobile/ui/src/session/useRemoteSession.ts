/**
 * One remote session: connect through the `Api`, feed frames to the WebGL
 * renderer, keep the events in React state, and look after the app going to
 * the background and coming back.
 *
 * Patterned on the desktop app's ui/src/hooks/useSession.ts, cut down to what
 * the phone needs.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import type {
  Api,
  BoundaryRoute,
  ConnectTarget,
  CredentialRequest,
  Quality,
  SessionEvent,
  SessionState,
  SessionStats,
} from "../api/contract";
import { parseSshHostKeyPrompt } from "../api/contract";
import { SSH_SCHEME } from "../components/sheets/CertificateSheet";
import { MSG_CURSOR, MSG_FRAMEBUFFER, messageType, parseCursorMessage, parseFrameMessage } from "./render/frameProtocol";
import { WebGLRenderer } from "./render/WebGLRenderer";
import { FrameReceipts } from "./frameReceipts";
import { InputSender, SendLane } from "./input/packets";
import { DisplaySwitcher, sanitizeChoice, type DisplayChoice, type Displays } from "./displays";
import { readPrefs, setPrefs } from "../lib/prefs";
import { InputFailures, errorText } from "./input/failures";
import { endKind, isLocalNetworkRefusal, isSignInRefusal, isUnreachable, mergeEnd, type EndKind } from "./status";

export type Phase = "connecting" | "connected" | "error" | "ended";

export interface CertPromptData {
  fingerprint: string;
  subject: string;
  isChange: boolean;
  scheme: string;
}

/** True when this webview can decode H.264 itself (WebCodecs). */
export function hasVideoDecoder(): boolean {
  return typeof VideoDecoder !== "undefined" && typeof EncodedVideoChunk !== "undefined";
}

/**
 * The quality to ask Rust for. Without WebCodecs (older Android System
 * WebView, iOS before 16.4) the phone cannot show H.264 rects, so "auto",
 * which lets the computer pick video, is sent as "quality", the preset that
 * keeps to JPEG and raw tiles. See README.md in this folder.
 */
export function wireQuality(q: Quality, videoOk: boolean): Quality {
  return q === "auto" && !videoOk ? "quality" : q;
}

/**
 * The target for the next attempt once the computer has refused a sign in.
 * A saved computer's password is forgotten in the vault instead (see
 * `onSignInRefused` below), so only a connection that was not saved carries
 * one here, and it is dropped so the computer asks again.
 */
export function withoutPassword(target: ConnectTarget): ConnectTarget {
  return target.kind === "adhoc" && target.password !== undefined ? { ...target, password: undefined } : target;
}

export interface RemoteSession {
  phase: Phase;
  state: SessionState;
  sessionId: string | null;
  desktop: { w: number; h: number };
  desktopName: string | null;
  stats: SessionStats | null;
  /** How a Boundary session travels, once it is known. */
  route: BoundaryRoute | null;
  /**
   * Why a Boundary computer is not taking taps and keys right now, such as a
   * Mac at its lock screen, in words to show. Null while they land.
   */
  inputTrouble: string | null;
  /** A Boundary computer's displays, once it has said. Null when it never does. */
  displays: Displays | null;
  /** Counts up each time the picture becomes that of another display. */
  displaySwitches: number;
  /** Set, as a new object each time, when a picked display is not shown. */
  displayFailure: { label: string } | null;
  credentials: CredentialRequest | null;
  /** A Mac with someone at its screen asks which session to take. */
  macChoice: MacChoice | null;
  /** Who at the Mac is being asked to share their screen, while they decide. */
  macWaiting: string | null;
  cert: CertPromptData | null;
  error: string | null;
  remoteClipboard: string | null;
  hasCursorShape: boolean;
  /** Last pointer position the computer reported, framebuffer pixels. */
  serverCursor: { x: number; y: number; at: number } | null;
  /** Set when the app came back from the background and the session had ended. */
  needsReconnect: boolean;
  /** Why a session that was showing the desktop stopped, once it has. */
  ended: { kind: EndKind; reason: string | null } | null;
  /** Bumped on every frame message, so the screen can tell pixels arrived. */
  frames: number;
  renderer: React.RefObject<WebGLRenderer | null>;
  sender: React.RefObject<InputSender | null>;
  /** Types text from the phone keyboard, after every input queued before it. */
  sendText(text: string): void;
  attachCanvas(canvas: HTMLCanvasElement | null): void;
  reconnect(): void;
  disconnect(): Promise<void>;
  answerCredentials(username: string | null, password: string | null, save: boolean): void;
  cancelCredentials(): void;
  /** Answer the Mac's choice: true asks its user to share their screen. */
  chooseMacSession(share: boolean): void;
  /** Ask for another display. `displays` changes only once the computer shows it. */
  showDisplay(id: number): void;
  answerCert(accept: boolean): void;
  setQuality(q: Quality): void;
  snapshot(): Promise<boolean>;
  notice: string | null;
  /** Set, as a new object each time, when taps and keys keep failing to send. */
  inputFailure: { message: string } | null;
  /**
   * True when the connect failed and Android 17 is keeping DeskVNC off the
   * local network (Nearby devices is not allowed), so the error screen
   * explains that and offers the settings page.
   */
  lanBlocked: boolean;
  /** Opens DeskVNC's page in Android settings. */
  openSettings(): void;
}

const IDLE: SessionState = { state: "connecting" };

export interface MacChoice {
  consoleUser: string;
  canShare: boolean;
  canSeparate: boolean;
}

export function useRemoteSession(api: Api, target: ConnectTarget, initialQuality: Quality = "auto"): RemoteSession {
  const [phase, setPhase] = useState<Phase>("connecting");
  const [state, setState] = useState<SessionState>(IDLE);
  const [sessionId, setSessionId] = useState<string | null>(null);
  const [desktop, setDesktop] = useState({ w: 0, h: 0 });
  const [desktopName, setDesktopName] = useState<string | null>(null);
  const [stats, setStats] = useState<SessionStats | null>(null);
  const [route, setRoute] = useState<BoundaryRoute | null>(null);
  const [inputTrouble, setInputTrouble] = useState<string | null>(null);
  const [displays, setDisplays] = useState<Displays | null>(null);
  const [displaySwitches, setDisplaySwitches] = useState(0);
  const [displayFailure, setDisplayFailure] = useState<{ label: string } | null>(null);
  const [credentials, setCredentials] = useState<CredentialRequest | null>(null);
  const [macChoice, setMacChoice] = useState<MacChoice | null>(null);
  const [macWaiting, setMacWaiting] = useState<string | null>(null);
  const [cert, setCert] = useState<CertPromptData | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [remoteClipboard, setRemoteClipboard] = useState<string | null>(null);
  const [hasCursorShape, setHasCursorShape] = useState(false);
  const [serverCursor, setServerCursor] = useState<{ x: number; y: number; at: number } | null>(null);
  const [needsReconnect, setNeedsReconnect] = useState(false);
  const [ended, setEnded] = useState<{ kind: EndKind; reason: string | null } | null>(null);
  const [frames, setFrames] = useState(0);
  const [attempt, setAttempt] = useState(0);
  const [canvas, setCanvas] = useState<HTMLCanvasElement | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [inputFailure, setInputFailure] = useState<{ message: string } | null>(null);
  const [lanBlocked, setLanBlocked] = useState(false);

  const renderer = useRef<WebGLRenderer | null>(null);
  const sender = useRef<InputSender | null>(null);
  const textOut = useRef<((text: string) => void) | null>(null);
  const sid = useRef<string | null>(null);
  const switcher = useRef<DisplaySwitcher | null>(null);
  // The display picked on this screen, for a computer that is not saved.
  const picked = useRef<{ target: ConnectTarget; choice: DisplayChoice } | null>(null);
  const phaseRef = useRef<Phase>("connecting");
  const quality = useRef<Quality>(initialQuality);
  const hidden = useRef(false);
  const endedWhileHidden = useRef(false);
  const exiting = useRef(false);
  // Set when the computer refused the name or password. The next attempt
  // then goes without the old password, so the computer asks for a new one.
  const refused = useRef<{ target: ConnectTarget; forgotten: Promise<void> } | null>(null);
  // Set once Android's local network prompt was shown for this screen, so a
  // yes dials again once and never loops. Try again clears it.
  const askedLan = useRef(false);
  // The SSH computer's key the person said yes to, sent with the next
  // attempt so Rust pins it and dials again (a tunnelled computer, #91).
  const acceptedSshKey = useRef<string | null>(null);

  const go = useCallback((p: Phase) => {
    phaseRef.current = p;
    setPhase(p);
  }, []);

  // Renderer lives as long as the canvas does.
  useEffect(() => {
    if (!canvas) return;
    let r: WebGLRenderer;
    try {
      r = new WebGLRenderer(canvas);
    } catch (e) {
      setError(`This phone could not start the picture: ${String(e)}`);
      go("error");
      return;
    }
    r.onNotice = (m) => setNotice(m);
    renderer.current = r;
    r.start();
    return () => {
      r.dispose();
      if (renderer.current === r) renderer.current = null;
    };
  }, [canvas, go]);

  // Connect, once per attempt.
  useEffect(() => {
    if (!canvas) return;
    let cancelled = false;
    let mySid: string | null = null;
    const videoOk = hasVideoDecoder();
    let frameCount = 0;
    let frameFlush = 0;
    const receipts = new FrameReceipts((id, count) => {
      if (!cancelled) void api.sessionFramesTaken(id, count).catch(() => {});
    });
    if (refused.current && refused.current.target !== target) refused.current = null;
    const wire = refused.current ? withoutPassword(target) : target;
    let refusedHere = false;

    // A remembered password the computer turned down is stale. Sending it
    // again on Try again, with no prompt, only added to the server's count
    // of failed sign ins, so it goes now. The user name stays, and fills in
    // the sign in sheet the computer raises on the next attempt. Whatever is
    // typed there is remembered again only if Remember is still on, and only
    // once the computer accepts it (session_credentials on the Rust side).
    const onSignInRefused = (): void => {
      if (refusedHere) return;
      refusedHere = true;
      const forgotten =
        target.kind === "saved"
          ? api.hostsSetSecret(target.hostId, null, "").catch((e: unknown) => console.warn(`could not forget the password: ${errorText(e)}`))
          : Promise.resolve();
      refused.current = { target, forgotten };
    };

    go("connecting");
    setState(IDLE);
    setError(null);
    setInputFailure(null);
    setNeedsReconnect(false);
    setEnded(null);
    setCredentials(null);
    setMacChoice(null);
    setMacWaiting(null);
    setCert(null);
    setStats(null);
    setInputTrouble(null);
    setDisplays(null);
    setDisplayFailure(null);
    setLanBlocked(false);
    endedWhileHidden.current = false;
    exiting.current = false;

    // The first list can come before `sessionConnect` has said the id.
    let eventSid = "";
    const choose = new DisplaySwitcher({
      ask: (id) => api.sessionShowDisplay(mySid ?? eventSid, id),
      onDisplays: setDisplays,
      onSwitched: () => setDisplaySwitches((n) => n + 1),
      onFailed: (label) => setDisplayFailure({ label }),
      recall: () => {
        if (target.kind === "saved") return sanitizeChoice(readPrefs().displayChoices?.[target.hostId]);
        return picked.current?.target === target ? picked.current.choice : null;
      },
      remember: (choice) => {
        if (target.kind === "saved") setPrefs({ displayChoices: { ...readPrefs().displayChoices, [target.hostId]: choice } });
        else picked.current = { target, choice };
      },
    });
    switcher.current = choose;

    const onFrame = (buf: ArrayBuffer): void => {
      if (cancelled) return;
      const t = messageType(buf);
      // Every frame message is acknowledged, drawn or not, or Rust would
      // hold the next one back until its timeout.
      if (t === MSG_FRAMEBUFFER) receipts.took();
      const r = renderer.current;
      if (!r) return;
      if (t === MSG_FRAMEBUFFER) {
        const msg = parseFrameMessage(buf);
        if (msg) r.applyFrame(msg);
        frameCount++;
        if (!frameFlush) {
          // One React update per animation frame at most, not per message.
          frameFlush = requestAnimationFrame(() => {
            frameFlush = 0;
            setFrames(frameCount);
          });
        }
        if (phaseRef.current === "connecting" && msg && msg.rects.length > 0) go("connected");
      } else if (t === MSG_CURSOR) {
        const c = parseCursorMessage(buf);
        if (c) {
          r.setCursorShape(c.width, c.height, c.hotspotX, c.hotspotY, c.pixels);
          setHasCursorShape(c.width > 0 && c.height > 0);
        }
      }
    };

    const onEvent = (e: SessionEvent): void => {
      if (cancelled) return;
      if (mySid && e.sessionId && e.sessionId !== mySid) return;
      switch (e.type) {
        case "state-changed": {
          setState(e.state);
          if (e.state.state === "connected" || e.state.state === "disconnected") {
            setMacChoice(null);
            setMacWaiting(null);
          }
          if (e.state.state === "connected") {
            go("connected");
          } else if (e.state.state === "disconnected") {
            choose.clear();
            if (exiting.current) return;
            if (hidden.current) endedWhileHidden.current = true;
            if (isSignInRefusal(e.state.reason)) onSignInRefused();
            if (phaseRef.current === "connected" || phaseRef.current === "ended") {
              // A second reason can follow the first: the background one
              // comes after the driver's own clean end.
              const reason = e.state.reason;
              const kind = endKind(reason, endedWhileHidden.current);
              setEnded((prev) => {
                const merged = mergeEnd(prev?.kind ?? null, kind);
                return { kind: merged, reason: merged === prev?.kind ? prev.reason : reason };
              });
              setNeedsReconnect(true);
              go("ended");
            } else {
              const reason = e.state.reason;
              setError((prev) => prev ?? reason);
              go("error");
            }
          }
          break;
        }
        case "desktop-resize":
          renderer.current?.setRemoteSize(e.width, e.height);
          setDesktop({ w: e.width, h: e.height });
          break;
        case "desktop-name":
          setDesktopName(e.name);
          break;
        case "cursor-position":
          renderer.current?.setCursorPosition(e.x, e.y);
          setServerCursor({ x: e.x, y: e.y, at: performance.now() });
          break;
        case "clipboard-text":
          setRemoteClipboard(e.text);
          break;
        case "certificate-prompt":
          setCert({ fingerprint: e.fingerprint, subject: e.subject, isChange: e.isChange, scheme: e.scheme });
          break;
        case "credentials-required":
          setCredentials(e.request);
          break;
        case "mac-session-choice":
          setMacChoice({ consoleUser: e.consoleUser, canShare: e.canShare, canSeparate: e.canSeparate });
          break;
        case "mac-session-waiting":
          setMacChoice(null);
          setMacWaiting(e.consoleUser);
          break;
        case "mac-session-granted":
          setMacChoice(null);
          setMacWaiting(null);
          break;
        case "stats":
          setStats(e.stats);
          break;
        case "boundary-route":
          setRoute(e.route);
          break;
        case "boundary-input":
          setInputTrouble(typeof e.trouble === "string" ? e.trouble : null);
          break;
        case "boundary-displays":
          eventSid = e.sessionId;
          choose.onList(e.displays, e.shown);
          break;
        case "error":
          if (isSignInRefusal(e.message)) onSignInRefused();
          setError(e.message);
          if (phaseRef.current !== "connected") go("error");
          break;
        case "ended":
          choose.clear();
          if (exiting.current) return;
          if (hidden.current) endedWhileHidden.current = true;
          setEnded((prev) => prev ?? { kind: endedWhileHidden.current ? "paused" : "lost", reason: null });
          setNeedsReconnect(true);
          if (phaseRef.current !== "error") go("ended");
          break;
        default:
          break;
      }
    };

    api
      .sessionConnect(wire, onFrame, onEvent, acceptedSshKey.current ?? undefined)
      .then(({ sessionId: id }) => {
        if (cancelled) {
          void api.sessionDisconnect(id).catch(() => {});
          return;
        }
        mySid = id;
        sid.current = id;
        receipts.setSession(id);
        setSessionId(id);
        const failures = new InputFailures({
          onPersistent: (message) => {
            if (!cancelled) setInputFailure({ message });
          },
        });
        // Input bodies and typed text share one lane, so they reach the
        // computer in the order they were made.
        const lane = new SendLane();
        const snd = new InputSender({
          send: (seq, body) =>
            lane.run(() => api.sessionInput(id, seq, body)).then(
              () => failures.ok(),
              (err: unknown) => failures.fail(err),
            ),
        });
        sender.current = snd;
        textOut.current = (text) => {
          snd.flush(true);
          lane.run(() => api.sessionText(id, text)).catch(() => {});
        };
        const q = wireQuality(quality.current, videoOk);
        if (q !== "auto") void api.sessionQuality(id, q).catch(() => {});
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        const message = typeof err === "string" ? err : err instanceof Error ? err.message : String(err);
        // The tunnel's SSH computer is new to this phone. Ask, the way a
        // new VNC key is asked about; a yes dials again with its fingerprint.
        const sshKey = parseSshHostKeyPrompt(message);
        if (sshKey) {
          setCert({
            fingerprint: sshKey.fingerprint,
            subject: `${sshKey.host}:${sshKey.port}${sshKey.keyType ? `, ${sshKey.keyType}` : ""}`,
            isChange: false,
            scheme: SSH_SCHEME,
          });
          return;
        }
        // Android 17 would have dropped the connect (the computer is on this
        // network and DeskVNC may not use it), so Rust refused before dialing.
        // This is the moment to ask: the person just pressed Connect. A yes
        // dials again; a no, or a phone that will not ask any more, explains.
        if (isLocalNetworkRefusal(message) && !askedLan.current) {
          askedLan.current = true;
          void api
            .localNetworkAsk()
            .catch(() => "denied" as const)
            .then((answer) => {
              if (cancelled) return;
              if (answer === "granted") {
                setAttempt((a) => a + 1);
                return;
              }
              setLanBlocked(true);
              setError(message);
              go("error");
            });
          return;
        }
        if (isLocalNetworkRefusal(message)) setLanBlocked(true);
        setError(message);
        go("error");
      });

    return () => {
      cancelled = true;
      choose.clear();
      if (switcher.current === choose) switcher.current = null;
      if (frameFlush) cancelAnimationFrame(frameFlush);
      const s = sender.current;
      if (s && mySid) s.releaseAll();
      sender.current = null;
      textOut.current = null;
      if (mySid) void api.sessionDisconnect(mySid).catch(() => {});
      sid.current = null;
      setSessionId(null);
    };
  }, [api, target, attempt, canvas, go]);

  // Background and foreground.
  useEffect(() => {
    const onVis = (): void => {
      const r = renderer.current;
      if (document.visibilityState === "hidden") {
        hidden.current = true;
        sender.current?.releaseAll();
        r?.stop();
      } else {
        hidden.current = false;
        if (endedWhileHidden.current || phaseRef.current === "ended") {
          setNeedsReconnect(true);
          setEnded((prev) => prev ?? { kind: "paused", reason: null });
          if (phaseRef.current !== "error") go("ended");
        } else {
          r?.start();
          r?.markDirty();
        }
      }
    };
    document.addEventListener("visibilitychange", onVis);
    return () => document.removeEventListener("visibilitychange", onVis);
  }, [go]);

  // A connect that timed out may have been dropped by Android 17 for want of
  // the local network permission, when Rust could not tell the computer was
  // on this network (an address behind the router, say). Look, so the error
  // can say so.
  useEffect(() => {
    if (phase !== "error" || !isUnreachable(error)) return;
    let live = true;
    api
      .localNetworkState()
      .then((s) => {
        if (live && s === "denied") setLanBlocked(true);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [api, phase, error]);

  const openSettings = useCallback(() => {
    void api.openAppSettings().catch((e: unknown) => console.warn(`could not open settings: ${errorText(e)}`));
  }, [api]);

  const reconnect = useCallback(() => {
    exiting.current = false;
    askedLan.current = false;
    const r = refused.current;
    // After a refusal the vault is cleared first, or Rust would read the old
    // password for this attempt too.
    if (r) void r.forgotten.then(() => setAttempt((a) => a + 1));
    else setAttempt((a) => a + 1);
  }, []);

  const snapshot = useCallback(async (): Promise<boolean> => {
    const r = renderer.current;
    const id = sid.current;
    if (!r || !id || !r.hasFrame()) return false;
    const shot = r.readPreviewRGBA(480);
    if (!shot) return false;
    try {
      await api.sessionSnapshot(id, shot.pixels, shot.width, shot.height);
      return true;
    } catch (err) {
      console.warn(`session snapshot failed: ${errorText(err)}`);
      return false;
    }
  }, [api]);

  const sendText = useCallback((text: string) => textOut.current?.(text), []);

  const disconnect = useCallback(async (): Promise<void> => {
    exiting.current = true;
    const id = sid.current;
    if (id && phaseRef.current === "connected") await snapshot();
    sender.current?.releaseAll();
    if (id) await api.sessionDisconnect(id).catch(() => {});
  }, [api, snapshot]);

  const answerCredentials = useCallback(
    (username: string | null, password: string | null, save: boolean) => {
      const id = sid.current;
      setCredentials(null);
      if (id) void api.sessionCredentials(id, username, password, save).catch((e) => setError(String(e)));
    },
    [api],
  );

  // Saying no to a sign in is a choice, not a failure: stop quietly, and the
  // screen goes back to where the person came from.
  const cancelCredentials = useCallback(() => {
    setCredentials(null);
    const id = sid.current;
    exiting.current = true;
    if (id) void api.sessionDisconnect(id).catch(() => {});
  }, [api]);

  const chooseMacSession = useCallback(
    (share: boolean) => {
      const id = sid.current;
      setMacChoice(null);
      if (id) void api.sessionChooseMacSession(id, share).catch((e) => setError(String(e)));
    },
    [api],
  );

  const showDisplay = useCallback((id: number) => switcher.current?.pick(id), []);

  const answerCert = useCallback(
    (accept: boolean) => {
      const c = cert;
      const id = sid.current;
      setCert(null);
      if (c?.scheme === SSH_SCHEME) {
        // No session exists yet: the tunnel comes up before one does.
        if (accept) {
          acceptedSshKey.current = c.fingerprint;
          setAttempt((a) => a + 1);
          return;
        }
      } else if (c && id) void api.sessionTrust(id, c.fingerprint, c.scheme, accept).catch(() => {});
      if (!accept) {
        exiting.current = true;
        setError("You chose not to trust this computer, so we did not connect.");
        go("error");
      }
    },
    [api, cert, go],
  );

  const setQuality = useCallback(
    (q: Quality) => {
      quality.current = q;
      const id = sid.current;
      if (id) void api.sessionQuality(id, wireQuality(q, hasVideoDecoder())).catch(() => {});
    },
    [api],
  );

  return {
    phase,
    state,
    sessionId,
    desktop,
    desktopName,
    stats,
    route,
    credentials,
    macChoice,
    macWaiting,
    cert,
    error,
    remoteClipboard,
    hasCursorShape,
    serverCursor,
    needsReconnect,
    ended,
    frames,
    renderer,
    sender,
    sendText,
    attachCanvas: setCanvas,
    reconnect,
    disconnect,
    answerCredentials,
    cancelCredentials,
    chooseMacSession,
    showDisplay,
    answerCert,
    setQuality,
    snapshot,
    notice,
    inputFailure,
    inputTrouble,
    displays,
    displaySwitches,
    displayFailure,
    lanBlocked,
    openSettings,
  };
}
