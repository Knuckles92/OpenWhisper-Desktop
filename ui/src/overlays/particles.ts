/**
 * Classic particle physics engine: drift with turbulence/wind/gravity,
 * Processing vortex, and Transcribing edge-to-center convergence.
 *
 * Mirrors:
 * - ui_qt/waveform_styles.py (Particle, ParticleStyle)
 * - src/uimath/particles.cpp
 */

import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_FRAME_DT_MAX_S,
  OVERLAY_WIDTH,
  SeededRng,
  clampByte,
  hsvToRgba,
  rgbaCss,
  type OverlayTheme,
  type Rgba,
} from "./types";

export const PARTICLE_STEP_S = 1 / 60;
export const VORTEX_ARMS = 6;

export interface ParticleConfig {
  maxParticles: number;
  emissionRate: number;
  gravity: number;
  damping: number;
  windStrength: number;
  audioResponse: number;
  glowEffect: boolean;
  turbulenceStrength: number;
  colorShiftSpeed: number;
}

export function defaultParticleConfig(): ParticleConfig {
  return {
    maxParticles: 150,
    emissionRate: 30.0,
    gravity: 20.0,
    damping: 0.98,
    windStrength: 5.0,
    audioResponse: 1.5,
    glowEffect: true,
    turbulenceStrength: 10.0,
    colorShiftSpeed: 50.0,
  };
}

export class Particle {
  public x: number;
  public y: number;
  public vx: number;
  public vy: number;
  public size: number;
  public life = 1.0;
  public colorHue: number;

  constructor(
    x: number,
    y: number,
    vx: number,
    vy: number,
    size: number,
    colorHue: number
  ) {
    this.x = x;
    this.y = y;
    this.vx = vx;
    this.vy = vy;
    this.size = size;
    this.colorHue = colorHue;
  }

  public static spawn(
    rng: SeededRng,
    x: number,
    y: number,
    vx: number,
    vy: number,
    hue?: number
  ): Particle {
    return new Particle(
      x,
      y,
      vx,
      vy,
      rng.uniform(1.5, 4.0),
      hue !== undefined ? hue : rng.uniform(0, 360)
    );
  }

  public update(dt: number, gravity = 0, damping = 0.98): boolean {
    this.x += this.vx * dt;
    this.y += this.vy * dt;
    this.vy += gravity * dt;

    const frameDamping = Math.pow(damping, dt * 30.0);
    this.vx *= frameDamping;
    this.vy *= frameDamping;

    this.life -= dt * 0.5;
    return this.life > 0;
  }

  public color(theme: OverlayTheme, baseHue?: number): Rgba {
    const hue = baseHue !== undefined ? baseHue : this.colorHue;
    if (theme.isDark) {
      const value = Math.max(0, Math.min(255, this.life * 230 + 25));
      return hsvToRgba(hue, 200, value, 255);
    }
    return hsvToRgba(hue, 235, 205, clampByte(this.life * 255));
  }

  public fadingColor(theme: OverlayTheme): Rgba {
    const alpha = clampByte(255 * this.life);
    if (theme.isDark) {
      return hsvToRgba(this.colorHue, 200, 230, alpha);
    }
    return hsvToRgba(this.colorHue, 235, 205, alpha);
  }
}

export type ParticleSimulationState =
  | "idle"
  | "recording"
  | "streaming"
  | "processing"
  | "transcribing"
  | "cleaning";

export interface CollapseDot {
  x: number;
  y: number;
  color: Rgba;
  radius: number;
}

export class ParticleStyle {
  public config: ParticleConfig;
  public width: number;
  public height: number;
  public particles: Particle[] = [];
  public animationTime = 0;
  public emitter: ((x: number) => number) | null = null;
  public hueOffset = 0;

  private audioLevels: number[] = new Array<number>(20).fill(0);
  private simulationState: ParticleSimulationState = "idle";
  private simulationRemainder = 0;
  private emissionRemainder = 0;
  private vortexArm = 0;
  private rng: SeededRng;

  constructor(
    width = OVERLAY_WIDTH,
    height = OVERLAY_BASE_HEIGHT,
    config?: Partial<ParticleConfig>,
    seed = 42
  ) {
    this.width = width;
    this.height = height;
    this.config = { ...defaultParticleConfig(), ...config };
    this.rng = new SeededRng(seed);
  }

  public reset(): void {
    this.particles = [];
    this.animationTime = 0;
    this.simulationRemainder = 0;
    this.emissionRemainder = 0;
    this.vortexArm = 0;
  }

  public updateAudioLevels(levels: readonly number[]): void {
    this.audioLevels = levels.slice(0, 20);
  }

