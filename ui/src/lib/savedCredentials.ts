/**
 * Saved credentials (issue #98): a named user name and password, or a user
 * name and SSH key file, that any number of hosts sign in with. A host names
 * one by `credentialId`; changing the saved credential changes every host
 * that names it on its next connect.
 *
 * The webview never holds a saved password. `save_saved_credential` takes
 * one, the list says only `hasSecret`, exactly as a host's own password
 * works. A credential can instead be kept in a password manager (`vault`):
 * then DeskVNC holds only which item it is, and the shell reads the user
 * name and password from the item at each connect. The rules the editor and
 * the manager share are pure functions here so they can be tested without
 * rendering.
 */
import { mustInvoke, safeInvoke } from "./tauri";
import { hostProtocol, type HostProfile, type ProtocolKind } from "./types";
import { isLockedError, type SaveOutcome } from "./credentialStore";
import type { VaultRef } from "./secretProviders";
import { providerName } from "./providerStore";
import { t, tn } from "../i18n";

export type SavedCredentialKind = "password" | "ssh-key";

/** Mirrors `vnc_store::CredentialProfile`. Never carries a secret. */
export interface SavedCredential {
  id: string;
  name: string;
  /** Plain string for the same reason `HostProfile.protocol` is one. */
  kind: string;
  username: string | null;
  domain: string | null;
  keyPath: string | null;
  hasSecret: boolean;
  /**
   * The password manager item it signs in with, or null when DeskVNC keeps
   * its secret. Optional because a shell older than this does not send it.
   */
  vault?: VaultRef | null;
  createdAt: number;
  updatedAt: number;
}

export function blankSavedCredential(kind: SavedCredentialKind = "password"): SavedCredential {
  return {
    id: crypto.randomUUID(),
    name: "",
    kind,
    username: null,
    domain: null,
    keyPath: null,
    hasSecret: false,
    vault: null,
    createdAt: 0,
    updatedAt: 0,
  };
}

/**
 * Whether a saved credential can sign in to a host speaking `protocol`. The
 * same rule as `CredentialProfile::fits` in Rust: a password works for VNC,
 * Remote Desktop and SSH, a key for SSH only, and nothing for Boundary.
 */
export function credentialFits(c: Pick<SavedCredential, "kind">, protocol: ProtocolKind): boolean {
  if (c.kind === "password") return protocol === "vnc" || protocol === "rdp" || protocol === "ssh";
  if (c.kind === "ssh-key") return protocol === "ssh";
  return false;
}

/**
 * The name offered for a login saved as a saved credential (issue #135):
 * `user@address`, or the address alone when no user name was given.
 */
export function defaultCredentialName(user: string, address: string): string {
  const u = user.trim();
  const a = address.trim();
  return u && a ? `${u}@${a}` : u || a;
}

/** The credentials the editor offers for this protocol, by name. */
export function credentialsFor(all: SavedCredential[], protocol: ProtocolKind): SavedCredential[] {
  return all
    .filter((c) => credentialFits(c, protocol))
    .sort((a, b) => a.name.localeCompare(b.name, undefined, { sensitivity: "base" }));
}

/** The hosts that sign in with this credential, by name. */
export function hostsUsing(credentialId: string, hosts: HostProfile[]): HostProfile[] {
  return hosts
    .filter((h) => h.credentialId === credentialId)
    .sort((a, b) => a.friendlyName.localeCompare(b.friendlyName, undefined, { sensitivity: "base" }));
}

/**
 * The saved credential a host signs in with, or `null` when it keeps its own
 * or names one that is gone or no longer fits its protocol. Rust resolves
 * the same way, so the editor and the connect never disagree.
 */
export function linkedCredential(host: HostProfile, all: SavedCredential[]): SavedCredential | null {
  if (!host.credentialId) return null;
  const c = all.find((x) => x.id === host.credentialId);
  return c && credentialFits(c, hostProtocol(host)) ? c : null;
}

/** Whether its user name and password are kept in a password manager. */
export function isInVault(c: Pick<SavedCredential, "vault">): boolean {
  return Boolean(c.vault);
}

/** How a credential reads in a picker: its name, and where it is kept. */
export function credentialLabel(c: Pick<SavedCredential, "name" | "vault">): string {
  return c.vault ? t("{name} ({provider})", { name: c.name, provider: providerName(c.vault.provider) }) : c.name;
}

/** Whether a host will connect without asking: its own password, or a
 *  saved credential with a secret or kept in a password manager. Drives the
 *  key icon. */
