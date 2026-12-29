/**
 * Ocean looks: Boids flocking schools under 5-layer spring-damper swell stacks.
 *
 * - `bait_ball`: Tight spinning bait ball under glowing swell lines; finishes by
 *   pulling into center and spinning faster under a dome of swell.
 * - `real_fish`: Animated teardrop fish with wagging tails under filled water bands;
 *   finishes by wheeling in a circle while caustic light shimmers across the swells.
 * - `deep_sea_glow`: Bioluminescent plankton/orbs leaving glowing light trails;
 *   finishes by spiraling into a luminous whirl emitting sonar pings.
 *
 * Mirrors: ui_qt/overlays/ocean_looks.py & src/uimath/ocean_school.cpp
 */

import {
  OVERLAY_EDGE,
  OVERLAY_MORPH_S,
  SeededRng,
  hsvToRgba,
  rgbaCss,
  smoothstep,
  type OverlayLookId,
  type Point2D,
  type Rgba,
  type SmallLookMode,
} from "./types";
import { OverlayVisual, type VisualHost } from "./visualBase";

import type { NativeOverlayMotion } from "../lib/ipc";

interface FishAgent {
  x: number;
  y: number;
  vx: number;
  vy: number;
  r: number;
  hue: number;
  phase: number;
  trail: Point2D[];
}

abstract class OceanSchoolVisual extends OverlayVisual {
  public override readonly usesParticles = false;
  public override readonly smallMode: SmallLookMode = "fit";

  protected fishCount = 56;
  protected readonly BASE = 50.0;
  protected readonly TOP = 6.0;
  protected readonly LAYERS = 5;
  protected readonly POINTS = 48;
  protected readonly BOTTOM = 40.0;
  protected readonly GAP = 5.5;
  protected readonly GAP_MIN = 2.6;
  protected readonly SWELL = 1.8;
  protected readonly RANGE = 26.0;
  protected cohesion = 1.4;
  protected readonly ALIGN = 1.6;
  protected readonly SEPARATE = 260.0;
  protected trailLength = 0;

  protected readonly ATTACK_S = 0.04;
  protected readonly RELEASE_S = 0.35;
  protected readonly VOICE_FLOOR = 0.15;
  protected readonly STEER = 15.0;
  protected readonly WATER_HUE = 190.0;

  protected rng = new SeededRng(5);
  protected fish: FishAgent[] = [];
  protected u: number[][] = [];
  protected uv: number[][] = [];
  protected t = 0;
  protected level = 0;
  protected working = false;
  protected workT = 0;
  protected rate = 1.0;

  constructor(host: VisualHost) {
    super(host);
  }

  public override reset(): void {
    super.reset();
    this.rng = new SeededRng(5);
    this.fish = [];
    const width = Math.max(200, this.width);
    for (let i = 0; i < this.fishCount; i++) {
      this.fish.push({
        x: this.rng.uniform(OVERLAY_EDGE, width - OVERLAY_EDGE),
        y: this.BASE - this.rng.uniform(0.5, 3.0),
        vx: this.rng.uniform(-25, 25),
        vy: -this.rng.uniform(20, 60),
        r: this.rng.uniform(1.4, 3.8),
        hue: this.rng.uniform(0, 70),
        phase: this.rng.uniform(0, Math.PI * 2),
        trail: [],
      });
    }
    this.u = Array.from({ length: this.LAYERS }, () =>
      new Array<number>(this.POINTS).fill(0)
    );
    this.uv = Array.from({ length: this.LAYERS }, () =>
      new Array<number>(this.POINTS).fill(0)
    );
    this.t = 0;
    this.level = 0;
    this.working = false;
    this.workT = 0;
    this.rate = 1.0;
  }

