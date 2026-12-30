/**
 * What to do with an address somebody typed without saying how to connect.
 *
 * A bare address used to mean VNC on 5900 and nothing else, so a computer
 * that only runs DeskVNC Support, or only Remote Desktop, timed out while
 * the right port was open beside it. The shell now asks the address what it
 * offers (`identify_address`) and the rules for using the answer are here,
 * apart from the field, so they can be tested.
 */
import { discoveredEndpoint, type Target } from "./address";
import { findSavedHost } from "./autoSave";
import { isPrivate, parseCidr } from "./scanRange";
import { hostProtocol, type DiscoveredHost, type HostProfile, type ProtocolKind } from "./types";

/** `identifyAddress` in `lib/tauri.ts`; null means the shell could not say. */
export type Identify = (
  address: string,
  port: number | null,
  first: boolean,
) => Promise<DiscoveredHost[] | null>;

const MACHINE_ID = /^[0-9a-f]{64}(?=@|$)/i;

/** What to ask about: the address, and the port only when one was typed. */
export interface Question {
  address: string;
  port: number | null;
}

export function questionKey(q: Question): string {
  return `${q.address.toLowerCase()} ${q.port ?? ""}`;
}

/**
 * The question a typed target raises, or null when there is nothing to ask.
 * VNC, RDP and SSH named outright are taken at their word. A named Boundary
 * address is still asked, because the machine ID it answers with finds the
 * saved computer and pins the key.
 */
export function questionFor(target: Target, chosen: ProtocolKind | null): Question | null {
  const named = chosen ?? target.protocol;
  if (named !== null && named !== "boundary") return null;
  if (MACHINE_ID.test(target.address)) return null;
  return { address: target.address, port: target.explicitPort ? target.port : null };
}

/**
 * Whether to ask while the person is still typing. Only a complete IPv4
 * address on a private network: a half typed name is not a computer, and an
 * address on the internet is not contacted before Enter is pressed.
 */
export function askWhileTyping(address: string): boolean {
  if (!/^\d{1,3}(\.\d{1,3}){3}$/.test(address)) return false;
  const cidr = parseCidr(address);
  return cidr !== null && isPrivate(cidr);
}

/**
 * The saved computer behind something that answered. A Boundary computer is
 * matched by its machine ID, since it is usually saved by ID alone and has no
 * address to compare.
 */
export function savedForFound(hosts: readonly HostProfile[], found: DiscoveredHost): HostProfile | null {
  const { protocol, address, port } = discoveredEndpoint(found);
  if (protocol === "boundary") {
    const id = MACHINE_ID.exec(address)?.[0];
    const byId = id
      ? hosts.find(
          (h) => hostProtocol(h) === "boundary" && MACHINE_ID.exec(h.address)?.[0].toLowerCase() === id,
        )
      : undefined;
    if (byId) return byId;
  }
  return findSavedHost(hosts, { address, port, protocol });
}

const RANK: Record<ProtocolKind, number> = { vnc: 0, rdp: 1, boundary: 2, ssh: 3 };

/**
 * What Enter uses out of what answered, best first. VNC stays first because
 * that is what a bare address has always opened; SSH is last because it is a
 * terminal, and the others show the screen.
 */
export function orderFound(found: readonly DiscoveredHost[], only: ProtocolKind | null): DiscoveredHost[] {
  const kind = (d: DiscoveredHost): ProtocolKind => d.protocol ?? "vnc";
  return found
    .filter((d) => only === null || kind(d) === only)
    .sort((a, b) => RANK[kind(a)] - RANK[kind(b)] || a.port - b.port);
}
