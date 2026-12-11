/** Preferences: sidebar-tabbed, every setting with a one-line description (PRD/11 §3.4). */
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { useSettings, type LocalCursor, type ThemeChoice } from "../state/SettingsContext";
import { useSessions } from "../state/SessionsContext";
import { ALLOW_MULTIPLE_SESSIONS_KEY, openExternal, safeInvoke, safeListen } from "../lib/tauri";
import {
  CREDENTIAL_STORE_LOCKED,
  credentialStatus,
  describeCredentialStore,
  type CredentialStatus,
} from "../lib/credentialStore";
import { CREDENTIALS_UNLOCKED, OPEN_CREDENTIAL_UNLOCK } from "../components/CredentialUnlock";
import { SavedCredentialsSection } from "../components/SavedCredentials";
import { PasswordManagers } from "../components/PasswordSource";
import { claimEscape, useModalLayer } from "../components/primitives";
import {
  PREF_CLIPBOARD_AUTO,
  PREF_CLIPBOARD_ON_FOCUS,
  PREF_CLIPBOARD_ON_PASTE,
  PREF_EDGE_PAN,
  PREF_SCROLLBARS,
  PREF_FORWARD_INSERTED_TEXT,
  PREF_TYPE_LOCAL_PASTE,
  PREF_COMPACT_AGENT_ROW,
  PREF_HIDE_AGENT_STATUS,
  PREF_HIDE_TOOLBAR,
  PREF_FULLSCREEN_SHOW_CHROME,
  PREF_BOUNDARY_SOUND,
  PREF_MATCH_LOCAL_LAYOUT,
  PREF_NATURAL_SCROLL,
  PREF_ZOOM_LOCKED,
  PREF_ASK_BEFORE_SCAN,
  PREF_MDNS,
  readBoolPref,
  writeBoolPref,
} from "../lib/prefs";
import { useAgentActivity } from "../state/AgentActivityContext";
import { planeStatusLine } from "../lib/agentActivity";
import { readViewDefaults, writeViewDefaults, type ViewPrefs } from "../lib/viewPrefs";
import type { QualityPreset, ScalingMode } from "../lib/types";
import type { RdpResolution } from "../lib/rdp";
import { RDP_FIXED_SIZES } from "../lib/rdp";
import {
  decodeResolution,
  encodeResolution,
  RDP_DEFAULT_KEYS,
  setRdpDefault,
} from "../lib/rdpDefaults";
import { classNames } from "../lib/util";
import { IconX } from "../components/icons";
import { LANGUAGES, formatDate, useT, type LanguagePreference } from "../i18n";
import {
  AUTO_CHECK_KEY,
  checkForUpdates,
  headline,
  onUpdateStatus,
  readUpdateStatus,
  releasePage,
  type UpdateStatus,
} from "../lib/updates";
import { chooseLanguage, readLanguageState } from "../i18n/preference";

const TABS = [
  "General", "Appearance", "Connections", "Session", "Input", "Clipboard", "Files", "Security", "Network", "Updates", "Agents",
] as const;
export type Tab = (typeof TABS)[number];

/**
 * Tabs that only exist when there is something behind them.
 *
 * "Agents" is the only one, and it is here rather than always on because
 * `AGENT_BRIEF` D2 means an install with the plane switched off has to look
 * exactly as it did before the feature was written, Preferences included. The
 * way in with the plane off is the AI Agents button in the library sidebar,
 * which exists in both states on purpose.
 */
function tabsFor(planeOn: boolean): readonly Tab[] {
  return planeOn ? TABS : TABS.filter((t) => t !== "Agents");
}

/**
 * localStorage-backed preference (until the backend settings store lands).
 *
 * Storage goes through `lib/prefs`, which is also what the code acting on
 * these preferences reads. Anything that writes a key here by hand is a
 * preference nothing can consult.
 */
function usePref(key: string, initial: boolean): [boolean, (v: boolean) => void] {
  const [v, setV] = useState<boolean>(() => readBoolPref(key, initial));
  useEffect(() => {
    writeBoolPref(key, v);
  }, [key, v]);
  return [v, setV];
}


/**
 * The starting point for a computer nothing has been adjusted on.
 *
 * These are not live settings: changing one here reaches the computers you
 * have never touched these options on, and leaves alone the ones you have,
 * because a choice made while looking at a particular desktop is about that
 * desktop. See `lib/viewPrefs`.
 */
function useViewDefaults(): [ViewPrefs, (patch: Partial<ViewPrefs>) => void] {
  const [value, setValue] = useState<ViewPrefs>(readViewDefaults);
  const set = useCallback((patch: Partial<ViewPrefs>) => {
    setValue(writeViewDefaults(patch));
  }, []);
  return [value, set];
}

/**
 * A preference that lives in the Rust store rather than localStorage, because
 * the backend has to consult it while building a connection (the webview is
 * not involved at that point).
 */
