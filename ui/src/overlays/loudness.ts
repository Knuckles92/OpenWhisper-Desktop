/**
 * Loudness mapping (dBFS -> 0..1), VoiceRibbon (22ms slot step with instant attack,
 * 60ms release, and peak hold), and synthetic sample voice generator for previews.
 *
 * Mirrors:
 * - ui_qt/utils/loudness.py
 * - ui_qt/overlays/live_recording.py (VoiceRibbon)
 * - src/uimath/sample_voice.cpp & sample_voice.json
 */

import {
  OVERLAY_EDGE,
  OVERLAY_FRAME_DT_MAX_S,
  OVERLAY_RISE,
  VOICE_RIBBON_HISTORY_S,
  VOICE_RIBBON_SAMPLES,
  VOICE_RIBBON_SLOT_STEP_S,
  hueColorCss,
  type OverlayTheme,
} from "./types";

/** Levels are RMS fractions of full scale. Desk speech sits around -40 to -15 dBFS. */
export const FLOOR_DB = -60.0;
export const CEILING_DB = -12.0;

/** A level meter's ballistics: instant attack, 60ms exponential release. */
export const RIBBON_RELEASE_S = 0.06;

/** How strongly loudness drives particle emission in live looks. */
export const LIVE_AUDIO_RESPONSE = 2.6;

/**
 * Map an RMS audio level (0..1 fraction of full scale) to a 0..1 perceptual loudness.
 */
export function levelToHeight(level: number): number {
  if (!Number.isFinite(level) || level <= 0) {
    return 0;
  }
  const db = 20.0 * Math.log10(level);
  return Math.max(0, Math.min(1, (db - FLOOR_DB) / (CEILING_DB - FLOOR_DB)));
}

/**
 * Inverse of levelToHeight for synthetic audio feeds that already have a normalized [0..1] loudness.
 */
export function heightToRmsLevel(height: number): number {
  if (height <= 0) return 0;
  const clamped = Math.max(0, Math.min(1, height));
  const db = FLOOR_DB + clamped * (CEILING_DB - FLOOR_DB);
  return Math.pow(10, db / 20);
}

/**
 * The last 2.2 seconds of perceptual loudness (100 slots at 22ms each), newest on the right.
 */
export class VoiceRibbon {
  public loudness = 0;
  /** The meter's reading right now: the live right edge of the ribbon. */
  public shown = 0;
  private peak = 0;
  private slotPeak = 0;
  private historyBuf: number[] = new Array<number>(VOICE_RIBBON_SAMPLES).fill(0);
  private carry = 0;

  constructor() {
    this.reset();
  }

  public reset(): void {
    this.loudness = 0;
    this.shown = 0;
    this.peak = 0;
    this.slotPeak = 0;
    this.historyBuf = new Array<number>(VOICE_RIBBON_SAMPLES).fill(0);
    this.carry = 0;
  }

  /** Resume the 2.2 s meter from the Windows startup surface. */
  public restore(history: readonly number[], level: number): void {
    this.reset();
    const recent = history.slice(-VOICE_RIBBON_SAMPLES);
    const offset = VOICE_RIBBON_SAMPLES - recent.length;
    recent.forEach((value, i) => {
      this.historyBuf[offset + i] = Number.isFinite(value) ? Math.max(0, Math.min(1, value)) : 0;
    });
    this.hearNormalized(level);
    this.shown = this.historyBuf[VOICE_RIBBON_SAMPLES - 1];
  }

  /** Feed a raw RMS level (0..1 of full scale). */
  public hear(level: number): void {
    this.loudness = levelToHeight(level);
    this.peak = Math.max(this.peak, this.loudness);
  }

  /** Feed an already-normalized perceptual loudness (0..1). */
  public hearNormalized(normalized: number): void {
    const clamped = Number.isFinite(normalized) ? Math.max(0, Math.min(1, normalized)) : 0;
    this.loudness = clamped;
    this.peak = Math.max(this.peak, clamped);
  }

  /**
   * Advance the ribbon by dt seconds (clamped to <= 0.1s per ARCHITECTURE.md amendment 17,
   * stepping slots every 22ms).
   */
  public advance(rawDt: number): void {
    const dt = Math.max(0, Math.min(OVERLAY_FRAME_DT_MAX_S, rawDt));
    const target = Math.max(this.peak, this.loudness);
    this.peak = 0;

    if (target >= this.shown) {
      this.shown = target;
    } else {
      this.shown += (target - this.shown) * (1 - Math.exp(-dt / RIBBON_RELEASE_S));
    }

    this.slotPeak = Math.max(this.slotPeak, this.shown);
    this.carry += dt;
    const step = VOICE_RIBBON_SLOT_STEP_S;
    while (this.carry >= step) {
      this.carry -= step;
      this.historyBuf.shift();
      this.historyBuf.push(this.slotPeak);
      this.slotPeak = this.shown;
    }
  }

  /** Copy of the 100-sample loudness history (0..1, oldest first). */
  public get history(): number[] {
    return this.historyBuf.slice();
  }

  /** Direct read-only view for hot render loops. */
  public get rawHistory(): readonly number[] {
    return this.historyBuf;
  }

  /** Interpolated 0..1 height at x across an overlay `width` wide. */
  public heightAt(x: number, width: number): number {
    const span = Math.max(1, width - 2 * OVERLAY_EDGE);
    const f = Math.min(1, Math.max(0, (x - OVERLAY_EDGE) / span));
    const pos = f * (VOICE_RIBBON_SAMPLES - 1);
    const i = Math.floor(pos);
    const j = Math.min(i + 1, VOICE_RIBBON_SAMPLES - 1);
    const a = this.historyBuf[i] ?? 0;
    const b = this.historyBuf[j] ?? 0;
    return a + (b - a) * (pos - i);
  }

