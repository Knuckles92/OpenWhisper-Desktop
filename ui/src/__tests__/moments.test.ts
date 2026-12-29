import { describe, expect, it, vi } from "vitest";
import {
  CANCELED_MOMENT,
  MOMENTS,
  advanceBubbles,
  advanceConfetti,
  createBubbleBurst,
  createConfettiBurst,
  drawBubbles,
  drawCanceledChoreography,
  drawConfetti,
  drawLanguageNotice,
  drawLargeFileSplitting,
  drawLiveLabel,
  drawMomentChoreography,
  drawProblemNotice,
  easeOutBack,
  easeOutCubic,
  elideText,
  exitOpacity,
  formatClock,
  phase,
  shakeOffset,
} from "../overlays/moments";
import { SeededRng, resolveOverlayTheme, type Rect2D } from "../overlays/types";

function createMockCtx() {
  const calls: string[] = [];
  const gradient = { addColorStop: vi.fn() };
  const ctx = {
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    bezierCurveTo: vi.fn(),
    arc: vi.fn(() => calls.push("arc")),
    rect: vi.fn(),
    fillRect: vi.fn(() => calls.push("fillRect")),
    strokeRect: vi.fn(),
    fill: vi.fn(() => calls.push("fill")),
    stroke: vi.fn(() => calls.push("stroke")),
    clip: vi.fn(),
    translate: vi.fn(),
    scale: vi.fn(),
    rotate: vi.fn(),
    setLineDash: vi.fn(),
    createLinearGradient: vi.fn(() => gradient),
    createRadialGradient: vi.fn(() => gradient),
    measureText: vi.fn((text: string) => ({ width: text.length * 7 })),
    fillText: vi.fn((text: string) => calls.push(`text:${text}`)),
    globalAlpha: 1,
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    lineJoin: "miter",
    font: "",
    textAlign: "left",
    textBaseline: "alphabetic",
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls };
}

describe("Overlay transient moments & live label (moments.ts)", () => {
  it("computes timing curves, clock formatting, shake offset, and text elision accurately", () => {
    expect(phase(0.1, 0.2, 0.5)).toBe(0);
    expect(phase(0.45, 0.2, 0.5)).toBeCloseTo(0.5, 4);
    expect(phase(1.0, 0.2, 0.5)).toBe(1);

    expect(easeOutCubic(0)).toBe(0);
    expect(easeOutCubic(1)).toBe(1);
    expect(easeOutBack(0)).toBeCloseTo(0, 4);
    expect(easeOutBack(1)).toBeCloseTo(1, 4);
    expect(easeOutBack(0.7)).toBeGreaterThan(1);

    expect(exitOpacity(0.5, 2.0)).toBe(1);
    expect(exitOpacity(2.0, 2.0)).toBe(0);
    expect(shakeOffset(0.15, 0.0, 0.4, 6.0, 3)).not.toBe(0);
    expect(shakeOffset(1.0, 0.0, 0.4, 6.0, 3)).toBe(0);

    expect(formatClock(0)).toBe("0:00");
    expect(formatClock(65)).toBe("1:05");
    expect(formatClock(3661)).toBe("61:01");

    const { ctx } = createMockCtx();
    expect(elideText(ctx, "Short", 200)).toBe("Short");
    const elided = elideText(ctx, "A very long error message that needs elision", 80);
    expect(elided.endsWith("…")).toBe(true);
    expect(elided.length).toBeLessThan(20);
  });

  it("simulates confetti & bubble bursts and renders all moment choreographies", () => {
    const theme = resolveOverlayTheme(true, "blue");
    const bounds: Rect2D = { x: 0, y: 0, width: 300, height: 80 };
    const statusRect: Rect2D = { x: 12, y: 52, width: 276, height: 22 };

    const confetti = createConfettiBurst(MOMENTS.done, 150, 35, 24, 11);
    expect(confetti.length).toBeGreaterThan(10);
    const remainingConfetti = advanceConfetti(confetti, 0.05, MOMENTS.done.fall);
    expect(remainingConfetti.length).toBeGreaterThan(0);

    const bubbles = createBubbleBurst(CANCELED_MOMENT, 150, 35, 24, 13);
    expect(bubbles.length).toBeGreaterThan(5);
    const remainingBubbles = advanceBubbles(bubbles, 0.05, new SeededRng(17));
    expect(remainingBubbles.length).toBeGreaterThan(0);

    const { ctx, calls } = createMockCtx();
    drawConfetti(ctx, remainingConfetti, theme);
    drawBubbles(ctx, remainingBubbles, theme);

    for (const kind of ["done", "enabled", "disabled", "copied"] as const) {
      drawMomentChoreography(
        ctx,
        bounds,
        statusRect,
        MOMENTS[kind],
        kind.toUpperCase(),
        0.35,
        1.5,
        remainingConfetti,
        theme
      );
    }

    drawCanceledChoreography(
      ctx,
      bounds,
      statusRect,
      0.35,
      1.1,
      [{ x: 120, y: 30, radius: 2.5, color: { r: 10, g: 132, b: 255, a: 255 } }],
      remainingBubbles,
      theme
    );
    drawProblemNotice(ctx, bounds, "Microphone disconnected", 0.3, 2.0, theme, "danger");
    drawLanguageNotice(ctx, bounds, statusRect, "ES", "Spanish", 0.4, 1.4, theme);
    drawLargeFileSplitting(ctx, bounds, 80, 48, 0.5, theme);
    drawLiveLabel(ctx, statusRect, "Recording", 12, "danger", theme, {
      dot: true,
      text: true,
      clock: true,
    });

    expect(calls.some((c) => c.startsWith("text:"))).toBe(true);
    expect(calls.some((c) => c === "fill")).toBe(true);
  });
});
