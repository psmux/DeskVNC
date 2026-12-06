/**
 * Password managers: where a saved credential can keep its user name and
 * password instead of DeskVNC.
 *
 * Three pieces, all reading the same provider list:
 *
 * - `VaultItemPicker`, in the saved credential editor, picks the item a
 *   credential signs in with.
 * - `ProviderList`, in Preferences, shows each provider's state.
 * - `ProviderUnlockHost`, mounted once in the main window, asks for a
 *   provider's master password when a connect needed it and it was locked,
 *   or when either of the other two asks.
 *
 * Nothing here ever holds a password from a vault. A search returns names,
 * user names and the machines an item's links name; the shell fetches the
 * login when a session connects.
 */
import { useEffect, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { IconLock } from "./icons";
import { safeListenHere } from "../lib/tauri";
import { cachedProviders, providerName, providersChanged, subscribeProviders } from "../lib/providerStore";
import {
  OPEN_PROVIDER_UNLOCK,
  SECRET_PROVIDER_LOCKED,
  canUnlock,
  describeProvider,
  isProviderLockedError,
  itemLabel,
  lockSecretProvider,
  searchSecretProvider,
  unlockSecretProvider,
  vaultRefFromItem,
  type ProviderInfo,
  type VaultItem,
  type VaultNear,
  type VaultRef,
} from "../lib/secretProviders";
import { useToasts } from "../state/ToastContext";

/** Shorter than this and a search would list most of a vault. */
const MIN_QUERY = 2;
const SEARCH_DELAY_MS = 300;

/**
 * The provider list, shared with everything else in this window that shows
 * it (see `providerStore.ts`), and kept current when a provider is unlocked
 * or locked here or in another window.
 */
export function useProviders(): ProviderInfo[] {
  const [providers, setProviders] = useState<ProviderInfo[]>(() => cachedProviders() ?? []);
  useEffect(() => subscribeProviders(setProviders), []);
  return providers;
}

function askToUnlock(provider: ProviderInfo): void {
  window.dispatchEvent(
    new CustomEvent(OPEN_PROVIDER_UNLOCK, { detail: { provider: provider.id, name: provider.name } }),
  );
}

// ------------------------------------------------------------ credential editor

/**
 * Pick the password manager item a saved credential signs in with.
 *
 * Opened from a host's editor it knows that host (`near`), and before
 * anything is typed it lists the logins whose links name it. Typing searches
 * the whole vault, those for the host first.
 */
export function VaultItemPicker({
  provider: providerId,
  value,
  near,
  onPick,
  onClear,
}: {
  /** The provider's id. */
  provider: string;
  value: VaultRef | null;
  /** The host being edited, if any. */
  near?: VaultNear | null;
  onPick: (ref: VaultRef, item: VaultItem) => void;
  /** "Change": forget the item so another can be picked. */
  onClear: () => void;
}): ReactNode {
  const providers = useProviders();
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<VaultItem[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [searching, setSearching] = useState(false);

  const provider = providers.find((p) => p.id === providerId) ?? null;
  const ready = provider?.state === "ready";
  const name = provider?.name ?? providerName(providerId);
  const nearAddress = near?.address.trim() ?? "";
  const nearPort = near?.port ?? null;
  const q = query.trim();
  // An empty box lists the logins for the host, when there is one to name.
  const forHost = q.length === 0 && nearAddress.length >= MIN_QUERY;

  useEffect(() => {
    if (value || !ready || (q.length < MIN_QUERY && !forHost)) {
      setResults(null);
      setError(null);
      setSearching(false);
      return;
    }
    const at: VaultNear | null = nearAddress ? { address: nearAddress, port: nearPort } : null;
    let live = true;
    setSearching(true);
    const timer = window.setTimeout(() => {
      searchSecretProvider(providerId, forHost ? "" : q, at)
        .then((found) => {
          if (!live) return;
          setResults(found);
          setError(null);
        })
        .catch((err: unknown) => {
          if (!live) return;
          setResults(null);
          if (isProviderLockedError(err)) {
            // Locked since the list was read: say so through the list. The
            // shell announces unlocks and locks made here, but not a vault
            // that locked itself (a timeout, `bw lock` in a terminal).
            providersChanged();
          } else {
            setError(String(err));
          }
        })
        .finally(() => {
          if (live) setSearching(false);
        });
    }, SEARCH_DELAY_MS);
    return () => {
      // A search answered after this one was replaced is not shown.
      live = false;
      window.clearTimeout(timer);
    };
  }, [providerId, value, ready, q, forHost, nearAddress, nearPort]);

  const state = provider ? (
    !ready ? (
      <div className="flex items-center justify-between gap-3">
        <p className="text-xs text-tertiary" data-testid="vault-item-state">
          {describeProvider(provider)}
        </p>
        {canUnlock(provider) ? (
          <button type="button" className="btn-secondary shrink-0" onClick={() => askToUnlock(provider)}>
            Unlock
          </button>
        ) : null}
      </div>
    ) : null
  ) : (
    <p className="text-xs text-tertiary" data-testid="vault-item-state">
      {name} is not available on this computer.
    </p>
  );

  return (
    <div className="space-y-2 rounded-md border border-subtle p-2.5" data-testid="vault-item-picker">
      {value ? (
        <div className="flex items-center justify-between gap-3">
          <p className="min-w-0 truncate text-sm font-medium text-primary" data-testid="vault-item-linked">
            {value.itemName ?? "Picked item"}
          </p>
          <button type="button" className="btn-secondary shrink-0" onClick={onClear}>
            Change
          </button>
        </div>
      ) : null}

      {state}

      {!value && ready ? (
        <div>
          {/*
            This box sits inside the credential editor's form, whose Save
            button is the default one. Enter here means "search". Left alone
            it would save the credential with no item picked.
          */}
          <input
            className="field"
            type="search"
            value={query}
            placeholder={`Search ${name} by name, user name or address`}
            autoComplete="off"
            autoCapitalize="none"
            autoCorrect="off"
            spellCheck={false}
            aria-label={`Search ${name}`}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") e.preventDefault();
            }}
          />
          {error ? (
            <p className="mt-1.5 text-xs text-danger" role="alert">
              {error}
            </p>
          ) : searching ? (
            <p className="mt-1.5 text-xs text-tertiary">Searching…</p>
          ) : results && results.length === 0 ? (
            <p className="mt-1.5 text-xs text-tertiary" data-testid="vault-item-none">
              {forHost
                ? `No ${name} login names ${nearAddress}. Type part of its name.`
                : "No login matches that."}
            </p>
          ) : results ? (
            <>
              {forHost ? (
                <p className="mt-1.5 text-xs font-medium text-secondary">Logins for {nearAddress}</p>
              ) : null}
              <ul className="mt-1.5 max-h-40 overflow-y-auto" aria-label="Matching logins">
                {results.map((item) => (
                  <li key={item.id}>
                    <button
                      type="button"
                      className="flex w-full items-baseline gap-2 rounded-sm px-2 py-1.5 text-left text-sm text-primary hover:bg-accent/12"
                      onClick={() => {
                        onPick(vaultRefFromItem(providerId, item), item);
                        setQuery("");
                        setResults(null);
                      }}
                    >
                      <span className="min-w-0 flex-1 truncate">{itemLabel(item)}</span>
                      {item.targets[0] ? (
                        <span className="mono shrink-0 truncate text-xs text-tertiary">{item.targets[0].address}</span>
                      ) : null}
                      {!forHost && item.matchesHost ? (
                        <span className="shrink-0 text-xs text-accent">For this computer</span>
                      ) : null}
                    </button>
                  </li>
                ))}
              </ul>
            </>
          ) : null}
          <p className="mt-1.5 text-xs text-tertiary">
            Only which item it is is stored with this credential, never its password.
          </p>
        </div>
      ) : null}
    </div>
  );
}

