import type { SnapAnnotationItem as Mark, SnapPoint as Point, SnapTool } from "../components/SnapCanvas";
import type { CaptureRegion as Rect } from "./ipc";
import { inBounds, snapPoint } from "./snapSelection";

export type MarkupHistory = { items: Mark[]; undo: Mark[][]; redo: Mark[][]; origin: Point };

// Marks stay anchored to the frozen screen when a crop moves, including
// earlier versions that can still be reached with Undo and Redo.
export function historyAt(loaded: MarkupHistory | null | undefined, origin: Point): MarkupHistory {
  if (!loaded) return { origin, items: [], undo: [], redo: [] };
  const dx = loaded.origin.x - origin.x, dy = loaded.origin.y - origin.y;
  if (!dx && !dy) return loaded;
  const move = ({ x, y }: Point) => ({ x: x + dx, y: y + dy });
  const cache = new Map<Mark, Mark>();
  const shift = (items: Mark[]) => items.map(mark => {
    const found = cache.get(mark);
    if (found) return found;
    const result = { ...mark, start: move(mark.start), end: move(mark.end), points: mark.points?.map(move) };
    cache.set(mark, result);
    return result;
  });
  return { origin, items: shift(loaded.items), undo: loaded.undo.map(shift), redo: loaded.redo.map(shift) };
}

export function changeHistory(state: MarkupHistory, action: "undo" | "redo" | Mark[]): MarkupHistory {
  const { undo, redo, items } = state;
  if (Array.isArray(action)) return { ...state, items: action, undo: [...undo, items], redo: [] };
  const last = state[action].at(-1);
  if (!last) return state;
  return action === "undo"
    ? { ...state, items: last, undo: undo.slice(0, -1), redo: [...redo, items] }
    : { ...state, items: last, undo: [...undo, items], redo: redo.slice(0, -1) };
}

export function arrowControl(a: Point, b: Point): Point {
  const dx = b.x - a.x, dy = b.y - a.y;
  const length = Math.hypot(dx, dy) || 1;
  const flip = -dx / length > 0.2 || (Math.abs(dx / length) <= 0.2 && dy > 0);
  const bend = Math.min(length * 0.1, 26) / length * (flip ? -1 : 1);
  return { x: (a.x + b.x) / 2 + dy * bend, y: (a.y + b.y) / 2 - dx * bend };
}

export function tagInk(color: string) {
  const [r, g, b] = [1, 3, 5].map(i => {
    const c = Number.parseInt(color.slice(i, i + 2), 16) / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.3 ? "#fff" : "#2a1a06";
}

export function markedPoint(p: Point, area: Rect, targets: Rect[], enabled: boolean) {
  const point = inBounds(enabled ? snapPoint(p, [area, ...targets]) : p, area);
  return { point, snappedX: point.x === p.x ? null : point.x, snappedY: point.y === p.y ? null : point.y };
}

// Scale the constrained line to fit. Clipping each axis separately would turn
// a square into a rectangle or change the angle of a Shift-constrained arrow.
export function fitEndpoint(a: Point, b: Point, area: Rect): Point {
  const dx = b.x - a.x, dy = b.y - a.y;
  const ratio = (from: number, delta: number, size: number) =>
    delta > 1e-6 ? (size - from) / delta : delta < -1e-6 ? -from / delta : 1;
  const scale = Math.min(1, ratio(a.x, dx, area.width), ratio(a.y, dy, area.height));
  return { x: a.x + scale * dx, y: a.y + scale * dy };
}

export function meaningfulMark(tool: SnapTool, a: Point, b: Point) {
  if (["pen", "highlight", "step", "text"].includes(tool)) return true;
  const dx = Math.abs(b.x - a.x), dy = Math.abs(b.y - a.y);
  if (tool === "redact") return dx >= 3 && dy >= 3;
  return Math.hypot(dx, dy) >= 6 && (tool === "arrow" || (dx >= 3 && dy >= 3));
}
