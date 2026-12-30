import { describe, expect, it } from "vitest";
import {
  clampRectToAvailable,
  computeSmallLookTransform,
  liveSharesTopRow,
} from "../overlays/overlayPosition";

const WORK_AREA = { x: 0, y: 0, width: 1920, height: 1040 };

describe("overlays/overlayPosition.ts", () => {
  it("clamps overlay rects completely inside monitor work area", () => {
    const clampedTopLeft = clampRectToAvailable(-50, -20, 300, 80, WORK_AREA, 8);
    expect(clampedTopLeft).toEqual({ x: 8, y: 8 });

    const clampedBottomRight = clampRectToAvailable(1800, 1020, 300, 80, WORK_AREA, 8);
    expect(clampedBottomRight).toEqual({ x: 1920 - 300 - 8, y: 1040 - 80 - 8 });
  });

  it("calculates top row sharing and small-look transforms", () => {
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
    expect(liveSharesTopRow(wideInput, 60)).toBe(true);

    const crowdedInput = {
      ...wideInput,
      badgeShown: true,
      badgeWidth: 120,
      chipVisible: true,
      chipWidth: 60,
    };
    expect(liveSharesTopRow(crowdedInput, 100)).toBe(false);

    const fit = computeSmallLookTransform("fit", { x: 0, y: 0, width: 120, height: 22 });
    expect(fit.scaleX).toBe(fit.scaleY);
    expect(fit.bandWidth).toBeNull();
  });
});
