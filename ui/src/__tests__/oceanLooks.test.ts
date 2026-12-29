import { describe, expect, it, vi } from "vitest";
import {
  BaitBallVisual,
  DeepSeaGlowVisual,
  RealFishVisual,
} from "../overlays/oceanLooks";
import { VoiceRibbon } from "../overlays/loudness";
import { ParticleStyle } from "../overlays/particles";
import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_WIDTH,
  resolveOverlayTheme,
} from "../overlays/types";
import type { VisualHost } from "../overlays/visualBase";

function createMockCanvasCtx() {
  const calls: string[] = [];
  const gradient = { addColorStop: vi.fn() };
  const ctx = {
    save: vi.fn(() => calls.push("save")),
    restore: vi.fn(() => calls.push("restore")),
    beginPath: vi.fn(() => calls.push("beginPath")),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    bezierCurveTo: vi.fn(),
    arc: vi.fn(() => calls.push("arc")),
    ellipse: vi.fn(() => calls.push("ellipse")),
    fill: vi.fn(() => calls.push("fill")),
    stroke: vi.fn(() => calls.push("stroke")),
    translate: vi.fn(),
    rotate: vi.fn(),
    scale: vi.fn(),
    createLinearGradient: vi.fn(() => gradient),
    createRadialGradient: vi.fn(() => gradient),
    globalAlpha: 1,
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    lineJoin: "miter",
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls };
}

function makeHost(isDark: boolean): VisualHost {
  const ribbon = new VoiceRibbon();
  for (let i = 0; i < 30; i++) {
    ribbon.hearNormalized(i % 2 === 0 ? 0.65 : 0.35);
    ribbon.advance(0.025);
  }
  return {
    ribbon,
    particles: new ParticleStyle(OVERLAY_WIDTH, OVERLAY_BASE_HEIGHT),
    overlayWidth: OVERLAY_WIDTH,
    baseHeight: OVERLAY_BASE_HEIGHT,
    theme: resolveOverlayTheme(isDark, "indigo"),
  };
}

describe("Ocean boids looks (oceanLooks.ts)", () => {
  it("simulates and draws BaitBallVisual, RealFishVisual, and DeepSeaGlowVisual in listening and work modes", () => {
    const oceanClasses = [
      ["bait_ball", BaitBallVisual],
      ["real_fish", RealFishVisual],
      ["deep_sea_glow", DeepSeaGlowVisual],
    ] as const;

    for (const isDark of [true, false]) {
      const host = makeHost(isDark);
      for (const [expectedId, Cls] of oceanClasses) {
        const visual = new Cls(host);
        expect(visual.id).toBe(expectedId);
        expect(visual.usesParticles).toBe(false);
        expect(visual.smallMode).toBe("fit");

        visual.reset();
        for (let i = 0; i < 15; i++) {
          visual.advance(0.016);
        }

        const { ctx, calls } = createMockCanvasCtx();
        visual.draw(ctx, 1.0);
        expect(calls.length).toBeGreaterThan(5);

        visual.beginWork();
        for (let i = 0; i < 10; i++) {
          visual.advanceWork(0.016, 1.2);
        }
        visual.drawWork(ctx, 0.75, 0.9);
        visual.drawWork(ctx, 1.0, 1.6);
        expect(calls.length).toBeGreaterThan(15);
      }
    }
  });
});
