/**
 * The unlock window: the one place a password manager's master password is
 * typed.
 *
 * The shell opens it with `request_secret_provider_unlock`, as a small window
 * of its own at `index.html?providerUnlock=<id>`, labelled
 * `provider-unlock-<id>`. `App` renders this and nothing else there: no host
 * list, no sessions, no agent plane. Only this window may call
 * `unlock_secret_provider`; the shell checks the calling window's label as
 * well as the capability.
 *
 * What it asks for comes from the provider (`secret_provider_unlock_prompt`):
 * a list of fields, or nothing at all when the provider's own app asks
 * ("delegated"). What is typed is dropped from state the moment it is sent,
 * and again when the window goes away.
 */
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { IconLock } from "./icons";
import { providerName } from "../lib/providerStore";
import {
  secretProviderUnlockPrompt,
  unlockSecretProvider,
  type UnlockField,
  type UnlockPrompt,
} from "../lib/secretProviders";
import { pickOneFile } from "../lib/tauri";

/** Close this window. Outside Tauri (tests, a plain browser) there is none to close. */
async function closeThisWindow(): Promise<void> {
  try {
    const { getCurrentWindow } = await import("@tauri-apps/api/window");
    const win = getCurrentWindow();
    await win.close().catch(() => win.destroy());
  } catch {
    window.close();
  }
}

export function ProviderUnlockWindow({
  provider,
  onDone = closeThisWindow,
}: {
  provider: string;
  /** Called after a successful unlock, and on Cancel. Closes the window. */
  onDone?: () => void | Promise<void>;
}): ReactNode {
  const [prompt, setPrompt] = useState<UnlockPrompt | null>(null);
  // The shell names the provider in its prompt; the built in table is only
  // for the moment before that answer arrives.
  const name = prompt?.name ?? providerName(provider);
  const [values, setValues] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // What is typed lives in `values` and nowhere else; this mirror exists only
  // so the unmount below can blank it.
  const valuesRef = useRef(values);
  valuesRef.current = values;

  useEffect(() => {
    document.title = `Unlock ${name}`;
  }, [name]);

  useEffect(() => {
    let live = true;
    secretProviderUnlockPrompt(provider)
      .then((p) => {
        if (live) setPrompt(p);
      })
      .catch((err: unknown) => {
        if (live) setError(String(err));
      });
    return () => {
      live = false;
    };
  }, [provider]);

  // On the way out, overwrite what was typed before letting go of it. A JS
  // string cannot be wiped, but nothing here keeps a reference past this.
  useEffect(
    () => () => {
      for (const k of Object.keys(valuesRef.current)) valuesRef.current[k] = "";
      valuesRef.current = {};
    },
    [],
  );

  useEffect(() => {
    const onKey = (e: KeyboardEvent): void => {
      if (e.key === "Escape" && !busy) {
        e.preventDefault();
        setValues({});
        void onDone();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [busy, onDone]);

  const fields: UnlockField[] = prompt?.kind === "fields" ? prompt.fields : [];
  const filled = fields.every((f) => f.kind === "text" || (values[f.id] ?? "").length > 0);
  const ready = prompt !== null && filled && !busy;

  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault();
    if (!ready || !prompt) return;
    const sent: Record<string, string> = {};
    if (prompt.kind === "fields") {
      for (const f of prompt.fields) sent[f.id] = values[f.id] ?? "";
    }
    // Out of state before the answer comes back: a wrong password means
    // typing it again, not finding it still in the box.
    setValues({});
    setBusy(true);
    setError(null);
    try {
      await unlockSecretProvider(provider, sent);
      // The shell tells every window (`secret-providers-changed`).
      await onDone();
    } catch (err) {
      setError(String(err));
    } finally {
      for (const k of Object.keys(sent)) sent[k] = "";
      setBusy(false);
    }
  };

  const set = (id: string, v: string): void => setValues((prev) => ({ ...prev, [id]: v }));

  return (
    <div className="flex min-h-screen items-center justify-center bg-canvas p-5" data-testid="provider-unlock-window">
      <form className="w-full max-w-sm space-y-4" onSubmit={(e) => void submit(e)}>
        <div className="flex items-start gap-3">
          <span className="mt-0.5 shrink-0 text-accent">
            <IconLock size={20} />
          </span>
          <div>
            <h1 className="text-base font-semibold text-primary">Unlock {name}</h1>
            <p className="mt-1 text-sm text-secondary" data-testid="provider-unlock-explainer">
              {prompt?.kind === "delegated"
                ? `${name} asks for this itself, in its own app. Answer it there, then press Continue.`
                : `What you type here goes to ${name} and is not saved by DeskVNC.`}
            </p>
          </div>
        </div>

        {fields.map((f, i) => (
          <label key={f.id} className="block">
            <span className="mb-1 block text-xs font-medium text-secondary">{f.label}</span>
            {f.kind === "filePath" ? (
              <div className="flex gap-2">
                <input
                  className="field mono min-w-0 flex-1"
                  value={values[f.id] ?? ""}
                  autoComplete="off"
                  spellCheck={false}
                  aria-label={f.label}
                  autoFocus={i === 0}
                  onChange={(e) => set(f.id, e.target.value)}
                />
                <button
                  type="button"
                  className="btn-secondary shrink-0"
                  onClick={() =>
                    void pickOneFile(f.label).then((p) => {
                      if (p) set(f.id, p);
                    })
                  }
                >
                  Browse…
                </button>
              </div>
            ) : (
              <input
                className="field"
                type={f.kind === "secret" ? "password" : "text"}
                value={values[f.id] ?? ""}
                autoComplete="off"
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                aria-label={f.label}
                autoFocus={i === 0}
                onChange={(e) => set(f.id, e.target.value)}
              />
            )}
          </label>
        ))}

        {error ? (
          <p className="rounded-md bg-danger-subtle p-2.5 text-xs text-primary" role="alert">
            {error}
          </p>
        ) : null}

        <div className="flex justify-end gap-2.5 pt-1">
          <button
            type="button"
            className="btn-secondary"
            onClick={() => {
              setValues({});
              void onDone();
            }}
          >
            Cancel
          </button>
          <button type="submit" className="btn-primary disabled:opacity-40" disabled={!ready}>
            {busy ? "Unlocking…" : prompt?.kind === "delegated" ? "Continue" : "Unlock"}
          </button>
        </div>
      </form>
    </div>
  );
}
