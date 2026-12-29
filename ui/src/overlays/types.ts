/**
 * Core types, constants, palette tokens, and look registry for the
 * OpenWhisper floating waveform overlay (area a07-overlays).
 */

import type { AccentPreset } from "../lib/ipc";

// ---------------------------------------------------------------------------
// Overlay state machine
// ---------------------------------------------------------------------------

export type OverlayState =
  | "Hidden"
  | "Recording"
  | "RecordingPreview"
  | "Processing"
  | "CleaningUp"
  | "Streaming"
  | "Walkthrough"
  | "WalkthroughPaused"
  | "MomentEnabled"
  | "MomentDisabled"
  | "MomentCopied"
  | "MomentCanceled"
  | "MomentNotice"
  | "MomentLanguage"
  | "MomentLargeFileSplit"
  | "Error"
  | "CommandMode";

export const ALL_OVERLAY_STATES: readonly OverlayState[] = [
  "Hidden",
  "Recording",
  "RecordingPreview",
  "Processing",
  "CleaningUp",
  "Streaming",
  "Walkthrough",
  "WalkthroughPaused",
  "MomentEnabled",
  "MomentDisabled",
  "MomentCopied",
  "MomentCanceled",
  "MomentNotice",
  "MomentLanguage",
  "MomentLargeFileSplit",
  "Error",
  "CommandMode",
] as const;

export const LISTENING_STATES: ReadonlySet<OverlayState> = new Set<OverlayState>([
  "Recording",
  "RecordingPreview",
  "Streaming",
  "Walkthrough",
  "WalkthroughPaused",
  "CommandMode",
]);

export const PREVIEW_TEXT_STATES: ReadonlySet<OverlayState> = new Set<OverlayState>([
  "Recording",
  "RecordingPreview",
  "Streaming",
  "CommandMode",
]);

export const WORK_STATES: ReadonlySet<OverlayState> = new Set<OverlayState>([
  "Processing",
]);

export const FADING_STATES: ReadonlySet<OverlayState> = new Set<OverlayState>([
  "Processing",
  "CleaningUp",
]);

export const TRANSIENT_STATES: ReadonlySet<OverlayState> = new Set<OverlayState>([
  "MomentEnabled",
  "MomentDisabled",
  "MomentCopied",
  "MomentNotice",
  "MomentLanguage",
  "MomentLargeFileSplit",
]);

// ---------------------------------------------------------------------------
// 11 voice-reactive looks
// ---------------------------------------------------------------------------

export type ClassicLookId =
  | "bars"
  | "classic"
  | "ribbon"
  | "mirror_wave"
  | "aurora"
  | "pulse"
  | "dots"
  | "fizz";

export type OceanLookId = "bait_ball" | "real_fish" | "deep_sea_glow";

export type OverlayLookId = ClassicLookId | OceanLookId;

export type SmallLookMode = "squash" | "shrink" | "fit";

export interface OverlayLookMeta {
  id: OverlayLookId;
  label: string;
  group: "classic" | "ocean";
  tagline: string;
  smallMode: SmallLookMode;
}

export const OVERLAY_LOOKS: readonly OverlayLookMeta[] = [
  {
    id: "ribbon",
    label: "Ribbon",
    group: "classic",
    tagline: "A glowing trace of your voice",
    smallMode: "squash",
  },
  {
    id: "bars",
    label: "Bars",
    group: "classic",
    tagline: "A scrolling level meter",
    smallMode: "squash",
  },
  {
    id: "mirror_wave",
    label: "Mirror wave",
    group: "classic",
    tagline: "Your voice's outline, mirrored",
    smallMode: "squash",
  },
  {
    id: "aurora",
    label: "Aurora",
    group: "classic",
    tagline: "Flowing waves",
    smallMode: "squash",
  },
  {
    id: "pulse",
    label: "Pulse",
    group: "classic",
    tagline: "A ring that swells and ripples",
    smallMode: "shrink",
  },
  {
    id: "dots",
    label: "Dots",
    group: "classic",
    tagline: "Dots that ripple as you speak",
    smallMode: "shrink",
  },
  {
    id: "bait_ball",
    label: "Bait ball",
    group: "ocean",
    tagline: "A spinning school lifts the swell",
    smallMode: "fit",
  },
  {
    id: "real_fish",
    label: "Real fish",
    group: "ocean",
    tagline: "Fish school under the waves",
    smallMode: "fit",
  },
  {
    id: "deep_sea_glow",
    label: "Deep-sea glow",
    group: "ocean",
    tagline: "Glowing fish in the deep",
    smallMode: "fit",
  },
  {
    id: "fizz",
    label: "Fizz",
    group: "classic",
    tagline: "Glasses filling with fizz",
    smallMode: "fit",
  },
  {
    id: "classic",
    label: "Classic",
    group: "classic",
    tagline: "The original particles",
    smallMode: "fit",
  },
] as const;