// ------------------------------------------------------------ preferences

export function ProviderList(): ReactNode {
  const providers = useProviders();
  const { push } = useToasts();
  if (providers.length === 0) return null;
  return (
    <div data-testid="provider-list">
      <p className="text-sm font-medium text-primary">Password managers</p>
      <p className="text-xs text-tertiary">
        Keep a saved credential's user name and password in a password manager instead of DeskVNC. Choose it
        under Stored in when you add or edit a saved credential.
      </p>
      <ul className="mt-2 space-y-2">
        {providers.map((p) => (
          <li key={p.id} className="flex items-center justify-between gap-3 rounded-md border border-subtle p-2.5">
            <div className="min-w-0">
              <p className="text-sm text-primary">{p.name}</p>
              <p className="text-xs text-tertiary" data-testid={`provider-state-${p.id}`}>
                {describeProvider(p)}
              </p>
            </div>
            {canUnlock(p) ? (
              <button type="button" className="btn-secondary shrink-0" onClick={() => askToUnlock(p)}>
                Unlock
              </button>
            ) : p.state === "ready" ? (
              <button
                type="button"
                className="btn-secondary shrink-0"
                onClick={() => {
                  // The shell announces the lock to every window, this one
                  // included, so nothing is re-read from here.
                  void lockSecretProvider(p.id).catch((err: unknown) =>
                    push("danger", `Could not lock ${p.name}: ${String(err)}`),
                  );
                }}
              >
                Lock
              </button>
            ) : null}
          </li>
        ))}
      </ul>
    </div>
  );
}

