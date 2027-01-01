/** Which display of a Boundary computer with several to show. */
import type { HostDisplay } from "../../api/contract";
import { displayLabel, displaySize, type Displays } from "../displays";
import { IconDisplay } from "./icons";
import { Sheet } from "./Sheet";

/** How the displays stand next to each other, with one of them filled in. */
function Layout({ list, id }: { list: HostDisplay[]; id: number }) {
  const x0 = Math.min(...list.map((d) => d.x));
  const y0 = Math.min(...list.map((d) => d.y));
  const w = Math.max(...list.map((d) => d.x + d.width)) - x0;
  const h = Math.max(...list.map((d) => d.y + d.height)) - y0;
  const gap = Math.max(w, h) / 50;
  return (
    <svg viewBox={`0 0 ${w} ${h}`} className="dv-s-layout" aria-hidden="true">
      {list.map((d) => (
        <rect
          key={d.id}
          x={d.x - x0 + gap / 2}
          y={d.y - y0 + gap / 2}
          width={Math.max(0, d.width - gap)}
          height={Math.max(0, d.height - gap)}
          rx={gap}
          fill="currentColor"
          opacity={d.id === id ? 1 : 0.22}
        />
      ))}
    </svg>
  );
}

export function DisplaySheet({ displays, onPick, onClose }: { displays: Displays; onPick(id: number): void; onClose(): void }) {
  return (
    <Sheet title="Display" icon={<IconDisplay />} onClose={onClose}>
      <div className="dv-s-cards four" role="radiogroup" aria-label="Display">
        {displays.list.map((d, i) => {
          const on = d.id === displays.shown;
          return (
            <button key={d.id} type="button" role="radio" aria-checked={on} className={`dv-s-card small${on ? " is-on" : ""}`} onClick={() => onPick(d.id)}>
              <Layout list={displays.list} id={d.id} />
              <strong>{displayLabel(i)}</strong>
              <span>{displaySize(d)}</span>
              {d.primary ? <span>Main display</span> : null}
            </button>
          );
        })}
      </div>
    </Sheet>
  );
}
