/**
 * The confirmations behind renaming and deleting groups and tags (#115).
 *
 * The rule they keep: nothing here ever deletes a host. An empty group or an
 * unused tag goes after a plain "are you sure". A group that still holds hosts
 * asks where they should go, another group or no group at all. A tag in use
 * says how many hosts it comes off before it goes. Renaming onto a name that
 * already exists is a merge, and asks first.
 */
import { useState, type ReactNode } from "react";
import type { HostGroup, HostTag } from "../lib/types";
import { Dialog, Select } from "./primitives";
import { classNames } from "../lib/util";
import { tn, useT } from "../i18n";

export const TAG_COLORS = ["#e5544b", "#e5a53a", "#34c26b", "#4f8ef7", "#8a63e8", "#e560a8"];

/**
 * Name a new group or tag, or rename one that exists (`initial` given). A
 * tag's colour is picked here too, so editing a tag is one dialog.
 */
export function NameDialog({
  kind,
  initial,
  onSubmit,
  onClose,
}: {
  kind: "group" | "tag";
  initial?: { name: string; color?: string };
  onSubmit: (name: string, color: string) => void;
  onClose: () => void;
}): ReactNode {
  const [name, setName] = useState(initial?.name ?? "");
  const [color, setColor] = useState(initial?.color ?? TAG_COLORS[3]);
  const t = useT();
  const editing = initial !== undefined;
  const title = editing
    ? kind === "group"
      ? t("Rename group")
      : t("Edit tag")
    : kind === "group"
      ? t("New Group")
      : t("New Tag");
  // An old file can carry a colour that is not one of the six swatches. It
  // stays on offer (first) so saving a rename does not quietly recolour it.
  const original = initial?.color;
  const swatches =
    original !== undefined && !TAG_COLORS.includes(original) ? [original, ...TAG_COLORS] : TAG_COLORS;
  return (
    <Dialog title={title} onClose={onClose} width={400}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          if (name.trim()) onSubmit(name.trim(), color);
        }}
      >
        <input
          data-autofocus
          className="field"
          placeholder={kind === "group" ? t("Office") : t("prod")}
          aria-label={kind === "group" ? t("Group name") : t("Tag name")}
          value={name}
          onChange={(e) => setName(e.target.value)}
          onFocus={(e) => {
            if (editing) e.currentTarget.select();
          }}
        />
        {kind === "tag" ? (
          <div className="flex gap-2" role="radiogroup" aria-label={t("Tag color")}>
            {swatches.map((c) => (
              <button
                key={c}
                type="button"
                role="radio"
                aria-checked={color === c}
                aria-label={t("Color {color}", { color: c })}
                className={classNames(
                  "h-6 w-6 rounded-full border-2",
                  color === c ? "border-primary" : "border-transparent",
                )}
                style={{ background: c }}
                onClick={() => setColor(c)}
              />
            ))}
          </div>
        ) : null}
        <div className="flex justify-end gap-2.5">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-primary" disabled={!name.trim()}>
            {editing ? t("Save") : t("Create")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

export function DeleteGroupDialog({
  group,
  hostCount,
  subgroupCount,
  targets,
  onConfirm,
  onClose,
}: {
  group: HostGroup;
  /** Hosts filed directly in the group. */
  hostCount: number;
  subgroupCount: number;
  /** Groups the hosts may move to. */
  targets: HostGroup[];
  /** `null` takes the hosts out of every group. */
  onConfirm: (into: string | null) => void;
  onClose: () => void;
}): ReactNode {
  const t = useT();
  // Another group first when there is one: a user tidying groups usually
  // wants the hosts somewhere, and "no group" is one click away.
  const [into, setInto] = useState<string>(targets[0]?.id ?? "");
  const [mode, setMode] = useState<"group" | "none">(targets.length > 0 ? "group" : "none");
  const kept =
    subgroupCount > 0
      ? tn(subgroupCount, "Its subgroup is kept.", "Its {count} subgroups are kept.")
      : null;

  if (hostCount === 0) {
    return (
      <Dialog title={t("Delete group")} onClose={onClose} width={420} danger>
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault();
            onConfirm(null);
          }}
        >
          <p className="text-sm text-secondary">
            {t("Delete the group {name}? It has no hosts in it.", { name: group.name })}
            {kept ? ` ${kept}` : null}
          </p>
          <div className="flex justify-end gap-2.5">
            <button type="button" className="btn-secondary" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn-danger" data-autofocus>
              {t("Delete group")}
            </button>
          </div>
        </form>
      </Dialog>
    );
  }

  return (
    <Dialog title={t("Delete group")} onClose={onClose} width={460} danger>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          onConfirm(mode === "group" && into ? into : null);
        }}
      >
        <p className="text-sm text-secondary">
          {tn(
            hostCount,
            "{name} still has a host in it. Choose where it goes. No host is deleted.",
            "{name} still has {count} hosts in it. Choose where they go. No host is deleted.",
            { name: group.name },
          )}
          {kept ? ` ${kept}` : null}
        </p>
        <fieldset className="space-y-2.5">
          <legend className="sr-only">{t("Where the hosts go")}</legend>
          {targets.length > 0 ? (
            <div className="space-y-1.5">
              <label className="flex items-center gap-2 text-sm text-primary">
                <input
                  type="radio"
                  name="delete-group-into"
                  checked={mode === "group"}
                  onChange={() => setMode("group")}
                  data-autofocus
                />
                {t("Move them to another group")}
              </label>
              <Select
                wrapperClassName="ml-6"
                aria-label={t("Group to move the hosts to")}
                value={into}
                disabled={mode !== "group"}
                onChange={(e) => setInto(e.target.value)}
              >
                {targets.map((g) => (
                  <option key={g.id} value={g.id}>
                    {g.name}
                  </option>
                ))}
              </Select>
            </div>
          ) : null}
          <label className="flex items-center gap-2 text-sm text-primary">
            <input
              type="radio"
              name="delete-group-into"
              checked={mode === "none"}
              onChange={() => setMode("none")}
              data-autofocus={targets.length === 0 ? true : undefined}
            />
            {t("Take them out of every group")}
          </label>
        </fieldset>
        <div className="flex justify-end gap-2.5">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-danger">
            {t("Move hosts and delete group")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

export function DeleteTagDialog({
  tag,
  hostCount,
  onConfirm,
  onClose,
}: {
  tag: HostTag;
  hostCount: number;
  onConfirm: () => void;
  onClose: () => void;
}): ReactNode {
  const t = useT();
  return (
    <Dialog title={t("Delete tag")} onClose={onClose} width={420} danger>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          onConfirm();
        }}
      >
        <p className="text-sm text-secondary">
          {hostCount === 0
            ? t("Delete the tag {name}? No host uses it.", { name: tag.name })
            : tn(
                hostCount,
                "{name} is on one host. Deleting it takes the tag off that host. The host stays.",
                "{name} is on {count} hosts. Deleting it takes the tag off all of them. The hosts stay.",
                { name: tag.name },
              )}
        </p>
        <div className="flex justify-end gap-2.5">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-danger" data-autofocus>
            {hostCount === 0
              ? t("Delete tag")
              : tn(hostCount, "Remove from one host and delete", "Remove from {count} hosts and delete")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** Renaming onto a name that is already taken: merge the two, after asking. */
export function MergeDialog({
  kind,
  from,
  into,
  hostCount,
  onConfirm,
  onClose,
}: {
  kind: "group" | "tag";
  from: string;
  into: string;
  /** Hosts in the group, or carrying the tag, being merged away. */
  hostCount: number;
  onConfirm: () => void;
  onClose: () => void;
}): ReactNode {
  const t = useT();
  // Whole sentences per kind, so a translation never has to fit "group" or
  // "tag" into someone else's grammar.
  const body =
    kind === "group"
      ? tn(
          hostCount,
          "A group called {into} already exists. Merge {from} into it? Its one host moves to {into} and {from} goes away.",
          "A group called {into} already exists. Merge {from} into it? Its {count} hosts move to {into} and {from} goes away.",
          { from, into },
        )
      : tn(
          hostCount,
          "A tag called {into} already exists. Merge {from} into it? The one host tagged {from} gets {into} instead, and {from} goes away.",
          "A tag called {into} already exists. Merge {from} into it? The {count} hosts tagged {from} get {into} instead, and {from} goes away.",
          { from, into },
        );
  return (
    <Dialog title={kind === "group" ? t("Merge groups") : t("Merge tags")} onClose={onClose} width={440}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          onConfirm();
        }}
      >
        <p className="text-sm text-secondary">{body}</p>
        <div className="flex justify-end gap-2.5">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-primary" data-autofocus>
            {t("Merge")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