function useAppSetting(key: string, initial: boolean): [boolean, (v: boolean) => void] {
  const [v, setV] = useState<boolean>(initial);
  useEffect(() => {
    let cancelled = false;
    void safeInvoke<string | null>("get_app_setting", { key }, null).then((raw) => {
      if (!cancelled && raw !== null && raw !== undefined) setV(raw !== "false");
    });
    return () => {
      cancelled = true;
    };
  }, [key]);
  const set = useCallback(
    (next: boolean) => {
      setV(next);
      void safeInvoke("set_app_setting", { key, value: next ? "true" : "false" }, null);
    },
    [key],
  );
  return [v, set];
}

/**
 * The interface language: a language, or whatever the system is set to.
 *
 * Saved in the Rust store (see `i18n/preference`), which rebuilds the native
 * menus and tells every open window, so nothing here has to.
 */
function LanguageSetting(): ReactNode {
  const t = useT();
  const [preference, setPreference] = useState<LanguagePreference>("system");
  useEffect(() => {
    let cancelled = false;
    void readLanguageState().then((state) => {
      if (!cancelled) setPreference(state.preference);
    });
    return () => {
      cancelled = true;
    };
  }, []);
  const options: [LanguagePreference, string][] = [
    ["system", t("Follow System")],
    ...LANGUAGES.map((l): [LanguagePreference, string] => [l.code, l.name]),
  ];
  return (
    <Choice<LanguagePreference>
      label={t("Language")}
      description={t("Follow System uses the language your computer is set to. Anything not translated yet is shown in English.")}
      value={preference}
      options={options}
      onChange={(next) => {
        setPreference(next);
        void chooseLanguage(next).then((state) => setPreference(state.preference));
      }}
    />
  );
}

/**
 * The resolution a new Remote Desktop host starts with.
 *
 * `useAppSetting` only carries booleans and this is a choice of several, so it
 * gets its own reader. It writes through the in-memory cache as well as the
 * store, so a host added straight after changing this picks it up without a
 * restart.
 */
function useRdpResolutionDefault(): [RdpResolution, (v: RdpResolution) => void] {
  const [v, setV] = useState<RdpResolution>({ mode: "follow-window" });
  useEffect(() => {
    let cancelled = false;
    void safeInvoke<string | null>(
      "get_app_setting",
      { key: RDP_DEFAULT_KEYS.resolution },
      null,
    ).then((raw) => {
      const parsed = decodeResolution(raw);
      if (!cancelled && parsed) setV(parsed);
    });
    return () => {
      cancelled = true;
    };
  }, []);
  const set = useCallback((next: RdpResolution) => {
    setV(next);
    setRdpDefault("resolution", next);
    void safeInvoke(
      "set_app_setting",
      { key: RDP_DEFAULT_KEYS.resolution, value: encodeResolution(next) },
      null,
    );
  }, []);
  return [v, set];
}

