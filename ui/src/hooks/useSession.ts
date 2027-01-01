/**
 * Session lifecycle hook. Wires the framebuffer Channel and `session://event`
 * listener. High-frequency data (frames, cursor) flows through `bridge`
 * callbacks straight to the renderer, it NEVER touches React state. Only
 * low-frequency state (connection state, stats, prompts) is React state.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { Channel, invoke } from "@tauri-apps/api/core";
import {
  cancelCredentials,
  inTauri,
  provideCredentials,
  safeInvoke,
  safeListen,
} from "../lib/tauri";
import {
  mockCredentialRequest,
  mockDisconnectReason,
  mockThumbnailKey,
  saveMockThumbnail,
} from "../lib/mock";
import {
  MSG_CURSOR,
  MSG_FRAMEBUFFER,
  messageType,
  parseCursorMessage,
  parseFrameMessage,
  type FrameMessage,
} from "../render/frameProtocol";
import { encodeTerminalInput, encodeTerminalResize } from "../render/input";
import type { PromptAnswer } from "../lib/credentials";
import { nextRemoteClipboard, type RemoteClipboard } from "../lib/clipboardEcho";
import { initTrace, traceMark } from "../render/trace";
import { PREF_BOUNDARY_SOUND, readBoolPref } from "../lib/prefs";
import type {
  BoundaryRoute,
  BoundaryDisplay,
  BoundarySound,
  CertificateDigests,
  CredentialRequest,
  PinScheme,
  ProtocolKind,
  QualityPreset,
  RemoteScreen,
  SessionConnectOutcome,
  SessionEventPayload,
  SessionState,
  SessionStats,
} from "../lib/types";
import { DEFAULT_PORT, isProtocolKind } from "../lib/types";
import { readDisplays } from "../lib/boundaryDisplays";
import { macShareWithdrawn, type MacSessionPrompt } from "../lib/macSession";

export interface SessionBridge {
  onFrame: (msg: FrameMessage) => void;
  onDesktopResize: (width: number, height: number) => void;
  onCursorShape: (w: number, h: number, hx: number, hy: number, rgba: Uint8Array) => void;
  onCursorPosition: (x: number, y: number) => void;
  /**
   * PTY bytes for a remote shell (msg_type 3). `stream` 0 is ordinary output;
   * 1 is a terminal-mode reset the client must apply exactly like output but
   * never log or replay as something the server said (FRAME_FORMAT.md). A VNC
   * or RDP session never receives this message type, so a bridge that ignores
   * it is not losing anything.
   */
  onPty: (stream: number, bytes: Uint8Array) => void;
  /**
   * A Boundary computer's displays and the `id` of the one in the picture; an
   * empty list once the connection they belong to is gone. A callback because
   * the order matters and state updates may merge (`lib/boundaryDisplays`).
   */
  onBoundaryDisplays?: (shown: number, displays: BoundaryDisplay[]) => void;
}

/**
 * `ssh-attached` and `ssh-notice` are not yet part of `SessionEvent` in
 * `lib/types.ts` (owned elsewhere); the shapes here are the ones
 * `ssh_event_json` in `commands/session.rs` actually emits. Widening the
 * listener's payload type locally, rather than editing that union, keeps this
 * file's PTY wiring self-contained until the two land there.
 */
type SshOnlyEvent =
  | { type: "ssh-attached"; multiplexer: string | null; resumed: boolean }
  | { type: "ssh-notice"; message: string };

/** `SessionEventPayload`, widened by `SshOnlyEvent` for the listener below. */
type SessionOrSshEventPayload = SessionEventPayload | (SshOnlyEvent & { sessionId: string });

export interface CertPromptState {
  fingerprint: string;
  subject: string;
  isChange: boolean;
  /**
   * Which server key this fingerprint belongs to. Carried through the dialog
   * untouched and handed back to `trust_certificate`, so the pin is stored
   * against the key the user actually verified. Never displayed.
   */
  scheme: PinScheme;
  /** The certificate's thumbprint and SHA-256, for display only. */
  certificate: CertificateDigests | null;
  /** For a changed key, the fingerprint trusted before. Display only. */
  previous: string | null;
}

export interface SessionParams {
  sessionId: string | null;
  profileId: string | null;
  address: string | null;
  port: number;
  name: string;
  /**
   * Which protocol this session speaks. The window's query string carries it
   * only when it is not VNC, so an absent key reads as `"vnc"` and every URL
   * an older build produced still parses.
   */
  protocol: ProtocolKind;
}

/**
 * First contact (or a hard-stop change) with an SSH host key. Unlike
 * `CertPromptState` this happens BEFORE any session exists: the shell's
 * `connect_session` returned without spawning one, and accepting re-invokes
 * it with the fingerprint.
 */
export interface SshHostKeyPromptState {
  host: string;
  port: number;
  /** Present for first contact. */
  keyType?: string;
  fingerprint: string;
  /** A pinned key CHANGED: never acceptable from here. */
  changed: boolean;
  expected?: string;
  /** The key belongs to a tunnel gateway, not to the machine being opened. */
  gateway: boolean;
}

