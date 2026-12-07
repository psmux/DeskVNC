/**
 * Interactive authentication prompt (PRD/10 §3.4).
 *
 * Raised by `session://event` `credentials-required` while the handshake is
 * PAUSED. Answering sends `provide_credentials`; dismissing sends
 * `cancel_credentials` and abandons the attempt.
 *
 * Notes that matter:
 * - The username field exists ONLY for identity-carrying methods
 *   (`kind === "username-and-password"`).
 * - "Remember" is opt-in and defaults to OFF, unless this host already has a
 *   saved password (`savedBefore`): that person opted in when they saved it.
 *   The checkbox is a *request*: the
 *   shell holds the value in memory and writes it to the keychain only after
 *   the server accepts it, so a wrong password is never persisted. Once
 *   ticked it stays ticked for the next prompt in this window, along with
 *   the user name and domain (`previous`, see `promptStart`).
 * - The 8-character notice is a hard requirement for DES-based methods, which
 *   truncate silently, a 20-character password that "works" here would fail
 *   confusingly elsewhere.
 * - Nothing is echoed back out: this component is the only place the secret
 *   exists in JS, and it lives in state that unmounts with the dialog.
 */
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { IconAlert, IconLock } from "./icons";
import type { CredentialRequest, ProtocolKind } from "../lib/types";
import { promptNeedsDomain } from "../lib/types";
import { promptStart, splitDomainUser, type PromptAnswer } from "../lib/credentials";
import { useKeptInFile } from "../lib/credentialStore";
import { useT } from "../i18n";

/** DES truncation point for VncAuth / TLSVnc / X509Vnc. */
const VNC_PASSWORD_LIMIT = 8;

