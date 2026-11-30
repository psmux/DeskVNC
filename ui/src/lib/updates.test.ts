import { describe, expect, it } from "vitest";
import { headline, releasePage, type UpdateStatus } from "./updates";

const RELEASES = "https://github.com/psmux/DeskVNC/releases";
const NEW_RELEASE = "https://github.com/psmux/DeskVNC/releases/tag/v0.36.10";

function status(over: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    currentVersion: "0.36.9",
    autoCheck: true,
    checking: false,
    checkedAt: 1764400000,
    latest: {
      version: "0.36.10",
      notesUrl: NEW_RELEASE,
      publishedAt: null,
    },
    updateAvailable: true,
    error: null,
    releasesPage: RELEASES,
    ...over,
  };
}

describe("the Updates pane", () => {
  it("says a new version is out and links to its release page", () => {
    const s = status();
    expect(headline(s)).toBe("Version 0.36.10 is available. Download it from the release page on GitHub.");
    expect(releasePage(s)).toBe(NEW_RELEASE);
  });

  it("says it is up to date and links to the list of releases", () => {
    const s = status({ currentVersion: "0.36.10", updateAvailable: false });
    expect(headline(s)).toBe("You have the newest version.");
    expect(releasePage(s)).toBe(RELEASES);
  });

  it("has not checked before the first check", () => {
    const s = status({ checkedAt: null, latest: null, updateAvailable: false });
    expect(headline(s)).toBe("Not checked yet.");
    expect(releasePage(s)).toBe(RELEASES);
  });

  it("says when a check is running", () => {
    expect(headline(status({ checking: true }))).toBe("Checking for updates");
  });

  it("names each failure in words, not codes", () => {
    const e = (kind: NonNullable<UpdateStatus["error"]>["kind"]) =>
      headline(status({ error: { kind, detail: "x", resetAt: null } }));
    expect(e("offline")).toContain("could not be reached");
    expect(e("rateLimited")).toContain("limiting requests");
    expect(e("http")).toBe("The update check did not work. Try again later.");
    expect(e("invalid")).toBe("The update check did not work. Try again later.");
  });
});
