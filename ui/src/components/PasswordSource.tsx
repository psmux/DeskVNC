/**
 * Password managers: where a saved credential can keep its user name and
 * password instead of DeskVNC.
 *
 * Two pieces, both reading the same provider list:
 *
 * - `VaultItemPicker`, in the saved credential editor, picks the item a
 *   credential signs in with.
 * - `PasswordManagers`, in Preferences, Security, adds and removes
 *   providers, shows each one's state, and lists the hosts its items were
 *   approved for.
 *
 * With no provider added the list is empty, and all that shows is one line
 * in Preferences with an Add button. Nothing else here asks the shell about
 * a provider until the person adds one.
 *
 * No window but the provider's own unlock window (`ProviderUnlockWindow`)
 * ever asks for a master password. Unlock buttons here ask the shell to
 * open that window. Nothing here holds a password from a vault either: a
 * search returns names, user names and the machines an item's links name,
 * and the shell fetches the login when a session connects.
 */
import { useEffect, useState, type ReactNode } from "react";
import { Dialog } from "./primitives";
import { useT } from "../i18n";
import { cachedProviders, providerName, providersChanged, subscribeProviders } from "../lib/providerStore";
import {
  DEFAULT_IDLE_LOCK_MINUTES,
  MAX_IDLE_LOCK_MINUTES,
  addSecretProvider,
  canUnlock,
  describeProvider,
  detectSecretProviderProgram,
  isCancelled,
  isProviderLockedError,
  itemLabel,
  lockSecretProvider,
  removeSecretProvider,
  requestSecretProviderUnlock,
  revokeSecretProviderBinding,
  searchSecretProvider,
  secretProviderBindings,
  secretProviderCatalog,
  vaultRefFromItem,
  type CatalogEntry,
  type ProviderBinding,
  type ProviderInfo,
  type VaultItem,
  type VaultNear,
  type VaultRef,
} from "../lib/secretProviders";
import { credentialStatus } from "../lib/credentialStore";
import { withCredentialUnlock } from "./CredentialUnlock";
import { pickOneFile } from "../lib/tauri";
import { useToasts } from "../state/ToastContext";

/**
 * What a change to the password managers says when the encrypted password
 * file is locked and the person closed the master password dialog. The list
 * of added password managers is kept in that file, so nothing can change
 * until it is open.
 */
export const STILL_LOCKED =
  "Saved passwords are locked, so nothing was changed. Unlock them with your master password, then try again.";

/** The sentence of a failure, without the "Error: " a thrown Error adds. */
function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** Shorter than this and a search would list most of a vault. */
const MIN_QUERY = 2;
const SEARCH_DELAY_MS = 300;

/**
 * The providers the person added, shared with everything else in this
 * window that shows them (see `providerStore.ts`), and kept current when one
 * is added, removed, unlocked or locked here or in another window.
 */
export function useProviders(): ProviderInfo[] {
  const [providers, setProviders] = useState<ProviderInfo[]>(() => cachedProviders() ?? []);
  useEffect(() => subscribeProviders(setProviders), []);
  return providers;
}

/**
 * The ids of the providers the person added, for saying that a saved
 * credential names one that was removed. `null` while that is not known:
 * before the list arrives, outside the app, and while the credential store
 * is locked (a locked store enables no provider, and that is not a removal).
 *
 * Always `null` when `needed` is false: a screen with no credential kept in
 * a password manager asks the shell nothing.
 */
export function useAddedProviderIds(needed: boolean): string[] | null {
  const [ids, setIds] = useState<string[] | null>(null);
  useEffect(() => {
    if (!needed) {
      setIds(null);
      return;
    }
    let live = true;
    let latest = 0;
    const stop = subscribeProviders((list) => {
      const mine = ++latest;
      void credentialStatus().then((status) => {
        if (!live || mine !== latest) return;
        setIds(status && status.backend !== "Locked" ? list.map((p) => p.id) : null);
      });
    });
    return () => {
      live = false;
      stop();
    };
  }, [needed]);
  return needed ? ids : null;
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
  const [unlockError, setUnlockError] = useState<string | null>(null);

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
      <div>
        <div className="flex items-center justify-between gap-3">
          <p className="text-xs text-tertiary" data-testid="vault-item-state">
            {describeProvider(provider)}
          </p>
          {canUnlock(provider) ? (
            <button
              type="button"
              className="btn-secondary shrink-0"
              onClick={() => {
                // The shell opens the provider's own unlock window. The
                // master password is never typed in this one.
                setUnlockError(null);
                void requestSecretProviderUnlock(provider.id).catch((err: unknown) => setUnlockError(String(err)));
              }}
            >
              Unlock
            </button>
          ) : null}
        </div>
        {unlockError ? (
          <p className="mt-1.5 text-xs text-danger" role="alert">
            {unlockError}
          </p>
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
            This credential stores only which {name} item to use, never its password.
          </p>
        </div>
      ) : null}
    </div>
  );
}


