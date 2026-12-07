/**
 * Password managers a saved credential can keep its login in.
 *
 * DeskVNC's own store (the system keychain, see `credentialStore.ts`) holds
 * what somebody typed into it. A provider is the other direction: the login
 * already lives in Bitwarden, and the saved credential only says which item
 * it is. That is `SavedCredential.vault`: a provider id, an item id and the
 * item's name for display. No secret.
 *
 * A provider exists only once the person adds it in Preferences. Until then
 * `secret_providers` answers [] and the shell starts nothing, and nothing in
 * this file asks about a provider that list did not name.
 *
 * The webview never sees a password from a provider. The master password is
 * typed only in the provider's own unlock window (`ProviderUnlockWindow`),
 * which the shell opens with `request_secret_provider_unlock`. The main
 * window can list the providers, search for an item (ids, names, user names
 * and the machines its links name), and manage what was added. The shell
 * fetches the login itself when a session connects.
 */
import { mustInvoke, safeInvoke } from "./tauri";
import { parseConnectTarget } from "./address";
import type { ProtocolKind } from "./types";

/** `secret_providers` state, as the shell sends it. */
export type ProviderState = "ready" | "locked" | "signedOut" | "notInstalled" | "error";

/** One provider the person added. `secret_providers` lists only these. */
export interface ProviderInfo {
  id: string;
  name: string;
  state: ProviderState;
  /** The account signed in, when the provider says. */
  account: string | null;
  /** A sentence from the shell when the state alone does not say enough. */
  detail: string | null;
  /** It locks itself after this many minutes unused. */
  idleLockMinutes?: number;
  /** The program it runs, as it was added. Not a secret; Change starts from it. */
  program?: string;
}

/** One provider this build ships, from `secret_provider_catalog`. Starts nothing. */
export interface CatalogEntry {
  id: string;
  name: string;
}

/** An item the person approved for a host, from `secret_provider_bindings`. */
export interface ProviderBinding {
  provider: string;
  itemId: string;
  itemName: string | null;
  address: string;
  port: number;
  /** The gateway (an SSH tunnel's, or an RD Gateway) the approval was given through; null for a direct connect. */
  via?: { address: string; port: number } | null;
}

/** One box of the unlock window. */
export interface UnlockField {
  id: string;
  label: string;
  kind: "secret" | "text" | "filePath";
}

/** What the unlock window asks for: fields, or nothing because the provider's own app asks. */
export type UnlockPrompt =
  | { name?: string; kind: "delegated" }
  | { name?: string; kind: "fields"; fields: UnlockField[] };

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

/** Auto lock for a newly added provider, in minutes. */
export const DEFAULT_IDLE_LOCK_MINUTES = 15;
/** `vnc_store::providers::MAX_IDLE_LOCK_MINUTES`. */
export const MAX_IDLE_LOCK_MINUTES = 1440;

/** The shell's answer when the person cancels its native add confirmation. */
export const PROVIDER_ADD_CANCELLED = "provider-add-cancelled";

/** The query parameter that makes a window the unlock window for one provider. */
export const PROVIDER_UNLOCK_PARAM = "providerUnlock";

/**
 * The provider whose unlock window this is, or null for every other window.
 * Only a plain id counts.
 */
export function unlockWindowProvider(search: string = window.location.search): string | null {
  const id = new URLSearchParams(search).get(PROVIDER_UNLOCK_PARAM);
  return id && /^[a-z][a-z0-9_-]{0,63}$/.test(id) ? id : null;
}

/**
 * Whether this is the main window. Session windows and unlock windows never
 * search a vault. The shell refuses them as well; this keeps them from
 * asking at all.
 */
export function inMainWindow(search: string = window.location.search): boolean {
  const q = new URLSearchParams(search);
  return !q.has("sessionId") && !q.has(PROVIDER_UNLOCK_PARAM);
}

/**
 * Which kind of window this page is: a session window, a password manager's
 * unlock window, or the main window. A `providerUnlock` parameter with a bad
 * id is still an unlock window (one that shows nothing), never the main one.
 */
export function windowKind(search: string = window.location.search): "session" | "unlock" | "main" {
  const q = new URLSearchParams(search);
  if (q.has("sessionId")) return "session";
  if (q.has(PROVIDER_UNLOCK_PARAM)) return "unlock";
  return "main";
}

/** The providers the person added. [] when there are none, and then the shell starts nothing. */
export function secretProviders(): Promise<ProviderInfo[]> {
  return safeInvoke<ProviderInfo[]>("secret_providers", undefined, []);
}

/** Every provider this build ships. Static data, starts nothing. */
export function secretProviderCatalog(): Promise<CatalogEntry[]> {
  return mustInvoke<CatalogEntry[]>("secret_provider_catalog");
}

