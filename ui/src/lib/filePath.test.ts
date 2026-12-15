import { describe, expect, it } from "vitest";
import { isLocalWindowsPath, isRemoteDrivePath, parsePathInput, type PathContext } from "./filePath";
import { breadcrumbs, parentDir } from "../hooks/useFiles";

// Issue #153: a pane's path can be typed by hand, and a Windows pane (this
// machine, or a Windows OpenSSH server) lists its drives at `/`.

const winLocal: PathContext = {
  pane: "local",
  current: "C:\\Users\\me",
  home: "C:\\Users\\me",
  windows: true,
};
const posixLocal: PathContext = { pane: "local", current: "/home/me", home: "/home/me", windows: false };
const winRemote: PathContext = { pane: "remote", current: "/C:/Users/me", home: "/C:/Users/me", windows: false };
const linuxRemote: PathContext = { pane: "remote", current: "/srv/data", home: "/home/me", windows: false };

const go = (input: string, ctx: PathContext): string => {
  const parsed = parsePathInput(input, ctx);
  if (!parsed.ok) throw new Error(parsed.error);
  return parsed.path;
};
const error = (input: string, ctx: PathContext): string => {
  const parsed = parsePathInput(input, ctx);
  if (parsed.ok) throw new Error(`expected an error, got ${parsed.path}`);
  return parsed.error;
};

describe("parsePathInput on a Windows local pane", () => {
  it("goes to another drive", () => {
    expect(go("D:", winLocal)).toBe("D:\\");
    expect(go("d:\\", winLocal)).toBe("D:\\");
    expect(go("e:/Backups/2026", winLocal)).toBe("E:\\Backups\\2026");
    expect(go('  "D:\\My Files"  ', winLocal)).toBe("D:\\My Files");
  });

  it("lists the drives for a lone slash", () => {
    expect(go("\\", winLocal)).toBe("/");
    expect(go("/", winLocal)).toBe("/");
  });

  it("reads relative paths, .. and ~ against the pane", () => {
    expect(go("Documents", winLocal)).toBe("C:\\Users\\me\\Documents");
    expect(go("..\\other", winLocal)).toBe("C:\\Users\\other");
    expect(go("..\\..\\..\\..", winLocal)).toBe("C:\\");
    expect(go("\\Windows", winLocal)).toBe("C:\\Windows");
    expect(go("~\\Desktop", winLocal)).toBe("C:\\Users\\me\\Desktop");
  });

  it("keeps network shares", () => {
    expect(go("\\\\nas.example.com\\share\\photos", winLocal)).toBe("\\\\nas.example.com\\share\\photos");
    expect(go("\\\\nas.example.com\\share\\a\\..", winLocal)).toBe("\\\\nas.example.com\\share");
  });

  it("says plainly what it cannot read", () => {
    expect(error("", winLocal)).toMatch(/Type a folder path/);
    expect(error("C:foo", winLocal)).toMatch(/full path, such as C:\\foo/);
    expect(error("\\\\server", winLocal)).toMatch(/server and a share/);
    expect(error("Documents", { ...winLocal, current: "/" })).toMatch(/starts with a drive/);
    expect(error("~", { ...winLocal, home: "" })).toMatch(/home folder/);
  });
});

describe("parsePathInput on a POSIX pane", () => {
  it("keeps Linux and macOS paths as they are", () => {
    expect(go("/etc", posixLocal)).toBe("/etc");
    expect(go("/", posixLocal)).toBe("/");
    expect(go("projects/../notes/", posixLocal)).toBe("/home/me/notes");
    expect(go("~", posixLocal)).toBe("/home/me");
    expect(go("~/src", linuxRemote)).toBe("/home/me/src");
    expect(go("logs", linuxRemote)).toBe("/srv/data/logs");
    expect(go("/var/../../tmp", linuxRemote)).toBe("/tmp");
  });

  it("reads a Windows path typed for a Windows SFTP server", () => {
    expect(go("D:", winRemote)).toBe("/D:");
    expect(go("d:\\Shared\\Docs", winRemote)).toBe("/D:/Shared/Docs");
    expect(go("/e:/", winRemote)).toBe("/E:");
    expect(go("..", { ...winRemote, current: "/C:" })).toBe("/");
    expect(go("Desktop", winRemote)).toBe("/C:/Users/me/Desktop");
  });

  it("refuses a relative path with nowhere to start from", () => {
    expect(error("notes", { ...linuxRemote, current: "" })).toMatch(/starts with \//);
  });
});

describe("Windows path shapes", () => {
  it("tells the panes apart", () => {
    expect(isLocalWindowsPath("C:\\Users\\me")).toBe(true);
    expect(isLocalWindowsPath("\\\\nas.example.com\\share")).toBe(true);
    expect(isLocalWindowsPath("/home/me")).toBe(false);
    expect(isRemoteDrivePath("/C:/Users/me")).toBe(true);
    expect(isRemoteDrivePath("/C:")).toBe(true);
    expect(isRemoteDrivePath("/home/me")).toBe(false);
  });
});

describe("breadcrumbs and parentDir with drives", () => {
  it("starts a local Windows path at the list of drives", () => {
    expect(breadcrumbs("C:\\Users\\me")).toEqual([
      { label: "Drives", path: "/" },
      { label: "C:", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "me", path: "C:\\Users\\me" },
    ]);
    expect(breadcrumbs("D:\\")).toEqual([
      { label: "Drives", path: "/" },
      { label: "D:", path: "D:\\" },
    ]);
  });

  it("walks a Windows SFTP path from its drives", () => {
    expect(breadcrumbs("/C:/Users", "Drives")).toEqual([
      { label: "Drives", path: "/" },
      { label: "C:", path: "/C:" },
      { label: "Users", path: "/C:/Users" },
    ]);
    expect(breadcrumbs("/", "Drives")).toEqual([{ label: "Drives", path: "/" }]);
  });

  it("leaves POSIX breadcrumbs as they were", () => {
    expect(breadcrumbs("/home/me")).toEqual([
      { label: "/", path: "/" },
      { label: "home", path: "/home" },
      { label: "me", path: "/home/me" },
    ]);
    expect(breadcrumbs("/")).toEqual([{ label: "/", path: "/" }]);
  });

  it("keeps a network share's root as its first crumb", () => {
    expect(breadcrumbs("\\\\nas.example.com\\share\\a")).toEqual([
      { label: "\\\\nas.example.com\\share", path: "\\\\nas.example.com\\share" },
      { label: "a", path: "\\\\nas.example.com\\share\\a" },
    ]);
  });

  it("goes up to a drive's root and then to the drives", () => {
    expect(parentDir("C:\\Users\\me")).toBe("C:\\Users");
    expect(parentDir("C:\\Users")).toBe("C:\\");
    expect(parentDir("C:\\")).toBe("/");
    expect(parentDir("\\\\nas.example.com\\share\\a")).toBe("\\\\nas.example.com\\share");
    expect(parentDir("\\\\nas.example.com\\share")).toBe("\\\\nas.example.com\\share");
    expect(parentDir("/C:/Users")).toBe("/C:");
    expect(parentDir("/C:")).toBe("/");
    expect(parentDir("/home/me")).toBe("/home");
    expect(parentDir("/")).toBe("/");
  });
});
