import { describe, expect, it } from "vitest";
import { addInput, transformRange } from "../lib/scratchpad";

describe("Scratchpad editing", () => {
  it("appends late answers in their own paragraphs without changing a selection", () => {
    expect(addInput("🌍 draft\n", 3, 8, [
      { insert: false, text: " one " }, { insert: false, text: "two" },
    ])).toEqual({ text: "🌍 draft\n\none\n\ntwo", start: 3, end: 8 });
  });

  it("replaces selected text and spaces the next dictation at the UTF-16 caret", () => {
    const note = addInput("🎤 A—old中文", 5, 8, [{ insert: true, text: "yes" }]);
    expect(note).toEqual({ text: "🎤 A—yes 中文", start: 9, end: 9 });
    expect(addInput("Hi", 2, 2, [
      { insert: true, text: "there" }, { insert: true, text: "!" },
    ]).text).toBe("Hi there!");
  });

  it("uses the whole note only without a selection", () => {
    expect(transformRange("🎤 One", 3, 6)).toEqual({ start: 3, end: 6, input: "One" });
    expect(transformRange("🎤 One", 3, 3)).toEqual({ start: 0, end: 6, input: "🎤 One" });
  });
});