  public override resume(motion: NativeOverlayMotion): void {
    const school = motion.school;
    if (!school || school.fish.length !== this.fishCount) return;
    this.t = school.time;
    this.level = school.level;
    this.u = school.lift.map(row => row.slice());
    this.uv = school.speed.map(row => row.slice());
    this.fish = school.fish.map(({trail, ...f}) => ({
      ...f, trail: this.trailLength ? trail.map(([x, y]) => ({x, y})) : [],
    }));
  }

  protected steer(f: FishAgent, lift: number, speed: number): [number, number] {
    const wave =
      0.55 + 0.45 * Math.sin(f.x * 0.035 - this.t * 2.2 + f.phase * 0.3);
    const target = this.BASE - 3 - lift * wave;
    return [
      Math.sin(this.t * 0.7 + f.y * 0.05) * speed * 0.8,
      (target - f.y) * this.STEER,
    ];
  }

  protected steerWork(f: FishAgent, _morph: number): [number, number] {
    return this.steer(f, 10.0, 30.0);
  }

  protected currentMorph(): number {
    return smoothstep(this.workT / OVERLAY_MORPH_S);
  }

  protected voice(): number {
    return this.working ? this.level * (1 - this.currentMorph()) : this.level;
  }

  public override advance(dt: number): void {
    this.swim(dt);
  }

  public override beginWork(): void {
    super.beginWork();
    this.working = true;
    this.workT = 0;
  }

  public override resumeWork(elapsed: number, rate: number): void {
    this.beginWork();
    this.workT = elapsed;
    this.rate = rate;
  }

  public override advanceWork(dt: number, rate: number): void {
    this.working = true;
    this.workT += dt;
    this.rate = rate;
    this.swim(dt);
  }

  protected swim(dt: number): void {
    if (dt <= 0) return;
    this.t += dt;
    if (!this.working) {
      this.followVoice(dt);
    }

    const lift = 4 + 40 * this.level;
    const speed = 18 + 70 * this.level;
    const morph = this.working ? this.currentMorph() : 0;
    const dampX = Math.pow(0.94, dt * 30);
    const dampY = Math.pow(0.9, dt * 30);

    for (const f of this.fish) {
      const [ax, ay] = this.flock(f);
      const [sx, sy] = this.heading(f, lift, speed, morph);
      f.vx += (ax + sx) * dt;
      f.vy += (ay + sy) * dt;
      f.vx *= dampX;
      f.vy *= dampY;
      this.capSpeed(f, speed);
      this.moveFish(f, dt);
    }

    this.liftLayers(dt);
  }

  private followVoice(dt: number): void {
    const shown =
      Math.max(0, this.ribbon.shown - this.VOICE_FLOOR) / (1 - this.VOICE_FLOOR);
    const tau = shown > this.level ? this.ATTACK_S : this.RELEASE_S;
    this.level += (shown - this.level) * (1 - Math.exp(-dt / tau));
  }

  private flock(f: FishAgent): [number, number] {
    let ax = 0;
    let ay = 0;
    let cx = 0;
    let cy = 0;
    let avx = 0;
    let avy = 0;
    let n = 0;
    const rangeSq = this.RANGE * this.RANGE;

    for (const o of this.fish) {
      if (o === f) continue;
      const dx = o.x - f.x;
      const dy = o.y - f.y;
      const d2 = dx * dx + dy * dy;
      if (d2 >= rangeSq) continue;
      n++;
      cx += o.x;
      cy += o.y;
      avx += o.vx;
      avy += o.vy;
      if (d2 > 0.01 && d2 < 49) {
        const d = Math.sqrt(d2);
        const push = (this.SEPARATE * (1 - d / 7)) / d;
        ax -= dx * push;
        ay -= dy * push;
      }
    }

    if (n > 0) {
      ax += (cx / n - f.x) * this.cohesion + (avx / n - f.vx) * this.ALIGN;
      ay += (cy / n - f.y) * this.cohesion + (avy / n - f.vy) * this.ALIGN;
    }
    return [ax, ay];
  }

