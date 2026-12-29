import { useLayoutEffect, useRef } from "react";
import type { CaptureRegion as Rect, SnapRedactStyle } from "../lib/ipc";
import "./Redaction.css";

const styles = [
  ["blackout", "Blackout", "Cover with a solid, opaque rectangle"],
  ["blur", "Blur", "Soften details. Use Blackout for sensitive information."],
  ["pixelate", "Pixelate", "Replace details with colored blocks. Use Blackout for sensitive information."],
] as const;

export function RedactionStyles({ value, onChange }: {
  value: SnapRedactStyle;
  onChange: (style: SnapRedactStyle) => void;
}) {
  return <div className="redact-styles" role="group" aria-label="Redaction style">
    {styles.map(([style, label, tip]) => <button type="button" key={style} title={tip}
      aria-pressed={style === value} onClick={() => onChange(style)}>{label}</button>)}
  </div>;
}

type Source = HTMLCanvasElement | HTMLImageElement;

// Match Qt's aligned logical bounds, then round outwards in device space.
export function redactBounds(r: Rect, scaleX: number, scaleY: number, dpr: number): Rect {
  const left = Math.floor((Math.floor(r.x * scaleX / dpr) - 1) * dpr);
  const top = Math.floor((Math.floor(r.y * scaleY / dpr) - 1) * dpr);
  const right = Math.ceil((Math.ceil((r.x + r.width) * scaleX / dpr) + 1) * dpr);
  const bottom = Math.ceil((Math.ceil((r.y + r.height) * scaleY / dpr) + 1) * dpr);
  return { x: left, y: top, width: right - left, height: bottom - top };
}

// All rectangles here are in device pixels. Only the intermediate reduced
// images need extra canvases, even when saving a full-resolution screenshot.
export function paintRedaction(ctx: CanvasRenderingContext2D, style: SnapRedactStyle,
  rect: Rect, dpr: number, source: Source = ctx.canvas, offsetX = 0, offsetY = 0) {
  const left = Math.max(0, rect.x), top = Math.max(0, rect.y);
  const right = Math.min(source.width, rect.x + rect.width);
  const bottom = Math.min(source.height, rect.y + rect.height);
  if (left >= right || top >= bottom) return;
  ctx.save();
  ctx.resetTransform();
  const x = left - offsetX, y = top - offsetY;
  const width = right - left, height = bottom - top;
  try {
    ctx.beginPath();
    ctx.rect(x, y, width, height);
    ctx.clip();
    if (style !== "blackout") {
      const blur = style === "blur";
      const pad = blur ? Math.max(6, Math.round(24 * dpr)) : 0;
      const px = Math.max(0, left - pad), py = Math.max(0, top - pad);
      const w = Math.min(source.width, right + pad) - px;
      const h = Math.min(source.height, bottom + pad) - py;
      const shrink = (input: Source, factor: number, crop = false) => {
        const result = document.createElement("canvas");
        result.width = Math.max(1, Math.round(w / factor));
        result.height = Math.max(1, Math.round(h / factor));
        const out = result.getContext("2d", { alpha: false });
        if (!out) throw new Error("No drawing surface");
        out.imageSmoothingQuality = "high";
        if (crop) out.drawImage(input, px, py, w, h, 0, 0, result.width, result.height);
        else out.drawImage(input, 0, 0, result.width, result.height);
        return result;
      };
      const small = shrink(source, blur ? 4 * dpr : Math.max(2, Math.round(14 * dpr)), true);
      if (blur) {
        const low = shrink(small, 18 * dpr);
        small.getContext("2d")!.drawImage(low, 0, 0, small.width, small.height);
      }
      ctx.imageSmoothingEnabled = blur;
      ctx.drawImage(small, px - offsetX, py - offsetY, w, h);
      return;
    }
  } catch {
    // Allocation failures must never leave private details visible.
  } finally {
    ctx.restore();
  }
  ctx.save();
  ctx.resetTransform();
  ctx.fillStyle = "#181a20";
  ctx.fillRect(x, y, width, height);
  ctx.restore();
}

export function LiveRedaction({ rect, style, source, scale, screenWidth, screenHeight }: {
  rect: Rect; style: SnapRedactStyle; source?: HTMLImageElement; scale: number;
  screenWidth: number; screenHeight: number;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const box = redactBounds(rect, scale, scale, scale);
  const { x, y, width, height } = box;
  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas || !source || style === "blackout") return;
    const factor = source.width / screenWidth;
    const fy = source.height / screenHeight;
    const patch = {
      x: Math.floor(x * factor), y: Math.floor(y * fy),
      width: Math.ceil((x + width) * factor) - Math.floor(x * factor),
      height: Math.ceil((y + height) * fy) - Math.floor(y * fy),
    };
    canvas.width = patch.width;
    canvas.height = patch.height;
    const ctx = canvas.getContext("2d");
    if (ctx) paintRedaction(ctx, style, patch, scale * factor, source, patch.x, patch.y);
  }, [x, y, width, height, source, scale, screenWidth, screenHeight, style]);
  const bounds = { x: x / scale, y: y / scale, width: width / scale, height: height / scale };
  return <g>
    <rect {...bounds} fill="#181a20" shapeRendering="crispEdges"/>
    {source && style !== "blackout" && <foreignObject {...bounds}>
      <canvas ref={ref} style={{ display: "block", width: "100%", height: "100%", imageRendering: style === "pixelate" ? "pixelated" : "auto" }}/>
    </foreignObject>}
  </g>;
}
