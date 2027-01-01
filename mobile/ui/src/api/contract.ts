// The shape of every call between the phone UI and the Rust side.
// See mobile/CONTRACT.md. Both `tauri.ts` and `mock.ts` implement `Api`.

export type Protocol = "vnc" | "rdp" | "boundary";
export type HostOs = "windows" | "mac" | "linux" | "raspberry" | "unknown";

export interface Host {
  id: string;
  name: string;
  protocol: Protocol;
  /** Empty for a Boundary host, which is reached by code. */
  address: string;
  port: number;
  username: string | null;
  hasPassword: boolean;
  os: HostOs;
  /** One of the palette keys in ui/src/theme, picked by the user. */
  color: string;
  favorite: boolean;
  lastConnectedAt: number | null; // unix ms
  hasThumbnail: boolean;
  /** RDP only. */
  domain?: string | null;
  /** Boundary only: the saved invitation for a computer that allows reconnects. */
  boundaryInvitation?: string | null;
  /** VNC and RDP: reach the computer through an SSH tunnel. */
  sshTunnel?: SshTunnel | null;
  /** The tunnel's password or private key is in the phone's vault. Set by Rust. */
  hasSshSecret?: boolean;
}

/**
 * An SSH tunnel, as the desktop has per host. The phone dials the SSH
 * computer and the SSH computer opens the VNC or RDP connection from its
 * side, so the computer's address is read there: `localhost` means the SSH
 * computer itself. The password or key never travels in this object; it goes
 * to the vault with `hostsSetSshSecret`.
 */
export interface SshTunnel {
  enabled: boolean;
  /** The SSH computer. Empty means the computer's own address. */
  host: string;
  port: number;
  user: string;
  auth: "password" | "key";
}

export type HostDraft = Omit<Host, "id" | "hasPassword" | "lastConnectedAt" | "hasThumbnail" | "hasSshSecret"> & {
  id?: string;
};

export interface FoundComputer {
  address: string;
  port: number;
  protocol: Protocol;
  name: string | null;
  os: HostOs;
}

export type ScanEvent =
  | { type: "found"; item: FoundComputer }
  | { type: "progress"; done: number; total: number }
  | { type: "complete" };

export type ConnectTarget =
  | { kind: "saved"; hostId: string }
  | { kind: "adhoc"; protocol: Protocol; address: string; port: number; username?: string; password?: string }
  | { kind: "boundary"; invitation: string; helperName: string }
  /** The built in demo computer. Handled entirely in the UI (src/api/index.ts
   *  routes it to the in browser mock session), never sent to Rust. */
  | { kind: "demo" };

export type SessionState =
  | { state: "idle" | "resolving" | "connecting" | "negotiating" | "connected" }
  | { state: "authenticating"; method: string }
  | { state: "reconnecting"; attempt: number; next_retry_ms: number; reason: string }
  | { state: "disconnected"; reason: string; can_retry: boolean };

export interface CredentialRequest {
  method: string;
  kind: "password-only" | "username-and-password";
  attempt: number;
  error: string | null;
  truncatesPassword: boolean;
  usernameHint: string | null;
}

export interface SessionStats {
  rtt_ms: number;
  throughput_bps: number;
  fps: number;
}

export type SessionEvent =
  | { sessionId: string; type: "state-changed"; state: SessionState }
  | { sessionId: string; type: "desktop-resize"; width: number; height: number }
  | { sessionId: string; type: "desktop-name"; name: string }
  | { sessionId: string; type: "cursor-position"; x: number; y: number }
  | { sessionId: string; type: "clipboard-text"; text: string }
  | {
      sessionId: string;
      type: "certificate-prompt";
      fingerprint: string;
      subject: string;
      isChange: boolean;
      scheme: string;
    }
  | { sessionId: string; type: "credentials-required"; request: CredentialRequest }
  | { sessionId: string; type: "stats"; stats: SessionStats }
  /** Boundary only: whether the session goes straight to the computer or through a relay. */
  | { sessionId: string; type: "boundary-route"; route: BoundaryRoute }
  /** Why the computer is not taking taps and keys, or null once it does again. */
  | { sessionId: string; type: "boundary-input"; trouble: string | null }
  /**
   * Boundary only, from a computer with displays to offer: what it has, main
   * one first, and the id of the one it shows. Sent when first known, on
   * every change, and as the answer to every `sessionShowDisplay`, where an
   * unchanged `shown` means it could not. An empty list takes it back.
   */
  | { sessionId: string; type: "boundary-displays"; shown: number; displays: HostDisplay[] }
  /**
   * A Mac with someone at its screen offers a choice: ask them to share it,
   * or a separate session of one's own. Answer with `sessionChooseMacSession`.
   */
  | { sessionId: string; type: "mac-session-choice"; consoleUser: string; canShare: boolean; canSeparate: boolean }
  /** The Mac is waiting for its user to accept sharing their screen. */
  | { sessionId: string; type: "mac-session-waiting"; consoleUser: string }
  | { sessionId: string; type: "mac-session-granted" }
  | { sessionId: string; type: "error"; message: string }
  | { sessionId: string; type: "ended"; durationS: number };

export type BoundaryRoute = "direct" | "relay";

/** One display of a Boundary computer. `id` holds for one connection only. */
export interface HostDisplay {
  id: number;
  name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  primary: boolean;
}

export type KeyCombo = "ctrl-alt-del" | "win" | "alt-tab" | "cmd-tab" | "ctrl-c" | "ctrl-v" | "esc";

