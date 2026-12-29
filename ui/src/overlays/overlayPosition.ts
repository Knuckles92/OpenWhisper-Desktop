/**
 * Multi-monitor screen-edge positioning, parking/unparking, and overlay layout math.
 *
 * Mirrors:
 * - ui_qt/utils/overlay_position.py
 * - src/uimath/overlay_layout.h & overlay_layout.cpp
 */

import {
  OVERLAY_BADGE_HEIGHT,
  OVERLAY_BADGE_MARGIN,
  OVERLAY_BASE_HEIGHT,
  OVERLAY_HEADER_HEIGHT,
  OVERLAY_HEADER_LOOK_HEIGHT,
  OVERLAY_HEADER_LOOK_MIN_WIDTH,
  OVERLAY_LIVE_ROW,
  OVERLAY_LOOK_HEIGHT,
  OVERLAY_PARK_MARGIN,
  OVERLAY_STATUS_FROM_BOTTOM,
  OVERLAY_STATUS_HEIGHT,
  OVERLAY_STREAMING_MAX_HEIGHT,
  OVERLAY_TEXT_MARGIN,
  OVERLAY_TOP_ROW,
  OVERLAY_WIDTH,
  type OverlayAnchorMode,
  type OverlayPreviewLayout,
  type Point2D,
  type Rect2D,
  type Size2D,
  type SmallLookMode,
} from "./types";

export const DEFAULT_ANCHOR_OFFSET = 10;
export const DEFAULT_SCREEN_MARGIN = 8;

export interface MonitorWorkArea {
  id: string;
  available: Rect2D;
  scaleFactor?: number;
  isPrimary?: boolean;
}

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

/**
 * Pick an on-screen position near a cursor anchor, flipping above/left when
 * below-right would overflow, then clamping to available geometry.
 */
export function preferredOverlayPosition(
  anchor: Point2D,
  width: number,
  height: number,
  available: Rect2D,
  offset = DEFAULT_ANCHOR_OFFSET,
  margin = DEFAULT_SCREEN_MARGIN
): Point2D {
  let x = anchor.x + offset;
  let y = anchor.y + offset;

  const rightLimit = available.x + available.width - margin;
  const bottomLimit = available.y + available.height - margin;

  if (x + width > rightLimit) {
    x = anchor.x - width - offset;
  }
  if (y + height > bottomLimit) {
    y = anchor.y - height - offset;
  }

  return clampRectToAvailable(x, y, width, height, available, margin);
}

/**
 * Tallest overlay height that can fit near an anchor (above or below).
 */
export function maxHeightForAnchor(
  anchor: Point2D,
  available: Rect2D,
  configuredMax = OVERLAY_STREAMING_MAX_HEIGHT,
  offset = DEFAULT_ANCHOR_OFFSET,
  margin = DEFAULT_SCREEN_MARGIN
): number {
  if (available.height <= 0) {
    return Math.max(1, configuredMax);
  }
  const below = available.y + available.height - margin - (anchor.y + offset);
  const above = anchor.y - offset - (available.y + margin);
  const room = Math.max(below, above);
  return Math.max(1, Math.min(configuredMax, room));
}

/**
 * Resolve which monitor contains `point`, falling back to primary or first monitor.
 */
export function findMonitorForPoint(
  point: Point2D,
  monitors: readonly MonitorWorkArea[]
): MonitorWorkArea | null {
  if (monitors.length === 0) return null;
  for (const mon of monitors) {
    const r = mon.available;
    if (
      point.x >= r.x &&
      point.x < r.x + r.width &&
      point.y >= r.y &&
      point.y < r.y + r.height
    ) {
      return mon;
    }
  }
  return monitors.find((m) => m.isPrimary) ?? monitors[0];
}

/**
 * Compute top-left position for any placement mode: top, bottom, cursor, or remembered.
 */
