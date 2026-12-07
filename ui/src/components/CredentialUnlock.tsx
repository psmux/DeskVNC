/**
 * Asks for the master password of the encrypted credential file, the store
 * DeskVNC uses when the computer has no usable keychain.
 *
 * `CredentialUnlockHost` is mounted once in the main window. It opens the
 * dialog when a save had to wait for the unlock (`credential-store-locked`),
 * once at start when a file from an earlier run is locked, and whenever
 * Preferences asks (`OPEN_CREDENTIAL_UNLOCK`). Closing it is respected for the
 * rest of the run: later saves that have to wait say so in a toast with an
 * Unlock action instead of opening it again.
 */
import { useCallback, useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { IconLock } from "./icons";
import { safeListen } from "../lib/tauri";
import {
  CREDENTIAL_STORE_LOCKED,
  credentialStatus,
  isLockedError,
  unlockCredentials,
  type CredentialStatus,
} from "../lib/credentialStore";
import { useToasts } from "../state/ToastContext";
import { t, tn, useT } from "../i18n";

/** A window event Preferences dispatches to open the dialog on request. */
export const OPEN_CREDENTIAL_UNLOCK = "deskvnc:open-credential-unlock";
/** Dispatched after a successful unlock, so open views can re-read the status. */
export const CREDENTIALS_UNLOCKED = "deskvnc:credentials-unlocked";
/**
 * Dispatched when a request to unlock is over, with `{ unlocked }`: true
 * after an unlock or when the store was open already, false when the person
 * closed the dialog or the status could not be read.
 */
export const CREDENTIAL_UNLOCK_ENDED = "deskvnc:credential-unlock-ended";

function unlockEnded(unlocked: boolean): void {
  window.dispatchEvent(new CustomEvent(CREDENTIAL_UNLOCK_ENDED, { detail: { unlocked } }));
}

/**
 * Opens the master password dialog, the same one every locked save raises,
 * and resolves `true` once the store is unlocked (or turns out to be open
 * already), `false` when the person closes it. Needs `CredentialUnlockHost`
 * mounted in this window, as it is in the main window.
 */
export function requestCredentialUnlock(): Promise<boolean> {
  return new Promise((resolve) => {
    const onEnded = (e: Event): void => {
      window.removeEventListener(CREDENTIAL_UNLOCK_ENDED, onEnded);
      resolve((e as CustomEvent<{ unlocked?: boolean }>).detail?.unlocked === true);
    };
    window.addEventListener(CREDENTIAL_UNLOCK_ENDED, onEnded);
    window.dispatchEvent(new Event(OPEN_CREDENTIAL_UNLOCK));
  });
}

/**
 * Runs `op`. When it fails because the encrypted password file is locked,
 * asks for the master password and runs `op` once more after the unlock.
 * When the person does not unlock, rejects with `stillLocked`, a plain
 * sentence for them, instead of the shell's message. Any other failure,
 * and a second locked failure, rejects as it came.
 */
export async function withCredentialUnlock<T>(op: () => Promise<T>, stillLocked: string): Promise<T> {
  try {
    return await op();
  } catch (err) {
    if (!isLockedError(err)) throw err;
    if (!(await requestCredentialUnlock())) throw new Error(stillLocked);
    return await op();
  }
}

export const MIN_MASTER_PASSWORD = 8;

export type UnlockMode = "create" | "enter";

export function CredentialUnlockDialog({
  mode,
  waiting,
  onUnlock,
  onClose,
}: {
  mode: UnlockMode;
  /** Saves waiting for this unlock. */
  waiting: number;
  onUnlock: (masterPassword: string) => Promise<void>;
  onClose: () => void;
}): ReactNode {
  const t = useT();
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const creating = mode === "create";
  const tooShort = creating && password.length > 0 && password.length < MIN_MASTER_PASSWORD;
  const mismatch = creating && confirm.length > 0 && confirm !== password;
  const ready =
    password.length > 0 &&
    !busy &&
    (!creating || (password.length >= MIN_MASTER_PASSWORD && confirm === password));

  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault();
    if (!ready) return;
    setBusy(true);
    setError(null);
    try {
      await onUnlock(password);
    } catch (err) {
      setError(
        /master password/i.test(String(err))
          ? t("That master password is not the one this file was locked with.")
          : t("Could not unlock the password file: {error}", { error: String(err) }),
      );
      setBusy(false);
    }
  };

  const waitingLine =
    waiting > 0
      ? tn(
          waiting,
          "One password you asked to remember is waiting for this.",
          "{count} passwords you asked to remember are waiting for this.",
        )
      : null;

  return (
    <Dialog
      title={creating ? t("Choose a master password") : t("Unlock saved passwords")}
      onClose={onClose}
      width={460}
    >
      <form className="space-y-4" onSubmit={(e) => void submit(e)}>
        <div className="flex items-start gap-3">
          <span className="mt-0.5 shrink-0 text-accent">
            <IconLock size={20} />
          </span>
          <p className="text-sm text-primary" data-testid="unlock-explainer">
            {creating
              ? t(
                  "This computer has no keychain DeskVNC can use, so saved passwords are kept in an encrypted file instead. Choose a master password for it. You will be asked for it once each time DeskVNC starts.",
                )
              : t("Saved passwords on this computer are kept in an encrypted file. Enter its master password to use them.")}
            {waitingLine ? <span className="mt-1 block text-xs text-secondary">{waitingLine}</span> : null}
          </p>
        </div>

        <label className="block">
          <span className="mb-1 block text-xs font-medium text-secondary">{t("Master password")}</span>
          <input
            data-autofocus
            className="field"
            type="password"
            name="master-password"
            autoComplete={creating ? "new-password" : "current-password"}
            spellCheck={false}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>
        {tooShort ? (
          <p className="text-xs text-tertiary">
            {t("Use at least {count} characters.", { count: MIN_MASTER_PASSWORD })}
          </p>
        ) : null}

        {creating ? (
          <label className="block">
            <span className="mb-1 block text-xs font-medium text-secondary">{t("Type it again")}</span>
            <input
              className="field"
              type="password"
              name="master-password-confirm"
              autoComplete="new-password"
              spellCheck={false}
              value={confirm}
              onChange={(e) => setConfirm(e.target.value)}
            />
          </label>
        ) : null}
        {mismatch ? <p className="text-xs text-danger">{t("The two passwords differ.")}</p> : null}

        {error ? (
          <p className="rounded-md bg-danger-subtle p-2.5 text-xs text-primary" role="alert">
            {error}
          </p>
        ) : null}

        <div className="flex justify-end gap-2.5 pt-1">
          <button type="button" className="btn-secondary" onClick={onClose}>
            {t("Not now")}
          </button>
          <button type="submit" className="btn-primary disabled:opacity-40" disabled={!ready}>
            {creating ? t("Create") : t("Unlock")}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

export function CredentialUnlockHost(): ReactNode {
  const [status, setStatus] = useState<CredentialStatus | null>(null);
  const [open, setOpen] = useState(false);
  const declined = useRef(false);
  const { push } = useToasts();

  const show = useCallback(async (): Promise<void> => {
    const now = await credentialStatus();
    if (!now || now.backend !== "Locked") {
      // Open already (unlocked a moment ago) means there is nothing to ask.
      unlockEnded(now !== null);
      return;
    }
    setStatus(now);
    setOpen(true);
  }, []);

  // A file from an earlier run is asked for once at start; with no file
  // there is nothing to unlock until something is saved.
  useEffect(() => {
    void credentialStatus().then((now) => {
      if (now && now.backend === "Locked" && now.vaultExists) {
        setStatus(now);
        setOpen(true);
      }
    });
  }, []);

  useEffect(() => {
    const unlisten = safeListen<{ hostId: string }>(CREDENTIAL_STORE_LOCKED, () => {
      if (!declined.current) {
        void show();
        return;
      }
      push("warning", t("A password is waiting to be saved until you unlock saved passwords."), {
        label: t("Unlock"),
        run: () => void show(),
      });
    });
    return () => {
      void unlisten.then((f) => f());
    };
  }, [push, show]);

  useEffect(() => {
    const onAsk = (): void => void show();
    window.addEventListener(OPEN_CREDENTIAL_UNLOCK, onAsk);
    return () => window.removeEventListener(OPEN_CREDENTIAL_UNLOCK, onAsk);
  }, [show]);

  if (!open || !status) return null;
  return (
    <CredentialUnlockDialog
      mode={status.vaultExists ? "enter" : "create"}
      waiting={status.parkedSaves}
      onUnlock={async (pw) => {
        const written = await unlockCredentials(pw);
        setOpen(false);
        window.dispatchEvent(new CustomEvent(CREDENTIALS_UNLOCKED, { detail: written }));
        unlockEnded(true);
        push(
          "success",
          written.length > 0
            ? t("Saved passwords are unlocked and the waiting password is saved.")
            : t("Saved passwords are unlocked."),
        );
      }}
      onClose={() => {
        declined.current = true;
        setOpen(false);
        unlockEnded(false);
      }}
    />
  );
}
