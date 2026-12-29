/**
 * OpenWhisper overlay state machine & frame driver.
 *
 * States:
 *   Hidden, Recording, RecordingPreview, Processing, CleaningUp, Streaming,
 *   Walkthrough, WalkthroughPaused, MomentEnabled, MomentDisabled, MomentCopied, MomentCanceled, MomentNotice,
 *   MomentLanguage, MomentLargeFileSplit, Error, CommandMode
 *
 * Enforces:
 *   - Frame delta clamping to <= 0.1s (ARCHITECTURE.md amendment 17)
 *   - 22ms VoiceRibbon slot stepping (HISTORY_S = 2.2s / 100 samples)
 *   - Smooth Processing -> Transcribing work-rate easing (1.0 -> 1.7 over 0.3s)
 *   - CleaningUp handoff fade (0.45s) & label crossfade (0.28s)
 *   - Graceful fade-out (0.25s) when hiding from Processing / CleaningUp
 *
 * Mirrors: ui_qt/overlays/waveform_overlay.py & services/runtime/overlay_state.py
 */

import type { OverlayStateEvent } from "../lib/ipc";
import { LIVE_AUDIO_RESPONSE, VoiceRibbon } from "./loudness";
import { createOverlayVisual, type OverlayVisual, type VisualHost } from "./looks";
import {
  CANCELED_MOMENT,
  MOMENTS,
  advanceBubbles,
  advanceConfetti,
  createBubbleBurst,
  createConfettiBurst,
  drawCanceledChoreography,
  drawEdgeFlash,
  drawLanguageNotice,
  drawLargeFileSplitting,
  drawLiveLabel,
  wordlessLabelWidth,
  drawMomentChoreography,
  drawMomentLabel,
  drawProblemNotice,
  easeOutCubic,
  elideText,
  phase,
  type MomentKind,
  type MomentSpec,
} from "./moments";
import {
  computeSmallLookTransform,
  type ParkingState,
  createParkingState,
} from "./overlayPosition";
import {
  Particle,
  ParticleStyle,
  type CollapseDot,
  type ParticleSimulationState,
} from "./particles";
import { drawTidyLines } from "./tidyLines";
import {
  DEFAULT_OVERLAY_LOOK,
  FADING_STATES,
  LISTENING_STATES,
  OVERLAY_BASE_HEIGHT,
  OVERLAY_CENTER_Y,
  OVERLAY_FRAME_DT_MAX_S,
  OVERLAY_HEADER_LOOK_MIN_WIDTH,
  OVERLAY_MORPH_S,
  OVERLAY_WIDTH,
  PREVIEW_TEXT_STATES,
  SeededRng,
  TRANSIENT_STATES,
  WORK_STATES,
  normalizeOverlayLook,
  resolveOverlayTheme,
  smoothstep,
  themeTokenCss,
  type OverlayLabelParts,
  type OverlayLookId,
  type OverlayPaletteToken,
  type OverlayState,
  type OverlayTheme,
  type Rect2D,
} from "./types";

export const CAPTION_DURATION_S = 2.5;
export const NOTICE_EXTRA_S_PER_CHAR = 0.025;
export const DEFAULT_MOMENT_DURATION_S = 1.5;
export const CANCEL_DURATION_S = 1.2;
export const WORK_EASE_S = 0.3;
export const LABEL_CROSSFADE_S = 0.28;
export const FADE_OUT_S = 0.25;
export const HANDOFF_S = 0.45;
export const LANGUAGE_FLASH_S = 0.6;

export type ProcessingStage = "processing" | "transcribing";

export interface OverlayStateMachineSnapshot {
  state: OverlayState;
  look: OverlayLookId;
  processingStage: ProcessingStage;
  processingLabel: string;
  cleaningLabel: string;
  noticeText: string;
  noticeDone: boolean;
  momentKind: MomentKind | null;
  errorMessage: string;
  languageCode: string;
  languageName: string;
  largeFileSizeMb: number;
  captionText: string;
  handsFree: boolean;
  recordingDestination: string;
  isFadingOut: boolean;
  elapsedListeningS: number;
  animationTimeS: number;
}

export interface OverlayMachineCallbacks {
  onStateChange?: (next: OverlayState, prev: OverlayState) => void;
  onAutoHide?: () => void;
}