export function resolveAnchorPosition(options: {
  mode: OverlayAnchorMode;
  size: Size2D;
  available: Rect2D;
  cursor?: Point2D | null;
  remembered?: Point2D | null;
  margin?: number;
  offset?: number;
}): Point2D {
  const {
    mode,
    size,
    available,
    cursor = null,
    remembered = null,
    margin = OVERLAY_PARK_MARGIN,
    offset = DEFAULT_ANCHOR_OFFSET,
  } = options;

  switch (mode) {
    case "top": {
      const x = available.x + Math.round((available.width - size.width) / 2);
      const y = available.y + margin;
      return clampRectToAvailable(x, y, size.width, size.height, available, DEFAULT_SCREEN_MARGIN);
    }
    case "bottom": {
      const x = available.x + Math.round((available.width - size.width) / 2);
      const y = available.y + available.height - size.height - margin;
      return clampRectToAvailable(x, y, size.width, size.height, available, DEFAULT_SCREEN_MARGIN);
    }
    case "remembered": {
      if (remembered) {
        return clampRectToAvailable(
          remembered.x,
          remembered.y,
          size.width,
          size.height,
          available,
          DEFAULT_SCREEN_MARGIN
        );
      }
      // Fallback to bottom-center if no position was saved yet.
      const x = available.x + Math.round((available.width - size.width) / 2);
      const y = available.y + available.height - size.height - margin;
      return clampRectToAvailable(x, y, size.width, size.height, available, DEFAULT_SCREEN_MARGIN);
    }
    case "cursor":
    default: {
      const anchor = cursor ?? {
        x: available.x + Math.round(available.width / 2),
        y: available.y + Math.round(available.height / 2),
      };
      return preferredOverlayPosition(
        anchor,
        size.width,
        size.height,
        available,
        offset,
        DEFAULT_SCREEN_MARGIN
      );
    }
  }
}

/**
 * Park position in the top-left corner of the work area (used during Walkthroughs / Snap).
 */
export function parkedCornerPosition(
  available: Rect2D,
  margin = OVERLAY_PARK_MARGIN
): Point2D {
  return {
    x: available.x + margin,
    y: available.y + margin,
  };
}

export interface ParkingState {
  parked: boolean;
  unparkedAt: Point2D | null;
  cornered: boolean;
  dragged: boolean;
}

export function createParkingState(): ParkingState {
  return {
    parked: false,
    unparkedAt: null,
    cornered: false,
    dragged: false,
  };
}

export function parkOverlay(
  parking: ParkingState,
  currentPos: Point2D,
  available: Rect2D
): { parking: ParkingState; position: Point2D } {
  const unparkedAt = parking.unparkedAt ?? { ...currentPos };
  return {
    parking: {
      ...parking,
      parked: true,
      unparkedAt,
    },
    position: parkedCornerPosition(available),
  };
}

