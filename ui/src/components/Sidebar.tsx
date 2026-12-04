/** Library left sidebar: Nearby / All Hosts / Favorites / Recents / Groups / Tags. */
import { useState, type MouseEvent, type ReactNode } from "react";
import type { HostGroup, HostProfile, HostTag } from "../lib/types";
import { classNames } from "../lib/util";
import {
  IconAgent,
  IconChevronDown,
  IconChevronRight,
  IconClock,
  IconFolder,
  IconMonitor,
  IconStar,
  IconZap,
  IconGear,
  IconPlus,
  IconEdit,
  IconMore,
  IconCheck,
} from "./icons";
import { AgentConnect } from "./AgentConnect";
import { useT } from "../i18n";

export type SidebarSelection =
  | { kind: "all" }
  | { kind: "nearby" }
  | { kind: "favorites" }
  | { kind: "recents" }
  | { kind: "group"; id: string }
  | { kind: "tags" };

export function Sidebar({
  hosts,
  groups,
  tags,
  nearbyCount,
  selection,
  onSelect,
  activeTagIds,
  tagMode,
  onToggleTag,
  onToggleTagMode,
  onNewGroup,
  onNewTag,
  onOpenPreferences,
  onGroupContextMenu,
  onTagContextMenu,
  dragging = false,
  dropOverKey = null,
}: {
  hosts: HostProfile[];
  groups: HostGroup[];
  tags: HostTag[];
  nearbyCount: number;
  selection: SidebarSelection;
  onSelect: (s: SidebarSelection) => void;
  activeTagIds: Set<string>;
  tagMode: "and" | "or";
  onToggleTag: (id: string) => void;
  onToggleTagMode: () => void;
  onNewGroup: () => void;
  onNewTag: () => void;
  onOpenPreferences: () => void;
  /**
   * Secondary click on a group. The Library owns the menu itself, since what
   * belongs on it (open as a grid, forget the saved arrangement) is about
   * sessions, which the sidebar knows nothing about.
   */
  onGroupContextMenu?: (group: HostGroup, x: number, y: number) => void;
  /** Secondary click on a tag, or a click on one while editing tags. */
  onTagContextMenu?: (tag: HostTag, x: number, y: number) => void;
  /**
   * Hosts are being dragged over the library right now. Groups and tags are
   * drop targets, so they light up to say so; the Library owns the gesture
   * (see `useHostDragSelect`) and hit-tests the `data-drop` attributes below.
   */
  dragging?: boolean;
  /** The `data-drop` key currently under the pointer, if any. */
  dropOverKey?: string | null;
}): ReactNode {
  const t = useT();
  const groupCount = (gid: string): number => {
    const childIds = groups.filter((g) => g.parentId === gid).map((g) => g.id);
    return hosts.filter((h) => h.groupId === gid || (h.groupId !== null && childIds.includes(h.groupId))).length;
  };

  const rootGroups = groups.filter((g) => g.parentId === null).sort((a, b) => a.sort - b.sort);

  /**
   * The connect modal is owned here rather than plumbed down from the shell.
   *
   * It is opened from one button, it closes itself, and nothing else in the
   * application needs to know it is open, so a prop through the Library would
   * be three files carrying a boolean between two lines that are next to each
   * other. Preferences is plumbed that way because the native menu opens it
   * too; this has no second way in.
   */
  const [agentsOpen, setAgentsOpen] = useState(false);
  /**
   * While on, a click on a tag opens its menu (rename, delete) instead of
   * filtering by it. The right click works too, but nobody finds that, and
   * it is no use from the keyboard.
   */
  const [editingTagsRaw, setEditingTags] = useState(false);
  const editingTags = editingTagsRaw && tags.length > 0 && onTagContextMenu !== undefined;

  return (
    <>
    <nav
      className="flex w-56 shrink-0 flex-col gap-1 overflow-y-auto border-r border-subtle bg-surface/60 px-2.5 py-3"
      aria-label={t("Library sections")}
    >
      <SidebarRow
        icon={<IconZap size={16} />}
        label={t("Nearby")}
        count={nearbyCount}
        active={selection.kind === "nearby"}
        onClick={() => onSelect({ kind: "nearby" })}
      />
      {/* Also the "take these out of their group" target: dropping a
          selection on the unfiltered list is the natural way to say it. */}
      <SidebarRow
        icon={<IconMonitor size={16} />}
        label={t("All Hosts")}
        count={hosts.length}
        active={selection.kind === "all"}
        onClick={() => onSelect({ kind: "all" })}
        dropKey="ungroup"
        dropActive={dropOverKey === "ungroup"}
        dropHint={dragging ? t("Drop here to remove these hosts from their group") : undefined}
      />
      <SidebarRow
        icon={<IconStar size={16} />}
        label={t("Favorites")}
        count={hosts.filter((h) => h.favorite).length}
        active={selection.kind === "favorites"}
        onClick={() => onSelect({ kind: "favorites" })}
      />
      <SidebarRow
        icon={<IconClock size={16} />}
        label={t("Recents")}
        active={selection.kind === "recents"}
        onClick={() => onSelect({ kind: "recents" })}
      />

      <Section title={t("Groups")} onAdd={onNewGroup} addLabel={t("New group")}>
        {rootGroups.length === 0 ? (
          <p className="px-2 py-1 text-xs text-tertiary">
            {dragging ? t("Make a group first, then drop hosts on it") : t("No groups yet")}
          </p>
        ) : (
          rootGroups.map((g) => (
            <GroupRow
              key={g.id}
              group={g}
              onContextMenu={onGroupContextMenu}
              depth={0}
              groups={groups}
              count={groupCount}
              selection={selection}
              onSelect={onSelect}
              dragging={dragging}
              dropOverKey={dropOverKey}
            />
          ))
        )}
      </Section>

      <Section
        title={t("Tags")}
        onAdd={onNewTag}
        addLabel={t("New tag")}
        extra={
          <>
          {tags.length > 0 && onTagContextMenu ? (
            <button
              type="button"
              className={classNames(
                "rounded-sm p-0.5 hover:bg-inset hover:text-primary",
                editingTags ? "text-accent" : "text-tertiary",
              )}
              aria-pressed={editingTags}
              aria-label={editingTags ? t("Done editing tags") : t("Edit tags")}
              title={editingTags ? t("Done editing tags") : t("Rename or delete tags")}
              onClick={() => setEditingTags((on) => !on)}
            >
              {editingTags ? <IconCheck size={13} /> : <IconEdit size={12} />}
            </button>
          ) : null}
          {tags.length > 1 && !editingTags ? (
            <button
              type="button"
              className="rounded-sm px-1.5 py-0.5 text-2xs font-semibold tracking-wide text-tertiary hover:bg-inset hover:text-primary"
              title={t("Toggle whether hosts must match ALL selected tags (AND) or ANY (OR)")}
              aria-label={t("Tag filter mode: {mode}. Click to toggle.", {
                mode: tagMode === "and" ? t("AND") : t("OR"),
              })}
              onClick={onToggleTagMode}
            >
              {tagMode === "and" ? t("AND") : t("OR")}
            </button>
          ) : null}
          </>
        }
      >
        {tags.length === 0 ? (
          <p className="px-2 py-1 text-xs text-tertiary">
            {dragging ? t("Make a tag first, then drop hosts on it") : t("No tags yet")}
          </p>
        ) : (
          <div className="flex flex-wrap gap-1.5 px-2 py-1">
            {tags.map((tag) => {
              const active = activeTagIds.has(tag.id);
              const over = dropOverKey === `tag:${tag.id}`;
              return (
                <button
                  key={tag.id}
                  type="button"
                  aria-pressed={editingTags ? undefined : active}
                  aria-haspopup={editingTags ? "menu" : undefined}
                  aria-label={editingTags ? t("Edit the tag {name}", { name: tag.name }) : undefined}
                  data-drop={`tag:${tag.id}`}
                  title={dragging ? t("Drop here to tag with {name}", { name: tag.name }) : undefined}
                  className={classNames(
                    "flex items-center gap-1.5 rounded-pill border px-2 py-0.5 text-xs",
                    active
                      ? "border-transparent font-medium text-white"
                      : "border-subtle text-secondary hover:border-strong",
                    over && "ring-2 ring-accent ring-offset-1 ring-offset-surface",
                    editingTags && "border-dashed",
                  )}
                  style={active ? { background: tag.color } : undefined}
                  onClick={(e) => {
                    if (editingTags && onTagContextMenu) {
                      const [x, y] = menuPoint(e);
                      onTagContextMenu(tag, x, y);
                    } else onToggleTag(tag.id);
                  }}
                  onContextMenu={(e) => {
                    if (!onTagContextMenu) return;
                    e.preventDefault();
                    const [x, y] = menuPoint(e);
                    onTagContextMenu(tag, x, y);
                  }}
                >
                  <span
                    className="inline-block h-2 w-2 rounded-full"
                    style={{ background: active ? "rgba(255,255,255,0.85)" : tag.color }}
                  />
                  {tag.name}
                  {editingTags ? <IconEdit size={10} className="text-tertiary" /> : null}
                </button>
              );
            })}
          </div>
        )}
      </Section>

      {/*
        Above Preferences and treated exactly like it: same row, same icon
        size, same quiet corner of the sidebar. It is the only agent chrome
        that exists while the plane is off, which is the whole reason it is
        here rather than behind the feature it turns on.
      */}
      <div className="mt-auto pt-2">
        <SidebarRow
          icon={<IconAgent size={16} />}
          label={t("AI Agents")}
          active={agentsOpen}
          onClick={() => setAgentsOpen(true)}
        />
        <SidebarRow
          icon={<IconGear size={16} />}
          label={t("Preferences")}
          active={false}
          onClick={onOpenPreferences}
        />
      </div>
    </nav>
    {agentsOpen ? <AgentConnect onClose={() => setAgentsOpen(false)} /> : null}
    </>
  );
}