  private heading(
    f: FishAgent,
    lift: number,
    speed: number,
    morph: number
  ): [number, number] {
    if (!this.working) return this.steer(f, lift, speed);
    const [rx, ry] = this.steer(f, lift, speed);
    const [wx, wy] = this.steerWork(f, morph);
    return [rx + (wx - rx) * morph, ry + (wy - ry) * morph];
  }

  private capSpeed(f: FishAgent, speed: number): void {
    const cap = this.working ? 140 * this.rate : speed * 1.6 + 50;
    const sp = Math.hypot(f.vx, f.vy);
    if (sp > cap && sp > 0) {
      const k = cap / sp;
      f.vx *= k;
      f.vy *= k;
    }
  }

  private moveFish(f: FishAgent, dt: number): void {
    if (this.trailLength > 0) {
      f.trail.push({ x: f.x, y: f.y });
      if (f.trail.length > this.trailLength) {
        f.trail.splice(0, f.trail.length - this.trailLength);
      }
    }
    f.x += f.vx * dt;
    f.y += f.vy * dt;
    const w = this.width;
    if (f.x < OVERLAY_EDGE) {
      f.x = OVERLAY_EDGE;
      f.vx = Math.abs(f.vx);
    } else if (f.x > w - OVERLAY_EDGE) {
      f.x = w - OVERLAY_EDGE;
      f.vx = -Math.abs(f.vx);
    }
    f.y = Math.min(this.BASE - f.r, Math.max(this.TOP, f.y));
  }

  // -- Swell springs --------------------------------------------------------

  protected xOf(p: number): number {
    return OVERLAY_EDGE + ((this.width - 2 * OVERLAY_EDGE) * p) / (this.POINTS - 1);
  }

  protected swell(layer: number, x: number): number {
    const t = this.t;
    return (
      this.SWELL *
      (1 + 1.2 * this.level) *
      (Math.sin(x * 0.045 - t * 1.9 + layer * 0.7) * 0.7 +
        Math.sin(x * 0.11 + t * 1.3 + layer * 1.9) * 0.3)
    );
  }

  protected extraLift(_layer: number, _x: number): number {
    return 0;
  }

  protected yOf(layer: number, p: number): number {
    const x = this.xOf(p);
    return (
      this.BOTTOM -
      layer * this.GAP -
      this.u[layer][p] -
      this.swell(layer, x) -
      this.extraLift(layer, x)
    );
  }

  private liftLayers(dt: number): void {
    const tops = this.schoolTops();
    for (let step = 0; step < 2; step++) {
      this.rollSprings(dt / 2);
      for (let i = 0; i < this.POINTS; i++) {
        this.pushColumn(i, tops[i]);
        this.clampColumn(i);
      }
    }
  }

  private schoolTops(): number[] {
    const span = Math.max(1, (this.width - 2 * OVERLAY_EDGE) / (this.POINTS - 1));
    const tops = new Array<number>(this.POINTS).fill(this.BASE);
    for (const f of this.fish) {
      const p = Math.round((f.x - OVERLAY_EDGE) / span);
      for (let q = p - 1; q <= p + 1; q++) {
        if (q >= 0 && q < this.POINTS) {
          tops[q] = Math.min(tops[q], f.y - f.r - 1);
        }
      }
    }
    return tops;
  }

  private rollSprings(h: number): void {
    const n = this.POINTS;
    const acc = new Array<number>(n);
    for (let layer = 0; layer < this.LAYERS; layer++) {
      const u = this.u[layer];
      const v = this.uv[layer];
      for (let i = 0; i < n; i++) {
        const left = i > 0 ? u[i - 1] : u[i];
        const right = i < n - 1 ? u[i + 1] : u[i];
        acc[i] = -26 * u[i] + (700 / 9) * (left + right - 2 * u[i]) - 3.2 * v[i];
      }
      for (let i = 0; i < n; i++) {
        v[i] += acc[i] * h;
        u[i] += v[i] * h;
      }
    }
  }

