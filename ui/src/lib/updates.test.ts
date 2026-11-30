import { describe, expect, it } from "vitest";
import { actions, elsewhereLine, headline, offersAutoInstall, outcomeLine, type UpdateStatus } from "./updates";

function status(over: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.36.9",
    support: "nsis",
    installBlocker: null,
    canInstall: true,
    autoCheck: true,
    autoInstall: false,
    checking: false,
    downloading: null,
    checkedAt: 1764400000,
    latest: {
      version: "0.36.10",
      notesUrl: "https://github.com/psmux/DeskVNC/releases/tag/v0.36.10",
      publishedAt: null,
      installerAttached: true,
    },
    updateAvailable: true,
    pending: null,
    outcome: { installed: null, failed: null },
    error: null,
    releasesPage: "https://github.com/psmux/DeskVNC/releases",
    ...over,
  };
}

describe("the Updates pane", () => {
  it("offers the download, with the notes, when a Windows install can update itself", () => {
    const s = status();
    expect(headline(s)).toBe("Version 0.36.10 is available.");
    expect(actions(s)).toEqual({
      download: true,
      restart: false,
      discard: false,
      notes: "https://github.com/psmux/DeskVNC/releases/tag/v0.36.10",
      elsewhere: null,
    });
    expect(offersAutoInstall(s)).toBe(true);
  });

  it("says it is up to date and offers nothing else", () => {
    const s = status({ currentVersion: "0.36.10", updateAvailable: false });
    expect(headline(s)).toBe("You have the newest version.");
    const a = actions(s);
    expect(a.download || a.restart || a.discard).toBe(false);
    expect(a.notes).toBeNull();
    expect(a.elsewhere).toBeNull();
  });

  it("has not checked before the first check", () => {
    expect(headline(status({ checkedAt: null, latest: null, updateAvailable: false }))).toBe("Not checked yet.");
  });

  it("shows download progress and blocks the buttons meanwhile", () => {
    const s = status({ downloading: { received: 5, total: 20 } });
    expect(headline(s)).toBe("Downloading version 0.36.10: 25%");
    expect(actions(s).download).toBe(false);
    expect(headline(status({ downloading: { received: 5, total: null } }))).toBe("Downloading version 0.36.10");
    expect(actions(status({ checking: true })).download).toBe(false);
  });

  it("waits for a quit or restart once an update is verified", () => {
    const s = status({ pending: { version: "0.36.10", notesUrl: "https://example.com/notes" } });
    expect(headline(s)).toContain("Version 0.36.10 is downloaded and verified.");
    expect(actions(s)).toMatchObject({ download: false, restart: true, discard: true, notes: "https://example.com/notes" });
  });

  it("points macOS and Linux at their own way to update", () => {
    const s = status({ support: "otherPlatform", canInstall: false });
    expect(actions(s).download).toBe(false);
    expect(actions(s).elsewhere).toContain("Homebrew");
    expect(actions(s).notes).not.toBeNull();
    expect(offersAutoInstall(s)).toBe(false);
  });

  it("does not offer to install from an MSI or an unsigned build", () => {
    expect(elsewhereLine(status({ support: "windowsOther", canInstall: false }))).toContain("setup program");
    const unsigned = status({ installBlocker: "not signed", canInstall: false });
    expect(actions(unsigned).download).toBe(false);
    expect(actions(unsigned).elsewhere).toContain("not signed");
  });

  it("does not offer to install a release whose assets are missing", () => {
    const s = status({ latest: { ...status().latest!, installerAttached: false } });
    expect(actions(s).download).toBe(false);
    expect(actions(s).elsewhere).toBe("Download the new version from the release page.");
  });

  it("names each failure in words, not codes", () => {
    const e = (kind: NonNullable<UpdateStatus["error"]>["kind"]) =>
      headline(status({ error: { kind, detail: "x", resetAt: null } }));
    expect(e("offline")).toContain("could not be reached");
    expect(e("rateLimited")).toContain("limiting requests");
    expect(e("missingAssets")).toContain("missing its installer");
    expect(e("verify")).toContain("did not pass its checks");
    expect(e("install")).toContain("could not be installed");
    expect(e("http")).toBe("The update check did not work. Try again later.");
  });

  it("reports the last install once it has happened", () => {
    expect(outcomeLine(status({ currentVersion: "0.36.10", outcome: { installed: "0.36.10", failed: null } }))).toBe(
      "Updated to version 0.36.10.",
    );
    expect(outcomeLine(status({ outcome: { installed: null, failed: "0.36.10" } }))).toContain("did not install");
    expect(outcomeLine(status())).toBeNull();
  });
});