export function CredentialPrompt({
  request,
  hostName,
  protocol,
  previous,
  savedBefore = false,
  onSubmit,
  onCancel,
}: {
  request: CredentialRequest;
  hostName: string;
  /** The last answer given in this window, so this prompt starts from it. */
  previous?: PromptAnswer | null;
  /** This host already has a saved password, so "Remember" starts ticked. */
  savedBefore?: boolean;
  /** Which protocol is asking. RDP is the one that takes a logon domain. */
  protocol: ProtocolKind;
  onSubmit: (
    username: string | null,
    domain: string | null,
    password: string,
    save: boolean,
  ) => void;
  onCancel: () => void;
}): ReactNode {
  const t = useT();
  const inFile = useKeptInFile();
  const needsDomain = promptNeedsDomain(protocol);
  // An RDP logon is always user-first, whatever kind the request names.
  const needsUsername = needsDomain || request.kind === "username-and-password";
  // Computed once, on mount: what the person types after that is theirs.
  const [start] = useState(() => promptStart(request.usernameHint, previous, savedBefore));
  const [username, setUsername] = useState(start.username);
  const [domain, setDomain] = useState(start.domain);
  const [password, setPassword] = useState("");
  const [save, setSave] = useState(start.save); // opt-in, per PRD/10 §3.4
  // A Windows account can have no password at all, and Windows takes one
  // over Remote Desktop when its "Limit local account use of blank passwords
  // to console logon only" policy is Disabled (issue #124). An empty box
  // still means "not typed yet", so the blank has to be chosen on purpose.
  const [noPassword, setNoPassword] = useState(false);
  const submitted = useRef(false);

  // A rejected attempt re-raises the prompt with a higher `attempt`. Clear the
  // password (it was wrong) and re-arm submission, but keep what the user
  // typed for the user name, the domain and their "remember" choice. A
  // rejected password rarely means the domain was wrong.
  useEffect(() => {
    submitted.current = false;
    setPassword("");
  }, [request.attempt]);

  /**
   * Move a typed `CORP\alice` into the two fields.
   *
   * The move is visible rather than silent, so somebody who typed it sees
   * where it went. `@` is never a separator: an RDP server accepts a UPN as
   * the user name with an empty domain, and splitting `alice@corp.example`
   * would fail against Entra ID and against any forest whose NetBIOS name is
   * not the DNS label.
   */
  const onUsernameChange = (raw: string): void => {
    if (!needsDomain || !raw.includes("\\")) {
      setUsername(raw);
      return;
    }
    // An explicit prefix wins even over a domain already typed by hand:
    // typing `CORP\alice` after filling the domain box is an unambiguous
    // correction, not an accident.
    const split = splitDomainUser(raw);
    setUsername(split.user);
    if (split.domain !== null) setDomain(split.domain);
  };

  const retry = request.attempt > 1;
  const truncating = request.truncatesPassword && password.length > VNC_PASSWORD_LIMIT;

  // Only RDP offers the blank: it is the protocol with Windows accounts.
  const blank = needsDomain && noPassword;
  const ready = blank || password.length > 0;

  const submit = (e: FormEvent): void => {
    e.preventDefault();
    if (submitted.current || !ready) return;
    submitted.current = true;
    onSubmit(
      needsUsername ? username : null,
      needsDomain && domain.trim() !== "" ? domain.trim() : null,
      blank ? "" : password,
      save,
    );
  };

  return (
    <Dialog title={t("Authentication required")} onClose={onCancel} width={460}>
      {/* A <form> so Enter submits from either field for free. Escape is
          handled by Dialog and maps to Cancel. */}
      <form className="space-y-4" onSubmit={submit}>
        <div className="flex items-start gap-3">
          <span className="mt-0.5 shrink-0 text-accent">
            <IconLock size={20} />
          </span>
          <div className="min-w-0">
            <p className="text-sm text-primary">
              {/* The host name goes where the translation puts {name}, in bold. */}
              {(needsDomain
                ? t("{name} needs your Windows sign-in before it will let you in.")
                : needsUsername
                  ? t("{name} needs a user name and password before it will let you in.")
                  : t("{name} needs a password before it will let you in.")
              )
                .split("{name}")
                .map((piece, i) => (
                  <span key={i}>
                    {i > 0 ? <strong className="break-words">{hostName}</strong> : null}
                    {piece}
                  </span>
                ))}
            </p>
            <p className="mt-0.5 text-xs text-tertiary">{request.method}</p>
          </div>
        </div>

        {retry ? (
          <div
            className="flex items-start gap-2.5 rounded-md bg-danger-subtle p-3"
            role="alert"
            aria-live="assertive"
          >
            <span className="mt-0.5 shrink-0 text-danger">
              <IconAlert size={16} />
            </span>
            <p className="text-sm text-primary">
              {request.error?.trim() || t("Incorrect password. Try again.")}
              <span className="mt-0.5 block text-xs text-secondary">
                {t("Attempt {count}", { count: request.attempt })}
              </span>
            </p>
          </div>
        ) : null}

        {needsUsername ? (
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-secondary">{t("User name")}</span>
            <input
              data-autofocus
              className="field"
              type="text"
              name="username"
              autoComplete="username"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              value={username}
              onChange={(e) => onUsernameChange(e.target.value)}
            />
          </label>
        ) : null}

        {needsDomain ? (
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-secondary">{t("Domain")}</span>
            <input
              className="field"
              type="text"
              name="domain"
              autoComplete="off"
              autoCapitalize="none"
              autoCorrect="off"
              spellCheck={false}
              value={domain}
              onChange={(e) => setDomain(e.target.value)}
              aria-describedby="rdp-domain-hint"
            />
            <span id="rdp-domain-hint" className="mt-1 block text-xs text-tertiary">
              {t("Leave blank for a local account, or if your user name is already an email-style name.")}
            </span>
          </label>
        ) : null}

        <label className="block">
          <span className="mb-1 block text-xs font-medium text-secondary">{t("Password")}</span>
          <input
            data-autofocus={needsUsername ? undefined : true}
            className="field"
            type="password"
            name="password"
            autoComplete="current-password"
            spellCheck={false}
            aria-describedby={truncating ? "vnc-truncation-warning" : undefined}
            value={blank ? "" : password}
            disabled={blank}
            placeholder={blank ? t("No password") : undefined}
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>

        {needsDomain ? (
          <label className="flex items-start gap-2.5 text-sm text-primary">
            <input
              type="checkbox"
              name="no-password"
              className="mt-0.5 accent-(--accent)"
              checked={noPassword}
              onChange={(e) => setNoPassword(e.target.checked)}
            />
            <span>
              {t("This account has no password")}
              <span className="block text-xs text-tertiary">
                {t("Windows accepts this only when the remote computer allows blank passwords over Remote Desktop.")}
              </span>
            </span>
          </label>
        ) : null}

        {truncating ? (
          <p
            id="vnc-truncation-warning"
            className="flex items-start gap-2 rounded-md bg-warning-subtle p-2.5 text-xs text-primary"
            role="status"
            aria-live="polite"
          >
            <span className="mt-px shrink-0 text-warning">
              <IconAlert size={14} />
            </span>
            <span>
              {t("This server uses legacy VNC authentication, only the first {count} characters are used.", {
                count: VNC_PASSWORD_LIMIT,
              })}
            </span>
          </p>
        ) : null}

        <label className="flex items-start gap-2.5 text-sm text-primary">
          <input
            type="checkbox"
            className="mt-0.5 accent-(--accent)"
            checked={save}
            onChange={(e) => setSave(e.target.checked)}
          />
          <span>
            {t("Remember for this computer")}
            <span className="block text-xs text-tertiary">
              {inFile
                ? t("Stored in DeskVNC's encrypted file, protected by your master password. Saved only if this password works.")
                : t("Stored in your system keychain, never in a file. Saved only if this password works.")}
            </span>
          </span>
        </label>

        <div className="flex justify-end gap-2.5 pt-1">
          <button type="button" className="btn-secondary" onClick={onCancel}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-primary disabled:opacity-40" disabled={!ready}>
            {t("Connect")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