  private pushColumn(i: number, top: number): void {
    const y = this.yOf(0, i);
    if (top < y) {
      const push = y - top;
      this.u[0][i] += push * 0.4;
      this.uv[0][i] = Math.max(this.uv[0][i], push * 5);
    }
    for (let layer = 1; layer < this.LAYERS; layer++) {
      const below = this.yOf(layer - 1, i);
      const above = this.yOf(layer, i);
      if (above > below - this.GAP_MIN) {
        this.u[layer][i] += above - (below - this.GAP_MIN);
        this.uv[layer][i] = Math.max(this.uv[layer][i], this.uv[layer - 1][i] * 0.85);
      }
    }
  }

  private clampColumn(i: number): void {
    for (let layer = 0; layer < this.LAYERS; layer++) {
      const ceiling = this.TOP + (this.LAYERS - 1 - layer) * this.GAP_MIN;
      const over = ceiling - this.yOf(layer, i);
      if (over > 0) {
        this.u[layer][i] -= over;
        this.uv[layer][i] = Math.min(this.uv[layer][i], 0);
      }
      this.u[layer][i] = Math.max(-4.0, this.u[layer][i]);
    }
  }

  // -- Ocean rendering helpers ----------------------------------------------

  protected oceanColor(layer: number, alpha = 255, light = 0): Rgba {
    // Gently shift sea hue slightly toward accent while remaining distinctly oceanic.
    const accentNudge = ((this.theme.accentHue - 210 + 540) % 360 - 180) * 0.08;
    const hue = 205 + accentNudge - layer * 9 + 10 * Math.sin(this.t * 0.4);
    if (this.theme.isDark) {
      const value = Math.min(255, 200 + layer * 11 + 30 * light);
      return hsvToRgba(hue, 200 - layer * 18, value, alpha);
    }
    return hsvToRgba(hue, 235 - layer * 12, 170 + layer * 8, alpha);
  }

  protected traceLayerPath(ctx: CanvasRenderingContext2D, layer: number): void {
    const x0 = this.xOf(0);
    const y0 = this.yOf(layer, 0);
    ctx.beginPath();
    ctx.moveTo(x0, y0);
    let prevX = x0;
    let prevY = y0;
    for (let p = 1; p < this.POINTS; p++) {
      const curX = this.xOf(p);
      const curY = this.yOf(layer, p);
      ctx.quadraticCurveTo(prevX, prevY, (prevX + curX) / 2, (prevY + curY) / 2);
      prevX = curX;
      prevY = curY;
    }
    ctx.lineTo(prevX, prevY);
  }

  protected fadedGradient(
    ctx: CanvasRenderingContext2D,
    layer: number,
    alpha: number,
    light = 0
  ): CanvasGradient {
    const grad = ctx.createLinearGradient(OVERLAY_EDGE, 0, this.width - OVERLAY_EDGE, 0);
    const stops: ReadonlyArray<[number, number]> = [
      [0.0, 0.0],
      [0.07, 1.0],
      [0.93, 1.0],
      [1.0, 0.0],
    ];
    for (const [stop, k] of stops) {
      grad.addColorStop(stop, rgbaCss(this.oceanColor(layer, alpha * k, light)));
    }
    return grad;
  }

  protected drawLines(
    ctx: CanvasRenderingContext2D,
    grow: number,
    strength = 1.0
  ): void {
    ctx.save();
    ctx.lineCap = "round";
    for (let layer = 0; layer < this.LAYERS; layer++) {
      this.traceLayerPath(ctx, layer);
      ctx.strokeStyle = this.fadedGradient(ctx, layer, 60 * grow * strength);
      ctx.lineWidth = 4.5;
      ctx.stroke();

      ctx.strokeStyle = this.fadedGradient(
        ctx,
        layer,
        (150 + 20 * layer) * grow * strength
      );
      ctx.lineWidth = 1.6;
      ctx.stroke();
    }
    ctx.restore();
  }

