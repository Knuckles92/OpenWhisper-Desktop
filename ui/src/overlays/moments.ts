/**
 * One-shot transient overlay moments (Done, Enabled, Disabled, Copied, Canceled,
 * Notices, Language Switch, Large-File Splitting) and the Live Recording Label.
 *
 * Mirrors:
 * - ui_qt/overlays/moments.py
 * - ui_qt/overlays/live_recording.py (draw_live_label, format_clock)
 * - ui_qt/overlays/waveform_overlay.py (_draw_language_state, _draw_notice_state, _draw_large_file_splitting_state)
 */

import { Particle, type CollapseDot } from "./particles";
import {
  SeededRng,
  rgbaCss,
  themeToken,
  themeTokenCss,
  type OverlayPaletteToken,
  type OverlayTheme,
  type Point2D,
  type Rect2D,
} from "./types";

export const MOMENT_RADIUS = 13.0;
export const MOMENT_POP_S = 0.24;
export const MOMENT_RING_S = 0.6;
export const MOMENT_GLYPH_DELAY_S = 0.1;
export const MOMENT_GLYPH_S = 0.26;
export const MOMENT_LABEL_DELAY_S = 0.08;
export const MOMENT_LABEL_S = 0.3;
export const MOMENT_GLINT_DELAY_S = 0.25;
export const MOMENT_GLINT_S = 0.8;
export const MOMENT_FADE_S = 0.3;

const LIVE_PULSE_S = 1.4;
const LIVE_DOT_D = 8.0;
const LIVE_GAP = 7.0;

/** The sparkles a finished rewrite gathers in: (xFrac, yFrac, baseSize). */
const SPARKLES: ReadonlyArray<[number, number, number]> = [
  [0.5, 0.42, 11.0],
  [0.37, 0.28, 6.0],
  [0.64, 0.3, 7.5],
  [0.41, 0.58, 5.0],
  [0.61, 0.55, 6.5],
];

/** Small sparkles twinkling beside an AI edit's check: (dx, dy, size, phase). */
const AFTERGLOW: ReadonlyArray<[number, number, number, number]> = [
  [23.0, -11.0, 4.5, 0.0],
  [-22.0, -8.0, 3.5, 2.1],
  [19.0, 11.0, 3.0, 4.2],
];

export type MomentGlyph = "check" | "cross" | "bang" | "clip";

const GLYPHS: Record<MomentGlyph, ReadonlyArray<ReadonlyArray<[number, number]>>> = {
  check: [[[-5.5, 0.3], [-1.8, 4.0], [5.8, -4.4]]],
  cross: [
    [[-4.2, -4.2], [4.2, 4.2]],
    [[4.2, -4.2], [-4.2, 4.2]],
  ],
  bang: [
    [[0.0, -5.2], [0.0, 1.4]],
    [[0.0, 4.9], [0.0, 4.95]],
  ],
  clip: [
    [
      [-2.2, -5.6],
      [-5.0, -5.6],
      [-5.0, 6.4],
      [5.0, 6.4],
      [5.0, -5.6],
      [2.2, -5.6],
    ],
    [
      [-2.6, -7.2],
      [2.6, -7.2],
      [2.6, -4.2],
      [-2.6, -4.2],
      [-2.6, -7.2],
    ],
    [[-2.6, -0.6], [2.6, -0.6]],
    [[-2.6, 2.8], [1.4, 2.8]],
  ],
};

const GLYPH_WIDTH: Record<MomentGlyph, number> = {
  check: 2.6,
  cross: 2.6,
  bang: 2.4,
  clip: 1.5,
};

export type MomentLeadIn = "sparkles" | "converge" | "collapse" | "";

export interface MomentSpec {
  tone: OverlayPaletteToken;
  partner: OverlayPaletteToken;
  glyph: MomentGlyph;
  leadIn: MomentLeadIn;
  popAt: number;
  hues: [[number, number], [number, number]];
  glint: OverlayPaletteToken;
  fall: number;
  afterglow: boolean;
}

export type MomentKind = "done" | "enabled" | "disabled" | "copied";

export const MOMENTS: Record<MomentKind, MomentSpec> = {
  done: {
    tone: "success",
    partner: "purple",
    glyph: "check",
    leadIn: "sparkles",
    popAt: 0.22,
    hues: [
      [130, 150],
      [272, 292],
    ],
    glint: "purple-text",
    fall: 0.0,
    afterglow: true,
  },
  enabled: {
    tone: "success",
    partner: "accent-cyan",
    glyph: "check",
    leadIn: "converge",
    popAt: 0.3,
    hues: [
      [128, 150],
      [182, 198],
    ],
    glint: "success-text",
    fall: 0.0,
    afterglow: false,
  },
  disabled: {
    tone: "danger",
    partner: "warning",
    glyph: "cross",
    leadIn: "",
    popAt: 0.0,
    hues: [
      [0, 10],
      [24, 38],
    ],
    glint: "danger-text",
    fall: 260.0,
    afterglow: false,
  },
  copied: {
    tone: "accent-cyan",
    partner: "accent",
    glyph: "clip",
    leadIn: "converge",
    popAt: 0.3,
    hues: [
      [188, 200],
      [206, 218],
    ],
    glint: "accent-cyan",
    fall: 0.0,
    afterglow: false,
  },
};