export class OverlayStateMachine implements VisualHost {
  public readonly ribbon = new VoiceRibbon();
  public readonly particles: ParticleStyle;
  public overlayWidth: number;
  public baseHeight: number;
  public theme: OverlayTheme;

  public state: OverlayState = "Hidden";
  public look: OverlayLookId = DEFAULT_OVERLAY_LOOK;
  public visual: OverlayVisual;
  public labelParts: OverlayLabelParts = { dot: true, text: true, clock: true };
  public parking: ParkingState = createParkingState();

  public processingStage: ProcessingStage = "processing";
  public processingLabel = "";
  public cleaningLabel = "Cleaning up...";
  public noticeText = "";
  public noticeDone = false;
  public momentKind: MomentKind | null = null;
  public errorMessage = "Overlay error";
  public languageCode = "EN";
  public languageName = "English";
  public largeFileSizeMb = 0;
  public handsFree = false;
  public recordingDestination = "";
  public captionText = "";

  // Animation & timing clocks (all driven deterministically by tick(dt))
  public animationTime = 0;
  public listenElapsed = 0;
  public workElapsed = 0;
  public workRate = 1.0;
  public workClock = 0;
  public cancelProgress = 0;

  private labelFrom = "";
  private labelChangedAt = 0;
  private fadingElapsed: number | null = null;
  private captionElapsed = 0;
  private languageFlashRemaining = 0;
  private transientDurationS = DEFAULT_MOMENT_DURATION_S;
  private paintFailureLogged = false;
  private burstFired = false;
  private burstCounter = 1;
  private momentParticles: Particle[] = [];
  private collapseSnapshot: CollapseDot[] = [];
  private bubbleRng = new SeededRng(303);
  private defaultEmissionRate: number;
  private legacyAudioResponse: number;
  private callbacks: OverlayMachineCallbacks;

  constructor(options?: {
    width?: number;
    baseHeight?: number;
    look?: OverlayLookId | string;
    theme?: OverlayTheme;
    callbacks?: OverlayMachineCallbacks;
  }) {
    this.overlayWidth = options?.width ?? OVERLAY_WIDTH;
    this.baseHeight = options?.baseHeight ?? OVERLAY_BASE_HEIGHT;
    this.theme = options?.theme ?? resolveOverlayTheme(true, "blue");
    this.callbacks = options?.callbacks ?? {};

    this.particles = new ParticleStyle(this.overlayWidth, this.baseHeight);
    this.defaultEmissionRate = this.particles.config.emissionRate;
    this.legacyAudioResponse = this.particles.config.audioResponse;

    this.look = normalizeOverlayLook(options?.look);
    this.visual = createOverlayVisual(this.look, this);
    this.syncParticleConfig();
  }

  public setTheme(theme: OverlayTheme): void {
    this.theme = theme;
  }

  public setLook(look: OverlayLookId | string): void {
    const normalized = normalizeOverlayLook(look);
    if (normalized === this.look && this.visual) return;
    this.look = normalized;
    this.visual = createOverlayVisual(normalized, this);
    this.syncParticleConfig();
  }

  public setLabelParts(parts: Partial<OverlayLabelParts>): void {
    this.labelParts = { ...this.labelParts, ...parts };
  }

  private syncParticleConfig(): void {
    const isClassic = this.look === "classic";
    this.particles.emitter = isClassic ? null : this.visual.emitter();
    this.particles.config.audioResponse = isClassic
      ? this.legacyAudioResponse
      : LIVE_AUDIO_RESPONSE;
    this.particles.config.emissionRate =
      this.visual.emissionRate ?? this.defaultEmissionRate;
  }

  public resumeRecording(startup: NonNullable<OverlayStateEvent["startup"]>): void {
    if (!this.isListening || startup.feedback) return;
    this.listenElapsed = this.animationTime = this.resumeMotion(startup);
  }