  protected drawBands(ctx: CanvasRenderingContext2D, grow: number, light = 0): void {
    ctx.save();
    for (let layer = this.LAYERS - 1; layer >= 0; layer--) {
      this.traceLayerPath(ctx, layer);
      ctx.lineTo(this.width - OVERLAY_EDGE, this.BASE);
      ctx.lineTo(OVERLAY_EDGE, this.BASE);
      ctx.closePath();
      ctx.fillStyle = this.fadedGradient(
        ctx,
        layer,
        (34 + 6 * layer + 12 * light) * grow,
        light
      );
      ctx.fill();

      this.traceLayerPath(ctx, layer);
      ctx.strokeStyle = this.fadedGradient(
        ctx,
        layer,
        (190 + 65 * light) * grow,
        1.0
      );
      ctx.lineWidth = 1.3 + 0.5 * light;
      ctx.stroke();
    }
    ctx.restore();
  }

  protected fishColor(f: FishAgent, alpha = 255): Rgba {
    const hue = (this.hue() + f.hue) % 360;
    const diff = ((hue - this.WATER_HUE + 540) % 360) - 180;
    const near = Math.max(0, 1 - Math.abs(diff) / 90);
    if (this.theme.isDark) {
      return hsvToRgba(hue, 200 - 170 * near, 240 + 15 * near, alpha);
    }
    return hsvToRgba(hue, 235, 205 - 85 * near, alpha);
  }

  protected drawBalls(ctx: CanvasRenderingContext2D, grow: number): void {
    const voice = this.voice();
    ctx.save();
    for (const f of this.fish) {
      const color = this.fishColor(f, 255 * grow);
      if (voice > 0.05) {
        ctx.beginPath();
        ctx.arc(f.x, f.y, f.r + 2.5 * voice, 0, Math.PI * 2);
        ctx.fillStyle = rgbaCss(color, 70 * voice * grow);
        ctx.fill();
      }
      ctx.beginPath();
      ctx.arc(f.x, f.y, f.r, 0, Math.PI * 2);
      ctx.fillStyle = rgbaCss(color);
      ctx.fill();

      ctx.beginPath();
      ctx.arc(f.x, f.y, f.r + 1, 0, Math.PI * 2);
      ctx.strokeStyle = rgbaCss(color, (100 + 120 * voice) * grow);
      ctx.lineWidth = 1;
      ctx.stroke();
    }
    ctx.restore();
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    _morph: number,
    _clock: number
  ): void {
    this.draw(ctx, 1.0);
  }
}

// ---------------------------------------------------------------------------
// 1. Bait Ball
// ---------------------------------------------------------------------------

export class BaitBallVisual extends OceanSchoolVisual {
  public override readonly id: OverlayLookId = "bait_ball";
  private readonly SQUASH = 2.6;
  private readonly DEPTH = 7.0;
  private meanDepth = 40;

  constructor(host: VisualHost) {
    super(host);
    this.cohesion = 0.6;
    this.reset();
  }

  protected override swim(dt: number): void {
    if (this.fish.length > 0) {
      let sumY = 0;
      for (const f of this.fish) sumY += f.y;
      this.meanDepth = sumY / this.fish.length;
    }
    super.swim(dt);
  }

  private ballForce(
    centerX: number,
    centerY: number,
    radius: number,
    spin: number,
    f: FishAgent
  ): [number, number] {
    const dx = f.x - centerX;
    const dy = (f.y - centerY) * this.SQUASH;
    const d = Math.hypot(dx, dy) + 0.01;
    const pull = (radius - d) * 6.0;
    return [
      (dx / d) * pull - (dy / d) * spin,
      ((dy / d) * pull + (dx / d) * spin) / this.SQUASH,
    ];
  }

  protected override steer(
    f: FishAgent,
    lift: number,
    _speed: number
  ): [number, number] {
    const depth = this.BASE - 4 - lift * 0.85;
    const [ax, ay] = this.ballForce(
      this.width / 2 + Math.sin(this.t * 0.35) * 70,
      depth,
      5 + 26 * this.level,
      50 + 230 * this.level,
      f
    );
    return [ax, ay + (depth - this.meanDepth) * this.DEPTH];
  }