export const CANCELED_MOMENT: MomentSpec = {
  tone: "danger",
  partner: "warning",
  glyph: "cross",
  leadIn: "collapse",
  popAt: 0.16,
  hues: [
    [0, 12],
    [18, 40],
  ],
  glint: "danger-text",
  fall: 0.0,
  afterglow: false,
};

// ---------------------------------------------------------------------------
// Easing helpers
// ---------------------------------------------------------------------------

export function phase(now: number, start: number, length: number): number {
  if (length <= 0) return now >= start ? 1 : 0;
  return Math.max(0, Math.min(1, (now - start) / length));
}

export function easeOutCubic(t: number): number {
  const c = Math.max(0, Math.min(1, t));
  return 1 - Math.pow(1 - c, 3);
}

export function easeOutBack(t: number, overshoot = 2.2): number {
  const c = Math.max(0, Math.min(1, t)) - 1;
  return 1 + (overshoot + 1) * c * c * c + overshoot * c * c;
}

export function exitOpacity(now: number, total: number): number {
  return phase(total - now, 0, MOMENT_FADE_S);
}

export function shakeOffset(
  now: number,
  start: number,
  length: number,
  amplitude: number,
  wiggles: number
): number {
  const s = phase(now, start, length);
  if (s <= 0 || s >= 1) return 0;
  return amplitude * Math.sin(s * Math.PI * 2 * wiggles) * (1 - s);
}

// ---------------------------------------------------------------------------
// Rounded-rect Canvas helper
// ---------------------------------------------------------------------------

export function roundedRectPath(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  w: number,
  h: number,
  radius: number
): void {
  const r = Math.max(0, Math.min(radius, w / 2, h / 2));
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.lineTo(x + w - r, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + r);
  ctx.lineTo(x + w, y + h - r);
  ctx.quadraticCurveTo(x + w, y + h, x + w - r, y + h);
  ctx.lineTo(x + r, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - r);
  ctx.lineTo(x, y + r);
  ctx.quadraticCurveTo(x, y, x + r, y);
  ctx.closePath();
}

// ---------------------------------------------------------------------------
// Moment primitives
// ---------------------------------------------------------------------------

export function drawSparkle(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  size: number,
  colorCss: string,
  diagColorCss: string
): void {
  ctx.save();
  ctx.lineCap = "round";
  ctx.strokeStyle = colorCss;
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(cx, cy - size);
  ctx.lineTo(cx, cy + size);
  ctx.moveTo(cx - size, cy);
  ctx.lineTo(cx + size, cy);
  ctx.stroke();

  const diag = size * 0.45;
  ctx.strokeStyle = diagColorCss;
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.moveTo(cx - diag, cy - diag);
  ctx.lineTo(cx + diag, cy + diag);
  ctx.moveTo(cx - diag, cy + diag);
  ctx.lineTo(cx + diag, cy - diag);
  ctx.stroke();
  ctx.restore();
}

export function drawGatheringSparkles(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  center: Point2D,
  now: number,
  length: number,
  theme: OverlayTheme
): void {
  const gather = phase(now, 0, length);
  if (gather >= 1) return;
  const pull = gather * gather;
  const alpha = 255 * (1 - 0.5 * gather);
  const mainCss = themeTokenCss(theme, "purple", alpha);
  const diagCss = themeTokenCss(theme, "purple", alpha * 0.55);

  for (const [xf, yf, size] of SPARKLES) {
    const sx = xf * bounds.width;
    const sy = yf * bounds.height - 4;
    drawSparkle(
      ctx,
      sx + (center.x - sx) * pull,
      sy + (center.y - sy) * pull,
      size * (1 - 0.7 * pull),
      mainCss,
      diagCss
    );
  }
}

export function drawConverging(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  moment: MomentSpec,
  theme: OverlayTheme
): void {
  const gather = phase(now, 0, moment.popAt);
  if (gather >= 1) return;
  const pull = gather * gather;
  const count = 18;
  const alpha = 255 * Math.min(1, now / 0.06);

  ctx.save();
  for (let i = 0; i < count; i++) {
    const reach = 46 + 9 * ((i * 7) % 3);
    const angle = (i / count) * Math.PI * 2 + 1.8 * pull;
    const radius = reach * (1 - pull);
    const tone = i % 2 === 1 ? moment.tone : moment.partner;
    const size = 2.6 * (1 - 0.5 * pull);
    ctx.beginPath();
    ctx.arc(
      center.x + radius * Math.cos(angle),
      center.y + 0.5 * radius * Math.sin(angle),
      size,
      0,
      Math.PI * 2
    );
    ctx.fillStyle = themeTokenCss(theme, tone, alpha);
    ctx.fill();
  }
  ctx.restore();
}