// ------------------------------------------------------------ preferences

/**
 * Preferences, Security, Password managers.
 *
 * With none added this is one line and an Add button, and it reads nothing
 * but the (empty) list. The catalog is read only when Add is pressed.
 */
export function PasswordManagers(): ReactNode {
  // This row shows in Preferences for everyone, password manager or not, so
  // its own words are translated with the rest of that screen.
  const t = useT();
  const providers = useProviders();
  const { push } = useToasts();
  const [adding, setAdding] = useState(false);
  // The provider whose program or auto lock time is being changed.
  const [changing, setChanging] = useState<ProviderInfo | null>(null);
  const [bindings, setBindings] = useState<ProviderBinding[]>([]);
  const [revoked, setRevoked] = useState(0);
  const any = providers.length > 0;

  // Approvals exist only for added providers, so with none there is nothing
  // to read. Read again whenever the list changes (a removal drops them).
  useEffect(() => {
    if (!any) {
      setBindings([]);
      return;
    }
    let live = true;
    void secretProviderBindings().then((b) => {
      if (live) setBindings(b);
    });
    return () => {
      live = false;
    };
  }, [any, providers, revoked]);

  const fail = (what: string, err: unknown): void => {
    if (!isCancelled(err)) push("danger", `${what}: ${message(err)}`);
  };

  return (
    <div data-testid="password-managers">
      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          <p className="text-sm font-medium text-primary">{t("Password managers")}</p>
          {any ? (
            <p className="text-xs text-tertiary">
              {t(
                "A saved credential can keep its user name and password in one of these instead of DeskVNC. Choose it under Stored in when you add or edit a saved credential.",
              )}
            </p>
          ) : null}
        </div>
        <button type="button" className="btn-secondary shrink-0" onClick={() => setAdding(true)}>
          {t("Add")}
        </button>
      </div>

      {any ? (
        <ul className="mt-2 space-y-2" data-testid="provider-list">
          {providers.map((p) => {
            const mine = bindings.filter((b) => b.provider === p.id);
            return (
              <li key={p.id} className="rounded-md border border-subtle p-2.5">
                <div className="flex items-center justify-between gap-3">
                  <div className="min-w-0">
                    <p className="text-sm text-primary">{p.name}</p>
                    <p className="text-xs text-tertiary" data-testid={`provider-state-${p.id}`}>
                      {describeProvider(p)}
                    </p>
                  </div>
                  <div className="flex shrink-0 gap-2">
                    {canUnlock(p) ? (
                      <button
                        type="button"
                        className="btn-secondary"
                        onClick={() =>
                          void requestSecretProviderUnlock(p.id).catch((err: unknown) =>
                            fail(`Could not unlock ${p.name}`, err),
                          )
                        }
                      >
                        Unlock
                      </button>
                    ) : p.state === "ready" ? (
                      <button
                        type="button"
                        className="btn-secondary"
                        onClick={() => {
                          // The shell announces the lock to every window,
                          // this one included, so nothing is read again here.
                          void lockSecretProvider(p.id).catch((err: unknown) =>
                            fail(`Could not lock ${p.name}`, err),
                          );
                        }}
                      >
                        Lock
                      </button>
                    ) : null}
                    <button
                      type="button"
                      className="btn-secondary"
                      aria-label={`Change ${p.name}`}
                      onClick={() => setChanging(p)}
                    >
                      Change
                    </button>
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => {
                        // The shell asks first, in a dialog of its own that
                        // says how many saved credentials use it.
                        void withCredentialUnlock(() => removeSecretProvider(p.id), STILL_LOCKED)
                          .then(() => providersChanged())
                          .catch((err: unknown) => fail(`Could not remove ${p.name}`, err));
                      }}
                    >
                      Remove
                    </button>
                  </div>
                </div>
                {mine.length > 0 ? (
                  <div className="mt-2 border-t border-subtle pt-2">
                    <p className="text-xs font-medium text-secondary">Logins you allowed on other computers</p>
                    <ul className="mt-1 space-y-1" aria-label={`Logins allowed for ${p.name}`}>
                      {mine.map((b) => (
                        <li
                          key={`${b.itemId}@${bindingTarget(b)}`}
                          className="flex items-center justify-between gap-3 text-xs text-primary"
                        >
                          <span className="min-w-0 truncate">
                            {b.itemName ?? b.itemId} <span className="text-tertiary">on</span>{" "}
                            <span className="mono">{bindingTarget(b)}</span>
                          </span>
                          <button
                            type="button"
                            className="btn-secondary shrink-0"
                            onClick={() =>
                              void withCredentialUnlock(() => revokeSecretProviderBinding(b), STILL_LOCKED)
                                .then(() => setRevoked((n) => n + 1))
                                .catch((err: unknown) => fail("Could not revoke it", err))
                            }
                          >
                            Revoke
                          </button>
                        </li>
                      ))}
                    </ul>
                  </div>
                ) : null}
              </li>
            );
          })}
        </ul>
      ) : null}

      {adding ? (
        <AddProviderDialog
          added={providers.map((p) => p.id)}
          onClose={() => setAdding(false)}
          onAdded={(name) => {
            setAdding(false);
            providersChanged();
            push("success", `${name} added. Unlock it when a computer needs a login from it.`);
          }}
        />
      ) : null}

      {changing ? (
        <AddProviderDialog
          added={providers.map((p) => p.id)}
          change={changing}
          onClose={() => setChanging(null)}
          onAdded={(name) => {
            setChanging(null);
            providersChanged();
            push("success", `${name} changed. It is locked until you unlock it again.`);
          }}
        />
      ) : null}
    </div>
  );
}

