import { describe, expect, it } from "vitest";
import { desktopZoom } from "../lib/platform";

describe("Windows desktop layout", () => {
  it.each([1, 1.25, 1.5, 2])("preserves %sx monitor DPI", (dpi) => {
    expect(desktopZoom(dpi, dpi)).toBe(1);
    expect(desktopZoom(dpi, dpi * 1.25)).toBeCloseTo(0.8);
    expect(1068 / desktopZoom(dpi, dpi * 1.25)).toBeCloseTo(1335);
  });
  it("does not magnify a smaller, rounded or missing ratio", () => {
    expect(desktopZoom(1.5, 1.25)).toBe(1);
    expect(desktopZoom(1.5, 1.501)).toBe(1);
    expect(desktopZoom(0, 1)).toBe(1);
    expect(desktopZoom(1, NaN)).toBe(1);
  });
});
