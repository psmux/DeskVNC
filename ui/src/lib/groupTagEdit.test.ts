import { describe, expect, it } from "vitest";
import { blankHostProfile, type HostGroup, type HostProfile, type HostTag } from "./types";
import {
  groupNameClash,
  hostsInGroup,
  hostsWithTag,
  mergeGroupLocal,
  mergeTagLocal,
  moveTargets,
  snapshotGroup,
  snapshotTag,
  tagNameClash,
} from "./groupTagEdit";

const g = (id: string, name: string, parentId: string | null = null): HostGroup => ({ id, name, parentId, sort: 0 });
const tg = (id: string, name: string): HostTag => ({ id, name, color: "#4f8ef7" });
const h = (id: string, groupId: string | null, tags: string[] = []): HostProfile => ({
  ...blankHostProfile(),
  id,
  friendlyName: id,
  groupId,
  tags,
});

describe("name clashes", () => {
  const groups = [g("a", "Office"), g("b", "Lab"), g("c", "office", "b")];

  it("finds a sibling with the same name in any case and with stray spaces", () => {
    expect(groupNameClash(groups, groups[1], "  OFFICE ")?.id).toBe("a");
  });

  it("does not count the group itself, so a change of case is a plain rename", () => {
    expect(groupNameClash(groups, groups[0], "OFFICE")).toBeNull();
  });

  it("ignores groups under another parent", () => {
    expect(groupNameClash(groups, groups[2], "Lab")).toBeNull();
  });

  it("finds a tag with the same name", () => {
    const tags = [tg("t1", "prod"), tg("t2", "lab")];
    expect(tagNameClash(tags, tags[1], "Prod")?.id).toBe("t1");
    expect(tagNameClash(tags, tags[0], "PROD")).toBeNull();
  });
});

describe("mergeGroupLocal, the browser stand in for Store::merge_group", () => {
  it("moves the hosts, keeps every host, and puts subgroups under the target", () => {
    const groups = [g("a", "Lab"), g("b", "Office"), g("a1", "Rack", "a")];
    const hosts = [h("x", "a"), h("y", "b"), h("z", "a1")];
    const out = mergeGroupLocal(groups, hosts, "a", "b");
    expect(out.moved).toBe(1);
    expect(out.hosts).toHaveLength(3);
    expect(out.hosts.find((x) => x.id === "x")?.groupId).toBe("b");
    expect(out.hosts.find((x) => x.id === "z")?.groupId).toBe("a1");
    expect(out.groups.map((x) => x.id)).toEqual(["b", "a1"]);
    expect(out.groups.find((x) => x.id === "a1")?.parentId).toBe("b");
  });

  it("with no target ungroups the hosts and lifts subgroups one level", () => {
    const groups = [g("top", "Sites"), g("mid", "East", "top"), g("low", "Rack", "mid")];
    const out = mergeGroupLocal(groups, [h("x", "mid")], "mid", null);
    expect(out.hosts[0].groupId).toBeNull();
    expect(out.groups.find((x) => x.id === "low")?.parentId).toBe("top");
  });

  it("never makes a loop when the target sits inside a subgroup", () => {
    const groups = [g("a", "Lab"), g("a1", "Rack", "a"), g("a2", "Shelf", "a1")];
    const out = mergeGroupLocal(groups, [], "a", "a2");
    expect(out.groups.find((x) => x.id === "a1")?.parentId).toBeNull();
    expect(out.groups.find((x) => x.id === "a2")?.parentId).toBe("a1");
  });
});

describe("mergeTagLocal, the browser stand in for Store::merge_tag", () => {
  it("swaps the tag on every host once and drops it from the list", () => {
    const tags = [tg("old", "Prod"), tg("new", "prod")];
    const hosts = [h("a", null, ["old", "lab"]), h("b", null, ["old", "new"]), h("c", null, ["lab"])];
    const out = mergeTagLocal(tags, hosts, "old", "new");
    expect(out.moved).toBe(2);
    expect(out.tags.map((t) => t.id)).toEqual(["new"]);
    expect(out.hosts.map((x) => x.tags)).toEqual([["lab", "new"], ["new"], ["lab"]]);
  });
});

describe("what Undo needs", () => {
  it("remembers a group's own hosts and subgroups", () => {
    const groups = [g("a", "Lab"), g("a1", "Rack", "a")];
    const hosts = [h("x", "a"), h("z", "a1")];
    const snap = snapshotGroup(groups, hosts, groups[0]);
    expect(snap.hostIds).toEqual(["x"]);
    expect(snap.subgroups.map((x) => x.id)).toEqual(["a1"]);
    expect(hostsInGroup(hosts, "a")).toEqual(["x"]);
  });

  it("remembers which hosts gain the target tag, so Undo strips only those", () => {
    const hosts = [h("a", null, ["old"]), h("b", null, ["old", "new"])];
    const snap = snapshotTag(hosts, tg("old", "Prod"), "new");
    expect(snap.hostIds).toEqual(["a", "b"]);
    expect(snap.gainedInto).toEqual(["a"]);
    expect(hostsWithTag(hosts, "new")).toEqual(["b"]);
  });

  it("offers every other group as a place for the hosts, by name", () => {
    const groups = [g("c", "Zeta"), g("a", "alpha"), g("b", "Beta")];
    expect(moveTargets(groups, "b").map((x) => x.id)).toEqual(["a", "c"]);
  });
});