  public resumeFeedback(startup: NonNullable<OverlayStateEvent["startup"]>): void {
    const f = startup.feedback;
    if (!f || this.state === "Hidden" || this.isListening) return;
    this.resumeMotion(startup);
    this.animationTime = f.elapsed;
    this.labelFrom = f.fromLabel;
    this.labelChangedAt = 0;
    this.workElapsed = f.workElapsed;
    this.workClock = f.workClock;
    this.workRate = f.workRate;
    if (this.state === "Processing" || this.state === "CleaningUp") {
      this.visual.resumeWork(f.workElapsed, f.workRate);
    } else if (this.state === "MomentCanceled") {
      this.collapseSnapshot = this.particles.snapshotForCollapse(this.theme);
      this.cancelProgress = Math.min(1, f.elapsed / CANCEL_DURATION_S);
    }
  }

  private resumeMotion(startup: NonNullable<OverlayStateEvent["startup"]>): number {
    const elapsed = Math.max(0, startup.elapsedMs / 1000);
    this.particles.animationTime = elapsed;
    this.ribbon.restore(startup.history, startup.level);
    const motion = startup.motion;
    if (!motion) return elapsed;
    this.particles.particles = motion.particles.map(p => {
      const particle = new Particle(p.x, p.y, p.vx, p.vy, p.r, p.hue);
      particle.life = p.life;
      return particle;
    });
    this.visual.resume(motion, elapsed);
    return elapsed;
  }

  public get isVisible(): boolean {
    return this.state !== "Hidden";
  }

  public get isListening(): boolean {
    return LISTENING_STATES.has(this.state);
  }

  public get isPreviewTextState(): boolean {
    return PREVIEW_TEXT_STATES.has(this.state);
  }

  public get isFadingOut(): boolean {
    return this.fadingElapsed !== null;
  }

  public get fadeOpacity(): number {
    if (this.fadingElapsed === null) return 1;
    return Math.max(0, 1 - this.fadingElapsed / FADE_OUT_S);
  }

  public get languageFlash(): number {
    if (this.languageFlashRemaining <= 0) return 0;
    return Math.max(0, Math.min(1, this.languageFlashRemaining / LANGUAGE_FLASH_S));
  }

  public triggerLanguageFlash(): void {
    this.languageFlashRemaining = LANGUAGE_FLASH_S;
  }

  /** Feed live microphone RMS audio level(s) in [0..1]. */
  public pushAudioLevel(level: number): void {
    const clamped = Number.isFinite(level) ? Math.max(0, Math.min(1, level)) : 0;
    if (this.look === "classic") {
      this.particles.updateAudioLevels(new Array<number>(20).fill(clamped));
      this.ribbon.hear(clamped);
    } else {
      this.ribbon.hear(clamped);
      this.particles.updateAudioLevels(new Array<number>(20).fill(this.ribbon.loudness));
    }
  }

  /** Feed an already-perceptual loudness in [0..1] (e.g. from UI sliders or Web Audio). */
  public pushNormalizedLevel(level: number): void {
    const clamped = Number.isFinite(level) ? Math.max(0, Math.min(1, level)) : 0;
    this.ribbon.hearNormalized(clamped);
    this.particles.updateAudioLevels(new Array<number>(20).fill(clamped));
  }