  /** Current shifting hue anchored around the active accent hue. */
  public hue(accentHue = 210): number {
    // Classic blue (210) starts near accentHue and gently cycles.
    const raw = (accentHue - 210 + this.hueOffset + this.animationTime * this.config.colorShiftSpeed) % 360;
    return raw < 0 ? raw + 360 : raw;
  }

  public snapshotForCollapse(theme: OverlayTheme): CollapseDot[] {
    const dots: CollapseDot[] = [];
    for (const p of this.particles) {
      if (p.life > 0.05) {
        dots.push({
          x: p.x,
          y: p.y,
          color: p.color(theme),
          radius: p.size * p.life,
        });
      }
    }
    return dots;
  }

  public advance(state: ParticleSimulationState, rawDeltaTime: number): void {
    const dt = Math.max(0, Math.min(OVERLAY_FRAME_DT_MAX_S, rawDeltaTime));
    if (state !== this.simulationState) {
      this.simulationState = state;
      this.emissionRemainder = 0;
    }

    this.simulationRemainder += dt;
    while (this.simulationRemainder + 1e-12 >= PARTICLE_STEP_S) {
      this.simulationRemainder -= PARTICLE_STEP_S;
      this.animationTime += PARTICLE_STEP_S;
      if (state === "recording" || state === "streaming") {
        this.advanceRecording(PARTICLE_STEP_S);
      } else if (state === "processing") {
        this.advanceProcessing(PARTICLE_STEP_S);
      } else if (state === "transcribing") {
        this.advanceTranscribing(PARTICLE_STEP_S);
      }
    }
  }

  private emissionCount(rate: number, dt: number): number {
    this.emissionRemainder += rate * dt;
    const count = Math.floor(this.emissionRemainder + 1e-12);
    this.emissionRemainder -= count;
    return count;
  }

  private advanceRecording(dt: number): void {
    const audioEnergy =
      this.audioLevels.length === 0
        ? 0
        : this.audioLevels.reduce((acc, v) => acc + v, 0) / this.audioLevels.length;

    const emissionMultiplier = 1 + audioEnergy * this.config.audioResponse;
    const toEmit = this.emissionCount(this.config.emissionRate * emissionMultiplier, dt);
    this.emitAudioParticles(toEmit, audioEnergy);
    this.updateParticles(dt, audioEnergy, "drift");
  }

  private advanceProcessing(dt: number): void {
    const cx = this.width / 2;
    const cy = this.height / 2 - 5;
    const count = this.emissionCount(120, dt);

    for (let i = 0; i < count; i++) {
      const arm = this.vortexArm;
      this.vortexArm = (arm + 1) % VORTEX_ARMS;
      const angle = (arm / VORTEX_ARMS) * Math.PI * 2 + this.animationTime * 2;
      const radius = 30 + 10 * Math.sin(this.animationTime * 3);

      const x = cx + radius * Math.cos(angle);
      const y = cy + radius * Math.sin(angle);
      const vx = -Math.sin(angle) * 50;
      const vy = Math.cos(angle) * 50;

      const p = Particle.spawn(
        this.rng,
        x,
        y,
        vx,
        vy,
        ((angle * 180) / Math.PI + this.animationTime * 50) % 360
      );
      this.particles.push(p);
    }

    this.updateParticles(dt, 0.5, "vortex");
  }

  private advanceTranscribing(dt: number): void {
    const count = this.emissionCount(90, dt);
    const cx = this.width / 2;
    const cy = this.height / 2;

    for (let i = 0; i < count; i++) {
      const edge = this.rng.int(0, 3);
      let x = 0;
      let y = 0;
      if (edge === 0) {
        x = this.rng.uniform(0, this.width);
        y = -10;
      } else if (edge === 1) {
        x = this.width + 10;
        y = this.rng.uniform(0, this.height);
      } else if (edge === 2) {
        x = this.rng.uniform(0, this.width);
        y = this.height + 10;
      } else {
        x = -10;
        y = this.rng.uniform(0, this.height);
      }

      const angle = Math.atan2(cy - y, cx - x);
      const speed = this.rng.uniform(200, 400);
      const p = Particle.spawn(
        this.rng,
        x,
        y,
        Math.cos(angle) * speed,
        Math.sin(angle) * speed,
        this.rng.uniform(0, 360)
      );
      this.particles.push(p);
    }

    this.updateParticles(dt, 0.3, "converge");
  }

