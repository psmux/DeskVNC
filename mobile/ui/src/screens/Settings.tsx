/**
 * Settings: how the app looks, how touch works on a remote screen, picture
 * quality, haptics, and the small print.
 */
import { useState, type ReactNode } from "react";
import type { Quality } from "../api/contract";
import { IconChevron, IconExternal, IconPlay, IconPlus } from "../art/Icons";
import { SceneTouchMode } from "../art/Scenes";
import { Segmented, Toggle } from "../components/Field";
import { Sheet } from "../components/Sheet";
import { haptic } from "../lib/haptics";
import { setPrefs, usePrefs, type ThemeChoice, type TouchMode } from "../lib/prefs";
import { POINTER_STYLES, sanitizePointerStyle, type PointerStyle } from "../session/pointerStyle";
import { SCREEN_FITS, sanitizeScreenFit, type ScreenFit } from "../session/screenFit";
import { ScreenFitArt } from "../session/ui/ScreenFitArt";
import { FULL_SCREENS, KEY_BAR_SHOWS, sanitizeFullScreen, sanitizeKeyBar, type FullScreen, type KeyBarShow } from "../session/chrome";
import { PointerArt } from "../session/ui/PointerArt";
import { NameSheet } from "./Help";
import { ScreenHeader, ScreenScroll } from "./layout";

export const PRIVACY_URL = "https://deskvnc.ripeflow.com/privacy";
export const APP_VERSION = "1.0.0";

const LICENCES: { name: string; licence: string }[] = [
  { name: "React and React DOM", licence: "MIT" },
  { name: "Motion", licence: "MIT" },
  { name: "Tauri", licence: "MIT or Apache 2.0" },
  { name: "Tailwind CSS", licence: "MIT" },
  { name: "Vite", licence: "MIT" },
  { name: "DeskVNC protocol crates", licence: "See the DeskVNC repository" },
];

function Group({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="mb-6">
      <h2 className="mb-2 px-2 text-caption font-semibold uppercase tracking-[0.06em] text-ink-faint">{title}</h2>
      <div className="overflow-hidden rounded-[14px] border border-line bg-surface">{children}</div>
    </section>
  );
}

function Row({ icon, title, detail, trailing, onClick }: { icon: ReactNode; title: string; detail?: string; trailing?: ReactNode; onClick?: () => void }) {
  const inner = (
    <>
      <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-[9px] text-accent">{icon}</span>
      <span className="min-w-0 flex-1">
        <span className="block text-body">{title}</span>
        {detail && <span className="block text-footnote text-ink-dim">{detail}</span>}
      </span>
      {trailing}
    </>
  );
  const cls = "flex min-h-[3.75rem] w-full items-center gap-3 border-b border-line px-4 py-2.5 text-left last:border-b-0";
  return onClick ? (
    <button
      type="button"
      className={`${cls} active:bg-surface-2`}
      onClick={() => {
        haptic("tap");
        onClick();
      }}
    >
      {inner}
    </button>
  ) : (
    <div className={cls}>{inner}</div>
  );
}

/** A row's icon tile: the accent line icon on the inset gray, like the desktop sidebar. */
function Swatch({ children }: { children: ReactNode }) {
  return (
    <span className="flex h-10 w-10 items-center justify-center rounded-[10px] bg-surface-2 text-accent">
      {children}
    </span>
  );
}

function ThemeArt({ mode }: { mode: ThemeChoice }) {
  const light = (
    <g>
      <rect x="2" y="2" width="36" height="26" rx="4" fill="#f4f5f7" stroke="#c9ced6" strokeWidth={1.5} />
      <rect x="7" y="8" width="16" height="4" rx="1.5" fill="#2f6fe4" />
      <rect x="7" y="16" width="24" height="3" rx="1.5" fill="#c9ced6" />
    </g>
  );
  const dark = (
    <g>
      <rect x="2" y="2" width="36" height="26" rx="4" fill="#1a1d24" stroke="#3a404b" strokeWidth={1.5} />
      <rect x="7" y="8" width="16" height="4" rx="1.5" fill="#5b95f5" />
      <rect x="7" y="16" width="24" height="3" rx="1.5" fill="#3a404b" />
    </g>
  );
  return (
    <svg viewBox="0 0 40 30" width="48" height="36" aria-hidden>
      {mode === "light" && light}
      {mode === "dark" && dark}
      {mode === "system" && (
        <>
          <defs>
            <clipPath id="half">
              <path d="M0 0H40L0 30Z" />
            </clipPath>
          </defs>
          {dark}
          <g clipPath="url(#half)">{light}</g>
        </>
      )}
    </svg>
  );
}

function open(url: string) {
  window.open(url, "_blank", "noopener");
}

