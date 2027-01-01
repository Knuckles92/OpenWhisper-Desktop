import { formatLanguageLabel } from "../lib/dictationLanguages";
export { formatLanguageLabel } from "../lib/dictationLanguages";
/**
 * Floating Waveform Overlay capsule component (a07-overlays).
 *
 * Features:
 * - Transparent frameless capsule with crisp DPR-scaled Canvas2D rendering
 * - All 11 voice-reactive looks + all 15 overlay states + moments + TidyLines
 * - Dynamic height expansion for live streaming preview transcript with
 *   stable (committed) and tail (volatile/interim) styling
 * - Header and Footer preview layouts
 * - Mode badge (Hands-free lock, Command Mode, Walkthrough Paused, destination)
 * - Interactive language chip with cycle callback and accent flash
 * - Walkthrough Snap & Done quick buttons with shortcut tooltips
 * - Pointer drag-to-reposition handle with work-area clamping
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { Camera, Check, Copy, Lock, Pause, Play, Square, X } from "lucide-react";
import type { AccentPreset, OverlayStateEvent } from "../lib/ipc";
import { clampRectToAvailable, liveSharesTopRow } from "./overlayPosition";
import { OverlayStateMachine, type ProcessingStage } from "./stateMachine";
import {
  CANCELABLE_STATES,
  DEFAULT_OVERLAY_LOOK,
  LISTENING_STATES,
  OVERLAY_ACTION_RAIL_WIDTH,
  OVERLAY_BASE_HEIGHT,
  OVERLAY_HEADER_LOOK_HEIGHT,
  OVERLAY_STREAMING_MAX_HEIGHT,
  OVERLAY_WIDTH,
  PREVIEW_TEXT_STATES,
  resolveOverlayTheme,
  type OverlayLabelParts,
  type OverlayLookId,
  type OverlayMode,
  type OverlayPreviewLayout,
  type OverlayState,
  type Point2D,
  type Rect2D,
  type StreamingTranscript,
} from "./types";
import { wordlessLabelWidth, type MomentKind } from "./moments";
import "./overlays.css";

export type OverlayRailKind = "recording" | "working" | "done" | "walkthrough" | null;

export interface WaveformOverlayProps {
  /** Current state in the overlay machine. */
  state: OverlayState;
  /** A repeat of the same shortcut replays the moment from the start. */
  momentId?: number;
  paintGeneration?: number;
  startup?: OverlayStateEvent["startup"];
  onPainted?: (generation: number) => Promise<void>;
  /** Active visual look (any of the 11 classic/ocean looks). */
  look?: OverlayLookId | string;
  /** Live audio RMS level in [0..1] (or provide audioLevelRef for zero-rerender level updates). */
  audioLevel?: number;
  /** Optional ref supplying raw RMS level [0..1] each animation frame without React rerenders. */
  audioLevelRef?: { current: number };
  /** If true, audioLevel / audioLevelRef is treated as already-normalized perceptual [0..1] loudness. */
  normalizedAudio?: boolean;
  /** Theme darkness (defaults to true / dark). */
  isDark?: boolean;
  /** Accent color preset (defaults to "blue"). */
  accentPreset?: AccentPreset;
  /** Standalone floating window vs inline settings preview widget. */
  mode?: OverlayMode;
  /** Width in logical CSS pixels (default 300). */
  width?: number;
  /** Compact base height in logical CSS pixels (default 80). */
  baseHeight?: number;
  /** Maximum height when live preview transcript expands (default 400). */
  maxStreamingHeight?: number;
  /** Live preview layout: compact header over words, or full look footer under words. */
  previewLayout?: OverlayPreviewLayout;
  /** Preview transcript font size in pt/px (clamped 10..48, default 16). */
  previewFontSizePt?: number;
  /** Live transcript (either string or { stable, tail }). */
  transcript?: string | StreamingTranscript;
  /** Finished transcript text available to copy from the Done right rail. */
  completedTranscript?: string;
  /** Sub-stage while in Processing state. */
  processingStage?: ProcessingStage;
  /** Custom Processing label override. */
  processingLabel?: string;
  /** Custom CleaningUp label override (e.g. "Rewriting..."). */
  cleaningLabel?: string;
  /** Transient notice text. */
  noticeText?: string;
  /** If true, MomentNotice plays the celebratory Done check choreography. */
  noticeDone?: boolean;
  /** Explicit MomentKind override for MomentNotice ("done" | "enabled" | "disabled" | "copied"). */
  momentKind?: MomentKind;
  /** Error text when state === "Error". */
  errorMessage?: string;
  /** Large file size in MB for MomentLargeFileSplit. */
  largeFileSizeMb?: number;
  /** Active language code (e.g. "en", "es") shown in chip when >= 2 choices. */
  languageCode?: string;
  /** Full language display name (e.g. "English") for MomentLanguage. */
  languageName?: string;
  /** Configured language choices; language chip appears when length >= 2. */
  languageChoices?: readonly string[];
  /** Callback when user clicks to cycle the language chip. */
  onCycleLanguage?: () => void;
  /** Callback when user picks a specific language from the popup LanguageMenu. */
  onSelectLanguage?: (code: string) => void;
  /** Label parts visibility (dot, text, clock). */
  labelParts?: Partial<OverlayLabelParts>;
  /** Latched hands-free badge flag. */
  handsFree?: boolean;
  /** Custom recording destination badge text (e.g. "Meeting", "Slack"). */
  recordingDestination?: string;
  /** Short warning caption displayed in the label row. */
  caption?: string;
  /** Show Walkthrough Snap/Pause/Done controls in the unified right rail. */
  showWalkthroughControls?: boolean;
  /** Shortcut hints shown on hover over Walkthrough Snap/Done buttons. */
  walkthroughHotkeys?: { snap?: string; finish?: string };
  /** Shortcut hints shown on hover over Stop/Cancel rail buttons. */
  controlHotkeys?: { stop?: string; cancel?: string };
  onStop?: () => void;
  onCancel?: () => void;
  onCopy?: (text: string) => void | Promise<void>;
  onWalkthroughSnap?: () => void;
  onWalkthroughFinish?: () => void;
  onWalkthroughTogglePause?: () => void;
  /** Enable drag-to-reposition handle & pointer drag. */
  draggable?: boolean;
  /** Controlled top-left position when floating inside a viewport/container. */
  position?: Point2D | null;
  /** Available work-area bounds for drag clamping. */
  workArea?: Rect2D | null;
  /** Fired while dragging or when drag completes. */
  onNativeDrag?: () => Promise<void>;
  onPositionChange?: (pos: Point2D) => void;
  /** Fired when a transient moment finishes and transitions to Hidden. */
  onAutoHide?: () => void;
  /** Optional className for wrapper styling. */
  className?: string;
  /** Optional inline styles. */
  style?: CSSProperties;
}