export function hostHasSavedSecret(host: HostProfile, all: SavedCredential[]): boolean {
  const c = linkedCredential(host, all);
  return host.hasPassword || Boolean(c && (c.hasSecret || isInVault(c)));
}

/**
 * One line under the picker saying what the host will sign in as.
 *
 * `added` is the ids of the password managers the person added, once that
 * list is known (see `useAddedProviderIds`). A credential that names one not
 * in it says that it was removed, rather than that it signs in with it.
 */
export function describeCredential(c: SavedCredential, added?: readonly string[] | null): string {
  if (c.vault) {
    const provider = providerName(c.vault.provider);
    if (added && !added.includes(c.vault.provider)) {
      return c.vault.itemName
        ? t(
            "Signed in with the {provider} item {item}, but {provider} was removed from DeskVNC. Edit it to choose again, or keep the login in DeskVNC.",
            { provider, item: c.vault.itemName },
          )
        : t(
            "Signed in with a {provider} item, but {provider} was removed from DeskVNC. Edit it to choose again, or keep the login in DeskVNC.",
            { provider },
          );
    }
    return c.vault.itemName
      ? t("Signs in with the {provider} item {item}.", { provider, item: c.vault.itemName })
      : t("Signs in with a {provider} item.", { provider });
  }
  const user = c.username?.trim()
    ? c.domain?.trim()
      ? `${c.domain.trim()}\\${c.username.trim()}`
      : c.username.trim()
    : null;
  if (c.kind === "ssh-key") {
    const key = c.keyPath?.split(/[\\/]/).pop();
    if (!key) return t("No key file is chosen yet.");
    return user
      ? t("Signs in as {user} with the key {key}.", { user, key })
      : t("Signs in as the same user as this computer with the key {key}.", { key });
  }
  if (user) {
    return c.hasSecret
      ? t("Signs in as {user} with its saved password.", { user })
      : t("Signs in as {user} and asks for the password when you connect.", { user });
  }
  return c.hasSecret
    ? t("Asks for the user name if the computer wants one, and uses its saved password.")
    : t("Asks for the user name and password when you connect.");
}

/**
 * What deleting a credential does, in words, for the confirm dialog. The
 * hosts are named so nobody finds out later which machines stopped
 * connecting.
 */
export function deleteSummary(c: SavedCredential, using: HostProfile[]): string {
  // A credential kept in a password manager has no password in DeskVNC to
  // remove, and is never copied onto its hosts, so it says neither. What it
  // says instead is that the vault item stays as it is.
  if (c.vault) {
    const untouched = t("Nothing is removed from {provider}.", { provider: providerName(c.vault.provider) });
    if (using.length === 0) return `${t("No host uses {name}.", { name: c.name })} ${untouched}`;
    return `${hostsLine(using)} ${t("They ask for a user name and password on their next connect.")} ${untouched}`;
  }
  if (using.length === 0) {
    return t("No host uses {name}. Deleting it removes its saved password too.", { name: c.name });
  }
  return `${hostsLine(using)} ${t(
    "Keep a copy on each host and they connect as before, each with its own copy that no longer follows changes. Otherwise they ask for a user name and password on their next connect.",
  )}`;
}

/** "3 hosts use it: A, B, C." with at most five names. */
function hostsLine(using: HostProfile[]): string {
  const names = using.map((h) => h.friendlyName || h.address);
  const list =
    names.length <= 5
      ? names.join(", ")
      : t("{names} and {more} more", { names: names.slice(0, 5).join(", "), more: names.length - 5 });
  return tn(using.length, "1 host uses it: {list}.", "{count} hosts use it: {list}.", { list });
}

export function listSavedCredentials(): Promise<SavedCredential[]> {
  return safeInvoke<SavedCredential[]>("list_saved_credentials", undefined, []);
}

/**
 * Save a credential and, when `secret` is not empty, its password or key
 * passphrase. A locked encrypted file is not a failure: the shell keeps the
 * secret and the unlock dialog writes it.
 */
export async function saveSavedCredential(
  credential: SavedCredential,
  secret: string,
): Promise<{ saved: SavedCredential | null; outcome: SaveOutcome }> {
  try {
    const saved = await mustInvoke<SavedCredential>("save_saved_credential", {
      credential,
      secret: secret || null,
    });
    return { saved, outcome: "saved" };
  } catch (err) {
    if (isLockedError(err)) return { saved: null, outcome: "waiting-for-unlock" };
    throw err;
  }
}

export function deleteSavedCredential(credentialId: string, keepOnHosts: boolean): Promise<string[]> {
  return mustInvoke<string[]>("delete_saved_credential", { credentialId, keepOnHosts });
}
