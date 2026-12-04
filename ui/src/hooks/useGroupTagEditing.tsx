/**
 * Renaming, merging and deleting groups and tags from the Library (#115).
 *
 * The Library hands this its selection and tag filter, and gets back menu
 * items for a group and a tag plus the dialogs to render. Every change ends
 * in a toast with Undo, the same as a drag onto the sidebar, because these
 * are just as easy to do by mistake and a whole group is a lot to retype.
 */
import { useCallback, useState, type Dispatch, type ReactNode, type SetStateAction } from "react";
import type { HostGroup, HostTag } from "../lib/types";
import type { SidebarSelection } from "../components/Sidebar";
import type { MenuItem } from "../components/primitives";
import { DeleteGroupDialog, DeleteTagDialog, MergeDialog, NameDialog } from "../components/GroupTagDialogs";
import { useHosts } from "../state/HostsContext";
import { useToasts } from "../state/ToastContext";
import {
  groupNameClash,
  hostsInGroup,
  hostsWithTag,
  moveTargets,
  snapshotGroup,
  snapshotTag,
  subgroupsOf,
  tagNameClash,
  type GroupSnapshot,
  type TagSnapshot,
} from "../lib/groupTagEdit";
import { useT } from "../i18n";

type Open =
  | { kind: "rename-group"; group: HostGroup }
  | { kind: "rename-tag"; tag: HostTag }
  | { kind: "delete-group"; group: HostGroup }
  | { kind: "delete-tag"; tag: HostTag }
  | { kind: "merge-group"; from: HostGroup; into: HostGroup }
  | { kind: "merge-tag"; from: HostTag; into: HostTag };