/** Resolve which unified 44 px right-side rail configuration applies to the current overlay state. */
export function resolveOverlayRailKind(options: {
  mode: OverlayMode;
  state: OverlayState;
  showWalkthroughControls: boolean;
  noticeDone: boolean;
  momentKind?: MomentKind;
  completedTranscript?: string;
}): OverlayRailKind {
  const { mode, state, showWalkthroughControls, noticeDone, momentKind, completedTranscript } = options;
  if (mode === "preview" || state === "Hidden") return null;
  const isListening = LISTENING_STATES.has(state);
  if (isListening && (showWalkthroughControls || state === "Walkthrough" || state === "WalkthroughPaused")) {
    return "walkthrough";
  }
  if (isListening) return "recording";
  if (CANCELABLE_STATES.has(state)) return "working";
  if (
    state === "MomentNotice" &&
    (noticeDone || momentKind === "done") &&
    Boolean(completedTranscript?.trim())
  ) {
    return "done";
  }
  return null;
}

function normalizeTranscript(
  transcript: string | StreamingTranscript | undefined
): StreamingTranscript {
  if (!transcript) return { stable: "", tail: "" };
  if (typeof transcript === "string") {
    return { stable: transcript.trim(), tail: "" };
  }
  return {
    stable: transcript.stable.trim(),
    tail: transcript.tail.trim(),
  };
}