export interface SessionApi {
  boundaryControl: boolean | null;
  /**
   * A Boundary session only: whether its computer puts text sent from here on
   * its clipboard right now (while this helper has control there). `false`
   * until the computer says so, and for good from one too old to carry a
   * clipboard; `null` for every other protocol, whose clipboard is its own.
   */
  boundaryClipboardWrite: boolean | null;
  /** A Boundary session only: its route once known, `null` until then and for every other protocol. */
  boundaryRoute: BoundaryRoute | null;
  /**
   * A Boundary session only: why its computer is not taking typing and clicks
   * right now (a Mac at its lock screen, say), in words to show. `null` while
   * input lands, and for every other protocol.
   */
  boundaryInputTrouble: string | null;
  /**
   * A Boundary session only: the Windows computer shows its secure desktop
   * (a UAC prompt, the lock screen or the Ctrl+Alt+Del screen). `false` on its
   * own desktop, and for every other protocol.
   */
  boundarySecureDesktop: boolean;
  /** A Boundary session only: its sound, once the computer says; `null` until then and for every other protocol. */
  boundarySound: BoundarySound | null;
  state: SessionState;
  desktopName: string;
  /**
   * The server's monitor layout, empty until (and unless) it sends an
   * ExtendedDesktopSize rectangle describing one. Low-frequency, so it is
   * React state rather than a bridge callback.
   */
  screens: RemoteScreen[];
  stats: SessionStats | null;
  certPrompt: CertPromptState | null;
  /** The SSH tunnel gateway needs a trust decision before connecting. */
  sshHostKeyPrompt: SshHostKeyPromptState | null;
  /** Handshake is parked waiting for a password (PRD/10 §3.4). */
  credentialRequest: CredentialRequest | null;
  /**
   * A Mac with someone else at its screen: the choice to make, or the wait
   * for that person to accept. `null` otherwise and for every other server.
   */
  macSession: MacSessionPrompt | null;
  /**
   * The last prompt answer in this window, without its password, so the next
   * prompt (a rejection asked again, or a Reconnect) starts from it. Kept
   * across `retryConnect` on purpose: that is the case it exists for.
   */
  lastCredentialAnswer: PromptAnswer | null;
  /** A fresh value per arrival, so a repeat of the same text still lands. */
  remoteClipboard: RemoteClipboard | null;
  bellTick: number;
  /**
   * Set once `ssh-attached` arrives; null before then, and for every non-SSH
   * session. `resumed` is the one worth interrupting for: it means the attach
   * found a session already running, so the user's work survived a drop.
   */
  sshAttached: { multiplexer: string | null; resumed: boolean } | null;
  /** Most recent `ssh-notice` line, for a status area, never the terminal. */
  sshNotice: string | null;
  /**
   * Queue one input packet for `send_input`.
   *
   * `coalesceKey` exists for pointer motion and for nothing else. A packet
   * queued with a key replaces the pending packet holding that same key
   * instead of queueing behind it, so a stream of positions cannot pile up
   * behind one slow IPC round trip. Anything carrying a state transition (a
   * press, a release, a keystroke) must leave it undefined so it stays
   * strictly ordered.
   */
  sendInput: (packet: Uint8Array, coalesceKey?: string) => void;
  /** Bytes to write to the remote PTY (kind 3); split and queued the same way
   *  pointer/key packets are, see `sendInput`. */
  sendTerminalInput: (bytes: Uint8Array) => void;
  /** New terminal grid size in character cells (kind 4). */
  sendTerminalResize: (cols: number, rows: number) => void;
  disconnect: () => void;
  reconnectNow: () => void;
  setQuality: (preset: QualityPreset) => void;
  setViewOnly: (viewOnly: boolean) => void;
  /** Unmute or mute a Boundary session's sound. */
  setBoundarySound: (on: boolean) => void;
  /**
   * Ask a Boundary computer to show another of its displays. False when there
   * is no session to ask; the answer itself is the next `onBoundaryDisplays`.
   */
  showBoundaryDisplay: (display: number) => Promise<boolean>;
  /** Re-fetch the whole screen every second (manual staleness override). */
  setAlwaysRefresh: (enabled: boolean) => void;
  refreshScreen: () => void;
  requestResize: (width: number, height: number) => void;
  sendClipboard: (text: string) => Promise<void>;
  releaseAllKeys: () => void;
  /**
   * Persist a library thumbnail from raw RGBA (no-op for ad-hoc sessions).
   * Resolves once the shell has taken the pixels, so a window that is closing
   * can wait for it.
   */
  captureThumbnail: (width: number, height: number, rgba: Uint8Array) => Promise<void>;
  trustCertificate: (permanent: boolean) => void;
  dismissCertPrompt: () => void;
  /** Pin the gateway key shown in `sshHostKeyPrompt` and connect again. */
  acceptSshHostKey: () => void;
  /** Dismiss the gateway prompt and abandon the connection attempt. */
  dismissSshHostKeyPrompt: () => void;
  /**
   * Answer the credentials prompt. `username` is null for password-only
   * methods, `domain` for everything except an RDP logon that has one; `save`
   * asks the shell to remember it *if* the server accepts it. The password
   * goes JS → Rust and is never read back.
   */
  submitCredentials: (
    username: string | null,
    domain: string | null,
    password: string,
    save: boolean,
  ) => void;
  /** Dismiss the credentials prompt and abandon the connection attempt. */
  dismissCredentialPrompt: () => void;
  /** Answer the Mac's session choice: share the person's screen, or a separate session. */
  chooseMacSession: (share: boolean) => void;
  /** Dismiss the choice, or withdraw a request the person at the Mac has not answered. */
  cancelMacSession: () => void;
  /**
   * Start the session again from scratch.
   *
   * `reprompt` asks the shell to ignore the stored password for this attempt,
   * so a credential the server has already rejected is not silently replayed, * the interactive prompt comes up instead and the user can type a new one
   * (and tick "Remember" to replace what is in the keychain).
   */
  retryConnect: (options?: { reprompt?: boolean }) => void;
}

/**
 * Coerce a `state-changed` payload into something safe to render.
 *
 * The UI treats `reason`/`method` as strings and calls string methods on them
 * (`diagnose()` does `reason.toLowerCase()`). A payload missing one used to
 * throw *during render*, which unmounts the whole tree and leaves a blank
 * session window with no way out, the reported "crash". Anything unrecognised
 * is dropped rather than rendered.
 */
function normalizeState(raw: unknown): SessionState | null {
  if (!raw || typeof raw !== "object") return null;
  const s = raw as Record<string, unknown>;
  const text = (v: unknown, fallback = ""): string => (typeof v === "string" ? v : fallback);
  const num = (v: unknown, fallback = 0): number => (typeof v === "number" && Number.isFinite(v) ? v : fallback);
  switch (s.state) {
    case "idle":
    case "resolving":
    case "connecting":
    case "negotiating":
    case "connected":
      return { state: s.state };
    case "authenticating":
      return { state: "authenticating", method: text(s.method, "the server's method") };
    case "reconnecting":
      return {
        state: "reconnecting",
        attempt: num(s.attempt, 1),
        next_retry_ms: num(s.next_retry_ms, 0),
        reason: text(s.reason),
      };
    case "disconnected":
      return {
        state: "disconnected",
        reason: text(s.reason, "The connection ended."),
        can_retry: s.can_retry !== false,
      };
    default:
      return null;
  }
}

/**
 * Map the UI's quality shorthand onto the `vnc_core::QualityPreset` wire
 * value (serde `rename_all = "kebab-case"`). Only "bw" differs.
 */
function wireQuality(preset: QualityPreset): string {
  return preset === "bw" ? "black-and-white" : preset;
}

/** `msg_type = 3`, PTY bytes: FRAME_FORMAT.md's "msg_type = 3, PTY bytes". */
const MSG_PTY = 3;
const PTY_HEADER_LEN = 8;

/**
 * Parse one PTY-bytes channel message. Returns null on a truncated header or
 * a `len` that overruns the buffer, the same "drop the whole message" rule
 * `parseFrameMessage` follows for a malformed frame, rather than reading past
 * the buffer or handing the terminal a truncated escape sequence.
 */
