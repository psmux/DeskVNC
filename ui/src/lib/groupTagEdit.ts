/**
 * Renaming and deleting groups and tags (issue #115), as plain functions.
 *
 * The Library owns the dialogs and the toasts. What lives here is the part
 * worth testing on its own: which names clash, which hosts a change touches,
 * and what the store will do to the lists, so the browser dev build (which
 * has no store) behaves the way the real one does.
 */
import type { HostGroup, HostProfile, HostTag } from "./types";

/** Names compare the way people read them: no edge spaces, any case. */
export function sameName(a: string, b: string): boolean {
  return a.trim().toLocaleLowerCase() === b.trim().toLocaleLowerCase();
}

/**
 * The other group a rename would collide with, if any.
 *
 * Only siblings count. Two groups called "Lab" under different parents are
 * already told apart by where they sit, and merging across the tree would
 * move hosts somewhere the user is not looking.
 */
export function groupNameClash(groups: HostGroup[], group: HostGroup, name: string): HostGroup | null {
  return (
    groups.find((g) => g.id !== group.id && g.parentId === group.parentId && sameName(g.name, name)) ?? null
  );
}

/** The other tag a rename would collide with, if any. Tags are flat. */
export function tagNameClash(tags: HostTag[], tag: HostTag, name: string): HostTag | null {
  return tags.find((t) => t.id !== tag.id && sameName(t.name, name)) ?? null;
}

/** Hosts filed directly in this group. Subgroups keep their own hosts. */
export function hostsInGroup(hosts: HostProfile[], groupId: string): string[] {
  return hosts.filter((h) => h.groupId === groupId).map((h) => h.id);
}

/** Hosts carrying this tag. */
export function hostsWithTag(hosts: HostProfile[], tagId: string): string[] {
  return hosts.filter((h) => h.tags.includes(tagId)).map((h) => h.id);
}

/** Subgroups directly under this group. */
export function subgroupsOf(groups: HostGroup[], groupId: string): HostGroup[] {
  return groups.filter((g) => g.parentId === groupId);
}

/**
 * Where a group's hosts may go when it is deleted: any other group, by name.
 * Its own subgroups are fair targets too, since they survive the delete.
 */
export function moveTargets(groups: HostGroup[], groupId: string): HostGroup[] {
  return groups
    .filter((g) => g.id !== groupId)
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
}

/** True when `id` is `ancestor` or sits somewhere below it. */
function within(groups: HostGroup[], id: string, ancestor: string): boolean {
  const parent = new Map(groups.map((g) => [g.id, g.parentId] as const));
  let cur: string | null | undefined = id;
  for (let i = 0; i <= groups.length && cur; i++) {
    if (cur === ancestor) return true;
    cur = parent.get(cur);
  }
  return false;
}

/**
 * What `Store::merge_group` does, on in-memory lists. Hosts in `from` move
 * to `into` (or to no group); its subgroups move under `into`, or up one
 * level when there is no `into` or when `into` sits inside them.
 */
export function mergeGroupLocal(
  groups: HostGroup[],
  hosts: HostProfile[],
  from: string,
  into: string | null,
): { groups: HostGroup[]; hosts: HostProfile[]; moved: number } {
  const source = groups.find((g) => g.id === from);
  if (!source || into === from) return { groups, hosts, moved: 0 };
  let moved = 0;
  const nextHosts = hosts.map((h) => {
    if (h.groupId !== from) return h;
    moved++;
    return { ...h, groupId: into };
  });
  const nextGroups = groups
    .filter((g) => g.id !== from)
    .map((g) => {
      if (g.parentId !== from) return g;
      const parentId = into !== null && !within(groups, into, g.id) ? into : source.parentId;
      return { ...g, parentId };
    });
  return { groups: nextGroups, hosts: nextHosts, moved };
}

/** What `Store::merge_tag` does, on in-memory lists. */
export function mergeTagLocal(
  tags: HostTag[],
  hosts: HostProfile[],
  from: string,
  into: string,
): { tags: HostTag[]; hosts: HostProfile[]; moved: number } {
  if (from === into) return { tags, hosts, moved: 0 };
  let moved = 0;
  const nextHosts = hosts.map((h) => {
    if (!h.tags.includes(from)) return h;
    moved++;
    const rest = h.tags.filter((t) => t !== from);
    return { ...h, tags: rest.includes(into) ? rest : [...rest, into] };
  });
  return { tags: tags.filter((t) => t.id !== from), hosts: nextHosts, moved };
}

/**
 * Everything Undo needs to put a removed group back exactly: the group
 * itself, the hosts that were in it, and where each subgroup used to hang.
 */
export interface GroupSnapshot {
  group: HostGroup;
  hostIds: string[];
  subgroups: HostGroup[];
}

export function snapshotGroup(groups: HostGroup[], hosts: HostProfile[], group: HostGroup): GroupSnapshot {
  return { group, hostIds: hostsInGroup(hosts, group.id), subgroups: subgroupsOf(groups, group.id) };
}

/**
 * Everything Undo needs to put a removed tag back: the tag, the hosts that
 * carried it, and (for a merge) which of them did not carry the target tag
 * before, so undoing does not strip a tag the user had put there by hand.
 */
export interface TagSnapshot {
  tag: HostTag;
  hostIds: string[];
  gainedInto: string[];
}

export function snapshotTag(hosts: HostProfile[], tag: HostTag, into: string | null): TagSnapshot {
  const carrying = hosts.filter((h) => h.tags.includes(tag.id));
  return {
    tag,
    hostIds: carrying.map((h) => h.id),
    gainedInto: into === null ? [] : carrying.filter((h) => !h.tags.includes(into)).map((h) => h.id),
  };
}
