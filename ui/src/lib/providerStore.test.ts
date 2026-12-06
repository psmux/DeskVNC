import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProviderInfo } from "./secretProviders";

// The shell, faked at the IPC boundary. Every `secret_providers` read is a
// `bw status` in the real one, so how many of them happen is the point.
const pending: { resolve: (list: ProviderInfo[]) => void }[] = [];
let reads = 0;
const heard: Record<string, (e: { payload: unknown }) => void> = {};

vi.mock("@tauri-apps/api/core", () => ({
  isTauri: () => true,
  invoke: (cmd: string) => {
    if (cmd !== "secret_providers") return Promise.reject(new Error(`no fake for ${cmd}`));
    reads += 1;
    return new Promise<ProviderInfo[]>((resolve) => pending.push({ resolve }));
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, handler: (e: { payload: unknown }) => void) => {
    heard[event] = handler;
    return () => delete heard[event];
  },
}));

const store = await import("./providerStore");

function list(state: ProviderInfo["state"]): ProviderInfo[] {
  return [{ id: "bitwarden", name: "Bitwarden", state, account: null, detail: null }];
}

/** Answer the oldest read still waiting. */
async function answer(state: ProviderInfo["state"]): Promise<void> {
  const next = pending.shift();
  if (!next) throw new Error("no read is waiting");
  next.resolve(list(state));
  // Let the `.then` and `.finally` that follow it run.
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  store.resetProvidersForTests();
  pending.length = 0;
  reads = 0;
  for (const k of Object.keys(heard)) delete heard[k];
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2026-11-15T10:00:00Z"));
});
afterEach(() => {
  vi.useRealTimers();
});

describe("reading the password managers", () => {
  // Each read of `secret_providers` is a `bw status` process of about a
  // second, so components that ask at the same time share one.
  it("shares one read between everything that asks while it runs", async () => {
    const seenA: ProviderInfo[][] = [];
    const seenB: ProviderInfo[][] = [];
    store.subscribeProviders((l) => seenA.push(l));
    store.subscribeProviders((l) => seenB.push(l));
    const direct = store.readProviders();
    expect(reads).toBe(1);

    await answer("locked");
    expect((await direct)[0].state).toBe("locked");
    expect(seenA.map((l) => l[0].state)).toEqual(["locked"]);
    expect(seenB.map((l) => l[0].state)).toEqual(["locked"]);
  });

  it("reuses a recent answer, and reads again once it is old", async () => {
    store.subscribeProviders(() => undefined);
    await answer("ready");
    expect(reads).toBe(1);

    // The host editor opened right after Preferences.
    const seen: ProviderInfo[][] = [];
    store.subscribeProviders((l) => seen.push(l));
    expect(seen.map((l) => l[0].state)).toEqual(["ready"]);
    await store.readProviders();
    expect(reads).toBe(1);

    vi.setSystemTime(Date.now() + store.FRESH_MS + 1);
    void store.readProviders();
    expect(reads).toBe(2);
  });

  it("reads again straight away after a change, however recent the answer was", async () => {
    const seen: string[] = [];
    store.subscribeProviders((l) => seen.push(l[0].state));
    await answer("locked");

    store.providersChanged();
    expect(reads).toBe(2);
    await answer("ready");
    expect(seen).toEqual(["locked", "ready"]);
  });

  it("does not show an answer to a read that began before the change", async () => {
    const seen: string[] = [];
    store.subscribeProviders((l) => seen.push(l[0].state));
    // The first read is still running when the vault is unlocked.
    store.providersChanged();
    expect(reads).toBe(2);
    await answer("locked"); // the old read, from before the unlock
    expect(seen).toEqual([]);
    await answer("ready");
    expect(seen).toEqual(["ready"]);
    expect(store.cachedProviders()?.[0].state).toBe("ready");
  });

  it("reads nothing on a change when nothing is showing the list", () => {
    store.providersChanged();
    expect(reads).toBe(0);
  });

  // A DOM event does not leave the window it was dispatched in, so a change
  // made from a session window's dialog has to arrive as a shell event, or
  // the main window would keep saying "locked".
  it("hears an unlock or a lock made in another window", async () => {
    const seen: string[] = [];
    store.subscribeProviders((l) => seen.push(l[0].state));
    await answer("locked");
    // `listen` resolves asynchronously.
    await Promise.resolve();

    const fromAnotherWindow = heard[store.SECRET_PROVIDERS_CHANGED];
    expect(fromAnotherWindow, "the store listens for the shell's event").toBeDefined();
    fromAnotherWindow({ payload: { provider: "bitwarden" } });
    expect(reads).toBe(2);
    await answer("ready");
    expect(seen).toEqual(["locked", "ready"]);
  });

  it("stops telling a component that has gone", async () => {
    const seen: string[] = [];
    const stop = store.subscribeProviders((l) => seen.push(l[0].state));
    await answer("locked");
    stop();
    store.providersChanged();
    expect(reads).toBe(1);
    expect(seen).toEqual(["locked"]);
  });
});

describe("a provider's name", () => {
  it("names a provider from the list, then a known name, then its id", async () => {
    // Before the list has arrived.
    expect(store.providerName("bitwarden")).toBe("Bitwarden");
    expect(store.providerName("keepass")).toBe("keepass");
    store.subscribeProviders(() => undefined);
    pending.shift()!.resolve([{ id: "bitwarden", name: "Bitwarden Desktop", state: "ready", account: null, detail: null }]);
    await Promise.resolve();
    await Promise.resolve();
    expect(store.providerName("bitwarden")).toBe("Bitwarden Desktop");
    expect(store.providerName("keepass")).toBe("keepass");
  });
});