function parsePtyMessage(buffer: ArrayBuffer): { stream: number; bytes: Uint8Array } | null {
  if (buffer.byteLength < PTY_HEADER_LEN) return null;
  const dv = new DataView(buffer);
  const stream = dv.getUint8(1);
  const len = dv.getUint32(4, true);
  if (buffer.byteLength < PTY_HEADER_LEN + len) return null;
  return { stream, bytes: new Uint8Array(buffer, PTY_HEADER_LEN, len) };
}

export function readSessionParams(): SessionParams {
  const q = new URLSearchParams(window.location.search);
  const rawProtocol = q.get("protocol");
  const protocol: ProtocolKind = isProtocolKind(rawProtocol) ? rawProtocol : "vnc";
  return {
    sessionId: q.get("sessionId"),
    profileId: q.get("profileId"),
    address: q.get("address"),
    port: parseInt(q.get("port") ?? String(DEFAULT_PORT[protocol]), 10) || DEFAULT_PORT[protocol],
    name: q.get("name") ?? q.get("address") ?? "remote computer",
    protocol,
  };
}

/**
 * Copy for the connecting overlay's `authenticating` stage.
 *
 * The wire values are stable identifiers the workspace owns, not sentences,
 * so this maps them to copy the UI owns. An unrecognised one is shown
 * verbatim rather than as a blank, which is what already happens for a VNC
 * method this build has never heard of.
 */
export function authMethodLabel(method: string): string {
  switch (method) {
    case "nla-ntlm":
      return "CredSSP, NTLM";
    // Spelled out rather than abbreviated: this is a downgrade the user chose
    // to allow, and it should read like one.
    case "tls":
      return "TLS only, no network level authentication";
    case "nla-kerberos":
      return "CredSSP, Kerberos";
    default:
      return method;
  }
}

/** The generic name the Boundary driver reports for a computer that does not say its own. */
export const BOUNDARY_GENERIC_NAME = "Boundary support";

const MACHINE_ID_AT_FRONT = /^([0-9a-f]{64})(?:@.*)?$/i;

/**
 * What a session's tab should be called once the server reports a desktop
 * name, or null to keep the name it has.
 *
 * Boundary needs its own rule, since every computer reached through it used
 * to read "Boundary support". A saved host keeps the name the person gave it.
 * A computer that says its own name (DeskVNC Support 0.36.12 and later) is
 * called that. An older one opened by machine ID is called by the start of
 * its ID, so two of them are never told apart only by their order.
 */
export function tabNameFor(
  protocol: SessionParams["protocol"],
  profileId: string | null,
  address: string | null,
  name: string,
): string | null {
  if (protocol !== "boundary") return name;
  if (profileId !== null) return null;
  if (name !== BOUNDARY_GENERIC_NAME) return name;
  const id = MACHINE_ID_AT_FRONT.exec((address ?? "").trim());
  return id ? `Boundary ${id[1].slice(0, 8).toLowerCase()}` : name;
}

