/** Keeps the overlay on screen and fits the recording look into a small space. */

import {
  OVERLAY_BADGE_MARGIN,
  OVERLAY_HEADER_LOOK_MIN_WIDTH,
  OVERLAY_LOOK_HEIGHT,
  OVERLAY_TEXT_MARGIN,
  OVERLAY_WIDTH,
  type Point2D,
  type Rect2D,
  type SmallLookMode,
} from "./types";

export const DEFAULT_SCREEN_MARGIN = 8;

/**
 * Clamp a top-left position so the overlay rect stays completely inside
 * the monitor's available work area (excluding taskbars/docks).
 */
export function clampRectToAvailable(
  x: number,
  y: number,
  width: number,
  height: number,
  available: Rect2D,
  margin = DEFAULT_SCREEN_MARGIN
): Point2D {
  if (width <= 0 || height <= 0 || available.width <= 0 || available.height <= 0) {
    return { x, y };
  }

  const minX = available.x + margin;
  const minY = available.y + margin;
  const maxX = Math.max(minX, available.x + available.width - width - margin);
  const maxY = Math.max(minY, available.y + available.height - height - margin);

  return {
    x: Math.max(minX, Math.min(x, maxX)),
    y: Math.max(minY, Math.min(y, maxY)),
  };
}

// ---------------------------------------------------------------------------
// Overlay internal layout calculations (mirroring uimath/overlay_layout)
// ---------------------------------------------------------------------------

export interface TopRowInput {
  width: number;
  badgeShown: boolean;
  badgeWidth: number;
  listening: boolean;
  chipVisible: boolean;
  chipWidth: number;
  controlsClickable: boolean;
  controlsLeft: number;
}

export function topRowSpan(input: TopRowInput): { left: number; right: number } {
  const left = input.badgeShown
    ? OVERLAY_BADGE_MARGIN + input.badgeWidth + 8
    : OVERLAY_TEXT_MARGIN;
  let right = input.width - 4;
  if (input.listening && input.chipVisible) {
    right = input.width - OVERLAY_BADGE_MARGIN - input.chipWidth;
  }
  if (input.controlsClickable) {
    right = Math.min(right, input.controlsLeft);
  }
  return { left, right: right - 8 };
}

export function liveSharesTopRow(
  input: TopRowInput,
  liveLabelWidth: number | null
): boolean {
  const { left, right } = topRowSpan(input);
  const label = liveLabelWidth !== null ? liveLabelWidth + 10 : 0;
  return right - left >= label + OVERLAY_HEADER_LOOK_MIN_WIDTH;
}

export interface SmallLookTransform {
  clip: Rect2D;
  originX: number;
  originY: number;
  scaleX: number;
  scaleY: number;
  bandWidth: number | null;
}

export function computeSmallLookTransform(
  mode: SmallLookMode,
  area: Rect2D,
  overlayWidth = OVERLAY_WIDTH
): SmallLookTransform {
  const baseScale = area.height / OVERLAY_LOOK_HEIGHT;

  if (mode === "fit") {
    const scale = Math.min(baseScale, area.width / overlayWidth);
    return {
      clip: area,
      originX: area.x + (area.width - overlayWidth * scale) / 2,
      originY: area.y + (area.height - OVERLAY_LOOK_HEIGHT * scale) / 2,
      scaleX: scale,
      scaleY: scale,
      bandWidth: null,
    };
  }

  if (mode === "squash") {
    return {
      clip: area,
      originX: area.x,
      originY: area.y,
      scaleX: 1.0,
      scaleY: baseScale,
      bandWidth: area.width,
    };
  }

  // "shrink"
  return {
    clip: area,
    originX: area.x,
    originY: area.y,
    scaleX: baseScale,
    scaleY: baseScale,
    bandWidth: area.width / Math.max(0.01, baseScale),
  };
}