  /** Transition to any of the overlay states. */
  public transition(
    next: OverlayState,
    payload?: {
      processingStage?: ProcessingStage;
      processingLabel?: string;
      cleaningLabel?: string;
      noticeText?: string;
      noticeDone?: boolean;
      momentKind?: MomentKind;
      errorMessage?: string;
      languageCode?: string;
      languageName?: string;
      largeFileSizeMb?: number;
    }
  ): void {
    // Cancel any active fade-out when something new arrives.
    if (this.fadingElapsed !== null && next !== "Hidden") {
      this.fadingElapsed = null;
    }

    const previousLabel = this.currentWorkLabel();
    if (payload) {
      if (payload.processingStage !== undefined) {
        if (
          this.state === "Processing" &&
          next === "Processing" &&
          payload.processingStage !== this.processingStage
        ) {
          this.labelFrom = previousLabel;
          this.labelChangedAt = this.animationTime;
        }
        this.processingStage = payload.processingStage;
      }
      if (payload.processingLabel !== undefined) {
        this.processingLabel = payload.processingLabel;
      }
      if (payload.cleaningLabel !== undefined) {
        this.cleaningLabel = payload.cleaningLabel;
      }
      if (payload.noticeText !== undefined) {
        this.noticeText = payload.noticeText;
      }
      if (payload.noticeDone !== undefined) {
        this.noticeDone = payload.noticeDone;
      }
      if (payload.momentKind !== undefined) {
        this.momentKind = payload.momentKind;
      }
      if (payload.errorMessage !== undefined) {
        this.errorMessage = payload.errorMessage;
      }
      if (payload.languageCode !== undefined) {
        this.languageCode = payload.languageCode;
      }
      if (payload.languageName !== undefined) {
        this.languageName = payload.languageName;
      }
      if (payload.largeFileSizeMb !== undefined) {
        this.largeFileSizeMb = payload.largeFileSizeMb;
      }
    }

    if (next === "Hidden") {
      this.requestHide(false);
      return;
    }

    const prev = this.state;
    const wasListening = LISTENING_STATES.has(prev);

    if (next === prev) {
      // Allow replaying transient moments or updating processing stage in place.
      if (TRANSIENT_STATES.has(next) || next === "MomentCanceled") {
        this.restartStateClocks(next);
      }
      return;
    }

    if (WORK_STATES.has(next)) {
      this.beginWorkStage(prev);
    } else if (next === "CleaningUp") {
      this.labelFrom = WORK_STATES.has(prev) && this.cleaningLabel !== "Rewriting..." ? previousLabel : "";
    } else {
      this.labelFrom = "";
    }

    if (next === "MomentCanceled") {
      this.collapseSnapshot = this.particles.snapshotForCollapse(this.theme);
    }

    this.state = next;

    const keepsDestination =
      (LISTENING_STATES.has(next) || FADING_STATES.has(next)) &&
      next !== "CommandMode";
    if (!keepsDestination) {
      this.recordingDestination = "";
    }

    this.restartStateClocks(next);

    if (!LISTENING_STATES.has(next)) {
      this.handsFree = false;
      this.languageFlashRemaining = 0;
      this.captionText = "";
    } else if (!wasListening) {
      this.handsFree = false;
      this.ribbon.reset();
      this.visual.reset();
      this.listenElapsed = 0;
    }

    this.callbacks.onStateChange?.(next, prev);
  }

  /**
   * Request hide: fades out gracefully over 0.25s from Processing or CleaningUp,
   * or hides immediately otherwise.
   */
  public requestHide(immediate = false): void {
    if (this.state === "Hidden") return;
    if (!immediate && FADING_STATES.has(this.state)) {
      if (this.fadingElapsed === null) {
        this.fadingElapsed = 0;
      }
      return;
    }
    this.finishHide();
  }

  public finishHide(): void {
    const prev = this.state;
    this.fadingElapsed = null;
    this.state = "Hidden";
    this.animationTime = 0;
    this.cancelProgress = 0;
    this.momentParticles = [];
    this.collapseSnapshot = [];
    this.captionText = "";
    this.handsFree = false;
    this.recordingDestination = "";
    this.labelFrom = "";
    if (prev !== "Hidden") {
      this.callbacks.onStateChange?.("Hidden", prev);
      this.callbacks.onAutoHide?.();
    }
  }

  public showCaption(text: string): void {
    if (!text || this.state === "Hidden") return;
    this.captionText = text;
    this.captionElapsed = 0;
  }

  public clearCaption(): void {
    this.captionText = "";
    this.captionElapsed = 0;
  }

  public setProcessingStage(stage: ProcessingStage, label?: string): void {
    this.transition("Processing", {
      processingStage: stage,
      processingLabel: label,
    });
  }

  private beginWorkStage(prev: OverlayState): void {
    if (WORK_STATES.has(prev)) {
      this.labelFrom = this.currentWorkLabel();
      this.labelChangedAt = this.animationTime;
    } else {
      this.workElapsed = 0;
      this.workRate = 1.0;
      this.workClock = 0;
      this.labelFrom = "";
      this.visual.beginWork();
    }
  }

  private restartStateClocks(state: OverlayState): void {
    this.animationTime = 0;
    this.cancelProgress = 0;
    this.momentParticles = [];
    this.burstFired = false;

    if (state === "MomentNotice") {
      this.transientDurationS =
        CAPTION_DURATION_S + NOTICE_EXTRA_S_PER_CHAR * Array.from(this.noticeText).length;
    } else if (state === "MomentCanceled") {
      this.transientDurationS = CANCEL_DURATION_S;
    } else if (state === "MomentLargeFileSplit") {
      // Large file splitting stays up until explicitly transitioned away.
      this.transientDurationS = Number.POSITIVE_INFINITY;
    } else {
      this.transientDurationS = DEFAULT_MOMENT_DURATION_S;
    }
  }

