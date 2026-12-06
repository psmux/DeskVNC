/**
 * Password managers a saved credential can keep its login in.
 *
 * DeskVNC's own store (the system keychain, see `credentialStore.ts`) holds
 * what somebody typed into it. A provider is the other direction: the login
 * already lives in Bitwarden, and the saved credential only says which item
 * it is. That is `SavedCredential.vault`: a provider id, an item id and the
 * item's name for display. No secret.
 *
 * The webview never sees a password from a provider either. It can list the
 * providers, unlock one, and search for an item (ids, names, user names and
 * the machines its links name). The shell fetches the login itself when a
 * session connects.
 */
import { mustInvoke, safeInvoke } from "./tauri";
import { parseConnectTarget } from "./address";
import type { ProtocolKind } from "./types";

/** Mirrors `vnc_store::ProviderState`. */
export type ProviderState =
  | "ready"
  | "locked"
  | "signed-out"
  | "not-installed"
  | "error";

/** Mirrors `commands::providers::ProviderInfo`. */
export interface ProviderInfo {
  id: string;
  name: string;
  state: ProviderState;
  /** The account signed in, when the provider says. */
  account: string | null;
  /** A sentence from the shell when the state alone does not say enough. */
  detail: string | null;
}

/** Mirrors `vnc_store::VaultRef`: which item a saved credential signs in with. */
export interface VaultRef {
  provider: string;
  itemId: string;
  /** The item's name when it was picked, for display only. */
  itemName: string | null;
}

/** Mirrors `vnc_store::VaultTarget`: one machine an item's login links name. */
export interface VaultTarget {
  /** Lower case, e.g. "rdp" or "https"; null when the link had none. */
  scheme: string | null;
  /** The host as written, with no brackets and no user name. */
  address: string;
  port: number | null;
}

/** Mirrors `vnc_store::VaultItem`: one login, without its password. */
export interface VaultItem {
  id: string;
  name: string;
  username: string | null;
  /** The machines its login links name, in item order. */
  targets: VaultTarget[];
  /** A target names the host the search was made for. */
  matchesHost: boolean;
}

/** Mirrors `vnc_store::VaultNear`: the host a search ranks items for. */
export interface VaultNear {
  address: string;
  port?: number | null;
}

/** The shell's event for a connect that needed a locked provider. */
export const SECRET_PROVIDER_LOCKED = "secret-provider-locked";
/** A window event that opens the unlock dialog for `detail.provider`. */
export const OPEN_PROVIDER_UNLOCK = "deskvnc:open-provider-unlock";

export function secretProviders(): Promise<ProviderInfo[]> {
  return safeInvoke<ProviderInfo[]>("secret_providers", undefined, []);
}

/** Throws with the provider's own sentence on a wrong master password. */
export async function unlockSecretProvider(provider: string, masterPassword: string): Promise<void> {
  await mustInvoke("unlock_secret_provider", { provider, masterPassword });
}

export async function lockSecretProvider(provider: string): Promise<void> {
  await mustInvoke("lock_secret_provider", { provider });
}

/**
 * Logins matching `query`, those for the `near` host first. With `query`
 * blank, only the logins for the `near` host. Throws when the provider is
 * locked or failed.
 */
export function searchSecretProvider(
  provider: string,
  query: string,
  near?: VaultNear | null,
): Promise<VaultItem[]> {
  return mustInvoke<VaultItem[]>("search_secret_provider", { provider, query, near: near ?? null });
}

/** The reference a picked item becomes. */
export function vaultRefFromItem(provider: string, item: VaultItem): VaultRef {
  return { provider, itemId: item.id, itemName: item.name || null };
}

/** The link schemes that name each protocol, in the order they are tried. */
const PROTOCOL_SCHEMES: Record<ProtocolKind, readonly string[]> = {
  rdp: ["rdp", "rdps"],
  ssh: ["ssh"],
  vnc: ["vnc", "vncs", "rfb"],
  boundary: [],
};

/**
 * The address (and port) a picked item gives a host that has none yet.
 *
 * The item's links are tried for the host's protocol first, then a link with
 * no scheme, then any other. The port is taken only from a link of the host's
 * own protocol or one with no scheme: the 443 of an https link is not where
 * Remote Desktop listens. The result goes through the editor's own parser, so
 * a VNC display number reads as it would typed into Address.
 */
export function addressFromItem(
  item: VaultItem,
  protocol: ProtocolKind,
): { address: string; port: number | null } | null {
  const own = PROTOCOL_SCHEMES[protocol];
  const order = (t: VaultTarget): number =>
    t.scheme !== null && own.includes(t.scheme) ? 0 : t.scheme === null ? 1 : 2;
  const target = [...item.targets].sort((a, b) => order(a) - order(b))[0];
  if (!target) return null;
  const port = order(target) < 2 ? target.port : null;
  const addr = target.address;
  const text = (addr.includes(":") ? `[${addr}]` : addr) + (port ? `:${port}` : "");
  const parsed = parseConnectTarget(text, protocol);
  if (!parsed.ok) return null;
  return { address: parsed.target.address, port: parsed.target.explicitPort ? parsed.target.port : null };
}

/** Whether an Unlock button makes sense for this provider right now. */
export function canUnlock(p: ProviderInfo): boolean {
  return p.state === "locked";
}

/** One plain sentence about a provider's state, for Preferences and the editor. */
export function describeProvider(p: ProviderInfo): string {
  const who = p.account ? ` as ${p.account}` : "";
  switch (p.state) {
    case "ready":
      return `Unlocked${who}. Saved credentials kept in it sign in without asking.`;
    case "locked":
      return `Signed in${who} and locked. Unlock it to use the passwords it holds.`;
    case "signed-out":
      return p.detail ?? "Nobody is signed in to it on this computer.";
    case "not-installed":
      return p.detail ?? "Its command line client is not installed on this computer.";
    case "error":
      return p.detail ? `It could not be read: ${p.detail}` : "It could not be read.";
  }
}

/** How an item reads in the picker: its name, and who it signs in as. */
export function itemLabel(item: Pick<VaultItem, "name" | "username">): string {
  return item.username ? `${item.name} (${item.username})` : item.name;
}

/** The shell's message for a provider that needs its master password. */
export function isProviderLockedError(err: unknown): boolean {
  return /is locked; unlock it/i.test(String(err));
}
