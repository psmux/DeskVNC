/**
 * QuickConnect: the always-visible address bar. Type where to go, press Enter,
 * you are connected. Nothing has to be set up first. With the "Save computers
 * I connect to" preference on, the Library saves the computer once the
 * session connects (see `lib/autoSave.ts`); this bar itself saves nothing.
 *
 * It is deliberately a permanent strip rather than a dialog behind a shortcut,
 * because "I just want to reach this one machine once" is the single most
 * common thing a viewer is opened for, and a feature nobody can see is a
 * feature nobody uses.
 *
 * Typing an address that a saved host already covers connects through that
 * host, so its quality, view-only and stored password still apply. Anything
 * else connects ad-hoc.
 *
 * An address typed without a protocol is asked what it offers, and what
 * answers is listed under the field and used by Enter (`lib/identify.ts`).
 */
import { BoundaryConnect } from "./BoundaryConnect";
import { GetHelp } from "./GetHelp";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { DiscoveredHost, HostProfile, ProtocolKind } from "../lib/types";
import { DEFAULT_PORT, HOST_PROTOCOLS, hostProtocol, protocolLabel, protocolName } from "../lib/types";
import { discoveredEndpoint, formatTarget, parseConnectTarget, presetProtocol } from "../lib/address";
import { classNames, fuzzyMatch, modKeyLabel } from "../lib/util";
import { IconArrowRight, IconClock, IconMonitor, IconZap } from "./icons";
import { findSavedHost, sameAddress } from "../lib/autoSave";
import {
  askWhileTyping,
  orderFound,
  questionFor,
  questionKey,
  savedForFound,
  type Identify,
} from "../lib/identify";
import { useLanguage, useT } from "../i18n";

/**
 * The protocol the chip flips to on a click, wrapping through `HOST_PROTOCOLS` in
 * the order the protocol picker itself uses (vnc -> rdp -> ssh -> boundary).
 *
 * A two-state flip stopped making sense once a third protocol existed:
 * "the other protocol" is only well defined between two. A cycle keeps the
 * chip a single click-to-correct button rather than opening a second
 * floating panel next to the one the suggestion list already owns below the
 * field, so the fix is the tooltip, not the control: it names the SPECIFIC
 * protocol one more click lands on, rather than leaving "the other one"
 * ambiguous among three.
 */
function nextProtocol(p: ProtocolKind): ProtocolKind {
  const i = HOST_PROTOCOLS.indexOf(p);
  return HOST_PROTOCOLS[(i + 1) % HOST_PROTOCOLS.length];
}

interface Suggestion {
  key: string;
  kind: "address" | "host" | "nearby" | "recent";
  label: string;
  sub: string;
  /** Shown as a chip on the row, so "Connect to rdp://frontdesk" and
   *  "Connect to frontdesk" are visibly different things. */
  protocol: ProtocolKind;
  run: () => void;
}

/** Typing has to stop this long before an address is asked anything. */
const ASK_AFTER_MS = 300;

const MAX_HOST_SUGGESTIONS = 4;
const MAX_NEARBY_SUGGESTIONS = 3;
const MAX_RECENT_SUGGESTIONS = 5;

