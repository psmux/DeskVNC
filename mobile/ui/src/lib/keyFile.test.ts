import { describe, expect, it, vi } from "vitest";
import { keyCheckWords, latestAfterPause, MAX_KEY_BYTES, readKeyFile, type PickedFile } from "./keyFile";

describe("latestAfterPause", () => {
  it("checks once typing stops, with what was typed last", async () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    const c = latestAfterPause(async (pass: string) => pass, (r) => seen.push(r), 600);
    c.soon("w");
    c.soon("wr");
    c.soon("wrong");
    await vi.advanceTimersByTimeAsync(599);
    expect(seen).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(seen).toEqual(["wrong"]);
    vi.useRealTimers();
  });

  it("drops an answer that a newer check overtook", async () => {
    const seen: string[] = [];
    const gates: Record<string, () => void> = {};
    const c = latestAfterPause(
      (pass: string) => new Promise<string>((done) => (gates[pass] = () => done(pass))),
      (r) => seen.push(r),
    );
    const slow = c.now("old");
    const fast = c.now("new");
    gates.new();
    await fast;
    gates.old();
    await slow;
    expect(seen).toEqual(["new"]);
  });

  it("says nothing after it is cancelled", async () => {
    vi.useFakeTimers();
    const seen: string[] = [];
    const c = latestAfterPause(async (pass: string) => pass, (r) => seen.push(r), 100);
    c.soon("x");
    c.cancel();
    await vi.advanceTimersByTimeAsync(200);
    expect(seen).toEqual([]);
    vi.useRealTimers();
  });
});

function file(name: string, bytes: Uint8Array | string, size?: number): PickedFile & { reads: number } {
  const data = typeof bytes === "string" ? new TextEncoder().encode(bytes) : bytes;
  const f = {
    name,
    size: size ?? data.length,
    reads: 0,
    async arrayBuffer() {
      f.reads++;
      return data.slice().buffer;
    },
  };
  return f;
}

const KEY = "-----BEGIN OPENSSH PRIVATE KEY-----\nAAAA\n-----END OPENSSH PRIVATE KEY-----\n";

describe("reading a picked key file", () => {
  it("hands on the key text as it is, without a byte order mark", async () => {
    expect(await readKeyFile(file("id_ed25519", KEY))).toEqual({ text: KEY });
    expect(await readKeyFile(file("id_ed25519", "﻿" + KEY))).toEqual({ text: KEY });
  });

  it("turns a large file away without reading it", async () => {
    const big = file("photo.jpg", new Uint8Array(4), 5 * 1024 * 1024);
    const r = await readKeyFile(big);
    expect("problem" in r && r.problem).toMatch(/too large/);
    expect(big.reads).toBe(0);
    expect("problem" in (await readKeyFile(file("k", "A".repeat(MAX_KEY_BYTES + 1))))).toBe(true);
  });

  it("says a binary or empty file is not a key", async () => {
    const bin = await readKeyFile(file("app.apk", new Uint8Array([0x50, 0x4b, 0x03, 0x04, 0x00, 0xff])));
    expect("problem" in bin && bin.problem).toMatch(/not a text file/);
    const bad = await readKeyFile(file("x", new Uint8Array([0xc3, 0x28])));
    expect("problem" in bad).toBe(true);
    const empty = await readKeyFile(file("empty", ""));
    expect("problem" in empty && empty.problem).toMatch(/empty/);
  });
});

describe("what the key check says", () => {
  it("asks for a passphrase, and says when one is wrong", () => {
    expect(keyCheckWords({ status: "needs-passphrase" }, "id_rsa")).toEqual({ words: "id_rsa is protected by a passphrase. Enter it below.", problem: false });
    expect(keyCheckWords({ status: "wrong-passphrase" })?.problem).toBe(true);
    expect(keyCheckWords({ status: "ok", algorithm: "ssh-ed25519", encrypted: true })?.words).toMatch(/passphrase opens/);
  });

  it("names a public key and anything else that is not a key as problems", () => {
    expect(keyCheckWords({ status: "public-key" }, "id_ed25519.pub")?.words).toMatch(/without \.pub/);
    expect(keyCheckWords({ status: "not-a-key" })?.problem).toBe(true);
    expect(keyCheckWords({ status: "too-large" })?.problem).toBe(true);
  });
});