// ------------------------------------------------------------ unlock dialog

interface UnlockAsk {
  provider: string;
  name: string;
}

export function ProviderUnlockDialog({
  name,
  onUnlock,
  onClose,
}: {
  name: string;
  onUnlock: (masterPassword: string) => Promise<void>;
  onClose: () => void;
}): ReactNode {
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ready = password.length > 0 && !busy;

  const submit = async (e: FormEvent): Promise<void> => {
    e.preventDefault();
    if (!ready) return;
    setBusy(true);
    setError(null);
    try {
      await onUnlock(password);
    } catch (err) {
      setError(String(err));
      setBusy(false);
    }
  };

  return (
    <Dialog title={`Unlock ${name}`} onClose={onClose} width={460}>
      <form className="space-y-4" onSubmit={(e) => void submit(e)}>
        <div className="flex items-start gap-3">
          <span className="mt-0.5 shrink-0 text-accent">
            <IconLock size={20} />
          </span>
          <p className="text-sm text-primary" data-testid="provider-unlock-explainer">
            A computer you are connecting to signs in with a login kept in {name}. Enter your {name} master
            password to unlock it until DeskVNC closes.
            <span className="mt-1 block text-xs text-secondary">
              It is handed to {name} and is not saved by DeskVNC.
            </span>
          </p>
        </div>

        <label className="block">
          <span className="mb-1 block text-xs font-medium text-secondary">{name} master password</span>
          <input
            data-autofocus
            className="field"
            type="password"
            name="provider-master-password"
            autoComplete="off"
            spellCheck={false}
            value={password}
            onChange={(e) => setPassword(e.target.value)}
          />
        </label>

        {error ? (
          <p className="rounded-md bg-danger-subtle p-2.5 text-xs text-primary" role="alert">
            {error}
          </p>
        ) : null}

        <div className="flex justify-end gap-2.5 pt-1">
          <button type="button" className="btn-secondary" onClick={onClose}>
            Not now
          </button>
          <button type="submit" className="btn-primary disabled:opacity-40" disabled={!ready}>
            {busy ? "Unlocking…" : "Unlock"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

export function ProviderUnlockHost(): ReactNode {
  const [ask, setAsk] = useState<UnlockAsk | null>(null);
  /** Opened because a connect failed on the lock, so success says "try again". */
  const fromConnect = useRef(false);
  const { push } = useToasts();

  useEffect(() => {
    // Heard by the window the shell sent it to and by no other. Every window
    // mounts one of these, and a listener that hears every window's events
    // opened this dialog in all of them: over sessions that had asked for
    // nothing, and left open in the rest once one of them had been answered.
    const unlisten = safeListenHere<UnlockAsk>(SECRET_PROVIDER_LOCKED, (payload) => {
      if (!payload?.provider) return;
      fromConnect.current = true;
      setAsk({ provider: payload.provider, name: payload.name || payload.provider });
    });
    return () => {
      void unlisten.then((f) => f());
    };
  }, []);

  useEffect(() => {
    const onAsk = (e: Event): void => {
      const detail = (e as CustomEvent<UnlockAsk | undefined>).detail;
      if (!detail?.provider) return;
      fromConnect.current = false;
      setAsk({ provider: detail.provider, name: detail.name || detail.provider });
    };
    window.addEventListener(OPEN_PROVIDER_UNLOCK, onAsk);
    return () => window.removeEventListener(OPEN_PROVIDER_UNLOCK, onAsk);
  }, []);

  if (!ask) return null;
  return (
    <ProviderUnlockDialog
      name={ask.name}
      onUnlock={async (pw) => {
        // The shell announces the unlock to every window, this one included.
        await unlockSecretProvider(ask.provider, pw);
        setAsk(null);
        push(
          "success",
          fromConnect.current ? `${ask.name} is unlocked. Connect again.` : `${ask.name} is unlocked.`,
        );
      }}
      onClose={() => setAsk(null)}
    />
  );
}