  private currentMomentSpec(): MomentSpec | null {
    if (this.state === "MomentEnabled") return MOMENTS.enabled;
    if (this.state === "MomentDisabled") return MOMENTS.disabled;
    if (this.state === "MomentCopied") return MOMENTS.copied;
    if (this.state === "MomentNotice") {
      if (this.momentKind) return MOMENTS[this.momentKind];
      return this.noticeDone ? MOMENTS.done : null;
    }
    return null;
  }

  private currentWorkLabel(): string {
    if (this.processingStage === "processing" && this.processingLabel) {
      return this.processingLabel;
    }
    return this.processingStage === "transcribing"
      ? "Transcribing..."
      : "Processing...";
  }

  private particleSimState(): ParticleSimulationState {
    switch (this.state) {
      case "Recording":
      case "RecordingPreview":
      case "Streaming":
      case "Walkthrough":
      case "CommandMode":
        return "recording";
      case "WalkthroughPaused":
        return "idle";
      case "Processing":
        return this.processingStage === "transcribing"
          ? "transcribing"
          : "processing";
      case "CleaningUp":
        return "cleaning";
      default:
        return "idle";
    }
  }

  /**
   * Advance the state machine by `rawDt` seconds (clamped to <= 0.1s per amendment 17).
   */
  public tick(rawDt: number): void {
    if (this.state === "Hidden") return;

    const dt = Math.max(0, Math.min(OVERLAY_FRAME_DT_MAX_S, rawDt));
    this.animationTime += dt;

    if (this.languageFlashRemaining > 0) {
      this.languageFlashRemaining = Math.max(0, this.languageFlashRemaining - dt);
    }

    if (this.captionText) {
      this.captionElapsed += dt;
      if (this.captionElapsed >= CAPTION_DURATION_S) {
        this.captionText = "";
        this.captionElapsed = 0;
      }
    }

    // Advance particles
    this.particles.advance(this.particleSimState(), dt);

    // Advance active listening visual
    if (LISTENING_STATES.has(this.state)) {
      if (this.state !== "WalkthroughPaused") {
        this.listenElapsed += dt;
        this.ribbon.advance(dt);
        this.visual.advance(dt);
      } else {
        // Paused walkthrough lets the meter gently settle to zero.
        this.ribbon.hear(0);
        this.ribbon.advance(dt);
        this.visual.advance(dt * 0.25);
      }
    } else if (WORK_STATES.has(this.state)) {
      this.workElapsed += dt;
      const targetRate = this.processingStage === "transcribing" ? 1.7 : 1.0;
      this.workRate += (targetRate - this.workRate) * (1 - Math.exp(-dt / WORK_EASE_S));
      this.workClock += dt * this.workRate;
      this.visual.advanceWork(dt, this.workRate);
    }

    // Handle fade-out completion
    if (this.fadingElapsed !== null) {
      this.fadingElapsed += dt;
      if (this.fadingElapsed >= FADE_OUT_S) {
        this.finishHide();
        return;
      }
    }

    // One-shot moments & particles
    if (this.state === "MomentCanceled") {
      if (!this.burstFired && this.animationTime >= CANCELED_MOMENT.popAt) {
        this.burstFired = true;
        this.momentParticles = createBubbleBurst(
          CANCELED_MOMENT,
          this.overlayWidth / 2,
          this.baseHeight / 2 - 5,
          72,
          200 + this.burstCounter++
        );
      }
      this.momentParticles = advanceBubbles(this.momentParticles, dt, this.bubbleRng);
      this.cancelProgress = Math.min(1, this.animationTime / CANCEL_DURATION_S);
      if (this.cancelProgress >= 1) {
        this.finishHide();
        return;
      }
    } else {
      const moment = this.currentMomentSpec();
      if (moment) {
        if (!this.burstFired && this.animationTime >= moment.popAt) {
          this.burstFired = true;
          this.momentParticles = createConfettiBurst(
            moment,
            this.overlayWidth / 2,
            this.baseHeight / 2 - 5,
            40,
            100 + this.burstCounter++
          );
        }
        this.momentParticles = advanceConfetti(this.momentParticles, dt, moment.fall);
      }

      if (
        TRANSIENT_STATES.has(this.state) &&
        Number.isFinite(this.transientDurationS) &&
        this.animationTime >= this.transientDurationS
      ) {
        this.finishHide();
      }
    }
  }

