/**
 * Forgetting what a host keeps for itself: the editor's inline control and
 * the confirmation behind the library's right click item.
 *
 * `delete_password` drops the host's whole entry in the keychain (or the
 * encrypted file), which holds every secret the editor writes for it: the
 * VNC or Boundary unattended password, the Remote Desktop password and its
 * gateway password, the SSH password or key passphrase, the SSH tunnel's
 * passphrase, and the user names and domain saved beside them. The wording
 * says all of that, because a button called "password" that also takes the
 * user name would surprise somebody.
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
    ? t("This removes everything DeskVNC keeps for this host in its encrypted file: the passwords, any key passphrase, and the user names and domain saved with them. You will be asked again when you next connect.")
    : t("This removes everything DeskVNC keeps for this host in your system keychain: the passwords, any key passphrase, and the user names and domain saved with them. You will be asked again when you next connect.");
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