export const DEFAULT_OVERLAY_LOOK: OverlayLookId = "bars";

const LOOK_ALIAS_MAP: Record<string, OverlayLookId> = {
  // Canonical IDs
  ribbon: "ribbon",
  bars: "bars",
  mirror_wave: "mirror_wave",
  aurora: "aurora",
  pulse: "pulse",
  dots: "dots",
  fizz: "fizz",
  classic: "classic",
  bait_ball: "bait_ball",
  real_fish: "real_fish",
  deep_sea_glow: "deep_sea_glow",
  // Upstream Python OpenWhisper & AppSettings aliases
  wave: "mirror_wave",
  arc: "aurora",
  rings: "pulse",
  ocean: "bait_ball",
  legacy: "classic",
  baitball: "bait_ball",
  fish: "real_fish",
  glow: "deep_sea_glow",
  live: "ribbon",
  orb: "pulse",
  bubbles: "bait_ball",
  // Settings shell legacy & alias values
  waveform: "ribbon",
  pill: "pulse",
  minimal: "dots",
  waveform_line: "mirror_wave",
  circle: "pulse",
  dot_matrix: "dots",
  ocean_wave: "mirror_wave",
  tidal: "aurora",
  kelp: "fizz",
  jellyfish: "deep_sea_glow",
};

export function normalizeOverlayLook(value: string | null | undefined): OverlayLookId {
  if (!value) return DEFAULT_OVERLAY_LOOK;
  const key = value.trim().toLowerCase();
  return LOOK_ALIAS_MAP[key] ?? DEFAULT_OVERLAY_LOOK;
}

export function getOverlayLookMeta(id: OverlayLookId): OverlayLookMeta {
  return OVERLAY_LOOKS.find((l) => l.id === id) ?? OVERLAY_LOOKS[0];
}

// ---------------------------------------------------------------------------
// Layout & timing constants (matching ARCHITECTURE.md amendment 17 & overlay_layout.h)
// ---------------------------------------------------------------------------

export const OVERLAY_WIDTH = 300;
export const OVERLAY_BASE_HEIGHT = 80;
export const OVERLAY_STREAMING_MAX_HEIGHT = 400;
export const OVERLAY_FRAME_DT_MAX_S = 0.1; // Amendment 17 clamp: <= 0.1s
export const VOICE_RIBBON_HISTORY_S = 2.2;
export const VOICE_RIBBON_SAMPLES = 100;
export const VOICE_RIBBON_SLOT_STEP_S = VOICE_RIBBON_HISTORY_S / VOICE_RIBBON_SAMPLES; // 0.022s (22ms)
export const OVERLAY_EDGE = 14.0;
export const OVERLAY_CENTER_Y = 29.0;
export const OVERLAY_BASELINE_FROM_BOTTOM = 30.0;
export const OVERLAY_RISE = 22.0;
export const OVERLAY_MORPH_S = 0.5;
export const OVERLAY_LOOK_HEIGHT = 56.0;
export const OVERLAY_HEADER_HEIGHT = 36;
export const OVERLAY_HEADER_LOOK_HEIGHT = 24.0;
export const OVERLAY_HEADER_LOOK_MIN_WIDTH = 40.0;
export const OVERLAY_TEXT_MARGIN = 12;
export const OVERLAY_BADGE_HEIGHT = 18;
export const OVERLAY_BADGE_MARGIN = 9;
export const OVERLAY_TOP_ROW = OVERLAY_BADGE_MARGIN + OVERLAY_BADGE_HEIGHT;
export const OVERLAY_LIVE_ROW = 28;
export const OVERLAY_STATUS_HEIGHT = 20;
export const OVERLAY_STATUS_FROM_BOTTOM = 25;
export const OVERLAY_STATUS_INSET = 12;
export const OVERLAY_PARK_MARGIN = 16;

// ---------------------------------------------------------------------------
// Geometry primitives
// ---------------------------------------------------------------------------

export interface Point2D {
  x: number;
  y: number;
}