export function useSession(
  params: SessionParams,
  bridge: SessionBridge,
  /**
   * How much room this view will have, in CSS pixels, when it is something
   * other than the whole window. A pane in a split knows its size before the
   * viewer inside it mounts, and an RDP session that asked for the window's
   * size would connect at a desktop twice the width of the quarter it is
   * about to be shown in, then resize the moment the canvas measured itself.
   */
  available?: { width: number; height: number },
): SessionApi {
  const [state, setState] = useState<SessionState>({ state: "connecting" });
  const [desktopName, setDesktopName] = useState(params.name);
  const [boundaryControl, setBoundaryControl] = useState<boolean | null>(params.protocol === "boundary" ? false : null);
  const [boundaryClipboardWrite, setBoundaryClipboardWrite] = useState<boolean | null>(
    params.protocol === "boundary" ? false : null,
  );
  const [boundaryRoute, setBoundaryRoute] = useState<BoundaryRoute | null>(null);
  const [boundaryInputTrouble, setBoundaryInputTrouble] = useState<string | null>(null);
  const [boundarySecureDesktop, setBoundarySecureDesktop] = useState(false);
  const [boundarySound, setBoundarySoundState] = useState<BoundarySound | null>(null);
  // The preference to unmute at once is applied once a window, so a session
  // muted from the toolbar stays muted when its link drops and comes back.
  const soundDefaultApplied = useRef(false);
  /** The computer said which displays it has since this connection began. */
  const displaysHeard = useRef(false);
  const [screens, setScreens] = useState<RemoteScreen[]>([]);
  const [stats, setStats] = useState<SessionStats | null>(null);
  const [certPrompt, setCertPrompt] = useState<CertPromptState | null>(null);
  const [sshHostKeyPrompt, setSshHostKeyPrompt] = useState<SshHostKeyPromptState | null>(null);
  const [credentialRequest, setCredentialRequest] = useState<CredentialRequest | null>(null);
  const [macSession, setMacSession] = useState<MacSessionPrompt | null>(null);
  const [lastCredentialAnswer, setLastCredentialAnswer] = useState<PromptAnswer | null>(null);
  const [remoteClipboard, setRemoteClipboard] = useState<RemoteClipboard | null>(null);
  const [bellTick, setBellTick] = useState(0);
  const [sshAttached, setSshAttached] = useState<{ multiplexer: string | null; resumed: boolean } | null>(
    null,
  );
  const [sshNotice, setSshNotice] = useState<string | null>(null);
  const [connectNonce, setConnectNonce] = useState(0);

  const bridgeRef = useRef(bridge);
  bridgeRef.current = bridge;
  /**
   * Read rather than depended on: the pane's size changes with every divider
   * drag, and the connect effect must not re-run (which is to say, reconnect)
   * because a neighbour got wider. Only the value at connect time matters.
   */
  const availableRef = useRef(available);
  availableRef.current = available;
  const sessionIdRef = useRef<string>(params.sessionId ?? "");
  /**
   * The saved host to connect as, read when a connect starts rather than
   * being a reason to start one. A session saved as a host while it is
   * connected gains a profile id; the live connection carries on as it is,
   * and the next connect (a reconnect) uses the host's settings and stored
   * password. Before this a new id tore the connection down and dialled again.
   */
  const profileIdRef = useRef(params.profileId);
  profileIdRef.current = params.profileId;
  const inputWarned = useRef(false);
  /** Set by `retryConnect({ reprompt: true })`; consumed by the next connect. */
  const repromptRef = useRef(false);
  /** Set by `acceptSshHostKey`; consumed (and cleared) by the next connect. */
  const acceptSshHostKeyRef = useRef<string | null>(null);
  /** Browser dev only: the synthetic handshake waiting for an answer. */
  const mockAuthRef = useRef<MockAuth | null>(null);

  // ---------------------------------------------------------------- connect

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    displaysHeard.current = false;

    if (!inTauri()) {
      // Browser dev: run a small synthetic session so the screen is explorable.
      // `?mockCreds=…` additionally parks it on the auth prompt (see mock.ts).
      // `?mockError=…` (or `?mockErrorText=…` for a message of your own)
      // parks it on a terminal failure instead, so the disconnect copy is
      // reviewable without the server that produces it.
      const mockReason = mockDisconnectReason();
      if (mockReason) {
        setState({ state: "disconnected", reason: mockReason, can_retry: true });
        return;
      }
      const mockCreds = mockCredentialRequest();
      if (mockCreds) {
        return runMockAuth(mockCreds, mockAuthRef, bridgeRef, {
          setState,
          setDesktopName,
          setCredentialRequest,
          setScreens,
        });
      }
      const stop = runMockSession(bridgeRef, setState, setDesktopName, setScreens);
      return stop;
    }

    // Binary channel: framebuffer updates (msg_type 1) AND cursor shapes
    // (msg_type 2). Anything else is ignored for forward compatibility.
    void initTrace();
    // Tell the shell how many frame bytes arrived, so it can stop sending to
    // a window that has stopped taking them (see `forward_events`). Batched,
    // because a call per frame would cost more than the frames.
    let undelivered = 0;
    let deliveryTimer: ReturnType<typeof setTimeout> | null = null;
    const reportDelivered = () => {
      deliveryTimer = null;
      const bytes = undelivered;
      undelivered = 0;
      if (bytes > 0 && sessionIdRef.current) {
        void safeInvoke("frames_delivered", { sessionId: sessionIdRef.current, bytes }, null);
      }
    };
    const channel = new Channel<ArrayBuffer>();
    channel.onmessage = (data: ArrayBuffer) => {
      if (cancelled) return;
      switch (messageType(data)) {
        case MSG_FRAMEBUFFER: {
          undelivered += data.byteLength;
          deliveryTimer ??= setTimeout(reportDelivered, 100);
          traceMark("frame_rx", data.byteLength);
          const msg = parseFrameMessage(data);
          // A parse failure silently discards a WHOLE update: every region it
          // covered stays stale until something else repaints it. If this
          // ever fires, the corruption on screen is explained right here.
          if (!msg) {
            console.warn(`[render] frame message failed to parse (${data.byteLength}B), update dropped`);
            break;
          }
          bridgeRef.current.onFrame(msg);
          break;
        }
        case MSG_CURSOR: {
          const cur = parseCursorMessage(data);
          if (cur) {
            bridgeRef.current.onCursorShape(
              cur.width, cur.height, cur.hotspotX, cur.hotspotY, cur.pixels,
            );
          }
          break;
        }
        case MSG_PTY: {
          const msg = parsePtyMessage(data);
          // Same reasoning as the frame case: a parse failure drops the
          // WHOLE message rather than half-applying it, so the corruption on
          // screen (or the escape sequence never written) is explained here.
          if (!msg) {
            console.warn(`[render] pty message failed to parse (${data.byteLength}B), dropped`);
            break;
          }
          bridgeRef.current.onPty(msg.stream, msg.bytes);
          break;
        }
        default:
          break; // unknown msg_type, ignore
      }
    };

    // `session://event` payloads are FLAT: `{ sessionId, type, ...fields }`.
    const listening = safeListen<SessionOrSshEventPayload>("session://event", (ev) => {
      if (cancelled || !ev || typeof ev !== "object") return;
      if (ev.sessionId && sessionIdRef.current && ev.sessionId !== sessionIdRef.current) return;
      switch (ev.type) {
        case "state-changed": {
          const next = normalizeState(ev.state);
          if (!next) break; // unknown/garbled, never render it
          setState(next);
          // The prompt's own lifetime is the pause it caused: once the
          // handshake moved on (accepted, or given up on) it must not linger.
          if (next.state === "connected" || next.state === "disconnected") {
            setCredentialRequest(null);
            setMacSession(null);
          }
          // A new connection starts with nothing said about input: the
          // computer says again if it still cannot take it.
          if (next.state !== "connected") {
            setBoundaryInputTrouble(null);
            setBoundarySecureDesktop(false);
            setBoundarySoundState(null);
            bridgeRef.current.onBoundaryDisplays?.(0, []);
          }
          break;
        }
        case "desktop-resize":
          bridgeRef.current.onDesktopResize(ev.width, ev.height);
          break;
        case "boundary-control":
          setBoundaryControl(ev.control);
          break;
        case "boundary-clipboard":
          setBoundaryClipboardWrite(ev.write);
          break;
        case "boundary-route":
          setBoundaryRoute({ route: ev.route, addr: typeof ev.addr === "string" ? ev.addr : null });
          break;
        case "boundary-input":
          setBoundaryInputTrouble(typeof ev.trouble === "string" ? ev.trouble : null);
          break;
        case "boundary-desktop":
          setBoundarySecureDesktop(ev.secure === true);
          break;
        case "boundary-sound": {
          const sound = { available: ev.available === true, allowed: ev.allowed === true, on: ev.on === true };
          setBoundarySoundState(sound);
          if (sound.available && sound.allowed && !sound.on && !soundDefaultApplied.current) {
            soundDefaultApplied.current = true;
            if (readBoolPref(PREF_BOUNDARY_SOUND, false)) {
              void safeInvoke("boundary_sound", { sessionId: sid(), on: true }, null);
            }
          }
          break;
        }
        case "boundary-displays":
          displaysHeard.current = true;
          bridgeRef.current.onBoundaryDisplays?.(ev.shown, readDisplays(ev.displays));
          break;
        case "desktop-name":
          // A Boundary computer has no desktop name of its own: the driver
          // reports the generic "Boundary support". A saved host's tab keeps
          // the name the person gave it instead.
          {
            const next = tabNameFor(params.protocol, profileIdRef.current, params.address, ev.name);
            if (next !== null) setDesktopName(next);
          }
          break;
        case "screen-layout":
          setScreens(Array.isArray(ev.screens) ? ev.screens : []);
          break;
        case "cursor-position":
          bridgeRef.current.onCursorPosition(ev.x, ev.y);
          break;
        case "clipboard-text":
          setRemoteClipboard((prev) => nextRemoteClipboard(prev, ev.text));
          break;
        case "clipboard-notify":
          // Formats only, no data. The session already answers a text notify
          // with a request, so the text follows as its own `clipboard-text`.
          break;
        case "bell":
          setBellTick((n) => n + 1);
          break;
        case "ssh-attached":
          setSshAttached({ multiplexer: ev.multiplexer, resumed: ev.resumed });
          break;
        case "ssh-notice":
          setSshNotice(ev.message);
          break;
        case "certificate-prompt":
          setCertPrompt({
            fingerprint: ev.fingerprint,
            subject: ev.subject,
            isChange: ev.isChange,
            scheme: ev.scheme,
            // An older shell sends no field at all; treat that as no digests.
            certificate: ev.certificate ?? null,
            previous: ev.previous ?? null,
          });
          break;
        case "credentials-required":
          // The session is PAUSED mid-handshake until we answer. A retry
          // (attempt > 1) replaces the request in place so the dialog can
          // show the rejection reason without flickering.
          setCredentialRequest(ev.request);
          break;
        case "mac-session-choice":
          setMacSession({
            phase: "choose",
            consoleUser: typeof ev.consoleUser === "string" ? ev.consoleUser : "",
            canShare: ev.canShare !== false,
            canSeparate: ev.canSeparate !== false,
          });
          break;
        case "mac-session-waiting":
          setMacSession({
            phase: "waiting",
            consoleUser: typeof ev.consoleUser === "string" ? ev.consoleUser : "",
          });
          break;
        case "mac-session-granted":
          setMacSession(null);
          break;
        case "stats":
          setStats(ev.stats);
          break;
        case "error": {
          setCredentialRequest(null);
          const message = typeof ev.message === "string" && ev.message ? ev.message : "The connection failed.";
          // `Error` is emitted immediately BEFORE the terminal `state-changed`
          // that carries the real `can_retry` (see session/reconnect.rs). Only
          // fill in a state we do not have yet, forcing `can_retry: true` here
          // and letting the next event overwrite it made the flag flap.
          setState((prev) =>
            prev.state === "disconnected"
              ? { ...prev, reason: message }
              : { state: "disconnected", reason: message, can_retry: true },
          );
          break;
        }
        case "ended":
          setCredentialRequest(null);
          setCertPrompt(null);
          // The session task is fully gone; no reconnect is in flight.
          setState((prev) =>
            prev.state === "disconnected"
              ? prev
              : { state: "disconnected", reason: "The connection ended.", can_retry: true },
          );
          break;
        default:
          break;
      }
    });

    // The listener MUST be registered before the session starts.
    //
    // `listen()` round-trips to Rust to register, so firing `connect_session`
    // without awaiting it races the handshake: Tauri events are not buffered,
    // so anything emitted before registration completes is silently dropped.
    // The handshake reaches `credentials-required` within milliseconds on a
    // LAN host, so the auth prompt was exactly the event that got lost, the
    // dialog never appeared, the core sat waiting for an answer, and the
    // session only ended once something else disconnected it ("authentication
    // was cancelled").
    void (async () => {
      try {
        const fn = await listening;
        if (cancelled) {
          fn();
          return;
        }
        unlisten = fn;
      } catch {
        // safeListen already degrades; connecting without events is useless,
        // so surface it rather than hanging on a silent connect.
        if (!cancelled) {
          setState({
            state: "disconnected",
            reason: "Could not subscribe to session events.",
            can_retry: true,
          });
        }
        return;
      }

      if (cancelled) return;
      setState({ state: "connecting" });
      try {
        const acceptSshHostKey = acceptSshHostKeyRef.current;
        acceptSshHostKeyRef.current = null;
        const outcome = await invoke<SessionConnectOutcome>("connect_session", {
          sessionId: params.sessionId,
          profileId: profileIdRef.current,
          address: params.address,
          port: params.port,
          protocol: params.protocol,
          // Retrying after a rejected password must not replay it, ask.
          ignoreStoredCredentials: repromptRef.current,
          // Answers a previous ssh-host-key-prompt outcome, once.
          acceptSshHostKey,
          // The viewport in physical pixels, so an RDP session can ask for a
          // desktop that fits rather than the specification's 1024 by 768.
          // The canvas is not mounted yet at this point, so the measurement
          // has to come from outside it: the pane's own box when there is one,
          // and otherwise the window, which is what a full bleed session view
          // is about to fill anyway.
          // A pane that has not been measured yet reports zero, and asking for
          // a zero by zero desktop is worse than asking for a slightly wrong
          // one, so anything falsy falls back to the window.
          viewportWidth: Math.round(
            (availableRef.current?.width || window.innerWidth) * window.devicePixelRatio,
          ),
          viewportHeight: Math.round(
            (availableRef.current?.height || window.innerHeight) * window.devicePixelRatio,
          ),
          // The viewport above is in physical pixels; this says how many of
          // them make a point, so an RDP desktop of that size is asked for
          // at the screen's own scale and not at half size (issue #60).
          devicePixelRatio: window.devicePixelRatio,
          onEvent: channel,
        });
        repromptRef.current = false;

        // An SSH host key needs a trust decision before anything connects,
        // whether it belongs to a tunnel gateway or to the machine itself.
        // No session was spawned; the dialog re-runs the connect on accept.
        // State stays "connecting": the attempt is pending on the answer.
        if (outcome.status === "ssh-host-key-prompt") {
          if (!cancelled) {
            setSshHostKeyPrompt({
              host: outcome.host,
              port: outcome.port,
              keyType: outcome.keyType,
              fingerprint: outcome.fingerprint,
              changed: false,
              gateway: outcome.gateway,
            });
          }
          return;
        }
        // A pinned key CHANGED: hard stop, mirror of the sidecar rule.
        if (outcome.status === "ssh-host-key-changed") {
          if (!cancelled) {
            setSshHostKeyPrompt({
              host: outcome.host,
              port: outcome.port,
              fingerprint: outcome.actual,
              expected: outcome.expected,
              changed: true,
              gateway: outcome.gateway,
            });
            setState({
              state: "disconnected",
              reason: outcome.gateway
                ? "The SSH gateway's host key has changed."
                : "This machine's SSH host key has changed.",
              can_retry: false,
            });
          }
          return;
        }

        if (outcome.sessionId) sessionIdRef.current = outcome.sessionId;

        // The same safety net for Boundary's permission: it is announced once,
        // and a window that missed it would stay view only for good.
        if (params.protocol === "boundary") {
          const permission = await safeInvoke<{
            control: boolean;
            clipboard?: { write: boolean; read: boolean } | null;
            displays?: { shown: number; displays: unknown } | null;
          } | null>(
            "boundary_permission",
            { sessionId: sessionIdRef.current },
            null,
          );
          if (!cancelled && permission) {
            setBoundaryControl(permission.control);
            setBoundaryClipboardWrite(permission.clipboard?.write ?? false);
            // Its displays too. An event heard meanwhile is newer.
            if (permission.displays && !displaysHeard.current) {
              bridgeRef.current.onBoundaryDisplays?.(permission.displays.shown, readDisplays(permission.displays.displays));
            }
          }
        }

        // Safety net for a prompt raised between the session starting and this
        // window being ready to hear about it. Events are fire-and-forget, so
        // without this a missed `credentials-required` hangs the connection
        // until something else tears it down.
        const outstanding = await safeInvoke<CredentialRequest | null>(
          "pending_credential_request",
          { sessionId: sessionIdRef.current },
          null,
        );
        if (!cancelled && outstanding) {
          setCredentialRequest((current) => current ?? outstanding);
        }
      } catch (err: unknown) {
        if (!cancelled) {
          setState({
            state: "disconnected",
            reason: err instanceof Error ? err.message : String(err),
            can_retry: true,
          });
        }
      }
    })();

    return () => {
      cancelled = true;
      if (deliveryTimer) clearTimeout(deliveryTimer);
      unlisten?.();
      void safeInvoke("disconnect_session", { sessionId: sessionIdRef.current }, null);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [params.sessionId, params.address, params.port, connectNonce]);

  // ---------------------------------------------------------------- actions

  const sid = (): string => sessionIdRef.current;

  /**
   * Input goes out in ORDER, but not one packet per IPC call.
   *
   * Two `invoke` calls are two independent IPC requests, and reversing a press
   * and its release leaves the remote holding a button the user let go of. So
   * ordering is not negotiable. This used to buy it the expensive way: one
   * `invoke` per packet, each awaited before the next was issued.
   *
   * Measured on a real session, that cost 474 to 846 ms per packet, median
   * 572. Frames cross the same `ipc://` transport on the same main thread, so
   * every input packet pays a contended round trip, and a click is two of them
   * (press and release) with a right click menu waiting on both. That is the
   * "I click and wait a couple of seconds" a person actually feels.
   *
   * The wire format has always allowed several events in one body:
   * `framing::decode_input` walks a body as a sequence, which is how a right
   * click and a wheel notch already pack their press and release together. So
   * everything pending drains into ONE call. Order is preserved by
   * concatenation, and a burst that used to cost N round trips now costs one.
   *
   * A keyed packet (pointer motion, the only kind a newer one makes worthless)
   * REPLACES the pending one and moves to the tail rather than being rewritten
   * in place. Rewriting in place let a motion queued after a press go out
   * ahead of that press, which put the click somewhere the user was not
   * pointing.
   */
  const inputPending = useRef<{ body: Uint8Array; key?: string }[]>([]);
  const inputDraining = useRef(false);
  /** Next `x-input-seq`. Starts at 1 so 0 can never be mistaken for "unset". */
  const inputSeq = useRef(1);
  /** Calls issued and not yet answered; bounded, see `drainInput`. */
  const inputInflight = useRef(new Set<Promise<unknown>>());

  /**
   * Fire each batch WITHOUT waiting for the previous one's answer.
   *
   * Batching removed the one-call-per-packet cost, and the press of a click
   * then reached the socket in about 30 ms. The release still took 570 ms,
   * because the drain loop awaited the first call before it would issue the
   * second, and that first call's answer takes around half a second to come
   * back while the webview is drawing. The socket write itself is prompt: the
   * press proves it. So the wait was for a reply nobody needed.
   *
   * Ordering used to be the reason to wait. Two invokes are two independent
   * IPC requests and the shell may run them in either order, so a press and
   * its release could swap. Now every batch carries `x-input-seq`, and
   * `send_input` in the shell holds a batch until the one before it has been
   * queued, then lets it through. Order is enforced where it is cheap, on the
   * Rust side, and the webview never blocks on an answer again.
   *
   * The in-flight set is capped so a truly stuck shell cannot accumulate an
   * unbounded pile of pending fetches: past the cap the loop waits for ONE
   * answer, which keeps memory bounded without reintroducing a serial wait in
   * the normal case. Motion coalescing on `inputPending` is unchanged.
   */
  const INPUT_MAX_INFLIGHT = 8;
  const drainInput = useCallback(async (): Promise<void> => {
    inputDraining.current = true;
    try {
      while (inputPending.current.length > 0) {
        if (inputInflight.current.size >= INPUT_MAX_INFLIGHT) {
          await Promise.race(inputInflight.current);
          continue;
        }
        const batch = inputPending.current;
        inputPending.current = [];
        let total = 0;
        for (const e of batch) total += e.body.byteLength;
        const body = new Uint8Array(total);
        let at = 0;
        for (const e of batch) {
          body.set(e.body, at);
          at += e.body.byteLength;
        }
        const seq = inputSeq.current++;
        const call: Promise<unknown> = invoke("send_input", body, {
          headers: { "x-session-id": sessionIdRef.current, "x-input-seq": String(seq) },
        }).catch((err: unknown) => {
          // Warn once: a session that has gone away would otherwise print a
          // line per packet for as long as the user keeps moving the mouse.
          if (!inputWarned.current) {
            inputWarned.current = true;
            console.warn("send_input failed:", err);
          }
        });
        inputInflight.current.add(call);
        void call.finally(() => inputInflight.current.delete(call));
      }
    } finally {
      inputDraining.current = false;
    }
  }, []);

  /** Shared by every `send_input` sender below. */
  const enqueueInput = useCallback(
    (body: Uint8Array, coalesceKey?: string): void => {
      if (coalesceKey !== undefined) {
        const stale = inputPending.current.findIndex((e) => e.key === coalesceKey);
        if (stale >= 0) inputPending.current.splice(stale, 1);
      }
      inputPending.current.push({ body, key: coalesceKey });
      if (!inputDraining.current) void drainInput();
    },
    [drainInput],
  );

  const sendInput = useCallback(
    (packet: Uint8Array, coalesceKey?: string): void => {
      if (!inTauri()) return;
      // A COPY: the caller reuses its scratch buffers between events, and this
      // packet may not be handed to `invoke` until a previous one has landed.
      // The copy counts double for a keyed packet, which may sit pending while
      // several more events are produced: sharing the caller's scratch buffer
      // would let it be rewritten underneath before it ever went out.
      enqueueInput(packet.slice(), coalesceKey);
    },
    [enqueueInput],
  );

  const sendTerminalInput = useCallback(
    (bytes: Uint8Array): void => {
      if (!inTauri()) return;
      enqueueInput(encodeTerminalInput(bytes));
    },
    [enqueueInput],
  );

  const sendTerminalResize = useCallback(
    (cols: number, rows: number): void => {
      if (!inTauri()) return;
      enqueueInput(encodeTerminalResize(cols, rows));
    },
    [enqueueInput],
  );

  const disconnect = useCallback((): void => {
    void safeInvoke("disconnect_session", { sessionId: sid() }, null);
    setState({ state: "disconnected", reason: "Disconnected", can_retry: true });
  }, []);

  const reconnectNow = useCallback((): void => {
    void safeInvoke("reconnect_now", { sessionId: sid() }, null);
  }, []);

  const setQuality = useCallback((preset: QualityPreset): void => {
    // `set_quality` takes a vnc_core::QualityPreset, which is kebab-case:
    // BlackAndWhite serializes as "black-and-white", not the "bw" shorthand
    // used for the stored `qualityPref` column.
    void safeInvoke("set_quality", { sessionId: sid(), preset: wireQuality(preset) }, null);
  }, []);

  /**
   * Keep re-fetching the whole screen every second.
   *
   * The manual override for a server whose damage tracking cannot be trusted:
   * nothing infers when the picture is stale, it is simply refetched. Costs
   * bandwidth, hence a switch rather than a default.
   */
  const setAlwaysRefresh = useCallback((enabled: boolean): void => {
    void safeInvoke("set_always_refresh", { sessionId: sid(), enabled }, null);
  }, []);

  const setViewOnly = useCallback((viewOnly: boolean): void => {
    void safeInvoke("set_view_only", { sessionId: sid(), viewOnly }, null);
  }, []);

  const setBoundarySound = useCallback((on: boolean): void => {
    soundDefaultApplied.current = true;
    void safeInvoke("boundary_sound", { sessionId: sid(), on }, null);
  }, []);

  const showBoundaryDisplay = useCallback(
    (display: number): Promise<boolean> =>
      safeInvoke("boundary_show_display", { sessionId: sid(), display }, false),
    [],
  );

  const refreshScreen = useCallback((): void => {
    void safeInvoke("refresh_session", { sessionId: sid() }, null);
  }, []);

  const requestResize = useCallback((width: number, height: number): void => {
    void safeInvoke("request_resize", { sessionId: sid(), width, height }, null);
  }, []);

  // Resolves once the backend has ENQUEUED the ClipboardText command, which
  // is what lets a caller order a following keystroke after it (the
  // paste-chord sync in SessionInput awaits this).
  const sendClipboard = useCallback(
    (text: string): Promise<void> =>
      safeInvoke("send_clipboard", { sessionId: sid(), text }, null).then(() => undefined),
    [],
  );

  const releaseAllKeys = useCallback((): void => {
    void safeInvoke("release_all_keys", { sessionId: sid() }, null);
  }, []);

  /**
   * Raw RGBA body + `x-width`/`x-height` headers; Rust does the downscale and
   * PNG encode. The body length must be exactly width*height*4 or the command
   * rejects it. Rows are top-down, as read back from the frame texture.
   *
   * The shell resolves which host this belongs to from the session id, so an
   * ad-hoc session stores nothing and a compromised webview cannot overwrite
   * another host's tile.
   */
  const captureThumbnail = useCallback(
    async (width: number, height: number, rgba: Uint8Array): Promise<void> => {
      if (width === 0 || height === 0) return;
      if (rgba.byteLength !== width * height * 4) return;
      if (!inTauri()) {
        // Browser dev: same journey, minus the IPC (see mock.ts). Ad-hoc
        // sessions fall back to the endpoint key the shell uses.
        const key = mockThumbnailKey(params.profileId, params.address, params.port);
        if (key) saveMockThumbnail(key, width, height, rgba);
        return;
      }
      try {
        await invoke("capture_thumbnail", rgba, {
          headers: {
            "x-session-id": sessionIdRef.current,
            "x-width": String(width),
            "x-height": String(height),
          },
        });
      } catch (err: unknown) {
        console.warn("capture_thumbnail failed:", err);
      }
    },
    [params.profileId, params.address, params.port],
  );

  const trustCertificate = useCallback(
    (permanent: boolean): void => {
      if (!certPrompt) return;
      void safeInvoke(
        "trust_certificate",
        {
          sessionId: sid(),
          fingerprint: certPrompt.fingerprint,
          permanent,
          // Echoed back exactly as it arrived, the UI does not decide which
          // key it was shown.
          scheme: certPrompt.scheme,
        },
        null,
      );
      setCertPrompt(null);
    },
    [certPrompt],
  );

  const dismissCertPrompt = useCallback((): void => {
    setCertPrompt(null);
    disconnect();
  }, [disconnect]);

  const acceptSshHostKey = useCallback((): void => {
    // A CHANGED key is never acceptable from here, same as the sidecar.
    if (!sshHostKeyPrompt || sshHostKeyPrompt.changed) return;
    acceptSshHostKeyRef.current = sshHostKeyPrompt.fingerprint;
    setSshHostKeyPrompt(null);
    // No session exists yet, so "accept" means "run the connect again", this
    // time carrying the fingerprint the user just verified.
    setState({ state: "connecting" });
    setConnectNonce((n) => n + 1);
  }, [sshHostKeyPrompt]);

  const dismissSshHostKeyPrompt = useCallback((): void => {
    const gateway = sshHostKeyPrompt?.gateway ?? true;
    setSshHostKeyPrompt(null);
    setState({
      state: "disconnected",
      reason: gateway
        ? "The SSH gateway's host key was not accepted."
        : "This machine's SSH host key was not accepted.",
      can_retry: true,
    });
  }, [sshHostKeyPrompt]);

  const submitCredentials = useCallback(
    (username: string | null, domain: string | null, password: string, save: boolean): void => {
      // Optimistically close the dialog: the handshake resumes now, and a
      // rejection comes back as a fresh `credentials-required` with a higher
      // `attempt`, which reopens it with the reason shown.
      // The session state stays whatever the core reported (`authenticating`);
      // it drives the connecting overlay on its own from here.
      setCredentialRequest(null);
      setLastCredentialAnswer({ username, domain, save });
      if (mockAuthRef.current) {
        mockAuthRef.current.submit(username, password);
        return;
      }
      void provideCredentials(sid(), username, domain, password, save).catch((err: unknown) => {
        setState({
          state: "disconnected",
          reason: err instanceof Error ? err.message : String(err),
          can_retry: true,
        });
      });
    },
    [],
  );

  const dismissCredentialPrompt = useCallback((): void => {
    setCredentialRequest(null);
    mockAuthRef.current?.cancel();
    void cancelCredentials(sid());
    setState({
      state: "disconnected",
      reason: "Authentication was cancelled.",
      can_retry: true,
    });
  }, []);

  const chooseMacSession = useCallback((share: boolean): void => {
    // The waiting state, when there is one, comes back from the Mac's side as
    // its own event; until then the overlay shows the connection going on.
    setMacSession(null);
    void safeInvoke("choose_mac_session", { sessionId: sid(), share }, null);
  }, []);

  const cancelMacSession = useCallback((): void => {
    if (macSession?.phase === "waiting") {
      // Closing the connection withdraws the request on the Mac.
      void safeInvoke("disconnect_session", { sessionId: sid() }, null);
      setState({
        state: "disconnected",
        reason: macShareWithdrawn(macSession.consoleUser),
        can_retry: true,
      });
    } else {
      void cancelCredentials(sid());
      setState({ state: "disconnected", reason: "The connection was cancelled.", can_retry: true });
    }
    setMacSession(null);
  }, [macSession]);

  const retryConnect = useCallback((options?: { reprompt?: boolean }): void => {
    repromptRef.current = options?.reprompt === true;
    // Clear anything left over from the attempt that failed, so the fresh
    // connect starts from a clean screen rather than a stale prompt.
    setCertPrompt(null);
    setSshHostKeyPrompt(null);
    setCredentialRequest(null);
    setMacSession(null);
    setStats(null);
    setScreens([]);
    bridgeRef.current.onBoundaryDisplays?.(0, []);
    setSshAttached(null);
    setSshNotice(null);
    setState({ state: "connecting" });
    setConnectNonce((n) => n + 1);
  }, []);

  return {
    state, desktopName, boundaryControl, boundaryClipboardWrite, boundaryRoute, boundaryInputTrouble, boundarySecureDesktop, boundarySound, screens, stats, certPrompt, sshHostKeyPrompt, credentialRequest, macSession, lastCredentialAnswer, remoteClipboard, bellTick,
    sshAttached, sshNotice,
    sendInput, sendTerminalInput, sendTerminalResize, disconnect, reconnectNow, setQuality, setViewOnly, setBoundarySound, showBoundaryDisplay, refreshScreen,
    requestResize, sendClipboard, releaseAllKeys, captureThumbnail, trustCertificate, setAlwaysRefresh,
    dismissCertPrompt, acceptSshHostKey, dismissSshHostKeyPrompt,
    submitCredentials, dismissCredentialPrompt, chooseMacSession, cancelMacSession, retryConnect,
  };
}

