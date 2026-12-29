import type { CaptureRegion as Rect } from "./ipc";
export type Point = { x: number; y: number };

export function selection(a: Point, b: Point): Rect {
  return { x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(b.x - a.x), height: Math.abs(b.y - a.y) };
}

// Match ow_walkthrough::snap::snap_point in viewport units. Prefer corners
// over single edges and break ties by distance, then front-to-back order.
export function snapPoint(p: Point, targets: Rect[]): Point {
  let best = p;
  let axes = 0;
  let distance = Infinity;
  for (const { x, y, width, height } of targets) {
    if (width <= 0 || height <= 0 || p.x < x - 10 || p.x > x + width + 10 || p.y < y - 10 || p.y > y + height + 10) continue;
    const edgeX = p.x - x <= width / 2 ? x : x + width;
    const edgeY = p.y - y <= height / 2 ? y : y + height;
    const dx = Math.abs(edgeX - p.x), dy = Math.abs(edgeY - p.y);
    const n = Number(dx <= 10) + Number(dy <= 10);
    const d = (dx <= 10 ? dx : 0) + (dy <= 10 ? dy : 0);
    if (n > axes || (n === axes && d < distance)) {
      best = { x: dx <= 10 ? edgeX : p.x, y: dy <= 10 ? edgeY : p.y };
      axes = n;
      distance = d;
    }
  }
  return best;
}

export function inBounds(p: Point, area: Rect): Point {
  return {
    x: Math.max(0, Math.min(area.width, p.x)),
    y: Math.max(0, Math.min(area.height, p.y)),
  };
}

// Round each edge independently to avoid seams on fractional scale factors.
export function imageRect(rect: Rect, view: Rect, imageWidth: number, imageHeight: number): Rect {
  const project = (x: number, y: number) => ({
    x: Math.round(x / view.width * imageWidth), y: Math.round(y / view.height * imageHeight),
  });
  return selection(project(rect.x, rect.y), project(rect.x + rect.width, rect.y + rect.height));
}
