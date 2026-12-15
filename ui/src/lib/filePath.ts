/**
 * Paths in the Files window's two panes (issue #153).
 *
 * Three shapes of path reach a pane:
 *
 * - a local Windows path, `C:\Users\me`, with `C:\` for a drive's root and a
 *   UNC path `\\server\share\dir` for a network share;
 * - a POSIX path, `/home/me`, for a local Linux or macOS pane and for any
 *   SFTP server;
 * - a Windows OpenSSH SFTP path, `/C:/Users/me`, which is a POSIX path whose
 *   first element is a drive, with `/C:` for the drive's root.
 *
 * `/` on a Windows pane (local, or a Windows SFTP server) is the list of
 * drives, which Rust builds (`files_local_list` and `SftpSession::list_dir`).
 */

/** `C:`, `C:\`, `C:\Users`, also with forward slashes. */
const LOCAL_DRIVE = /^([A-Za-z]):(?:[\\/]|$)/;
/** `\\server\share`, with the rest of the path after it. */
const UNC = /^\\\\([^\\]+)\\([^\\]+)(?:\\|$)/;
/** `/C:` and `/C:/Users`, the way Windows OpenSSH SFTP names a drive. */
const REMOTE_DRIVE = /^\/([A-Za-z]):(?:\/|$)/;

/** A local Windows path: a drive path or a UNC path. */
export function isLocalWindowsPath(path: string): boolean {
  return LOCAL_DRIVE.test(path) || UNC.test(path);
}

/** A path on a Windows SFTP server: `/C:` or under it. */
export function isRemoteDrivePath(path: string): boolean {
  return REMOTE_DRIVE.test(path);
}

/** What the path bar is editing, so a typed path can be read the right way. */
export interface PathContext {
  pane: "local" | "remote";
  /** The folder the pane shows now. */
  current: string;
  /** The pane's home folder, for `~`. Empty when not known. */
  home: string;
  /**
   * The local machine runs Windows. Only read for the local pane; a remote
   * Windows server is recognised by its `/C:/` paths.
   */
  windows: boolean;
}

export type ParsedPath = { ok: true; path: string } | { ok: false; error: string };

/** Drop `.` and resolve `..` lexically; `..` above the root stays at the root. */
function resolveParts(parts: string[]): string[] {
  const out: string[] = [];
  for (const part of parts) {
    if (part === "" || part === ".") continue;
    if (part === "..") out.pop();
    else out.push(part);
  }
  return out;
}

function stripQuotes(text: string): string {
  const t = text.trim();
  if (t.length >= 2 && t.startsWith('"') && t.endsWith('"')) return t.slice(1, -1).trim();
  return t;
}

/**
 * Read what the person typed into a pane's path bar and turn it into the
 * path to list, or say plainly why it cannot be one. A relative path is read
 * against the folder the pane shows; `~` is the pane's home.
 */
export function parsePathInput(input: string, ctx: PathContext): ParsedPath {
  const text = stripQuotes(input);
  if (!text) return { ok: false, error: "Type a folder path." };
  if ([...text].some((c) => c.charCodeAt(0) < 0x20)) {
    return { ok: false, error: "A path cannot contain control characters." };
  }
  return ctx.pane === "local" && ctx.windows ? parseLocalWindows(text, ctx) : parsePosix(text, ctx);
}

function parseLocalWindows(input: string, ctx: PathContext): ParsedPath {
  let text = input.replace(/\//g, "\\");
  if (text === "\\") return { ok: true, path: "/" };
  if (text === "~" || text.startsWith("~\\")) {
    if (!ctx.home) return { ok: false, error: "The home folder is not known yet." };
    text = ctx.home.replace(/[\\]+$/, "") + text.slice(1);
  }
  if (/^[A-Za-z]:(?![\\])./.test(text)) {
    return { ok: false, error: `Use a full path, such as ${text.slice(0, 2).toUpperCase()}\\${text.slice(2)}.` };
  }
  if (text.startsWith("\\\\")) {
    const unc = UNC.exec(text);
    if (!unc) return { ok: false, error: "A network path needs a server and a share, such as \\\\server\\share." };
    const root = `\\\\${unc[1]}\\${unc[2]}`;
    const rest = resolveParts(text.slice(unc[0].length).split("\\"));
    return { ok: true, path: [root, ...rest].join("\\") };
  }
  if (!LOCAL_DRIVE.test(text)) {
    const base = ctx.current;
    if (!isLocalWindowsPath(base)) {
      return { ok: false, error: "Type a full path that starts with a drive, such as C:\\Users." };
    }
    if (text.startsWith("\\")) {
      // The root of the drive (or share) the pane is on.
      const root = UNC.exec(base)?.[0]?.replace(/\\$/, "") ?? base.slice(0, 2);
      text = `${root}${text}`;
    } else {
      text = `${base.replace(/\\+$/, "")}\\${text}`;
    }
    if (text.startsWith("\\\\")) return parseLocalWindows(text, { ...ctx, current: "" });
  }
  const drive = text[0].toUpperCase();
  const rest = resolveParts(text.slice(2).split("\\"));
  return { ok: true, path: rest.length === 0 ? `${drive}:\\` : `${drive}:\\${rest.join("\\")}` };
}

function parsePosix(input: string, ctx: PathContext): ParsedPath {
  let text = input;
  const remote = ctx.pane === "remote";
  if (remote) {
    // A Windows server is browsed with `/C:/` paths; let a person type the
    // path the way Windows writes it.
    text = text.replace(/\\/g, "/");
    if (/^[A-Za-z]:(?:\/|$)/.test(text)) text = `/${text}`;
  }
  if (text === "~" || text.startsWith("~/")) {
    if (!ctx.home) return { ok: false, error: "The home folder is not known yet." };
    text = ctx.home.replace(/\/+$/, "") + text.slice(1);
  }
  if (!text.startsWith("/")) {
    if (!ctx.current) return { ok: false, error: "Type a full path that starts with /." };
    text = `${ctx.current.replace(/\/+$/, "")}/${text}`;
  }
  const parts = resolveParts(text.split("/"));
  if (remote && parts.length > 0 && /^[A-Za-z]:$/.test(parts[0])) {
    parts[0] = parts[0].toUpperCase();
  }
  return { ok: true, path: `/${parts.join("/")}` };
}