export function WaveformOverlay({
  state,
  paintGeneration,
  startup,
  onPainted,
  look = DEFAULT_OVERLAY_LOOK,
  audioLevel = 0,
  audioLevelRef,
  normalizedAudio = false,
  isDark = true,
  accentPreset = "blue",
  mode = "standalone",
  width = OVERLAY_WIDTH,
  baseHeight = OVERLAY_BASE_HEIGHT,
  maxStreamingHeight = OVERLAY_STREAMING_MAX_HEIGHT,
  previewLayout = "header",
  previewFontSizePt = 16,
  transcript,
  completedTranscript = "",
  processingStage = "processing",
  processingLabel = "",
  cleaningLabel = "Cleaning up...",
  noticeText = "",
  noticeDone = false,
  momentKind,
  momentId,
  errorMessage = "Something went wrong",
  largeFileSizeMb = 0,
  languageCode = "",
  languageName = "English",
  languageChoices = [],
  onCycleLanguage,
  onSelectLanguage,
  labelParts,
  handsFree = false,
  recordingDestination = "",
  caption = "",
  showWalkthroughControls = false,
  walkthroughHotkeys,
  controlHotkeys,
  onStop,
  onCancel,
  onCopy,
  onWalkthroughSnap,
  onWalkthroughFinish,
  onWalkthroughTogglePause,
  draggable = false,
  position = null,
  workArea = null,
  onNativeDrag,
  onPositionChange,
  onAutoHide,
  className = "",
  style,
}: WaveformOverlayProps) {
  const theme = useMemo(
    () => resolveOverlayTheme(isDark, accentPreset),
    [isDark, accentPreset]
  );

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const headerCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const transcriptBoxRef = useRef<HTMLDivElement | null>(null);
  const pillRef = useRef<HTMLDivElement | null>(null);
  const langMenuRef = useRef<HTMLDivElement | null>(null);

  const audioLevelPropRef = useRef(audioLevel);
  audioLevelPropRef.current = audioLevel;
  const normalizedAudioRef = useRef(normalizedAudio);
  normalizedAudioRef.current = normalizedAudio;

  const onAutoHideRef = useRef(onAutoHide);
  onAutoHideRef.current = onAutoHide;

  const railKind = resolveOverlayRailKind({
    mode,
    state,
    showWalkthroughControls,
    noticeDone,
    momentKind,
    completedTranscript,
  });
  const hasRail = railKind !== null;
  const contentWidth = hasRail ? Math.max(120, width - OVERLAY_ACTION_RAIL_WIDTH) : width;

  const machineRef = useRef<OverlayStateMachine | null>(null);
  if (!machineRef.current) {
    machineRef.current = new OverlayStateMachine({
      width: contentWidth,
      baseHeight,
      look,
      theme,
      callbacks: {
        onAutoHide: () => onAutoHideRef.current?.(),
      },
    });
  }

  const [langFlashActive, setLangFlashActive] = useState(false);
  const [langMenuOpen, setLangMenuOpen] = useState(false);
  const [copiedFlash, setCopiedFlash] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const prevLangRef = useRef(languageCode);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const triggerCopy = useCallback(
    (text: string) => {
      const clean = text.trim();
      if (!clean) return;
      if (onCopy) {
        void onCopy(clean);
      } else if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
        void navigator.clipboard.writeText(clean).catch(() => undefined);
      }
      setCopiedFlash(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedFlash(false);
        copyTimerRef.current = null;
      }, 1300);
    },
    [onCopy]
  );

  // Close popup LanguageMenu on outside click or Escape
  useEffect(() => {
    if (!langMenuOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (langMenuRef.current && !langMenuRef.current.contains(ev.target as Node)) {
        setLangMenuOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setLangMenuOpen(false);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [langMenuOpen]);

  useEffect(() => {
    if (state === "Hidden") {
      setLangMenuOpen(false);
      setCopiedFlash(false);
    }
  }, [state]);

  // Sync theme, look, dimensions, and label parts into the state machine
  useLayoutEffect(() => {
    const m = machineRef.current;
    if (!m) return;
    m.overlayWidth = contentWidth;
    m.baseHeight = baseHeight;
    m.setTheme(theme);
    m.setLook(look);
    if (labelParts) {
      m.setLabelParts(labelParts);
    }
  }, [contentWidth, baseHeight, theme, look, labelParts]);

  // Language flash feedback when code changes while visible
  useEffect(() => {
    const prev = prevLangRef.current;
    prevLangRef.current = languageCode;
    if (prev && languageCode && prev !== languageCode && state !== "Hidden") {
      machineRef.current?.triggerLanguageFlash();
      setLangFlashActive(true);
      const timer = window.setTimeout(() => setLangFlashActive(false), 600);
      return () => window.clearTimeout(timer);
    }
    return undefined;
  }, [languageCode, state]);

  // Sync state & payload transitions
  useLayoutEffect(() => {
    const m = machineRef.current;
    if (!m) return;
    if (state === "Hidden") {
      // The window has already faded or was explicitly disabled.
      m.requestHide(true);
      return;
    }
    m.transition(state, {
      processingStage,
      processingLabel,
      cleaningLabel,
      noticeText,
      noticeDone,
      momentKind,
      errorMessage,
      languageCode: languageCode ? languageCode.toUpperCase() : "EN",
      languageName,
      largeFileSizeMb,
    });
  }, [
    state,
    momentId,
    processingStage,
    processingLabel,
    cleaningLabel,
    noticeText,
    noticeDone,
    momentKind,
    errorMessage,
    languageCode,
    languageName,
    largeFileSizeMb,
  ]);

  useLayoutEffect(() => {
    const machine = machineRef.current;
    if (!machine || !startup) return;
    if (startup.feedback) machine.resumeFeedback(startup);
    else machine.resumeRecording(startup);
  }, [startup]);

  // Apply these after entering a new state. The machine clears badges
  // from the previous recording as part of the transition.
  useLayoutEffect(() => {
    const m = machineRef.current;
    if (!m) return;
    m.handsFree = handsFree;
    m.recordingDestination = recordingDestination;
  }, [state, handsFree, recordingDestination]);
  useLayoutEffect(() => {
    if (caption) machineRef.current?.showCaption(caption);
  }, [caption]);

  const parsedTranscript = useMemo(() => normalizeTranscript(transcript), [transcript]);
  const liveTranscriptText = useMemo(
    () => [parsedTranscript.stable, parsedTranscript.tail].filter(Boolean).join(" ").trim(),
    [parsedTranscript.stable, parsedTranscript.tail]
  );
  const hasPreviewWords =
    PREVIEW_TEXT_STATES.has(state) && liveTranscriptText.length > 0;

  // Keep streaming transcript scrolled to the newest bottom line.
  useEffect(() => {
    if (hasPreviewWords && transcriptBoxRef.current) {
      transcriptBoxRef.current.scrollTop = transcriptBoxRef.current.scrollHeight;
    }
  }, [hasPreviewWords, parsedTranscript.stable, parsedTranscript.tail, previewLayout, previewFontSizePt]);

  const isListening = LISTENING_STATES.has(state);
  const isWalkthrough =
    isListening && (showWalkthroughControls || state === "Walkthrough" || state === "WalkthroughPaused");
  const showLanguageChip =
    isListening && !isWalkthrough && Boolean(languageCode) && languageChoices.length >= 2;

  const badgeLabel = useMemo(() => {
    if (state === "CommandMode") return "Command Mode";
    if (state === "WalkthroughPaused") return "Walkthrough · Paused";
    if (isWalkthrough) return "Walkthrough";
    if (recordingDestination) return recordingDestination;
    if (isListening && handsFree) return "Hands-free";
    return "";
  }, [state, isWalkthrough, recordingDestination, isListening, handsFree]);

  const hasTopRow = Boolean(badgeLabel) || showLanguageChip;
  const accented =
    state === "CommandMode" ||
    Boolean(recordingDestination);

  const clampedFontSize = Math.max(10, Math.min(48, Math.round(previewFontSizePt || 16)));
  const useCompactHeaderCanvas = hasPreviewWords && previewLayout === "header";

  const [separateHeader, setSeparateHeader] = useState(false);
  const topLeft = useRef<HTMLDivElement>(null);
  const topRight = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const left = topLeft.current;
    const right = topRight.current;
    const ctx = headerCanvasRef.current?.getContext("2d");
    if (!useCompactHeaderCanvas || !left || !right || !ctx) return;
    const measure = () => {
      const label = wordlessLabelWidth(ctx, 0, labelParts?.dot ?? true, labelParts?.clock ?? true);
      setSeparateHeader(!liveSharesTopRow({
        width: contentWidth, listening: true,
        badgeShown: Boolean(badgeLabel), badgeWidth: left.offsetWidth,
        chipVisible: showLanguageChip, chipWidth: right.offsetWidth,
        controlsClickable: false, controlsLeft: contentWidth - 9 - right.offsetWidth,
      }, label || null));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(left);
    observer.observe(right);
    return () => observer.disconnect();
  }, [useCompactHeaderCanvas, badgeLabel, showLanguageChip, contentWidth, labelParts]);

  const acknowledged = useRef<number | undefined>(undefined);
  // Match the desktop recording timer. Keep requestAnimationFrame for visibility
  // throttling and present at most 30 frames per second on high refresh displays.
  useLayoutEffect(() => {
    if (state === "Hidden") return;

    let rafId = 0;
    let lastTs = performance.now();
    let nextFrame = lastTs;
    let painted = false;

    const frame = (ts: number) => {
      const m = machineRef.current;
      if (!m) return;

      if (painted && paintGeneration != null && onPainted && acknowledged.current !== paintGeneration) {
        acknowledged.current = paintGeneration;
        void onPainted(paintGeneration).catch(err => {
          console.warn("Could not finish waveform handoff", err);
          acknowledged.current = undefined;
        });
      }
      if (ts + 0.5 < nextFrame) {
        rafId = window.requestAnimationFrame(frame);
        return;
      }
      nextFrame = Math.max(nextFrame, ts - 8) + 1000 / 30;
      const rawDt = Math.max(0, (ts - lastTs) / 1000);
      lastTs = ts;

      const level = audioLevelRef ? audioLevelRef.current : audioLevelPropRef.current;
      if (normalizedAudioRef.current) {
        m.pushNormalizedLevel(level);
      } else {
        m.pushAudioLevel(level);
      }

      m.tick(rawDt);

      const dpr = typeof window !== "undefined" ? Math.min(window.devicePixelRatio || 1, 3) : 1;

      if (useCompactHeaderCanvas) {
        const canvas = headerCanvasRef.current;
        if (canvas) {
          const cssW = Math.max(48, canvas.clientWidth || 120);
          const cssH = OVERLAY_HEADER_LOOK_HEIGHT;
          const targetW = Math.round(cssW * dpr);
          const targetH = Math.round(cssH * dpr);
          if (canvas.width !== targetW || canvas.height !== targetH) {
            canvas.width = targetW;
            canvas.height = targetH;
          }
          const ctx = canvas.getContext("2d");
          if (ctx) {
            ctx.save();
            ctx.scale(dpr, dpr);
            m.renderBand(ctx, cssW, cssH, {
              showEdgeFlash: false,
              compactArea: { x: 0, y: 0, width: cssW, height: cssH },
            });
            ctx.restore();
            painted = true;
          }
        }
      } else {
        const canvas = canvasRef.current;
        if (canvas) {
          const cssW = contentWidth;
          const cssH = baseHeight;
          const targetW = Math.round(cssW * dpr);
          const targetH = Math.round(cssH * dpr);
          if (canvas.width !== targetW || canvas.height !== targetH) {
            canvas.width = targetW;
            canvas.height = targetH;
          }
          const ctx = canvas.getContext("2d");
          if (ctx) {
            ctx.save();
            ctx.scale(dpr, dpr);
            m.renderBand(ctx, cssW, cssH, {
              topOffset: 0,
              showEdgeFlash: mode === "standalone",
            });
            ctx.restore();
            painted = true;
          }
        }
      }

      rafId = window.requestAnimationFrame(frame);
    };

    // Paint the new state before the pill becomes visible. The next animation
    // frame acknowledges the canvas and continues the usual 30 fps cadence.
    frame(lastTs);
    return () => window.cancelAnimationFrame(rafId);
  }, [state, processingStage, momentId, contentWidth, baseHeight, useCompactHeaderCanvas, mode, audioLevelRef, paintGeneration, onPainted]);

  // Drag-to-reposition pointer handling
  const dragStateRef = useRef<{
    pointerId: number;
    startClientX: number;
    startClientY: number;
    originX: number;
    originY: number;
  } | null>(null);
  const [dragging, setDragging] = useState(false);

  const handleDragPointerDown = useCallback(
    (e: ReactPointerEvent<HTMLElement>) => {
      if (!draggable || e.button !== 0) return;
      // Don't hijack clicks on interactive buttons/chips
      const target = e.target as HTMLElement | null;
      if (target?.closest("button")) return;

      if (onNativeDrag) {
        void onNativeDrag();
        return;
      }
      const currentPos = position ?? { x: 0, y: 0 };
      dragStateRef.current = {
        pointerId: e.pointerId,
        startClientX: e.clientX,
        startClientY: e.clientY,
        originX: currentPos.x,
        originY: currentPos.y,
      };
      setDragging(true);
      e.currentTarget.setPointerCapture(e.pointerId);
    },
    [draggable, position, onNativeDrag]
  );

  const handleDragPointerMove = useCallback(
    (e: ReactPointerEvent<HTMLElement>) => {
      const drag = dragStateRef.current;
      if (!drag || drag.pointerId !== e.pointerId) return;
      const nextX = drag.originX + (e.clientX - drag.startClientX);
      const nextY = drag.originY + (e.clientY - drag.startClientY);
      const measuredH = pillRef.current?.offsetHeight ?? baseHeight;
      const clamped = workArea
        ? clampRectToAvailable(nextX, nextY, width, measuredH, workArea)
        : { x: nextX, y: nextY };
      onPositionChange?.(clamped);
    },
    [baseHeight, onPositionChange, width, workArea]
  );

  const handleDragPointerUp = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    const drag = dragStateRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    dragStateRef.current = null;
    setDragging(false);
    if (e.currentTarget.hasPointerCapture(e.pointerId)) {
      e.currentTarget.releasePointerCapture(e.pointerId);
    }
  }, []);

  if (state === "Hidden") {
    return null;
  }

  const wrapperStyle: CSSProperties = {
    width: `${width}px`,
    maxHeight: hasPreviewWords ? `${maxStreamingHeight}px` : undefined,
    ...(position && mode === "standalone"
      ? {
          position: "fixed",
          left: `${position.x}px`,
          top: `${position.y}px`,
          zIndex: 9999,
        }
      : {}),
    ...style,
  };

  const maxTranscriptHeight = Math.max(
    48,
    maxStreamingHeight - (previewLayout === "footer" ? baseHeight + (hasTopRow ? 28 : 1) : separateHeader ? 65 : 37)
  );

  const stopTitle = controlHotkeys?.stop
    ? `Stop recording (${controlHotkeys.stop})`
    : "Stop recording";
  const cancelTitle = controlHotkeys?.cancel
    ? `Cancel dictation (${controlHotkeys.cancel})`
    : "Cancel dictation";
  const snapTitle = walkthroughHotkeys?.snap
    ? `Snap screenshot (${walkthroughHotkeys.snap})`
    : "Snap screenshot";
  const finishTitle = walkthroughHotkeys?.finish
    ? `Finish walkthrough (${walkthroughHotkeys.finish})`
    : "Finish walkthrough";

  return (
    <div
      ref={pillRef}
      role="status"
      aria-live="polite"
      data-overlay-theme={isDark ? "dark" : "light"}
      data-overlay-state={state}
      data-overlay-look={look}
      data-overlay-rail={railKind ?? undefined}
      data-preview={hasPreviewWords ? previewLayout : undefined}
      className={[
        "ow-overlay-pill",
        isDark ? "ow-overlay-pill--dark" : "ow-overlay-pill--light",
        accented ? "ow-overlay-pill--accented" : "",
        state === "WalkthroughPaused" ? "ow-overlay-pill--paused" : "",
        state === "Error" ? "ow-overlay-pill--error" : "",
        draggable ? "ow-overlay-pill--draggable" : "",
        dragging ? "ow-overlay-pill--dragging" : "",
        langMenuOpen ? "ow-overlay-pill--menu-open" : "",
        className,
      ]
        .filter(Boolean)
        .join(" ")}
      style={wrapperStyle}
      onPointerDown={handleDragPointerDown}
      onPointerMove={handleDragPointerMove}
      onPointerUp={handleDragPointerUp}
      onPointerCancel={handleDragPointerUp}
    >
      <div className="ow-overlay-pill__content">
        {/* Top chrome row: mode badge, compact header look, language chip */}
        {(hasTopRow || useCompactHeaderCanvas) && (
          <div className="ow-overlay-pill__top" data-stacked={(useCompactHeaderCanvas && separateHeader) || undefined}>
            <div ref={topLeft} className="ow-overlay-pill__top-left">
              {badgeLabel && (
                <span
                  className={`ow-overlay-chip ow-overlay-chip--badge ${
                    state === "WalkthroughPaused"
                      ? "ow-overlay-chip--warning"
                      : isWalkthrough
                        ? "ow-overlay-chip--success"
                        : ""
                  }`}
                >
                  {handsFree && state !== "CommandMode" && !isWalkthrough && (
                    <Lock size={10} />
                  )}
                  <span>{badgeLabel}</span>
                </span>
              )}
            </div>
            {useCompactHeaderCanvas && (
              <canvas
                ref={headerCanvasRef}
                className="ow-overlay-pill__header-canvas"
                style={{ height: `${OVERLAY_HEADER_LOOK_HEIGHT}px` }}
              />
            )}
            <div ref={topRight} className="ow-overlay-pill__top-right">
              {showLanguageChip && (
                <div className="ow-overlay-lang-wrap" ref={langMenuRef}>
                  <button
                    type="button"
                    className={`ow-overlay-chip ow-overlay-chip--lang ${
                      langFlashActive ? "ow-overlay-chip--flash" : ""
                    }`}
                    title={`Dictation language: ${languageName} (click to choose, Shift+click to cycle)`}
                    aria-haspopup="menu"
                    aria-expanded={langMenuOpen}
                    onClick={(e) => {
                      e.stopPropagation();
                      if (e.shiftKey && onCycleLanguage) {
                        onCycleLanguage();
                        setLangMenuOpen(false);
                        return;
                      }
                      setLangMenuOpen((open) => !open);
                    }}
                  >
                    {languageCode.toUpperCase()}
                  </button>
                  {langMenuOpen && (
                    <div
                      className={`ow-overlay-lang-menu ${
                        isDark ? "ow-overlay-lang-menu--dark" : "ow-overlay-lang-menu--light"
                      }`}
                      role="menu"
                      aria-label="Dictation language menu"
                      onPointerDown={(e) => e.stopPropagation()}
                    >
                      {languageChoices.map((code) => {
                        const active = code.toLowerCase() === languageCode.toLowerCase();
                        return (
                          <button
                            key={code}
                            type="button"
                            role="menuitemradio"
                            aria-checked={active}
                            className={`ow-overlay-lang-menu__item ${
                              active ? "ow-overlay-lang-menu__item--active" : ""
                            }`}
                            onClick={(e) => {
                              e.stopPropagation();
                              if (onSelectLanguage) {
                                onSelectLanguage(code);
                              } else if (onCycleLanguage && !active) {
                                onCycleLanguage();
                              }
                              setLangMenuOpen(false);
                            }}
                          >
                            <span className="ow-overlay-lang-menu__code">
                              {code.toUpperCase()}
                            </span>
                            <span className="ow-overlay-lang-menu__name">
                              {formatLanguageLabel(code)}
                            </span>
                            {active && <Check size={11} />}
                          </button>
                        );
                      })}
                      {onCycleLanguage && (
                        <button
                          type="button"
                          role="menuitem"
                          className="ow-overlay-lang-menu__cycle"
                          onClick={(e) => {
                            e.stopPropagation();
                            onCycleLanguage();
                            setLangMenuOpen(false);
                          }}
                        >
                          Cycle next language
                        </button>
                      )}
                    </div>
                  )}
                </div>
              )}
            </div>
          </div>
        )}

        {/* Streaming live preview transcript (Header layout: words below header) */}
        {hasPreviewWords && previewLayout === "header" && (
          <>
            <div className="ow-overlay-pill__divider" />
            <div
              ref={transcriptBoxRef}
              className="ow-overlay-pill__transcript"
              style={{
                fontSize: `${clampedFontSize}pt`,
                maxHeight: `${maxTranscriptHeight}px`,
              }}
            >
              {parsedTranscript.stable && (
                <span className="ow-overlay-pill__stable">{parsedTranscript.stable}</span>
              )}
              {parsedTranscript.stable && parsedTranscript.tail && " "}
              {parsedTranscript.tail && (
                <span className="ow-overlay-pill__tail">{parsedTranscript.tail}</span>
              )}
            </div>
          </>
        )}

        {/* Streaming live preview transcript (Footer layout: words above full look band) */}
        {hasPreviewWords && previewLayout === "footer" && (
          <>
            <div
              ref={transcriptBoxRef}
              className="ow-overlay-pill__transcript"
              style={{
                fontSize: `${clampedFontSize}pt`,
                maxHeight: `${maxTranscriptHeight}px`,
              }}
            >
              {parsedTranscript.stable && (
                <span className="ow-overlay-pill__stable">{parsedTranscript.stable}</span>
              )}
              {parsedTranscript.stable && parsedTranscript.tail && " "}
              {parsedTranscript.tail && (
                <span className="ow-overlay-pill__tail">{parsedTranscript.tail}</span>
              )}
            </div>
            <div className="ow-overlay-pill__divider" />
          </>
        )}

        {/* Primary full-size Canvas2D band (looks, TidyLines, moments, live label) */}
        {!useCompactHeaderCanvas && (
          <canvas
            ref={canvasRef}
            className="ow-overlay-pill__canvas"
            style={{ width: `${contentWidth}px`, height: `${baseHeight}px` }}
          />
        )}
      </div>

      {/* Unified 44px right-side action rail across Recording, Working, Done, and Walkthrough */}
      {hasRail && (
        <div
          className="ow-overlay-rail"
          role="group"
          aria-label="Overlay actions"
          onPointerDown={(e) => e.stopPropagation()}
        >
          {railKind === "recording" && (
            <>
              <button
                type="button"
                data-rail-action="stop"
                className="ow-overlay-rail__btn ow-overlay-rail__btn--stop"
                title={stopTitle}
                aria-label="Stop recording"
                onClick={(e) => {
                  e.stopPropagation();
                  onStop?.();
                }}
              >
                <Square size={12} fill="currentColor" />
              </button>
              {liveTranscriptText && (
                <button
                  type="button"
                  data-rail-action="copy"
                  className={`ow-overlay-rail__btn ${copiedFlash ? "ow-overlay-rail__btn--copied" : ""}`}
                  title={copiedFlash ? "Copied" : "Copy live preview"}
                  aria-label={copiedFlash ? "Copied" : "Copy live preview"}
                  onClick={(e) => {
                    e.stopPropagation();
                    triggerCopy(liveTranscriptText);
                  }}
                >
                  {copiedFlash ? <Check size={13} /> : <Copy size={13} />}
                </button>
              )}
              <button
                type="button"
                data-rail-action="cancel"
                className="ow-overlay-rail__btn ow-overlay-rail__btn--cancel"
                title={cancelTitle}
                aria-label="Cancel dictation"
                onClick={(e) => {
                  e.stopPropagation();
                  onCancel?.();
                }}
              >
                <X size={15} />
              </button>
            </>
          )}

          {railKind === "working" && (
            <button
              type="button"
              data-rail-action="cancel"
              className="ow-overlay-rail__btn ow-overlay-rail__btn--cancel"
              title={cancelTitle}
              aria-label="Cancel dictation"
              onClick={(e) => {
                e.stopPropagation();
                onCancel?.();
              }}
            >
              <X size={18} />
            </button>
          )}

          {railKind === "done" && (
            <button
              type="button"
              data-rail-action="copy"
              className="ow-overlay-rail__btn ow-overlay-rail__btn--done"
              title={copiedFlash ? "Copied" : "Copy transcript"}
              aria-label={copiedFlash ? "Copied" : "Copy transcript"}
              onClick={(e) => {
                e.stopPropagation();
                triggerCopy(completedTranscript);
              }}
            >
              {copiedFlash ? <Check size={15} /> : <Copy size={15} />}
            </button>
          )}

          {railKind === "walkthrough" && (
            <>
              <button
                type="button"
                data-rail-action="snap"
                className="ow-overlay-rail__btn ow-overlay-rail__btn--snap"
                title={snapTitle}
                aria-label="Snap screenshot"
                onClick={(e) => {
                  e.stopPropagation();
                  onWalkthroughSnap?.();
                }}
              >
                <Camera size={13} />
              </button>
              <button
                type="button"
                data-rail-action="pause"
                className="ow-overlay-rail__btn"
                title={state === "WalkthroughPaused" ? "Resume walkthrough" : "Pause walkthrough"}
                aria-label={state === "WalkthroughPaused" ? "Resume walkthrough" : "Pause walkthrough"}
                onClick={(e) => {
                  e.stopPropagation();
                  onWalkthroughTogglePause?.();
                }}
              >
                {state === "WalkthroughPaused" ? <Play size={12} fill="currentColor" /> : <Pause size={12} fill="currentColor" />}
              </button>
              <button
                type="button"
                data-rail-action="finish"
                className="ow-overlay-rail__btn ow-overlay-rail__btn--done"
                title={finishTitle}
                aria-label="Finish walkthrough"
                onClick={(e) => {
                  e.stopPropagation();
                  onWalkthroughFinish?.();
                }}
              >
                <Check size={14} />
              </button>
            </>
          )}
        </div>
      )}
    </div>
  );
}
