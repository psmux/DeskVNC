/**
 * Forgetting what a host keeps for itself: the editor's inline control and
 * the confirmation behind the library's right click item.
 *
 * Both call `delete_password` with `keepUserNames`, which takes every secret
 * out of the host's entry in the keychain (or the encrypted file): the VNC
 * or Boundary unattended password, the VNC account password, the Remote
 * Desktop password and its gateway password, the SSH password, and the key
 * passphrase (an SSH key's or the SSH tunnel's). The user names and the
 * domain stay, so the next connect asks for the password only. The wording
 * says both halves.
 *
 * A saved credential the host links to lives under its own entry and is
 * never touched by this. Leaving one is a different action, "Stop using".
 */
import { useState, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { t, useT } from "../i18n";

/** What forgetting removes, as one paragraph. `inFile`: the secrets live in
 *  DeskVNC's encrypted file rather than the system keychain. */
export function forgetPasswordSummary(inFile: boolean): string {
  return inFile
    ? t("This removes the passwords and any key passphrase DeskVNC keeps for this host in its encrypted file. The user names and domain stay saved. You will be asked for the password when you next connect.")
    : t("This removes the passwords and any key passphrase DeskVNC keeps for this host in your system keychain. The user names and domain stay saved. You will be asked for the password when you next connect.");
}

/** The line added when the host signs in with a saved credential. */
export function forgetKeepsCredential(name: string | null): string {
  return name
    ? t("The saved credential {name} is not changed, and this host still signs in with it.", { name })
    : t("The saved credential this host uses is not changed.");
}

/**
 * The button under the editor's password box, and the confirmation it opens
 * in place. `onForget` does the removal and throws when it could not.
 */
export function ForgetPasswordInline({
  inFile,
  onForget,
}: {
  inFile: boolean;
  onForget: () => Promise<void>;
}): ReactNode {
  const t = useT();
  const [stage, setStage] = useState<"idle" | "confirm" | "busy">("idle");
  const [error, setError] = useState<string | null>(null);

  if (stage === "idle") {
    return (
      <div className="flex flex-wrap items-center gap-2 text-xs">
        <button
          type="button"
          className="btn-secondary !py-1 text-xs"
          onClick={() => {
            setError(null);
            setStage("confirm");
          }}
        >
          {t("Forget saved password…")}
        </button>
        {error ? (
          <span role="alert" className="text-danger">
            {t("Could not forget the saved password: {error}", { error })}
          </span>
        ) : null}
      </div>
    );
  }

  const busy = stage === "busy";
  return (
    <div
      role="group"
      aria-label={t("Forget saved password")}
      className="space-y-2 rounded-md border border-subtle bg-inset px-3 py-2 text-sm"
    >
      <p className="text-secondary">{forgetPasswordSummary(inFile)}</p>
      <div className="flex justify-end gap-2">
        <button type="button" className="btn-secondary" disabled={busy} onClick={() => setStage("idle")}>
          {t("Keep it")}
        </button>
        <button
          type="button"
          className="btn-danger"
          disabled={busy}
          onClick={() => {
            setStage("busy");
            onForget().then(
              () => setStage("idle"),
              (err: unknown) => {
                setError(err instanceof Error ? err.message : String(err));
                setStage("idle");
              },
            );
          }}
        >
          {t("Forget")}
        </button>
      </div>
    </div>
  );
}

/** The library's confirmation, for the right click item. */
export function ForgetPasswordDialog({
  hostName,
  inFile,
  credentialName,
  usesCredential,
  onConfirm,
  onClose,
}: {
  hostName: string;
  inFile: boolean;
  /** The linked saved credential's name, when it is known. */
  credentialName: string | null;
  /** The host names a saved credential. */
  usesCredential: boolean;
  onConfirm: () => void;
  onClose: () => void;
}): ReactNode {
  const t = useT();
  return (
    <Dialog title={t("Forget saved password for {name}", { name: hostName })} onClose={onClose} width={440} danger>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          onConfirm();
        }}
      >
        <p className="text-sm text-secondary">{forgetPasswordSummary(inFile)}</p>
        {usesCredential ? <p className="text-sm text-secondary">{forgetKeepsCredential(credentialName)}</p> : null}
        <div className="flex justify-end gap-2.5">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn-danger" data-autofocus>
            {t("Forget")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
