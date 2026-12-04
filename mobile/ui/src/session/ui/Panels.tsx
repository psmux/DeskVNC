/** The sheets the toolbar opens: touch mode, picture quality, clipboard and connection details. */
import { useState } from "react";
import type { BoundaryRoute, Quality, SessionStats } from "../../api/contract";
import type { TouchMode } from "../input/gestures";
import { LEVEL_WORDS, formatSpeed, qualityLevel, routeWords } from "../status";
import { POINTER_STYLES, type PointerStyle } from "../pointerStyle";
import { SCREEN_FITS, type ScreenFit } from "../screenFit";
import { FULL_SCREENS, KEY_BAR_SHOWS, type FullScreen, type KeyBarShow } from "../chrome";
import { ModePicture } from "./art";
import { PointerArt } from "./PointerArt";
import { ScreenFitArt } from "./ScreenFitArt";
import { Sheet } from "./Sheet";
import { READ_FAILED, WRITE_FAILED, clipboardMessage, readClipboard, writeClipboard } from "../../lib/clipboard";
import { IconClipboard, IconCopy, IconPaste, IconQuality, IconSend, IconTouch, IconWifi } from "./icons";

export function ModeSheet({
  mode,
  pointer,
  screenFit,
  fullScreen,
  keyBar,
  onPick,
  onPointer,
  onScreenFit,
  onFullScreen,
  onKeyBar,
  onClose,
  onShowTips,
}: {
  mode: TouchMode;
  pointer: PointerStyle;
  screenFit: ScreenFit;
  fullScreen: FullScreen;
  keyBar: KeyBarShow;
  onPick(m: TouchMode): void;
  onPointer(p: PointerStyle): void;
  onScreenFit(f: ScreenFit): void;
  onFullScreen(f: FullScreen): void;
  onKeyBar(k: KeyBarShow): void;
  onClose(): void;
  onShowTips(): void;
}) {
  const cards: { m: TouchMode; title: string; text: string }[] = [
    { m: "trackpad", title: "Trackpad", text: "Slide a finger to move the pointer, tap to click. Best for small things." },
    { m: "direct", title: "Touch", text: "Tap right where you want to click, like on a phone." },
  ];
  return (
    <Sheet title="Touch and screen" icon={<IconTouch />} onClose={onClose}>
      <div className="dv-s-cards two">
        {cards.map((c) => (
          <button
            key={c.m}
            type="button"
            className={`dv-s-card${mode === c.m ? " is-on" : ""}`}
            aria-pressed={mode === c.m}
            onClick={() => onPick(c.m)}
          >
            <ModePicture mode={c.m} />
            <strong>{c.title}</strong>
            <span>{c.text}</span>
          </button>
        ))}
      </div>
      {mode === "trackpad" ? (
        <>
          <p className="dv-s-subhead">Pointer</p>
          <div className="dv-s-cards four pointers" role="radiogroup" aria-label="Pointer">
            {POINTER_STYLES.map((p) => (
              <button
                key={p.value}
                type="button"
                role="radio"
                className={`dv-s-card small${pointer === p.value ? " is-on" : ""}`}
                aria-checked={pointer === p.value}
                onClick={() => onPointer(p.value)}
              >
                <PointerArt style={p.value} />
                <strong>{p.label}</strong>
              </button>
            ))}
          </div>
        </>
      ) : null}
      <p className="dv-s-subhead">Screen fit</p>
      <div className="dv-s-cards four pointers" role="radiogroup" aria-label="Screen fit">
        {SCREEN_FITS.map((f) => (
          <button
            key={f.value}
            type="button"
            role="radio"
            className={`dv-s-card small${screenFit === f.value ? " is-on" : ""}`}
            aria-checked={screenFit === f.value}
            onClick={() => onScreenFit(f.value)}
          >
            <ScreenFitArt fit={f.value} />
            <strong>{f.label}</strong>
          </button>
        ))}
      </div>
      <p className="dv-s-note">{SCREEN_FITS.find((f) => f.value === screenFit)?.text}. Pinch to zoom from any of them.</p>
      <p className="dv-s-subhead">Full screen</p>
      <Choice label="Full screen" options={FULL_SCREENS} value={fullScreen} onPick={onFullScreen} />
      <p className="dv-s-note">{FULL_SCREENS.find((f) => f.value === fullScreen)?.text}.</p>
      <p className="dv-s-subhead">Extra keys</p>
      <Choice label="Extra keys" options={KEY_BAR_SHOWS} value={keyBar} onPick={onKeyBar} />
      <p className="dv-s-note">{KEY_BAR_SHOWS.find((k) => k.value === keyBar)?.text}.</p>
      <button type="button" className="dv-s-link" onClick={onShowTips}>
        Show me the gestures
      </button>
    </Sheet>
  );
}