/** Where the provider's program seems to be, as a suggestion for the add form. */
export function detectSecretProviderProgram(provider: string): Promise<string | null> {
  return safeInvoke<string | null>("detect_secret_provider_program", { provider }, null);
}

/**
 * Add a provider. The shell asks the person in a native dialog first, and a
 * cancel there throws `provider-add-cancelled` (see {@link isCancelled}).
 */
export async function addSecretProvider(provider: string, program: string, idleLockMinutes: number): Promise<void> {
  await mustInvoke("add_secret_provider", { provider, program, idleLockMinutes });
}

/** Remove a provider. The shell confirms in a native dialog first. */
export async function removeSecretProvider(provider: string): Promise<void> {
  await mustInvoke("remove_secret_provider", { provider });
}

/**
 * Have the shell open (or bring forward) the provider's unlock window. The
 * master password is typed there and in no other window.
 */
export async function requestSecretProviderUnlock(provider: string): Promise<void> {
  await mustInvoke("request_secret_provider_unlock", { provider });
}

/** What the unlock window asks for. Unlock windows only. */
export function secretProviderUnlockPrompt(provider: string): Promise<UnlockPrompt> {
  return mustInvoke<UnlockPrompt>("secret_provider_unlock_prompt", { provider });
}

/** Unlock with the unlock window's fields. Throws with the provider's own sentence on failure. */
export async function unlockSecretProvider(provider: string, fields: Record<string, string>): Promise<void> {
  await mustInvoke("unlock_secret_provider", { provider, fields });
}

export async function lockSecretProvider(provider: string): Promise<void> {
  await mustInvoke("lock_secret_provider", { provider });
}

/** The hosts items were approved for. */
export function secretProviderBindings(): Promise<ProviderBinding[]> {
  return safeInvoke<ProviderBinding[]>("secret_provider_bindings", undefined, []);
}

export async function revokeSecretProviderBinding(b: ProviderBinding): Promise<void> {
  await mustInvoke("revoke_secret_provider_binding", {
    provider: b.provider,
    itemId: b.itemId,
    address: b.address,
    port: b.port,
    via: b.via ?? null,
  });
}

/** A native confirmation the person answered with Cancel or No. Nothing to report. */
export function isCancelled(err: unknown): boolean {
  const s = String(err).toLowerCase();
  return /provider-[a-z]+-cancelled/.test(s);
}

/**
 * Logins matching `query`, those for the `near` host first. With `query`
 * blank, only the logins for the `near` host. Throws when the provider is
 * locked or failed. Main window only.
 */
export function searchSecretProvider(
  provider: string,
  query: string,
  near?: VaultNear | null,
): Promise<VaultItem[]> {
  if (!inMainWindow()) return Promise.reject(new Error("Only the main window searches a password manager."));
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

/** " It locks itself after 15 minutes unused." or nothing. */
function idleLine(p: ProviderInfo): string {
  const m = p.idleLockMinutes;
  if (!m) return "";
  return m === 1 ? " It locks itself after a minute unused." : ` It locks itself after ${m} minutes unused.`;
}

/** One plain sentence about a provider's state, for Preferences and the editor. */
export function describeProvider(p: ProviderInfo): string {
  const who = p.account ? ` as ${p.account}` : "";
  switch (p.state) {
    case "ready":
      // Only where the item's links name the computer. Anywhere else the
      // shell asks first, once per computer.
      return `Unlocked${who}. A saved credential kept in it signs in without asking on the computers its item's links name, and asks first anywhere else.${idleLine(p)}`;
    case "locked":
      return `Signed in${who} and locked. Unlock it to use the passwords it holds.`;
    case "signedOut":
      return p.detail ?? "Nobody is signed in to it on this computer.";
    case "notInstalled":
      return p.detail ?? "Its program is not at the path it was added with.";
    case "error":
      return p.detail ? `It could not be read: ${p.detail}` : "It could not be read.";
  }
}

/** How an item reads in the picker: its name, and who it signs in as. */
export function itemLabel(item: Pick<VaultItem, "name" | "username">): string {
  return item.username ? `${item.name} (${item.username})` : item.name;
}

/**
 * The provider a connect failure names, from the shell's
 * `provider-locked:<id> sentence` form (also used for
 * `provider-binding-refused` and `provider-removed`). The shell keeps the id
 * to `a-z0-9-`; anything else, or `unknown`, gives null.
 */
export function providerIdFromError(err: unknown): string | null {
  const m = /provider-(?:locked|binding-refused|removed):([a-z0-9-]+)/.exec(String(err));
  if (!m || m[1] === "unknown") return null;
  return m[1];
}

/** A search or connect that found the provider locked. */
export function isProviderLockedError(err: unknown): boolean {
  const s = String(err);
  return /provider-locked/i.test(s) || /is locked; unlock it/i.test(s);
}