  public getSnapshot(): OverlayStateMachineSnapshot {
    return {
      state: this.state,
      look: this.look,
      processingStage: this.processingStage,
      processingLabel: this.processingLabel,
      cleaningLabel: this.cleaningLabel,
      noticeText: this.noticeText,
      noticeDone: this.noticeDone,
      momentKind: this.momentKind,
      errorMessage: this.errorMessage,
      languageCode: this.languageCode,
      languageName: this.languageName,
      largeFileSizeMb: this.largeFileSizeMb,
      captionText: this.captionText,
      handsFree: this.handsFree,
      recordingDestination: this.recordingDestination,
      isFadingOut: this.fadingElapsed !== null,
      elapsedListeningS: this.listenElapsed,
      animationTimeS: this.animationTime,
    };
  }

  // -------------------------------------------------------------------------
  // Canvas2D rendering
  // -------------------------------------------------------------------------

  private liveTone(): OverlayPaletteToken {
    if (this.state === "WalkthroughPaused") return "warning";
    if (this.state === "CommandMode" || this.recordingDestination) return "accent";
    return "danger";
  }

  private listeningLabel(): { text: string; tone: OverlayPaletteToken } {
    switch (this.state) {
      case "CommandMode":
        return { text: "Listening for an edit...", tone: "accent-soft" };
      case "Walkthrough":
        return { text: "Recording walkthrough", tone: "overlay-text" };
      case "WalkthroughPaused":
        return { text: "Walkthrough paused", tone: "warning-text" };
      case "Streaming":
      case "RecordingPreview":
        return { text: "Listening", tone: "overlay-text" };
      default:
        return { text: "Recording", tone: "overlay-text" };
    }
  }