export function useGroupTagEditing({
  selection,
  setSelection,
  setActiveTagIds,
}: {
  selection: SidebarSelection;
  setSelection: (s: SidebarSelection) => void;
  setActiveTagIds: Dispatch<SetStateAction<Set<string>>>;
}): {
  groupItems: (group: HostGroup) => MenuItem[];
  tagItems: (tag: HostTag) => MenuItem[];
  dialogs: ReactNode;
} {
  const {
    hosts, groups, tags, saveGroup, saveTag, mergeGroup, mergeTag, deleteTag,
    setHostsGroup, addTagToHosts, removeTagFromHosts,
  } = useHosts();
  const { push } = useToasts();
  const t = useT();
  const [open, setOpen] = useState<Open | null>(null);
  const close = useCallback(() => setOpen(null), []);

  /** An Undo that fails says so; a rejected promise nobody hears is a lie. */
  const undo = useCallback(
    (run: () => Promise<void>) => ({
      label: t("Undo"),
      run: (): void => {
        void run().catch((err: unknown) => push("danger", t("Could not undo: {error}", { error: String(err) })));
      },
    }),
    [push, t],
  );

  // One write at a time, in order: each ends with its own refresh, and
  // unordered refreshes can settle on a snapshot from before the last write.
  const restoreGroup = useCallback(
    async (snap: GroupSnapshot): Promise<void> => {
      await saveGroup(snap.group);
      await setHostsGroup(snap.hostIds, snap.group.id);
      for (const sub of snap.subgroups) await saveGroup(sub);
    },
    [saveGroup, setHostsGroup],
  );

  const restoreTag = useCallback(
    async (snap: TagSnapshot, into: string | null): Promise<void> => {
      await saveTag(snap.tag);
      await addTagToHosts(snap.hostIds, snap.tag.id);
      if (into !== null) await removeTagFromHosts(snap.gainedInto, into);
    },
    [saveTag, addTagToHosts, removeTagFromHosts],
  );

  /** A group that is gone cannot stay selected: show where its hosts went. */
  const leaveGroup = useCallback(
    (gone: string, into: string | null): void => {
      if (selection.kind === "group" && selection.id === gone) {
        setSelection(into ? { kind: "group", id: into } : { kind: "all" });
      }
    },
    [selection, setSelection],
  );

  /** Keep the tag filter pointing at tags that exist. */
  const swapTagFilter = useCallback(
    (gone: string, into: string | null): void => {
      setActiveTagIds((prev) => {
        if (!prev.has(gone)) return prev;
        const next = new Set(prev);
        next.delete(gone);
        if (into) next.add(into);
        return next;
      });
    },
    [setActiveTagIds],
  );

  const renameGroup = useCallback(
    (group: HostGroup, name: string): void => {
      if (name === group.name) return close();
      const clash = groupNameClash(groups, group, name);
      if (clash) {
        setOpen({ kind: "merge-group", from: group, into: clash });
        return;
      }
      close();
      void saveGroup({ ...group, name }).then(
        () =>
          push("success", t("Renamed {old} to {name}", { old: group.name, name }), undo(async () => {
            await saveGroup(group);
          })),
        (err: unknown) => push("danger", t("Could not rename the group: {error}", { error: String(err) })),
      );
    },
    [groups, saveGroup, push, undo, close, t],
  );

  const renameTag = useCallback(
    (tag: HostTag, name: string, color: string): void => {
      if (name === tag.name && color === tag.color) return close();
      const clash = tagNameClash(tags, tag, name);
      if (clash) {
        setOpen({ kind: "merge-tag", from: tag, into: clash });
        return;
      }
      close();
      void saveTag({ ...tag, name, color }).then(
        () =>
          push(
            "success",
            name === tag.name ? t("Saved the tag {name}", { name }) : t("Renamed {old} to {name}", { old: tag.name, name }),
            undo(async () => {
              await saveTag(tag);
            }),
          ),
        (err: unknown) => push("danger", t("Could not change the tag: {error}", { error: String(err) })),
      );
    },
    [tags, saveTag, push, undo, close, t],
  );

  const doMergeGroup = useCallback(
    (from: HostGroup, into: HostGroup): void => {
      close();
      const snap = snapshotGroup(groups, hosts, from);
      void mergeGroup(from.id, into.id).then(
        () => {
          leaveGroup(from.id, into.id);
          push("success", t("Merged {from} into {into}", { from: from.name, into: into.name }), undo(() => restoreGroup(snap)));
        },
        (err: unknown) => push("danger", t("Could not merge the groups: {error}", { error: String(err) })),
      );
    },
    [groups, hosts, mergeGroup, leaveGroup, restoreGroup, push, undo, close, t],
  );

  const doMergeTag = useCallback(
    (from: HostTag, into: HostTag): void => {
      close();
      const snap = snapshotTag(hosts, from, into.id);
      void mergeTag(from.id, into.id).then(
        () => {
          swapTagFilter(from.id, into.id);
          push(
            "success",
            t("Merged {from} into {into}", { from: from.name, into: into.name }),
            undo(() => restoreTag(snap, into.id)),
          );
        },
        (err: unknown) => push("danger", t("Could not merge the tags: {error}", { error: String(err) })),
      );
    },
    [hosts, mergeTag, swapTagFilter, restoreTag, push, undo, close, t],
  );

  const doDeleteGroup = useCallback(
    (group: HostGroup, into: string | null): void => {
      close();
      const snap = snapshotGroup(groups, hosts, group);
      const target = into ? groups.find((g) => g.id === into) : undefined;
      // The store call is the same either way. Going through `merge_group`
      // even for an empty group keeps subgroups one level up rather than
      // dropping them to the top, which is what a plain delete used to do.
      void mergeGroup(group.id, into).then(
        (moved) => {
          leaveGroup(group.id, into);
          const message =
            moved === 0
              ? t("Deleted the group {name}", { name: group.name })
              : target
                ? t("Deleted {name} and moved its hosts to {into}", { name: group.name, into: target.name })
                : t("Deleted {name}; its hosts are no longer in a group", { name: group.name });
          push("success", message, undo(() => restoreGroup(snap)));
        },
        (err: unknown) => push("danger", t("Could not delete the group: {error}", { error: String(err) })),
      );
    },
    [groups, hosts, mergeGroup, leaveGroup, restoreGroup, push, undo, close, t],
  );

  const doDeleteTag = useCallback(
    (tag: HostTag): void => {
      close();
      const snap = snapshotTag(hosts, tag, null);
      void deleteTag(tag.id).then(
        () => {
          swapTagFilter(tag.id, null);
          push("success", t("Deleted the tag {name}", { name: tag.name }), undo(() => restoreTag(snap, null)));
        },
        (err: unknown) => push("danger", t("Could not delete the tag: {error}", { error: String(err) })),
      );
    },
    [hosts, deleteTag, swapTagFilter, restoreTag, push, undo, close, t],
  );

  const groupItems = useCallback(
    (group: HostGroup): MenuItem[] => [
      { label: t("Rename group…"), separatorAbove: true, onSelect: () => setOpen({ kind: "rename-group", group }) },
      { label: t("Delete group…"), danger: true, onSelect: () => setOpen({ kind: "delete-group", group }) },
    ],
    [t],
  );

  const tagItems = useCallback(
    (tag: HostTag): MenuItem[] => [
      { label: t("Rename or recolor tag…"), onSelect: () => setOpen({ kind: "rename-tag", tag }) },
      { label: t("Delete tag…"), danger: true, onSelect: () => setOpen({ kind: "delete-tag", tag }) },
    ],
    [t],
  );

  let dialogs: ReactNode = null;
  if (open?.kind === "rename-group") {
    const { group } = open;
    dialogs = (
      <NameDialog
        kind="group"
        initial={{ name: group.name }}
        onSubmit={(name) => renameGroup(group, name)}
        onClose={close}
      />
    );
  } else if (open?.kind === "rename-tag") {
    const { tag } = open;
    dialogs = (
      <NameDialog
        kind="tag"
        initial={{ name: tag.name, color: tag.color }}
        onSubmit={(name, color) => renameTag(tag, name, color)}
        onClose={close}
      />
    );
  } else if (open?.kind === "merge-group") {
    const { from, into } = open;
    dialogs = (
      <MergeDialog
        kind="group"
        from={from.name}
        into={into.name}
        hostCount={hostsInGroup(hosts, from.id).length}
        onConfirm={() => doMergeGroup(from, into)}
        onClose={close}
      />
    );
  } else if (open?.kind === "merge-tag") {
    const { from, into } = open;
    dialogs = (
      <MergeDialog
        kind="tag"
        from={from.name}
        into={into.name}
        hostCount={hostsWithTag(hosts, from.id).length}
        onConfirm={() => doMergeTag(from, into)}
        onClose={close}
      />
    );
  } else if (open?.kind === "delete-group") {
    const { group } = open;
    dialogs = (
      <DeleteGroupDialog
        group={group}
        hostCount={hostsInGroup(hosts, group.id).length}
        subgroupCount={subgroupsOf(groups, group.id).length}
        targets={moveTargets(groups, group.id)}
        onConfirm={(into) => doDeleteGroup(group, into)}
        onClose={close}
      />
    );
  } else if (open?.kind === "delete-tag") {
    const { tag } = open;
    dialogs = (
      <DeleteTagDialog
        tag={tag}
        hostCount={hostsWithTag(hosts, tag.id).length}
        onConfirm={() => doDeleteTag(tag)}
        onClose={close}
      />
    );
  }

  return { groupItems, tagItems, dialogs };
}
