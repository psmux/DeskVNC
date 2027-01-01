/**
 * The floating toolbar. Closed, it is a pill with the computer's name at the
 * top of the screen, which shrinks to a small tab after a few seconds so it
 * covers next to nothing of the computer's screen (session/chrome.ts). A
 * tap on either opens it: a card of big round buttons with a label under
 * each.
 */
import type { ReactNode } from "react";
import type { TouchMode } from "../input/gestures";
import { IconCamera, IconChevronDown, IconChevronUp, IconClipboard, IconDisplay, IconKeyboard, IconKeys, IconPower, IconQuality, IconTouch, IconTrackpad } from "./icons";

export type ToolbarAction = "keyboard" | "mode" | "keys" | "quality" | "display" | "clipboard" | "snapshot" | "disconnect";

function Btn({ icon, label, on, danger, onClick }: { icon: ReactNode; label: string; on?: boolean; danger?: boolean; onClick(): void }) {
  return (
    <button type="button" className={`dv-s-tool${on ? " is-on" : ""}${danger ? " is-danger" : ""}`} aria-pressed={on} onClick={onClick}>
      <span className="dv-s-tool-icon">{icon}</span>
      <span className="dv-s-tool-label">{label}</span>
    </button>
  );
}

export function Toolbar({
  open,
  title,
  mode,
  keyboardOn,
  keysOn,
  hasClipboard,
  hasDisplays,
  quiet,
  onToggle,
  onAction,
}: {
  open: boolean;
  title: string;
  mode: TouchMode;
  keyboardOn: boolean;
  keysOn: boolean;
  hasClipboard: boolean;
  /** The computer has displays to choose from. */
  hasDisplays?: boolean;
  /** Closed and shrunk to the small tab. */
  quiet?: boolean;
  onToggle(): void;
  onAction(a: ToolbarAction): void;
}) {
  return (
    <div className={`dv-s-toolbar${open ? " is-open" : ""}${quiet && !open ? " is-quiet" : ""}`}>
      <button type="button" className="dv-s-handle" onClick={onToggle} aria-expanded={open} aria-label={open ? "Hide the toolbar" : `Show the toolbar for ${title}`}>
        <span className="dv-s-handle-title">{title}</span>
        {open ? <IconChevronUp size={20} /> : <IconChevronDown size={quiet ? 16 : 20} />}
      </button>
      {open ? (
        <div className={`dv-s-tools${hasDisplays ? " eight" : ""}`} role="toolbar" aria-label="Session tools">
          <Btn icon={<IconKeyboard />} label="Keyboard" on={keyboardOn} onClick={() => onAction("keyboard")} />
          <Btn icon={mode === "trackpad" ? <IconTrackpad /> : <IconTouch />} label={mode === "trackpad" ? "Trackpad" : "Touch"} onClick={() => onAction("mode")} />
          <Btn icon={<IconKeys />} label="Keys" on={keysOn} onClick={() => onAction("keys")} />
          <Btn icon={<IconQuality />} label="Quality" onClick={() => onAction("quality")} />
          {hasDisplays ? <Btn icon={<IconDisplay />} label="Display" onClick={() => onAction("display")} /> : null}
          <Btn
            icon={
              <span className="dv-s-badge-wrap">
                <IconClipboard />
                {hasClipboard ? <span className="dv-s-badge-dot" /> : null}
              </span>
            }
            label="Clipboard"
            onClick={() => onAction("clipboard")}
          />
          <Btn icon={<IconCamera />} label="Snapshot" onClick={() => onAction("snapshot")} />
          <Btn icon={<IconPower />} label="Leave" danger onClick={() => onAction("disconnect")} />
        </div>
      ) : null}
    </div>
  );
}