  private emitAudioParticles(count: number, audioEnergy: number): void {
    const room = this.config.maxParticles - this.particles.length;
    const emit = Math.min(count, Math.max(0, room));
    for (let i = 0; i < emit; i++) {
      const x = this.rng.uniform(20, Math.max(21, this.width - 20));
      const y = this.emitter ? this.emitter(x) : this.height - 30;
      const vx = this.rng.uniform(-30, 30) * (1 + audioEnergy);
      const vy = this.rng.uniform(-80, -40) * (1 + audioEnergy * 0.5);
      const hue = (this.animationTime * this.config.colorShiftSpeed + this.rng.uniform(0, 60)) % 360;
      this.particles.push(Particle.spawn(this.rng, x, y, vx, vy, hue));
    }
  }

  private updateParticles(
    dt: number,
    audioEnergy: number,
    mode: "drift" | "vortex" | "converge"
  ): void {
    const cx = this.width / 2;
    const cy = this.height / 2;
    const alive: Particle[] = [];

    for (const p of this.particles) {
      let survives = false;
      if (mode === "vortex") {
        survives = this.stepVortex(p, dt, cx, cy);
      } else if (mode === "converge") {
        survives = this.stepConverge(p, dt, cx, cy);
      } else {
        survives = this.stepDrift(p, dt, audioEnergy);
      }
      if (survives) alive.push(p);
    }

    if (this.config.maxParticles > 0 && alive.length > this.config.maxParticles) {
      this.particles = alive.slice(alive.length - this.config.maxParticles);
    } else {
      this.particles = alive;
    }
  }

  private stepVortex(p: Particle, dt: number, cx: number, cy: number): boolean {
    const dx = p.x - cx;
    const dy = p.y - cy;
    const dist = Math.hypot(dx, dy);
    if (dist > 0) {
      const radialForce = -50 / (dist + 1);
      p.vx += (dx / dist) * radialForce * dt;
      p.vy += (dy / dist) * radialForce * dt;
      const tangentForce = 100;
      p.vx += (-dy / dist) * tangentForce * dt;
      p.vy += (dx / dist) * tangentForce * dt;
    }
    return p.update(dt, 0, 0.95);
  }

  private stepConverge(p: Particle, dt: number, cx: number, cy: number): boolean {
    const dx = cx - p.x;
    const dy = cy - p.y;
    const dist = Math.hypot(dx, dy);
    if (dist > 5) {
      const nx = dx / dist;
      const ny = dy / dist;
      const attraction = 15000 / (dist + 10) + 500;
      const swirl = 300;
      p.vx += (nx * attraction - ny * swirl) * dt;
      p.vy += (ny * attraction + nx * swirl) * dt;
      const damp = Math.pow(0.9, dt * 30);
      p.vx *= damp;
      p.vy *= damp;
    } else {
      p.life -= dt * 5;
    }
    return p.update(dt, 0, 1.0);
  }

  private stepDrift(p: Particle, dt: number, audioEnergy: number): boolean {
    const mult = 1 + audioEnergy * 2;
    const turbX =
      Math.sin(this.animationTime * 3 + p.x * 0.1) *
      this.config.turbulenceStrength *
      mult;
    const turbY =
      Math.cos(this.animationTime * 2.5 + p.y * 0.1) *
      this.config.turbulenceStrength *
      mult *
      0.7;

    p.vx += turbX * dt;
    p.vy += turbY * dt;
    p.vx += Math.sin(this.animationTime) * this.config.windStrength * dt;

    if (p.x <= 0 || p.x >= this.width) {
      p.vx *= -0.8;
      p.x = Math.max(0, Math.min(this.width, p.x));
    }
    if (p.y >= this.height - 25) {
      p.vy *= -0.6;
      p.y = this.height - 25;
    }

    return p.update(dt, this.config.gravity, this.config.damping);
  }

  /** Render active particles onto Canvas2D. */
  public drawParticles(ctx: CanvasRenderingContext2D, theme: OverlayTheme): void {
    const hueShift = theme.accentHue - 210;
    ctx.save();
    for (const p of this.particles) {
      const c = p.color(theme, p.colorHue + hueShift);
      const r = Math.max(0.5, p.size * (0.45 + 0.55 * p.life));
      if (this.config.glowEffect && p.life > 0.35) {
        ctx.beginPath();
        ctx.arc(p.x, p.y, r + 2, 0, Math.PI * 2);
        ctx.fillStyle = rgbaCss(c, c.a * 0.28);
        ctx.fill();
      }
      ctx.beginPath();
      ctx.arc(p.x, p.y, r, 0, Math.PI * 2);
      ctx.fillStyle = rgbaCss(c);
      ctx.fill();
    }
    ctx.restore();
  }
}
