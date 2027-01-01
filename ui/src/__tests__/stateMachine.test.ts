import type { OverlayStateEvent } from "../lib/ipc";
import { describe, expect, it } from "vitest";
import {
  CANCEL_DURATION_S,
  CAPTION_DURATION_S,
  DEFAULT_MOMENT_DURATION_S,
  FADE_OUT_S,
  LANGUAGE_FLASH_S,
  OverlayStateMachine,
} from "../overlays/stateMachine";
import { OVERLAY_FRAME_DT_MAX_S } from "../overlays/types";

describe("overlays/stateMachine.ts", () => {
  it("starts Hidden and transitions across listening, processing, and cleanup states", () => {
    const transitions: Array<[string, string]> = [];
    const machine = new OverlayStateMachine({
      callbacks: {
        onStateChange: (next, prev) => transitions.push([prev, next]),
      },
    });

    expect(machine.state).toBe("Hidden");
    expect(machine.isVisible).toBe(false);

    machine.transition("Recording");
    expect(machine.state).toBe("Recording");
    expect(machine.isVisible).toBe(true);
    expect(machine.isListening).toBe(true);

    machine.transition("Processing", { processingStage: "processing" });
    expect(machine.state).toBe("Processing");
    expect(machine.processingStage).toBe("processing");

    machine.setProcessingStage("transcribing");
    expect(machine.processingStage).toBe("transcribing");

    machine.transition("CleaningUp", { cleaningLabel: "Polishing..." });
    expect(machine.state).toBe("CleaningUp");
    expect(machine.cleaningLabel).toBe("Polishing...");

    expect(transitions).toEqual([
      ["Hidden", "Recording"],
      ["Recording", "Processing"],
      ["Processing", "CleaningUp"],
    ]);
  });

  it("clamps large frame delta dt to <= OVERLAY_FRAME_DT_MAX_S (0.1s)", () => {
    const machine = new OverlayStateMachine();
    machine.transition("Recording");
    machine.tick(5.0); // huge wall-clock jump should clamp to 0.1s
    expect(machine.animationTime).toBeCloseTo(OVERLAY_FRAME_DT_MAX_S, 6);
    expect(machine.listenElapsed).toBeCloseTo(OVERLAY_FRAME_DT_MAX_S, 6);
  });

  it("shows a waveform on the first frame and settles within 200 ms", () => {
    const machine = new OverlayStateMachine();
    machine.transition("Recording");
    const initial = machine.listeningGrowth;
    expect(initial).toBeGreaterThan(0);
    machine.tick(1 / 30);
    expect(machine.listeningGrowth).toBeGreaterThan(initial);
    machine.tick(0.08);
    expect(machine.listeningGrowth).toBeLessThan(1);
    machine.tick(0.08);
    expect(machine.listeningGrowth).toBe(1);
    machine.transition("Processing");
    machine.transition("Recording");
    expect(machine.listeningGrowth).toBe(initial);
  });

  it("eases Processing workRate toward 1.7 when transcribing", () => {
    const machine = new OverlayStateMachine();
    machine.transition("Processing", { processingStage: "transcribing" });
    expect(machine.workRate).toBe(1.0);
    for (let i = 0; i < 20; i++) {
      machine.tick(0.05);
    }
    expect(machine.workRate).toBeGreaterThan(1.6);
    expect(machine.workRate).toBeLessThanOrEqual(1.7);
  });

  it("fades out gracefully over 0.25s from Processing/CleaningUp and hides immediately from Recording", () => {
    let autoHideCount = 0;
    const machine = new OverlayStateMachine({
      callbacks: {
        onAutoHide: () => {
          autoHideCount += 1;
        },
      },
    });

    // Recording hides immediately
    machine.transition("Recording");
    machine.requestHide(false);
    expect(machine.state).toBe("Hidden");
    expect(autoHideCount).toBe(1);

    // Processing fades out over FADE_OUT_S
    machine.transition("Processing");
    machine.requestHide(false);
    expect(machine.isFadingOut).toBe(true);
    expect(machine.state).toBe("Processing");

    machine.tick(FADE_OUT_S * 0.4);
    expect(machine.fadeOpacity).toBeGreaterThan(0);
    expect(machine.fadeOpacity).toBeLessThan(1);

    // Tick remaining fade duration (clamped at 0.1s per tick)
    for (let i = 0; i < 5; i++) {
      machine.tick(0.08);
    }
    expect(machine.state).toBe("Hidden");
    expect(machine.isFadingOut).toBe(false);
    expect(autoHideCount).toBe(2);
  });

  it("auto-hides transient moments (MomentCopied & MomentCanceled) after their duration", () => {
    const machine = new OverlayStateMachine();

    machine.transition("MomentCopied");
    const copiedTicks = Math.ceil(DEFAULT_MOMENT_DURATION_S / 0.1) + 2;
    for (let i = 0; i < copiedTicks; i++) {
      machine.tick(0.1);
    }
    expect(machine.state).toBe("Hidden");

    machine.transition("Recording");
    machine.transition("MomentCanceled");
    const cancelTicks = Math.ceil(CANCEL_DURATION_S / 0.1) + 2;
    for (let i = 0; i < cancelTicks; i++) {
      machine.tick(0.1);
    }
    expect(machine.state).toBe("Hidden");
  });

  it("restarts shortcut feedback and follows Python's hold times", () => {
    for (const state of ["MomentEnabled", "MomentDisabled", "MomentLanguage", "MomentCopied", "MomentCanceled"] as const) {
      const m = new OverlayStateMachine();
      m.transition(state);
      for (let i = 0; i < 9; i++) m.tick(0.1);
      m.transition(state);
      const ticks = state === "MomentCanceled" ? 12 : 15;
      for (let i = 0; i < ticks - 1; i++) m.tick(0.1);
      expect(m.state).toBe(state);
      m.tick(0.1);
      m.tick(0.01);
      expect(m.state).toBe("Hidden");
    }
  });

  it("counts a Unicode character once in the notice duration", () => {
    const m = new OverlayStateMachine();
    m.transition("MomentNotice", {noticeText: "🎙"});
    for (let i = 0; i < 25; i++) m.tick(0.1);
    expect(m.state).toBe("MomentNotice");
    m.tick(0.03);
    expect(m.state).toBe("Hidden");
  });

  it("restarts the listening clock when a command replaces fading work", () => {
    const m = new OverlayStateMachine();
    m.transition("Recording");
    m.tick(0.08);
    m.transition("Processing");
    m.transition("CleaningUp", {cleaningLabel:"Rewriting..."});
    m.requestHide();
    m.tick(0.1);
    m.transition("CommandMode");
    expect(m.listenElapsed).toBe(0);
    expect(m.fadeOpacity).toBe(1);
    for (let i = 0; i < 5; i++) m.tick(0.1);
    expect(m.state).toBe("CommandMode");
  });

  it("expires captions after CAPTION_DURATION_S and decays language flash", () => {
    const machine = new OverlayStateMachine();
    machine.transition("Recording");
    machine.showCaption("Mic muted");
    machine.triggerLanguageFlash();
    expect(machine.captionText).toBe("Mic muted");
    expect(machine.languageFlash).toBeCloseTo(1.0, 5);

    for (let i = 0; i < Math.ceil(LANGUAGE_FLASH_S / 0.1) + 1; i++) {
      machine.tick(0.1);
    }
    expect(machine.languageFlash).toBe(0);
    expect(machine.captionText).toBe("Mic muted");

    for (let i = 0; i < Math.ceil(CAPTION_DURATION_S / 0.1) + 1; i++) {
      machine.tick(0.1);
    }
    expect(machine.captionText).toBe("");
  });

  it("switches looks cleanly and updates ribbon via pushAudioLevel / pushNormalizedLevel", () => {
    const machine = new OverlayStateMachine({ look: "classic" });
    expect(machine.look).toBe("classic");
    machine.setLook("deep_sea_glow");
    expect(machine.look).toBe("deep_sea_glow");

    machine.transition("Recording");
    machine.pushNormalizedLevel(0.8);
    machine.tick(0.05);
    expect(machine.ribbon.shown).toBeGreaterThan(0.5);
    expect(machine.getSnapshot().look).toBe("deep_sea_glow");

    machine.setLook("nonexistent_look");
    expect(machine.look).toBe("bars");
  });
});

