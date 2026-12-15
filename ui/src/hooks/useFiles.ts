/**
 * File-transfer state for one session (PRD/08).
 *
 * Owns the SFTP sidecar connection, both panes' listings, and the transfer
 * queue. Progress arrives on `files://event` at ~10 Hz per transfer (Rust
 * throttles it), so keeping it in React state is cheap, unlike framebuffer
 * data, which never touches React at all.
 *
 * SECURITY: `path` and `name` on a `RemoteEntry` are server-supplied. This
 * hook only ever passes them straight back to Rust, which normalises and
 * rejects traversal; it never builds a local path from them.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  filesCancel,
  filesConnect,
  filesDisconnect,
  filesDownload,
  filesList,
  filesLocalHome,
  filesLocalList,
  filesLocalMkdir,
  filesLocalRemove,
  filesLocalRename,
  filesMkdir,
  filesRemove,
  filesRename,
  filesUpload,
  listenFiles,
  type FilesConnectConfig,
  type FilesConnectOutcome,
  type FilesEventPayload,
  type LocalEntry,
  type RemoteEntry,
} from "../lib/tauri";

export type SortKey = "name" | "size" | "date";
export type Pane = "local" | "remote";

/** A row in either pane, normalised so one renderer handles both. */
export interface PaneEntry {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  modified: number | null;
  isSymlink: boolean;
}

export interface PaneState {
  path: string;
  entries: PaneEntry[];
  loading: boolean;
  error: string | null;
  selected: string[];
  sort: SortKey;
  sortAsc: boolean;
  showHidden: boolean;
}

/** One row of the transfer queue / completed log. */
export interface Transfer {
  id: string;
  name: string;
  direction: "upload" | "download";
  total: number;
  transferred: number;
  bytesPerSec: number;
  state: "running" | "completed" | "failed" | "cancelled";
  error: string | null;
  startedAt: number;
  endedAt: number | null;
}

export type FilesConnState =
  | { state: "idle" }
  | { state: "connecting" }
  | { state: "connected"; host: string; username: string; home: string }
  | { state: "host-key-prompt"; host: string; port: number; keyType: string; fingerprint: string }
  | { state: "host-key-changed"; host: string; port: number; expected: string; actual: string }
  | {
      state: "login-needed";
      host: string;
      port: number;
      username: string;
      reason: "none-saved" | "refused";
      detail: string;
      canRemember: boolean;
    }
  | { state: "error"; message: string };

export interface FilesApi {
  conn: FilesConnState;
  local: PaneState;
  /**
   * The local home folder, for `~` in the path bar and to tell a Windows
   * machine (a `C:\` home) from the others. Empty until it is known.
   */
  localHome: string;
  remote: PaneState;
  transfers: Transfer[];
  /** Transfers that are still moving bytes. */
  active: Transfer[];
  connect: (config: FilesConnectConfig, acceptHostKey?: string) => Promise<void>;
  /** Re-run the last connect, pinning the fingerprint the user just accepted. */
  acceptHostKey: (fingerprint: string) => void;
  /**
   * Answer a `login-needed` state with a typed login (issue #135). `saveAs`
   * is the name of the saved credential to keep it as, or null to keep
   * nothing.
   */
  signIn: (username: string, password: string, saveAs: string | null) => void;
  disconnect: () => void;
  navigate: (pane: Pane, path: string) => void;
  goUp: (pane: Pane) => void;
  refresh: (pane: Pane) => void;
  setSelection: (pane: Pane, paths: string[]) => void;
  setSort: (pane: Pane, key: SortKey) => void;
  setShowHidden: (pane: Pane, show: boolean) => void;
  upload: (localPaths: string[], remoteDir?: string) => Promise<void>;
  download: (remotePaths: string[], localDir?: string) => Promise<void>;
  mkdir: (pane: Pane, name: string) => Promise<void>;
  rename: (pane: Pane, from: string, newName: string) => Promise<void>;
  remove: (pane: Pane, paths: string[]) => Promise<void>;
  cancel: (transferId: string) => void;
  clearFinished: () => void;
}