export function QuickConnect({
  hosts,
  discovered,
  recents,
  inputRef,
  onConnectHost,
  onConnectAddress,
  onRemember,
  identify,
  autoSave = false,
}: {
  hosts: HostProfile[];
  discovered: DiscoveredHost[];
  /** Previously quick-connected addresses, most recent first. */
  recents: string[];
  inputRef: React.RefObject<HTMLInputElement | null>;
  onConnectHost: (host: HostProfile) => void;
  onConnectAddress: (protocol: ProtocolKind, address: string, port: number) => void;
  onRemember: (address: string) => void;
  /** Ask an address what it offers. Absent in browser dev, where there is no shell. */
  identify?: Identify;
  /** The "Save computers I connect to" preference, for the hint beside the field. */
  autoSave?: boolean;
}): ReactNode {
  const t = useT();
  // The suggestion rows are built in a memo; their words follow the language.
  const language = useLanguage();
  const [value, setValue] = useState("");
  const [open, setOpen] = useState(false);
  /**
   * The row picked with the arrow keys. -1 is "nothing picked yet", so Enter
   * uses the field. Only the keys set it: a row the pointer merely passed
   * over is not a choice, and letting it count made Enter open `rdp://` for
   * a bare address typed while the pointer rested on an RDP recent. A row
   * under the pointer still lights up its own way, for the click.
   */
  const [selected, setSelected] = useState(-1);
  /** Only red after the user actually tried to connect; typing is not an error. */
  const [attempted, setAttempted] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);

  const trimmed = value.trim();
  const parsed = useMemo(() => parseConnectTarget(value), [value]);
  /**
   * The user has overridden the chip for what is currently typed. Cleared on
   * every keystroke, so it applies to one address rather than becoming a
   * sticky mode the user cannot see.
   */
  const [flipped, setFlipped] = useState<ProtocolKind | null>(null);

  /**
   * Go through the saved host when the typed address is one we already know:
   * the alternative is an ad-hoc session that silently drops the password and
   * quality the user configured for exactly this machine.
   */
  const savedMatch = useMemo((): HostProfile | null => {
    if (!parsed.ok) return null;
    const { address, port, explicitPort, protocol } = parsed.target;
    // A bare hostname means "that machine", not "that machine on 5900", so it
    // should still find a host saved on 5901 rather than sit above it in the
    // list as a near-identical second row.
    //
    // When the input NAMED a protocol, only a host of that protocol matches:
    // typing `rdp://box` must not connect through a VNC profile saved at that
    // address, which would dial the wrong thing at the wrong port.
    return findSavedHost(hosts, { address, port, protocol, explicitPort });
  }, [parsed, hosts]);

  /** What to ask the typed address, or null when it is already settled. */
  const question = useMemo(
    () => (parsed.ok ? questionFor(parsed.target, flipped) : null),
    [parsed, flipped],
  );
  const only = flipped ?? (parsed.ok ? parsed.target.protocol : null);
  const asked = question ? questionKey(question) : null;
  /** The question on screen now, for an answer that arrives after an edit. */
  const askedKey = useRef<string | null>(null);
  askedKey.current = asked;

  /** What answered, and for which question, so a late answer is never shown
   *  against another address. */
  const [answer, setAnswer] = useState<{ key: string; rows: DiscoveredHost[] } | null>(null);
  /** Enter was pressed and the address is being asked. */
  const [looking, setLooking] = useState(false);
  /** Enter was pressed and nothing answered; the next one goes ahead anyway. */
  const [nothing, setNothing] = useState(false);
  const found = useMemo(
    () => (answer !== null && answer.key === asked ? orderFound(answer.rows, only) : []),
    [answer, asked, only],
  );
  const best = found[0] as DiscoveredHost | undefined;

  useEffect(() => {
    setLooking(false);
    setNothing(false);
    if (!identify || !question || asked === null || !askWhileTyping(question.address)) return;
    let current = true;
    const timer = window.setTimeout(() => {
      identify(question.address, question.port, false).then(
        (rows) => {
          if (current && rows) setAnswer({ key: asked, rows });
        },
        () => {}, // Enter asks again and falls back to a plain connect
      );
    }, ASK_AFTER_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
    // `asked` is the question's identity; the object itself is rebuilt.
  }, [identify, asked]);

  /**
   * The protocol this connect will use: what the input named, then a saved
   * host's, then what answered at the address, then the port preset.
   *
   * The hard rule this exists for is that ambiguity never resolves silently
   * to VNC against port 3389. Whatever it resolves to, the chip shows it
   * before Enter and one click flips it.
   */
  const resolved: ProtocolKind = useMemo(() => {
    if (!parsed.ok) return flipped ?? "vnc";
    return (
      flipped ??
      parsed.target.protocol ??
      (savedMatch
        ? hostProtocol(savedMatch)
        : best
          ? discoveredEndpoint(best).protocol
          : presetProtocol(parsed.target))
    );
  }, [parsed, flipped, savedMatch, best]);

  /** The port to dial: the typed one, or the usual one for the protocol the
   *  chip shows. A bare address parses as VNC's, which is wrong for RDP. */
  const dialPort = parsed.ok
    ? parsed.target.explicitPort
      ? parsed.target.port
      : DEFAULT_PORT[resolved]
    : 0;

  const reset = (): void => {
    setValue("");
    setAttempted(false);
    setFlipped(null);
    setLooking(false);
    setNothing(false);
    setOpen(false);
  };

  /** Dial exactly what the field and the chip say. */
  const connectDirect = (): void => {
    if (!parsed.ok) return;
    const { address, username } = parsed.target;
    onConnectAddress(resolved, address, dialPort);
    onRemember(formatTarget(resolved, address, dialPort, username));
    reset();
  };

  /** Connect to something that answered, through its saved host if it has one. */
  const connectFound = (d: DiscoveredHost): void => {
    const saved = savedForFound(hosts, d);
    if (saved) {
      onConnectHost(saved);
    } else {
      const { protocol, address: at, port } = discoveredEndpoint(d);
      // A typed name is kept, since it outlives the address it resolves to.
      // A Boundary computer keeps the machine ID it answered with instead.
      const address = protocol !== "boundary" && parsed.ok ? parsed.target.address : at;
      onConnectAddress(protocol, address, port);
      onRemember(formatTarget(protocol, address, port, parsed.ok ? parsed.target.username : null));
    }
    reset();
  };

  const connectTyped = (): void => {
    if (!parsed.ok) {
      setAttempted(true);
      return;
    }
    if (savedMatch) {
      onConnectHost(savedMatch);
      reset();
      return;
    }
    if (!question || !identify || nothing) {
      connectDirect();
      return;
    }
    if (best) {
      connectFound(best);
      return;
    }
    if (looking) return;
    // Nothing known yet, or nothing answered while typing: ask now, since the
    // computer may have woken up in between.
    const key = questionKey(question);
    setLooking(true);
    void identify(question.address, question.port, true)
      .catch(() => null)
      .then((rows) => {
        if (askedKey.current !== key) return; // edited meanwhile
        setLooking(false);
        const first = rows ? orderFound(rows, only)[0] : undefined;
        if (first) connectFound(first);
        else if (rows === null || only !== null) connectDirect();
        else {
          setNothing(true);
          setOpen(false);
        }
      });
  };

  const suggestions = useMemo((): Suggestion[] => {
    const out: Suggestion[] = [];

    if (trimmed !== "" && parsed.ok) {
      const { address, username } = parsed.target;
      const port = dialPort;
      const typedLabel = formatTarget(resolved, address, port, username);
      // Everything that answered gets a row, by name, and the first of them
      // is what Enter uses. The plain row is for when nothing has.
      for (const d of found) {
        const e = discoveredEndpoint(d);
        const saved = savedForFound(hosts, d);
        if (saved && saved.id === savedMatch?.id) continue;
        out.push({
          key: `found-${d.id}-${e.protocol}`,
          kind: saved ? "host" : "nearby",
          label: t("Connect to {name}", { name: saved?.friendlyName ?? d.name }),
          sub: saved ? t("saved host") : t("answering now"),
          protocol: e.protocol,
          run: () => connectFound(d),
        });
      }
      if (savedMatch) {
        out.unshift({
          key: "typed",
          kind: "host",
          label: t("Connect to {name}", { name: savedMatch.friendlyName }),
          sub: t("saved host"),
          protocol: hostProtocol(savedMatch),
          run: connectTyped,
        });
      } else if (found.length === 0) {
        out.push({
          key: "typed",
          kind: "address",
          label: t("Connect to {name}", { name: typedLabel }),
          // Silent on a protocol's OWN default port (5900 for VNC, 3389
          // for RDP, 22 for SSH); named otherwise, which is the thing
          // worth reading there.
          sub: port === DEFAULT_PORT[resolved] ? "" : t("port {port}", { port: String(port) }),
          protocol: resolved,
          run: connectTyped,
        });
      }
    }

    if (trimmed !== "") {
      const matches = hosts
        .filter((h) => h.id !== savedMatch?.id && !found.some((d) => savedForFound(hosts, d)?.id === h.id))
        .map((h) => ({ h, m: fuzzyMatch(trimmed, `${h.friendlyName} ${h.address}`) }))
        .filter((x): x is { h: HostProfile; m: NonNullable<typeof x.m> } => x.m !== null)
        .sort((a, b) => b.m.score - a.m.score)
        .slice(0, MAX_HOST_SUGGESTIONS);
      for (const { h } of matches) {
        out.push({
          key: `host-${h.id}`,
          kind: "host",
          label: h.friendlyName,
          sub: formatTarget(hostProtocol(h), h.address, h.port),
          protocol: hostProtocol(h),
          run: () => {
            onConnectHost(h);
            setValue("");
            setFlipped(null);
            setOpen(false);
          },
        });
      }

      const nearby = discovered
        .filter((d) => {
          const e = discoveredEndpoint(d);
          return !hosts.some((h) => sameAddress(h.address, e.address) && h.port === e.port);
        })
        .filter((d) => !found.some((f) => f.id === d.id))
        .filter((d) => fuzzyMatch(trimmed, `${d.name} ${d.address}`) !== null)
        .slice(0, MAX_NEARBY_SUGGESTIONS);
      for (const d of nearby) {
        const { protocol: kind, address, port } = discoveredEndpoint(d);
        const label = formatTarget(kind, address, port);
        out.push({
          key: `nearby-${d.id}`,
          kind: "nearby",
          label: d.name,
          sub: label,
          protocol: kind,
          run: () => {
            onConnectAddress(kind, address, port);
            onRemember(label);
            setValue("");
            setFlipped(null);
            setOpen(false);
          },
        });
      }
    }

    // With an empty field the recents ARE the menu; while typing they are just
    // one more source, and the address row above already covers an exact retype.
    const recentPool = recents.filter((r) => r !== trimmed);
    const recentMatches = (
      trimmed === "" ? recentPool : recentPool.filter((r) => fuzzyMatch(trimmed, r) !== null)
    ).slice(0, MAX_RECENT_SUGGESTIONS);
    for (const r of recentMatches) {
      const p = parseConnectTarget(r);
      if (!p.ok) continue;
      // A recent round trips through `formatTarget`, so its own text says
      // which protocol it was. Anything that does not re-parse to itself
      // would connect somewhere the user never went.
      const kind = p.target.protocol ?? presetProtocol(p.target);
      out.push({
        key: `recent-${r}`,
        kind: "recent",
        label: r,
        sub: t("recent"),
        protocol: kind,
        run: () => {
          onConnectAddress(kind, p.target.address, p.target.port);
          onRemember(r);
          setValue("");
          setFlipped(null);
          setOpen(false);
        },
      });
    }

    return out;
  }, [trimmed, parsed, resolved, dialPort, found, looking, nothing, savedMatch, hosts, discovered, recents, onConnectHost, onConnectAddress, onRemember, t, language]);

  useEffect(() => {
    setSelected(-1);
    // The override is for one typed address, not a mode.
    setFlipped(null);
  }, [value]);

  // Discovery arriving or a host being saved can shorten the list under a
  // highlight that is already past its new end, which would leave Enter
  // pointing at nothing while a row still looked chosen.
  useEffect(() => {
    setSelected((s) => Math.min(s, suggestions.length - 1));
  }, [suggestions]);

  useEffect(() => {
    listRef.current?.querySelector(`[data-index="${selected}"]`)?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const showList = open && suggestions.length > 0;

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>): void => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setOpen(true);
      setSelected((s) => Math.min(suggestions.length - 1, s + 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSelected((s) => Math.max(0, s - 1));
    } else if (e.key === "Enter") {
      e.preventDefault();
      const entry = showList && selected >= 0 ? suggestions[selected] : undefined;
      if (entry) entry.run();
      else if (trimmed !== "") connectTyped();
    } else if (e.key === "Escape") {
      e.preventDefault();
      // First Escape dismisses the list, a second one abandons the address.
      if (showList) setOpen(false);
      else {
        setValue("");
        setAttempted(false);
        inputRef.current?.blur();
      }
    }
  };

  const invalid = trimmed !== "" && !parsed.ok;
  const chipShown = trimmed !== "" && parsed.ok;

  return (
    <div className="flex items-center gap-2 border-b border-subtle bg-surface/40 px-4 py-2">
      <BoundaryConnect />
      <GetHelp />
      <div className="relative min-w-0 flex-1 md:max-w-xl">
        <IconMonitor
          size={15}
          className="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-tertiary"
        />
        <input
          ref={inputRef}
          className="field mono !pl-8"
          placeholder={t("Connect to an address, e.g. {example1} or {example2}  ({shortcut})", {
            example1: "192.168.1.20",
            example2: "boundary:frontdesk",
            shortcut: `${modKeyLabel}T`,
          })}
          aria-label={t("Address to connect to")}
          spellCheck={false}
          autoComplete="off"
          role="combobox"
          aria-expanded={showList}
          aria-controls="quick-connect-list"
          aria-autocomplete="list"
          value={value}
          onChange={(e) => {
            setValue(e.target.value);
            setAttempted(false);
            setOpen(true);
          }}
          onFocus={() => setOpen(true)}
          onBlur={() => setOpen(false)}
          onKeyDown={onKeyDown}
        />
        {showList ? (
          <div
            ref={listRef}
            id="quick-connect-list"
            role="listbox"
            aria-label={t("Connection suggestions")}
            className="fade-in absolute left-0 right-0 top-full z-30 mt-1 max-h-80 overflow-y-auto rounded-md border border-subtle bg-raised p-1.5 shadow-(--shadow-pop)"
          >
            {suggestions.map((s, i) => (
              <button
                key={s.key}
                type="button"
                data-index={i}
                role="option"
                aria-selected={i === selected}
                className={classNames(
                  "flex w-full items-center gap-3 rounded-md px-3 py-2 text-left",
                  i === selected ? "bg-accent text-accent-fg" : "text-primary hover:bg-inset",
                )}
                // Keeping focus in the field means the blur that closes this
                // list cannot land before the click that uses it, which would
                // unmount this button mid-gesture and swallow the click.
                // Both events are suppressed because WebKit, which is what
                // this ships on, has not always honoured the pointer one.
                onPointerDown={(e) => e.preventDefault()}
                onMouseDown={(e) => e.preventDefault()}
                onClick={s.run}
              >
                <span className={i === selected ? "opacity-90" : "text-tertiary"}>
                  <SuggestionIcon kind={s.kind} />
                </span>
                <span className="min-w-0 flex-1 truncate text-sm font-medium">{s.label}</span>
                <span
                  className={classNames(
                    "mono shrink-0 rounded-sm px-1.5 py-0.5 text-[10px] font-semibold tracking-wide",
                    i === selected ? "bg-black/15" : "bg-inset text-tertiary",
                  )}
                >
                  {protocolLabel(s.protocol)}
                </span>
                {s.sub ? (
                  <span
                    className={classNames(
                      "mono truncate text-xs",
                      i === selected ? "opacity-75" : "text-tertiary",
                    )}
                  >
                    {s.sub}
                  </span>
                ) : null}
              </button>
            ))}
          </div>
        ) : null}
      </div>
      {/*
        The chip is the answer to "which protocol is this about to speak", and
        it is a button because the answer is sometimes a guess. `box:3389` with
        no saved host is the case it exists for: the guess is visible before
        Enter and one click corrects it. With three protocols the button
        cycles rather than flips, and the tooltip names the protocol one more
        click reaches, so "the other protocol" never has to mean one of two
        unnamed alternatives.

        It keeps its place, hidden, while there is nothing to connect to. Put
        in only once typing began, it pushed Connect right by its own width,
        and a click aimed at where Connect had been landed on the chip and
        switched a bare address to RDP.
      */}
      <button
        type="button"
        className={classNames(
          "mono shrink-0 rounded-md border border-subtle px-2 py-1 text-xs font-semibold text-secondary hover:text-primary",
          !chipShown && "invisible",
        )}
        title={
          savedMatch
            ? t("{name} is saved as {protocol}", {
                name: savedMatch.friendlyName,
                protocol: protocolLabel(resolved),
              })
            : t("Click to connect with {protocol} instead", {
                protocol: t(protocolName(nextProtocol(resolved))),
              })
        }
        aria-hidden={!chipShown}
        tabIndex={chipShown ? undefined : -1}
        disabled={!chipShown || savedMatch !== null}
        onPointerDown={(e) => e.preventDefault()}
        onClick={() => setFlipped(nextProtocol(resolved))}
      >
        {protocolLabel(resolved)}
      </button>
      <button
        type="button"
        className="btn-secondary shrink-0"
        disabled={trimmed === ""}
        onClick={connectTyped}
      >
        {t("Connect")}
      </button>
      {invalid ? (
        <span
          className={classNames("truncate text-xs", attempted ? "text-danger" : "text-tertiary")}
          role={attempted ? "alert" : undefined}
        >
          {parsed.error}
        </span>
      ) : looking || nothing ? (
        <span className={classNames("truncate text-xs", nothing ? "text-danger" : "text-tertiary")} role="status">
          {nothing
            ? t("Nothing answered there. Press Connect again to try {protocol} anyway.", { protocol: protocolLabel(resolved) })
            : t("Looking for a way to connect…")}
        </span>
      ) : (
        <span className="truncate text-xs text-tertiary">
          {autoSave ? t("Saves to your Library once it connects") : t("Connects without saving anything")}
        </span>
      )}
    </div>
  );
}

function SuggestionIcon({ kind }: { kind: Suggestion["kind"] }): ReactNode {
  switch (kind) {
    case "address":
      return <IconArrowRight size={16} />;
    case "nearby":
      return <IconZap size={16} />;
    case "recent":
      return <IconClock size={16} />;
    default:
      return <IconMonitor size={16} />;
  }
}
