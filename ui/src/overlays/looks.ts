/**
 * Classic set of voice-reactive Canvas2D looks + unified factory for all 11 looks.
 *
 * Classic set (8):
 *   - `ribbon` (rolling loudness wave + crest particles -> spinning loop)
 *   - `bars` (scrolling mirrored bars -> radial spoke ring)
 *   - `mirror_wave` (symmetric glowing contour -> pulsing capsule)
 *   - `aurora` (three flowing ribbons -> spinning braid)
 *   - `pulse` (core & ring with syllable ripples -> comet arc)
 *   - `dots` (five rippling voice dots -> typing bounce)
 *   - `fizz` (nine effervescent lanes with rising bubbles -> rolling wave)
 *   - `classic` (original particle physics drift -> vortex/converge)
 *
 * Ocean set (3, imported from `./oceanLooks`):
 *   - `bait_ball`
 *   - `real_fish`
 *   - `deep_sea_glow`
 *
 * Mirrors: ui_qt/overlays/recording_looks.py & ui_qt/overlays/ocean_looks.py (Fizz)
 */

import { easeOutBack, easeOutCubic, roundedRectPath } from "./moments";
import { BaitBallVisual, DeepSeaGlowVisual, RealFishVisual } from "./oceanLooks";
import {
  OVERLAY_BASELINE_FROM_BOTTOM,
  OVERLAY_CENTER_Y,
  OVERLAY_EDGE,
  OVERLAY_RISE,
  SeededRng,
  hueColorCss,
  lerpPoint,
  normalizeOverlayLook,
  smoothstep,
  type OverlayLookId,
  type Point2D,
  type SmallLookMode,
} from "./types";
import { OverlayVisual, type VisualHost } from "./visualBase";

import type { NativeOverlayMotion } from "../lib/ipc";

export { OverlayVisual, type VisualHost } from "./visualBase";

// ---------------------------------------------------------------------------
// 1. Ribbon
// ---------------------------------------------------------------------------

