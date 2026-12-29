import { describe, expect, it } from "vitest";
import {
  clampRectToAvailable,
  computeSmallLookTransform,
  computeTargetOverlayHeight,
  createParkingState,
  findMonitorForPoint,
  headerHeight,
  liveSharesTopRow,
  maxHeightForAnchor,
  parkOverlay,
  preferredOverlayPosition,
  resolveAnchorPosition,
  topRowInUse,
  unparkOverlay,
  type MonitorWorkArea,
} from "../overlays/overlayPosition";
import {
  OVERLAY_BASE_HEIGHT,
  OVERLAY_HEADER_HEIGHT,
  OVERLAY_LIVE_ROW,
  OVERLAY_WIDTH,
} from "../overlays/types";

const WORK_AREA = { x: 0, y: 0, width: 1920, height: 1040 };

describe("overlays/overlayPosition.ts", () => {
  it("clamps overlay rects completely inside monitor work area", () => {
    const clampedTopLeft = clampRectToAvailable(-50, -20, 300, 80, WORK_AREA, 8);
    expect(clampedTopLeft).toEqual({ x: 8, y: 8 });

    const clampedBottomRight = clampRectToAvailable(1800, 1020, 300, 80, WORK_AREA, 8);
    expect(clampedBottomRight).toEqual({ x: 1920 - 300 - 8, y: 1040 - 80 - 8 });
  });

  it("flips preferredOverlayPosition above/left when near screen edges", () => {
    const nearCorner = preferredOverlayPosition(
      { x: 1850, y: 990 },
      300,
      80,
      WORK_AREA,
      10,
      8
    );
    expect(nearCorner.x).toBe(1850 - 300 - 10);
    expect(nearCorner.y).toBe(990 - 80 - 10);
  });

  it("computes maxHeightForAnchor from the larger of above/below space", () => {
    const h = maxHeightForAnchor({ x: 500, y: 200 }, WORK_AREA, 400);
    expect(h).toBe(400);

    const tinyWork = { x: 0, y: 0, width: 800, height: 300 };
    const hTiny = maxHeightForAnchor({ x: 400, y: 150 }, tinyWork, 400, 10, 8);
    expect(hTiny).toBe(132);
  });

  it("finds the monitor containing a point and falls back to primary", () => {
    const monitors: MonitorWorkArea[] = [
      { id: "left", available: { x: -1920, y: 0, width: 1920, height: 1080 } },
      { id: "primary", available: WORK_AREA, isPrimary: true },
    ];
    expect(findMonitorForPoint({ x: -500, y: 200 }, monitors)?.id).toBe("left");
    expect(findMonitorForPoint({ x: 500, y: 200 }, monitors)?.id).toBe("primary");
    expect(findMonitorForPoint({ x: 9999, y: 9999 }, monitors)?.id).toBe("primary");
    expect(findMonitorForPoint({ x: 0, y: 0 }, [])).toBeNull();
  });

  it("resolves top, bottom, remembered, and cursor anchor positions", () => {
    const size = { width: OVERLAY_WIDTH, height: OVERLAY_BASE_HEIGHT };
    const top = resolveAnchorPosition({ mode: "top", size, available: WORK_AREA });
    expect(top.x).toBe((1920 - OVERLAY_WIDTH) / 2);
    expect(top.y).toBeLessThan(60);

    const bottom = resolveAnchorPosition({ mode: "bottom", size, available: WORK_AREA });
    expect(bottom.x).toBe((1920 - OVERLAY_WIDTH) / 2);
    expect(bottom.y).toBeGreaterThan(900);

    const remembered = resolveAnchorPosition({
      mode: "remembered",
      size,
      available: WORK_AREA,
      remembered: { x: 420, y: 310 },
    });
    expect(remembered).toEqual({ x: 420, y: 310 });
  });

  it("parks into top-left corner and restores clamped position on unpark", () => {
    const initial = createParkingState();
    const parked = parkOverlay(initial, { x: 640, y: 520 }, WORK_AREA);
    expect(parked.parking.parked).toBe(true);
    expect(parked.position.x).toBeLessThan(50);
    expect(parked.position.y).toBeLessThan(50);

    const restored = unparkOverlay(
      parked.parking,
      { width: 300, height: 80 },
      WORK_AREA
    );
    expect(restored.parking.parked).toBe(false);
    expect(restored.position).toEqual({ x: 640, y: 520 });
  });

  it("calculates top row sharing, header height, small-look transforms, and target height", () => {
    const wideInput = {
      width: 300,
      badgeShown: false,
      badgeWidth: 0,
      listening: true,
      chipVisible: false,
      chipWidth: 0,
      controlsClickable: false,
      controlsLeft: 300,
    };
    expect(topRowInUse(wideInput)).toBe(false);
    expect(liveSharesTopRow(wideInput, 60)).toBe(true);
    expect(headerHeight(wideInput, 60)).toBe(OVERLAY_HEADER_HEIGHT);

    const crowdedInput = {
      ...wideInput,
      badgeShown: true,
      badgeWidth: 120,
      chipVisible: true,
      chipWidth: 60,
    };
    expect(topRowInUse(crowdedInput)).toBe(true);
    expect(liveSharesTopRow(crowdedInput, 100)).toBe(false);
    expect(headerHeight(crowdedInput, 100)).toBe(OVERLAY_HEADER_HEIGHT + OVERLAY_LIVE_ROW);

    const fit = computeSmallLookTransform("fit", { x: 0, y: 0, width: 120, height: 22 });
    expect(fit.scaleX).toBe(fit.scaleY);
    expect(fit.bandWidth).toBeNull();

    const targetH = computeTargetOverlayHeight({
      hasWords: true,
      topBand: 0,
      aboveMargin: 36,
      belowMargin: 12,
      measuredTextHeight: 140,
      maxHeight: 400,
    });
    expect(targetH).toBe(188);
  });
});