export interface Rect2D {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Size2D {
  width: number;
  height: number;
}

export type OverlayAnchorMode = "cursor" | "top" | "bottom" | "remembered";

export type OverlayPreviewLayout = "header" | "footer";

export type OverlayMode = "standalone" | "preview";

export interface OverlayLabelParts {
  dot: boolean;
  text: boolean;
  clock: boolean;
}

export interface StreamingTranscript {
  /** Committed / stable portion of live transcript. */
  stable: string;
  /** Volatile / in-progress tail words. */
  tail: string;
}

// ---------------------------------------------------------------------------
// Palette & Theme (matching palette.py dark/light + accent presets)
// ---------------------------------------------------------------------------

export interface Rgba {
  r: number;
  g: number;
  b: number;
  a: number; // 0..255
}

export type OverlayPaletteToken =
  | "overlay-bg"
  | "overlay-border"
  | "overlay-text"
  | "overlay-rgb"
  | "accent"
  | "accent-soft"
  | "accent-cyan"
  | "on-accent"
  | "success"
  | "success-text"
  | "danger"
  | "danger-text"
  | "warning"
  | "warning-text"
  | "warning-text-strong"
  | "purple"
  | "purple-text";

export interface OverlayTheme {
  isDark: boolean;
  accentPreset: AccentPreset;
  accentHue: number; // 0..360
  tokens: Record<OverlayPaletteToken, Rgba>;
}

const ACCENT_HEX_MAP: Record<AccentPreset, { dark: string; light: string; softDark: string; softLight: string; hue: number }> = {
  blue: { dark: "#0a84ff", light: "#007aff", softDark: "#6fb1ff", softLight: "#0066cc", hue: 210 },
  indigo: { dark: "#5e5ce6", light: "#5e5ce6", softDark: "#8d8bff", softLight: "#4a48c8", hue: 241 },
  violet: { dark: "#bf5af2", light: "#af52de", softDark: "#d591f8", softLight: "#8e3fc4", hue: 280 },
  emerald: { dark: "#28c76f", light: "#24b362", softDark: "#5fe097", softLight: "#1b8a4a", hue: 147 },
  amber: { dark: "#ff9f0a", light: "#f08a00", softDark: "#ffc466", softLight: "#b25e00", hue: 36 },
  rose: { dark: "#ff375f", light: "#e62c52", softDark: "#ff7a95", softLight: "#c41e42", hue: 348 },
};

export function hexToRgba(hex: string, alpha = 255): Rgba {
  const clean = hex.replace("#", "").trim();
  const num = Number.parseInt(clean, 16);
  return {
    r: (num >> 16) & 255,
    g: (num >> 8) & 255,
    b: num & 255,
    a: clampByte(alpha),
  };
}

export function clampByte(v: number): number {
  if (!Number.isFinite(v)) return 0;
  return Math.max(0, Math.min(255, Math.round(v)));
}

export function rgbaCss(c: Rgba, alphaOverride?: number): string {
  const a = alphaOverride !== undefined ? clampByte(alphaOverride) : clampByte(c.a);
  return `rgba(${c.r}, ${c.g}, ${c.b}, ${(a / 255).toFixed(4)})`;
}

export function mixRgba(a: Rgba, b: Rgba, t: number): Rgba {
  const f = Math.max(0, Math.min(1, t));
  return {
    r: Math.round(a.r + (b.r - a.r) * f),
    g: Math.round(a.g + (b.g - a.g) * f),
    b: Math.round(a.b + (b.b - a.b) * f),
    a: Math.round(a.a + (b.a - a.a) * f),
  };
}

/**
 * Convert HSV (h in 0..360, s in 0..255, v in 0..255, a in 0..255) to Rgba,
 * matching Qt's QColor::fromHsv exactly.
 */
export function hsvToRgba(h: number, s: number, v: number, a = 255): Rgba {
  const hue = ((h % 360) + 360) % 360;
  const sat = Math.max(0, Math.min(255, s)) / 255;
  const val = Math.max(0, Math.min(255, v)) / 255;

  const c = val * sat;
  const x = c * (1 - Math.abs(((hue / 60) % 2) - 1));
  const m = val - c;

  let rp = 0;
  let gp = 0;
  let bp = 0;
  if (hue < 60) {
    rp = c;
    gp = x;
  } else if (hue < 120) {
    rp = x;
    gp = c;
  } else if (hue < 180) {
    gp = c;
    bp = x;
  } else if (hue < 240) {
    gp = x;
    bp = c;
  } else if (hue < 300) {
    rp = x;
    bp = c;
  } else {
    rp = c;
    bp = x;
  }

  return {
    r: clampByte((rp + m) * 255),
    g: clampByte((gp + m) * 255),
    b: clampByte((bp + m) * 255),
    a: clampByte(a),
  };
}

export function resolveOverlayTheme(
  isDark: boolean,
  accentPreset: AccentPreset = "blue"
): OverlayTheme {
  const accentInfo = ACCENT_HEX_MAP[accentPreset] ?? ACCENT_HEX_MAP.blue;

  if (isDark) {
    return {
      isDark: true,
      accentPreset,
      accentHue: accentInfo.hue,
      tokens: {
        "overlay-bg": { r: 28, g: 28, b: 30, a: Math.round(0.93 * 255) },
        "overlay-border": { r: 84, g: 84, b: 86, a: Math.round(0.67 * 255) },
        "overlay-text": hexToRgba("#f5f5f7"),
        "overlay-rgb": { r: 255, g: 255, b: 255, a: 255 },
        accent: hexToRgba(accentInfo.dark),
        "accent-soft": hexToRgba(accentInfo.softDark),
        "accent-cyan": hexToRgba("#64d2ff"),
        "on-accent": hexToRgba("#ffffff"),
        success: hexToRgba("#30d158"),
        "success-text": hexToRgba("#30d158"),
        danger: hexToRgba("#ff453a"),
        "danger-text": hexToRgba("#ff453a"),
        warning: hexToRgba("#ff9f0a"),
        "warning-text": hexToRgba("#ff9f0a"),
        "warning-text-strong": hexToRgba("#ffd08a"),
        purple: hexToRgba("#bf5af2"),
        "purple-text": hexToRgba("#d29bf5"),
      },
    };
  }

  return {
    isDark: false,
    accentPreset,
    accentHue: accentInfo.hue,
    tokens: {
      "overlay-bg": { r: 252, g: 252, b: 253, a: Math.round(0.96 * 255) },
      "overlay-border": { r: 0, g: 0, b: 0, a: Math.round(0.14 * 255) },
      "overlay-text": hexToRgba("#1d1d1f"),
      "overlay-rgb": { r: 0, g: 0, b: 0, a: 255 },
      accent: hexToRgba(accentInfo.light),
      "accent-soft": hexToRgba(accentInfo.softLight),
      "accent-cyan": hexToRgba("#0b7fcf"),
      "on-accent": hexToRgba("#ffffff"),
      success: hexToRgba("#34c759"),
      "success-text": hexToRgba("#1e8e3e"),
      danger: hexToRgba("#ff3b30"),
      "danger-text": hexToRgba("#d70015"),
      warning: hexToRgba("#ff9500"),
      "warning-text": hexToRgba("#b25e00"),
      "warning-text-strong": hexToRgba("#8a4b00"),
      purple: hexToRgba("#af52de"),
      "purple-text": hexToRgba("#8e3fc4"),
    },
  };
}

export function themeToken(
  theme: OverlayTheme,
  token: OverlayPaletteToken,
  alpha?: number
): Rgba {
  const base = theme.tokens[token];
  if (alpha === undefined) return base;
  return { r: base.r, g: base.g, b: base.b, a: clampByte(alpha) };
}

export function themeTokenCss(
  theme: OverlayTheme,
  token: OverlayPaletteToken,
  alpha?: number
): string {
  return rgbaCss(theme.tokens[token], alpha);
}

/**
 * Hue color in the particles/looks color family, tuned for dark or light theme.
 */
export function hueColor(
  theme: OverlayTheme,
  hue: number,
  alpha = 255,
  bright = true
): Rgba {
  if (theme.isDark) {
    return hsvToRgba(hue, bright ? 190 : 150, 245, alpha);
  }
  return hsvToRgba(hue, 235, 205, alpha);
}

export function hueColorCss(
  theme: OverlayTheme,
  hue: number,
  alpha = 255,
  bright = true
): string {
  return rgbaCss(hueColor(theme, hue, alpha, bright));
}

export function smoothstep(t: number): number {
  const c = Math.max(0, Math.min(1, t));
  return c * c * (3 - 2 * c);
}

export function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

export function lerpPoint(a: Point2D, b: Point2D, t: number): Point2D {
  return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t };
}

/**
 * Deterministic PRNG (Mulberry32) for reproducible schools, bubbles, and scribbles.
 */
export class SeededRng {
  private state: number;

  constructor(seed: number) {
    this.state = seed >>> 0;
  }

  next(): number {
    this.state = (this.state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(this.state ^ (this.state >>> 15), 1 | this.state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }

  uniform(min: number, max: number): number {
    return min + (max - min) * this.next();
  }

  int(minInclusive: number, maxInclusive: number): number {
    return (
      minInclusive +
      Math.floor(this.next() * (maxInclusive - minInclusive + 1))
    );
  }

  range(maxExclusive: number): number {
    return Math.floor(this.next() * maxExclusive);
  }
}
