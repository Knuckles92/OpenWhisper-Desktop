import { expect, it } from "vitest";
import examples from "../../../crates/ow-walkthrough/tests/fixtures/writeup_rows.json";
import { joinWriteup, moveWriteupRow, splitWriteup } from "../lib/writeupRows";

it("matches the shared Python and Rust write-up sections and their exact Markdown", () => {
  for (const example of examples) {
    const rows = splitWriteup(example.source);
    expect(rows.map(({ words, line }) => [words, line])).toEqual(example.parts);
    expect(joinWriteup(example.order.map(index => rows[index]))).toBe(example.joined);
  }
});

it("moves edited words with the exact image line, including repeated images", () => {
  const rows = splitWriteup(examples[1].source);
  expect(rows.map(row => row.target)).toEqual(["shot-2.png", "shot-2.png", "shot-1.png"]);
  rows[1].words = "Revised.";
  const moved = moveWriteupRow(rows, 1, 0);
  expect(moved.map(row => row.key)).toEqual([1, 0, 2]);
  expect(joinWriteup(moved)).toContain("Revised.\n\n![Again](shot-2.png)\n\n![A](shot-2.png)");
  expect(moveWriteupRow(rows, 0, -1)).toBe(rows);
  expect(moveWriteupRow(rows, 2, 3)).toBe(rows);
  expect(moveWriteupRow(rows, 1, 1)).toBe(rows);
});

it("keeps the complete target and only splits standalone image lines", () => {
  const rows = splitWriteup("See ![x](shot-2.png) here.\n\n![x](../shot-2.png)\n\n![a](<shot-3.png> \"Title\")");
  expect(rows.map(row => row.target)).toEqual(["../shot-2.png", "shot-3.png"]);
  expect(rows[0].words).toBe("See ![x](shot-2.png) here.");
  expect(joinWriteup(rows)).toContain('![a](<shot-3.png> "Title")');
});
