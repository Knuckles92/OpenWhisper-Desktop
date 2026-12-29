import { describe, expect, it, vi } from "vitest";
import {
  Particle,
  ParticleStyle,
  defaultParticleConfig,
} from "../overlays/particles";
import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_WIDTH,
  SeededRng,
  resolveOverlayTheme,
} from "../overlays/types";

function createMockCtx() {
  const calls: string[] = [];
  const gradient = { addColorStop: vi.fn() };
  const ctx = {
    save: vi.fn(),
    restore: vi.fn(),
    beginPath: vi.fn(),
    arc: vi.fn(() => calls.push("arc")),
    fill: vi.fn(() => calls.push("fill")),
    createRadialGradient: vi.fn(() => gradient),
    fillStyle: "",
    globalAlpha: 1,
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, calls };
}

describe("Classic particle physics engine (particles.ts)", () => {
  it("spawns, updates, and colors individual particles in dark and light themes", () => {
    const rng = new SeededRng(42);
    const p = Particle.spawn(rng, 100, 40, 12, -20);
    expect(p.life).toBe(1.0);
    expect(p.size).toBeGreaterThanOrEqual(1.5);

    const alive = p.update(0.2, 20, 0.98);
    expect(alive).toBe(true);
    expect(p.x).toBeGreaterThan(100);
    expect(p.life).toBeCloseTo(0.9, 4);

    const dark = resolveOverlayTheme(true, "blue");
    const light = resolveOverlayTheme(false, "blue");
    expect(p.color(dark).a).toBe(255);
    expect(p.color(light).a).toBeGreaterThan(0);
    expect(p.fadingColor(dark).a).toBeGreaterThan(0);

    // Drains life cleanly
    const dead = p.update(3.0, 0, 0.98);
    expect(dead).toBe(false);
  });

  it("advances ParticleStyle through recording, processing vortex, transcribing convergence, and collapse snapshot", () => {
    const cfg = defaultParticleConfig();
    expect(cfg.maxParticles).toBe(150);

    const style = new ParticleStyle(OVERLAY_WIDTH, OVERLAY_BASE_HEIGHT);
    style.emitter = (x) => 30 + Math.sin(x * 0.05) * 4;
    style.updateAudioLevels([0.4, 0.7, 0.55, 0.8]);

    for (let i = 0; i < 25; i++) {
      style.advance("recording", 0.016);
    }
    expect(style.particles.length).toBeGreaterThan(0);
    expect(style.particles.length).toBeLessThanOrEqual(cfg.maxParticles);

    const theme = resolveOverlayTheme(true, "violet");
    const collapseDots = style.snapshotForCollapse(theme);
    expect(collapseDots.length).toBe(style.particles.length);

    // Vortex in processing state
    for (let i = 0; i < 12; i++) {
      style.advance("processing", 0.016);
    }
    // Edge convergence in transcribing state
    for (let i = 0; i < 12; i++) {
      style.advance("transcribing", 0.016);
    }

    const { ctx, calls } = createMockCtx();
    style.drawParticles(ctx, theme);
    expect(calls.length).toBeGreaterThan(0);

    style.reset();
    expect(style.particles).toHaveLength(0);
    expect(style.animationTime).toBe(0);
  });
});