function SidebarRow({
  icon,
  label,
  count,
  active,
  onClick,
  dropKey,
  dropActive,
  dropHint,
}: {
  icon: ReactNode;
  label: string;
  count?: number;
  active: boolean;
  onClick: () => void;
  dropKey?: string;
  dropActive?: boolean;
  dropHint?: string;
}): ReactNode {
  return (
    <button
      type="button"
      aria-current={active ? "true" : undefined}
      data-drop={dropKey}
      title={dropHint}
      className={classNames(
        "flex w-full items-center gap-2.5 rounded-sm px-2 py-1.5 text-sm",
        active ? "bg-accent/15 font-medium text-primary" : "text-secondary hover:bg-inset hover:text-primary",
        dropActive && "ring-2 ring-accent",
      )}
      onClick={onClick}
    >
      <span className={active ? "text-accent" : "text-tertiary"}>{icon}</span>
      <span className="min-w-0 flex-1 truncate text-left">{label}</span>
      {count !== undefined && count > 0 ? (
        <span className="text-xs text-tertiary">{count}</span>
      ) : null}
    </button>
  );
}

function Section({
  title,
  children,
  onAdd,
  addLabel,
  extra,
}: {
  title: string;
  children: ReactNode;
  onAdd?: () => void;
  addLabel?: string;
  extra?: ReactNode;
}): ReactNode {
  const [open, setOpen] = useState(true);
  return (
    <div className="mt-3">
      <div className="flex items-center gap-1 px-2">
        <button
          type="button"
          className="flex flex-1 items-center gap-1 text-2xs font-semibold uppercase tracking-wider text-tertiary hover:text-secondary"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
        >
          {open ? <IconChevronDown size={12} /> : <IconChevronRight size={12} />}
          {title}
        </button>
        {extra}
        {onAdd ? (
          <button
            type="button"
            aria-label={addLabel}
            title={addLabel}
            className="rounded-sm p-0.5 text-tertiary hover:bg-inset hover:text-primary"
            onClick={onAdd}
          >
            <IconPlus size={13} />
          </button>
        ) : null}
      </div>
      {open ? <div className="mt-1">{children}</div> : null}
    </div>
  );
}

