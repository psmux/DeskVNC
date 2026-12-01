/**
 * Keeping a machine that was opened without a saved host.
 *
 * Quick connect, a typed address, a machine from Nearby, an agent's `dvv open`
 * by address: each one opens a session with no host behind it. Right clicking
 * that session's tab offers "Add to saved hosts", and the dialog it opens
 * turns the session into a saved host and the tab into a tab of that host.
 * A tab of a machine that is already saved, by hand or by the automatic save,
 * offers "Edit saved host": the same dialog, to name the host and keep the
 * password this session used.
 *
 * The rules (which tab qualifies, what the dialog starts with, what gets
 * saved) live here, away from the plumbing, so they can be tested.
 */
import type { SessionParams } from "../hooks/useSession";
import { autoSaveProfile, canAutoSave, findSavedHost, sameAddress } from "./autoSave";
import type { DiscoveredHost, HostProfile } from "./types";
import { t } from "../i18n";

/**
 * What the shell says about the credentials a session used, from
 * `session_credential_state`. Never the secret, only whether there is one.
 */
export interface SessionCredentialState {
  /** The session signed in with a password typed at the prompt, and the server took it. */
  used: boolean;
  /** That prompt also carried a user name. */
  hasUsername: boolean;
  /** "Remember" was ticked at that prompt. */
  remembered: boolean;
}

export const NO_CREDENTIALS: SessionCredentialState = {
  used: false,
  hasUsername: false,
  remembered: false,
};

/** Read whatever the shell sent defensively: an older shell sends nothing. */
export function parseCredentialState(raw: unknown): SessionCredentialState {
  if (!raw || typeof raw !== "object") return NO_CREDENTIALS;
  const r = raw as Record<string, unknown>;
  const used = r.used === true;
  return {
    used,
    hasUsername: used && r.hasUsername === true,
    remembered: used && r.remembered === true,
  };
}

/**
 * What a tab's right click menu offers for keeping its machine.
 *
 * Boundary is offered too, unlike in the automatic save, because only the
 * person can tell a computer worth keeping from one time help: a session
 * opened by machine ID (`id` or `id@host[:port]`) can be added, and one of a
 * saved Boundary host can be edited. A session reached through an invitation
 * has only a prepared stand in for an address, which names no computer, so it
 * offers nothing.
 *
 * "add": the session has no saved host behind it, so the person can make one.
 * "edit": the session belongs to a saved host, and the person can name it and
 * keep the password the session used. That host is often one the automatic
 * save made, opened again from the Library or by an agent asking for it by
 * name. The person never named it, so the tab still has to offer a way to.
 *
 * A session whose host is missing from the list (deleted, or the list not
 * read yet) is offered "add", and the dialog finds the host by address if
 * there is one.
 */
export type TabHostAction = { kind: "add" } | { kind: "edit"; host: HostProfile };

export function tabHostAction(
  params: Pick<SessionParams, "profileId" | "address" | "protocol">,
  hosts: readonly HostProfile[],
): TabHostAction | null {
  const address = (params.address ?? "").trim();
  if (address === "") return null;
  if (params.protocol === "boundary") return boundaryTabHostAction(params.profileId, address, hosts);
  if (!canAutoSave(params.protocol)) return null;
  if (params.profileId === null) return { kind: "add" };
  const host = hosts.find((h) => h.id === params.profileId);
  return host ? { kind: "edit", host } : { kind: "add" };
}

/** A Boundary address that names a computer: its machine ID, alone or before `@host[:port]`. */
const BOUNDARY_MACHINE = /^[0-9a-f]{64}(?:@.+)?$/i;

function boundaryTabHostAction(
  profileId: string | null,
  address: string,
  hosts: readonly HostProfile[],
): TabHostAction | null {
  const host = profileId === null ? undefined : hosts.find((h) => h.id === profileId);
  if (host) return { kind: "edit", host };
  return BOUNDARY_MACHINE.test(address) ? { kind: "add" } : null;
}

/** The menu item's words for each action. */
export function tabHostLabel(action: TabHostAction): string {
  return action.kind === "add" ? t("Add to saved hosts") : t("Edit saved host");
}

/**
 * The session a tab's menu item acts on, and what it offers: the session in
 * its focused pane, which is also the one the tab is named after. Null when
 * the tab offers nothing.
 */
export function tabHostTargetOf<S extends { params: SessionParams }>(
  focusedSessionId: string | null,
  sessions: Readonly<Record<string, S>>,
  hosts: readonly HostProfile[],
): { session: S; action: TabHostAction } | null {
  if (!focusedSessionId) return null;
  const session = sessions[focusedSessionId];
  if (!session) return null;
  const action = tabHostAction(session.params, hosts);
  return action ? { session, action } : null;
}

/**
 * The name the dialog starts with: what the server calls its desktop (which
 * is what the tab shows), and the address when that says nothing more.
 */
export function suggestedName(title: string, address: string): string {
  const name = title.trim();
  if (name === "" || name === "New pane" || sameAddress(name, address)) return address.trim();
  return name;
}

/**
 * The saved host the dialog should point at instead of making a second one.
 * Same address and port is the test, whatever protocol it was saved under:
 * two hosts on one endpoint is the duplicate the person would trip over.
 */
export function existingHostFor(
  hosts: readonly HostProfile[],
  params: Pick<SessionParams, "address" | "port">,
): HostProfile | null {
  return findSavedHost(hosts, {
    address: params.address ?? "",
    port: params.port,
    protocol: null,
    explicitPort: true,
  });
}

/** Whether "Also save" starts ticked: only when the person asked at the prompt. */
export function saveCredentialsByDefault(creds: SessionCredentialState): boolean {
  return creds.used && creds.remembered;
}

/** The checkbox's words, which say exactly what will be kept. */
export function credentialsLabel(creds: SessionCredentialState): string {
  return creds.hasUsername
    ? t("Also save the user name and password used for this session")
    : t("Also save the password used for this session");
}

/**
 * The new host, built the way the automatic save builds one, so the two never
 * disagree: same protocol, address and port as the session, and the default
 * settings an unsaved session connects with (a host with no settings stored
 * gets exactly those defaults). Discovery's hints come along when it saw the
 * machine. Only the name is the person's.
 */
export function newHostForSession(input: {
  params: Pick<SessionParams, "address" | "port" | "protocol">;
  name: string;
  discovered: DiscoveredHost | null;
}): HostProfile {
  const address = (input.params.address ?? "").trim();
  const profile = autoSaveProfile({
    protocol: input.params.protocol,
    address,
    port: input.params.port,
    desktopName: null,
    discovered: input.discovered,
  });
  const name = input.name.trim();
  return { ...profile, friendlyName: name === "" ? address : name };
}

/**
 * The existing host, renamed if the person changed the name. Every setting it
 * already has is kept: those were chosen on purpose, and this session only
 * ran on defaults.
 */
export function updatedHost(existing: HostProfile, name: string): HostProfile {
  const trimmed = name.trim();
  if (trimmed === "" || trimmed === existing.friendlyName) return existing;
  return { ...existing, friendlyName: trimmed };
}
