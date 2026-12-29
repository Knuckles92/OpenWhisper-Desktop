import { describe, expect, it } from "vitest";
import {
  CEILING_DB,
  FLOOR_DB,
  SAMPLE_VOICE_LOOP_S,
  VoiceRibbon,
  continuousSampleVoiceLevel,
  heightToRmsLevel,
  levelToHeight,
  sampleVoiceLevel,
} from "../overlays/loudness";
import { VOICE_RIBBON_SAMPLES, VOICE_RIBBON_SLOT_STEP_S } from "../overlays/types";

describe("overlays/loudness.ts", () => {
  it("maps RMS levels to [0..1] perceptual loudness with -60..-12 dBFS floor/ceiling", () => {
    expect(levelToHeight(0)).toBe(0);
    expect(levelToHeight(-0.5)).toBe(0);
    expect(levelToHeight(Number.NaN)).toBe(0);

    const floorRms = Math.pow(10, FLOOR_DB / 20);
    const ceilingRms = Math.pow(10, CEILING_DB / 20);
    expect(levelToHeight(floorRms)).toBeCloseTo(0, 5);
    expect(levelToHeight(ceilingRms)).toBeCloseTo(1, 5);
    expect(levelToHeight(1.0)).toBe(1);
  });

  it("round-trips levelToHeight and heightToRmsLevel across (0..1]", () => {
    for (const h of [0.1, 0.25, 0.5, 0.75, 1.0]) {
      const rms = heightToRmsLevel(h);
      expect(levelToHeight(rms)).toBeCloseTo(h, 5);
    }
    expect(heightToRmsLevel(0)).toBe(0);
    expect(heightToRmsLevel(-0.2)).toBe(0);
  });

  it("resumes native startup history without remapping levels or leaking the prior clip", () => {
    const ribbon = new VoiceRibbon();
    ribbon.restore([0.3, 0.9, 0.7], 0.5);
    expect(ribbon.rawHistory.slice(-3)).toEqual([0.3, 0.9, 0.7]);
    expect(ribbon.shown).toBe(0.7);
    expect(ribbon.loudness).toBe(0.5);
    ribbon.restore([0.2], 0.2);
    expect(ribbon.rawHistory.slice(-3)).toEqual([0, 0, 0.2]);
  });

  it("advances VoiceRibbon with instant attack, 60ms release, and 22ms slot stepping", () => {
    const ribbon = new VoiceRibbon();
    expect(ribbon.history).toHaveLength(VOICE_RIBBON_SAMPLES);
    expect(ribbon.shown).toBe(0);

    // Instant attack on loud peak
    ribbon.hearNormalized(0.9);
    ribbon.advance(VOICE_RIBBON_SLOT_STEP_S);
    expect(ribbon.shown).toBeCloseTo(0.9, 5);
    expect(ribbon.history[VOICE_RIBBON_SAMPLES - 1]).toBeCloseTo(0.9, 5);

    // Release decays smoothly on silence
    ribbon.hearNormalized(0);
    ribbon.advance(0.06); // one release time constant -> ~1/e of 0.9
    expect(ribbon.shown).toBeCloseTo(0.9 * Math.exp(-1), 2);
    expect(ribbon.shown).toBeGreaterThan(0.2);
    expect(ribbon.shown).toBeLessThan(0.5);

    // Height interpolation & crest calculation
    const rightEdgeH = ribbon.heightAt(290, 300);
    expect(rightEdgeH).toBeGreaterThan(0);
    expect(ribbon.crest(290, 300, 60)).toBeLessThan(60);

    ribbon.reset();
    expect(ribbon.shown).toBe(0);
    expect(ribbon.history.every((v) => v === 0)).toBe(true);
  });

  it("generates bounded periodic synthetic voice levels", () => {
    const atWord = sampleVoiceLevel(0.58);
    expect(atWord).toBeGreaterThan(0.05);
    expect(atWord).toBeLessThan(0.25);

    // Periodic wrapping & negative time support
    expect(sampleVoiceLevel(0.58 + SAMPLE_VOICE_LOOP_S)).toBeCloseTo(atWord, 5);
    expect(sampleVoiceLevel(-0.5)).toBeGreaterThanOrEqual(0);
    expect(continuousSampleVoiceLevel(1.3)).toBeGreaterThan(0);
  });
});