export function Preferences({
  onClose,
  initialTab = "General",
  checkForUpdates = false,
}: {
  onClose: () => void;
  initialTab?: Tab;
  /** Start a check as the Updates tab opens (Check for Updates in the menu). */
  checkForUpdates?: boolean;
}): ReactNode {
  const t = useT();
  const [tab, setTab] = useState<Tab>(initialTab);
  useEffect(() => setTab(initialTab), [initialTab]);
  const { settings, update } = useSettings();
  // The same toggle as the Library header, one source of truth, and flipping
  // it here broadcasts to session windows exactly the same way.
  const { livePreviews, setLivePreviews } = useSessions();
  const [credStatus, setCredStatus] = useState<CredentialStatus | null>(null);

  const [confirmDisconnect, setConfirmDisconnect] = usePref("confirmDisconnect", true);
  const [reconnectForever, setReconnectForever] = usePref("reconnectForever", true);
  const [wolDuringRetry, setWolDuringRetry] = usePref("wolDuringRetry", false);
  const [captureThumbs, setCaptureThumbs] = usePref("captureThumbs", true);
  const [naturalScroll, setNaturalScroll] = usePref(PREF_NATURAL_SCROLL, true);
  const [matchLocalLayout, setMatchLocalLayout] = usePref(PREF_MATCH_LOCAL_LAYOUT, false);
  // Store-backed (not localStorage): Rust reads these at connect time.
  const [losslessRefresh, setLosslessRefresh] = useAppSetting("lossless_refresh", true);
  const [deepNames, setDeepNames] = useAppSetting("probe_other_services", true);
  const [probeRdp, setProbeRdp] = useAppSetting("probe_rdp", true);
  const [neverRelay, setNeverRelay] = useAppSetting("boundary_never_relay", false);
  // Defaults for NEW Remote Desktop hosts. They live in the Rust key-value
  // table rather than the webview so the connect path can read them later
  // without a round trip through JS.
  const [rdpMultiMonitor, setRdpMultiMonitor] = useAppSetting("rdp_default_multi_monitor", false);
  const [rdpResolution, setRdpResolution] = useRdpResolutionDefault();
  const [rdpAudio, setRdpAudio] = useAppSetting("rdp_default_audio", true);
  const [rdpClipboard, setRdpClipboard] = useAppSetting("rdp_default_redirect_clipboard", true);
  const [multipleSessions, setMultipleSessions] = useAppSetting(ALLOW_MULTIPLE_SESSIONS_KEY, false);
  const [clipboardAuto, setClipboardAuto] = usePref(PREF_CLIPBOARD_AUTO, true);
  const [clipboardOnFocus, setClipboardOnFocus] = usePref(PREF_CLIPBOARD_ON_FOCUS, true);
  const [clipboardOnPaste, setClipboardOnPaste] = usePref(PREF_CLIPBOARD_ON_PASTE, true);
  const [forwardInsertedText, setForwardInsertedText] = usePref(PREF_FORWARD_INSERTED_TEXT, true);
  const [typeLocalPaste, setTypeLocalPaste] = usePref(PREF_TYPE_LOCAL_PASTE, true);
  const [confirmFileOverwrite, setConfirmFileOverwrite] = usePref("confirmFileOverwrite", true);
  const [strictTofu, setStrictTofu] = usePref("strictTofu", true);
  const [mdnsEnabled, setMdnsEnabled] = usePref(PREF_MDNS, true);
  const [askBeforeScan, setAskBeforeScan] = usePref(PREF_ASK_BEFORE_SCAN, true);
  const [hideToolbar, setHideToolbar] = usePref(PREF_HIDE_TOOLBAR, false);
  const [fullscreenChrome, setFullscreenChrome] = usePref(PREF_FULLSCREEN_SHOW_CHROME, false);
  const [boundarySoundDefault, setBoundarySoundDefault] = usePref(PREF_BOUNDARY_SOUND, false);
  const [zoomLocked, setZoomLocked] = usePref(PREF_ZOOM_LOCKED, false);
  const [edgePan, setEdgePan] = usePref(PREF_EDGE_PAN, true);
  const [scrollbars, setScrollbars] = usePref(PREF_SCROLLBARS, true);
  const [hideAgentStatus, setHideAgentStatus] = usePref(PREF_HIDE_AGENT_STATUS, false);
  const [compactAgentRow, setCompactAgentRow] = usePref(PREF_COMPACT_AGENT_ROW, true);
  const [viewDefaults, setViewDefaults] = useViewDefaults();
  // The plane, read for two things only: whether the Agents tab exists at all,
  // and the live line the toggle below is about.
  const { plane } = useAgentActivity();
  const tabs = tabsFor(plane.on);
  // The tab names are compared in code, so they stay English and are only
  // translated where they are drawn.
  const tabLabel: Record<Tab, string> = {
    General: t("General"),
    Appearance: t("Appearance"),
    Connections: t("Connections"),
    Session: t("Session"),
    Input: t("Input"),
    Clipboard: t("Clipboard"),
    Files: t("Files"),
    Security: t("Security"),
    Network: t("Network"),
    Updates: t("Updates"),
    Agents: t("Agents"),
  };
  const themeLabel: Record<ThemeChoice, string> = {
    system: t("Follow System"),
    light: t("Light"),
    dark: t("Dark"),
  };

  useEffect(() => {
    const read = (): void => void credentialStatus().then(setCredStatus);
    read();
    window.addEventListener(CREDENTIALS_UNLOCKED, read);
    // A save that found the keychain refusing writes moves the store to the
    // encrypted file, so what this tab says is read again.
    const unlisten = safeListen(CREDENTIAL_STORE_LOCKED, read);
    return () => {
      window.removeEventListener(CREDENTIALS_UNLOCKED, read);
      void unlisten.then((stop) => stop());
    };
  }, []);

  // Somebody reading this tab while the plane is switched off from elsewhere
  // would be left looking at a section that is no longer listed.
  useEffect(() => {
    if (!plane.on && tab === "Agents") setTab("General");
  }, [plane.on, tab]);

  // Escape closes, like every other modal in the app (the X was the only way out).
  //
  // On the same stack as the dialogs, so that an Escape goes to whichever is
  // on top. The Add password manager dialog opens over this, and off the
  // stack one Escape closed that dialog and Preferences with it.
  const onTop = useModalLayer(true);
  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape" && onTop() && claimEscape(e)) {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose, onTop]);

  return (
    <div
      className="fade-in fixed inset-0 z-40 flex items-center justify-center bg-scrim"
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={t("Preferences")}
        className="flex h-[560px] w-[760px] max-w-[calc(100vw-32px)] overflow-hidden rounded-lg border border-subtle bg-surface shadow-(--shadow-pop)"
      >
        <nav className="w-44 shrink-0 space-y-0.5 border-r border-subtle bg-inset/40 p-2.5" aria-label={t("Preference sections")}>
          {tabs.map((name) => (
            <button
              key={name}
              type="button"
              aria-current={tab === name ? "true" : undefined}
              className={classNames(
                "block w-full rounded-sm px-2.5 py-1.5 text-left text-sm",
                tab === name ? "bg-accent/15 font-medium text-primary" : "text-secondary hover:bg-inset",
              )}
              onClick={() => setTab(name)}
            >
              {tabLabel[name]}
            </button>
          ))}
        </nav>
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="flex items-center justify-between border-b border-subtle px-5 py-3">
            <h2 className="text-base font-semibold text-primary">{tabLabel[tab]}</h2>
            <button type="button" aria-label={t("Close preferences")} className="rounded-sm p-1 text-tertiary hover:text-primary" onClick={onClose}>
              <IconX size={16} />
            </button>
          </div>
          <div className="flex-1 space-y-5 overflow-y-auto p-5">
            {tab === "General" ? (
              <>
                <LanguageSetting />
                <Toggle
                  label={t("Confirm before disconnecting")}
                  description={t("Ask before ending a session from the toolbar")}
                  value={confirmDisconnect}
                  onChange={setConfirmDisconnect}
                />
                <Toggle
                  label={t("Capture thumbnails")}
                  description={t("Save a small screenshot of each host after connecting, for the library grid")}
                  value={captureThumbs}
                  onChange={setCaptureThumbs}
                />
                <Toggle
                  label={t("Live previews")}
                  description={t("While a session is connected, its library tile shows a live picture (about 2 frames per second) instead of the saved thumbnail")}
                  value={livePreviews}
                  onChange={setLivePreviews}
                />
                <Toggle
                  label={t("Save computers I connect to")}
                  description={t("Add a computer to your Library once a quick connect, a recent or a nearby computer connects. Passwords are only kept when you tick Remember for this computer.")}
                  value={settings.autoSaveHosts}
                  onChange={(v) => update({ autoSaveHosts: v })}
                />
                <Toggle
                  label={t("Compact library density")}
                  description={t("Smaller tiles and tighter spacing for large libraries")}
                  value={settings.compact}
                  onChange={(v) => update({ compact: v })}
                />
              </>
            ) : null}
            {tab === "Appearance" ? (
              <>
                <div>
                  <p className="text-sm font-medium text-primary">{t("Theme")}</p>
                  <p className="mb-2 text-xs text-tertiary">{t("Follow System switches automatically with your OS")}</p>
                  <div className="flex gap-2" role="radiogroup" aria-label={t("Theme")}>
                    {(["system", "light", "dark"] as ThemeChoice[]).map((choice) => (
                      <button
                        key={choice}
                        type="button"
                        role="radio"
                        aria-checked={settings.theme === choice}
                        className={classNames(
                          "rounded-md border px-4 py-2 text-sm",
                          settings.theme === choice
                            ? "border-accent bg-accent/10 font-medium text-primary"
                            : "border-subtle text-secondary hover:border-strong",
                        )}
                        onClick={() => update({ theme: choice })}
                      >
                        {themeLabel[choice]}
                      </button>
                    ))}
                  </div>
                </div>
              </>
            ) : null}
            {tab === "Connections" ? (
              <>
                <Toggle
                  label={t("Show sessions as tabs in one window")}
                  description={t("Connected computers become tabs across the top of this window, switched between like browser tabs, instead of each opening a window of its own. Sessions already running stay where they are; this decides where the next one goes.")}
                  value={settings.windowMode === "tabs"}
                  onChange={(v) => update({ windowMode: v ? "tabs" : "windows" })}
                />
                <Toggle
                  label={
                    settings.windowMode === "tabs"
                      ? t("Allow more than one tab per computer")
                      : t("Allow more than one window per computer")
                  }
                  description={
                    settings.windowMode === "tabs"
                      ? t("Normally, connecting to a computer you're already connected to selects the tab it is in instead of starting a second session. Turn this on to open a separate tab every time.")
                      : t("Normally, connecting to a computer you're already connected to brings that window back to the front instead of starting a second session. Turn this on to open a separate window every time.")
                  }
                  value={multipleSessions}
                  onChange={setMultipleSessions}
                />
                <Toggle
                  label={t("Sharpen the picture when motion stops")}
                  description={t("During movement the image is compressed hard so it stays instant; a moment after things settle, the affected area is repainted at full quality. Turn this off on a metered connection to keep the saved bandwidth.")}
                  value={losslessRefresh}
                  onChange={setLosslessRefresh}
                />
                {/*
                  Defaults for new Remote Desktop hosts, not a switch that
                  reaches into existing ones. There is deliberately nothing
                  here about network level authentication or legacy TLS: those
                  are per host, off by default, and a global switch would let
                  one bad server quietly lower the bar for every other one.
                */}
                <SectionHeading>{t("Remote Desktop defaults")}</SectionHeading>
                <Toggle
                  label={t("Use all my monitors for new Remote Desktop connections")}
                  description={t("New hosts start with every local monitor attached. Existing hosts keep whatever you set on them.")}
                  value={rdpMultiMonitor}
                  onChange={(on) => {
                    setRdpDefault("monitors", on ? "all" : "primary");
                    setRdpMultiMonitor(on);
                  }}
                />
                <label className="block">
                  <span className="text-sm text-primary">{t("Resolution for new Remote Desktop hosts")}</span>
                  <span className="mt-0.5 block text-xs text-tertiary">
                    {t("Keeping it matched is what Windows App does on a Mac: the remote desktop resizes with this window. Matching only when connecting leaves it alone afterwards, so that machine's icons stay where they are.")}
                  </span>
                  <select
                    className="field mt-1.5"
                    value={encodeResolution(rdpResolution)}
                    onChange={(e) => {
                      const next = decodeResolution(e.target.value);
                      if (next) setRdpResolution(next);
                    }}
                  >
                    <option value="window-at-connect">{t("Match the window when connecting")}</option>
                    <option value="follow-window">{t("Match the window, and keep matching")}</option>
                    {RDP_FIXED_SIZES.map(([w, h]) => (
                      <option key={`${w}x${h}`} value={`${w}x${h}`}>
                        {w} x {h}
                      </option>
                    ))}
                  </select>
                </label>
                <Toggle
                  label={t("Play remote sound on this computer")}
                  description={t("Sound from the remote computer is redirected here rather than left playing there.")}
                  value={rdpAudio}
                  onChange={(on) => {
                    setRdpDefault("audio", on ? "play-locally" : "leave-at-server");
                    setRdpAudio(on);
                  }}
                />
                <Toggle
                  label={t("Share my clipboard with Remote Desktop connections")}
                  description={t("Copy and paste text in both directions.")}
                  value={rdpClipboard}
                  onChange={(on) => {
                    setRdpDefault("clipboard", on);
                    setRdpClipboard(on);
                  }}
                />
                <Toggle
                  label={t("Reconnect until I close the window")}
                  description={t("Keep retrying dropped sessions with exponential backoff")}
                  value={reconnectForever}
                  onChange={setReconnectForever}
                />
                <Toggle
                  label={t("Send Wake-on-LAN during retries")}
                  description={t("If a host with a saved MAC address looks down, send a magic packet while reconnecting")}
                  value={wolDuringRetry}
                  onChange={setWolDuringRetry}
                />
              </>
            ) : null}
            {tab === "Session" ? (
              <>
                <Toggle
                  label={t("Hide the floating toolbar")}
                  description={t("Leave nothing on top of the remote desktop. Everything the toolbar does stays available from the View and Session menus, which show what each session is set to.")}
                  value={hideToolbar}
                  onChange={setHideToolbar}
                />
                <Toggle
                  label={t("In full screen, show tabs and status bar")}
                  description={t("Off, a session in full screen shows only the remote desktop and its floating toolbar. Move the pointer to the top edge of the screen, or use Show tabs on the toolbar, to bring the tabs back for a moment.")}
                  value={fullscreenChrome}
                  onChange={setFullscreenChrome}
                />
                <Toggle
                  label={t("Play sound from support sessions")}
                  description={t("Every support session starts muted, and while it is muted the other computer sends no sound at all. With this on, sound starts as soon as that computer offers it. Mute or unmute any session from its toolbar.")}
                  value={boundarySoundDefault}
                  onChange={setBoundarySoundDefault}
                />
                <Toggle
                  label={t("Lock zoom")}
                  description={t("Ignore pinch-to-zoom, which is easy to trigger by accident mid-scroll on a trackpad. The zoom controls still work.")}
                  value={zoomLocked}
                  onChange={setZoomLocked}
                />
                <Toggle
                  label={t("Pan by moving to the edges")}
                  description={t("Scroll the view when the pointer reaches an edge, for a desktop larger than the window. With this off, the part of the screen past the edge can only be reached by space-dragging.")}
                  value={edgePan}
                  onChange={setEdgePan}
                />
                <Toggle
                  label={t("Show scrollbars")}
                  description={t("Scrollbars along the right and bottom when the remote desktop is bigger than the window, such as at 1:1 or on a row of monitors. Ctrl+Shift+wheel scrolls the view too.")}
                  value={scrollbars}
                  onChange={setScrollbars}
                />

                <div className="border-t border-subtle pt-5">
                  <p className="text-sm font-medium text-primary">{t("Defaults for new computers")}</p>
                  <p className="mt-0.5 text-xs text-tertiary">
                    {t("Where a computer starts before you have adjusted anything on it. Change one of these while connected, from the toolbar or the menus, and it is remembered against that computer from then on, including which monitor you picked.")}
                  </p>
                </div>

                <Choice
                  label={t("Scaling")}
                  description={t("How the remote desktop is fitted into the window")}
                  value={viewDefaults.scalingMode}
                  options={
                    [
                      ["aspect-fit", t("Aspect fit")],
                      ["fit", t("Fit")],
                      ["fit-height", t("Fit height")],
                      ["actual", "1:1"],
                      ["remote-resize", t("Remote")],
                    ] as [ScalingMode, string][]
                  }
                  onChange={(scalingMode) => setViewDefaults({ scalingMode })}
                />
                <Choice
                  label={t("Quality")}
                  description={t("Auto infers the link from throughput; the others say what the link is and stop it adapting")}
                  value={viewDefaults.quality}
                  options={
                    [
                      ["auto", t("Auto")],
                      ["high", t("High")],
                      ["medium", t("Medium")],
                      ["low", t("Low")],
                      ["bw", t("B&W")],
                    ] as [QualityPreset, string][]
                  }
                  onChange={(quality) => setViewDefaults({ quality })}
                />
                {viewDefaults.quality === "bw" ? (
                  <Choice
                    label={t("Gray levels")}
                    description={t("How many shades the black-and-white preset keeps")}
                    value={String(viewDefaults.bwLevels)}
                    options={[
                      ["256", "256"],
                      ["16", "16"],
                      ["8", "8"],
                      ["4", "4"],
                      ["2", "2"],
                      ["1", t("1-bit")],
                    ]}
                    onChange={(v) => setViewDefaults({ bwLevels: Number(v) })}
                  />
                ) : null}
                <Toggle
                  label={t("Start in view only")}
                  description={t("Watch without sending any input. Nothing you type or click reaches the remote computer until you turn it off.")}
                  value={viewDefaults.viewOnly}
                  onChange={(viewOnly) => setViewDefaults({ viewOnly })}
                />
                <Toggle
                  label={t("Always request fresh frames")}
                  description={t("Re-fetch the whole screen every second instead of trusting the server to report what changed. Fixes a picture that stays stale or smeared; uses more bandwidth.")}
                  value={viewDefaults.alwaysRefresh}
                  onChange={(alwaysRefresh) => setViewDefaults({ alwaysRefresh })}
                />
                <Toggle
                  label={t("Pass system shortcuts to the remote")}
                  description={t("Send Cmd/Alt+Tab, Cmd+Space and the Windows key to the remote computer instead of this one. Needs Accessibility permission on macOS, and grabs your keyboard while a session is focused; release it at any time with Ctrl+Alt+Shift+Esc.")}
                  value={viewDefaults.passthrough}
                  onChange={(passthrough) => setViewDefaults({ passthrough })}
                />
              </>
            ) : null}
            {tab === "Input" ? (
              <>
                <Toggle
                  label={t("Match my scroll direction")}
                  description={t("Scroll the remote desktop the way this computer scrolls, whatever your trackpad and mouse settings say. Turn it off to reverse the direction on the remote only.")}
                  value={naturalScroll}
                  onChange={setNaturalScroll}
                />
                <Toggle
                  label={t("Match my local keyboard layout")}
                  description={t("Keys type what they type on this keyboard, instead of what the remote machine's layout assigns to the same physical key. Only matters when the two layouts differ.")}
                  value={matchLocalLayout}
                  onChange={setMatchLocalLayout}
                />
                <Toggle
                  label={t("Type text inserted by dictation tools")}
                  description={t("Text that dictation and automation software inserts without pressing keys is typed into the remote desktop. Accents and CJK input methods work either way, those are you typing.")}
                  value={forwardInsertedText}
                  onChange={setForwardInsertedText}
                />
                <Toggle
                  label={t("Type a paste that stays on this Mac into the remote")}
                  description={t("When Cmd+V is left to macOS (system shortcuts not passed through) or you pick Edit ▸ Paste, the clipboard text is typed into the remote desktop key by key. Dictation tools that paste, such as Wispr Flow, need this on.")}
                  value={typeLocalPaste}
                  onChange={setTypeLocalPaste}
                />
                <Toggle
                  label={t("Show the remote pointer")}
                  description={t("Draw the remote machine's own mouse cursor. Turn this off if two pointers feel distracting, your input is sent either way.")}
                  value={settings.showRemoteCursor}
                  onChange={(v) => update({ showRemoteCursor: v })}
                />
                <Choice
                  label={t("My pointer")}
                  description={t("The system arrow covers the pixels under its own tip, which is where the remote pointer sits, so with both drawn they crowd each other. Dot is a ring centred on the hotspot; Hidden leaves only the remote pointer.")}
                  value={settings.localCursor}
                  options={
                    [
                      ["standard", t("Standard arrow")],
                      ["dot", t("Dot")],
                      ["off", t("Hidden")],
                    ] as [LocalCursor, string][]
                  }
                  onChange={(localCursor) => update({ localCursor })}
                />
              </>
            ) : null}
            {tab === "Clipboard" ? (
              <>
                <Toggle
                  label={t("Sync clipboard automatically")}
                  description={t("Text copied on either side is available on the other")}
                  value={clipboardAuto}
                  onChange={setClipboardAuto}
                />
                <Toggle
                  label={t("Push clipboard when the window gains focus")}
                  description={t("Send your local clipboard to the remote when you switch back to the session. Never when helping someone: there it goes over only when you paste or press Send clipboard")}
                  value={clipboardOnFocus}
                  onChange={setClipboardOnFocus}
                />
                <Toggle
                  label={t("Push clipboard when pasting into the remote")}
                  description={t("Cmd/Ctrl+V sends your local clipboard first, so the remote pastes what you copied most recently")}
                  value={clipboardOnPaste}
                  onChange={setClipboardOnPaste}
                />
              </>
            ) : null}
            {tab === "Files" ? (
              <>
                <Toggle
                  label={t("Confirm before overwriting files")}
                  description={t("Ask when a transfer would replace an existing file")}
                  value={confirmFileOverwrite}
                  onChange={setConfirmFileOverwrite}
                />
              </>
            ) : null}
            {tab === "Security" ? (
              <>
                <div>
                  <p className="text-sm font-medium text-primary">{t("Credential storage")}</p>
                  <p className="text-xs text-tertiary" data-testid="credential-store-line">
                    {describeCredentialStore(credStatus)}
                  </p>
                  {credStatus?.backend === "Locked" ? (
                    <button
                      type="button"
                      className="btn-secondary mt-2"
                      onClick={() => window.dispatchEvent(new Event(OPEN_CREDENTIAL_UNLOCK))}
                    >
                      {credStatus.vaultExists ? t("Unlock saved passwords") : t("Choose a master password")}
                    </button>
                  ) : null}
                </div>
                <SavedCredentialsSection />
                <PasswordManagers />
                <Toggle
                  label={t("Strict certificate pinning")}
                  description={t("Refuse to connect when a server's certificate changes, until you explicitly re-trust it")}
                  value={strictTofu}
                  onChange={setStrictTofu}
                />
              </>
            ) : null}
            {tab === "Network" ? (
              <>
                <Toggle
                  label={t("Ask before scanning the network")}
                  description={t("Show what a scan sends before it starts. A scan connects to every address on the network, which network monitoring tools report as a port scan.")}
                  value={askBeforeScan}
                  onChange={setAskBeforeScan}
                />
                <Toggle
                  label={t("Look up names from other services")}
                  description={t("Some Windows machines block every name service. Reading the name they publish on RDP or RPC names them anyway, but it means connecting briefly to ports you are not connecting through, which strict network monitoring may flag. Turn off to use name services only.")}
                  value={deepNames}
                  onChange={setDeepNames}
                />
                <Toggle
                  label={t("Look for Remote Desktop while scanning")}
                  description={t("Also tries port 3389 on each address, so a Windows machine that runs no VNC server still appears. One extra connection per address, at the same polite rate as the rest of the scan.")}
                  value={probeRdp}
                  onChange={setProbeRdp}
                />
                <Toggle
                  label={t("Discover computers automatically (mDNS/Bonjour)")}
                  // Unchanged, and deliberately: mDNS discovery really is VNC
                  // only. There is no Bonjour service for Remote Desktop.
                  description={t("Listen for VNC servers and Boundary computers advertising themselves on your local network. This sends standard Bonjour questions to the local multicast group and connects to nothing, so it is not a scan.")}
                  value={mdnsEnabled}
                  onChange={setMdnsEnabled}
                />
                <Toggle
                  label={t("Never use relays")}
                  description={t("Boundary connects only straight to the other computer, on your network or VPN, and never through a relay or the address directory. A computer saved only by its ID needs one direct connection by address first. Support invitations you share also stop offering a relay.")}
                  value={neverRelay}
                  onChange={setNeverRelay}
                />
                <Toggle
                  label={t("Probe saved hosts for online status")}
                  description={t("A lightweight, throttled TCP check that powers the green dot on tiles")}
                  value={settings.probeOnline}
                  onChange={(v) => update({ probeOnline: v })}
                />
              </>
            ) : null}
            {tab === "Updates" ? <UpdatesSettings checkNow={checkForUpdates} /> : null}
            {tab === "Agents" && plane.on ? (
              <>
                <Toggle
                  label={t("Hide the agent counts")}
                  description={t("Take the line reading how many agents are connected, and how much of this computer they are driving, off the activity strip. The strip itself stays while agents are turned on, with each machine an agent drives on it, and this switch stays here.")}
                  value={hideAgentStatus}
                  onChange={setHideAgentStatus}
                />
                {/*
                  Stored the other way round, as "compact", so the cards are
                  the opt in and anyone who already chose stays where they were.
                */}
                <Toggle
                  label={t("Show a card for each machine an agent drives")}
                  description={t("The activity strip grows taller to hold the cards, and stays that height whether or not an agent is driving, so a remote desktop set to resize to fit is never resized under an agent. Off, each machine is a small chip on the strip's one line.")}
                  value={!compactAgentRow}
                  onChange={(v) => setCompactAgentRow(!v)}
                />
                <div className="border-t border-subtle pt-5">
                  <p className="text-sm font-medium text-primary">{t("Right now")}</p>
                  {/*
                    The same sentence the strip draws, from the same function.
                    A person deciding whether to hide something should be able
                    to see what they are hiding.
                  */}
                  <p className="mono mt-0.5 text-xs text-secondary">{planeStatusLine(plane)}</p>
                  <p className="mt-1.5 text-xs text-tertiary">
                    {t("Driving means an agent holds the lease on that machine. An agent that is connected but holds nothing is driving nothing, and is counted only in the first number.")}
                  </p>
                </div>
                <p className="text-xs text-tertiary">
                  {t("AI Agents, in the library sidebar, has the lines to paste, the check to run, and the switch that turns all of this off again.")}
                </p>
              </>
            ) : null}
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * One of several, laid out like the theme picker.
 *
 * Buttons rather than a `<select>`: the lists here are short and the whole
 * point of a defaults page is being able to see what the choices are without
 * opening anything.
 */
function Choice<T extends string>({
  label,
  description,
  value,
  options,
  onChange,
}: {
  label: string;
  description: string;
  value: T;
  options: [T, string][];
  onChange: (value: T) => void;
}): ReactNode {
  return (
    <div>
      <p className="text-sm font-medium text-primary">{label}</p>
      <p className="mb-2 text-xs text-tertiary">{description}</p>
      <div className="flex flex-wrap gap-2" role="radiogroup" aria-label={label}>
        {options.map(([key, text]) => (
          <button
            key={key}
            type="button"
            role="radio"
            aria-checked={value === key}
            className={classNames(
              "rounded-md border px-3.5 py-1.5 text-sm",
              value === key
                ? "border-accent bg-accent/10 font-medium text-primary"
                : "border-subtle text-secondary hover:border-strong",
            )}
            onClick={() => onChange(key)}
          >
            {text}
          </button>
        ))}
      </div>
    </div>
  );
}

/**
 * Updates: the installed version, a check, what it found, and a link to the
 * release page on GitHub, where the new version is downloaded. The app does
 * not download or install anything itself.
 *
 * Rust holds all of the state and pushes it on `update://status`, so this
 * shows the same thing in every window and after a check the scheduler ran.
 */
function UpdatesSettings({ checkNow }: { checkNow: boolean }): ReactNode {
  const t = useT();
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [autoCheck, setAutoCheck] = useAppSetting(AUTO_CHECK_KEY, true);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void readUpdateStatus().then((s) => {
      if (!cancelled && s) setStatus(s);
    });
    void onUpdateStatus((s) => setStatus(s)).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });
    if (checkNow) {
      void checkForUpdates().then((s) => {
        if (!cancelled && s) setStatus(s);
      });
    }
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [checkNow]);

  const check = (): void => {
    void checkForUpdates().then((s) => {
      if (s) setStatus(s);
    });
  };

  if (!status) {
    return <p className="text-sm text-tertiary">{t("Update information is not available in this window.")}</p>;
  }

  return (
    <>
      <div>
        <p className="text-sm font-medium text-primary">
          {t("Installed version {version}", { version: status.currentVersion })}
        </p>
        {status.latest ? (
          <p className="text-xs text-tertiary">
            {t("Newest release: version {version}", { version: status.latest.version })}
          </p>
        ) : null}
        {status.checkedAt !== null ? (
          <p className="text-xs text-tertiary">
            {t("Last checked {when}", { when: formatDate(status.checkedAt * 1000) })}
          </p>
        ) : null}
      </div>

      <div className="space-y-2">
        <p className="text-sm text-primary" role="status" aria-live="polite">
          {headline(status)}
        </p>
        {status.error && !status.checking ? (
          // The technical reason, for a bug report or a network admin.
          <p className="break-all font-mono text-2xs text-tertiary">{status.error.detail}</p>
        ) : null}
        <div className="flex flex-wrap gap-2">
          <button type="button" className="btn-secondary" disabled={status.checking} onClick={check}>
            {t("Check for updates")}
          </button>
          <button
            type="button"
            className={status.updateAvailable ? "btn-primary" : "btn-secondary"}
            onClick={() => void openExternal(releasePage(status))}
          >
            {t("Open the release page on GitHub")}
          </button>
        </div>
      </div>

      <SectionHeading>{t("Automatic checks")}</SectionHeading>
      <Toggle
        label={t("Automatically check for updates")}
        description={t("Once a day, ask GitHub whether a new stable release is out, and tell you when one is. Nothing about you or this computer is sent.")}
        value={autoCheck}
        onChange={setAutoCheck}
      />
    </>
  );
}