  /** Y coordinate of the ribbon's crest at x (used as particle emitter). */
  public crest(x: number, width: number, baseline: number): number {
    return baseline - OVERLAY_RISE * this.heightAt(x, width);
  }

  /** Draw the glowing voice ribbon band & top stroke. */
  public draw(
    ctx: CanvasRenderingContext2D,
    width: number,
    baseline: number,
    hue: number,
    grow: number,
    theme: OverlayTheme
  ): void {
    if (grow <= 0) return;

    const steps = 80;
    const span = Math.max(1, width - 2 * OVERLAY_EDGE);
    const xs: number[] = new Array<number>(steps + 1);
    const ys: number[] = new Array<number>(steps + 1);

    for (let i = 0; i <= steps; i++) {
      const x = OVERLAY_EDGE + (span * i) / steps;
      xs[i] = x;
      ys[i] = baseline - (OVERLAY_RISE * this.heightAt(x, width) + 1.2) * grow;
    }

    const fillGrad = ctx.createLinearGradient(OVERLAY_EDGE, 0, width - OVERLAY_EDGE, 0);
    const edgeGrad = ctx.createLinearGradient(OVERLAY_EDGE, 0, width - OVERLAY_EDGE, 0);
    const stops: ReadonlyArray<[number, number, number]> = [
      [0.0, 0, 0],
      [0.12, 40, 150],
      [0.88, 60, 230],
      [1.0, 0, 0],
    ];
    for (const [stop, fillAlpha, edgeAlpha] of stops) {
      fillGrad.addColorStop(stop, hueColorCss(theme, hue + stop * 60, fillAlpha * grow));
      edgeGrad.addColorStop(stop, hueColorCss(theme, hue + stop * 60, edgeAlpha * grow));
    }

    // Filled glow band
    ctx.save();
    ctx.beginPath();
    ctx.moveTo(xs[0], baseline + 1);
    for (let i = 0; i <= steps; i++) {
      ctx.lineTo(xs[i], ys[i]);
    }
    ctx.lineTo(xs[steps], baseline + 1);
    ctx.closePath();
    ctx.fillStyle = fillGrad;
    ctx.fill();

    // Bright crest stroke
    ctx.beginPath();
    ctx.moveTo(xs[0], ys[0]);
    for (let i = 1; i <= steps; i++) {
      ctx.lineTo(xs[i], ys[i]);
    }
    ctx.strokeStyle = edgeGrad;
    ctx.lineWidth = 1.6;
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.stroke();
    ctx.restore();
  }
}

// ---------------------------------------------------------------------------
// Synthetic sample voice (exact timings from uimath/data/sample_voice.json)
// ---------------------------------------------------------------------------

export interface SampleVoiceWord {
  start: number;
  length: number;
  peak: number;
}

export interface SampleVoiceStage {
  name: "recording" | "processing" | "transcribing" | "done";
  start: number;
}

export const SAMPLE_VOICE_LOOP_S = 9.4;

export const SAMPLE_VOICE_STAGES: readonly SampleVoiceStage[] = [
  { name: "recording", start: 0.0 },
  { name: "processing", start: 4.8 },
  { name: "transcribing", start: 6.6 },
  { name: "done", start: 8.4 },
] as const;

export const SAMPLE_VOICE_WORDS: readonly SampleVoiceWord[] = [
  { start: 0.5, length: 0.18283363, peak: 0.10530751 },
  { start: 0.7461296, length: 0.24870561, peak: 0.11508644 },
  { start: 1.0307328, length: 0.14237024, peak: 0.14049629 },
  { start: 1.2264449, length: 0.18217957, peak: 0.15947738 },
  { start: 1.4809482, length: 0.29056306, peak: 0.09716239 },
  { start: 1.8590274, length: 0.16711096, peak: 0.11618328 },
  { start: 2.9, length: 0.23417262, peak: 0.12895022 },
  { start: 3.2245997, length: 0.15152566, peak: 0.13098763 },
  { start: 3.4593243, length: 0.19422818, peak: 0.04372141 },
  { start: 3.7614499, length: 0.22509484, peak: 0.12625887 },
  { start: 4.0956379, length: 0.26854331, peak: 0.15053184 },
  { start: 4.4297279, length: 0.28416358, peak: 0.09335453 },
] as const;

/**
 * Sample RMS level (0..~0.16) at time `t` seconds into the synthetic voice loop.
 * Matches `sample_voice.cpp::sample_level`.
 */
export function sampleVoiceLevel(t: number, loopSeconds = SAMPLE_VOICE_LOOP_S): number {
  let wrapped = t % loopSeconds;
  if (wrapped < 0) wrapped += loopSeconds;

  let level = 0.0025 + 0.001 * Math.sin(wrapped * 37.0);
  for (const word of SAMPLE_VOICE_WORDS) {
    if (word.start <= wrapped && wrapped <= word.start + word.length) {
      const shape = Math.max(
        0,
        Math.sin((Math.PI * (wrapped - word.start)) / word.length)
      );
      level = Math.max(level, word.peak * Math.pow(shape, 0.7));
    }
  }
  return level;
}

/**
 * Continuous synthetic speech level (never silent for long) for live look cards
 * when pinned to Recording mode.
 */
export function continuousSampleVoiceLevel(t: number): number {
  // Loop the 4.8s speech phrase continuously with a tiny breath gap.
  return sampleVoiceLevel(t, 4.9);
}

export { VOICE_RIBBON_HISTORY_S };