/** A row of three or so words to pick one of. */
function Choice<T extends string>({ label, options, value, onPick }: { label: string; options: { value: T; label: string }[]; value: T; onPick(v: T): void }) {
  return (
    <div className="dv-s-choice" role="radiogroup" aria-label={label}>
      {options.map((o) => (
        <button key={o.value} type="button" role="radio" aria-checked={value === o.value} className={value === o.value ? "is-on" : ""} onClick={() => onPick(o.value)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

const QUALITY_CARDS: { q: Quality; title: string; text: string; bars: number }[] = [
  { q: "auto", title: "Automatic", text: "Adjusts to your connection", bars: 0 },
  { q: "speed", title: "Faster", text: "Smoother on a slow connection", bars: 1 },
  { q: "balanced", title: "Balanced", text: "A good middle ground", bars: 2 },
  { q: "quality", title: "Sharpest", text: "Crisp text, needs good Wi-Fi", bars: 3 },
];

function Bars({ n }: { n: number }) {
  return (
    <svg viewBox="0 0 36 28" className="dv-s-bars" aria-hidden="true">
      {n === 0 ? (
        <path d="M6 20a12 12 0 0 1 24 0M18 20l6-8" fill="none" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
      ) : (
        [0, 1, 2].map((i) => (
          <rect key={i} x={5 + i * 10} y={18 - i * 6} width="7" height={8 + i * 6} rx="2" fill="currentColor" opacity={i < n ? 1 : 0.22} />
        ))
      )}
    </svg>
  );
}

export function QualitySheet({ quality, videoOk, onPick, onClose }: { quality: Quality; videoOk: boolean; onPick(q: Quality): void; onClose(): void }) {
  return (
    <Sheet title="Picture quality" icon={<IconQuality />} onClose={onClose}>
      <div className="dv-s-cards four">
        {QUALITY_CARDS.map((c) => (
          <button key={c.q} type="button" className={`dv-s-card small${quality === c.q ? " is-on" : ""}`} aria-pressed={quality === c.q} onClick={() => onPick(c.q)}>
            <Bars n={c.bars} />
            <strong>{c.title}</strong>
            <span>{c.text}</span>
          </button>
        ))}
      </div>
      {!videoOk ? <p className="dv-s-note">This phone shows still pictures rather than video, so Automatic uses Sharpest.</p> : null}
    </Sheet>
  );
}

export function ClipboardSheet({
  fromComputer,
  onSend,
  onClose,
}: {
  fromComputer: string | null;
  onSend(text: string): void;
  onClose(): void;
}) {
  const [text, setText] = useState("");
  const [copied, setCopied] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const paste = async (): Promise<void> => {
    setProblem(null);
    try {
      const t = await readClipboard();
      if (t) setText(t);
      else setProblem("There is no text on this phone's clipboard. Copy something first.");
    } catch (e) {
      setProblem(clipboardMessage(e, READ_FAILED));
    }
  };
  const copy = async (): Promise<void> => {
    if (!fromComputer) return;
    setProblem(null);
    try {
      await writeClipboard(fromComputer);
      setCopied(true);
    } catch (e) {
      setCopied(false);
      setProblem(clipboardMessage(e, WRITE_FAILED));
    }
  };
  return (
    <Sheet title="Copy and paste" icon={<IconClipboard />} onClose={onClose}>
      <div className="dv-s-form">
        {problem ? (
          <p className="dv-s-note is-problem" role="alert">
            {problem}
          </p>
        ) : null}
        <div className="dv-s-clip-block">
          <h3>Send to the computer</h3>
          <textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="Type or paste text here" rows={3} />
          <div className="dv-s-row">
            <button type="button" className="dv-s-pill" onClick={() => void paste()}>
              <IconPaste size={20} /> Paste from phone
            </button>
            <button type="button" className="dv-s-pill is-primary" disabled={!text} onClick={() => onSend(text)}>
              <IconSend size={20} /> Send
            </button>
          </div>
        </div>
        <div className="dv-s-clip-block">
          <h3>Copied on the computer</h3>
          {fromComputer ? (
            <>
              <p className="dv-s-clip-text">{fromComputer}</p>
              <button type="button" className="dv-s-pill" onClick={() => void copy()}>
                <IconCopy size={20} /> {copied ? "Copied to this phone" : "Copy to this phone"}
              </button>
            </>
          ) : (
            <p className="dv-s-note">Copy something on the computer and it shows up here.</p>
          )}
        </div>
      </div>
    </Sheet>
  );
}

export function StatsSheet({
  stats,
  route = null,
  onClose,
  onQuality,
}: {
  stats: SessionStats | null;
  route?: BoundaryRoute | null;
  onClose(): void;
  onQuality(): void;
}) {
  const level = qualityLevel(stats);
  return (
    <Sheet title={LEVEL_WORDS[level]} icon={<IconWifi />} onClose={onClose}>
      <div className={`dv-s-meter level-${level}`}>
        {[0, 1, 2].map((i) => (
          <span key={i} className={i <= (level === "good" ? 2 : level === "fair" ? 1 : 0) ? "on" : ""} />
        ))}
      </div>
      <dl className="dv-s-stats">
        <div>
          <dt>Reply time</dt>
          <dd>{stats ? `${Math.round(stats.rtt_ms)} ms` : "Measuring"}</dd>
        </div>
        <div>
          <dt>Pictures a second</dt>
          <dd>{stats ? Math.round(stats.fps) : "Measuring"}</dd>
        </div>
        <div>
          <dt>Speed</dt>
          <dd>{stats ? formatSpeed(stats.throughput_bps) : "Measuring"}</dd>
        </div>
        {route ? (
          <div>
            <dt>Route</dt>
            <dd>{routeWords(route)}</dd>
          </div>
        ) : null}
      </dl>
      {level !== "good" ? <p className="dv-s-note">If things feel slow, try the Faster picture quality.</p> : null}
      <button type="button" className="dv-s-big secondary" onClick={onQuality}>
        Change picture quality
      </button>
    </Sheet>
  );
}