export function Settings({ onShowWelcome }: { onShowWelcome: () => void }) {
  const prefs = usePrefs();
  const [licences, setLicences] = useState(false);
  const [naming, setNaming] = useState(false);

  return (
    <ScreenScroll>
      <ScreenHeader title="Settings" />
      <div className="mx-auto max-w-2xl px-4 pb-8 pt-3 tab:px-8">
        <Group title="Looks">
          <div className="p-3">
            <Segmented<ThemeChoice>
              label="Theme"
              value={prefs.theme}
              onChange={(theme) => setPrefs({ theme })}
              options={[
                { value: "system", label: "Automatic", art: <ThemeArt mode="system" /> },
                { value: "light", label: "Light", art: <ThemeArt mode="light" /> },
                { value: "dark", label: "Dark", art: <ThemeArt mode="dark" /> },
              ]}
            />
          </div>
        </Group>

        <Group title="Touching the remote screen">
          <div className="grid grid-cols-2 gap-3 p-3" role="radiogroup" aria-label="Touch mode">
            {(
              [
                { value: "trackpad", title: "Trackpad", text: "Slide to move a pointer, tap to click. Precise." },
                { value: "direct", title: "Direct touch", text: "Tap right where you want to click. Quick." },
              ] as { value: TouchMode; title: string; text: string }[]
            ).map((o) => {
              const on = prefs.touchMode === o.value;
              return (
                <button
                  key={o.value}
                  type="button"
                  role="radio"
                  aria-checked={on}
                  onClick={() => {
                    haptic("select");
                    setPrefs({ touchMode: o.value });
                  }}
                  className={`flex flex-col items-center rounded-[10px] border-2 p-3 text-center transition-colors ${on ? "border-accent bg-accent-soft" : "border-line bg-surface-2"}`}
                >
                  <SceneTouchMode mode={o.value} className="h-20" />
                  <span className="mt-1 text-subhead font-semibold">{o.title}</span>
                  <span className="mt-0.5 text-footnote text-ink-dim">{o.text}</span>
                </button>
              );
            })}
          </div>
          <div className="border-t border-line p-3">
            <p className="mb-2 px-1 font-semibold">Picture</p>
            <Segmented<Quality>
              label="Picture quality"
              value={prefs.quality}
              onChange={(quality) => setPrefs({ quality })}
              options={[
                { value: "auto", label: "Automatic" },
                { value: "speed", label: "Faster" },
                { value: "balanced", label: "Balanced" },
                { value: "quality", label: "Sharper" },
              ]}
            />
            <p className="mt-2 px-1 text-footnote text-ink-dim">Automatic picks for you. Faster helps on a weak connection.</p>
          </div>
          <div className="border-t border-line p-3">
            <p className="mb-2 px-1 font-semibold">Pointer</p>
            <Segmented<PointerStyle>
              label="Pointer"
              value={sanitizePointerStyle(prefs.pointerStyle)}
              onChange={(pointerStyle) => setPrefs({ pointerStyle })}
              options={POINTER_STYLES.map((s) => ({ value: s.value, label: s.label, art: <PointerArt style={s.value} /> }))}
            />
            <p className="mt-2 px-1 text-footnote text-ink-dim">What marks the pointer in trackpad mode. None leaves just the arrow.</p>
          </div>
          <div className="border-t border-line p-3">
            <p className="mb-2 px-1 font-semibold">Screen fit</p>
            <Segmented<ScreenFit>
              label="Screen fit"
              value={sanitizeScreenFit(prefs.screenFit)}
              onChange={(screenFit) => setPrefs({ screenFit })}
              options={SCREEN_FITS.map((f) => ({ value: f.value, label: f.label, art: <ScreenFitArt fit={f.value} /> }))}
            />
            <p className="mt-2 px-1 text-footnote text-ink-dim">
              {SCREEN_FITS.find((f) => f.value === sanitizeScreenFit(prefs.screenFit))?.text}. You can change it during a session too, and pinch to zoom from any of them.
            </p>
          </div>
          <div className="border-t border-line p-3">
            <p className="mb-2 px-1 font-semibold">Full screen</p>
            <Segmented<FullScreen>
              label="Full screen"
              value={sanitizeFullScreen(prefs.fullScreen)}
              onChange={(fullScreen) => setPrefs({ fullScreen })}
              options={FULL_SCREENS.map((f) => ({ value: f.value, label: f.label }))}
            />
            <p className="mt-2 px-1 text-footnote text-ink-dim">{FULL_SCREENS.find((f) => f.value === sanitizeFullScreen(prefs.fullScreen))?.text}.</p>
          </div>
          <div className="border-t border-line p-3">
            <p className="mb-2 px-1 font-semibold">Extra keys</p>
            <Segmented<KeyBarShow>
              label="Extra keys"
              value={sanitizeKeyBar(prefs.keyBar)}
              onChange={(keyBar) => setPrefs({ keyBar })}
              options={KEY_BAR_SHOWS.map((k) => ({ value: k.value, label: k.label }))}
            />
            <p className="mt-2 px-1 text-footnote text-ink-dim">{KEY_BAR_SHOWS.find((k) => k.value === sanitizeKeyBar(prefs.keyBar))?.text}.</p>
          </div>
        </Group>

        <Group title="Feel">
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" aria-hidden>
                  <rect x="8" y="4" width="8" height="16" rx="2" />
                  <path d="M4 9v6M20 9v6" />
                </svg>
              </Swatch>
            }
            title="Vibrate on taps"
            detail="A small buzz when you press things"
            trailing={<Toggle on={prefs.haptics} onChange={(haptics) => setPrefs({ haptics })} label="Vibrate on taps" />}
          />
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                  <rect x="2.5" y="6" width="19" height="12" rx="2.5" />
                  <path d="M6 10h.01M9.5 10h.01M13 10h.01M16.5 10h.01M6.5 14h11" />
                </svg>
              </Swatch>
            }
            title="Keyboard button"
            detail="A round button on the computer's screen that brings up the keyboard. Drag it where you like"
            trailing={<Toggle on={prefs.keyButton} onChange={(keyButton) => setPrefs({ keyButton })} label="Keyboard button" />}
          />
          <Row
            icon={
              <Swatch>
                <IconPlus size={20} />
              </Swatch>
            }
            title="Save computers I connect to"
            detail="Adds each new one to Your computers once it connects"
            trailing={<Toggle on={prefs.autoSave} onChange={(autoSave) => setPrefs({ autoSave })} label="Save computers I connect to" />}
          />
          <Row
            icon={
              <Swatch>
                <IconPlay size={18} />
              </Swatch>
            }
            title="Show the demo computer"
            detail="A pretend desktop to practise on"
            trailing={<Toggle on={prefs.showDemo} onChange={(showDemo) => setPrefs({ showDemo })} label="Show the demo computer" />}
          />
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" aria-hidden>
                  <circle cx="12" cy="8.5" r="3.5" />
                  <path d="M5 20a7 6 0 0 1 14 0" />
                </svg>
              </Swatch>
            }
            title="Your name when helping"
            detail={prefs.helperName || "Asked the first time you help someone"}
            trailing={<IconChevron className="text-ink-dim" />}
            onClick={() => setNaming(true)}
          />
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                  <rect x="4" y="5" width="16" height="12" rx="2" />
                  <path d="M9 21h6" />
                  <path d="M10 9l4 2-4 2Z" fill="currentColor" />
                </svg>
              </Swatch>
            }
            title="Show the welcome again"
            trailing={<IconChevron className="text-ink-dim" />}
            onClick={onShowWelcome}
          />
        </Group>

        <Group title="Network">
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                  <circle cx="5" cy="12" r="2.5" />
                  <circle cx="19" cy="12" r="2.5" />
                  <path d="M7.5 12h9" />
                </svg>
              </Swatch>
            }
            title="Never use relays"
            detail="Boundary connects only straight to the computer, on your network or VPN. A computer saved only by its ID needs one direct connection first."
            trailing={<Toggle on={prefs.neverRelay} onChange={(neverRelay) => setPrefs({ neverRelay })} label="Never use relays" />}
          />
        </Group>

        <Group title="About">
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 32 32" width="26" height="26" aria-hidden>
                  <rect x="4" y="6" width="24" height="16" rx="3" fill="none" stroke="currentColor" strokeWidth={2.4} />
                  <path d="M12 27h8M16 22v5" stroke="currentColor" strokeWidth={2.4} strokeLinecap="round" />
                </svg>
              </Swatch>
            }
            title="DeskVNC"
            detail={`Version ${APP_VERSION}. Open source.`}
          />
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                  <path d="M12 3l7 3v5c0 5-3 8.5-7 10-4-1.5-7-5-7-10V6Z" />
                  <path d="M9 12l2 2 4-4" />
                </svg>
              </Swatch>
            }
            title="Privacy policy"
            detail="What the app keeps, and where"
            trailing={<IconExternal className="text-ink-dim" />}
            onClick={() => open(PRIVACY_URL)}
          />
          <Row
            icon={
              <Swatch>
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" strokeWidth={2.2} strokeLinecap="round" strokeLinejoin="round" aria-hidden>
                  <path d="M6 3h9l4 4v14H6Z" />
                  <path d="M9 12h7M9 16h5" />
                </svg>
              </Swatch>
            }
            title="Open source licences"
            trailing={<IconChevron className="text-ink-dim" />}
            onClick={() => setLicences(true)}
          />
        </Group>
      </div>

      <NameSheet
        open={naming}
        initial={prefs.helperName}
        onClose={() => setNaming(false)}
        onSave={(helperName) => {
          setPrefs({ helperName });
          setNaming(false);
        }}
      />
      <Sheet open={licences} onClose={() => setLicences(false)} title="Open source licences" subtitle="DeskVNC is built on the work of these projects. Thank you.">
        <ul className="divide-y divide-line rounded-[10px] bg-surface-2">
          {LICENCES.map((l) => (
            <li key={l.name} className="flex min-h-14 items-center justify-between gap-3 px-4 py-2">
              <span className="font-semibold">{l.name}</span>
              <span className="text-right text-footnote text-ink-dim">{l.licence}</span>
            </li>
          ))}
        </ul>
      </Sheet>
    </ScreenScroll>
  );
}
