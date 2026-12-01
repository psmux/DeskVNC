/**
 * Where a Boundary session's packets go, in words.
 *
 * The driver says whether the route is direct or through a relay, and for a
 * direct one the address the other computer answers at. That address tells a
 * LAN from a VPN from the open internet, which is what someone checking why a
 * session is slow, or whether it stays inside the building, wants to know.
 */
import type { BoundaryRoute } from "./types";

/** Where a direct address sits. */
export type RoutePlace = "lan" | "vpn" | "internet";

function v4(host: string): number[] | null {
  const parts = host.split(".");
  if (parts.length !== 4) return null;
  const nums = parts.map((p) => (/^\d{1,3}$/.test(p) ? Number(p) : NaN));
  return nums.every((n) => n >= 0 && n <= 255) ? nums : null;
}

/** The host part of `ip:port` or `[ipv6]:port`. */
function hostOf(addr: string): string {
  const bracket = /^\[([^\]]+)\](?::\d+)?$/.exec(addr);
  if (bracket) return bracket[1];
  const colon = addr.lastIndexOf(":");
  return colon > 0 && addr.indexOf(":") === colon ? addr.slice(0, colon) : addr;
}

/**
 * LAN for private, link local and unique local addresses; VPN for the shared
 * address space (100.64.0.0/10) that mesh VPNs hand out; internet otherwise.
 */
export function routePlace(addr: string): RoutePlace {
  const host = hostOf(addr.trim()).toLowerCase();
  const n = v4(host.startsWith("::ffff:") ? host.slice(7) : host);
  if (n) {
    const [a, b] = n;
    if (a === 10 || a === 127 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168) || (a === 169 && b === 254)) {
      return "lan";
    }
    if (a === 100 && b >= 64 && b <= 127) return "vpn";
    return "internet";
  }
  if (host === "::1" || /^fe[89ab]/.test(host) || /^f[cd]/.test(host)) return "lan";
  return "internet";
}

/** A word or two for the toolbar. */
export function routeBadge(route: BoundaryRoute): string {
  if (route.route === "relay") return "Relay";
  if (!route.addr) return "Direct";
  return { lan: "LAN", vpn: "VPN", internet: "Internet" }[routePlace(route.addr)];
}

/** The whole route, as the status details and the toolbar's tooltip say it. */
export function routeWords(route: BoundaryRoute): string {
  if (route.route === "relay") return "Through an iroh relay";
  if (!route.addr) return "Direct";
  const where = {
    lan: "Direct over the LAN",
    vpn: "Direct over a VPN",
    internet: "Direct over the internet (iroh hole punch)",
  }[routePlace(route.addr)];
  return `${where}, ${route.addr}`;
}