// ------------------------------------------------------------------- mock

/** The browser-dev handshake, parked waiting for an answer. */
interface MockAuth {
  submit: (username: string | null, password: string) => void;
  cancel: () => void;
}

/** Same budget the core enforces (`security::MAX_CREDENTIAL_ATTEMPTS`). */
const MOCK_MAX_CREDENTIAL_ATTEMPTS = 3;

/**
 * Browser-dev stand-in for the interactive authentication round trip, so the
 * *failure* half of PRD/10 §3.4, rejection, re-ask, exhaustion, cancellation, * is drivable without a VNC server. The event shapes and the ordering match
 * what `session::reconnect` really emits (`Error` immediately before the
 * terminal `Disconnected`).
 *
 *   `?mockPassword=<pw>`  the password this fake server accepts.
 *                         Omitted: every answer is rejected.
 */
function runMockAuth(
  first: CredentialRequest,
  ref: { current: MockAuth | null },
  bridgeRef: { current: SessionBridge },
  set: {
    setState: (s: SessionState) => void;
    setDesktopName: (n: string) => void;
    setCredentialRequest: (r: CredentialRequest | null) => void;
    setScreens: (s: RemoteScreen[]) => void;
  },
): () => void {
  const expected = new URLSearchParams(window.location.search).get("mockPassword");
  let attempt = first.attempt;
  let stopSession: (() => void) | null = null;

  set.setState({ state: "authenticating", method: first.method });
  set.setCredentialRequest(first);

  ref.current = {
    submit: (_username, password) => {
      if (expected !== null && password === expected) {
        ref.current = null;
        set.setCredentialRequest(null);
        stopSession = runMockSession(bridgeRef, set.setState, set.setDesktopName, set.setScreens);
        return;
      }
      attempt += 1;
      if (attempt > MOCK_MAX_CREDENTIAL_ATTEMPTS) {
        ref.current = null;
        set.setCredentialRequest(null);
        set.setState({
          state: "disconnected",
          reason: "The password was not accepted.",
          can_retry: false,
        });
        return;
      }
      set.setCredentialRequest({
        ...first,
        attempt,
        error: "The server rejected that password.",
      });
    },
    cancel: () => {
      ref.current = null;
    },
  };

  return () => {
    ref.current = null;
    stopSession?.();
  };
}