export function drawCollapsing(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  length: number,
  snapshot: readonly CollapseDot[]
): void {
  const pull = Math.pow(phase(now, 0, length), 3);
  if (pull >= 1 || snapshot.length === 0) return;

  ctx.save();
  for (const dot of snapshot) {
    const radius = Math.max(0.4, dot.radius * (1 - 0.8 * pull));
    ctx.beginPath();
    ctx.arc(
      dot.x + (center.x - dot.x) * pull,
      dot.y + (center.y - dot.y) * pull,
      radius,
      0,
      Math.PI * 2
    );
    ctx.fillStyle = rgbaCss(dot.color);
    ctx.fill();
  }
  ctx.restore();
}

export function drawPillFlash(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  now: number,
  start: number,
  tone: OverlayPaletteToken,
  theme: OverlayTheme
): void {
  const flash = phase(now, start, 0.45);
  if (flash <= 0 || flash >= 1) return;
  const fade = Math.pow(1 - flash, 2);

  ctx.save();
  roundedRectPath(
    ctx,
    bounds.x + 0.5,
    bounds.y + 0.5,
    bounds.width - 1,
    bounds.height - 1,
    12
  );
  ctx.fillStyle = themeTokenCss(theme, tone, 70 * fade);
  ctx.fill();

  roundedRectPath(
    ctx,
    bounds.x + 1,
    bounds.y + 1,
    bounds.width - 2,
    bounds.height - 2,
    11.5
  );
  ctx.strokeStyle = themeTokenCss(theme, tone, 240 * fade);
  ctx.lineWidth = 2.2;
  ctx.stroke();
  ctx.restore();
}

export function drawCoreFlash(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  theme: OverlayTheme
): void {
  const core = phase(now, start, 0.18);
  if (core <= 0 || core >= 1) return;
  const radius = 6 + 20 * easeOutCubic(core);
  ctx.save();
  ctx.beginPath();
  ctx.arc(center.x, center.y, radius, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, "warning-text-strong", 230 * (1 - core));
  ctx.fill();
  ctx.restore();
}

export function drawSlamDisc(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  tone: OverlayPaletteToken,
  theme: OverlayTheme
): void {
  const slam = phase(now, start, 0.22);
  if (slam <= 0) return;
  const radius = Math.max(0.5, MOMENT_RADIUS * (1.7 - 0.7 * easeOutBack(slam, 3.0)));
  const settled = phase(now, start + 0.22, 0.4);
  const breathe = 0.5 + 0.5 * Math.sin((now - start) * 2.6);
  const halo = radius + 3 + 2.5 * breathe * settled;

  ctx.save();
  ctx.beginPath();
  ctx.arc(center.x, center.y, halo, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, tone, 40 + 22 * breathe * settled);
  ctx.fill();

  ctx.beginPath();
  ctx.arc(center.x, center.y, radius, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, tone, 255 * Math.min(1, slam * 4));
  ctx.fill();
  ctx.restore();
}

export function drawRings(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  tones: readonly OverlayPaletteToken[],
  theme: OverlayTheme,
  reach = 20.0,
  radius = MOMENT_RADIUS
): void {
  ctx.save();
  for (let i = 0; i < tones.length; i++) {
    const ring = phase(now, start + 0.09 * i, MOMENT_RING_S);
    if (ring > 0 && ring < 1) {
      const fade = Math.pow(1 - ring, 2);
      const r = radius + reach * easeOutCubic(ring);
      ctx.beginPath();
      ctx.arc(center.x, center.y, r, 0, Math.PI * 2);
      ctx.strokeStyle = themeTokenCss(theme, tones[i], 210 * fade);
      ctx.lineWidth = 0.6 + 2.4 * fade;
      ctx.stroke();
    }
  }
  ctx.restore();
}

export function drawEdgeFlash(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  now: number,
  start: number,
  tone: OverlayPaletteToken,
  theme: OverlayTheme
): void {
  const edge = phase(now, start, MOMENT_RING_S);
  if (edge <= 0 || edge >= 1) return;
  ctx.save();
  roundedRectPath(
    ctx,
    bounds.x + 1,
    bounds.y + 1,
    bounds.width - 2,
    bounds.height - 2,
    11.5
  );
  ctx.strokeStyle = themeTokenCss(theme, tone, 170 * Math.pow(1 - edge, 2));
  ctx.lineWidth = 1.6;
  ctx.stroke();
  ctx.restore();
}