export function unparkOverlay(
  parking: ParkingState,
  size: Size2D,
  available: Rect2D
): { parking: ParkingState; position: Point2D | null } {
  if (!parking.unparkedAt) {
    return { parking: { ...parking, parked: false }, position: null };
  }
  const restored = clampRectToAvailable(
    parking.unparkedAt.x,
    parking.unparkedAt.y,
    size.width,
    size.height,
    available
  );
  return {
    parking: {
      ...parking,
      parked: false,
      unparkedAt: null,
    },
    position: restored,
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

export function topRowInUse(input: TopRowInput): boolean {
  return (
    input.badgeShown ||
    (input.listening && input.chipVisible) ||
    input.controlsClickable
  );
}

export function bandTop(input: TopRowInput): number {
  return topRowInUse(input) ? OVERLAY_TOP_ROW : 0;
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

export function headerHeight(
  input: TopRowInput,
  liveLabelWidth: number | null
): number {
  return liveSharesTopRow(input, liveLabelWidth)
    ? OVERLAY_HEADER_HEIGHT
    : OVERLAY_HEADER_HEIGHT + OVERLAY_LIVE_ROW;
}

export function previewTextMargins(
  layout: OverlayPreviewLayout,
  baseHeight: number,
  hasTopRow: boolean,
  computedHeaderHeight: number
): { above: number; below: number } {
  if (layout === "footer") {
    const above = hasTopRow ? OVERLAY_BADGE_MARGIN + OVERLAY_BADGE_HEIGHT + 8 : 10;
    return { above, below: baseHeight + 4 };
  }
  return { above: computedHeaderHeight + 6, below: 12 };
}

export function statusRect(options: {
  hasWords: boolean;
  layout: OverlayPreviewLayout;
  width: number;
  height: number;
  topBand: number;
  baseHeight: number;
  headerRoom: Rect2D;
}): Rect2D {
  const { hasWords, layout, width, height, topBand, baseHeight, headerRoom } = options;
  if (hasWords) {
    if (layout === "footer") {
      return {
        x: 0,
        y: height - OVERLAY_STATUS_FROM_BOTTOM,
        width,
        height: OVERLAY_STATUS_HEIGHT,
      };
    }
    return {
      x: headerRoom.x - 12,
      y: headerRoom.y,
      width: headerRoom.width + 24,
      height: headerRoom.height,
    };
  }
  return {
    x: 0,
    y: topBand + baseHeight - OVERLAY_STATUS_FROM_BOTTOM,
    width,
    height: OVERLAY_STATUS_HEIGHT,
  };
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

export function computeTargetOverlayHeight(options: {
  hasWords: boolean;
  baseHeight?: number;
  topBand: number;
  maxHeight?: number;
  aboveMargin: number;
  belowMargin: number;
  measuredTextHeight: number;
}): number {
  const {
    hasWords,
    baseHeight = OVERLAY_BASE_HEIGHT,
    topBand,
    maxHeight = OVERLAY_STREAMING_MAX_HEIGHT,
    aboveMargin,
    belowMargin,
    measuredTextHeight,
  } = options;

  if (!hasWords) {
    return baseHeight + topBand;
  }
  return Math.min(
    maxHeight,
    Math.max(baseHeight, Math.ceil(aboveMargin + measuredTextHeight + belowMargin))
  );
}

export function effectiveStreamingMaxHeight(options: {
  baseHeight?: number;
  configuredMax?: number;
  placed: boolean;
  currentY: number;
  screenAvailable: Rect2D | null;
  anchor: Point2D | null;
}): number {
  const {
    baseHeight = OVERLAY_BASE_HEIGHT,
    configuredMax = OVERLAY_STREAMING_MAX_HEIGHT,
    placed,
    currentY,
    screenAvailable,
    anchor,
  } = options;

  if (placed && screenAvailable) {
    const room = screenAvailable.y + screenAvailable.height - DEFAULT_SCREEN_MARGIN - currentY;
    return Math.max(baseHeight, Math.min(configuredMax, room));
  }
  if (!screenAvailable || !anchor) {
    return configuredMax;
  }
  return Math.max(baseHeight, maxHeightForAnchor(anchor, screenAvailable, configuredMax));
}

export function repositionNearAnchor(options: {
  preview?: boolean;
  overlaySize: Size2D;
  placed: boolean;
  current: Point2D;
  screenAvailable: Rect2D | null;
  cornered: boolean;
  anchor: Point2D | null;
  anchorMode?: OverlayAnchorMode;
  remembered?: Point2D | null;
}): Point2D | null {
  const {
    preview = false,
    overlaySize,
    placed,
    current,
    screenAvailable,
    cornered,
    anchor,
    anchorMode = "cursor",
    remembered = null,
  } = options;

  if (preview) return null;

  if (placed) {
    if (!screenAvailable) return current;
    return clampRectToAvailable(
      current.x,
      current.y,
      overlaySize.width,
      overlaySize.height,
      screenAvailable
    );
  }

  if (cornered && screenAvailable) {
    return parkedCornerPosition(screenAvailable);
  }

  if (!screenAvailable) {
    if (anchor) {
      return {
        x: anchor.x + DEFAULT_ANCHOR_OFFSET,
        y: anchor.y + DEFAULT_ANCHOR_OFFSET,
      };
    }
    return current;
  }

  return resolveAnchorPosition({
    mode: anchorMode,
    size: overlaySize,
    available: screenAvailable,
    cursor: anchor,
    remembered,
  });
}

export { OVERLAY_HEADER_LOOK_HEIGHT };
