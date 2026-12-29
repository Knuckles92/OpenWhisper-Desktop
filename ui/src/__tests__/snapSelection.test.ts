import { describe, expect, it } from "vitest";
import { imageRect, inBounds, selection, snapPoint } from "../lib/snapSelection";

describe("screenshot selection", () => {
  const view = { x: 0, y: 0, width: 1536, height: 864 };

  it("clips a backwards drag to the viewport", () => {
    expect(selection(inBounds({ x: 1600, y: 871 }, view), inBounds({ x: -5, y: 100 }, view)))
      .toEqual({ x: 0, y: 100, width: 1536, height: 764 });
  });

  it("rounds the edges of adjoining crops at fractional scale without a seam", () => {
    const left = imageRect({ ...view, width: 401 }, view, 1920, 1080);
    const right = imageRect({ ...view, x: 401, width: 1135 }, view, 1920, 1080);
    expect(left.width).toBe(right.x);
    expect(right.x + right.width).toBe(1920);
    expect(right.height).toBe(1080);
    expect(imageRect({ x: 2, y: 6, width: 2, height: 2 }, view, 1920, 1080))
      .toEqual({ x: 3, y: 8, width: 2, height: 2 });
  });

  it("favors a nearby corner over a single edge and ignores distant windows", () => {
    const edge = { x: 102, y: 10, width: 700, height: 400 };
    const corner = { x: 110, y: 110, width: 500, height: 500 };
    expect(snapPoint({ x: 100, y: 100 }, [edge, corner])).toEqual({ x: 110, y: 110 });
    expect(snapPoint({ x: 103, y: 750 }, [edge, corner])).toEqual({ x: 103, y: 750 });
    expect(snapPoint({ x: 1531, y: 850 }, [view])).toEqual({ x: 1536, y: 850 });
  });

  it("uses the front window when two edges are equally close", () => {
    const front = { x: 200, y: 100, width: 600, height: 600 };
    const back = { ...front, x: 210 };
    expect(snapPoint({ x: 205, y: 150 }, [front, back])).toEqual({ x: 200, y: 150 });
  });
});
