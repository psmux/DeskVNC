/**
 * Gboard voice typing replayed against the hidden field. Voice input does
 * not press keys: it sets a growing phrase as composing text while the
 * person speaks (and may rewrite words it heard earlier), then commits the
 * whole phrase at once. Some builds skip the partial results and commit the
 * phrase in one commitText, with a leading space after earlier text.
 */
import { describe, expect, it } from "vitest";
import { SENTINEL } from "../input/keys";
import { Gboard, rig } from "./imeRig";

describe("Gboard voice typing", () => {
  it("sends a phrase built from partial results and then committed", () => {
    const { field, remote } = rig();
    field.setComposingText("hello");
    field.setComposingText("hello world");
    field.setComposingText("hello world how");
    field.setComposingText("hello world how are you");
    field.commitText("Hello world, how are you?");
    expect(remote.text).toBe("Hello world, how are you?");
  });

  it("follows a partial result that rewrites a word heard earlier", () => {
    const { field, remote } = rig();
    field.setComposingText("I scream");
    field.setComposingText("ice cream for");
    field.setComposingText("ice cream for dinner");
    field.finishComposingText();
    expect(remote.text).toBe("ice cream for dinner");
  });

  it("sends a whole phrase committed at once", () => {
    const { field, remote } = rig();
    field.commitText("open the terminal please");
    expect(remote.text).toBe("open the terminal please");
  });

  it("adds a spoken phrase after typed words", () => {
    const { field, remote } = rig();
    new Gboard(field).type("note ");
    field.commitText("buy milk");
    field.commitText(" and bread");
    expect(remote.text).toBe("note buy milk and bread");
  });

  it("sends a phrase with typographic punctuation once it is committed", () => {
    const { field, remote } = rig();
    field.setComposingText("don’t");
    field.setComposingText("don’t stop");
    field.commitText("Don’t stop.");
    expect(remote.text).toBe("Don’t stop.");
  });

  it("sends a spoken line after Enter", () => {
    const { field, remote } = rig();
    new Gboard(field).type("first");
    field.key("Enter", 13);
    field.setComposingText("second");
    field.setComposingText("second line");
    field.commitText("second line");
    expect(remote.text).toBe("first\nsecond line");
  });

  it("sends a phrase spoken into a field that only holds the placeholder", () => {
    const { field, remote } = rig();
    expect(field.value).toBe(SENTINEL);
    field.setComposingText("Привет мир");
    field.commitText("Привет мир");
    expect(remote.text).toBe("Привет мир");
  });
});