const emptyPane = (sort: SortKey = "name"): PaneState => ({
  path: "",
  entries: [],
  loading: false,
  error: null,
  selected: [],
  sort,
  sortAsc: true,
  showHidden: false,
});

/** POSIX-ish parent of a path, for the ".." / Backspace action. */
export function parentDir(path: string): string {
  if (!path) return path;
  // A local Windows drive's root goes up to the list of drives (issue #153),
  // and a folder on it to the drive's root, never to the drive relative `C:`.
  if (/^[A-Za-z]:[\\/]?$/.test(path)) return "/";
  const onDrive = /^([A-Za-z]:)[\\/][^\\/]+[\\/]?$/.exec(path);
  if (onDrive) return `${onDrive[1]}\\`;
  // A network share's root is as far up as a UNC path goes.
  if (/^\\\\[^\\]+\\[^\\]+\\?$/.test(path)) return path.replace(/\\$/, "");
  const sep = path.includes("\\") && !path.startsWith("/") ? "\\" : "/";
  const trimmed = path.length > 1 ? path.replace(/[/\\]+$/, "") : path;
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  if (cut < 0) return trimmed;
  if (cut === 0) return sep === "/" ? "/" : trimmed;
  return trimmed.slice(0, cut);
}

/** Join a directory with a child name using the directory's own separator. */
export function joinPath(dir: string, name: string): string {
  if (!dir) return name;
  const sep = dir.includes("\\") && !dir.startsWith("/") ? "\\" : "/";
  return dir.endsWith(sep) ? `${dir}${name}` : `${dir}${sep}${name}`;
}

/** Breadcrumb segments: [label, path] pairs, root first. */
export function breadcrumbs(
  path: string,
  rootLabel = "/",
): Array<{ label: string; path: string }> {
  if (!path) return [];
  // A network share: `\\server\share` is the first crumb.
  const unc = /^\\\\[^\\]+\\[^\\]+/.exec(path);
  if (unc) {
    const crumbs = [{ label: unc[0], path: unc[0] }];
    let acc = unc[0];
    for (const part of path.slice(unc[0].length).split("\\").filter((p) => p.length > 0)) {
      acc = `${acc}\\${part}`;
      crumbs.push({ label: part, path: acc });
    }
    return crumbs;
  }
  // A local Windows drive (issue #153): the list of drives, then the drive's
  // root `C:\`, then its folders.
  const drive = /^([A-Za-z]):/.exec(path);
  if (drive) {
    const letter = drive[1].toUpperCase();
    const crumbs = [
      { label: "Drives", path: "/" },
      { label: `${letter}:`, path: `${letter}:\\` },
    ];
    let acc = `${letter}:`;
    for (const part of path.slice(2).split(/[/\\]+/).filter((p) => p.length > 0)) {
      acc = `${acc}\\${part}`;
      crumbs.push({ label: part, path: acc });
    }
    return crumbs;
  }
  const out = [{ label: rootLabel, path: "/" }];
  let acc = "";
  for (const part of path.split(/[/\\]+/).filter((p) => p.length > 0)) {
    acc = `${acc}/${part}`;
    out.push({ label: part, path: acc });
  }
  return out;
}

export function sortEntries(entries: PaneEntry[], key: SortKey, asc: boolean): PaneEntry[] {
  const dir = asc ? 1 : -1;
  return [...entries].sort((a, b) => {
    // Directories always lead, whatever the sort, the universal file-manager
    // convention; sorting them among files makes navigation miserable.
    if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
    switch (key) {
      case "size":
        return (a.size - b.size) * dir;
      case "date":
        return ((a.modified ?? 0) - (b.modified ?? 0)) * dir;
      default:
        return a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }) * dir;
    }
  });
}

export function isHidden(name: string): boolean {
  return name.startsWith(".");
}

const toPaneEntry = (e: RemoteEntry | LocalEntry): PaneEntry => ({
  name: e.name,
  path: e.path,
  isDir: e.isDir,
  size: e.size,
  modified: e.modified,
  isSymlink: e.isSymlink,
});

/**
 * The panel state for a `files_connect` outcome other than "connected",
 * which also loads the remote listing. Exported for tests.
 */
