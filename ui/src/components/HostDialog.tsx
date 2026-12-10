/** Add/Edit host dialog with progressive disclosure (PRD/11 §3.3). */
import { useEffect, useMemo, useState, type ReactNode } from "react";
import type {
  HostGroup,
  HostProfile,
  HostTag,
  OsHint,
  ProtocolKind,
  QualityPreset,
  ScalingMode,
  FilesLoginSettings,
  SshTunnelSettings,
} from "../lib/types";
import {
  DEFAULT_PORT,
  HOST_PROTOCOLS,
  blankFilesLogin,
  blankSshTunnel,
  hostProtocol,
  parseSshTunnel,
  protocolName,
} from "../lib/types";
import type { RdpGateway, RdpResolution, RdpSettings } from "../lib/rdp";
import { blankGateway } from "../lib/rdp";
import { rdpDefaults } from "../lib/rdpDefaults";
import {
  blankRdpSettings,
  parseRdpSettings,
  RDP_FIXED_SIZES,
  RDP_MAX_DIM,
  RDP_MIN_DIM,
} from "../lib/rdp";
import type { MultiplexerKind, SshAuthKind, SshSettings } from "../lib/ssh";
import { blankSshSettings, parseSshSettings } from "../lib/ssh";
import { sshDefaults } from "../lib/sshDefaults";
import type { LocalKeys } from "../lib/tauri";
import {
  hasSavedPassword,
  pickPrivateKeyFile,
  savedUserNames,
  sshListLocalKeys,
  sshListWslDistros,
} from "../lib/tauri";
import { MOCK_LOCAL_KEYS, useMockData } from "../lib/mock";
import { portOnProtocolChange, portWasTouched, vncTakesUsername } from "../lib/hostDraft";
import { parseConnectTarget } from "../lib/address";
import { addressFromItem, type VaultItem, type VaultNear, type VaultRef } from "../lib/secretProviders";
import { providerName } from "../lib/providerStore";
import { VaultItemPicker, useAddedProviderIds, useProviders } from "./PasswordSource";
import {
  blankSavedCredential,
  credentialFits,
  credentialLabel,
  credentialsFor,
  defaultCredentialName,
  describeCredential,
  listSavedCredentials,
  saveSavedCredential,
  type SavedCredential,
  type SavedCredentialKind,
} from "../lib/savedCredentials";
import { Dialog, Select } from "./primitives";
import { macSessionOptions, parseMacSessionPref, type MacSessionPref } from "../lib/macSession";
import { IconChevronDown, IconChevronRight } from "./icons";
import { classNames } from "../lib/util";
import { t, useT } from "../i18n";
import { useKeptInFile } from "../lib/credentialStore";
import { ForgetPasswordInline } from "./ForgetPassword";

export interface HostDraft {
  id?: string;
  friendlyName: string;
  protocol: ProtocolKind;
  address: string;
  port: number;
  groupId: string | null;
  tagIds: string[];
  osHint: OsHint;
  password: string;
  hasPassword: boolean;
  securityPref: string | null;
  /** macOS Screen Sharing: which session to take when someone is at the Mac. */
  macSession: MacSessionPref;
  qualityPref: QualityPreset;
  scalingMode: ScalingMode;
  keyboardMode: string;
  passthrough: boolean;
  /** Parsed `sshTunnel` blob; `null` when the host has never configured one. */
  sshTunnel: SshTunnelSettings | null;
  /**
   * SSH passphrase (or key passphrase) to save. Like `password`, write-only:
   * empty means "leave whatever is in the keychain alone", and nothing stored
   * is ever read back into the dialog.
   */
  sshPassphrase: string;
  /**
   * The Files panel's SSH user on a VNC or RDP host (issue #135), written on
   * save as `StoredCredentials.sftpUser`. Seeded blank and filled from the
   * keychain like the other user names; blank keeps what is stored.
   */
  sftpUser: string;
  /** That login's password or key passphrase. Write-only, blank keeps it. */
  sftpPassword: string;
  wolMac: string | null;
  /**
   * UI-only: this MAC came from discovery, not from the stored profile. Drives
   * the "we filled this in for you" hint and opens the Advanced section, so an
   * auto-filled value is never applied out of sight. Never persisted.
   */
  macFromDiscovery?: boolean;
  /**
   * UI-only: what importing a `.rdp` file could not carry across, in
   * sentences, shown above the form so the person reads them before saving.
   * Never persisted.
   */
  importNotes?: string[];

  /** Parsed `rdpSettings` blob; `null` for a VNC host. */
  rdp: RdpSettings | null;
  /**
   * RDP account name, written on save alongside the password.
   *
   * Seeded blank, then filled in for a saved host from `saved_user_names`
   * once the dialog opens. A blank box still means "keep what is stored",
   * the same as the password box, which is never filled in.
   */
  rdpUser: string;
  /** Logon domain, part of the stored credential rather than the profile
   *  blob's `domain`. Blank means "leave what is stored alone". */
  rdpDomain: string;
  /**
   * "This account has no password" (issue #124). Ticked, the save stores the
   * RDP password as an explicit blank, which is not the same as nothing
   * saved: nothing saved still asks at connect time, the blank signs in with
   * an empty password. Absent means unticked.
   */
  rdpNoPassword?: boolean;
  /**
   * UI-only: the keychain already holds that explicit blank. Unticking the
   * box with nothing typed then forgets it, so the next connect asks again.
   * Never persisted.
   */
  rdpBlankSaved?: boolean;
  /**
   * The RD Gateway account's password, for a gateway with an account of its
   * own. Written on save as `StoredCredentials.rdgPassword`, never into the
   * profile. Seeded blank like every password box: blank means "keep what is
   * stored".
   */
  rdgPassword: string;
  /** Parsed `sshSettings` blob; `null` for a non-SSH host. */
  ssh: SshSettings | null;
  /**
   * SSH account name, written on save alongside the password as
   * `StoredCredentials.sshUser`.
   *
   * Seeded BLANK even for a saved host, for the same reason `rdpUser` is:
   * there is no `get_password`, so blank carries the "leave what is stored
   * alone" affordance rather than "connect as nobody". An empty value here
   * is also a legitimate END state, not just a placeholder: the Rust side
   * reads a blank `sshUser` as "the same account as this computer", so a
   * host that never sets this field is not missing anything.
   */
  sshUser: string;
  /**
   * VNC account name, for the security types that sign in with one (see
   * `vncTakesUsername`), written on save as `StoredCredentials.vencryptUser`.
   *
   * Seeded BLANK even for a saved host, for the same reason `rdpUser` is.
   * Blank is also a legitimate end state: the connect path then asks for the
   * name at the prompt, as it always has.
   */
  vncUser: string;
  /**
   * UI-only: the user has deliberately set the port, so switching protocol
   * must not move it. Never persisted.
   */
  portTouched?: boolean;
  /**
   * The saved credential this host signs in with, or null for one it keeps
   * itself. While set, the user name and password boxes above are not shown
   * and not saved.
   */
  credentialId: string | null;
}

export function draftFromHost(h: HostProfile | null, prefill?: Partial<HostDraft>): HostDraft {
  const protocol: ProtocolKind = h ? hostProtocol(h) : (prefill?.protocol ?? "vnc");
  return {
    id: h?.id,
    friendlyName: h?.friendlyName ?? prefill?.friendlyName ?? "",
    protocol,
    address: h?.address ?? prefill?.address ?? "",
    port: h?.port ?? prefill?.port ?? DEFAULT_PORT[protocol],
    groupId: h?.groupId ?? null,
    tagIds: h?.tags ?? [],
    osHint: h?.osHint ?? prefill?.osHint ?? "unknown",
    password: "",
    hasPassword: h?.hasPassword ?? false,
    securityPref: h?.securityPref ?? null,
    macSession: parseMacSessionPref(h?.macSession),
    qualityPref: h?.qualityPref ?? "auto",
    scalingMode: h?.scalingMode ?? "aspect-fit",
    keyboardMode: h?.keyboardMode ?? "auto",
    passthrough: h?.passthrough ?? false,
    sshTunnel: parseSshTunnel(h?.sshTunnel),
    sshPassphrase: "",
    sftpUser: "",
    sftpPassword: "",
    // Falls through to the prefill so a MAC learned by discovery survives into
    // the draft, both for a brand-new host and for a saved one that has none.
    wolMac: h?.wolMac ?? prefill?.wolMac ?? null,
    macFromDiscovery: !h?.wolMac && Boolean(prefill?.wolMac),
    importNotes: prefill?.importNotes,
    // A new host starts from the Preferences defaults; a saved one is read
    // back verbatim, because its own settings are the answer.
    rdp: protocol === "rdp" ? (parseRdpSettings(h?.rdpSettings) ?? newRdpSettings()) : null,
    rdpUser: "",
    rdpDomain: "",
    rdgPassword: "",
    ssh: protocol === "ssh" ? (parseSshSettings(h?.sshSettings) ?? newSshSettings()) : null,
    sshUser: "",
    vncUser: "",
    portTouched: portWasTouched(h),
    credentialId: h?.credentialId ?? null,
  };
}

/** A note from the importer, which writes them in lower case for joining,
 *  as a sentence on its own line. */
