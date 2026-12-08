/**
 * The password manager list, shared by everything in this window that shows
 * it.
 *
 * With no provider added, `secret_providers` answers [] and the shell starts
 * nothing. For each provider that was added, a read starts its status check
 * (for Bitwarden a `bw status`, a Node process and about a second). Preferences and the saved credential
 * editor's "Stored in" choice (on every remount) both need it, and both again
 * on every change, so reads are shared:
 *
 * - One read at a time. A component that asks while one is running gets the
 *   answer of that one instead of starting another.
 * - A recent answer is reused for {@link FRESH_MS}, so opening the editor
 *   right after Preferences starts nothing.
 * - A change (an unlock, a lock, a search that found the vault locked) makes
 *   the next read a real one, and an answer to a read started before the
 *   change is not shown as the current state.
 *
 * Changes made in another window arrive as the shell's
 * `secret-providers-changed` event, which every window hears: each window is
 * its own webview with its own copy of this module.
 */
import { safeListen } from "./tauri";
import { secretProviders, type ProviderInfo } from "./secretProviders";

/** `commands::providers::SECRET_PROVIDERS_CHANGED`. */
export const SECRET_PROVIDERS_CHANGED = "secret-providers-changed";

/** How long an answer stands for the state of the providers. */
export const FRESH_MS = 5_000;

type Listener = (providers: ProviderInfo[]) => void;

let cached: ProviderInfo[] | null = null;
let cachedGeneration = -1;
let cachedAt = 0;
/** Bumped by every change; a read is current only for the one it began in. */
let generation = 0;
let inFlight: { generation: number; promise: Promise<ProviderInfo[]> } | null = null;
const listeners = new Set<Listener>();
let listening: Promise<() => void> | null = null;

function fresh(now: number): boolean {
  return cached !== null && cachedGeneration === generation && now - cachedAt < FRESH_MS;
}

/** The providers' state: the recent answer, the running read, or a new read. */
export function readProviders(): Promise<ProviderInfo[]> {
  if (fresh(Date.now()) && cached) return Promise.resolve(cached);
  if (inFlight && inFlight.generation === generation) return inFlight.promise;
  const started = generation;
  const promise = secretProviders()
    .then((list) => {
      // A change happened while this was running: what it read may be the
      // state from before, and the read the change started will report.
      if (started === generation) {
        cached = list;
        cachedGeneration = started;
        cachedAt = Date.now();
        for (const listener of listeners) listener(list);
      }
      return list;
    })
    .finally(() => {
      if (inFlight?.generation === started) inFlight = null;
    });
  inFlight = { generation: started, promise };
  return promise;
}

/** Something changed. Whoever is showing the list gets the new state. */
export function providersChanged(): void {
  generation += 1;
  if (listeners.size > 0) void readProviders();
}

/**
 * Be told the providers' state now (when it is known) and on every change.
 * Returns the function that stops it.
 */
export function subscribeProviders(listener: Listener): () => void {
  listeners.add(listener);
  listening ??= safeListen(SECRET_PROVIDERS_CHANGED, () => providersChanged());
  if (cached) listener(cached);
  void readProviders();
  return () => {
    listeners.delete(listener);
  };
}

/** The last answer, for a first render that should not start empty. */
export function cachedProviders(): ProviderInfo[] | null {
  return cached;
}

/** Names of the providers this build knows, for before the list has arrived. */
const KNOWN_NAMES: Record<string, string> = { bitwarden: "Bitwarden" };

/**
 * A provider's name for display: from the list when it has arrived, else the
 * name this build knows it by, else its id. Kept here rather than in
 * `secretProviders.ts`, which this module imports.
 */
export function providerName(id: string): string {
  return cachedProviders()?.find((p) => p.id === id)?.name ?? KNOWN_NAMES[id] ?? id;
}

/** Back to a cold start. Tests only. */
export function resetProvidersForTests(): void {
  cached = null;
  cachedGeneration = -1;
  cachedAt = 0;
  generation = 0;
  inFlight = null;
  listeners.clear();
  listening = null;
}