export function connStateFor(
  outcome: Exclude<FilesConnectOutcome, { status: "connected" }>,
): FilesConnState {
  switch (outcome.status) {
    case "host-key-prompt":
      return {
        state: "host-key-prompt",
        host: outcome.host,
        port: outcome.port,
        keyType: outcome.keyType,
        fingerprint: outcome.fingerprint,
      };
    case "host-key-changed":
      return {
        state: "host-key-changed",
        host: outcome.host,
        port: outcome.port,
        expected: outcome.expected,
        actual: outcome.actual,
      };
    case "login-needed":
      return {
        state: "login-needed",
        host: outcome.host,
        port: outcome.port,
        username: outcome.username,
        reason: outcome.reason,
        detail: outcome.detail,
        canRemember: outcome.canRemember,
      };
  }
}

/**
 * The connect to send for a typed login: the last one, with the user name
 * and password from the form, and the name to save it under as a saved
 * credential when one is given. Exported for tests.
 */
export function withTypedLogin(
  config: FilesConnectConfig,
  username: string,
  password: string,
  saveAs: string | null,
): FilesConnectConfig {
  const name = saveAs?.trim() ?? "";
  const next: FilesConnectConfig = { ...config, username: username.trim(), password, remember: Boolean(name) };
  if (name) next.rememberName = name;
  else delete next.rememberName;
  return next;
}