/** A quiet divider heading for a group of related toggles. */
function SectionHeading({ children }: { children: ReactNode }): ReactNode {
  return (
    <p className="border-t border-subtle pt-4 text-2xs font-semibold uppercase tracking-wider text-tertiary">
      {children}
    </p>
  );
}

function Toggle({
  label,
  description,
  value,
  onChange,
}: {
  label: string;
  description: string;
  value: boolean;
  onChange: (v: boolean) => void;
}): ReactNode {
  return (
    <label className="flex items-start justify-between gap-6">
      <span>
        <span className="block text-sm font-medium text-primary">{label}</span>
        <span className="block text-xs text-tertiary">{description}</span>
      </span>
      <button
        type="button"
        role="switch"
        aria-checked={value}
        aria-label={label}
        className={classNames(
          // p-0 matters: a <button> carries default padding, and the knob below
          // is positioned from its *static* position, that padding was pushing
          // the dot past the right edge of the track.
          "relative mt-0.5 box-border h-5 w-9 shrink-0 rounded-pill p-0 transition-colors",
          value ? "bg-accent" : "bg-inset border border-subtle",
        )}
        onClick={() => onChange(!value)}
      >
        <span
          className={classNames(
            // Anchored with an explicit left/top so the knob can never depend
            // on inherited padding or the border the "off" state adds.
            "absolute left-0.5 top-1/2 h-4 w-4 -translate-y-1/2 rounded-full bg-white shadow transition-transform",
            value ? "translate-x-4" : "translate-x-0",
          )}
        />
      </button>
    </label>
  );
}