/** "host:3389", with brackets round an IPv6 address. */
export function bindingTarget(b: Pick<ProviderBinding, "address" | "port" | "via">): string {
  const at = (address: string, port: number) => `${address.includes(":") ? `[${address}]` : address}:${port}`;
  const target = at(b.address, b.port);
  return b.via ? `${target} through ${at(b.via.address, b.via.port)}` : target;
}

/** The auto lock box's text as minutes, or null when it is not a whole number in range. */
export function parseIdleMinutes(text: string): number | null {
  const s = text.trim();
  if (!/^\d+$/.test(s)) return null;
  const n = Number(s);
  return n >= 1 && n <= MAX_IDLE_LOCK_MINUTES ? n : null;
}

/**
 * Add a password manager: pick one this build knows, confirm where its
 * program is, and choose when it locks itself. The shell then asks the
 * person in a native dialog of its own, which names the program, and a
 * Cancel there leaves this dialog open with nothing said.
 *
 * With `change`, the same form for a provider already added, filled with
 * its program and auto lock time. The command is the same one: the shell
 * sees the provider is added and asks "Change" natively, showing the old
 * and new values, so this dialog decides nothing on its own.
 */
export function AddProviderDialog({
  added,
  change = null,
  onClose,
  onAdded,
}: {
  /** Ids already added, left out of the list. */
  added: string[];
  /** The added provider to change, or null to add one. */
  change?: Pick<ProviderInfo, "id" | "name" | "program" | "idleLockMinutes"> | null;
  onClose: () => void;
  onAdded: (name: string) => void;
}): ReactNode {
  const [catalog, setCatalog] = useState<CatalogEntry[] | null>(null);
  const [chosen, setChosen] = useState<CatalogEntry | null>(() =>
    change ? { id: change.id, name: change.name } : null,
  );
  const [program, setProgram] = useState(change?.program ?? "");
  const [minutes, setMinutes] = useState(String(change?.idleLockMinutes ?? DEFAULT_IDLE_LOCK_MINUTES));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    // Changing one: there is nothing to choose from.
    if (change) return;
    let live = true;
    secretProviderCatalog()
      .then((c) => {
        if (live) setCatalog(c);
      })
      .catch((err: unknown) => {
        if (live) setError(String(err));
      });
    return () => {
      live = false;
    };
    // `change` is fixed for the life of the dialog.
  }, []);

  // A suggestion only: the person sees it and can change it, and the shell
  // shows it again in its own confirmation. A change starts from the program
  // it was added with, so nothing is looked for.
  useEffect(() => {
    if (!chosen || change) return;
    let live = true;
    setProgram("");
    void detectSecretProviderProgram(chosen.id).then((found) => {
      if (live && found) setProgram((typed) => typed || found);
    });
    return () => {
      live = false;
    };
  }, [chosen]);

  const offered = (catalog ?? []).filter((c) => !added.includes(c.id));
  const idle = parseIdleMinutes(minutes);
  const ready = chosen !== null && program.trim().length > 0 && idle !== null && !busy;

  const submit = async (): Promise<void> => {
    if (!chosen || idle === null || !program.trim()) return;
    setBusy(true);
    setError(null);
    try {
      // The list of added password managers is kept in the same store as
      // saved passwords. On a computer with no usable keychain that is the
      // encrypted file, and while it is locked the person is asked for its
      // master password here, then the add is sent once more.
      await withCredentialUnlock(() => addSecretProvider(chosen.id, program.trim(), idle), STILL_LOCKED);
      onAdded(chosen.name);
    } catch (err) {
      // Cancelled in the shell's own dialog: the person said no, that is all.
      if (!isCancelled(err)) setError(message(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog title={change ? `Change ${change.name}` : "Add a password manager"} onClose={onClose} width={500}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault();
          if (ready) void submit();
        }}
      >
        {catalog === null && !error && !change ? <p className="text-sm text-tertiary">Loading…</p> : null}
        {catalog !== null && offered.length === 0 ? (
          <p className="text-sm text-secondary" data-testid="provider-catalog-empty">
            Every password manager this version supports is already added. To change where its program is or when it locks, use Change on its row.
          </p>
        ) : null}
        {offered.length > 0 ? (
          <div className="flex gap-1 rounded-md border border-subtle p-0.5" role="radiogroup" aria-label="Password manager">
            {offered.map((c) => (
              <button
                key={c.id}
                type="button"
                role="radio"
                aria-checked={chosen?.id === c.id}
                className={
                  chosen?.id === c.id
                    ? "flex-1 rounded-sm bg-accent/12 px-3 py-1.5 text-sm font-medium text-accent"
                    : "flex-1 rounded-sm px-3 py-1.5 text-sm text-secondary hover:text-primary"
                }
                onClick={() => {
                  setChosen(c);
                  setError(null);
                }}
              >
                {c.name}
              </button>
            ))}
          </div>
        ) : null}

        {chosen ? (
          <>
            <label className="block">
              <span className="mb-1 block text-xs font-medium text-secondary">{chosen.name} program</span>
              <div className="flex gap-2">
                <input
                  className="field mono min-w-0 flex-1"
                  value={program}
                  spellCheck={false}
                  autoComplete="off"
                  aria-label={`${chosen.name} program`}
                  placeholder="Full path to the program"
                  onChange={(e) => setProgram(e.target.value)}
                />
                <button
                  type="button"
                  className="btn-secondary shrink-0"
                  onClick={() =>
                    void pickOneFile(`Choose the ${chosen.name} program`, program.trim() || undefined).then((p) => {
                      if (p) setProgram(p);
                    })
                  }
                >
                  Browse…
                </button>
              </div>
              <span className="mt-1 block text-xs text-tertiary">
                DeskVNC runs only this file, every time, and never looks for it anywhere else.
                {chosen.id === "bitwarden" ? " For Bitwarden it is the bw command line client." : null}
              </span>
            </label>
            <label className="block">
              <span className="mb-1 block text-xs font-medium text-secondary">Lock it after this many minutes unused</span>
              <input
                className="field w-28"
                inputMode="numeric"
                value={minutes}
                aria-label="Minutes before it locks itself"
                onChange={(e) => setMinutes(e.target.value)}
              />
              {idle === null ? (
                <span className="mt-1 block text-xs text-danger">A whole number from 1 to {MAX_IDLE_LOCK_MINUTES}.</span>
              ) : null}
            </label>
            <p className="text-xs text-tertiary">
              {change
                ? `DeskVNC asks you to confirm in a window of its own next, showing what changes. ${chosen.name} is locked after the change.`
                : `DeskVNC asks you to confirm in a window of its own next. When ${chosen.name} needs unlocking, it asks in a small window of its own, and DeskVNC never saves what you type there.`}
            </p>
          </>
        ) : null}

        {error ? (
          <p className="rounded-md bg-danger-subtle p-2.5 text-xs text-primary" role="alert">
            {error}
          </p>
        ) : null}

        <div className="flex justify-end gap-2.5 pt-1">
          <button type="button" className="btn-secondary" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="btn-primary disabled:opacity-40" disabled={!ready}>
            {change ? (busy ? "Changing…" : "Change") : busy ? "Adding…" : "Add"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