export function drawDisc(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  tone: OverlayPaletteToken,
  theme: OverlayTheme,
  radius = MOMENT_RADIUS
): void {
  const pop = phase(now, start, MOMENT_POP_S);
  if (pop <= 0) return;
  const size = Math.max(0.5, radius * easeOutBack(pop));
  const settled = phase(now, start + MOMENT_POP_S, 0.4);
  const breathe = 0.5 + 0.5 * Math.sin((now - start) * 2.6);
  const halo = size + 3 + 2.5 * breathe * settled;

  ctx.save();
  ctx.beginPath();
  ctx.arc(center.x, center.y, halo, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, tone, 28 + 22 * breathe * settled);
  ctx.fill();

  ctx.beginPath();
  ctx.arc(center.x, center.y, size, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, tone, 255);
  ctx.fill();
  ctx.restore();
}

export function drawGlyph(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  glyph: MomentGlyph,
  theme: OverlayTheme
): void {
  const amount = phase(now, start, MOMENT_GLYPH_S);
  if (amount <= 0) return;

  const strokes = GLYPHS[glyph];
  let totalLen = 0;
  for (const stroke of strokes) {
    for (let i = 1; i < stroke.length; i++) {
      totalLen += Math.hypot(
        stroke[i][0] - stroke[i - 1][0],
        stroke[i][1] - stroke[i - 1][1]
      );
    }
  }

  let remaining = easeOutCubic(amount) * totalLen;
  const ink = themeToken(theme, "overlay-bg", 255);

  ctx.save();
  ctx.strokeStyle = rgbaCss(ink);
  ctx.lineWidth = GLYPH_WIDTH[glyph];
  ctx.lineCap = "round";
  ctx.lineJoin = "round";
  ctx.beginPath();

  for (const stroke of strokes) {
    if (remaining <= 0) break;
    ctx.moveTo(center.x + stroke[0][0], center.y + stroke[0][1]);
    for (let i = 1; i < stroke.length; i++) {
      const x0 = center.x + stroke[i - 1][0];
      const y0 = center.y + stroke[i - 1][1];
      const x1 = center.x + stroke[i][0];
      const y1 = center.y + stroke[i][1];
      const segLen = Math.hypot(x1 - x0, y1 - y0);
      const step = Math.min(1, remaining / Math.max(segLen, 1e-6));
      ctx.lineTo(x0 + (x1 - x0) * step, y0 + (y1 - y0) * step);
      remaining -= segLen;
      if (remaining <= 0) break;
    }
  }

  ctx.stroke();
  ctx.restore();
}

export function drawAfterglow(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  now: number,
  start: number,
  theme: OverlayTheme
): void {
  const glow = phase(now, start, 0.3);
  if (glow <= 0) return;

  for (const [dx, dy, size, offset] of AFTERGLOW) {
    const twinkle = 0.5 + 0.5 * Math.sin(now * 3 + offset);
    const alpha = glow * (70 + 150 * twinkle);
    drawSparkle(
      ctx,
      center.x + dx,
      center.y + dy,
      size * (0.6 + 0.4 * twinkle),
      themeTokenCss(theme, "purple", alpha),
      themeTokenCss(theme, "purple", alpha * 0.55)
    );
  }
}

export function elideText(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number
): string {
  if (maxWidth <= 0) return "";
  if (ctx.measureText(text).width <= maxWidth) return text;
  const ellipsis = "…";
  let low = 0;
  let high = text.length;
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (ctx.measureText(text.slice(0, mid) + ellipsis).width <= maxWidth) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  return low > 0 ? text.slice(0, low) + ellipsis : ellipsis;
}

export function drawMomentLabel(
  ctx: CanvasRenderingContext2D,
  rect: Rect2D,
  text: string,
  now: number,
  start: number,
  glint: OverlayPaletteToken,
  theme: OverlayTheme
): void {
  const rise = phase(now, start, MOMENT_LABEL_S);
  if (rise <= 0) return;

  ctx.save();
  ctx.font = '700 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";

  const shown = elideText(ctx, text, rect.width);
  const dy = 6 * (1 - easeOutCubic(rise));
  const alpha = 255 * rise;
  const baseCss = themeTokenCss(theme, "overlay-text", alpha);
  const shimmer = phase(now, start + MOMENT_GLINT_DELAY_S, MOMENT_GLINT_S);

  const cx = rect.x + rect.width / 2;
  const cy = rect.y + rect.height / 2 + dy;

  if (shimmer > 0 && shimmer < 1) {
    const textW = ctx.measureText(shown).width;
    const left = cx - textW / 2;
    const band = 28;
    const x = left - band + (textW + 2 * band) * easeOutCubic(shimmer);
    const grad = ctx.createLinearGradient(x - band, 0, x + band, 0);
    grad.addColorStop(0, baseCss);
    grad.addColorStop(0.5, themeTokenCss(theme, glint, alpha));
    grad.addColorStop(1, baseCss);
    ctx.fillStyle = grad;
  } else {
    ctx.fillStyle = baseCss;
  }

  ctx.fillText(shown, cx, cy);
  ctx.restore();
}

