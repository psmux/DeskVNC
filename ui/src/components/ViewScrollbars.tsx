/**
 * Scrollbars over a remote desktop bigger than its window (issue #139).
 *
 * They track the renderer's pan and drive it: drag the thumb, click the
 * track to page, or turn the wheel over a bar. They sit in strips beside
 * the picture, so they never cover the edge of the remote screen (a
 * taskbar along the bottom, say). Session keeps those strips; `gutters` in
 * lib/scrollView decides when, so that taking a strip, which makes the
 * picture smaller, never flips the bar straight back.
 *
 * Nothing here takes the keyboard focus: a press on a bar is prevented from
 * moving it, so typing keeps going to the remote desktop. The bars listen on
 * themselves, not on the canvas, so the remote never sees a click on one.
 */
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { WebGLRenderer } from "../render/WebGLRenderer";
import {
  type Gutters,
  isScrollable,
  offsetForThumb,
  pageOffset,
  thumbFor,
  wheelToScroll,
  type ScrollAxis,
  type ScrollState,
} from "../lib/scrollView";

/** Bar thickness in CSS pixels. */
export const SCROLLBAR_PX = 12;
const MIN_THUMB_PX = 28;

interface Props {
  renderer: WebGLRenderer | null;
  /** The canvas, for converting CSS pixels to the renderer's device pixels. */
  canvas: HTMLCanvasElement | null;
  /** The strips Session keeps beside the picture. A bar is drawn in its
   *  strip while the strip is kept, even for a moment when nothing scrolls,
   *  so the strip is never an empty band. */
  gutters: Gutters;
}

export function ViewScrollbars({ renderer, canvas, gutters }: Props): ReactNode {
  const [state, setState] = useState<ScrollState | null>(null);

  useEffect(() => {
    if (!renderer) return;
    return renderer.onViewChange(setState);
  }, [renderer]);

  if (!renderer || !state) return null;
  const showX = gutters.x || isScrollable(state.x);
  const showY = gutters.y || isScrollable(state.y);
  if (!showX && !showY) return null;

  return (
    <>
      {showX ? (
        <Bar
          axis="x"
          state={state}
          renderer={renderer}
          canvas={canvas}
          corner={showY}
        />
      ) : null}
      {showY ? (
        <Bar
          axis="y"
          state={state}
          renderer={renderer}
          canvas={canvas}
          corner={showX}
        />
      ) : null}
    </>
  );
}

interface BarProps {
  axis: "x" | "y";
  state: ScrollState;
  renderer: WebGLRenderer;
  canvas: HTMLCanvasElement | null;
  /** The other bar is showing too, so leave the corner square to it. */
  corner: boolean;
}

function Bar({ axis, state, renderer, canvas, corner }: BarProps): ReactNode {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const [trackLen, setTrackLen] = useState(0);
  const drag = useRef<{ pointer: number; grabAt: number } | null>(null);
  const a: ScrollAxis = state[axis];
  const horizontal = axis === "x";

  useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    const measure = (): void => {
      const r = el.getBoundingClientRect();
      setTrackLen(horizontal ? r.width : r.height);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [horizontal]);

  const thumb = thumbFor(a, trackLen, MIN_THUMB_PX);

  const along = (e: { clientX: number; clientY: number }): number => {
    const r = trackRef.current?.getBoundingClientRect();
    if (!r) return 0;
    return horizontal ? e.clientX - r.left : e.clientY - r.top;
  };

  const scrollAxisTo = (offset: number): void => {
    if (horizontal) renderer.scrollTo(offset, null);
    else renderer.scrollTo(null, offset);
  };

  const onPointerDown = (e: React.PointerEvent<HTMLDivElement>): void => {
    // Keep the focus (and so the keyboard) on the remote desktop.
    e.preventDefault();
    e.stopPropagation();
    if (e.button !== 0) return;
    const at = along(e);
    if (at >= thumb.start && at <= thumb.start + thumb.size) {
      drag.current = { pointer: e.pointerId, grabAt: at - thumb.start };
      e.currentTarget.setPointerCapture(e.pointerId);
      return;
    }
    scrollAxisTo(pageOffset(a, at < thumb.start ? "back" : "forward"));
  };

  const onPointerMove = (e: React.PointerEvent<HTMLDivElement>): void => {
    const d = drag.current;
    if (!d || d.pointer !== e.pointerId) return;
    e.preventDefault();
    scrollAxisTo(offsetForThumb(a, trackLen, along(e) - d.grabAt, MIN_THUMB_PX));
  };

  const endDrag = (e: React.PointerEvent<HTMLDivElement>): void => {
    if (drag.current?.pointer === e.pointerId) drag.current = null;
  };

  // React attaches wheel listeners as passive, so the page would scroll as
  // well; a native listener can cancel it.
  useEffect(() => {
    const el = trackRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent): void => {
      e.preventDefault();
      e.stopPropagation();
      const rect = canvas?.getBoundingClientRect();
      const dpr = canvas && rect && rect.width > 0 ? canvas.width / rect.width : window.devicePixelRatio || 1;
      const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? (canvas?.height ?? 800) / dpr : 1;
      const s = renderer.scrollState();
      const { dx, dy } = wheelToScroll(
        s,
        e.deltaX * unit * dpr,
        e.deltaY * unit * dpr,
        horizontal ? "x" : "y",
      );
      renderer.scrollTo(s.x.offset + dx, s.y.offset + dy);
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [renderer, canvas, horizontal]);

  const range = Math.max(0, a.content - a.viewport);
  const style: React.CSSProperties = horizontal
    ? { left: 0, right: corner ? SCROLLBAR_PX : 0, bottom: 0, height: SCROLLBAR_PX }
    : { top: 0, bottom: corner ? SCROLLBAR_PX : 0, right: 0, width: SCROLLBAR_PX };
  const thumbStyle: React.CSSProperties = horizontal
    ? { left: thumb.start, width: thumb.size, top: 2, bottom: 2 }
    : { top: thumb.start, height: thumb.size, left: 2, right: 2 };

  return (
    <div
      ref={trackRef}
      role="scrollbar"
      aria-orientation={horizontal ? "horizontal" : "vertical"}
      aria-label={horizontal ? "Scroll the remote desktop sideways" : "Scroll the remote desktop up and down"}
      aria-valuemin={0}
      aria-valuemax={Math.round(range)}
      aria-valuenow={Math.round(a.offset)}
      data-scrollbar={axis}
      className="view-scrollbar absolute z-10 select-none"
      style={style}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div className="view-scrollbar-thumb absolute rounded-full" style={thumbStyle} />
    </div>
  );
}
