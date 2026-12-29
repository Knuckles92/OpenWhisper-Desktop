import { describe, expect, it, vi } from "vitest";
import {
  TIDY_COMB_S,
  TIDY_LINES,
  TIDY_LOOSEN_AT_S,
  TIDY_PERIOD_S,
  drawTidyLines,
} from "../overlays/tidyLines";
import { resolveOverlayTheme } from "../overlays/types";

function createMockCtx() {
  const calls: string[] = [];
  const ctx = {
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    fill: vi.fn(() => calls.push("fill")),
    stroke: vi.fn(() => calls.push("stroke")),
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "butt",
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls };
}

describe("TidyLines cleanup animation (tidyLines.ts)", () => {
  it("generates three deterministic scribble rows with positive word lengths", () => {
    expect(TIDY_LINES).toHaveLength(3);
    for (const row of TIDY_LINES) {
      expect(row.length).toBeGreaterThan(3);
      for (const word of row) {
        expect(word.length).toBeGreaterThanOrEqual(8);
        expect(word.length).toBeLessThanOrEqual(24);
      }
    }
  });

  it("skips painting before appear delay, draws words and purple caret during sweep, and omits caret during loosen", () => {
    const dark = resolveOverlayTheme(true, "blue");
    const light = resolveOverlayTheme(false, "blue");

    // Before appear threshold (now <= 0.1)
    const early = createMockCtx();
    drawTidyLines(early.ctx, 150, 32, 0.05, dark);
    expect(early.calls).toHaveLength(0);

    // Mid-comb sweep: draws word bars (fill) and sweeping purple caret (stroke)
    const mid = createMockCtx();
    drawTidyLines(mid.ctx, 150, 32, TIDY_COMB_S * 0.5, dark);
    const totalWords = TIDY_LINES.reduce((acc, row) => acc + row.length, 0);
    expect(mid.calls.filter((c) => c === "fill")).toHaveLength(totalWords);
    expect(mid.calls.filter((c) => c === "stroke")).toHaveLength(1);

    // Loosen phase after comb finishes: draws words without caret
    const late = createMockCtx();
    drawTidyLines(late.ctx, 150, 32, TIDY_LOOSEN_AT_S + 0.15, light);
    expect(late.calls.filter((c) => c === "fill")).toHaveLength(totalWords);
    expect(late.calls.filter((c) => c === "stroke")).toHaveLength(0);

    // Wraps cleanly across period boundary
    const wrapped = createMockCtx();
    drawTidyLines(wrapped.ctx, 150, 32, TIDY_PERIOD_S + 0.4, dark);
    expect(wrapped.calls.filter((c) => c === "fill")).toHaveLength(totalWords);
  });
});