// ---------------------------------------------------------------------------
// Confetti & Cancel bubbles
// ---------------------------------------------------------------------------

export function createConfettiBurst(
  moment: MomentSpec,
  cx: number,
  cy: number,
  count = 40,
  seed = 101
): Particle[] {
  const rng = new SeededRng(seed);
  const particles: Particle[] = [];
  for (let i = 0; i < count; i++) {
    const angle = (i / count) * Math.PI * 2 + rng.uniform(-0.3, 0.3);
    const speed = rng.uniform(170, 280);
    const hueRange = moment.hues[i % 2];
    particles.push(
      new Particle(
        cx + rng.uniform(-3, 3),
        cy + rng.uniform(-3, 3),
        Math.cos(angle) * speed,
        Math.sin(angle) * speed * 0.35,
        rng.uniform(1.6, 3.0),
        rng.uniform(hueRange[0], hueRange[1])
      )
    );
  }
  return particles;
}

export function advanceConfetti(
  particles: Particle[],
  dt: number,
  fall: number
): Particle[] {
  const alive: Particle[] = [];
  for (const p of particles) {
    p.vy += fall * dt;
    p.life -= dt * 0.6;
    if (p.update(dt, 0, 0.92)) {
      alive.push(p);
    }
  }
  return alive;
}

export function drawConfetti(
  ctx: CanvasRenderingContext2D,
  particles: readonly Particle[],
  theme: OverlayTheme
): void {
  ctx.save();
  for (const p of particles) {
    const r = Math.max(0.4, p.size * p.life);
    ctx.beginPath();
    ctx.arc(p.x, p.y, r, 0, Math.PI * 2);
    ctx.fillStyle = rgbaCss(p.fadingColor(theme));
    ctx.fill();
  }
  ctx.restore();
}

export function createBubbleBurst(
  moment: MomentSpec,
  cx: number,
  cy: number,
  count = 72,
  seed = 202
): Particle[] {
  const rng = new SeededRng(seed);
  const particles: Particle[] = [];
  for (let i = 0; i < count; i++) {
    const angle = rng.uniform(0, Math.PI * 2);
    const speed = rng.uniform(190, 360);
    const hueRange = moment.hues[i % 2];
    particles.push(
      new Particle(
        cx,
        cy,
        Math.cos(angle) * speed,
        Math.sin(angle) * speed * 0.6,
        rng.uniform(2.5, 5.0),
        rng.uniform(hueRange[0], hueRange[1])
      )
    );
  }
  return particles;
}

export function advanceBubbles(
  particles: Particle[],
  dt: number,
  rng: SeededRng
): Particle[] {
  const alive: Particle[] = [];
  for (const p of particles) {
    p.vx += rng.uniform(-25, 25) * dt;
    p.vy += rng.uniform(-25, 25) * dt;
    p.life -= dt * 0.35;
    if (p.update(dt, 0, 0.93)) {
      alive.push(p);
    }
  }
  return alive;
}

export function drawBubbles(
  ctx: CanvasRenderingContext2D,
  particles: readonly Particle[],
  theme: OverlayTheme
): void {
  ctx.save();
  for (const p of particles) {
    const c = p.fadingColor(theme);
    const r = Math.max(0.5, p.size * (0.5 + 0.5 * p.life));
    ctx.beginPath();
    ctx.arc(p.x, p.y, r, 0, Math.PI * 2);
    ctx.fillStyle = rgbaCss(c);
    ctx.fill();

    if (p.life > 0.4) {
      ctx.beginPath();
      ctx.arc(p.x, p.y, r + 2, 0, Math.PI * 2);
      ctx.strokeStyle = rgbaCss(c, c.a * 0.45);
      ctx.lineWidth = 1;
      ctx.stroke();
    }
  }
  ctx.restore();
}

// ---------------------------------------------------------------------------
// Complete one-shot Moment & Special State painters
// ---------------------------------------------------------------------------