function runMockSession(
  bridgeRef: { current: SessionBridge },
  setState: (s: SessionState) => void,
  setDesktopName: (n: string) => void,
  setScreens: (s: RemoteScreen[]) => void,
): () => void {
  const W = 1280;
  const H = 800;
  let raf = 0;
  let interval = 0;
  const t0 = window.setTimeout(() => {
    setDesktopName("Demo desktop (no backend)");
    setState({ state: "connected" });
    bridgeRef.current.onDesktopResize(W, H);
    // Two side-by-side "monitors", so the Displays menu is drivable without
    // a multi-head VNC server.
    setScreens([
      { id: 1, x: 0, y: 0, width: W / 2, height: H },
      { id: 2, x: W / 2, y: 0, width: W / 2, height: H },
    ]);
    // full-frame gradient
    const px = new Uint8Array(W * H * 4);
    for (let y = 0; y < H; y++) {
      for (let x = 0; x < W; x++) {
        const i = (y * W + x) * 4;
        px[i] = Math.floor((x / W) * 90) + 30;
        px[i + 1] = Math.floor((y / H) * 70) + 40;
        px[i + 2] = 96;
        px[i + 3] = 255;
      }
    }
    bridgeRef.current.onFrame({
      damageX: 0, damageY: 0, damageW: W, damageH: H,
      rects: [{ x: 0, y: 0, w: W, h: H, format: 0, payload: px, srcX: 0, srcY: 0 }],
    });
    // bouncing dirty rect to exercise the texSubImage2D path
    const box = new Uint8Array(64 * 64 * 4);
    let bx = 100, by = 100, vx = 7, vy = 5;
    interval = window.setInterval(() => {
      bx += vx; by += vy;
      if (bx < 0 || bx > W - 64) {
        vx = -vx;
        bx = Math.max(0, Math.min(W - 64, bx));
      }
      if (by < 0 || by > H - 64) {
        vy = -vy;
        by = Math.max(0, Math.min(H - 64, by));
      }
      const hue = (Date.now() / 20) % 255;
      for (let i = 0; i < box.length; i += 4) {
        box[i] = hue; box[i + 1] = 255 - hue; box[i + 2] = 200; box[i + 3] = 255;
      }
      bridgeRef.current.onFrame({
        damageX: bx, damageY: by, damageW: 64, damageH: 64,
        rects: [{ x: Math.max(0, bx), y: Math.max(0, by), w: 64, h: 64, format: 0, payload: box, srcX: 0, srcY: 0 }],
      });
    }, 33);
  }, 700);
  return () => {
    window.clearTimeout(t0);
    window.clearInterval(interval);
    cancelAnimationFrame(raf);
  };
}