  protected override steerWork(f: FishAgent, _morph: number): [number, number] {
    return this.ballForce(
      this.width / 2,
      this.BASE - 15,
      7.0,
      150 + 110 * this.rate,
      f
    );
  }

  protected override extraLift(_layer: number, x: number): number {
    if (!this.working) return 0;
    const dome = Math.exp(-Math.pow((x - this.width / 2) / 46.0, 2));
    return (
      dome *
      (5.0 + 1.5 * Math.sin(this.workT * 5.0 * this.rate)) *
      this.currentMorph()
    );
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    this.drawBalls(ctx, grow);
    this.drawLines(ctx, grow);
  }
}

// ---------------------------------------------------------------------------
// 2. Real Fish
// ---------------------------------------------------------------------------

export class RealFishVisual extends OceanSchoolVisual {
  public override readonly id: OverlayLookId = "real_fish";

  constructor(host: VisualHost) {
    super(host);
    this.fishCount = 44;
    this.reset();
  }

  protected override steerWork(f: FishAgent, _morph: number): [number, number] {
    const cx = this.width / 2;
    const cy = this.BASE - 13;
    const dx = f.x - cx;
    const dy = (f.y - cy) * 3.0;
    const d = Math.hypot(dx, dy) + 0.01;
    const pull = (40.0 - d) * 3.0;
    const spin = 70 + 50 * this.rate;
    return [
      (dx / d) * pull - (dy / d) * spin,
      ((dy / d) * pull + (dx / d) * spin) / 3.0,
    ];
  }