export function drawMomentChoreography(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  statusRect: Rect2D,
  moment: MomentSpec,
  text: string,
  t: number,
  totalDurationS: number,
  particles: readonly Particle[],
  theme: OverlayTheme
): void {
  const center: Point2D = { x: bounds.width / 2, y: bounds.height / 2 - 5 };
  ctx.save();
  ctx.globalAlpha *= exitOpacity(t, totalDurationS);

  if (moment.leadIn === "sparkles") {
    drawGatheringSparkles(ctx, bounds, center, t, moment.popAt, theme);
  } else if (moment.leadIn === "converge") {
    drawConverging(ctx, center, t, moment, theme);
  }

  drawRings(ctx, center, t, moment.popAt, [moment.partner, moment.tone], theme);
  drawEdgeFlash(ctx, bounds, t, moment.popAt, moment.tone, theme);
  drawConfetti(ctx, particles, theme);
  drawDisc(ctx, center, t, moment.popAt, moment.tone, theme);
  drawGlyph(ctx, center, t, moment.popAt + MOMENT_GLYPH_DELAY_S, moment.glyph, theme);
  if (moment.afterglow) {
    drawAfterglow(ctx, center, t, moment.popAt + MOMENT_POP_S, theme);
  }
  drawMomentLabel(
    ctx,
    statusRect,
    text,
    t,
    moment.popAt + MOMENT_LABEL_DELAY_S,
    moment.glint,
    theme
  );
  ctx.restore();
}

export function drawCanceledChoreography(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  statusRect: Rect2D,
  t: number,
  cancelDurationS: number,
  collapseSnapshot: readonly CollapseDot[],
  bubbles: readonly Particle[],
  theme: OverlayTheme
): void {
  const moment = CANCELED_MOMENT;
  const pop = moment.popAt;
  const home: Point2D = { x: bounds.width / 2, y: bounds.height / 2 - 5 };
  const center: Point2D = {
    x: home.x + shakeOffset(t, pop + 0.12, 0.4, 4.0, 3.5),
    y: home.y,
  };

  ctx.save();
  ctx.globalAlpha *= exitOpacity(t, cancelDurationS);
  drawPillFlash(ctx, bounds, t, pop, moment.tone, theme);
  drawCollapsing(ctx, home, t, pop, collapseSnapshot);
  drawRings(ctx, home, t, pop, [moment.partner, moment.tone, moment.tone], theme, 34.0);
  drawBubbles(ctx, bubbles, theme);
  drawCoreFlash(ctx, home, t, pop, theme);
  drawSlamDisc(ctx, center, t, pop, moment.tone, theme);
  drawGlyph(ctx, center, t, pop + 0.06, moment.glyph, theme);
  drawMomentLabel(ctx, statusRect, "Canceled", t, pop + 0.06, moment.glint, theme);
  ctx.restore();
}

export function drawProblemNotice(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  text: string,
  t: number,
  totalDurationS: number,
  theme: OverlayTheme,
  tone: "warning" | "danger" = "warning"
): void {
  const radius = 11.0;
  const left = 16.0;
  const center: Point2D = {
    x: left + radius + shakeOffset(t, 0.2, 0.36, 2.6, 3),
    y: bounds.height / 2,
  };

  ctx.save();
  ctx.globalAlpha *= exitOpacity(t, totalDurationS);
  drawRings(ctx, center, t, 0, [tone], theme, 12.0, radius);
  drawEdgeFlash(ctx, bounds, t, 0, tone, theme);
  drawDisc(ctx, center, t, 0, tone, theme, radius);
  drawGlyph(ctx, center, t, 0.08, "bang", theme);

  const textLeft = left + 2 * radius + 10;
  const textWidth = Math.max(20, bounds.width - textLeft - 14);
  const enter = phase(t, 0.06, MOMENT_LABEL_S);
  const slideX = -8 * (1 - easeOutCubic(enter));

  ctx.font = '600 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
  ctx.fillStyle = themeTokenCss(theme, "overlay-text", 255 * enter);
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";

  // Wrap up to 2 lines cleanly inside the pill.
  const lines = wrapTextLines(ctx, text, textWidth, 2);
  const lineHeight = 16;
  const startY = bounds.height / 2 - ((lines.length - 1) * lineHeight) / 2;
  for (let i = 0; i < lines.length; i++) {
    ctx.fillText(lines[i], textLeft + slideX, startY + i * lineHeight);
  }
  ctx.restore();
}