function GroupRow({
  group,
  depth,
  groups,
  count,
  selection,
  onSelect,
  onContextMenu,
  dragging,
  dropOverKey,
}: {
  group: HostGroup;
  depth: number;
  groups: HostGroup[];
  count: (gid: string) => number;
  selection: SidebarSelection;
  onSelect: (s: SidebarSelection) => void;
  onContextMenu?: (group: HostGroup, x: number, y: number) => void;
  dragging?: boolean;
  dropOverKey?: string | null;
}): ReactNode {
  const t = useT();
  const children = groups.filter((g) => g.parentId === group.id).sort((a, b) => a.sort - b.sort);
  const active = selection.kind === "group" && selection.id === group.id;
  const over = dropOverKey === `group:${group.id}`;
  return (
    <div>
      <div className="group/row relative">
      <button
        type="button"
        aria-current={active ? "true" : undefined}
        data-drop={`group:${group.id}`}
        title={dragging ? t("Drop here to move these hosts into {name}", { name: group.name }) : undefined}
        className={classNames(
          "flex w-full items-center gap-2 rounded-sm py-1.5 pr-2 text-sm",
          active ? "bg-accent/15 font-medium text-primary" : "text-secondary hover:bg-inset hover:text-primary",
          over && "ring-2 ring-accent",
        )}
        style={{ paddingLeft: 8 + depth * 14 }}
        onClick={() => onSelect({ kind: "group", id: group.id })}
        onContextMenu={(e) => {
          if (!onContextMenu) return;
          e.preventDefault();
          const [x, y] = menuPoint(e);
          onContextMenu(group, x, y);
        }}
      >
        <IconFolder size={15} className={active ? "text-accent" : "text-tertiary"} />
        <span className="min-w-0 flex-1 truncate text-left">{group.name}</span>
        <span
          className={classNames(
            "text-xs text-tertiary",
            onContextMenu && "group-hover/row:invisible group-focus-within/row:invisible",
          )}
        >
          {count(group.id) || ""}
        </span>
      </button>
      {/* The visible way in to rename and delete. Shown on hover and on
          keyboard focus, so it costs nothing until it is wanted. */}
      {onContextMenu && !dragging ? (
        <button
          type="button"
          aria-haspopup="menu"
          aria-label={t("Actions for {name}", { name: group.name })}
          title={t("Rename, delete and more")}
          className="absolute right-1 top-1/2 -translate-y-1/2 rounded-sm p-0.5 text-tertiary opacity-0 hover:bg-inset hover:text-primary focus-visible:opacity-100 group-hover/row:opacity-100 group-focus-within/row:opacity-100"
          onClick={(e) => {
            const [x, y] = menuPoint(e);
            onContextMenu(group, x, y);
          }}
        >
          <IconMore size={14} />
        </button>
      ) : null}
      </div>
      {children.map((c) => (
        <GroupRow
          key={c.id}
          group={c}
          depth={depth + 1}
          groups={groups}
          count={count}
          selection={selection}
          onSelect={onSelect}
          onContextMenu={onContextMenu}
          dragging={dragging}
          dropOverKey={dropOverKey}
        />
      ))}
    </div>
  );
}

/**
 * Where a menu opened from this element should appear.
 *
 * A pointer gives a point. The keyboard (Shift+F10, the Menu key, Enter on a
 * button) gives zero or nothing useful, so the menu goes under the element
 * instead of in the corner of the window.
 */
function menuPoint(e: MouseEvent<HTMLElement>): [number, number] {
  if (e.clientX !== 0 || e.clientY !== 0) {
    if (e.type === "contextmenu" || e.detail > 0) return [e.clientX, e.clientY];
  }
  const r = e.currentTarget.getBoundingClientRect();
  return [r.left, r.bottom + 2];
}