  /**
   * Render the full compact look/moment/work canvas of size `width x height`.
   */
  public renderBand(
    ctx: CanvasRenderingContext2D,
    width: number,
    height: number,
    options?: {
      topOffset?: number;
      showEdgeFlash?: boolean;
      compactArea?: Rect2D;
    }
  ): void {
    if (this.state === "Hidden") {
      ctx.clearRect(0, 0, width, height);
      return;
    }

    if (!options?.compactArea) {
      this.overlayWidth = width;
      this.particles.width = width;
    }
    const topOffset = options?.topOffset ?? 0;
    const showEdgeFlash = options?.showEdgeFlash ?? true;

    ctx.save();
    ctx.clearRect(0, 0, width, height);
    ctx.globalAlpha = this.fadeOpacity;

    const bounds: Rect2D = { x: 0, y: 0, width, height };
    const statusArea: Rect2D = {
      x: 12,
      y: topOffset + this.baseHeight - 25,
      width: Math.max(20, width - 24),
      height: 20,
    };

    try {
      // Compact small-look rendering (used inside Streaming/Preview header bar)
      if (options?.compactArea && LISTENING_STATES.has(this.state)) {
        this.renderHeader(ctx, options.compactArea);
        ctx.restore();
        return;
      }

      if (LISTENING_STATES.has(this.state)) {
        const tone = this.liveTone();
        const label = this.listeningLabel();
        if (showEdgeFlash && this.state !== "CommandMode" && this.state !== "WalkthroughPaused") {
          drawEdgeFlash(ctx, bounds, this.listenElapsed, 0, tone, this.theme);
        }

        const grow = easeOutCubic(phase(this.listenElapsed, 0.05, 0.4));
        ctx.save();
        if (topOffset > 0) {
          ctx.beginPath();
          ctx.rect(0, topOffset, width, this.baseHeight);
          ctx.clip();
          ctx.translate(0, topOffset);
        }
        this.visual.draw(ctx, grow);
        if (this.visual.usesParticles && this.look !== "classic") {
          this.particles.drawParticles(ctx, this.theme);
        }
        ctx.restore();

        if (this.captionText) {
          this.drawCaptionText(ctx, statusArea);
        } else if (
          this.labelParts.dot ||
          this.labelParts.text ||
          this.labelParts.clock
        ) {
          drawLiveLabel(
            ctx,
            statusArea,
            label.text,
            this.listenElapsed,
            tone,
            this.theme,
            {
              textTone: label.tone,
              dot: this.labelParts.dot,
              text: this.labelParts.text,
              clock: this.labelParts.clock,
            }
          );
        }
      } else if (this.state === "Processing") {
        ctx.save();
        ctx.translate(0, topOffset);
        const morph = smoothstep(this.workElapsed / OVERLAY_MORPH_S);
        this.visual.drawWork(ctx, morph, this.workClock);
        ctx.restore();

        if (this.captionText) {
          this.drawCaptionText(ctx, statusArea);
        } else {
          this.drawWorkLabel(ctx, statusArea);
        }
      } else if (this.state === "CleaningUp") {
        ctx.save();
        ctx.translate(0, topOffset);
        if (this.labelFrom) {
          const gone = smoothstep(this.animationTime / HANDOFF_S);
          if (gone < 1) {
            ctx.save();
            ctx.globalAlpha *= 1 - gone;
            this.visual.drawWork(
              ctx,
              1.0,
              this.workClock + this.animationTime * this.workRate
            );
            ctx.restore();
          }
        }
        drawTidyLines(ctx, width / 2, OVERLAY_CENTER_Y, this.animationTime, this.theme);
        ctx.restore();

        if (this.captionText) {
          this.drawCaptionText(ctx, statusArea);
        } else {
          const lifted = smoothstep(this.animationTime / LABEL_CROSSFADE_S);
          if (this.labelFrom && lifted < 1) {
            this.drawSimpleLabel(ctx, statusArea, this.labelFrom, 1 - lifted, -6 * lifted);
          }
          drawMomentLabel(
            ctx,
            statusArea,
            this.cleaningLabel || "Cleaning up...",
            this.animationTime,
            0.05,
            "purple",
            this.theme
          );
        }
      } else if (this.state === "MomentCanceled") {
        drawCanceledChoreography(
          ctx,
          bounds,
          statusArea,
          this.animationTime,
          CANCEL_DURATION_S,
          this.collapseSnapshot,
          this.momentParticles,
          this.theme
        );
      } else if (this.state === "MomentCopied" || this.state === "MomentEnabled" || this.state === "MomentDisabled") {
        const moment = this.state === "MomentCopied" ? MOMENTS.copied :
          this.state === "MomentEnabled" ? MOMENTS.enabled : MOMENTS.disabled;
        drawMomentChoreography(
          ctx,
          bounds,
          statusArea,
          moment,
          this.state === "MomentCopied" ? "Copied!" : this.state === "MomentEnabled" ? "Enabled" : "Disabled",
          this.animationTime,
          this.transientDurationS,
          this.momentParticles,
          this.theme
        );
      } else if (this.state === "MomentNotice") {
        const moment = this.currentMomentSpec();
        if (moment) {
          drawMomentChoreography(
            ctx,
            bounds,
            statusArea,
            moment,
            this.noticeText || "Done",
            this.animationTime,
            this.transientDurationS,
            this.momentParticles,
            this.theme
          );
        } else {
          drawProblemNotice(
            ctx,
            bounds,
            this.noticeText || "Notice",
            this.animationTime,
            this.transientDurationS,
            this.theme,
            "warning"
          );
        }
      } else if (this.state === "MomentLanguage") {
        drawLanguageNotice(
          ctx,
          bounds,
          statusArea,
          this.languageCode || "EN",
          this.languageName || "English",
          this.animationTime,
          this.transientDurationS,
          this.theme
        );
      } else if (this.state === "MomentLargeFileSplit") {
        drawLargeFileSplitting(
          ctx,
          bounds,
          this.baseHeight,
          this.largeFileSizeMb,
          this.animationTime,
          this.theme
        );
      } else if (this.state === "Error") {
        drawProblemNotice(
          ctx,
          bounds,
          this.errorMessage || "Error",
          this.animationTime,
          Number.POSITIVE_INFINITY,
          this.theme,
          "danger"
        );
      }
    } catch (error) {
      if (!this.paintFailureLogged) {
        this.paintFailureLogged = true;
        console.error("Cannot draw the recording overlay", error);
      }
      // Defensive fallback frame matching A07-43
      ctx.fillStyle = themeTokenCss(this.theme, "overlay-bg");
      ctx.fillRect(0, 0, width, height);
      ctx.fillStyle = themeTokenCss(this.theme, "overlay-text");
      ctx.font = '700 12px "Segoe UI Variable", "Segoe UI", sans-serif';
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText("Error", width / 2, height / 2);
    }

    ctx.restore();
  }

