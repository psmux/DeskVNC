/**
 * An SSH private key read from a file the person picked (issue #104).
 *
 * The phone keeps the key as text in its keychain, the same place a pasted
 * key goes, so a picked file is read here and handed on as text. A file far
 * larger than any key, or one that is not text, is turned away before it
 * reaches the field.
 */
import type { KeyCheck } from "../api/contract";

/** The longest key the phone stores; `MAX_KEY` in `src-tauri/src/tunnel.rs`. */
export const MAX_KEY_BYTES = 32 * 1024;

/** The parts of a picked `File` read here. */
export interface PickedFile {
  name: string;
  size: number;
  arrayBuffer(): Promise<ArrayBuffer>;
}

export type KeyFileRead = { text: string } | { problem: string };

/** Read a picked file as key text, or say why it cannot be one. */
export async function readKeyFile(file: PickedFile): Promise<KeyFileRead> {
  if (file.size === 0) return { problem: `${file.name} is empty.` };
  if (file.size > MAX_KEY_BYTES) {
    return { problem: `${file.name} is too large to be an SSH private key. Choose the key file itself, such as id_ed25519.` };
  }
  let bytes: Uint8Array;
  try {
    bytes = new Uint8Array(await file.arrayBuffer());
  } catch {
    return { problem: `${file.name} could not be read. Try again, or paste the key instead.` };
  }
  let text: string;
  try {
    if (bytes.includes(0)) throw new Error("binary");
    text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return { problem: `${file.name} is not a text file, so it is not an SSH private key.` };
  }
  // A byte order mark from a Windows editor is not part of the key.
  return { text: text.replace(/^﻿/, "") };
}

/**
 * Runs the last call it was given once calls stop for `ms`, and only lets
 * the answer to the newest call through. A passphrase is checked while it is
 * typed this way: Android's back key hides the keyboard without leaving the
 * field, so waiting for the field to lose focus could leave "protected by a
 * passphrase" on screen after the right one was typed.
 */
export function latestAfterPause<A extends unknown[], R>(
  run: (...args: A) => Promise<R>,
  apply: (result: R) => void,
  ms = 600,
): { soon(...args: A): void; now(...args: A): Promise<void>; cancel(): void } {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seq = 0;
  const now = async (...args: A): Promise<void> => {
    clearTimeout(timer);
    timer = undefined;
    const mine = ++seq;
    let result: R;
    try {
      result = await run(...args);
    } catch {
      return;
    }
    if (mine === seq) apply(result);
  };
  return {
    soon(...args: A) {
      clearTimeout(timer);
      timer = setTimeout(() => void now(...args), ms);
    },
    now,
    cancel() {
      clearTimeout(timer);
      timer = undefined;
      seq++;
    },
  };
}

/** What to tell the person about a checked key; null when there is nothing to say. */
export function keyCheckWords(check: KeyCheck, fileName?: string): { words: string; problem: boolean } | null {
  const what = fileName ?? "This key";
  switch (check.status) {
    case "ok":
      return { words: check.encrypted ? "The passphrase opens this key." : "Key read. It will be kept in the phone's keychain.", problem: false };
    case "needs-passphrase":
      return { words: `${what} is protected by a passphrase. Enter it below.`, problem: false };
    case "wrong-passphrase":
      return { words: "That passphrase does not open this key.", problem: true };
    case "public-key":
      return { words: `${what} is the public key. Choose the private key file, the one without .pub at the end.`, problem: true };
    case "too-large":
      return { words: `${what} is too large to be an SSH private key.`, problem: true };
    case "not-a-key":
      return { words: `${what} is not an SSH private key this app can read (OpenSSH, PEM or PuTTY .ppk).`, problem: true };
  }
}