describe("Windows recording animation handoff", () => {
  const waves = () => Array.from({ length: 5 }, () => Array(48).fill(1));
  const startup: NonNullable<OverlayStateEvent["startup"]> = {
    elapsedMs: 4567, level: 0.8, history: [0.2, 0.5, 0.8], preview: null,
    motion: {
      amplitude: 0.6, phase: 2.4, ripples: [4.4], rng: 11,
      particles: [{ x: 144, y: 28, vx: 2, vy: 1, hue: 155, life: 0.7, r: 2 }],
      glasses: {
        levels: Array(9).fill(8), velocity: Array(9).fill(1), carry: 0.12,
        bubbles: [{ x: 25, y: 49, lane: 0, r: 1.4, speed: 14 }],
        splashes: [[23, 34, 4.5]],
      },
      school: {
        time: 4.54, level: 0.8, lift: waves(), speed: waves(),
        fish: Array.from({ length: 56 }, (_, i) => ({
          x: 20 + i * 3, y: 38, vx: 4, vy: 2, r: 2, hue: 70,
          phase: 3, trail: [[20, 37] as [number, number]],
        })),
      },
    },
  };

  it.each([
    ["pulse", { ripples: [4.4], lastRipple: 4.4, time: 4.567 }],
    ["aurora", { phase: 2.4, amplitude: 0.6 }],
    ["fizz", {
      h: Array(9).fill(8), v: Array(9).fill(1), t: 4.567, carry: 0.12,
      bubbles: [{ x: 25, y: 49, vy: -14 }], splashes: [{ x: 23, y: 34, start: 4.5 }],
    }],
    ["deep_sea_glow", {
      t: 4.54, level: 0.8, u: waves(), uv: waves(),
      fish: expect.arrayContaining([expect.objectContaining({ x: 20, trail: [{ x: 20, y: 37 }] })]),
    }],
  ] as const)("continues %s without restarting the clock or sharing mutable state", (look, expected) => {
    const original = JSON.stringify(startup);
    const m = new OverlayStateMachine({ look });
    m.transition("Recording");
    m.resumeRecording(startup);
    expect(m.listenElapsed).toBeCloseTo(4.567);
    expect(m.animationTime).toBeCloseTo(4.567);
    expect(m.ribbon.shown).toBe(0.8);
    expect(m.particles.hue()).toBeCloseTo(4.567 * 50);
    expect(m.particles.particles[0]).toMatchObject({ x: 144, life: 0.7, colorHue: 155, size: 2 });
    expect(m.visual).toMatchObject(expected);
    m.tick(1 / 30);
    expect(m.listenElapsed).toBeCloseTo(4.567 + 1 / 30);
    expect(JSON.stringify(startup)).toBe(original);
  });

  it("continues the school and work clock from a native transcription", () => {
    const m = new OverlayStateMachine({ look: "deep_sea_glow" });
    m.transition("Processing", { processingStage: "transcribing" });
    const feedback = { elapsed: 0.13, workRate: 1.31, workElapsed: 0.9, workClock: 1.1, fromLabel: "Processing..." };
    m.resumeFeedback({ ...startup, feedback });
    expect(m.visual).toMatchObject({ working: true, workT: 0.9, rate: 1.31, t: 4.54 });
    expect(m.animationTime).toBeCloseTo(0.13);
    expect(m.ribbon.shown).toBeCloseTo(0.8);
    m.tick(1 / 30);
    expect(m.workRate).toBeGreaterThan(1.31);
    expect(m.workClock).toBeGreaterThan(1.1);
    m.transition("CleaningUp", { processingStage: "processing" });
    expect(m).toMatchObject({ labelFrom: "Transcribing..." });
    m.transition("Recording");
    m.resumeFeedback({ ...startup, feedback });
    expect(m.animationTime).toBe(0);
  });

  it("resumes cancellation at its actual age", () => {
    const m = new OverlayStateMachine({ look: "classic" });
    m.transition("MomentCanceled");
    const feedback = { elapsed: 1.15, workRate: 1, workElapsed: 0, workClock: 0, fromLabel: "" };
    m.resumeFeedback({ ...startup, feedback });
    expect(m.cancelProgress).toBeGreaterThan(0.9);
    m.tick(0.08);
    expect(m.isVisible).toBe(false);
  });

  it("accepts a meter-only snapshot and ignores late updates after recording", () => {
    const m = new OverlayStateMachine({ look: "bars" });
    m.resumeRecording(startup);
    expect(m.listenElapsed).toBe(0);
    m.transition("CommandMode");
    m.resumeRecording({ ...startup, motion: undefined });
    expect(m.ribbon.shown).toBe(0.8);
    expect(m.particles.particles).toHaveLength(0);
    m.transition("Processing");
    m.resumeRecording(startup);
    expect(m.animationTime).toBe(0);
    expect(m.particles.particles).toHaveLength(0);
  });
});