export type Quality = "auto" | "speed" | "balanced" | "quality";

/**
 * Android 17's local network permission (Nearby devices in Settings).
 * Anywhere else, and before Android 17, it is always "granted".
 */
export type LocalNetwork = "granted" | "denied";

/**
 * The error `session_connect` gives at once, without dialing, when Android
 * would drop the connection for want of that permission. The same sentence
 * as `REFUSED` in `src-tauri/src/localnet.rs`.
 */
/**
 * The first words of the error `session_connect` gives when a tunnel's SSH
 * computer has a key this phone has not trusted yet. The rest is JSON. Same
 * text as `HOST_KEY_PROMPT` in `src-tauri/src/tunnel.rs`.
 */
export const SSH_HOST_KEY_PROMPT = "ssh-host-key-prompt:";

export interface SshHostKeyPrompt {
  host: string;
  port: number;
  keyType: string;
  fingerprint: string;
}

/** The prompt inside a `session_connect` error, or null for any other error. */
export function parseSshHostKeyPrompt(message: string): SshHostKeyPrompt | null {
  if (!message.startsWith(SSH_HOST_KEY_PROMPT)) return null;
  try {
    const p = JSON.parse(message.slice(SSH_HOST_KEY_PROMPT.length)) as Partial<SshHostKeyPrompt>;
    if (typeof p.fingerprint !== "string" || typeof p.host !== "string" || typeof p.port !== "number") return null;
    return { host: p.host, port: p.port, keyType: typeof p.keyType === "string" ? p.keyType : "", fingerprint: p.fingerprint };
  } catch {
    return null;
  }
}

export const LOCAL_NETWORK_REFUSED =
  "Android is not letting DeskVNC reach the local network, so it cannot get to this computer. Allow Nearby devices for DeskVNC.";

/** What `ssh_key_check` makes of a private key. */
export type KeyCheck =
  | { status: "ok"; algorithm: string; encrypted: boolean }
  | { status: "needs-passphrase" | "wrong-passphrase" | "public-key" | "too-large" | "not-a-key" };

export interface Api {
  hostsList(): Promise<Host[]>;
  hostsSave(host: HostDraft): Promise<Host>;
  hostsDelete(id: string): Promise<void>;
  hostsSetSecret(id: string, username: string | null, password: string | null): Promise<void>;
  /** The tunnel's secret: a string sets it, null keeps it, "" forgets it.
   *  A new password and a new key replace each other. */
  hostsSetSshSecret(id: string, password: string | null, key: string | null, passphrase: string | null): Promise<void>;
  /** A look at a private key before it is saved. Nothing is stored. */
  sshKeyCheck(key: string, passphrase: string | null): Promise<KeyCheck>;
  hostsThumbnail(id: string): Promise<string | null>;

  scanStart(onEvent: (e: ScanEvent) => void): Promise<void>;
  scanStop(): Promise<void>;
  /** What answers at a typed name or address, best first. Empty when nothing
   *  does. `port` limits it to that one port. */
  identify(address: string, port: number | null): Promise<FoundComputer[]>;

  boundaryResolve(code: string): Promise<{ invitation: string }>;
  /** `acceptSshHostKey`: the fingerprint the person said yes to after this
   *  call failed with an SSH host key prompt (see `parseSshHostKeyPrompt`). */
  sessionConnect(
    target: ConnectTarget,
    onFrame: (msg: ArrayBuffer) => void,
    onEvent: (e: SessionEvent) => void,
    acceptSshHostKey?: string,
  ): Promise<{ sessionId: string }>;
  /** Body in the desktop send_input layout. seq starts at 1 per session. */
  sessionInput(sessionId: string, seq: number, body: Uint8Array): Promise<void>;
  sessionText(sessionId: string, text: string): Promise<void>;
  sessionKeyCombo(sessionId: string, combo: KeyCombo): Promise<void>;
  /** The screen took `count` frame messages, so Rust may send the next. */
  sessionFramesTaken(sessionId: string, count: number): Promise<void>;
  sessionCredentials(sessionId: string, username: string | null, password: string | null, save: boolean): Promise<void>;
  sessionTrust(sessionId: string, fingerprint: string, scheme: string, accept: boolean): Promise<void>;
  /** Answer `mac-session-choice`: true shares the screen of the person at the Mac. */
  sessionChooseMacSession(sessionId: string, share: boolean): Promise<void>;
  /** Show another display of a Boundary computer. The next `boundary-displays` says what came of it. */
  sessionShowDisplay(sessionId: string, display: number): Promise<void>;
  sessionQuality(sessionId: string, quality: Quality): Promise<void>;
  sessionClipboard(sessionId: string, text: string): Promise<void>;
  sessionSnapshot(sessionId: string, rgba: Uint8Array, width: number, height: number): Promise<void>;
  sessionDisconnect(sessionId: string): Promise<void>;
  /** Save the computer an adhoc session reached, once it is connected, and
   *  make the session that host's. */
  sessionSaveHost(sessionId: string, host: HostDraft): Promise<Host>;

  /** Whether DeskVNC may use the local network now. */
  localNetworkState(): Promise<LocalNetwork>;
  /** Ask with Android's own prompt, where it still shows one, and say what
   *  the person chose. Answers at once when it is already granted. */
  localNetworkAsk(): Promise<LocalNetwork>;
  /** Open DeskVNC's page in Android settings. */
  openAppSettings(): Promise<void>;
}