  private drawFishSchool(ctx: CanvasRenderingContext2D, grow: number): void {
    const voice = this.voice();
    const scale = 1 + 0.3 * voice;

    for (const f of this.fish) {
      const vx = Math.abs(f.vx) > 0.1 ? f.vx : 0.1;
      const angle = Math.atan2(f.vy, vx);
      const r = f.r * scale;
      const len = 2.4 + r * 1.6;
      const wag =
        Math.sin(this.t * (10 + 14 * voice) + f.phase * 5) *
        r *
        (0.45 + 0.3 * voice);

      ctx.save();
      ctx.translate(f.x, f.y);
      ctx.rotate(angle);

      // Teardrop body
      ctx.beginPath();
      ctx.moveTo(len, 0);
      ctx.quadraticCurveTo(0, -r * 0.9, -len * 0.6, 0);
      ctx.quadraticCurveTo(0, r * 0.9, len, 0);
      ctx.closePath();
      ctx.fillStyle = rgbaCss(this.fishColor(f, 240 * grow));
      ctx.fill();

      // Wagging tail
      ctx.beginPath();
      ctx.moveTo(-len * 0.5, 0);
      ctx.lineTo(-len * 1.05, -r * 0.8 + wag);
      ctx.lineTo(-len * 1.05, r * 0.8 + wag);
      ctx.closePath();
      ctx.fillStyle = rgbaCss(this.fishColor(f, 170 * grow));
      ctx.fill();

      ctx.restore();
    }
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    this.drawBands(ctx, grow, this.voice());
    this.drawFishSchool(ctx, grow);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    this.draw(ctx, 1.0);
    const x =
      OVERLAY_EDGE + (this.width - 2 * OVERLAY_EDGE) * ((clock * 0.8) % 1.0);
    ctx.save();
    for (let layer = 0; layer < this.LAYERS; layer++) {
      const shimmer = ctx.createLinearGradient(x - 50, 0, x + 50, 0);
      shimmer.addColorStop(0.0, rgbaCss(this.oceanColor(layer, 0, 1.0)));
      shimmer.addColorStop(0.5, rgbaCss(this.oceanColor(layer, 230 * morph, 1.0)));
      shimmer.addColorStop(1.0, rgbaCss(this.oceanColor(layer, 0, 1.0)));
      this.traceLayerPath(ctx, layer);
      ctx.strokeStyle = shimmer;
      ctx.lineWidth = 2.0;
      ctx.stroke();
    }
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// 3. Deep-Sea Glow
// ---------------------------------------------------------------------------

export class DeepSeaGlowVisual extends OceanSchoolVisual {
  public override readonly id: OverlayLookId = "deep_sea_glow";
  private readonly PING_S = 0.9;

  constructor(host: VisualHost) {
    super(host);
    this.trailLength = 7;
    this.reset();
  }

  protected override fishColor(f: FishAgent, alpha = 255): Rgba {
    const hue = 160 + f.hue * 0.6 + 15 * Math.sin(this.t + f.phase);
    if (this.theme.isDark) {
      return hsvToRgba(hue, 150, 255, alpha);
    }
    return hsvToRgba(hue, 235, 190, alpha);
  }

  protected override steerWork(f: FishAgent, _morph: number): [number, number] {
    const cx = this.width / 2;
    const cy = this.BASE - 15;
    const dx = f.x - cx;
    const dy = (f.y - cy) * 2.0;
    const d = Math.hypot(dx, dy) + 0.01;
    const ring = 6 + 16 * (f.phase / (Math.PI * 2));
    const pull = (ring - d) * 7.0;
    const spin = 120 + 100 * this.rate;
    return [
      (dx / d) * pull - (dy / d) * spin,
      ((dy / d) * pull + (dx / d) * spin) / 2.0,
    ];
  }

  private drawGlowSchool(ctx: CanvasRenderingContext2D, grow: number): void {
    ctx.save();
    ctx.lineCap = "round";
    for (const f of this.fish) {
      const trail = f.trail;
      for (let k = 1; k < trail.length; k++) {
        const share = k / trail.length;
        ctx.beginPath();
        ctx.moveTo(trail[k - 1].x, trail[k - 1].y);
        ctx.lineTo(trail[k].x, trail[k].y);
        ctx.strokeStyle = rgbaCss(this.fishColor(f, 110 * share * grow));
        ctx.lineWidth = Math.max(0.5, f.r * share);
        ctx.stroke();
      }

      const twinkle = 0.65 + 0.35 * Math.sin(this.t * 6 + f.phase * 3);
      ctx.beginPath();
      ctx.arc(f.x, f.y, f.r + 2.5, 0, Math.PI * 2);
      ctx.fillStyle = rgbaCss(this.fishColor(f, 70 * twinkle * grow));
      ctx.fill();

      ctx.beginPath();
      ctx.arc(f.x, f.y, f.r * 0.8, 0, Math.PI * 2);
      ctx.fillStyle = rgbaCss(this.fishColor(f, 255 * twinkle * grow));
      ctx.fill();
    }
    ctx.restore();
  }

  public override draw(ctx: CanvasRenderingContext2D, grow: number): void {
    this.drawGlowSchool(ctx, grow);
    this.drawLines(ctx, grow, 0.6);
  }

  public override drawWork(
    ctx: CanvasRenderingContext2D,
    morph: number,
    clock: number
  ): void {
    const cx = this.width / 2;
    const cy = this.BASE - 15;
    const refFish = this.fish[0];

    if (refFish) {
      ctx.save();
      for (let k = 0; k < 3; k++) {
        const age = ((clock / this.PING_S + k / 3) % 1 + 1) % 1;
        ctx.beginPath();
        ctx.ellipse(cx, cy, 8 + 120 * age, 4 + 28 * age, 0, 0, Math.PI * 2);
        ctx.strokeStyle = rgbaCss(
          this.fishColor(refFish, 170 * Math.pow(1 - age, 2) * morph)
        );
        ctx.lineWidth = 1.2;
        ctx.stroke();
      }
      ctx.restore();
    }

    this.drawGlowSchool(ctx, 1.0);
    this.drawLines(ctx, 1.0, 0.6 - 0.35 * morph);
  }
}