export function drawLanguageNotice(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  statusRect: Rect2D,
  shortCode: string,
  fullName: string,
  t: number,
  totalDurationS: number,
  theme: OverlayTheme
): void {
  ctx.save();
  ctx.globalAlpha *= exitOpacity(t, totalDurationS);
  const grow = phase(t, 0, MOMENT_POP_S);
  const scale = 0.6 + 0.4 * easeOutBack(grow);

  ctx.font = '700 15px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
  const fullWidth = Math.max(54, ctx.measureText(shortCode).width + 28);
  const width = fullWidth * scale;
  const height = 30 * scale;
  const x = (bounds.width - width) / 2;
  const y = 30 - height / 2;

  const ring = phase(t, 0.06, MOMENT_RING_S);
  if (ring > 0 && ring < 1) {
    const spread = 12 * easeOutCubic(ring);
    const fade = Math.pow(1 - ring, 2);
    const ox = (bounds.width - fullWidth) / 2 - spread;
    const oy = 15 - spread;
    const ow = fullWidth + 2 * spread;
    const oh = 30 + 2 * spread;
    roundedRectPath(ctx, ox, oy, ow, oh, oh / 2);
    ctx.strokeStyle = themeTokenCss(theme, "accent", 210 * fade);
    ctx.lineWidth = 0.6 + 2.4 * fade;
    ctx.stroke();
  }

  drawEdgeFlash(ctx, bounds, t, 0, "accent", theme);

  roundedRectPath(ctx, x, y, width, height, height / 2);
  ctx.fillStyle = themeTokenCss(theme, "accent", 235 * Math.min(1, grow * 3));
  ctx.fill();

  const fontSize = Math.max(8, 15 * scale);
  ctx.font = `700 ${fontSize.toFixed(1)}px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif`;
  ctx.fillStyle = themeTokenCss(theme, "on-accent", 255 * Math.min(1, grow * 2));
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText(shortCode, bounds.width / 2, 30);

  drawMomentLabel(
    ctx,
    statusRect,
    fullName,
    t,
    MOMENT_LABEL_DELAY_S,
    "accent-soft",
    theme
  );
  ctx.restore();
}

export function drawLargeFileSplitting(
  ctx: CanvasRenderingContext2D,
  bounds: Rect2D,
  baseHeight: number,
  fileSizeMb: number,
  t: number,
  theme: OverlayTheme
): void {
  const cy = baseHeight / 2 - 6;
  const chunks = 5;
  const chunkW = 22;
  const gap = 4;
  const track = chunks * chunkW + (chunks - 1) * gap;
  const left = (bounds.width - track) / 2;
  const cycle = (t % 1.4) / 1.4;
  const eased = cycle * cycle * (3 - 2 * cycle);
  const blade = left - 12 + (track + 24) * eased;

  const cuts: number[] = [];
  const opened: number[] = [];
  for (let i = 0; i < chunks - 1; i++) {
    const cx = left + (i + 1) * chunkW + (i + 0.5) * gap;
    cuts.push(cx);
    opened.push(blade >= cx ? Math.max(0, 1 - (blade - cx) / 50) : 0);
  }

  ctx.save();
  for (let i = 0; i < chunks; i++) {
    let beforeSum = 0;
    let afterSum = 0;
    for (let j = 0; j < opened.length; j++) {
      if (j < i) beforeSum += opened[j];
      else afterSum += opened[j];
    }
    const shift = 2.5 * (beforeSum - afterSum);
    const x = left + i * (chunkW + gap) + shift;
    const passed = blade >= x + chunkW / 2;
    roundedRectPath(ctx, x, cy - 4, chunkW, 8, 4);
    ctx.fillStyle = themeTokenCss(theme, "warning", passed ? 235 : 120);
    ctx.fill();
  }

  for (let i = 0; i < cuts.length; i++) {
    const amount = opened[i];
    if (amount > 0.05) {
      drawSparkle(
        ctx,
        cuts[i],
        cy,
        3 + 4 * amount,
        themeTokenCss(theme, "warning", 255 * amount),
        themeTokenCss(theme, "warning", 140 * amount)
      );
    }
  }

  if (blade > left - 12 && blade < left + track + 12) {
    const reach = Math.min(1, (blade - left + 12) / 14, (left + track + 12 - blade) / 14);
    ctx.strokeStyle = themeTokenCss(theme, "warning-text-strong", 230 * reach);
    ctx.lineWidth = 2;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(blade, cy - 11);
    ctx.lineTo(blade, cy + 11);
    ctx.stroke();
  }

  ctx.font = '700 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
  ctx.fillStyle = themeTokenCss(theme, "warning");
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText(
    `Splitting (${fileSizeMb.toFixed(1)} MB)...`,
    bounds.width / 2,
    bounds.height - 15
  );
  ctx.restore();
}

// ---------------------------------------------------------------------------
// Live Recording Label (`● Recording 0:04`)
// ---------------------------------------------------------------------------

export function formatClock(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const mins = Math.floor(whole / 60);
  const secs = whole % 60;
  return `${mins}:${secs.toString().padStart(2, "0")}`;
}

const CLOCK_FONT = '500 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';

export function wordlessLabelWidth(ctx: CanvasRenderingContext2D, elapsed: number, dot: boolean, clock: boolean) {
  if (!clock) return dot ? LIVE_DOT_D : 0;
  ctx.save();
  ctx.font = CLOCK_FONT;
  const width = ctx.measureText(formatClock(elapsed)).width;
  ctx.restore();
  return (dot ? LIVE_DOT_D + LIVE_GAP : 0) + width;
}