export function useFiles(sessionId: string, enabled: boolean): FilesApi {
  const [conn, setConn] = useState<FilesConnState>({ state: "idle" });
  const [local, setLocal] = useState<PaneState>(emptyPane());
  const [localHome, setLocalHome] = useState("");
  const [remote, setRemote] = useState<PaneState>(emptyPane());
  const [transfers, setTransfers] = useState<Transfer[]>([]);
  const connected = conn.state === "connected";
  const connectedRef = useRef(false);
  /** Last config passed to `connect`, so a TOFU accept can retry it verbatim. */
  const lastConfig = useRef<FilesConnectConfig | null>(null);
  connectedRef.current = connected;

  // --------------------------------------------------------------- events

  useEffect(() => {
    if (!enabled) return;
    let unlisten: (() => void) | undefined;
    let cancelled = false;
    void listenFiles((ev: FilesEventPayload) => {
      if (cancelled) return;
      if (ev.sessionId && ev.sessionId !== sessionId) return;
      setTransfers((prev) => applyEvent(prev, ev));
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [enabled, sessionId]);

  // A finished transfer changes the remote (or local) directory: refresh the
  // affected pane once things go quiet rather than on every event.
  const settledCount = transfers.filter((t) => t.state !== "running").length;
  const runningCount = transfers.length - settledCount;

  // ------------------------------------------------------------- listings

  const loadLocal = useCallback(async (path: string): Promise<void> => {
    setLocal((p) => ({ ...p, loading: true, error: null }));
    try {
      const entries = await filesLocalList(path || null);
      setLocal((p) => ({
        ...p,
        path: path || p.path,
        entries: entries.map(toPaneEntry),
        loading: false,
        error: null,
        selected: [],
      }));
    } catch (err) {
      setLocal((p) => ({ ...p, loading: false, error: describe(err) }));
    }
  }, []);

  const loadRemote = useCallback(
    async (path: string): Promise<void> => {
      if (!connectedRef.current) return;
      setRemote((p) => ({ ...p, loading: true, error: null }));
      try {
        const entries = await filesList(sessionId, path);
        setRemote((p) => ({
          ...p,
          path,
          entries: entries.map(toPaneEntry),
          loading: false,
          error: null,
          selected: [],
        }));
      } catch (err) {
        setRemote((p) => ({ ...p, loading: false, error: describe(err) }));
      }
    },
    [sessionId],
  );

  // Open the local pane at $HOME as soon as the panel is used.
  useEffect(() => {
    if (!enabled || local.path) return;
    void (async () => {
      const home = await filesLocalHome();
      setLocalHome(home);
      await loadLocal(home);
    })();
  }, [enabled, local.path, loadLocal]);

  // ------------------------------------------------------------- connect

  const connect = useCallback(
    async (config: FilesConnectConfig, acceptHostKey?: string): Promise<void> => {
      lastConfig.current = config;
      setConn({ state: "connecting" });
      try {
        const outcome: FilesConnectOutcome = await filesConnect(sessionId, config, acceptHostKey);
        switch (outcome.status) {
          case "connected":
            connectedRef.current = true;
            setConn({
              state: "connected",
              host: outcome.host,
              username: outcome.username,
              home: outcome.home,
            });
            // A typed password is only needed to finish this connect (a host
            // key prompt retries it verbatim); it does not linger here.
            if (lastConfig.current?.password) {
              lastConfig.current = {
                ...lastConfig.current,
                password: undefined,
                remember: false,
                rememberName: undefined,
              };
            }
            await loadRemote(config.defaultRemoteDir || outcome.home);
            break;
          default:
            setConn(connStateFor(outcome));
            break;
        }
      } catch (err) {
        setConn({ state: "error", message: describe(err) });
      }
    },
    [sessionId, loadRemote],
  );

  const acceptHostKey = useCallback(
    (fingerprint: string): void => {
      const config = lastConfig.current;
      if (config) void connect(config, fingerprint);
    },
    [connect],
  );

  const signIn = useCallback(
    (username: string, password: string, saveAs: string | null): void => {
      const config = lastConfig.current;
      if (config) void connect(withTypedLogin(config, username, password, saveAs));
    },
    [connect],
  );

  const disconnect = useCallback((): void => {
    connectedRef.current = false;
    void filesDisconnect(sessionId);
    setConn({ state: "idle" });
    setRemote(emptyPane());
  }, [sessionId]);

  // ------------------------------------------------------------- actions

  const refresh = useCallback(
    (pane: Pane): void => {
      if (pane === "local") void loadLocal(local.path);
      else void loadRemote(remote.path);
    },
    [loadLocal, loadRemote, local.path, remote.path],
  );

  // Refresh once every transfer has settled, so the destination pane shows
  // what actually landed.
  const prevRunning = useRef(0);
  useEffect(() => {
    if (prevRunning.current > 0 && runningCount === 0) {
      if (local.path) void loadLocal(local.path);
      if (remote.path) void loadRemote(remote.path);
    }
    prevRunning.current = runningCount;
  }, [runningCount, local.path, remote.path, loadLocal, loadRemote]);

  const navigate = useCallback(
    (pane: Pane, path: string): void => {
      if (pane === "local") void loadLocal(path);
      else void loadRemote(path);
    },
    [loadLocal, loadRemote],
  );

  const goUp = useCallback(
    (pane: Pane): void => {
      const current = pane === "local" ? local.path : remote.path;
      const up = parentDir(current);
      if (up && up !== current) navigate(pane, up);
    },
    [local.path, remote.path, navigate],
  );

  const setSelection = useCallback((pane: Pane, paths: string[]): void => {
    const update = (p: PaneState): PaneState => ({ ...p, selected: paths });
    if (pane === "local") setLocal(update);
    else setRemote(update);
  }, []);

  const setSort = useCallback((pane: Pane, key: SortKey): void => {
    const update = (p: PaneState): PaneState =>
      p.sort === key ? { ...p, sortAsc: !p.sortAsc } : { ...p, sort: key, sortAsc: true };
    if (pane === "local") setLocal(update);
    else setRemote(update);
  }, []);

  const setShowHidden = useCallback((pane: Pane, show: boolean): void => {
    const update = (p: PaneState): PaneState => ({ ...p, showHidden: show });
    if (pane === "local") setLocal(update);
    else setRemote(update);
  }, []);

  const upload = useCallback(
    async (localPaths: string[], remoteDir?: string): Promise<void> => {
      const dir = remoteDir || remote.path;
      if (!connectedRef.current || localPaths.length === 0 || !dir) return;
      try {
        await filesUpload(sessionId, localPaths, dir);
      } catch (err) {
        setRemote((p) => ({ ...p, error: describe(err) }));
      }
    },
    [sessionId, remote.path],
  );

  const download = useCallback(
    async (remotePaths: string[], localDir?: string): Promise<void> => {
      const dir = localDir || local.path;
      if (!connectedRef.current || remotePaths.length === 0 || !dir) return;
      try {
        await filesDownload(sessionId, remotePaths, dir);
      } catch (err) {
        setLocal((p) => ({ ...p, error: describe(err) }));
      }
    },
    [sessionId, local.path],
  );

  const mkdir = useCallback(
    async (pane: Pane, name: string): Promise<void> => {
      const dir = pane === "local" ? local.path : remote.path;
      const target = joinPath(dir, name);
      try {
        if (pane === "local") {
          await filesLocalMkdir(target);
          await loadLocal(dir);
        } else {
          await filesMkdir(sessionId, target);
          await loadRemote(dir);
        }
      } catch (err) {
        const update = (p: PaneState): PaneState => ({ ...p, error: describe(err) });
        if (pane === "local") setLocal(update);
        else setRemote(update);
      }
    },
    [sessionId, local.path, remote.path, loadLocal, loadRemote],
  );

  const rename = useCallback(
    async (pane: Pane, from: string, newName: string): Promise<void> => {
      const dir = parentDir(from);
      const to = joinPath(dir, newName);
      if (to === from) return;
      try {
        if (pane === "local") {
          await filesLocalRename(from, to);
          await loadLocal(local.path);
        } else {
          await filesRename(sessionId, from, to);
          await loadRemote(remote.path);
        }
      } catch (err) {
        const update = (p: PaneState): PaneState => ({ ...p, error: describe(err) });
        if (pane === "local") setLocal(update);
        else setRemote(update);
      }
    },
    [sessionId, local.path, remote.path, loadLocal, loadRemote],
  );

  const remove = useCallback(
    async (pane: Pane, paths: string[]): Promise<void> => {
      try {
        for (const path of paths) {
          if (pane === "local") await filesLocalRemove(path, true);
          else await filesRemove(sessionId, path, true);
        }
        if (pane === "local") await loadLocal(local.path);
        else await loadRemote(remote.path);
      } catch (err) {
        const update = (p: PaneState): PaneState => ({ ...p, error: describe(err) });
        if (pane === "local") setLocal(update);
        else setRemote(update);
      }
    },
    [sessionId, local.path, remote.path, loadLocal, loadRemote],
  );

  const cancel = useCallback(
    (transferId: string): void => {
      void filesCancel(sessionId, transferId);
    },
    [sessionId],
  );

  const clearFinished = useCallback((): void => {
    setTransfers((prev) => prev.filter((t) => t.state === "running"));
  }, []);

  const active = useMemo(() => transfers.filter((t) => t.state === "running"), [transfers]);

  return {
    conn,
    local,
    remote,
    transfers,
    active,
    connect,
    acceptHostKey,
    signIn,
    disconnect,
    localHome,
    navigate,
    goUp,
    refresh,
    setSelection,
    setSort,
    setShowHidden,
    upload,
    download,
    mkdir,
    rename,
    remove,
    cancel,
    clearFinished,
  };
}

/** Reduce one `files://event` into the queue. Exported for tests. */
export function applyEvent(prev: Transfer[], ev: FilesEventPayload): Transfer[] {
  switch (ev.type) {
    case "started": {
      const row: Transfer = {
        id: ev.id,
        name: ev.name,
        direction: ev.direction,
        total: ev.total,
        transferred: 0,
        bytesPerSec: 0,
        state: "running",
        error: null,
        startedAt: Date.now(),
        endedAt: null,
      };
      return [row, ...prev.filter((t) => t.id !== ev.id)];
    }
    case "progress":
      return prev.map((t) =>
        t.id === ev.id
          ? { ...t, transferred: ev.transferred, total: ev.total, bytesPerSec: ev.bytesPerSec }
          : t,
      );
    case "completed":
      return prev.map((t) =>
        t.id === ev.id
          ? { ...t, state: "completed", transferred: t.total, endedAt: Date.now() }
          : t,
      );
    case "failed":
      return prev.map((t) =>
        t.id === ev.id ? { ...t, state: "failed", error: ev.error, endedAt: Date.now() } : t,
      );
    case "cancelled":
      return prev.map((t) =>
        t.id === ev.id ? { ...t, state: "cancelled", endedAt: Date.now() } : t,
      );
    default:
      return prev;
  }
}

function describe(err: unknown): string {
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  return String(err);
}