function sentence(note: string): string {
  const s = note.trim();
  if (!s) return s;
  const capital = s[0].toUpperCase() + s.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/** A blank set of RDP settings with the Preferences defaults applied. */
function newRdpSettings(): RdpSettings {
  return { ...blankRdpSettings(), ...rdpDefaults() };
}

/** A blank set of SSH settings with the Preferences defaults applied. */
function newSshSettings(): SshSettings {
  return { ...blankSshSettings(), ...sshDefaults() };
}

/** Either of the Security disclosure's switches is already on. */
function securityIsOn(d: HostDraft): boolean {
  return d.protocol === "rdp" && (d.rdp?.nla === "allow-fallback" || d.rdp?.legacyTls === true);
}

/**
 * What a protocol offers, so a field can ask "does this protocol have
 * this?" instead of "is this RDP?".
 *
 * A gate built around one protocol reads correctly for two: `!isRdp` meant
 * "the VNC-only field" back when RDP was the only other option. It reads
 * wrong for three, because SSH is not RDP either, and `!isRdp` would let a
 * VNC-only control reappear for it. Keying the lookup on every member of
 * `ProtocolKind` means TypeScript checks it against the type, so a fourth
 * protocol added without a row here is a compile error rather than a field
 * that silently reappears for it.
 */
interface ProtocolCaps {
  /**
   * Has a remote desktop picture. Quality, scaling, keyboard mode, the RFB
   * security type, the "capture system shortcuts" default, and (through
   * `RdpOptionsSection`) the display and resolution settings all describe
   * how a picture is drawn or controlled. None of it means anything to a
   * terminal, which has neither a picture nor a cursor.
   */
  graphical: boolean;
  /** RFB security type negotiation, VNC's own. RDP negotiates its own
   *  security below (see `SecuritySection`), and SSH's transport security
   *  is not a setting this app exposes a knob for. */
  rfbSecurity: boolean;
  /** A logon account name field, always. VNC has one only for some security
   *  types, which `vncTakesUsername` decides from the draft. */
  username: boolean;
  /** A separate logon domain field, alongside username. */
  domain: boolean;
}

const PROTOCOL_CAPS: Record<ProtocolKind, ProtocolCaps> = {
  boundary: { graphical: true, rfbSecurity: false, username: false, domain: false },
  vnc: { graphical: true, rfbSecurity: true, username: false, domain: false },
  rdp: { graphical: true, rfbSecurity: false, username: true, domain: true },
  ssh: { graphical: false, rfbSecurity: false, username: true, domain: false },
};

/**
 * The three ways to sign in to an SSH host, in the order people actually
 * reach for them. Password and key file come first because they are the two
 * everybody knows; the agent is last because it is the one that needs
 * nothing typed and nothing chosen, so it is the one nobody goes looking for.
 */
const SSH_AUTH_CHOICES: ReadonlyArray<SshAuthKind> = ["password", "key-file", "agent"];

/** The picker's "make a new one" entry; never a credential id. */
const NEW_CREDENTIAL = "__new__";

/** The button text for an SSH auth choice, in the language in use. */
function sshAuthLabel(kind: SshAuthKind): string {
  switch (kind) {
    case "password":
      return t("Password");
    case "key-file":
      return t("Key file");
    case "agent":
      return t("SSH agent");
  }
}

/**
 * The hint under the SSH auth choice, in the language in use. `inFile`
 * says the password goes to DeskVNC's encrypted file, not the keychain.
 */
function sshAuthHint(kind: SshAuthKind, inFile: boolean): string {
  switch (kind) {
    case "password":
      return inFile
        ? t("The password for your account on that computer, kept in DeskVNC's encrypted file, protected by your master password.")
        : t("The password for your account on that computer, kept in your system keychain.");
    case "key-file":
      return t("A private key on this computer. It is read when you connect and never leaves this machine.");
    case "agent":
      return t("Uses your running ssh-agent, Pageant, or the Windows OpenSSH pipe. Stores nothing.");
  }
}

export function HostDialog({
  draft: initial,
  groups,
  tags,
  onSave,
  onClose,
  onForgetPassword,
}: {
  draft: HostDraft;
  groups: HostGroup[];
  tags: HostTag[];
  onSave: (draft: HostDraft) => void;
  onClose: () => void;
  /**
   * Drop what the saved host keeps for itself (`delete_password`), at once
   * rather than on Save, after the person confirms it in place. Throws when
   * the store could not. Absent, the editor offers no such control.
   */
  onForgetPassword?: (hostId: string) => Promise<void>;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const [d, setD] = useState<HostDraft>(initial);
  // Open Advanced when the dialog arrives with a MAC the user never typed, // discovery filled it in, and a value silently folded away is one the user
  // can neither check nor correct. An enabled SSH tunnel opens it too: it
  // changes how every connection is made and should not be editable only for
  // those who remember it exists.
  const [advanced, setAdvanced] = useState(
    () =>
      Boolean(initial.macFromDiscovery) ||
      // An import with notes: the settings the notes talk about are in here.
      Boolean(initial.importNotes?.length) ||
      Boolean(initial.sshTunnel?.enabled) ||
      // A saved Files login is shown, never folded away out of sight.
      Boolean(initial.sshTunnel?.files) ||
      // A Mac session default other than asking changes what a connection
      // does to the person at that Mac.
      (initial.protocol === "vnc" && initial.macSession !== "ask") ||
      securityIsOn(initial),
  );
  // The Security disclosure opens by itself when either of its switches is
  // already on, for the same reason Advanced does: a setting that changes how
  // the connection is made must never be editable only by people who
  // remember it exists.
  const [security, setSecurity] = useState(() => securityIsOn(initial));
  const [touched, setTouched] = useState(false);
  // Set once the host's own saved secrets were forgotten from here, so the
  // editor can say so where the button was.
  const [forgotten, setForgotten] = useState(false);

  const set = (patch: Partial<HostDraft>): void => setD((prev) => ({ ...prev, ...patch }));

  // Saved credentials, for the picker. Loaded once; one made from here is
  // added to the list as it is saved.
  const [saved, setSaved] = useState<SavedCredential[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [creating, setCreating] = useState(false);
  // The same dialog, opened from the Files login section (issue #135).
  const [creatingFiles, setCreatingFiles] = useState(false);
  const [filesSaveAs, setFilesSaveAs] = useState<FilesSaveAs>({ on: false, name: null });
  const [filesSaveError, setFilesSaveError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    void listSavedCredentials().then((list) => {
      if (!live) return;
      setSaved(list);
      setLoaded(true);
    });
    return () => {
      live = false;
    };
  }, []);

  // A saved host shows the account names it signs in with. They start blank
  // in the draft and arrive a moment later from the keychain; a box the user
  // has already typed in is left alone. Whether a password is saved is asked
  // of the keychain too: the library's flag was not set by an editor save
  // before 0.29.1, so it can say "none" for a password that is there.
  useEffect(() => {
    if (!initial.id) return;
    let live = true;
    if (initial.protocol !== "boundary") {
      void hasSavedPassword(initial.id, initial.protocol).then((saved) => {
        if (live && saved) setD((prev) => ({ ...prev, hasPassword: true }));
      });
    }
    void savedUserNames(initial.id).then((names) => {
      if (!live || !names) return;
      setD((prev) => ({
        ...prev,
        vncUser: prev.vncUser || names.vncUser || "",
        rdpUser: prev.rdpUser || names.rdpUser || "",
        rdpDomain: prev.rdpDomain || names.rdpDomain || "",
        sshUser: prev.sshUser || names.sshUser || "",
        sftpUser: prev.sftpUser || names.sftpUser || "",
        rdpBlankSaved: Boolean(names.rdpBlankPassword),
        // A box the person already changed is theirs; otherwise it shows
        // what is saved.
        rdpNoPassword: prev.rdpNoPassword ?? Boolean(names.rdpBlankPassword),
      }));
    });
    return () => {
      live = false;
    };
  }, [initial.id, initial.protocol]);

  // `isRdp` still names one protocol on purpose: it only selects between the
  // two GRAPHICAL protocols' own quirks (RdpOptionsSection, SecuritySection,
  // the wording of a shared hint), inside sections already gated on
  // `caps.graphical` so SSH never reaches them. Anything that decides
  // whether a field exists AT ALL for a protocol goes through `caps` instead.
  const isRdp = d.protocol === "rdp";
  const isSsh = d.protocol === "ssh";
  const isBoundary = d.protocol === "boundary";
  const caps = PROTOCOL_CAPS[d.protocol];
  // A Windows logon, which is what has a domain, can be an account with no
  // password at all (issue #124).
  const rdpBlank = caps.domain && Boolean(d.rdpNoPassword);
  // Keyed on `rfbSecurity` rather than on the protocol's name: the security
  // type is what decides whether an RFB logon has an account in it.
  const showVncUser = caps.rfbSecurity && vncTakesUsername(d.securityPref, d.osHint);
  const rdp = d.rdp ?? blankRdpSettings();
  const setRdp = (patch: Partial<RdpSettings>): void => set({ rdp: { ...rdp, ...patch } });
  const ssh = d.ssh ?? blankSshSettings();
  const setSsh = (patch: Partial<SshSettings>): void => set({ ssh: { ...ssh, ...patch } });
  // Boundary signs in its own way, so it has no picker.
  const credCaps = d.protocol === "vnc" || d.protocol === "rdp" || d.protocol === "ssh";
  const offered = credentialsFor(saved, d.protocol);
  const named = d.credentialId ? saved.find((c) => c.id === d.credentialId) : undefined;
  const linked = credCaps && named && credentialFits(named, d.protocol) ? named : null;
  // Named but not usable: the credential was deleted, or the host was
  // switched to a protocol it does not fit. Said under the picker.
  // Only once the list has arrived, so a slow answer is not a deletion.
  const staleLink = loaded && Boolean(d.credentialId) && !linked;
  // Asked only for a credential kept in a password manager, to say when
  // that password manager was removed.
  const addedProviders = useAddedProviderIds(Boolean(linked?.vault));
  const hostId = d.id;
  const forget =
    hostId && onForgetPassword
      ? async (): Promise<void> => {
          await onForgetPassword(hostId);
          // Only the secrets went; the user names and domain stay saved, so
          // their boxes stay as they are. A secret typed but not yet saved
          // goes too, or Save would put one straight back.
          setD((prev) => ({
            ...prev,
            hasPassword: false,
            password: "",
            rdgPassword: "",
            sshPassphrase: "",
            rdpNoPassword: false,
            rdpBlankSaved: false,
          }));
          setForgotten(true);
        }
      : null;

  /**
   * Switching protocol reorganises the form, so it also has to move the port,
   * but only when the port is still the outgoing protocol's default and the
   * user has not deliberately set it. The rule itself is a pure function in
   * `lib/hostDraft.ts` so it can be tested without rendering.
   */
  const changeProtocol = (to: ProtocolKind): void => {
    if (to === d.protocol) return;
    set({
      protocol: to,
      port: portOnProtocolChange(d.protocol, to, d.port, d.portTouched === true),
      rdp: to === "rdp" ? (d.rdp ?? newRdpSettings()) : d.rdp,
      ssh: to === "ssh" ? (d.ssh ?? newSshSettings()) : d.ssh,
      // Prefilled, not forced: xrdp on Linux exists, and so does a Mac with
      // an RDP server on it.
      osHint: to === "rdp" && d.osHint === "unknown" ? "windows" : d.osHint,
      // An SSH login typed before switching to a desktop protocol becomes
      // that host's Files login rather than vanishing (issue #135).
      ...carrySshLoginToFiles(d, to, saved),
    });
  };

  // The same parser the connection itself uses, so the dialog refuses exactly
  // what would fail to connect, and says why instead of just "invalid". It is
  // told which protocol to parse as, so `box:1` in an RDP host's address field
  // reads as port 1 rather than as display 1.
  const parsed = useMemo(
    () => parseConnectTarget(d.address, d.protocol),
    [d.address, d.protocol],
  );

  const addressError = touched && !parsed.ok ? parsed.error : null;

  const canSave = parsed.ok;

  const submit = async (): Promise<void> => {
    setTouched(true);
    if (!parsed.ok) return;
    // Saving straight from the keyboard skips the blur that normalizes the
    // address, so it is normalized here too rather than only on the way out
    // of the field.
    const address = parsed.target.address;
    const name = d.friendlyName.trim() || address;
    let out: HostDraft = { ...d, address, friendlyName: name, credentialId: staleLink ? null : d.credentialId };
    // A Files login typed here and ticked "Save as a saved credential" is
    // made into one first, and the host names it rather than keeping the
    // password itself (issue #135).
    const make = filesCredentialToMake(out, filesSaveAs);
    if (make) {
      try {
        const { saved: made } = await saveSavedCredential(make.credential, make.secret);
        // A locked store keeps the secret for the unlock; the row is saved.
        const c = made ?? { ...make.credential, hasSecret: true };
        setSaved((prev) => [...prev.filter((x) => x.id !== c.id), c]);
        out = withFilesCredential(out, c.id);
        setFilesSaveAs({ on: false, name: null });
      } catch (err) {
        setFilesSaveError(t("Could not save the saved credential: {error}", { error: String(err) }));
        return;
      }
    }
    setFilesSaveError(null);
    onSave(out);
  };

  return (
    <Dialog
      title={d.id ? t("Edit Host") : t("New Host")}
      // Escape in the credential dialog on top must close that one only.
      onClose={creating || creatingFiles ? () => {} : onClose}
      width={540}
    >
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        {d.importNotes && d.importNotes.length > 0 ? (
          <div
            role="note"
            aria-label={t("About this import")}
            className="rounded-md border border-warning bg-warning-subtle px-3 py-2 text-sm"
          >
            <p className="font-medium text-warning">{t("Imported from a Remote Desktop file")}</p>
            <ul className="mt-1 list-disc space-y-0.5 pl-5 text-secondary">
              {d.importNotes.map((note) => (
                <li key={note}>{sentence(note)}</li>
              ))}
            </ul>
          </div>
        ) : null}
        <Field label={t("Friendly name")} hint={t("How this computer appears in your library")}>
          <input
            data-autofocus
            className="field"
            value={d.friendlyName}
            placeholder={t("Living Room Mac")}
            onChange={(e) => set({ friendlyName: e.target.value })}
          />
        </Field>

        {/*
          Above the address row, because it changes what the rest of the form
          means and a control that reorganises a form comes before the form.
        */}
        <Field label={t("Connect using")}>
          <div
            className="flex gap-1 rounded-md border border-subtle p-0.5"
            role="radiogroup"
            aria-label={t("Connection protocol")}
          >
            {HOST_PROTOCOLS.map((p) => (
              <button
                key={p}
                type="button"
                role="radio"
                aria-checked={d.protocol === p}
                className={classNames(
                  "flex-1 rounded-sm px-3 py-1.5 text-sm",
                  d.protocol === p
                    ? "bg-accent/12 font-medium text-accent"
                    : "text-secondary hover:text-primary",
                )}
                onClick={() => changeProtocol(p)}
              >
                {protocolName(p)}
              </button>
            ))}
          </div>
        </Field>

        <div className={isBoundary ? "grid grid-cols-1 gap-3" : "grid grid-cols-[1fr_120px] gap-3"}>
          <Field
            label={isBoundary ? t("Machine ID or address") : t("Address")}
            error={addressError}
            hint={
              isBoundary
                ? t("The ID is shown under Unattended access in DeskVNC Support on that computer. An address such as 192.168.1.42 or box:5940 works on a network that reaches it, and ID@address pins the computer. If you are not paired, the person there approves you, or you use the unattended password below.")
                : undefined
            }
          >
            <input
              className="field mono"
              value={d.address}
              placeholder={isBoundary ? t("Machine ID, or 192.168.1.42") : t("192.168.1.42 or hostname")}
              spellCheck={false}
              onBlur={() => {
                setTouched(true);
                // Store what would actually be dialled, not what was typed:
                // `  office  ` and `[::1]` are accepted above but would be
                // saved verbatim and then never resolve, and an address that
                // does not match the canonical form cannot be recognised as
                // a saved host when it is typed into QuickConnect later.
                if (parsed.ok) set({ address: parsed.target.address });
              }}
              onChange={(e) => {
                const typed = parseConnectTarget(e.target.value, d.protocol);
                // Only a port the user actually typed moves into the Port
                // field; a bare hostname leaves this profile's saved port
                // alone. Anything else stays as typed so the field stays
                // editable while it is still half-written.
                //
                // A port that arrived this way counts as deliberately set,
                // so a later protocol switch leaves it where it is.
                set(
                  typed.ok && typed.target.explicitPort
                    ? {
                        address: typed.target.address,
                        port: typed.target.port,
                        portTouched: true,
                      }
                    : { address: e.target.value },
                );
              }}
            />
          </Field>
          {isBoundary ? null : (
            <Field label={t("Port")}>
              <input
                className="field mono"
                type="number"
                min={1}
                max={65535}
                value={d.port}
                onChange={(e) =>
                  set({
                    port: parseInt(e.target.value, 10) || DEFAULT_PORT[d.protocol],
                    portTouched: true,
                  })
                }
              />
            </Field>
          )}
        </div>

        {/*
          A saved credential, picked once and shared by every host that names
          it (issue #98). Only the ones this protocol can use are offered. With
          one chosen, the host's own user name and password boxes go away:
          they would be ignored, and a box that is ignored is a lie.
        */}
        {credCaps ? (
          <Field
            label={t("Credential")}
            hint={
              linked
                ? `${describeCredential(linked, addedProviders)} ${t("Changing {name} changes it for every host that uses it.", { name: linked.name })}`
                : staleLink
                  ? t("The saved credential this host used is gone or does not work with this protocol. Pick another, or enter one for this host.")
                  : offered.length === 0
                    ? t("Save a user name and password (or an SSH key) once and pick it here for any number of hosts.")
                    : t("Pick a saved credential, or enter a user name and password for this host only.")
            }
          >
            <Select
              aria-label={t("Credential")}
              value={linked ? linked.id : ""}
              onChange={(e) => {
                const v = e.target.value;
                if (v === NEW_CREDENTIAL) {
                  setCreating(true);
                  return;
                }
                set({ credentialId: v || null });
              }}
            >
              <option value="">{t("Enter for this host only")}</option>
              {offered.map((c) => (
                <option key={c.id} value={c.id}>
                  {credentialLabel(c)}
                </option>
              ))}
              <option value={NEW_CREDENTIAL}>{t("New saved credential…")}</option>
            </Select>
            {/*
              Forgetting a password here could only mean this host's own,
              which a linked host is not using. What such a host can give up
              is the link, and the credential stays for the others.
            */}
            {linked ? (
              <div className="mt-1.5 flex flex-wrap items-center gap-2 text-xs text-secondary">
                <button
                  type="button"
                  className="btn-secondary !py-1 text-xs"
                  onClick={() => set({ credentialId: null })}
                >
                  {t("Stop using the saved credential")}
                </button>
                <span>
                  {t("{name} stays saved for other hosts. This host then signs in with what it keeps itself.", { name: linked.name })}
                </span>
              </div>
            ) : null}
          </Field>
        ) : null}

        {linked ? null : (
          <>
        {/*
          The logon fields are driven by capability, not by protocol name:
          RDP needs a user name and, for a directory account, a domain; SSH
          needs only a user name, and treats a blank one as "the same account
          as this computer" rather than as something it has to guess. VNC
          only has an account when its security type signs in with one, Apple
          Screen Sharing above all, so its field comes and goes with that
          choice. A logon is user first, so the name field sits above the
          password rather than beside the security type.
        */}
        {showVncUser ? (
          <Field
            label={t("User name")}
            hint={
              d.hasPassword && !d.vncUser
                ? t("Leave blank to keep the saved one.")
                : t("Leave blank to be asked when you connect")
            }
          >
            <input
              className="field"
              value={d.vncUser}
              placeholder={
                d.hasPassword
                  ? t("(unchanged)")
                  : d.osHint === "macos"
                    ? t("Your account on that Mac")
                    : t("Optional")
              }
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              onChange={(e) => set({ vncUser: e.target.value })}
            />
          </Field>
        ) : null}
        {caps.username ? (
          caps.domain ? (
            <div className="grid grid-cols-2 gap-3">
              <Field
                label={t("User name")}
                hint={
                  d.hasPassword && !d.rdpUser
                    ? t("Leave blank to keep the saved one.")
                    : t("The account to sign in with")
                }
              >
                <input
                  className="field"
                  value={d.rdpUser}
                  placeholder={d.hasPassword ? t("(unchanged)") : t("Administrator")}
                  autoComplete="off"
                  autoCapitalize="none"
                  autoCorrect="off"
                  spellCheck={false}
                  onChange={(e) => set({ rdpUser: e.target.value })}
                />
              </Field>
              {/*
                The hint is doing real work. Splitting a UPN into a domain is
                the classic way to break an Entra ID sign-in, and nothing in
                this app will do it for the user, so the field has to say when
                to leave itself empty.
              */}
              <Field
                label={t("Domain")}
                hint={t("Leave blank for a local account, or if your user name is already an email-style name like you@company.com.")}
              >
                <input
                  className="field"
                  value={d.rdpDomain}
                  placeholder={t("Optional")}
                  autoComplete="off"
                  autoCapitalize="none"
                  autoCorrect="off"
                  spellCheck={false}
                  onChange={(e) => set({ rdpDomain: e.target.value })}
                />
              </Field>
            </div>
          ) : (
            <Field
              label={t("User name")}
              hint={
                d.hasPassword && !d.sshUser
                  ? t("Leave blank to keep the saved one.")
                  : t("Leave blank to sign in as the same user as this computer")
              }
            >
              <input
                className="field"
                value={d.sshUser}
                placeholder={d.hasPassword ? t("(unchanged)") : t("Same as this computer")}
                autoComplete="off"
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                onChange={(e) => set({ sshUser: e.target.value })}
              />
            </Field>
          )
        ) : null}

        {/*
          A password or a key: that is the whole question, and for an SSH host
          it is the second thing anybody decides after the address. It used to
          live inside Advanced, under a heading about agents, which meant the
          ordinary "I use a key for this box" case was three clicks and a
          typed path away and looked like an expert setting. It sits in the
          main form now, directly above the secret it decides the meaning of.
        */}
        {isSsh ? (
          <Field label={t("Sign in with")} hint={sshAuthHint(ssh.auth, inFile)}>
            <div
              className="flex gap-1 rounded-md border border-subtle p-0.5"
              role="radiogroup"
              aria-label={t("SSH authentication")}
            >
              {SSH_AUTH_CHOICES.map((kind) => (
                <button
                  key={kind}
                  type="button"
                  role="radio"
                  aria-checked={ssh.auth === kind}
                  className={classNames(
                    "flex-1 rounded-sm px-3 py-1.5 text-sm",
                    ssh.auth === kind
                      ? "bg-accent/12 font-medium text-accent"
                      : "text-secondary hover:text-primary",
                  )}
                  onClick={() => setSsh({ auth: kind })}
                >
                  {sshAuthLabel(kind)}
                </button>
              ))}
            </div>
          </Field>
        ) : null}

        {isSsh && ssh.auth === "key-file" ? (
          <KeyFileField value={ssh.keyPath} onChange={(keyPath) => setSsh({ keyPath })} />
        ) : null}

        {/*
          An agent holds the secret itself, so there is nothing to type here
          and an empty box would only invite somebody to put their login
          password in it. Every other choice needs one secret, and it is the
          same keychain slot either way: an account password for password
          auth, the key's passphrase for a key file. The Rust side reads that
          one slot as whichever the auth kind says it is, so the label is what
          has to change, not the storage.
        */}
        {isSsh && ssh.auth === "agent" ? null : (
          <Field
            label={
              isSsh && ssh.auth === "key-file"
                ? t("Key passphrase")
                : isBoundary
                  ? t("Unattended password")
                  : t("Password")
            }
            hint={
              d.hasPassword && !d.password
                ? inFile
                  ? t("A secret is saved in DeskVNC's encrypted file. Leave blank to keep it.")
                  : t("A secret is saved in your system keychain. Leave blank to keep it.")
                : isSsh && ssh.auth === "key-file"
                  ? inFile
                    ? t("Only needed if the key itself is protected. Stored in DeskVNC's encrypted file, protected by your master password.")
                    : t("Only needed if the key itself is protected. Stored in your system keychain, never in a file.")
                  : inFile
                    ? t("Stored in DeskVNC's encrypted file, protected by your master password")
                    : t("Stored in your system keychain, never in a file")
            }
          >
            <input
              className="field"
              type="password"
              value={rdpBlank ? "" : d.password}
              disabled={rdpBlank}
              placeholder={
                rdpBlank
                  ? t("No password")
                  : d.hasPassword
                    ? t("••••••••  (unchanged)")
                    : t("Optional")
              }
              autoComplete="off"
              onChange={(e) => set({ password: e.target.value })}
            />
          </Field>
        )}
        {/*
          Issue #124. A Windows account with no password is a real account,
          and Windows lets it in over Remote Desktop when its "Limit local
          account use of blank passwords to console logon only" policy is
          Disabled. An empty password box already means "keep what is saved"
          or "ask me", so the blank needs a box of its own.
        */}
        {caps.domain ? (
          <label className="flex items-start gap-2.5 text-sm text-primary">
            <input
              type="checkbox"
              name="rdp-no-password"
              className="mt-0.5 accent-(--accent)"
              checked={rdpBlank}
              onChange={(e) => set({ rdpNoPassword: e.target.checked, password: "" })}
            />
            <span>
              {t("This account has no password")}
              <span className="block text-xs text-tertiary">
                {d.rdpBlankSaved && !rdpBlank && !d.password
                  ? t("Saving forgets the blank password, so you will be asked when you connect.")
                  : t("Windows accepts this only when the remote computer allows blank passwords over Remote Desktop.")}
              </span>
            </span>
          </label>
        ) : null}
        {forget && d.hasPassword ? (
          <ForgetPasswordInline inFile={inFile} onForget={forget} />
        ) : forgotten ? (
          <p role="status" className="text-xs text-secondary">
            {t("Saved password forgotten. You will be asked for it when you next connect.")}
          </p>
        ) : null}
          </>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field label={t("Group")}>
            <Select
              value={d.groupId ?? ""}
              onChange={(e) => set({ groupId: e.target.value || null })}
            >
              <option value="">{t("No group")}</option>
              {groups.map((g) => (
                <option key={g.id} value={g.id}>
                  {g.name}
                </option>
              ))}
            </Select>
          </Field>
          <Field label={t("Operating system")}>
            <Select
              value={d.osHint}
              onChange={(e) => set({ osHint: e.target.value as OsHint })}
            >
              <option value="unknown">{t("Unknown")}</option>
              <option value="macos">{t("macOS")}</option>
              <option value="windows">{t("Windows")}</option>
              <option value="linux">{t("Linux")}</option>
              <option value="qemu">{t("QEMU / VM")}</option>
            </Select>
          </Field>
        </div>

        {tags.length > 0 ? (
          <Field label={t("Tags")}>
            <div className="flex flex-wrap gap-1.5">
              {tags.map((tag) => {
                const on = d.tagIds.includes(tag.id);
                return (
                  <button
                    key={tag.id}
                    type="button"
                    aria-pressed={on}
                    className={classNames(
                      "rounded-pill border px-2.5 py-1 text-xs",
                      on ? "border-transparent font-medium text-white" : "border-subtle text-secondary",
                    )}
                    style={on ? { background: tag.color } : undefined}
                    onClick={() =>
                      set({
                        tagIds: on ? d.tagIds.filter((x) => x !== tag.id) : [...d.tagIds, tag.id],
                      })
                    }
                  >
                    {tag.name}
                  </button>
                );
              })}
            </div>
          </Field>
        ) : null}

        {/* Advanced accordion */}
        <div className="rounded-md border border-subtle">
          <button
            type="button"
            aria-expanded={advanced}
            className="flex w-full items-center gap-1.5 px-3 py-2.5 text-sm font-medium text-secondary hover:text-primary"
            onClick={() => setAdvanced((a) => !a)}
          >
            {advanced ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
            {t("Advanced")}
          </button>
          {advanced ? (
            <div className="space-y-4 border-t border-subtle p-3">
              {/*
                Security type, Quality, Scaling and Keyboard mode all describe
                a remote PICTURE: how it is negotiated, compressed, fitted to
                the window, and typed into. None of that exists for a
                terminal, so the whole block is gated on `caps.graphical`
                rather than repeating that gate on every field inside it.
              */}
              {caps.graphical ? (
                <>
                  <div className="grid grid-cols-2 gap-3">
                    {/* RFB security types are VNC's own negotiation; RDP's
                        equivalent is the Security disclosure below. */}
                    {caps.rfbSecurity ? (
                      <Field label={t("Security type")} hint={t("Auto negotiates the strongest supported")}>
                        <Select
                          value={d.securityPref ?? "auto"}
                          onChange={(e) =>
                            set({ securityPref: e.target.value === "auto" ? null : e.target.value })
                          }
                        >
                          <option value="auto">{t("Auto")}</option>
                          <option value="vencrypt-x509">{t("VeNCrypt (TLS + X.509)")}</option>
                          <option value="ra2">{t("RSA-AES (RA2)")}</option>
                          <option value="apple-srp-rsa">{t("Apple Screen Sharing (encrypted)")}</option>
                          <option value="apple-srp">{t("Apple Screen Sharing (SRP)")}</option>
                          <option value="apple-dh">{t("Apple Screen Sharing (Diffie-Hellman)")}</option>
                          <option value="vncauth">{t("VNC password only")}</option>
                          <option value="none">{t("None")}</option>
                        </Select>
                      </Field>
                    ) : null}
                    {caps.rfbSecurity ? (
                      <Field
                        label={t("When someone is using the Mac")}
                        hint={t("macOS Screen Sharing only. Sharing their screen asks them to accept first.")}
                      >
                        <Select
                          value={d.macSession}
                          onChange={(e) => set({ macSession: parseMacSessionPref(e.target.value) })}
                        >
                          {macSessionOptions().map((o) => (
                            <option key={o.value} value={o.value}>
                              {o.label}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    ) : null}
                    <Field
                      label={t("Quality")}
                      hint={
                        isRdp
                          ? t("Auto adapts to network conditions. Lower settings turn off wallpaper and effects on the remote desktop.")
                          : t("Auto adapts to network conditions")
                      }
                    >
                      <Select
                        value={d.qualityPref}
                        onChange={(e) => set({ qualityPref: e.target.value as QualityPreset })}
                      >
                        <option value="auto">{t("Auto")}</option>
                        <option value="high">{t("High")}</option>
                        <option value="medium">{t("Medium")}</option>
                        <option value="low">{t("Low")}</option>
                        {/*
                          Black and White is a shader in this app, not a wire
                          setting, so the toolbar keeps offering it live for
                          both graphical protocols. As a STORED default for an
                          RDP host it would quietly mean "low quality, plus a
                          grey screen on every connect", which is not what
                          choosing a saved default is for.
                        */}
                        {isRdp ? null : <option value="bw">{t("Black & White")}</option>}
                      </Select>
                    </Field>
                  </div>
                  <div className="grid grid-cols-2 gap-3">
                    <Field label={t("Scaling")} hint={t("How the remote screen fits the window")}>
                      <Select
                        value={d.scalingMode}
                        onChange={(e) => set({ scalingMode: e.target.value as ScalingMode })}
                      >
                        <option value="aspect-fit">{t("Aspect fit")}</option>
                        <option value="fit">{t("Fit to window")}</option>
                        <option value="actual">{t("Actual size (1:1)")}</option>
                        <option value="remote-resize">{t("Remote resize")}</option>
                      </Select>
                    </Field>
                    <Field label={t("Keyboard mode")} hint={t("How keystrokes are translated")}>
                      <Select
                        value={d.keyboardMode}
                        onChange={(e) => set({ keyboardMode: e.target.value })}
                      >
                        <option value="auto">{t("Auto")}</option>
                        {/* RDP has no concept of a keysym. */}
                        {isRdp ? null : <option value="keysym">{t("Keysym")}</option>}
                        <option value="unicode">{t("Unicode")}</option>
                        <option value="scancode">{t("Scancode")}</option>
                      </Select>
                    </Field>
                  </div>
                </>
              ) : null}
              <Field
                label={t("MAC address (for Wake-on-LAN)")}
                hint={
                  d.macFromDiscovery
                    ? t("Filled in automatically, this is the address we saw when we found this machine on your network. Lets you wake it from the library.")
                    : t("Filled in automatically when the machine was discovered on your network. Lets you wake this computer from the library.")
                }
              >
                <input
                  className="field mono"
                  value={d.wolMac ?? ""}
                  placeholder={t("aa:bb:cc:dd:ee:ff")}
                  spellCheck={false}
                  aria-label={t("MAC address for Wake-on-LAN")}
                  onChange={(e) => set({ wolMac: e.target.value || null, macFromDiscovery: false })}
                />
              </Field>
              {/* Waking a sleeping machine is orthogonal to how you talk to it
                  once it is up, so this stays available for every protocol;
                  "capture system shortcuts" is not, since a terminal has no
                  window to steal a shortcut away from. */}
              {caps.graphical ? (
                <label className="flex items-start gap-2.5 text-sm text-primary">
                  <input
                    type="checkbox"
                    className="mt-0.5 accent-(--accent)"
                    checked={d.passthrough}
                    onChange={(e) => set({ passthrough: e.target.checked })}
                  />
                  <span>
                    {t("Capture system shortcuts by default")}
                    <span className="block text-xs text-tertiary">
                      {isRdp
                        ? t("Sends shortcuts like Alt+Tab and the Windows key to the remote computer")
                        : t("Sends shortcuts like Cmd+Tab / Alt+Tab to the remote computer")}
                    </span>
                  </span>
                </label>
              ) : null}
              {isRdp ? <RdpOptionsSection rdp={rdp} onChange={setRdp} /> : null}
              {isRdp ? (
                <GatewaySection
                  rdp={rdp}
                  onChange={setRdp}
                  password={d.rdgPassword}
                  onPassword={(rdgPassword) => set({ rdgPassword })}
                />
              ) : null}
              {isRdp ? (
                <SecuritySection
                  rdp={rdp}
                  open={security}
                  onToggle={() => setSecurity((v) => !v)}
                  onChange={setRdp}
                />
              ) : null}
              {isSsh ? (
                <SshOptionsSection
                  ssh={ssh}
                  onChange={setSsh}
                  host={d.address}
                  port={d.port}
                  username={d.sshUser}
                  profileId={d.id ?? null}
                />
              ) : null}
              {/*
                This tunnel wraps a GRAPHICAL session (VNC or RDP) inside an
                SSH login, so it can reach a server that only listens on the
                remote machine's own loopback. On an SSH host profile that
                reads as tunnelling SSH through SSH, which is not a real
                setting, the profile IS the SSH connection already. The two
                features sharing the words "SSH tunnel" is a naming
                collision, not a relationship, so it is worth spelling out
                here rather than leaving the omission to look accidental.
              */}
              {!isSsh ? (
                <SshTunnelSection
                  tunnel={d.sshTunnel}
                  passphrase={d.sshPassphrase}
                  onChange={(sshTunnel) => set({ sshTunnel })}
                  onPassphrase={(sshPassphrase) => set({ sshPassphrase })}
                />
              ) : null}
              {d.protocol === "vnc" || isRdp ? (
                <FilesLoginSection
                  tunnel={d.sshTunnel}
                  address={parsed.ok ? parsed.target.address : d.address.trim()}
                  user={d.sftpUser}
                  password={d.sftpPassword}
                  credentials={saved}
                  saveAs={filesSaveAs}
                  onChange={(sshTunnel) => set({ sshTunnel })}
                  onUser={(sftpUser) => set({ sftpUser })}
                  onPassword={(sftpPassword) => set({ sftpPassword })}
                  onSaveAs={setFilesSaveAs}
                  onNewCredential={() => setCreatingFiles(true)}
                />
              ) : null}
            </div>
          ) : null}
        </div>

        {filesSaveError ? (
          <p role="alert" className="text-sm text-danger">
            {filesSaveError}
          </p>
        ) : null}
        <div className="flex justify-end gap-2.5 pt-1">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-primary" disabled={!canSave}>
            {d.id ? t("Save Changes") : t("Add Host")}
          </button>
        </div>
      </form>
      {/* Outside the form: a form inside a form is not one. */}
      {creatingFiles ? (
        <SavedCredentialDialog
          // A file transfer is an SSH login, so a key is offered as well as
          // a password, whatever the desktop speaks. What is already typed
          // in the Files section fills it in.
          initial={{
            ...blankSavedCredential(d.sshTunnel?.files?.auth === "key-file" ? "ssh-key" : "password"),
            name: d.sftpUser.trim() && parsed.ok ? defaultCredentialName(d.sftpUser, parsed.target.address) : "",
            username: d.sftpUser.trim() || null,
            keyPath: d.sshTunnel?.files?.keyPath ?? null,
          }}
          protocol="ssh"
          near={
            parsed.ok
              ? { address: parsed.target.address, port: d.sshTunnel?.files?.port ?? 22 }
              : null
          }
          onClose={() => setCreatingFiles(false)}
          onSaved={(c) => {
            setCreatingFiles(false);
            setSaved((prev) => [...prev.filter((x) => x.id !== c.id), c]);
            const tun = d.sshTunnel ?? blankSshTunnel();
            set({ sshTunnel: { ...tun, files: { ...(tun.files ?? blankFilesLogin()), credentialId: c.id } } });
          }}
        />
      ) : null}
      {creating ? (
          <SavedCredentialDialog
            initial={blankSavedCredential(d.protocol === "ssh" && ssh.auth === "key-file" ? "ssh-key" : "password")}
            protocol={d.protocol}
            // The host being edited, so a password manager lists its logins
            // before anything is typed. With no address yet there is nothing
            // to match, and the search waits for a name.
            // The Port box keeps whatever is typed in it, and a port outside
            // 1-65535 would make every search fail, so it goes as unknown.
            near={
              parsed.ok
                ? {
                    address: parsed.target.address,
                    port: Number.isInteger(d.port) && d.port >= 1 && d.port <= 65535 ? d.port : null,
                  }
                : null
            }
            onClose={() => setCreating(false)}
            onSaved={(c, picked) => {
              setCreating(false);
              setSaved((prev) => [...prev.filter((x) => x.id !== c.id), c]);
              const patch: Partial<HostDraft> = { credentialId: c.id };
              // A host with no address yet takes the picked item's. One
              // already typed is left alone, and the protocol never changes.
              const at = picked && !d.address.trim() ? addressFromItem(picked, d.protocol) : null;
              if (at) {
                patch.address = at.address;
                if (at.port !== null) {
                  patch.port = at.port;
                  patch.portTouched = true;
                }
              }
              set(patch);
            }}
          />
        ) : null}
    </Dialog>
  );
}

/**
 * The RDP options that are ordinary preferences, inside Advanced.
 *
 * Everything that is a security decision lives in {@link SecuritySection}
 * below instead, so a person scanning Advanced for the resolution setting
 * does not meet a TLS downgrade switch on the way.
 */
function RdpOptionsSection({
  rdp,
  onChange,
}: {
  rdp: RdpSettings;
  onChange: (patch: Partial<RdpSettings>) => void;
}): ReactNode {
  const t = useT();
  const [codecs, setCodecs] = useState(false);
  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 gap-3">
        <Field label={t("Colour depth")} hint={t("Auto follows the quality setting")}>
          <Select
            value={rdp.colorDepth}
            onChange={(e) => onChange({ colorDepth: e.target.value as RdpSettings["colorDepth"] })}
          >
            <option value="auto">{t("Auto")}</option>
            <option value="bpp32">{t("32-bit")}</option>
            <option value="bpp24">{t("24-bit")}</option>
            <option value="bpp16">{t("16-bit")}</option>
            <option value="bpp15">{t("15-bit")}</option>
          </Select>
        </Field>
        <Field label={t("Sound")}>
          <Select
            value={rdp.audio}
            onChange={(e) => onChange({ audio: e.target.value as RdpSettings["audio"] })}
          >
            <option value="play-locally">{t("Play here")}</option>
            <option value="leave-at-server">{t("Play there")}</option>
            <option value="off">{t("Do not play")}</option>
          </Select>
        </Field>
      </div>

      <Check
        checked={rdp.monitors === "all"}
        onChange={(on) => onChange({ monitors: on ? "all" : "primary" })}
        label={t("Use all of my monitors")}
        hint={t("Makes the Displays menu list the remote monitors instead of just the one.")}
      />
      <ResolutionField value={rdp.resolution} onChange={(resolution) => onChange({ resolution })} />
      <Check
        checked={rdp.matchLocalScale}
        onChange={(matchLocalScale) => onChange({ matchLocalScale })}
        label={t("Match this screen's scaling")}
        hint={t("Text and icons on the remote desktop come out the size they are here: 200% on a Retina display. Turn it off to always use 100%.")}
      />
      <Check
        checked={rdp.fullscreen}
        onChange={(fullscreen) => onChange({ fullscreen })}
        label={t("Open full screen")}
      />
      <Check
        checked={rdp.clipboard}
        onChange={(clipboard) => onChange({ clipboard })}
        label={t("Share my clipboard")}
      />
      <Check
        checked={rdp.consoleSession}
        onChange={(consoleSession) => onChange({ consoleSession })}
        label={t("Connect to the console session")}
      />

      <div className="rounded-md border border-subtle">
        <button
          type="button"
          aria-expanded={codecs}
          className="flex w-full items-center gap-1.5 px-3 py-2 text-sm font-medium text-secondary hover:text-primary"
          onClick={() => setCodecs((v) => !v)}
        >
          {codecs ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
          {t("Codecs")}
        </button>
        {codecs ? (
          <div className="space-y-3 border-t border-subtle p-3">
            <p className="text-xs text-tertiary">
              {t(
                "Turn one of these off only to work around a server whose picture is wrong. They all make the connection faster.",
              )}
            </p>
            {(
              [
                ["remotefx", "RemoteFX"],
                ["clearcodec", "ClearCodec"],
                ["planar", "Planar"],
                ["avc420", "H.264 (AVC 4:2:0)"],
              ] as const
            ).map(([key, label]) => (
              <Check
                key={key}
                checked={rdp.codecs[key]}
                onChange={(on) => onChange({ codecs: { ...rdp.codecs, [key]: on } })}
                label={label}
              />
            ))}
          </div>
        ) : null}
      </div>
    </div>
  );
}

/** `[A-Za-z0-9_-]`, 1 to 64 characters, matching the Rust side exactly.
 *  The name is pasted onto a remote command line to attach or create the
 *  multiplexer session, so anything else is a shell-injection surface, not
 *  a cosmetic preference, and this has to refuse what the Rust side refuses. */
const SESSION_NAME_RE = /^[A-Za-z0-9_-]{1,64}$/;

/** `null` when the session name is fine to save. */
function sessionNameError(name: string): string | null {
  if (name.trim() === "") return t("Required");
  if (name.length > 64) return t("64 characters or fewer");
  if (!SESSION_NAME_RE.test(name)) return t("Only letters, numbers, underscore and hyphen");
  return null;
}

/**
 * `is_safe_distro_name` in `crates/ssh-core/src/multiplexer.rs`, mirrored
 * exactly: real distro names carry dots (`Ubuntu-22.04`, `openSUSE-Leap-15.5`)
 * so this is looser than {@link SESSION_NAME_RE}, but the name still reaches
 * the remote inside a command line, so anything a shell would treat as
 * punctuation stays out.
 */
const DISTRO_NAME_RE = /^[A-Za-z0-9._-]{1,64}$/;

/** `null` when a typed distribution name is fine to save. Empty is legal, it
 *  means the Windows default, so only a non-empty, invalid name is an error. */
function distroNameError(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed === "") return null;
  if (trimmed.length > 64) return t("64 characters or fewer");
  if (!DISTRO_NAME_RE.test(trimmed)) return t("Only letters, numbers, dot, underscore and hyphen");
  return null;
}

/**
 * ssh.ts's `SshAuthKind` has a `"password"` member because that is a real
 * choice in the host editor; the connect config's own `SshAuthKind` (in
 * tauri.ts) does not, because "password" and "key-file passphrase" are the
 * same thing to the Rust side once they are looked up: whatever is sitting
 * in this profile's keychain entry, which is what `"stored"` fetches. Without
 * this mapping the Detect button would send a value `ssh_list_wsl_distros`
 * does not know and the request would fail to deserialize.
 */
function toDetectAuth(auth: SshAuthKind): "stored" | "key-file" | "agent" {
  return auth === "password" ? "stored" : auth;
}

/**
 * The SSH-only options, inside Advanced, shown only for the SSH protocol.
 *
 * Mirrors {@link RdpOptionsSection}'s shape: everything here is an ordinary
 * preference, not a security decision, so it lives in one flat block rather
 * than behind its own disclosure.
 *
 * Authentication used to be the first thing in here and is not any more: it
 * is the difference between connecting and not connecting, which is not an
 * advanced preference, so it lives in the main form beside the password it
 * governs. What is left is genuinely optional. The auth *kind* is still read
 * here, by {@link toDetectAuth}, because Detect has to connect the same way
 * the profile will.
 */
function SshOptionsSection({
  ssh,
  onChange,
  host,
  port,
  username,
  profileId,
}: {
  ssh: SshSettings;
  onChange: (patch: Partial<SshSettings>) => void;
  /** The draft's own connection fields, so Detect can ask about the machine
   *  this profile actually points at rather than a stale or saved one. */
  host: string;
  port: number;
  username: string;
  profileId: string | null;
}): ReactNode {
  const t = useT();
  // Touched on blur rather than checked from the first keystroke, the same
  // rule the address field uses: typing a fresh name a character at a time
  // must not flash red before the user has finished it.
  const [nameTouched, setNameTouched] = useState(false);
  const nameError = nameTouched ? sessionNameError(ssh.sessionName) : null;

  // `null` means Detect has never run this dialog session: show the free-text
  // field with no "could not read" line, since nothing has actually failed
  // yet. `[]` means it ran and came back empty, which is an ordinary answer,
  // not an error, so the free-text field stays but says why.
  const [distros, setDistros] = useState<string[] | null>(null);
  const [detecting, setDetecting] = useState(false);
  const [distroTouched, setDistroTouched] = useState(false);
  const distroError = distroTouched ? distroNameError(ssh.wslDistro ?? "") : null;

  const detectDistros = async (): Promise<void> => {
    setDetecting(true);
    try {
      const found = await sshListWslDistros({
        host,
        port,
        username,
        auth: toDetectAuth(ssh.auth),
        keyPath: ssh.keyPath,
        profileId,
      });
      setDistros(found);
    } finally {
      setDetecting(false);
    }
  };

  return (
    <div className="space-y-4">
      {/*
        Sits directly after Authentication and before the multiplexer below,
        because it decides WHERE the multiplexer is looked for, not just
        whether one is used: with this on, tmux/psmux/etc. are searched for
        inside the WSL distribution, not on Windows. The reader needs that
        before reading the multiplexer control, or the multiplexer choice
        looks like it is about the Windows side when it may not be.
      */}
      <Check
        checked={ssh.wsl}
        onChange={(wsl) => onChange({ wsl })}
        label={t("Connect inside WSL")}
        hint={t("On a Windows host, land inside the Windows Subsystem for Linux instead of PowerShell, and look for the multiplexer there instead of on Windows.")}
      />

      {ssh.wsl ? (
        <Field
          label={t("Distribution")}
          error={distroError}
          hint={
            distros !== null && distros.length === 0
              ? t("The list of installed distributions could not be read, so type a name instead. Leave blank for the default distribution.")
              : t("Leave blank for the default distribution.")
          }
        >
          <div className="flex gap-2">
            {distros !== null && distros.length > 0 ? (
              <Select
                value={ssh.wslDistro ?? ""}
                onChange={(e) => onChange({ wslDistro: e.target.value || null })}
              >
                <option value="">{t("Default distribution")}</option>
                {distros.map((name) => (
                  <option key={name} value={name}>
                    {name}
                  </option>
                ))}
              </Select>
            ) : (
              <input
                className="field mono"
                value={ssh.wslDistro ?? ""}
                placeholder={t("Default distribution")}
                maxLength={64}
                spellCheck={false}
                autoCapitalize="none"
                autoCorrect="off"
                onBlur={() => setDistroTouched(true)}
                onChange={(e) => onChange({ wslDistro: e.target.value || null })}
              />
            )}
            <button
              type="button"
              className="btn-secondary shrink-0 disabled:opacity-40"
              disabled={detecting}
              onClick={() => void detectDistros()}
            >
              {detecting ? t("Detecting…") : t("Detect")}
            </button>
          </div>
        </Field>
      ) : null}

      {/*
        This is the most consequential control in the section: it decides
        whether the remote work survives a dropped connection at all, so the
        hint says that in plain language rather than naming the mechanism
        and leaving the stakes implicit. psmux is named beside tmux, not
        after it, because it is not a fallback for tmux, it is the author's
        own tmux-compatible multiplexer for Windows and the one most likely
        to be the only option on a Windows box.
      */}
      <Field
        label={t("Terminal multiplexer")}
        hint={t("Auto finds tmux or psmux on the remote machine, so your work survives a dropped connection. Without one, a disconnect ends your session.")}
      >
        <Select
          value={ssh.multiplexer}
          onChange={(e) => onChange({ multiplexer: e.target.value as MultiplexerKind })}
        >
          <option value="auto">{t("Auto (recommended)")}</option>
          <option value="psmux">{t("psmux")}</option>
          <option value="tmux">{t("tmux")}</option>
          <option value="screen">{t("screen")}</option>
          <option value="zellij">{t("zellij")}</option>
          <option value="none">{t("None, always a plain shell")}</option>
          <option value="custom">{t("Custom command")}</option>
        </Select>
      </Field>

      <Field
        label={t("Session name")}
        error={nameError}
        hint={t("This is placed on the remote command line to attach or create the session, so only letters, numbers, underscore and hyphen are accepted, up to 64 characters.")}
      >
        <input
          className="field mono"
          value={ssh.sessionName}
          maxLength={64}
          spellCheck={false}
          autoCapitalize="none"
          autoCorrect="off"
          onBlur={() => setNameTouched(true)}
          onChange={(e) => onChange({ sessionName: e.target.value })}
        />
      </Field>

      {ssh.multiplexer === "custom" ? (
        <Field
          label={t("Custom command")}
          hint={t("Runs on the remote machine instead of attaching to tmux, psmux or another multiplexer. {session} is replaced with the session name above.")}
        >
          <input
            className="field mono"
            value={ssh.customCommand ?? ""}
            placeholder={t("tmux new -A -s {session}")}
            spellCheck={false}
            autoCapitalize="none"
            autoCorrect="off"
            onChange={(e) => onChange({ customCommand: e.target.value || null })}
          />
        </Field>
      ) : null}

      <Field
        label={t("Startup command")}
        hint={t("Runs once connected, instead of your login shell. Leave blank to sign in normally.")}
      >
        <input
          className="field mono"
          value={ssh.startupCommand ?? ""}
          placeholder={t("Optional")}
          spellCheck={false}
          autoCapitalize="none"
          autoCorrect="off"
          onChange={(e) => onChange({ startupCommand: e.target.value || null })}
        />
      </Field>

      {/*
        Meaningless under Auto: Auto already treats "nothing installed" as an
        answer (fall back on its own) rather than a failure, so there is
        nothing here for this switch to decide. It only means something once
        the multiplexer is pinned to something that might not be there.
      */}
      {ssh.multiplexer !== "auto" ? (
        <Check
          checked={ssh.fallbackToShell}
          onChange={(fallbackToShell) => onChange({ fallbackToShell })}
          label={t("Fall back to a plain shell")}
          hint={t("If the chosen multiplexer is not installed on the remote machine, connect with an ordinary shell instead of refusing to connect.")}
        />
      ) : null}

      <div className="grid grid-cols-2 gap-3">
        <Field label={t("Font size")}>
          <input
            className="field"
            type="number"
            min={8}
            max={32}
            value={ssh.fontSize}
            onChange={(e) => onChange({ fontSize: Number(e.target.value) || ssh.fontSize })}
          />
        </Field>
        <Field label={t("Scrollback")} hint={t("Lines kept for scrolling back")}>
          <input
            className="field"
            type="number"
            min={0}
            max={1_000_000}
            value={ssh.scrollback}
            onChange={(e) => onChange({ scrollback: Number(e.target.value) || 0 })}
          />
        </Field>
      </div>
    </div>
  );
}

/**
 * The two switches that make the connection less safe, behind one heading, in
 * the same bordered block the SSH tunnel section uses.
 *
 * They are together and set apart on purpose. Both are relaxations, both are
 * off by default, and neither should be met by accident while looking for
 * something else. The disclosure opens by itself when either is already on.
 */
/**
 * Connecting through an RD Gateway (MS-TSGU over HTTPS).
 *
 * Off is `gateway: null`, and the connection goes straight to the computer.
 * The gateway signs in with the computer's account unless it is given one of
 * its own, whose password goes to the keychain on save. A cookie imported
 * from a `.rdp` file replaces the sign in and is shown only as present.
 */
function GatewaySection({
  rdp,
  onChange,
  password,
  onPassword,
}: {
  rdp: RdpSettings;
  onChange: (patch: Partial<RdpSettings>) => void;
  password: string;
  onPassword: (password: string) => void;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const gw = rdp.gateway;
  const patch = (p: Partial<RdpGateway>) => {
    if (gw) onChange({ gateway: { ...gw, ...p } });
  };
  return (
    <div className="space-y-3 rounded-md border border-subtle p-3">
      <Check
        checked={gw !== null}
        onChange={(on) => onChange({ gateway: on ? blankGateway() : null })}
        label={t("Connect through an RD Gateway")}
        hint={t("For a computer that is only reachable through your organisation's Remote Desktop Gateway.")}
      />
      {gw ? (
        <>
          <div className="grid grid-cols-[1fr_7rem] gap-3">
            <Field label={t("Gateway address")} hint={t("The gateway's name, as on its certificate")}>
              <input
                className="field"
                value={gw.host}
                placeholder={t("gateway.example.com")}
                autoComplete="off"
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                onChange={(e) => patch({ host: e.target.value.trim() })}
              />
            </Field>
            <Field label={t("Port")}>
              <input
                className="field"
                inputMode="numeric"
                value={gw.port === 0 ? "" : String(gw.port)}
                placeholder="443"
                onChange={(e) => {
                  const n = Number.parseInt(e.target.value, 10);
                  patch({ port: Number.isFinite(n) && n > 0 && n < 65536 ? n : 0 });
                }}
              />
            </Field>
          </div>
          {gw.accessToken ? (
            <div className="flex items-center justify-between gap-3 text-sm text-secondary">
              <span>{t("Signs in to the gateway with the access token from the imported file.")}</span>
              <button
                type="button"
                className="btn-secondary"
                onClick={() => patch({ accessToken: null })}
              >
                {t("Remove token")}
              </button>
            </div>
          ) : (
            <>
              <Check
                checked={gw.separateCredentials}
                onChange={(separateCredentials) => patch({ separateCredentials })}
                label={t("Use a different account for the gateway")}
                hint={t("Off signs in to the gateway with the same account as the computer.")}
              />
              {gw.separateCredentials ? (
                <div className="grid grid-cols-2 gap-3">
                  <Field label={t("Gateway user name")} hint={t("DOMAIN\\user or user@domain")}>
                    <input
                      className="field"
                      value={gw.username ?? ""}
                      autoComplete="off"
                      autoCapitalize="none"
                      autoCorrect="off"
                      spellCheck={false}
                      onChange={(e) => patch({ username: e.target.value || null })}
                    />
                  </Field>
                  <Field
                    label={t("Gateway password")}
                    hint={
                      inFile
                        ? t("Saved in DeskVNC's encrypted file. Leave blank to keep the saved one.")
                        : t("Saved in your keychain. Leave blank to keep the saved one.")
                    }
                  >
                    <input
                      className="field"
                      type="password"
                      value={password}
                      autoComplete="new-password"
                      onChange={(e) => onPassword(e.target.value)}
                    />
                  </Field>
                </div>
              ) : null}
            </>
          )}
          <Field label={t("Gateway connection")} hint={t("Automatic suits current Windows gateways")}>
            <Select
              value={gw.transport}
              onChange={(e) => patch({ transport: e.target.value as RdpGateway["transport"] })}
            >
              <option value="auto">{t("Automatic (WebSocket, then HTTP)")}</option>
              <option value="http">{t("HTTP only")}</option>
            </Select>
          </Field>
        </>
      ) : null}
    </div>
  );
}

function SecuritySection({
  rdp,
  open,
  onToggle,
  onChange,
}: {
  rdp: RdpSettings;
  open: boolean;
  onToggle: () => void;
  onChange: (patch: Partial<RdpSettings>) => void;
}): ReactNode {
  const t = useT();
  return (
    <div className="rounded-md border border-subtle">
      <button
        type="button"
        aria-expanded={open}
        className="flex w-full items-center gap-1.5 px-3 py-2 text-sm font-medium text-secondary hover:text-primary"
        onClick={onToggle}
      >
        {open ? <IconChevronDown size={14} /> : <IconChevronRight size={14} />}
        {t("Security")}
      </button>
      {open ? (
        <div className="space-y-4 border-t border-subtle p-3">
          <Check
            checked={rdp.nla === "allow-fallback"}
            onChange={(on) => onChange({ nla: on ? "allow-fallback" : "required" })}
            label={t("Allow connecting without network level authentication")}
            hint={t("Some older or misconfigured servers refuse network level authentication. Without it your password is sent to a computer whose identity has not been checked yet.")}
          />
          <div>
            <Check
              checked={rdp.legacyTls}
              onChange={(legacyTls) => onChange({ legacyTls })}
              label={t("Allow legacy TLS (1.0 and 1.1)")}
              hint={t("For Windows 7 and Server 2008 R2 era computers that were never updated. Those machines offer only TLS 1.0 or 1.1, which this app normally refuses. Leave this off unless a connection has already failed for that reason.")}
            />
            {/*
              Shown only while the box is ticked, in the same danger colour
              the address field uses for its error text.

              Five things about this copy are deliberate. It names the
              machines before the protocol versions, because somebody with a
              Server 2008 R2 box in a cupboard does not know which TLS
              versions it offers. It says what still holds, because "this is
              insecure" with nothing after it makes people either ignore the
              warning or abandon a connection they legitimately need, and the
              honest position is narrower than either. It does not promise
              safety. It is per host and says so by living in one host's
              editor. And it never appears for a VNC profile.
            */}
            {rdp.legacyTls ? (
              <p className="mt-2 text-xs text-danger" role="status">
                {t(
                  "TLS 1.0 and 1.1 are old and weak. Someone who can sit between you and this computer has a better chance of reading or changing the traffic than they would over TLS 1.2. What still protects you is the certificate this app pinned the first time you connected, which is checked on every connection whichever version is used, and network level authentication, which proves the computer is the one you signed in to before your password is sent. Turn this on for one computer at a time, not as a habit.",
                )}
              </p>
            ) : null}
          </div>
        </div>
      ) : null}
    </div>
  );
}

/** A checkbox with the label-and-hint shape this dialog uses everywhere. */
/** The select entry that opens the native file dialog. */
const BROWSE = "__browse__";

/**
 * Choose a private key: pick one this computer already has, or browse for it.
 *
 * This replaced a bare text box that wanted an absolute path typed from
 * memory, which is a fine control for somebody who knows their key is at
 * `~/.ssh/id_ed25519` and a dead end for everybody else. Almost every key on
 * a personal machine is in `~/.ssh`, so the list is nearly always the whole
 * answer; Browse is there for the key on a USB stick, and the path box for
 * the person who would rather type it anyway.
 *
 * The path field appears on its own whenever the chosen key is not one of
 * the listed ones, so a browsed or typed path is always visible and always
 * editable rather than hiding behind a select that cannot represent it.
 */
function KeyFileField({
  value,
  onChange,
}: {
  value: string | null;
  onChange: (path: string | null) => void;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const [found, setFound] = useState<LocalKeys>({ dir: "", keys: [] });
  // Sticky once the user has gone off-list: cancelling the file dialog, or
  // typing a path by hand, must not bounce the field back to the list and
  // silently re-select somebody else's key.
  const [manual, setManual] = useState(false);
  // In a plain browser there is no Rust side to ask, so the dev server shows
  // the same three-state list the real one would, exactly as the library
  // shows mock hosts.
  const mock = useMockData();

  useEffect(() => {
    let live = true;
    void sshListLocalKeys().then((keys) => {
      if (!live) return;
      setFound(mock ? { dir: "/Users/you/.ssh", keys: MOCK_LOCAL_KEYS } : keys);
    });
    return () => {
      live = false;
    };
  }, [mock]);

  const path = value ?? "";
  const chosen = found.keys.find((k) => k.path === path) ?? null;
  const offList = path !== "" && chosen === null;
  const showPath = manual || offList || found.keys.length === 0;

  const browse = async (): Promise<void> => {
    const picked = await pickPrivateKeyFile(found.dir);
    if (picked) {
      onChange(picked);
      setManual(false);
    }
  };

  return (
    <Field
      label={t("Private key")}
      hint={
        chosen?.encrypted
          ? inFile
            ? t("This key is protected by a passphrase. Put the passphrase in the box below and it is kept in DeskVNC's encrypted file, protected by your master password.")
            : t("This key is protected by a passphrase. Put the passphrase in the box below and it is kept in your system keychain.")
          : found.keys.length === 0
            ? t("An OpenSSH or PuTTY (.ppk) private key on this computer.")
            : t("Keys found in your .ssh folder, or browse for one somewhere else.")
      }
    >
      <div className="space-y-2">
        {found.keys.length > 0 ? (
          <div className="flex gap-2">
            <Select
              value={offList || manual ? BROWSE : path}
              onChange={(e) => {
                const picked = e.target.value;
                if (picked === BROWSE) {
                  setManual(true);
                  void browse();
                  return;
                }
                setManual(false);
                onChange(picked || null);
              }}
            >
              <option value="">{t("Choose a key...")}</option>
              {found.keys.map((k) => (
                <option key={k.path} value={k.path}>
                  {keyLabel(k.name, k.kind, k.comment)}
                </option>
              ))}
              <option value={BROWSE}>{t("Another file...")}</option>
            </Select>
            <button type="button" className="btn-secondary shrink-0" onClick={() => void browse()}>
              {t("Browse...")}
            </button>
          </div>
        ) : null}
        {showPath ? (
          <div className="flex gap-2">
            <input
              className="field mono"
              value={path}
              placeholder={t("~/.ssh/id_ed25519")}
              spellCheck={false}
              autoCapitalize="none"
              autoCorrect="off"
              aria-label={t("Private key path")}
              onChange={(e) => {
                setManual(true);
                onChange(e.target.value || null);
              }}
            />
            {found.keys.length > 0 ? null : (
              <button
                type="button"
                className="btn-secondary shrink-0"
                onClick={() => void browse()}
              >
                {t("Browse...")}
              </button>
            )}
          </div>
        ) : null}
      </div>
    </Field>
  );
}

/** `id_ed25519 (ed25519, me@laptop)`: the file name, then whatever else there
 *  is to tell two generated names apart. */
function keyLabel(name: string, kind: string, comment: string | null): string {
  const extra = [kind, comment].filter((part) => part && part.length > 0);
  return extra.length > 0 ? `${name}  (${extra.join(", ")})` : name;
}

function Check({
  checked,
  onChange,
  label,
  hint,
}: {
  checked: boolean;
  onChange: (on: boolean) => void;
  label: string;
  hint?: string;
}): ReactNode {
  return (
    <label className="flex items-start gap-2.5 text-sm text-primary">
      <input
        type="checkbox"
        className="mt-0.5 accent-(--accent)"
        checked={checked}
        onChange={(e) => onChange(e.target.checked)}
      />
      <span>
        {label}
        {hint ? <span className="block text-xs text-tertiary">{hint}</span> : null}
      </span>
    </label>
  );
}

/**
 * The SSH tunnel editor inside Advanced. The auth secret itself never
 * appears here: `stored` uses the passphrase saved in the keychain for this
 * host (the same one the Files panel uses), `agent` asks the running
 * ssh-agent, and `key-file` names a key on disk.
 */
/**
 * What switching a draft from SSH to VNC or RDP keeps of its SSH login, as
 * the new host's Files login (issue #135). Before this the login simply
 * disappeared with the SSH fields, and a VNC host had nowhere to say how its
 * file transfer signs in. Only a login somebody actually entered is carried,
 * and never over a Files login the draft already has. Exported for tests.
 */
export function carrySshLoginToFiles(
  d: HostDraft,
  to: ProtocolKind,
  saved: SavedCredential[],
): Partial<HostDraft> {
  if (d.protocol !== "ssh" || (to !== "vnc" && to !== "rdp")) return {};
  if (d.sshTunnel?.files) return {};
  const ssh = d.ssh ?? blankSshSettings();
  const linked = d.credentialId ? saved.find((c) => c.id === d.credentialId) : undefined;
  const keyFile = ssh.auth === "key-file" && Boolean(ssh.keyPath);
  if (!d.sshUser.trim() && !d.password && !keyFile && !linked) return {};
  const files: FilesLoginSettings = {
    port: d.port !== 22 ? d.port : null,
    auth: ssh.auth,
    keyPath: ssh.auth === "key-file" ? ssh.keyPath : null,
    credentialId: linked ? linked.id : null,
  };
  const patch: Partial<HostDraft> = {
    sshTunnel: { ...(d.sshTunnel ?? blankSshTunnel()), files },
    sftpUser: d.sshUser,
    sftpPassword: d.password,
    // The password box now means the desktop's own password.
    password: "",
  };
  // A key credential cannot sign in to a desktop; it stays as the Files
  // login's instead of turning into a stale link.
  if (linked && !credentialFits(linked, to)) patch.credentialId = null;
  return patch;
}

/** The sign in choices for a Files login, with a saved credential first. */
type FilesSignIn = FilesLoginSettings["auth"] | "credential";

/**
 * "Save as a saved credential" for a login typed into the host editor's
 * Files section (issue #135). `name` is `null` while it follows the user
 * name and address; anything typed in the box is kept.
 */
export interface FilesSaveAs {
  on: boolean;
  name: string | null;
}

/**
 * The saved credential to make on save from a login typed into the Files
 * section, or `null` when there is nothing to make: the box is not ticked,
 * no password or passphrase was typed, the section signs in some other way,
 * or a key file login has no key file yet. A password login makes a
 * `password` credential, a key file login an `ssh-key` one with its key
 * file; either way the typed secret goes with it. Exported for tests.
 */
export function filesCredentialToMake(
  d: Pick<HostDraft, "protocol" | "address" | "sshTunnel" | "sftpUser" | "sftpPassword">,
  saveAs: FilesSaveAs,
): { credential: SavedCredential; secret: string } | null {
  if (d.protocol !== "vnc" && d.protocol !== "rdp") return null;
  const files = d.sshTunnel?.files;
  if (!files || files.credentialId || !saveAs.on || !d.sftpPassword) return null;
  if (files.auth === "agent") return null;
  if (files.auth === "key-file" && !files.keyPath) return null;
  const user = d.sftpUser.trim();
  const name = (saveAs.name ?? "").trim() || defaultCredentialName(user, d.address);
  if (!name) return null;
  const isKey = files.auth === "key-file";
  return {
    credential: {
      ...blankSavedCredential(isKey ? "ssh-key" : "password"),
      name,
      username: user || null,
      keyPath: isKey ? files.keyPath : null,
    },
    secret: d.sftpPassword,
  };
}

/**
 * The draft with its Files login pointed at the saved credential `id`, and
 * the host's own Files user and password cleared, so the save writes the
 * link and nothing beside it. Exported for tests.
 */
export function withFilesCredential(d: HostDraft, id: string): HostDraft {
  const tun = d.sshTunnel ?? blankSshTunnel();
  return {
    ...d,
    sshTunnel: { ...tun, files: { ...(tun.files ?? blankFilesLogin()), credentialId: id } },
    sftpUser: "",
    sftpPassword: "",
  };
}

/**
 * How the Files panel signs in to a VNC or RDP host over SSH (issue #135).
 * Inside Advanced, beside the tunnel; when the tunnel goes through another
 * machine, file transfer goes through it too.
 */
function FilesLoginSection({
  tunnel,
  address,
  user,
  password,
  credentials,
  saveAs,
  onChange,
  onUser,
  onPassword,
  onSaveAs,
  onNewCredential,
}: {
  tunnel: SshTunnelSettings | null;
  /** The host's address, for the suggested saved credential name. */
  address: string;
  user: string;
  password: string;
  credentials: SavedCredential[];
  saveAs: FilesSaveAs;
  onChange: (tunnel: SshTunnelSettings) => void;
  onUser: (user: string) => void;
  onPassword: (password: string) => void;
  onSaveAs: (saveAs: FilesSaveAs) => void;
  /** Open the saved credential dialog; the new one is picked when saved. */
  onNewCredential: () => void;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const tun = tunnel ?? blankSshTunnel();
  const files = tun.files;
  const patch = (p: Partial<FilesLoginSettings>): void =>
    onChange({ ...tun, files: { ...(files ?? blankFilesLogin()), ...p } });
  const offered = credentialsFor(credentials, "ssh");
  const choice: FilesSignIn = files?.credentialId ? "credential" : (files?.auth ?? "password");
  const choices: ReadonlyArray<[FilesSignIn, string]> = [
    ["credential", t("Saved credential")],
    ["password", t("Password")],
    ["key-file", t("Key file")],
    ["agent", t("SSH agent")],
  ];
  const viaGateway = tun.enabled && tun.host.trim() !== "";
  // Offered once a password or passphrase is typed: that is the login worth
  // keeping under a name. A key file login needs its key file too.
  const canSaveAs =
    (choice === "password" || (choice === "key-file" && Boolean(files?.keyPath))) && password !== "";
  const suggested = defaultCredentialName(user, address);

  const portField = files ? (
    <Field label={t("SSH port")}>
      <input
        className="field mono"
        type="number"
        aria-label={t("File transfer SSH port")}
        min={1}
        max={65535}
        value={files.port ?? ""}
        placeholder="22"
        onChange={(e) => {
          const port = parseInt(e.target.value, 10);
          patch({ port: port >= 1 && port <= 65535 ? port : null });
        }}
      />
    </Field>
  ) : null;

  return (
    <div className="space-y-4 rounded-md border border-subtle p-3">
      <label className="flex items-start gap-2.5 text-sm text-primary">
        <input
          type="checkbox"
          className="mt-0.5 accent-(--accent)"
          checked={Boolean(files)}
          onChange={(e) =>
            onChange({ ...tun, files: e.target.checked ? blankFilesLogin() : null })
          }
        />
        <span>
          {t("SSH login for file transfer")}
          <span className="block text-xs text-tertiary">
            {t(
              "How the Files panel signs in to this computer over SSH. Without one it asks when you open it.",
            )}
            {viaGateway
              ? ` ${t("File transfer goes through the SSH tunnel's server, like the connection itself.")}`
              : null}
          </span>
        </span>
      </label>
      {files ? (
        <>
          <Field label={t("Sign in with")}>
            <div
              className="flex gap-1 rounded-md border border-subtle p-0.5"
              role="radiogroup"
              aria-label={t("File transfer sign in")}
            >
              {choices.map(([kind, label]) => (
                <button
                  key={kind}
                  type="button"
                  role="radio"
                  aria-checked={choice === kind}
                  className={classNames(
                    "flex-1 rounded-sm px-2 py-1.5 text-sm",
                    choice === kind
                      ? "bg-accent/12 font-medium text-accent"
                      : "text-secondary hover:text-primary",
                  )}
                  onClick={() => {
                    if (kind !== "credential") {
                      patch({ auth: kind, credentialId: null });
                    } else if (files.credentialId ?? offered[0]?.id) {
                      patch({ credentialId: files.credentialId ?? offered[0].id });
                    } else {
                      // Nothing saved yet to pick: make one now.
                      onNewCredential();
                    }
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
          </Field>
          {choice === "credential" ? (
            <div className="grid grid-cols-[1fr_120px] gap-3">
              <Field
                label={t("Credential")}
                hint={
                  offered.length === 0
                    ? t("No saved credential yet. Choose New saved credential to make one, or pick another way to sign in.")
                    : undefined
                }
              >
                <Select
                  aria-label={t("File transfer credential")}
                  value={files.credentialId ?? ""}
                  onChange={(e) => {
                    const v = e.target.value;
                    if (v === NEW_CREDENTIAL) {
                      onNewCredential();
                      return;
                    }
                    patch({ credentialId: v || null });
                  }}
                >
                  <option value="">{t("None")}</option>
                  {offered.map((c) => (
                    <option key={c.id} value={c.id}>
                      {credentialLabel(c)}
                    </option>
                  ))}
                  <option value={NEW_CREDENTIAL}>{t("New saved credential…")}</option>
                </Select>
              </Field>
              {portField}
            </div>
          ) : (
            <div className="grid grid-cols-[1fr_120px] gap-3">
              <Field label={t("User")} hint={t("Leave blank to use your local username")}>
                <input
                  className="field mono"
                  aria-label={t("File transfer user")}
                  value={user}
                  placeholder={t("Same as this computer")}
                  spellCheck={false}
                  autoComplete="off"
                  onChange={(e) => onUser(e.target.value)}
                />
              </Field>
              {portField}
            </div>
          )}
          {choice === "key-file" ? (
            <KeyFileField value={files.keyPath} onChange={(keyPath) => patch({ keyPath })} />
          ) : null}
          {choice === "password" || choice === "key-file" ? (
            <Field
              label={choice === "key-file" ? t("Key passphrase") : t("SSH password")}
              hint={
                saveAs.on && canSaveAs
                  ? t("Kept with the saved credential, not with this host.")
                  : inFile
                    ? t("Stored in DeskVNC's encrypted file. Leave blank to keep what is already saved.")
                    : t("Stored in your system keychain. Leave blank to keep what is already saved.")
              }
            >
              <input
                className="field"
                type="password"
                aria-label={t("File transfer password")}
                value={password}
                placeholder={t("Optional")}
                autoComplete="off"
                onChange={(e) => onPassword(e.target.value)}
              />
            </Field>
          ) : null}
          {canSaveAs ? (
            <div className="flex items-center gap-2 text-sm text-secondary">
              <label className="flex shrink-0 items-center gap-2">
                <input
                  type="checkbox"
                  className="accent-(--accent)"
                  checked={saveAs.on}
                  onChange={(e) => onSaveAs({ ...saveAs, on: e.target.checked })}
                />
                {t("Save as a saved credential")}
              </label>
              <input
                className="field min-w-0 flex-1"
                aria-label={t("Saved credential name")}
                value={saveAs.name ?? suggested}
                disabled={!saveAs.on}
                spellCheck={false}
                autoComplete="off"
                onChange={(e) => onSaveAs({ ...saveAs, name: e.target.value })}
              />
            </div>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

function SshTunnelSection({
  tunnel,
  passphrase,
  onChange,
  onPassphrase,
}: {
  tunnel: SshTunnelSettings | null;
  passphrase: string;
  onChange: (tunnel: SshTunnelSettings) => void;
  onPassphrase: (passphrase: string) => void;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const tun = tunnel ?? blankSshTunnel();
  const patch = (p: Partial<SshTunnelSettings>): void => onChange({ ...tun, ...p });

  return (
    <div className="space-y-4 rounded-md border border-subtle p-3">
      <label className="flex items-start gap-2.5 text-sm text-primary">
        <input
          type="checkbox"
          className="mt-0.5 accent-(--accent)"
          checked={tun.enabled}
          onChange={(e) => patch({ enabled: e.target.checked })}
        />
        <span>
          {t("Tunnel over SSH")}
          <span className="block text-xs text-tertiary">
            {t(
              "Runs the connection through an SSH login, so it works for servers that only listen on the remote computer's own loopback, and is encrypted end to end",
            )}
          </span>
        </span>
      </label>
      {tun.enabled ? (
        <>
          <div className="grid grid-cols-[1fr_120px] gap-3">
            <Field label={t("SSH host")} hint={t("Leave blank to SSH to the address above")}>
              <input
                className="field mono"
                value={tun.host}
                placeholder={t("Same as the address above")}
                spellCheck={false}
                onChange={(e) => patch({ host: e.target.value })}
              />
            </Field>
            <Field label={t("SSH port")}>
              <input
                className="field mono"
                type="number"
                min={1}
                max={65535}
                value={tun.port}
                onChange={(e) => patch({ port: parseInt(e.target.value, 10) || 22 })}
              />
            </Field>
          </div>
          <div className="grid grid-cols-2 gap-3">
            <Field label={t("User")} hint={t("Leave blank to use your local username")}>
              <input
                className="field mono"
                value={tun.user}
                placeholder={t("Same as this computer")}
                spellCheck={false}
                autoComplete="off"
                onChange={(e) => patch({ user: e.target.value })}
              />
            </Field>
            <Field
              label={t("Authentication")}
              hint={
                inFile
                  ? t("Secrets stay in DeskVNC's encrypted file or your agent")
                  : t("Secrets stay in your keychain / agent")
              }
            >
              <Select
                value={tun.auth}
                onChange={(e) =>
                  patch({ auth: e.target.value as SshTunnelSettings["auth"] })
                }
              >
                <option value="stored">{t("Saved passphrase (or agent)")}</option>
                <option value="agent">{t("SSH agent")}</option>
                <option value="key-file">{t("Private key file")}</option>
              </Select>
            </Field>
          </div>
          {tun.auth === "key-file" ? (
            <KeyFileField value={tun.keyPath} onChange={(keyPath) => patch({ keyPath })} />
          ) : null}
          {tun.auth !== "agent" ? (
            <Field
              label={tun.auth === "key-file" ? t("Key passphrase") : t("SSH password")}
              hint={
                inFile
                  ? t("Stored in DeskVNC's encrypted file, shared with the Files panel. Leave blank to keep what is already saved.")
                  : t("Stored in your system keychain, shared with the Files panel. Leave blank to keep what is already saved.")
              }
            >
              <input
                className="field"
                type="password"
                value={passphrase}
                placeholder={t("Optional")}
                autoComplete="off"
                onChange={(e) => onPassphrase(e.target.value)}
              />
            </Field>
          ) : null}
        </>
      ) : null}
    </div>
  );
}

/**
 * The size of the remote desktop, as opposed to how it is scaled once it
 * arrives.
 *
 * One control rather than a size plus a "follow the window" checkbox: the two
 * are not independent, and a fixed size that also tracked the window would
 * stop being fixed as soon as the window moved.
 */
function ResolutionField({
  value,
  onChange,
}: {
  value: RdpResolution;
  onChange: (v: RdpResolution) => void;
}): ReactNode {
  const t = useT();
  const listed =
    value.mode === "fixed" &&
    RDP_FIXED_SIZES.some(([w, h]) => w === value.width && h === value.height);
  const selected =
    value.mode === "fixed" ? (listed ? `${value.width}x${value.height}` : "custom") : value.mode;

  const pick = (v: string): void => {
    if (v === "follow-window" || v === "window-at-connect") return onChange({ mode: v });
    if (v === "custom") {
      // Seed the boxes from whatever is on screen, so switching to Custom
      // does not blank the fields the user was just looking at.
      const [w, h] = value.mode === "fixed" ? [value.width, value.height] : [1920, 1080];
      return onChange({ mode: "fixed", width: w, height: h });
    }
    const [w, h] = v.split("x").map(Number);
    onChange({ mode: "fixed", width: w, height: h });
  };

  const custom = value.mode === "fixed" && !listed;
  // Held as a number so a half typed value does not snap; the profile is only
  // written when the dialog is saved, and the range is checked on read.
  const dim = (n: number, set: (v: number) => void, label: string): ReactNode => (
    <input
      className="field"
      type="number"
      min={RDP_MIN_DIM}
      max={RDP_MAX_DIM}
      value={n}
      aria-label={label}
      onChange={(e) => set(Number(e.target.value) || 0)}
    />
  );

  return (
    <Field
      label={t("Resolution")}
      hint={
        value.mode === "follow-window"
          ? t("The remote desktop resizes as you resize this window. Windows rearranges its icons each time.")
          : value.mode === "window-at-connect"
            ? t("The remote desktop is sized to this window when you connect, then left alone.")
            : t("The remote desktop is always this size. This window scales it to fit.")
      }
    >
      <Select value={selected} onChange={(e) => pick(e.target.value)}>
        <option value="window-at-connect">{t("Match this window when connecting")}</option>
        <option value="follow-window">{t("Match this window, and keep matching")}</option>
        {RDP_FIXED_SIZES.map(([w, h]) => (
          <option key={`${w}x${h}`} value={`${w}x${h}`}>
            {w} x {h}
          </option>
        ))}
        <option value="custom">{t("Custom...")}</option>
      </Select>
      {custom && value.mode === "fixed" ? (
        <div className="mt-2 grid grid-cols-2 gap-3">
          {dim(value.width, (width) => onChange({ ...value, width }), t("Width in pixels"))}
          {dim(value.height, (height) => onChange({ ...value, height }), t("Height in pixels"))}
        </div>
      ) : null}
    </Field>
  );
}

function Field({
  label,
  hint,
  error,
  children,
}: {
  label: string;
  hint?: string;
  error?: string | null;
  children: ReactNode;
}): ReactNode {
  return (
    <label className="block">
      <span className="mb-1 block text-xs font-medium text-secondary">{label}</span>
      {children}
      {error ? (
        <span className="mt-1 block text-xs text-danger" role="alert">
          {error}
        </span>
      ) : hint ? (
        <span className="mt-1 block text-xs text-tertiary">{hint}</span>
      ) : null}
    </label>
  );
}

/**
 * Add or edit one saved credential: a name, a user name, and a password or
 * an SSH key file with its passphrase. The secret is write only, like every
 * password box in this app: an empty box keeps what is saved.
 *
 * A user name and password can instead be kept in a password manager
 * ("Stored in"): then DeskVNC keeps only which item it is, and reads the
 * login from the item each time a host connects.
 *
 * Used from the host editor ("New saved credential…") and from Preferences.
 * `protocol`, from the editor, limits the kinds to what that host can use,
 * and `near`, the host's address, lets a password manager list its logins
 * first. `onSaved` is also given the item picked, if any, so the editor can
 * fill an empty address from it.
 */
export function SavedCredentialDialog({
  initial,
  protocol,
  near,
  onSaved,
  onClose,
}: {
  initial: SavedCredential;
  protocol?: ProtocolKind;
  near?: VaultNear | null;
  onSaved: (c: SavedCredential, picked: VaultItem | null) => void;
  onClose: () => void;
}): ReactNode {
  const [c, setC] = useState<SavedCredential>(initial);
  const [secret, setSecret] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const providers = useProviders();
  // Where the user name and password are kept: "" for DeskVNC, else a
  // password manager's id.
  const [store, setStore] = useState<string>(initial.vault?.provider ?? "");
  const [vault, setVault] = useState<VaultRef | null>(initial.vault ?? null);
  const [picked, setPicked] = useState<VaultItem | null>(null);
  // The name last filled in from a picked item, so picking another replaces
  // it, and a name the user typed is never replaced.
  const [autoName, setAutoName] = useState<string | null>(null);
  const inFile = useKeptInFile();
  const editing = initial.createdAt > 0;
  const isKey = c.kind === "ssh-key";
  const inVault = store !== "";
  const storeName = providers.find((p) => p.id === store)?.name ?? providerName(store);
  // Offered for a password only (a key stays in DeskVNC), and only when
  // there is a password manager, or the credential is already kept in one.
  const showStore = c.kind === "password" && (providers.length > 0 || Boolean(initial.vault));
  const stores: ReadonlyArray<readonly [string, string]> = [
    ["", "DeskVNC"],
    ...providers.map((p) => [p.id, p.name] as const),
    ...(initial.vault && !providers.some((p) => p.id === initial.vault?.provider)
      ? [[initial.vault.provider, t("{provider} (not available)", { provider: providerName(initial.vault.provider) })] as const]
      : []),
  ];
  const kinds: ReadonlyArray<readonly [SavedCredentialKind, string]> = [
    ["password", t("User name and password")],
    ["ssh-key", t("SSH key")],
  ];
  const allowed = kinds.filter(([k]) => !protocol || credentialFits({ kind: k }, protocol));
  const patch = (p: Partial<SavedCredential>): void => setC((prev) => ({ ...prev, ...p }));

  const save = async (): Promise<void> => {
    // The item first: picking it fills in the name.
    if (inVault && !vault) {
      setError(t("Choose the {provider} item to sign in with.", { provider: storeName }));
      return;
    }
    if (!c.name.trim()) {
      setError(t("Give it a name, so you can find it in the list."));
      return;
    }
    if (isKey && !c.keyPath?.trim()) {
      setError(t("Choose the private key file."));
      return;
    }
    setBusy(true);
    try {
      if (inVault && vault) {
        // Only which item it is: no user name, no domain, and no secret.
        const local: SavedCredential = {
          ...c,
          name: c.name.trim(),
          kind: "password",
          vault,
          username: null,
          domain: null,
          keyPath: null,
        };
        const { saved } = await saveSavedCredential(local, "");
        onSaved(saved ?? { ...local, hasSecret: false }, picked);
        return;
      }
      const local: SavedCredential = { ...c, name: c.name.trim(), vault: null, domain: isKey ? null : c.domain };
      const { saved, outcome } = await saveSavedCredential(local, secret);
      // A locked store keeps the secret and writes it on unlock; the row is
      // already saved, so the picker can use it now.
      onSaved(saved ?? { ...local, hasSecret: c.hasSecret || Boolean(secret) }, null);
      if (outcome === "waiting-for-unlock") setError(null);
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog title={editing ? t("Edit Saved Credential") : t("New Saved Credential")} onClose={onClose} width={480}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          e.stopPropagation();
          void save();
        }}
      >
        <Field label={t("Name")} hint={t("How it appears when you pick it for a host")}>
          <input
            data-autofocus
            className="field"
            value={c.name}
            placeholder={isKey ? t("Lab key") : t("Office admin")}
            onChange={(e) => patch({ name: e.target.value })}
          />
        </Field>
        {allowed.length > 1 ? (
          <Field label={t("Kind")}>
            <div className="flex gap-1 rounded-md border border-subtle p-0.5" role="radiogroup" aria-label={t("Credential kind")}>
              {allowed.map(([k, label]) => (
                <button
                  key={k}
                  type="button"
                  role="radio"
                  aria-checked={c.kind === k}
                  className={classNames(
                    "flex-1 rounded-sm px-3 py-1.5 text-sm",
                    c.kind === k ? "bg-accent/12 font-medium text-accent" : "text-secondary hover:text-primary",
                  )}
                  onClick={() => {
                    patch({ kind: k });
                    // A key is kept in DeskVNC only.
                    if (k === "ssh-key") {
                      setStore("");
                      setVault(null);
                      setPicked(null);
                    }
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
          </Field>
        ) : null}
        {showStore ? (
          <Field label={t("Stored in")}>
            <div className="flex gap-1 rounded-md border border-subtle p-0.5" role="radiogroup" aria-label={t("Credential storage")}>
              {stores.map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  role="radio"
                  aria-checked={store === id}
                  className={classNames(
                    "flex-1 rounded-sm px-3 py-1.5 text-sm",
                    store === id ? "bg-accent/12 font-medium text-accent" : "text-secondary hover:text-primary",
                  )}
                  onClick={() => {
                    setStore(id);
                    // An item of one password manager is no item of another.
                    if (id !== "" && vault && vault.provider !== id) {
                      setVault(null);
                      setPicked(null);
                    }
                  }}
                >
                  {label}
                </button>
              ))}
            </div>
          </Field>
        ) : null}
        {inVault ? (
          <div className="space-y-1.5">
            <VaultItemPicker
              provider={store}
              value={vault}
              near={near}
              onPick={(ref, item) => {
                setVault(ref);
                setPicked(item);
                if (!c.name.trim() || c.name === autoName) {
                  patch({ name: item.name });
                  setAutoName(item.name);
                }
              }}
              onClear={() => {
                setVault(null);
                setPicked(null);
              }}
            />
            <p className="text-xs text-tertiary">
              {t("The user name and password are read from {provider} each time you connect. DeskVNC keeps neither.", {
                provider: storeName,
              })}
              {initial.hasSecret && !initial.vault ? ` ${t("Saving removes the password DeskVNC kept for it.")}` : null}
            </p>
          </div>
        ) : (
          <>
        <div className={isKey ? "" : "grid grid-cols-2 gap-3"}>
          <Field
            label={t("User name")}
            hint={isKey ? t("Leave blank to sign in as the same user as this computer") : t("Leave blank to be asked when you connect")}
          >
            <input
              className="field"
              value={c.username ?? ""}
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              onChange={(e) => patch({ username: e.target.value })}
            />
          </Field>
          {isKey ? null : (
            <Field label={t("Domain")} hint={t("Remote Desktop only. Leave blank for a local account.")}>
              <input
                className="field"
                value={c.domain ?? ""}
                placeholder={t("Optional")}
                autoComplete="off"
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                onChange={(e) => patch({ domain: e.target.value })}
              />
            </Field>
          )}
        </div>
        {isKey ? <KeyFileField value={c.keyPath} onChange={(keyPath) => patch({ keyPath })} /> : null}
        <Field
          label={isKey ? t("Key passphrase") : t("Password")}
          hint={
            c.hasSecret && !secret
              ? inFile
                ? t("A secret is saved in DeskVNC's encrypted file. Leave blank to keep it.")
                : t("A secret is saved in your system keychain. Leave blank to keep it.")
              : isKey
                ? inFile
                  ? t("Only needed if the key itself is protected. Stored in DeskVNC's encrypted file, protected by your master password.")
                  : t("Only needed if the key itself is protected. Stored in your system keychain.")
                : inFile
                  ? t("Stored in DeskVNC's encrypted file, protected by your master password")
                  : t("Stored in your system keychain, never in a file")
          }
        >
          <input
            className="field"
            type="password"
            value={secret}
            placeholder={c.hasSecret ? `••••••••  ${t("(unchanged)")}` : t("Optional")}
            autoComplete="off"
            onChange={(e) => setSecret(e.target.value)}
          />
        </Field>
          </>
        )}
        {error ? (
          <p className="text-xs text-danger" role="alert">
            {error}
          </p>
        ) : null}
        <div className="flex justify-end gap-2 pt-1">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-primary" disabled={busy}>
            {editing ? t("Save Credential") : t("Add Credential")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
