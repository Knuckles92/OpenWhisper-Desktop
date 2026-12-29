import { describe, expect, it, vi } from "vitest";
import {
  AuroraVisual,
  BarsVisual,
  ClassicVisual,
  DotsVisual,
  FizzVisual,
  MirrorWaveVisual,
  PulseVisual,
  RibbonVisual,
  createOverlayVisual,
  type VisualHost,
} from "../overlays/looks";
import { VoiceRibbon } from "../overlays/loudness";
import { ParticleStyle } from "../overlays/particles";
import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_LOOKS,
  OVERLAY_WIDTH,
  normalizeOverlayLook,
  resolveOverlayTheme,
} from "../overlays/types";

function createMockCanvasCtx() {
  const calls: string[] = [];
  const gradient = { addColorStop: vi.fn() };
  const ctx = {
    save: vi.fn(() => calls.push("save")),
    restore: vi.fn(() => calls.push("restore")),
    beginPath: vi.fn(() => calls.push("beginPath")),
    closePath: vi.fn(() => calls.push("closePath")),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    quadraticCurveTo: vi.fn(),
    bezierCurveTo: vi.fn(),
    arc: vi.fn(),
    ellipse: vi.fn(),
    rect: vi.fn(),
    fillRect: vi.fn(() => calls.push("fillRect")),
    strokeRect: vi.fn(),
    clearRect: vi.fn(),
    fill: vi.fn(() => calls.push("fill")),
    stroke: vi.fn(() => calls.push("stroke")),
    clip: vi.fn(),
    translate: vi.fn(),
    scale: vi.fn(),
    rotate: vi.fn(),
    setLineDash: vi.fn(),
    createLinearGradient: vi.fn(() => gradient),
    createRadialGradient: vi.fn(() => gradient),
    measureText: vi.fn((t: string) => ({ width: t.length * 7 })),
    fillText: vi.fn(() => calls.push("fillText")),
    strokeText: vi.fn(),
    globalAlpha: 1,
    fillStyle: "",
    strokeStyle: "",
    lineWidth: 1,
    lineCap: "butt",
    lineJoin: "miter",
    font: "",
    textAlign: "left",
    textBaseline: "alphabetic",
    shadowColor: "",
    shadowBlur: 0,
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls };
}

function createHost(isDark = true): VisualHost {
  const ribbon = new VoiceRibbon();
  const particles = new ParticleStyle(OVERLAY_WIDTH, OVERLAY_BASE_HEIGHT);
  for (let i = 0; i < 40; i++) {
    ribbon.hearNormalized(0.2 + 0.5 * Math.abs(Math.sin(i * 0.3)));
    ribbon.advance(0.025);
  }
  return {
    ribbon,
    particles,
    overlayWidth: OVERLAY_WIDTH,
    baseHeight: OVERLAY_BASE_HEIGHT,
    theme: resolveOverlayTheme(isDark, "blue"),
  };
}

describe("Overlay classic looks & factory (looks.ts)", () => {
  it("normalizes all 11 canonical IDs and legacy/settings aliases cleanly", () => {
    expect(OVERLAY_LOOKS).toHaveLength(11);
    for (const meta of OVERLAY_LOOKS) {
      expect(normalizeOverlayLook(meta.id)).toBe(meta.id);
    }
    expect(normalizeOverlayLook("ocean")).toBe("bait_ball");
    expect(normalizeOverlayLook("arc")).toBe("aurora");
    expect(normalizeOverlayLook("rings")).toBe("pulse");
    expect(normalizeOverlayLook("wave")).toBe("mirror_wave");
    expect(normalizeOverlayLook("glow")).toBe("deep_sea_glow");
    expect(normalizeOverlayLook("waveform")).toBe("ribbon");
    expect(normalizeOverlayLook("pill")).toBe("pulse");
    expect(normalizeOverlayLook("minimal")).toBe("dots");
  });

  it("constructs and renders all 8 classic looks in listening and work states across dark and light themes", () => {
    const classicLookClasses = [
      ["ribbon", RibbonVisual],
      ["bars", BarsVisual],
      ["mirror_wave", MirrorWaveVisual],
      ["aurora", AuroraVisual],
      ["pulse", PulseVisual],
      ["dots", DotsVisual],
      ["fizz", FizzVisual],
      ["classic", ClassicVisual],
    ] as const;

    for (const isDark of [true, false]) {
      const host = createHost(isDark);
      for (const [id, Cls] of classicLookClasses) {
        const visual = createOverlayVisual(id, host);
        expect(visual).toBeInstanceOf(Cls);
        expect(visual.id).toBe(id);

        visual.reset();
        visual.advance(0.016);
        visual.advance(0.032);

        const { ctx, calls } = createMockCanvasCtx();
        visual.draw(ctx, 1.0);
        visual.beginWork();
        visual.advanceWork(0.016, 1.0);
        visual.drawWork(ctx, 0.5, 0.8);
        visual.drawWork(ctx, 1.0, 1.4);

        // Classic uses ParticleStyle directly, all others draw directly on ctx
        if (id !== "classic") {
          expect(calls.length).toBeGreaterThan(0);
        }

        const emitter = visual.emitter();
        if (emitter) {
          expect(Number.isFinite(emitter(OVERLAY_WIDTH / 2))).toBe(true);
        }
      }
    }
  });
});