export class RibbonVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "ribbon";
  public override readonly usesParticles = true;
  public override readonly smallMode: SmallLookMode = "squash";

  private baseline(): number {
    return this.baseHeight - OVERLAY_BASELINE_FROM_BOTTOM;
  }

  public override emitter(): (x: number) => number {
    return (x: number) => this.ribbon.crest(x, this.host.overlayWidth, this.baseline());
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    this.ribbon.draw(ctx, this.width, this.baseline(), this.hue(), grow, this.theme);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const w = this.width;
    const base = this.baseline();
    const spin = clock * 1.6 * Math.PI;
    const cx = w / 2;
    const cy = OVERLAY_CENTER_Y - 2;
    const hue = this.hue();
    const n = 80;
    const points: Point2D[] = new Array<Point2D>(n + 1);

    for (let i = 0; i <= n; i++) {
      const f = i / n;
      const h = this.snapAt(f);
      const line: Point2D = {
        x: OVERLAY_EDGE + (w - 2 * OVERLAY_EDGE) * f,
        y: base - OVERLAY_RISE * h,
      };
      const angle = f * Math.PI * 2 + spin;
      const r = 13 + 6 * h * (1 - 0.5 * morph);
      const ring: Point2D = {
        x: cx + r * Math.cos(angle) * 1.25,
        y: cy + r * Math.sin(angle),
      };
      points[i] = lerpPoint(line, ring, morph);
    }

    ctx.save();
    ctx.lineCap = "round";
    for (let i = 0; i < n; i++) {
      const tail = i / n;
      ctx.beginPath();
      ctx.moveTo(points[i].x, points[i].y);
      ctx.lineTo(points[i + 1].x, points[i + 1].y);
      ctx.strokeStyle = hueColorCss(this.theme, hue + tail * 90, 40 + 215 * tail);
      ctx.lineWidth = 1.4 + 1.6 * tail;
      ctx.stroke();
    }

    const head = points[n];
    ctx.beginPath();
    ctx.arc(head.x, head.y, 2.6 * morph + 0.5, 0, Math.PI * 2);
    ctx.fillStyle = hueColorCss(this.theme, hue + 90, 255, false);
    ctx.fill();
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 2. Bars
// ---------------------------------------------------------------------------

export class BarsVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "bars";
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "squash";

  private readonly PITCH = 5.0;
  private readonly BAR = 3.0;
  private readonly HALF = 18.0;
  private readonly SPOKES = 28;

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    const history = this.ribbon.rawHistory;
    const span = Math.max(1, this.width - 2 * OVERLAY_EDGE);
    const slots = Math.max(1, Math.floor(span / this.PITCH));
    const hue = this.hue();

    ctx.save();
    for (let i = 0; i < slots; i++) {
      const idx =
        history.length - 1 - Math.floor(((slots - 1 - i) * history.length) / slots);
      const level = history[Math.max(0, idx)] ?? 0;
      const x = OVERLAY_EDGE + i * this.PITCH;
      const fade = Math.min(1, (x - OVERLAY_EDGE) / (span * 0.25));
      const half = (1.5 + this.HALF * level) * grow;

      roundedRectPath(
        ctx,
        x,
        OVERLAY_CENTER_Y - half,
        this.BAR,
        half * 2,
        this.BAR / 2
      );
      ctx.fillStyle = hueColorCss(
        this.theme,
        hue + (i / slots) * 60,
        (120 + 135 * level) * fade
      );
      ctx.fill();
    }
    ctx.restore();
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const w = this.width;
    const cx = w / 2;
    const cy = OVERLAY_CENTER_Y - 1;
    const head = ((clock % 1) + 1) % 1;
    const hue = this.hue();

    ctx.save();
    ctx.lineCap = "round";
    ctx.lineWidth = this.BAR;

    for (let k = 0; k < this.SPOKES; k++) {
      const f = k / this.SPOKES;
      const h = this.snapAt(f);
      const x0 = OVERLAY_EDGE + (w - 2 * OVERLAY_EDGE) * f;
      const angle = f * Math.PI * 2 - Math.PI / 2;
      const dist = ((f - head) % 1 + 1) % 1;
      const glow = Math.max(0, 1 - dist * 3.2);
      const inner = 9.0;
      const length = 4 + 9 * (0.35 * h + 0.65 * glow);

      const cosA = Math.cos(angle);
      const sinA = Math.sin(angle);
      const barTop: Point2D = { x: x0, y: OVERLAY_CENTER_Y - (1.5 + this.HALF * h) };
      const barBottom: Point2D = { x: x0, y: OVERLAY_CENTER_Y + (1.5 + this.HALF * h) };
      const spokeIn: Point2D = { x: cx + inner * cosA, y: cy + inner * sinA };
      const spokeOut: Point2D = {
        x: cx + (inner + length) * cosA,
        y: cy + (inner + length) * sinA,
      };
      const a = lerpPoint(barTop, spokeIn, morph);
      const b = lerpPoint(barBottom, spokeOut, morph);
      const alpha = 80 + 175 * Math.max(glow * morph, (1 - morph) * (0.4 + h));

      ctx.beginPath();
      ctx.moveTo(a.x, a.y);
      ctx.lineTo(b.x, b.y);
      ctx.strokeStyle = hueColorCss(this.theme, hue + f * 60, alpha);
      ctx.stroke();
    }
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 3. Mirror Wave
// ---------------------------------------------------------------------------

export class MirrorWaveVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "mirror_wave";
  public override readonly usesParticles = true;
  public override readonly smallMode: SmallLookMode = "squash";

  private readonly AMPLITUDE = 18.0;

  public override emitter(): (x: number) => number {
    return (x: number) =>
      OVERLAY_CENTER_Y -
      this.AMPLITUDE * this.ribbon.heightAt(x, this.host.overlayWidth);
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    const w = this.width;
    const steps = 90;
    const xs: number[] = new Array<number>(steps + 1);
    const amps: number[] = new Array<number>(steps + 1);

    for (let i = 0; i <= steps; i++) {
      const x = OVERLAY_EDGE + ((w - 2 * OVERLAY_EDGE) * i) / steps;
      xs[i] = x;
      amps[i] = (1.0 + this.AMPLITUDE * this.ribbon.heightAt(x, w)) * grow;
    }

    const hue = this.hue();
    const left = xs[0];
    const right = xs[steps];
    const fillGrad = ctx.createLinearGradient(left, 0, right, 0);
    const edgeGrad = ctx.createLinearGradient(left, 0, right, 0);
    const stops: ReadonlyArray<[number, number, number]> = [
      [0.0, 0, 0],
      [0.15, 50, 140],
      [0.9, 90, 240],
      [1.0, 40, 200],
    ];
    for (const [stop, fillAlpha, edgeAlpha] of stops) {
      fillGrad.addColorStop(
        stop,
        hueColorCss(this.theme, hue + stop * 60, fillAlpha * grow)
      );
      edgeGrad.addColorStop(
        stop,
        hueColorCss(this.theme, hue + stop * 60, edgeAlpha * grow)
      );
    }

    ctx.save();
    ctx.beginPath();
    ctx.moveTo(xs[0], OVERLAY_CENTER_Y - amps[0]);
    for (let i = 1; i <= steps; i++) {
      ctx.lineTo(xs[i], OVERLAY_CENTER_Y - amps[i]);
    }
    for (let i = steps; i >= 0; i--) {
      ctx.lineTo(xs[i], OVERLAY_CENTER_Y + amps[i]);
    }
    ctx.closePath();
    ctx.fillStyle = fillGrad;
    ctx.fill();
    ctx.strokeStyle = edgeGrad;
    ctx.lineWidth = 1.4;
    ctx.stroke();
    ctx.restore();
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const w = this.width;
    const pulse = 0.5 + 0.5 * Math.sin(clock * 4.0);
    const hue = this.hue();
    const halfSpan = (w - 2 * OVERLAY_EDGE) / 2;
    const halfW = halfSpan + (26 + 8 * pulse - halfSpan) * morph;

    const steps = 60;
    const top: Point2D[] = new Array<Point2D>(steps + 1);
    const bottom: Point2D[] = new Array<Point2D>(steps + 1);

    for (let i = 0; i <= steps; i++) {
      const f = i / steps;
      const x = w / 2 - halfW + 2 * halfW * f;
      const frozen = 1.0 + this.AMPLITUDE * this.snapAt(f);
      const capsule =
        (6 + 2 * pulse) * Math.pow(Math.max(0, Math.sin(Math.PI * f)), 0.35);
      const a = frozen + (capsule - frozen) * morph;
      top[i] = { x, y: OVERLAY_CENTER_Y - a };
      bottom[i] = { x, y: OVERLAY_CENTER_Y + a };
    }

    const fillGrad = ctx.createLinearGradient(w / 2 - halfW, 0, w / 2 + halfW, 0);
    fillGrad.addColorStop(0.0, hueColorCss(this.theme, hue, 120));
    fillGrad.addColorStop(0.5, hueColorCss(this.theme, hue + 50, 230));
    fillGrad.addColorStop(1.0, hueColorCss(this.theme, hue + 100, 120));

    ctx.save();
    roundedRectPath(
      ctx,
      w / 2 - halfW - 6,
      OVERLAY_CENTER_Y - 14,
      2 * halfW + 12,
      28,
      14
    );
    ctx.fillStyle = hueColorCss(this.theme, hue + 50, 50 * pulse * morph);
    ctx.fill();

    ctx.beginPath();
    ctx.moveTo(top[0].x, top[0].y);
    for (let i = 1; i <= steps; i++) ctx.lineTo(top[i].x, top[i].y);
    for (let i = steps; i >= 0; i--) ctx.lineTo(bottom[i].x, bottom[i].y);
    ctx.closePath();
    ctx.fillStyle = fillGrad;
    ctx.fill();
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 4. Aurora
// ---------------------------------------------------------------------------

export class AuroraVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "aurora";
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "squash";

  private readonly WAVES: ReadonlyArray<[number, number, number]> = [
    [2.2, 0.0, 2.2],
    [3.1, 1.9, 1.6],
    [1.6, 3.7, 1.2],
  ];

  private phase = 0;
  private amplitude = 0;

  public override resume(motion: NativeOverlayMotion): void {
    this.phase = motion.phase;
    this.amplitude = motion.amplitude;
  }

  public override reset(): void {
    super.reset();
    this.phase = 0;
    this.amplitude = 0;
  }

  public override advance(dt: number): void {
    const level = this.ribbon.shown;
    this.amplitude += (level - this.amplitude) * (1 - Math.exp(-dt / 0.05));
    this.phase += dt * (2.0 + 7.0 * level);
  }

  public override advanceWork(dt: number, rate: number): void {
    this.phase += dt * 6.0 * rate;
  }

  private drawWaves(
    ctx: CanvasRenderingContext2D,
    specs: ReadonlyArray<[number, number, number, number]>,
    hueDrift = 0
  ): void {
    const span = this.width - 2 * OVERLAY_EDGE;
    const hue = this.hue();

    ctx.save();
    ctx.lineCap = "round";
    for (let k = 0; k < specs.length; k++) {
      const [freq, ph, amp, pen] = specs[k];
      ctx.beginPath();
      for (let i = 0; i <= 100; i++) {
        const f = i / 100;
        const envelope = Math.pow(Math.max(0, Math.sin(Math.PI * f)), 1.4);
        const y =
          OVERLAY_CENTER_Y + amp * envelope * Math.sin(freq * Math.PI * 2 * f + ph);
        const x = OVERLAY_EDGE + span * f;
        if (i === 0) ctx.moveTo(x, y);
        else ctx.lineTo(x, y);
      }

      const colorHue = hue + k * 45 + hueDrift;
      ctx.strokeStyle = hueColorCss(this.theme, colorHue, 60);
      ctx.lineWidth = pen + 4;
      ctx.stroke();

      ctx.strokeStyle = hueColorCss(this.theme, colorHue, 230);
      ctx.lineWidth = pen;
      ctx.stroke();
    }
    ctx.restore();
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    const specs: [number, number, number, number][] = this.WAVES.map(
      ([freq, shift, pen], k) => [
        freq,
        this.phase * (1 + 0.3 * k) + shift,
        (1.5 + 19.0 * this.amplitude * (1 - 0.22 * k)) * grow,
        pen,
      ]
    );
    this.drawWaves(ctx, specs);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const specs: [number, number, number, number][] = this.WAVES.map(
      ([freq, shift, pen], k) => {
        const braidFreq = freq + (2.0 - freq) * morph;
        const braidShift = shift + ((k * Math.PI * 2) / 3 - shift) * morph;
        const amp =
          (1.5 + 19 * this.amplitude * (1 - 0.22 * k)) * (1 - morph) + 9.0 * morph;
        return [braidFreq, this.phase + braidShift, amp, pen];
      }
    );
    this.drawWaves(ctx, specs, clock * 40);
  }
}

// ---------------------------------------------------------------------------
// 5. Pulse
// ---------------------------------------------------------------------------

export class PulseVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "pulse";
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "shrink";

  private readonly RIPPLE_S = 0.8;
  private ripples: number[] = [];
  private lastLevel = 0;
  private lastRipple = -1;
  private time = 0;

  public override resume(motion: NativeOverlayMotion, elapsed: number): void {
    this.time = elapsed;
    this.lastLevel = motion.amplitude;
    this.ripples = motion.ripples.slice();
    this.lastRipple = this.ripples.at(-1) ?? -1;
  }

  public override reset(): void {
    super.reset();
    this.ripples = [];
    this.lastLevel = 0;
    this.lastRipple = -1;
    this.time = 0;
  }

  public override advance(dt: number): void {
    this.time += dt;
    const level = this.ribbon.shown;
    if (
      level > 0.5 &&
      level - this.lastLevel > 0.12 &&
      this.time - this.lastRipple > 0.16
    ) {
      this.ripples.push(this.time);
      this.lastRipple = this.time;
    }
    this.lastLevel = level;
    this.ripples = this.ripples.filter((r) => this.time - r < this.RIPPLE_S);
  }

  public override advanceWork(dt: number, _rate: number): void {
    this.time += dt;
    this.ripples = this.ripples.filter((r) => this.time - r < this.RIPPLE_S);
  }

  private drawRipples(
    ctx: CanvasRenderingContext2D,
    cx: number,
    cy: number,
    ring: number,
    hue: number
  ): void {
    ctx.save();
    for (const start of this.ripples) {
      const age = (this.time - start) / this.RIPPLE_S;
      const r = ring + 22 * easeOutCubic(age);
      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.strokeStyle = hueColorCss(this.theme, hue, 200 * Math.pow(1 - age, 2));
      ctx.lineWidth = 1.6 * (1 - age) + 0.5;
      ctx.stroke();
    }
    ctx.restore();
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    const cx = this.width / 2;
    const cy = OVERLAY_CENTER_Y - 1;
    const level = this.ribbon.shown;
    const hue = this.hue();
    const pop = grow < 1 ? easeOutBack(grow) : 1.0;
    const ring = Math.max(0.5, (11 + 8 * level) * pop);
    const core = Math.max(0.5, (6 + 3 * level) * pop);

    this.drawRipples(ctx, cx, cy, ring, hue);

    ctx.save();
    ctx.beginPath();
    ctx.arc(cx, cy, ring, 0, Math.PI * 2);
    ctx.fillStyle = hueColorCss(this.theme, hue, 60 * grow);
    ctx.fill();
    ctx.strokeStyle = hueColorCss(this.theme, hue + 30, 230 * grow);
    ctx.lineWidth = 2.0;
    ctx.stroke();

    ctx.beginPath();
    ctx.arc(cx, cy, core, 0, Math.PI * 2);
    ctx.fillStyle = hueColorCss(this.theme, hue + 60, 255, false);
    ctx.fill();
    ctx.restore();
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const cx = this.width / 2;
    const cy = OVERLAY_CENTER_Y - 1;
    const hue = this.hue();
    const level = this.snapAt(1.0);
    const startRing = 11 + 8 * level;
    const ring = startRing + (14 - startRing) * morph;

    this.drawRipples(ctx, cx, cy, ring, hue);

    const lit = 1.0 - 0.72 * morph;
    const spinRad = ((clock * 430) * Math.PI) / 180;

    ctx.save();
    // Base faint track
    ctx.beginPath();
    ctx.arc(cx, cy, ring, 0, Math.PI * 2);
    ctx.strokeStyle = hueColorCss(this.theme, hue, 50 * morph);
    ctx.lineWidth = 2.2;
    ctx.stroke();

    // Comet sweep
    ctx.lineCap = "round";
    ctx.lineWidth = 2.0 + 0.6 * morph;
    if (typeof ctx.createConicGradient === "function") {
      const sweep = ctx.createConicGradient(spinRad, cx, cy);
      sweep.addColorStop(0.0, hueColorCss(this.theme, hue + 60, 255, false));
      sweep.addColorStop(
        Math.max(0.01, lit * 0.35),
        hueColorCss(this.theme, hue + 30, 220)
      );
      sweep.addColorStop(
        Math.max(0.02, lit),
        hueColorCss(this.theme, hue, 230 * (1 - morph))
      );
      sweep.addColorStop(1.0, hueColorCss(this.theme, hue, 230 * (1 - morph)));
      ctx.beginPath();
      ctx.arc(cx, cy, ring, 0, Math.PI * 2);
      ctx.strokeStyle = sweep;
      ctx.stroke();
    } else {
      ctx.beginPath();
      ctx.arc(cx, cy, ring, spinRad, spinRad + Math.PI * 2 * lit);
      ctx.strokeStyle = hueColorCss(this.theme, hue + 30, 235);
      ctx.stroke();
    }

    const core =
      (6 + 3 * level) * (1 - morph) + (4.5 + 0.8 * Math.sin(clock * 5)) * morph;
    ctx.beginPath();
    ctx.arc(cx, cy, Math.max(0.5, core), 0, Math.PI * 2);
    ctx.fillStyle = hueColorCss(this.theme, hue + 60, 255, false);
    ctx.fill();
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 6. Dots
// ---------------------------------------------------------------------------

export class DotsVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "dots";
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "shrink";

  private readonly COUNT = 5;
  private readonly SPACING = 20.0;
  private readonly LAG = 5;

  private dotX(k: number): number {
    return this.width / 2 + (k - (this.COUNT - 1) / 2) * this.SPACING;
  }

  private sampleLevel(values: readonly number[], k: number): number {
    if (values.length === 0) return 0;
    const idx = Math.max(0, values.length - 1 - (this.COUNT - 1 - k) * this.LAG);
    return values[idx] ?? 0;
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    const history = this.ribbon.rawHistory;
    const hue = this.hue();

    ctx.save();
    for (let k = 0; k < this.COUNT; k++) {
      const appear =
        grow < 1 ? easeOutBack(smoothstep(grow * 1.6 - k * 0.15)) : 1.0;
      const level = this.sampleLevel(history, k);
      const cx = this.dotX(k);
      const cy = OVERLAY_CENTER_Y - 9 * level;
      const r = (3.5 + 3.5 * level) * Math.max(0, appear);

      if (r <= 0.1) continue;
      ctx.beginPath();
      ctx.arc(cx, cy, r + 4, 0, Math.PI * 2);
      ctx.fillStyle = hueColorCss(this.theme, hue + k * 18, 70 * level);
      ctx.fill();

      ctx.beginPath();
      ctx.arc(cx, cy, r, 0, Math.PI * 2);
      ctx.fillStyle = hueColorCss(this.theme, hue + k * 18, 255);
      ctx.fill();
    }
    ctx.restore();
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const hue = this.hue();
    ctx.save();
    for (let k = 0; k < this.COUNT; k++) {
      const frozen = this.sampleLevel(this.snapshot, k);
      const bounce = Math.max(0, Math.sin(clock * 6.0 - k * 0.7));
      const fromY = OVERLAY_CENTER_Y - 9 * frozen;
      const toY = OVERLAY_CENTER_Y + 2 - 9 * bounce;
      const y = fromY + (toY - fromY) * morph;
      const r = 3.5 + 1.8 * bounce * morph + 3.5 * frozen * (1 - morph);
      const cx = this.dotX(k);

      ctx.beginPath();
      ctx.arc(cx, y, r + 3, 0, Math.PI * 2);
      ctx.fillStyle = hueColorCss(this.theme, hue + k * 18, 70 * bounce * morph);
      ctx.fill();

      ctx.beginPath();
      ctx.arc(cx, y, r, 0, Math.PI * 2);
      ctx.fillStyle = hueColorCss(this.theme, hue + k * 18, 255);
      ctx.fill();
    }
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 7. Fizz
// ---------------------------------------------------------------------------

interface FizzBubble {
  lane: number;
  x: number;
  y: number;
  vy: number;
  r: number;
}

interface FizzSplash {
  start: number;
  x: number;
  y: number;
}

export class FizzVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "fizz";
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "fit";

  private readonly LANES = 9;
  private readonly BASE = 50.0;
  private readonly TOP = 8.0;
  private readonly KICK = 15.0;
  private readonly GRAVITY = 80.0;
  private readonly LEAK = 6.0;
  private readonly SLOSH_S = 0.35;
  private readonly MAX_H = 38.0;

  private h: number[] = [];
  private v: number[] = [];
  private bubbles: FizzBubble[] = [];
  private splashes: FizzSplash[] = [];
  private t = 0;
  private carry = 0;
  private rng = new SeededRng(11);
  private workFrom: number[] = [];

  constructor(host: VisualHost) {
    super(host);
    this.reset();
  }

  public override reset(): void {
    super.reset();
    this.h = new Array<number>(this.LANES).fill(0);
    this.v = new Array<number>(this.LANES).fill(0);
    this.bubbles = [];
    this.splashes = [];
    this.t = 0;
    this.carry = 0;
    this.rng = new SeededRng(11);
    this.workFrom = [];
  }

  public override resume(motion: NativeOverlayMotion, elapsed: number): void {
    const glasses = motion.glasses;
    if (!glasses) return;
    this.h = glasses.levels.slice();
    this.v = glasses.velocity.slice();
    this.bubbles = glasses.bubbles.map(({speed, ...b}) => ({...b, vy: -speed}));
    this.splashes = glasses.splashes.map(([x, y, start]) => ({x, y, start}));
    this.carry = glasses.carry;
    this.t = elapsed;
    this.rng = new SeededRng(motion.rng);
  }

  private pitch(): number {
    return (this.width - 2 * OVERLAY_EDGE) / this.LANES;
  }

  private laneX(i: number): number {
    return OVERLAY_EDGE + this.pitch() * (i + 0.5);
  }

  private spawn(rate: number, speed: number, dt: number): void {
    this.carry += rate * dt;
    while (this.carry >= 1) {
      this.carry -= 1;
      const lane = this.rng.range(this.LANES);
      this.bubbles.push({
        lane,
        x: this.laneX(lane) + this.rng.uniform(-0.3, 0.3) * (this.pitch() - 8),
        y: this.BASE,
        vy: -speed * this.rng.uniform(0.8, 1.2),
        r: this.rng.uniform(1.4, 3.0),
      });
    }
  }

  private rise(dt: number, lift = true): void {
    const alive: FizzBubble[] = [];
    for (const b of this.bubbles) {
      b.y += b.vy * dt;
      const surface = this.BASE - this.h[b.lane];
      if (b.y - b.r <= surface) {
        if (lift) {
          this.v[b.lane] +=
            this.KICK * (Math.abs(b.vy) / 300) * (b.r / 2.4);
        }
        this.splashes.push({ start: this.t, x: b.x, y: surface });
      } else if (b.y > -10) {
        alive.push(b);
      }
    }
    this.bubbles = alive;
    this.splashes = this.splashes.filter((s) => this.t - s.start < 0.3);
  }

  public override advance(dt: number): void {
    this.t += dt;
    const level = this.ribbon.shown;
    this.spawn(10 + 230 * Math.pow(level, 1.5), 110 + 320 * level, dt);
    this.rise(dt, true);
    const decay = Math.exp(-dt / this.SLOSH_S);

    for (let i = 0; i < this.LANES; i++) {
      this.v[i] -= (this.GRAVITY + this.LEAK * this.h[i]) * dt;
      this.v[i] *= decay;
      this.h[i] = Math.max(0, Math.min(this.MAX_H, this.h[i] + this.v[i] * dt));
      if (this.h[i] === 0 || this.h[i] === this.MAX_H) {
        this.v[i] = 0;
      }
    }
  }

  public override beginWork(): void {
    super.beginWork();
    this.workFrom = this.h.slice();
  }

  public override advanceWork(dt: number, rate: number): void {
    this.t += dt;
    this.spawn(40 * rate, 180 * rate, dt);
    this.rise(dt, false);
  }

  private drawGlasses(
    ctx: CanvasRenderingContext2D,
    levels: readonly number[],
    grow: number,
    foamSpeed = 9.0
  ): void {
    const w = Math.max(4, this.pitch() - 8);
    const hue = this.hue();

    ctx.save();
    for (let i = 0; i < levels.length; i++) {
      const h = levels[i];
      const cx = this.laneX(i);
      const left = cx - w / 2;
      const levelY = this.BASE - h;

      if (h > 0.2) {
        const fill = ctx.createLinearGradient(0, levelY, 0, this.BASE);
        fill.addColorStop(0.0, hueColorCss(this.theme, hue + (i / this.LANES) * 60, 190 * grow));
        fill.addColorStop(1.0, hueColorCss(this.theme, hue + (i / this.LANES) * 60, 70 * grow));
        ctx.fillStyle = fill;
        ctx.fillRect(left + 1, levelY, w - 2, this.BASE - levelY);
      }

      // Effervescent foam bubbles along top surface
      ctx.fillStyle = hueColorCss(this.theme, hue + 40, 200 * grow);
      for (let k = 0; k < 4; k++) {
        const foamX = left + 3 + (k * (w - 6)) / 3;
        const foamRx = 1.8 + 0.6 * Math.sin(this.t * foamSpeed + k + i);
        ctx.beginPath();
        ctx.ellipse(foamX, levelY - 1, foamRx, 1.6, 0, 0, Math.PI * 2);
        ctx.fill();
      }

      // Glass outline
      roundedRectPath(ctx, left, this.TOP, w, this.BASE - this.TOP, 3);
      ctx.strokeStyle = hueColorCss(
        this.theme,
        hue + (i / this.LANES) * 60,
        150 * grow
      );
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    ctx.restore();
  }

  private drawBubbles(ctx: CanvasRenderingContext2D, grow: number): void {
    const hue = this.hue();
    ctx.save();
    ctx.fillStyle = hueColorCss(this.theme, hue + 30, 230 * grow);
    for (const b of this.bubbles) {
      if (b.y < this.BASE - this.h[b.lane] - 1) continue;
      ctx.beginPath();
      ctx.arc(b.x, b.y, b.r, 0, Math.PI * 2);
      ctx.fill();
    }

    for (const s of this.splashes) {
      const age = (this.t - s.start) / 0.3;
      ctx.beginPath();
      ctx.ellipse(s.x, s.y, 2 + 5 * age, 1 + 2 * age, 0, 0, Math.PI * 2);
      ctx.strokeStyle = hueColorCss(this.theme, hue + 40, 200 * (1 - age) * grow);
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    ctx.restore();
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    this.drawGlasses(ctx, this.h, grow);
    this.drawBubbles(ctx, grow);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const start = this.workFrom.length === this.LANES ? this.workFrom : this.h;
    for (let i = 0; i < this.LANES; i++) {
      const wave =
        10 +
        20 * (0.5 + 0.5 * Math.sin(Math.PI * 2 * (i / this.LANES - clock * 0.7)));
      this.h[i] = start[i] + (wave - start[i]) * morph;
    }
    this.drawGlasses(ctx, this.h, 1.0, 9.0 + 6.0 * morph);
    this.drawBubbles(ctx, 1.0);
  }
}

// ---------------------------------------------------------------------------
// 8. Classic (pure particle physics)
// ---------------------------------------------------------------------------

export class ClassicVisual extends OverlayVisual {
  public override readonly id: OverlayLookId = "classic";
  public override readonly usesParticles = true;
  public override readonly smallMode: SmallLookMode = "fit";

  public override draw(ctx: CanvasRenderingContext2D, _grow: number): void {
    // Classic renders exclusively via the shared ParticleStyle engine.
    this.host.particles.drawParticles(ctx, this.theme);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    _morph: number,
    _clock: number
  ): void {
    this.host.particles.drawParticles(ctx, this.theme);
  }
}

// ---------------------------------------------------------------------------
// Factory for all 11 looks
// ---------------------------------------------------------------------------

export function createOverlayVisual(
  look: OverlayLookId | string,
  host: VisualHost
): OverlayVisual {
  const id = normalizeOverlayLook(look);
  switch (id) {
    case "ribbon":
      return new RibbonVisual(host);
    case "bars":
      return new BarsVisual(host);
    case "mirror_wave":
      return new MirrorWaveVisual(host);
    case "aurora":
      return new AuroraVisual(host);
    case "pulse":
      return new PulseVisual(host);
    case "dots":
      return new DotsVisual(host);
    case "fizz":
      return new FizzVisual(host);
    case "classic":
      return new ClassicVisual(host);
    case "bait_ball":
      return new BaitBallVisual(host);
    case "real_fish":
      return new RealFishVisual(host);
    case "deep_sea_glow":
      return new DeepSeaGlowVisual(host);
  }
}