export function drawLiveLabel(
  ctx: CanvasRenderingContext2D,
  rect: Rect2D,
  label: string,
  elapsed: number,
  dotTone: OverlayPaletteToken,
  theme: OverlayTheme,
  options: {
    textTone?: OverlayPaletteToken;
    dot?: boolean;
    text?: boolean;
    clock?: boolean;
  } = {}
): void {
  const {
    textTone = "overlay-text",
    dot = true,
    text = true,
    clock = true,
  } = options;

  ctx.save();
  const boldFont = '700 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
  const clockFont = CLOCK_FONT;

  const clockText = clock ? formatClock(elapsed) : "";
  ctx.font = clockFont;
  const clockW = clock ? ctx.measureText(clockText).width : 0;
  const maxClockW = clock ? ctx.measureText("00:00").width : 0;

  type Part = { kind: "dot" | "text" | "clock"; width: number; content?: string };
  const parts: Part[] = [];

  if (dot) parts.push({ kind: "dot", width: LIVE_DOT_D });
  if (text && label) {
    let reserved = 0;
    if (dot) reserved += LIVE_DOT_D + LIVE_GAP;
    if (clock) reserved += maxClockW + LIVE_GAP;
    ctx.font = boldFont;
    const shown = elideText(ctx, label, Math.max(0, rect.width - reserved));
    parts.push({ kind: "text", width: ctx.measureText(shown).width, content: shown });
  }
  if (clock) parts.push({ kind: "clock", width: clockW, content: clockText });
  if (parts.length === 0) {
    ctx.restore();
    return;
  }

  const totalW =
    parts.reduce((acc, p) => acc + p.width, 0) + LIVE_GAP * (parts.length - 1);
  let x = rect.x + rect.width / 2 - totalW / 2;
  const rise = easeOutCubic(phase(elapsed, 0.06, MOMENT_LABEL_S));
  const cy = rect.y + rect.height / 2 + 6 * (1 - rise);

  ctx.textAlign = "left";
  ctx.textBaseline = "middle";

  for (const part of parts) {
    if (part.kind === "dot") {
      drawLiveDot(
        ctx,
        { x: x + LIVE_DOT_D / 2, y: rect.y + rect.height / 2 },
        elapsed,
        dotTone,
        LIVE_DOT_D,
        theme
      );
    } else if (part.kind === "text") {
      ctx.font = boldFont;
      ctx.fillStyle = themeTokenCss(theme, textTone, 255 * rise);
      ctx.fillText(part.content ?? "", x, cy);
    } else {
      ctx.font = clockFont;
      const alpha = (text ? 150 : 230) * rise;
      ctx.fillStyle = themeTokenCss(theme, textTone, alpha);
      ctx.fillText(part.content ?? "", x, cy);
    }
    x += part.width + LIVE_GAP;
  }

  ctx.restore();
}

function drawLiveDot(
  ctx: CanvasRenderingContext2D,
  center: Point2D,
  elapsed: number,
  tone: OverlayPaletteToken,
  diameter: number,
  theme: OverlayTheme
): void {
  drawRings(ctx, center, elapsed, 0, [tone], theme, 10.0, diameter / 2);
  const pop = phase(elapsed, 0, MOMENT_POP_S);
  if (pop <= 0) return;

  const settle = MOMENT_POP_S + 0.4;
  ctx.save();
  if (elapsed > settle) {
    const pulse = ((elapsed - settle) % LIVE_PULSE_S) / LIVE_PULSE_S;
    const haloR = diameter / 2 + 6 * (1 - Math.pow(1 - pulse, 3));
    ctx.beginPath();
    ctx.arc(center.x, center.y, haloR, 0, Math.PI * 2);
    ctx.fillStyle = themeTokenCss(theme, tone, 110 * (1 - pulse));
    ctx.fill();
  }
  const r = Math.max(0.5, (diameter / 2) * easeOutBack(pop));
  ctx.beginPath();
  ctx.arc(center.x, center.y, r, 0, Math.PI * 2);
  ctx.fillStyle = themeTokenCss(theme, tone, 255);
  ctx.fill();
  ctx.restore();
}

function wrapTextLines(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
  maxLines: number
): string[] {
  const words = text.trim().split(/\s+/).filter(Boolean);
  if (words.length === 0) return [""];

  const lines: string[] = [];
  let current = words[0];

  for (let i = 1; i < words.length; i++) {
    const candidate = `${current} ${words[i]}`;
    if (ctx.measureText(candidate).width <= maxWidth) {
      current = candidate;
    } else {
      lines.push(current);
      current = words[i];
      if (lines.length === maxLines - 1) {
        const rest = [current, ...words.slice(i + 1)].join(" ");
        lines.push(elideText(ctx, rest, maxWidth));
        return lines;
      }
    }
  }
  lines.push(elideText(ctx, current, maxWidth));
  return lines;
}
