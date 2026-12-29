import { describe, expect, it } from "vitest";
import { arrowControl, changeHistory, fitEndpoint, historyAt, markedPoint, meaningfulMark, tagInk } from "../lib/snapMarkup";
import { resolveSnapShortcut, type SnapAnnotationItem } from "../components/SnapCanvas";

describe("frozen screenshot markup", () => {
  const area = { x: 0, y: 0, width: 200, height: 400 };
  const p = { x: 46, y: 76 };

  it("translates pen points, undo and redo together when the selection changes", () => {
    const pen: SnapAnnotationItem = {
      id: "pen", tool: "pen", start: p, end: p, points: [p], strokeWidth: 4, color: "#ff4f3a",
    };
    const first = changeHistory(historyAt(null, { x: 20, y: 40 }), [pen]);
    const erased = changeHistory(first, []);
    const cropped = historyAt(erased, { x: 55, y: 80 });
    const restored = changeHistory(cropped, "undo");
    expect(restored.items[0].start).toEqual({ x: 11, y: 36 });
    expect(restored.items[0].points).toEqual([{ x: 11, y: 36 }]);
    expect(changeHistory(restored, "redo").items).toEqual([]);
    expect(changeHistory(restored, [pen]).redo).toEqual([]);
    expect(first.items[0].points).toEqual([p]);
  });

  it("only attracts to a known edge and respects the bypass switch", () => {
    const target = { x: 50, y: 80, width: 100, height: 250 };
    expect(markedPoint(p, area, [], true).point).toEqual(p);
    expect(markedPoint(p, area, [target], true).point).toEqual({ x: 50, y: 80 });
    expect(markedPoint(p, area, [target], false).point).toEqual(p);
    expect(fitEndpoint({ x: 180, y: 30 }, { x: 260, y: 110 }, area)).toEqual({ x: 200, y: 50 });
  });

  it("retains taps and small redactions but rejects tiny shape drags", () => {
    for (const tool of ["pen", "highlight", "text", "step"] as const) expect(meaningfulMark(tool, p, p)).toBe(true);
    const end = { x: p.x + 3, y: p.y + 3 };
    expect(meaningfulMark("redact", p, end)).toBe(true);
    for (const tool of ["arrow", "box", "ellipse"] as const) expect(meaningfulMark(tool, p, end)).toBe(false);
    expect(resolveSnapShortcut("h", false, true)).toBeNull();
    expect(resolveSnapShortcut("s", true, false)).toBeNull();
  });

  it("bows arrows upward and vertical arrows leftward regardless of direction", () => {
    const origin = { x: 0, y: 0 }, right = { x: 200, y: 0 }, down = { x: 0, y: 200 };
    expect(arrowControl(origin, right)).toEqual({ x: 100, y: -20 });
    expect(arrowControl(right, origin)).toEqual(arrowControl(origin, right));
    expect(arrowControl(origin, down)).toEqual({ x: -20, y: 100 });
    expect(arrowControl(down, origin)).toEqual(arrowControl(origin, down));
    expect(tagInk("#ff4f3a")).toBe("#fff");
    expect(tagInk("#f5a524")).toBe("#2a1a06");
  });
});