  private renderHeader(ctx: CanvasRenderingContext2D, area: Rect2D): void {
    const { dot, clock } = this.labelParts;
    const elapsed = this.listenElapsed;
    let width = wordlessLabelWidth(ctx, elapsed, dot, clock);
    const fitsClock = clock && width <= area.width;
    if (clock && !fitsClock) width = wordlessLabelWidth(ctx, elapsed, dot, false);
    if (width > 0 && width <= area.width) {
      drawLiveLabel(ctx, { ...area, width }, "", elapsed, this.liveTone(), this.theme, {
        dot, text: false, clock: fitsClock,
      });
      const inset = width + 10;
      area = { ...area, x: area.x + inset, width: area.width - inset };
    }
    if (area.width < OVERLAY_HEADER_LOOK_MIN_WIDTH) return;
    if (this.captionText) this.drawCaptionText(ctx, area);
    else this.renderSmallLook(ctx, area);
  }

  private renderSmallLook(ctx: CanvasRenderingContext2D, area: Rect2D): void {
    const transform = computeSmallLookTransform(
      this.visual.smallMode,
      area,
      this.overlayWidth
    );
    const grow = easeOutCubic(phase(this.listenElapsed, 0.05, 0.4));

    ctx.save();
    ctx.beginPath();
    ctx.rect(area.x, area.y, area.width, area.height);
    ctx.clip();
    ctx.translate(transform.originX, transform.originY);
    ctx.scale(transform.scaleX, transform.scaleY);

    const prevBandWidth = this.visual.bandWidth;
    this.visual.bandWidth = transform.bandWidth;
    try {
      this.visual.draw(ctx, grow);
    } finally {
      this.visual.bandWidth = prevBandWidth;
      ctx.restore();
    }
  }

  private drawWorkLabel(ctx: CanvasRenderingContext2D, rect: Rect2D): void {
    let shown = 1.0;
    if (this.labelFrom) {
      shown = smoothstep(
        (this.animationTime - this.labelChangedAt) / LABEL_CROSSFADE_S
      );
      if (shown < 1) {
        this.drawSimpleLabel(ctx, rect, this.labelFrom, 1 - shown, -6 * shown);
      }
    }
    this.drawSimpleLabel(
      ctx,
      rect,
      this.currentWorkLabel(),
      shown,
      6 * (1 - shown)
    );
  }

  private drawSimpleLabel(
    ctx: CanvasRenderingContext2D,
    rect: Rect2D,
    text: string,
    alpha: number,
    dy: number
  ): void {
    ctx.save();
    ctx.font = '700 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
    ctx.fillStyle = themeTokenCss(this.theme, "overlay-text", 255 * alpha);
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    const shown = elideText(ctx, text, rect.width);
    ctx.fillText(shown, rect.x + rect.width / 2, rect.y + rect.height / 2 + dy);
    ctx.restore();
  }

  private drawCaptionText(ctx: CanvasRenderingContext2D, rect: Rect2D): void {
    const remaining = CAPTION_DURATION_S - this.captionElapsed;
    const fade = Math.max(
      0,
      Math.min(1, this.captionElapsed / 0.15, remaining / 0.35)
    );
    ctx.save();
    ctx.font = '700 12px "Segoe UI Variable", "Segoe UI", -apple-system, sans-serif';
    ctx.fillStyle = themeTokenCss(this.theme, "warning-text", 255 * fade);
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    const shown = elideText(ctx, this.captionText, rect.width);
    ctx.fillText(shown, rect.x + rect.width / 2, rect.y + rect.height / 2);
    ctx.restore();
  }
}
