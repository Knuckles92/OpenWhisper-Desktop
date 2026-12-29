import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowUpRight,
  Circle,
  Crop,
  Download,
  EyeOff,
  Hash,
  Highlighter,
  ImagePlus,
  Magnet,
  PaintBucket,
  Pen,
  Pin,
  Redo2,
  Save,
  Square,
  Trash2,
  Type,
  Undo2,
  X,
} from "lucide-react";
import { Badge } from "./Badge";
import { getCoreSettings, patchCoreSettings, subscribeEvent, type SnapRedactStyle } from "../lib/ipc";
import { paintRedaction, redactBounds, RedactionStyles } from "./Redaction";

export type SnapTool =
  | "arrow"
  | "box"
  | "ellipse"
  | "step"
  | "text"
  | "pen"
  | "highlight"
  | "redact";

export interface SnapPoint {
  x: number;
  y: number;
}

export interface SnapRegionRect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export interface SnapAnnotationItem {
  id: string;
  tool: SnapTool;
  color: string;
  strokeWidth: number;
  start: SnapPoint;
  end: SnapPoint;
  points?: SnapPoint[];
  stepNumber?: number;
  text?: string;
  infill?: boolean;
  pinned?: boolean;
  redactStyle?: SnapRedactStyle;
}

export interface SnapCanvasProps {
  title?: string;
  initialImageUrl?: string;
  standalone?: boolean;
  saveLabel?: string;
  saveRef?: React.Ref<HTMLButtonElement>;
  autoMode?: boolean;
  initialRegionLimit?: SnapRegionRect | null;
  onRegionLimitChange?: (region: SnapRegionRect | null) => void;
  onSave?: (result: { dataUrl: string; summary: string; count: number }) => void | Promise<void>;
  onNotify?: (message: string) => void;
}

const INFILL_STORAGE_KEY = "openwhisper.snap.infill.v1";
const KEEP_MARKS_STORAGE_KEY = "openwhisper.snap.keep_marks.v1";

export const SNAP_CANVAS_W = 840;
export const SNAP_CANVAS_H = 480;

export const SNAP_COLOR_SWATCHES: ReadonlyArray<string> = [
  "#ff453a", // 1: Red
  "#ff9f0a", // 2: Amber
  "#30d158", // 3: Green
  "#0a84ff", // 4: Blue
  "#ffd60a",
  "#bf5af2",
  "#ffffff",
  "#111113",
];

export interface SnapGuides {
  xs: ReadonlyArray<number>;
  ys: ReadonlyArray<number>;
}

/** Built-in screen/window edge guides for edge snapping (S key). */
export const SNAP_DEFAULT_GUIDES: SnapGuides = {
  xs: [0, 44, SNAP_CANVAS_W / 2, SNAP_CANVAS_W - 44, SNAP_CANVAS_W],
  ys: [0, 38, 74, SNAP_CANVAS_H / 2, SNAP_CANVAS_H - 38, SNAP_CANVAS_H],
};

export const TOOL_ITEMS: ReadonlyArray<{
  id: SnapTool;
  label: string;
  shortcut: string;
  icon: typeof ArrowUpRight;
}> = [
  { id: "arrow", label: "Arrow", shortcut: "A", icon: ArrowUpRight },
  { id: "box", label: "Box", shortcut: "B", icon: Square },
  { id: "ellipse", label: "Ellipse", shortcut: "O", icon: Circle },
  { id: "pen", label: "Pen", shortcut: "P", icon: Pen },
  { id: "highlight", label: "Highlight", shortcut: "H", icon: Highlighter },
  { id: "text", label: "Text", shortcut: "T", icon: Type },
  { id: "step", label: "Step #", shortcut: "N", icon: Hash },
  { id: "redact", label: "Redact", shortcut: "R", icon: EyeOff },
];

/**
 * Constrain a dragged endpoint when Shift is held:
 * - box / ellipse -> perfect square / circle
 * - arrow -> snapped to nearest 45-degree angle
 */
export function constrainSnapPoint(
  tool: SnapTool,
  start: SnapPoint,
  end: SnapPoint,
  shiftKey: boolean
): SnapPoint {
  if (!shiftKey) return end;
  const dx = end.x - start.x;
  const dy = end.y - start.y;

  if (tool === "box" || tool === "ellipse") {
    const side = Math.max(Math.abs(dx), Math.abs(dy));
    return {
      x: start.x + (dx >= 0 ? side : -side),
      y: start.y + (dy >= 0 ? side : -side),
    };
  }

  if (tool === "arrow") {
    const len = Math.hypot(dx, dy);
    if (len < 1e-6) return end;
    const angle = Math.atan2(dy, dx);
    const step = Math.PI / 4; // 45 degrees
    const snappedAngle = Math.round(angle / step) * step;
    return {
      x: start.x + Math.cos(snappedAngle) * len,
      y: start.y + Math.sin(snappedAngle) * len,
    };
  }

  return end;
}

/**
 * Snap a point to nearby screen/window guide edges when snapping is enabled.
 */
export function applyEdgeSnap(
  point: SnapPoint,
  enabled: boolean,
  guides: SnapGuides = SNAP_DEFAULT_GUIDES,
  threshold = 12
): { point: SnapPoint; snappedX: number | null; snappedY: number | null } {
  if (!enabled) {
    return { point, snappedX: null, snappedY: null };
  }
  let x = point.x;
  let y = point.y;
  let snappedX: number | null = null;
  let snappedY: number | null = null;

  let bestDx = threshold + 1;
  for (const gx of guides.xs) {
    const d = Math.abs(point.x - gx);
    if (d <= threshold && d < bestDx) {
      bestDx = d;
      x = gx;
      snappedX = gx;
    }
  }

  let bestDy = threshold + 1;
  for (const gy of guides.ys) {
    const d = Math.abs(point.y - gy);
    if (d <= threshold && d < bestDy) {
      bestDy = d;
      y = gy;
      snappedY = gy;
    }
  }

  return { point: { x, y }, snappedX, snappedY };
}

export type SnapShortcutAction =
  | { kind: "tool"; tool: SnapTool }
  | { kind: "color"; index: number; color: string }
  | { kind: "toggle_snap" }
  | { kind: "toggle_infill" }
  | { kind: "toggle_keep_marks" }
  | { kind: "clear_marks" }
  | { kind: "undo" }
  | { kind: "redo" };

/**
 * Resolve keyboard shortcuts for SnapCanvas (`WT-31`, `WT-32`, `WT-43`).
 */
export function resolveSnapShortcut(
  key: string,
  modKey: boolean,
  shiftKey: boolean
): SnapShortcutAction | null {
  const lower = key.toLowerCase();
  if (modKey) {
    if (lower === "z" && !shiftKey) return { kind: "undo" };
    if (lower === "y" || (lower === "z" && shiftKey)) return { kind: "redo" };
    return null;
  }

  if (key === "F8") return { kind: "toggle_keep_marks" };
  if (key === "F9") return { kind: "clear_marks" };

  switch (lower) {
    case "a":
      return { kind: "tool", tool: "arrow" };
    case "b":
      return { kind: "tool", tool: "box" };
    case "o":
      return { kind: "tool", tool: "ellipse" };
    case "p":
      return { kind: "tool", tool: "pen" };
    case "h":
      return { kind: "tool", tool: "highlight" };
    case "t":
      return { kind: "tool", tool: "text" };
    case "n":
      return { kind: "tool", tool: "step" };
    case "r":
      return { kind: "tool", tool: "redact" };
    case "s":
      return { kind: "toggle_snap" };
    case "i":
      return { kind: "toggle_infill" };
    case "1":
    case "2":
    case "3":
    case "4": {
      const idx = Number(lower) - 1;
      return { kind: "color", index: idx, color: SNAP_COLOR_SWATCHES[idx] };
    }
    default:
      return null;
  }
}

function loadStoredBool(key: string, fallback: boolean): boolean {
  if (typeof window === "undefined") return fallback;
  try {
    const raw = window.localStorage?.getItem(key);
    if (raw === "1") return true;
    if (raw === "0") return false;
    return fallback;
  } catch {
    return fallback;
  }
}

function saveStoredBool(key: string, value: boolean): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage?.setItem(key, value ? "1" : "0");
  } catch {
    // Ignore storage errors
  }
}

function drawArrowHead(
  ctx: CanvasRenderingContext2D,
  from: SnapPoint,
  to: SnapPoint,
  size: number
) {
  const angle = Math.atan2(to.y - from.y, to.x - from.x);
  ctx.beginPath();
  ctx.moveTo(to.x, to.y);
  ctx.lineTo(
    to.x - size * Math.cos(angle - Math.PI / 6),
    to.y - size * Math.sin(angle - Math.PI / 6)
  );
  ctx.lineTo(
    to.x - size * Math.cos(angle + Math.PI / 6),
    to.y - size * Math.sin(angle + Math.PI / 6)
  );
  ctx.closePath();
  ctx.fill();
}

function drawAnnotation(ctx: CanvasRenderingContext2D, item: SnapAnnotationItem, dpr: number) {
  ctx.save();
  ctx.strokeStyle = item.color;
  ctx.fillStyle = item.color;
  ctx.lineWidth = item.strokeWidth;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  switch (item.tool) {
    case "arrow": {
      ctx.beginPath();
      ctx.moveTo(item.start.x, item.start.y);
      ctx.lineTo(item.end.x, item.end.y);
      ctx.stroke();
      drawArrowHead(ctx, item.start, item.end, Math.max(12, item.strokeWidth * 3.4));
      break;
    }
    case "box": {
      const x = Math.min(item.start.x, item.end.x);
      const y = Math.min(item.start.y, item.end.y);
      const w = Math.abs(item.end.x - item.start.x);
      const h = Math.abs(item.end.y - item.start.y);
      if (item.infill) {
        ctx.save();
        ctx.globalAlpha = 0.2;
        ctx.fillRect(x, y, w, h);
        ctx.restore();
      }
      ctx.strokeRect(x, y, w, h);
      break;
    }
    case "ellipse": {
      const cx = (item.start.x + item.end.x) / 2;
      const cy = (item.start.y + item.end.y) / 2;
      const rx = Math.max(1, Math.abs(item.end.x - item.start.x) / 2);
      const ry = Math.max(1, Math.abs(item.end.y - item.start.y) / 2);
      ctx.beginPath();
      ctx.ellipse(cx, cy, rx, ry, 0, 0, Math.PI * 2);
      if (item.infill) {
        ctx.save();
        ctx.globalAlpha = 0.2;
        ctx.fill();
        ctx.restore();
      }
      ctx.stroke();
      break;
    }
    case "highlight": {
      const x = Math.min(item.start.x, item.end.x);
      const y = Math.min(item.start.y, item.end.y);
      const w = Math.abs(item.end.x - item.start.x);
      const h = Math.abs(item.end.y - item.start.y);
      ctx.globalAlpha = 0.34;
      ctx.fillRect(x, y, w, h);
      break;
    }
    case "redact": {
      const transform = ctx.getTransform();
      const rect = redactBounds({
        x: Math.min(item.start.x, item.end.x), y: Math.min(item.start.y, item.end.y),
        width: Math.abs(item.end.x - item.start.x), height: Math.abs(item.end.y - item.start.y),
      }, transform.a, transform.d, dpr);
      paintRedaction(ctx, item.redactStyle ?? "blackout", rect, dpr);
      break;
    }
    case "pen": {
      const pts = item.points ?? [item.start, item.end];
      if (pts.length > 1) {
        ctx.beginPath();
        ctx.moveTo(pts[0].x, pts[0].y);
        for (let i = 1; i < pts.length; i++) {
          ctx.lineTo(pts[i].x, pts[i].y);
        }
        ctx.stroke();
      }
      break;
    }
    case "step": {
      const r = 15 + item.strokeWidth;
      ctx.beginPath();
      ctx.arc(item.start.x, item.start.y, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.lineWidth = 2;
      ctx.strokeStyle = "#ffffff";
      ctx.stroke();
      ctx.fillStyle = "#ffffff";
      ctx.font = `700 ${Math.round(r * 0.95)}px "Segoe UI", sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(item.stepNumber ?? 1), item.start.x, item.start.y + 1);
      break;
    }
    case "text": {
      const label = item.text || "Note";
      ctx.font = `600 ${14 + item.strokeWidth * 2}px "Segoe UI", sans-serif`;
      const metrics = ctx.measureText(label);
      const padX = 8;
      const padY = 5;
      const h = 20 + item.strokeWidth * 2;
      ctx.fillStyle = "rgba(18, 18, 22, 0.82)";
      ctx.beginPath();
      ctx.roundRect(
        item.start.x - padX,
        item.start.y - h / 2 - padY,
        metrics.width + padX * 2,
        h + padY * 2,
        6
      );
      ctx.fill();
      ctx.strokeStyle = item.color;
      ctx.lineWidth = 1.5;
      ctx.stroke();
      ctx.fillStyle = item.color === "#111113" ? "#ffffff" : item.color;
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(label, item.start.x, item.start.y);
      break;
    }
  }
  ctx.restore();
}

export function summarizeAnnotations(items: SnapAnnotationItem[]): string {
  if (items.length === 0) return "No markup annotations";
  const counts = new Map<SnapTool, number>();
  for (const item of items) {
    counts.set(item.tool, (counts.get(item.tool) ?? 0) + 1);
  }
  return Array.from(counts.entries())
    .map(([tool, count]) => `${count} ${tool}${count > 1 ? "s" : ""}`)
    .join(", ");
}

export function SnapCanvas({
  title = "Snap Screenshot Markup",
  initialImageUrl,
  standalone = false,
  saveLabel = "Save to Shot",
  saveRef,
  autoMode = false,
  initialRegionLimit = null,
  onRegionLimitChange,
  onSave,
  onNotify,
}: SnapCanvasProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bgImageRef = useRef<HTMLImageElement | null>(null);

  const [tool, setTool] = useState<SnapTool>("arrow");
  const [redactStyle, setRedactStyle] = useState<SnapRedactStyle>("blackout");
  const revision = useRef(0);
  const [saveError, setSaveError] = useState("");
  useEffect(() => {
    const sync = () => {
      const token = ++revision.current;
      void getCoreSettings().then(settings => {
        if (revision.current === token) setRedactStyle(settings.snap_redact_style ?? "blackout");
      }).catch(() => { /* Keep the opaque default. */ });
    };
    sync();
    const off = subscribeEvent("openwhisper://settings-updated", sync);
    return () => { ++revision.current; void off.then(stop => stop()); };
  }, []);
  const chooseStyle = (style: SnapRedactStyle) => {
    ++revision.current;
    setRedactStyle(style);
    setSaveError("");
    void patchCoreSettings({ snap_redact_style: style }).catch(() =>
      setSaveError("This style applies here, but couldn't be saved for future screenshots."));
  };
  const [color, setColor] = useState<string>(SNAP_COLOR_SWATCHES[0]);
  const [strokeWidth, setStrokeWidth] = useState<number>(4);
  const [textDraft, setTextDraft] = useState<string>("Click here");
  const [infill, setInfill] = useState<boolean>(() => loadStoredBool(INFILL_STORAGE_KEY, false));
  const [snapping, setSnapping] = useState<boolean>(true);
  const [keepMarks, setKeepMarks] = useState<boolean>(() =>
    loadStoredBool(KEEP_MARKS_STORAGE_KEY, false)
  );
  const [regionLimit, setRegionLimit] = useState<SnapRegionRect | null>(initialRegionLimit);
  const [pickingRegion, setPickingRegion] = useState<boolean>(false);
  const [regionDraft, setRegionDraft] = useState<{ start: SnapPoint; end: SnapPoint } | null>(null);
  const [activeSnapLines, setActiveSnapLines] = useState<{ x: number | null; y: number | null }>({
    x: null,
    y: null,
  });

  const [items, setItems] = useState<SnapAnnotationItem[]>([]);
  const [redoStack, setRedoStack] = useState<SnapAnnotationItem[][]>([]);
  const [undoStack, setUndoStack] = useState<SnapAnnotationItem[][]>([]);
  const [draft, setDraft] = useState<SnapAnnotationItem | null>(null);
  const [bgVersion, setBgVersion] = useState(0);

  useEffect(() => {
    setRegionLimit(initialRegionLimit);
  }, [initialRegionLimit]);

  useEffect(() => {
    if (!initialImageUrl) {
      bgImageRef.current = null;
      setBgVersion((v) => v + 1);
      return;
    }
    const img = new Image();
    img.onload = () => {
      bgImageRef.current = img;
      setBgVersion((v) => v + 1);
    };
    img.src = initialImageUrl;
  }, [initialImageUrl]);

  const nextStepNumber = items.filter((i) => i.tool === "step").length + 1;

  const renderCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.clearRect(0, 0, SNAP_CANVAS_W, SNAP_CANVAS_H);

    // Draw background image or crisp simulated desktop capture canvas
    if (bgImageRef.current) {
      ctx.drawImage(bgImageRef.current, 0, 0, SNAP_CANVAS_W, SNAP_CANVAS_H);
    } else {
      const grad = ctx.createLinearGradient(0, 0, SNAP_CANVAS_W, SNAP_CANVAS_H);
      grad.addColorStop(0, "#1c2432");
      grad.addColorStop(1, "#141820");
      ctx.fillStyle = grad;
      ctx.fillRect(0, 0, SNAP_CANVAS_W, SNAP_CANVAS_H);

      // Subtle window frame mockup so annotations have realistic visual context
      ctx.fillStyle = "rgba(255,255,255,0.04)";
      ctx.strokeStyle = "rgba(255,255,255,0.12)";
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.roundRect(44, 38, SNAP_CANVAS_W - 88, SNAP_CANVAS_H - 76, 12);
      ctx.fill();
      ctx.stroke();

      ctx.fillStyle = "rgba(255,255,255,0.07)";
      ctx.fillRect(44, 38, SNAP_CANVAS_W - 88, 36);
      ctx.fillStyle = "rgba(255,255,255,0.45)";
      ctx.font = '600 13px "Segoe UI", sans-serif';
      ctx.fillText(title, 62, 60);

      // Subtle grid
      ctx.strokeStyle = "rgba(255,255,255,0.04)";
      for (let x = 80; x < SNAP_CANVAS_W - 44; x += 40) {
        ctx.beginPath();
        ctx.moveTo(x, 74);
        ctx.lineTo(x, SNAP_CANVAS_H - 38);
        ctx.stroke();
      }
      for (let y = 114; y < SNAP_CANVAS_H - 38; y += 40) {
        ctx.beginPath();
        ctx.moveTo(44, y);
        ctx.lineTo(SNAP_CANVAS_W - 44, y);
        ctx.stroke();
      }
    }

    // Active region limit outline (Auto Mode WT-44)
    const activeRegion = regionDraft
      ? {
          x: Math.min(regionDraft.start.x, regionDraft.end.x),
          y: Math.min(regionDraft.start.y, regionDraft.end.y),
          w: Math.abs(regionDraft.end.x - regionDraft.start.x),
          h: Math.abs(regionDraft.end.y - regionDraft.start.y),
        }
      : regionLimit;

    if (activeRegion && activeRegion.w > 4 && activeRegion.h > 4) {
      ctx.save();
      ctx.strokeStyle = "#0a84ff";
      ctx.lineWidth = 2;
      ctx.setLineDash([6, 4]);
      ctx.strokeRect(activeRegion.x, activeRegion.y, activeRegion.w, activeRegion.h);
      ctx.restore();
    }

    // Edge snapping guide lines when snapping activates during drag
    if (snapping && (activeSnapLines.x !== null || activeSnapLines.y !== null)) {
      ctx.save();
      ctx.strokeStyle = "rgba(10, 132, 255, 0.72)";
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 4]);
      if (activeSnapLines.x !== null) {
        ctx.beginPath();
        ctx.moveTo(activeSnapLines.x, 0);
        ctx.lineTo(activeSnapLines.x, SNAP_CANVAS_H);
        ctx.stroke();
      }
      if (activeSnapLines.y !== null) {
        ctx.beginPath();
        ctx.moveTo(0, activeSnapLines.y);
        ctx.lineTo(SNAP_CANVAS_W, activeSnapLines.y);
        ctx.stroke();
      }
      ctx.restore();
    }

    const image = bgImageRef.current;
    const dpr = window.devicePixelRatio * (image ? SNAP_CANVAS_W / image.naturalWidth : 1);
    for (const item of items) drawAnnotation(ctx, item, dpr);
    if (draft) drawAnnotation(ctx, draft, dpr);
  }, [items, draft, title, bgVersion, regionLimit, regionDraft, snapping, activeSnapLines]);

  useEffect(() => {
    renderCanvas();
  }, [renderCanvas]);

  const commitItems = useCallback(
    (next: SnapAnnotationItem[]) => {
      setUndoStack((prev) => [...prev, items]);
      setRedoStack([]);
      setItems(next);
    },
    [items]
  );

  const handleUndo = useCallback(() => {
    setUndoStack((prev) => {
      if (prev.length === 0) return prev;
      const previous = prev[prev.length - 1];
      setRedoStack((r) => [...r, items]);
      setItems(previous);
      return prev.slice(0, -1);
    });
  }, [items]);

  const handleRedo = useCallback(() => {
    setRedoStack((prev) => {
      if (prev.length === 0) return prev;
      const restored = prev[prev.length - 1];
      setUndoStack((u) => [...u, items]);
      setItems(restored);
      return prev.slice(0, -1);
    });
  }, [items]);

  const handleToggleInfill = useCallback(() => {
    setInfill((prev) => {
      const next = !prev;
      saveStoredBool(INFILL_STORAGE_KEY, next);
      return next;
    });
  }, []);

  const handleToggleKeepMarks = useCallback(() => {
    setKeepMarks((prev) => {
      const next = !prev;
      saveStoredBool(KEEP_MARKS_STORAGE_KEY, next);
      onNotify?.(next ? "Keep marks pinned (F8)" : "Temporary marks mode (auto-fade)");
      return next;
    });
  }, [onNotify]);

  const handleClearMarks = useCallback(() => {
    if (items.length === 0) return;
    commitItems([]);
    onNotify?.("Cleared all marks (F9)");
  }, [items.length, commitItems, onNotify]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const isEditable =
        target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable);

      const mod = e.ctrlKey || e.metaKey;
      if (isEditable && !mod && e.key !== "F8" && e.key !== "F9") {
        return;
      }

      if (e.key === "Escape" && pickingRegion) {
        e.preventDefault();
        setPickingRegion(false);
        setRegionDraft(null);
        return;
      }

      const action = resolveSnapShortcut(e.key, mod, e.shiftKey);
      if (!action) return;

      e.preventDefault();
      switch (action.kind) {
        case "tool":
          setPickingRegion(false);
          setTool(action.tool);
          break;
        case "color":
          setColor(action.color);
          break;
        case "toggle_snap":
          setSnapping((s) => !s);
          break;
        case "toggle_infill":
          handleToggleInfill();
          break;
        case "toggle_keep_marks":
          handleToggleKeepMarks();
          break;
        case "clear_marks":
          handleClearMarks();
          break;
        case "undo":
          handleUndo();
          break;
        case "redo":
          handleRedo();
          break;
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    handleUndo,
    handleRedo,
    handleToggleInfill,
    handleToggleKeepMarks,
    handleClearMarks,
    pickingRegion,
  ]);

  const canvasPoint = (e: ReactPointerEvent<HTMLCanvasElement>): SnapPoint => {
    const rect = e.currentTarget.getBoundingClientRect();
    const scaleX = SNAP_CANVAS_W / rect.width;
    const scaleY = SNAP_CANVAS_H / rect.height;
    return {
      x: (e.clientX - rect.left) * scaleX,
      y: (e.clientY - rect.top) * scaleY,
    };
  };

  const handlePointerDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0) return;
    const rawPt = canvasPoint(e);
    const shouldSnap = snapping && (pickingRegion || tool === "arrow" || tool === "box" || tool === "ellipse");
    const snapped = applyEdgeSnap(rawPt, shouldSnap);
    const pt = snapped.point;
    setActiveSnapLines({ x: snapped.snappedX, y: snapped.snappedY });

    if (pickingRegion) {
      e.currentTarget.setPointerCapture(e.pointerId);
      setRegionDraft({ start: pt, end: pt });
      return;
    }

    const pinned = keepMarks || e.ctrlKey || e.metaKey;

    if (tool === "step") {
      commitItems([
        ...items,
        {
          id: `ann-${Date.now()}`,
          tool: "step",
          color,
          strokeWidth,
          start: pt,
          end: pt,
          stepNumber: nextStepNumber,
          pinned,
        },
      ]);
      return;
    }

    if (tool === "text") {
      commitItems([
        ...items,
        {
          id: `ann-${Date.now()}`,
          tool: "text",
          color,
          strokeWidth,
          start: pt,
          end: pt,
          text: textDraft.trim() || "Annotation",
          pinned,
        },
      ]);
      return;
    }

    e.currentTarget.setPointerCapture(e.pointerId);
    setDraft({
      id: `ann-${Date.now()}`,
      tool,
      color,
      strokeWidth,
      start: pt,
      end: pt,
      redactStyle: tool === "redact" ? redactStyle : undefined,
      points: tool === "pen" ? [pt] : undefined,
      infill: tool === "box" || tool === "ellipse" ? infill : undefined,
      pinned,
    });
  };

  const handlePointerMove = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const rawPt = canvasPoint(e);

    if (regionDraft) {
      const snapped = applyEdgeSnap(rawPt, snapping);
      setActiveSnapLines({ x: snapped.snappedX, y: snapped.snappedY });
      setRegionDraft((prev) => (prev ? { ...prev, end: snapped.point } : null));
      return;
    }

    if (!draft) return;
    const shouldSnap = snapping && (draft.tool === "arrow" || draft.tool === "box" || draft.tool === "ellipse");
    const snapped = applyEdgeSnap(rawPt, shouldSnap);
    setActiveSnapLines({ x: snapped.snappedX, y: snapped.snappedY });
    const constrained = constrainSnapPoint(draft.tool, draft.start, snapped.point, e.shiftKey);

    setDraft((prev) => {
      if (!prev) return null;
      return {
        ...prev,
        end: constrained,
        points: prev.tool === "pen" ? [...(prev.points ?? [prev.start]), rawPt] : undefined,
      };
    });
  };

  const handlePointerUp = () => {
    setActiveSnapLines({ x: null, y: null });

    if (regionDraft) {
      const x = Math.round(Math.min(regionDraft.start.x, regionDraft.end.x));
      const y = Math.round(Math.min(regionDraft.start.y, regionDraft.end.y));
      const w = Math.round(Math.abs(regionDraft.end.x - regionDraft.start.x));
      const h = Math.round(Math.abs(regionDraft.end.y - regionDraft.start.y));
      setRegionDraft(null);
      setPickingRegion(false);
      if (w >= 24 && h >= 24) {
        const nextRegion = { x, y, w, h };
        setRegionLimit(nextRegion);
        onRegionLimitChange?.(nextRegion);
        onNotify?.(`Auto Mode region limit set (${w}×${h})`);
      }
      return;
    }

    if (!draft) return;
    commitItems([...items, draft]);
    setDraft(null);
  };

  const handleUploadBackdrop = (file: File | undefined) => {
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const img = new Image();
      img.onload = () => {
        bgImageRef.current = img;
        setBgVersion((v) => v + 1);
        onNotify?.(`Loaded screenshot ${file.name}`);
      };
      img.src = String(reader.result);
    };
    reader.readAsDataURL(file);
  };

  // Keep guide lines and the in-progress pointer gesture out of the file.
  // Repaint at source resolution rather than enlarging the small editor bitmap.
  const exportPng = (canvas: HTMLCanvasElement) => {
    const image = bgImageRef.current;
    if (!image) return canvas.toDataURL("image/png");
    const output = document.createElement("canvas");
    output.width = image.naturalWidth;
    output.height = image.naturalHeight;
    const ctx = output.getContext("2d");
    if (!ctx) throw new Error("Unable to prepare image.");
    ctx.drawImage(image, 0, 0);
    ctx.scale(output.width / SNAP_CANVAS_W, output.height / SNAP_CANVAS_H);
    for (const item of items) drawAnnotation(ctx, item, window.devicePixelRatio);
    return output.toDataURL("image/png");
  };

  const handleDownloadPng = () => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dataUrl = exportPng(canvas);
    const a = document.createElement("a");
    a.href = dataUrl;
    a.download = `openwhisper-snap-${Date.now()}.png`;
    a.click();
    onNotify?.("Downloaded annotated PNG");
  };

  const [saving, setSaving] = useState(false);

  const handleSave = async () => {
    const canvas = canvasRef.current;
    if (!canvas || saving) return;
    const dataUrl = exportPng(canvas);
    const summary = summarizeAnnotations(items);
    if (!onSave) {
      onNotify?.(`Saved snap markup (${summary})`);
      return;
    }
    setSaving(true);
    try {
      await onSave({ dataUrl, summary, count: items.length });
    } finally {
      setSaving(false);
    }
  };

  const supportsInfill = tool === "box" || tool === "ellipse";

  return (
    <div className={`ow-snap ${standalone ? "ow-snap--standalone" : ""}`}>
      <div className="ow-snap__toolbar">
        <div className="ow-snap__tools" role="toolbar" aria-label="Annotation tools">
          {TOOL_ITEMS.map((t) => {
            const Icon = t.icon;
            const active = !pickingRegion && tool === t.id;
            return (
              <button
                key={t.id}
                type="button"
                className={`ow-snap__tool-btn ${active ? "ow-snap__tool-btn--active" : ""}`}
                onClick={() => {
                  setPickingRegion(false);
                  setTool(t.id);
                }}
                title={`${t.label} (${t.shortcut})`}
              >
                <Icon size={14} />
                <span>{t.label}</span>
                <kbd className="ow-snap__key">{t.shortcut}</kbd>
              </button>
            );
          })}
        </div>

        <div className="ow-row ow-row--wrap" style={{ gap: "0.45rem" }}>
          {tool === "redact" ? <RedactionStyles value={redactStyle} onChange={chooseStyle}/> :
          <div className="ow-snap__colors" aria-label="Stroke color (1-4 shortcuts)">
            {SNAP_COLOR_SWATCHES.map((c, idx) => (
              <button
                key={c}
                type="button"
                className={`ow-snap__color-dot ${color === c ? "ow-snap__color-dot--active" : ""}`}
                style={{ backgroundColor: c }}
                onClick={() => setColor(c)}
                title={idx < 4 ? `Color ${idx + 1} (Key ${idx + 1})` : `Color ${c}`}
                aria-label={`Color ${idx + 1} ${c}`}
              />
            ))}
          </div>}
          {saveError && <span role="alert">{saveError}</span>}

          <button
            type="button"
            className={`ow-snap__tool-btn ${infill ? "ow-snap__tool-btn--active" : ""}`}
            disabled={!supportsInfill}
            onClick={handleToggleInfill}
            title="Toggle translucent shape fill for Box and Ellipse (I)"
          >
            <PaintBucket size={13} />
            <span>Infill</span>
          </button>

          <button
            type="button"
            className={`ow-snap__tool-btn ${snapping ? "ow-snap__tool-btn--active" : ""}`}
            onClick={() => setSnapping((s) => !s)}
            title="Snap arrows, boxes, ellipses, and regions to screen/window edges (S)"
          >
            <Magnet size={13} />
            <span>Snap</span>
            <kbd className="ow-snap__key">S</kbd>
          </button>

          <select
            className="ow-select"
            style={{ width: "auto", padding: "0.24rem 0.5rem", fontSize: "0.78rem" }}
            value={strokeWidth}
            onChange={(e) => setStrokeWidth(Number(e.target.value))}
            aria-label="Stroke width"
          >
            <option value={2}>Thin (2px)</option>
            <option value={4}>Medium (4px)</option>
            <option value={7}>Bold (7px)</option>
          </select>

          {tool === "text" && (
            <input
              className="ow-input"
              style={{ width: "140px", padding: "0.24rem 0.5rem", fontSize: "0.8rem" }}
              placeholder="Label text…"
              value={textDraft}
              onChange={(e) => setTextDraft(e.target.value)}
            />
          )}
        </div>
      </div>

      {/* Live-desktop Auto Mode mark pinning & region limit strip (WT-43, WT-44) */}
      {!standalone && <div className="ow-snap__auto-bar">
        <div className="ow-row ow-row--wrap" style={{ gap: "0.4rem" }}>
          <Badge size="sm" tone={autoMode ? "accent" : "neutral"} dot={autoMode}>
            {autoMode ? "Auto Mode Live Desktop" : "Snap Markup"}
          </Badge>
          <button
            type="button"
            className={`ow-snap__tool-btn ${keepMarks ? "ow-snap__tool-btn--active" : ""}`}
            onClick={handleToggleKeepMarks}
            title="Pin marks across shots instead of auto-fading after 1.5s (F8 or hold Ctrl)"
          >
            <Pin size={12} />
            <span>{keepMarks ? "Marks Pinned" : "Keep Marks"}</span>
            <kbd className="ow-snap__key">F8</kbd>
          </button>
          <button
            type="button"
            className="ow-snap__tool-btn"
            disabled={items.length === 0}
            onClick={handleClearMarks}
            title="Clear all active desktop marks (F9)"
          >
            <Trash2 size={12} />
            <span>Clear Marks</span>
            <kbd className="ow-snap__key">F9</kbd>
          </button>
          <button
            type="button"
            className={`ow-snap__tool-btn ${pickingRegion || regionLimit ? "ow-snap__tool-btn--active" : ""}`}
            onClick={() => setPickingRegion((v) => !v)}
            title="Limit Auto Mode captures to a dragged desktop region"
          >
            <Crop size={12} />
            <span>{pickingRegion ? "Drag Region…" : "Region"}</span>
          </button>
          {regionLimit && (
            <span className="ow-snap__region-pill">
              Region {regionLimit.w}×{regionLimit.h}
              <button
                type="button"
                aria-label="Clear region limit"
                onClick={() => {
                  setRegionLimit(null);
                  onRegionLimitChange?.(null);
                  onNotify?.("Region limit cleared — capturing full monitor");
                }}
              >
                <X size={11} />
              </button>
            </span>
          )}
        </div>
        <span className="ow-muted" style={{ fontSize: "0.73rem" }}>
          Hold <kbd className="ow-kbd">Shift</kbd> for square / circle / 45° arrow · Colors{" "}
          <kbd className="ow-kbd">1</kbd>–<kbd className="ow-kbd">4</kbd>
        </span>
      </div>}

      <div className="ow-snap__canvas-wrap">
        <canvas
          ref={canvasRef}
          width={SNAP_CANVAS_W}
          height={SNAP_CANVAS_H}
          className="ow-snap__canvas"
          style={bgImageRef.current ? {
            aspectRatio: `${bgImageRef.current.naturalWidth} / ${bgImageRef.current.naturalHeight}`,
            maxWidth: `min(100%, ${100 * bgImageRef.current.naturalWidth / bgImageRef.current.naturalHeight}cqh)`,
          } : undefined}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
        />
      </div>

      <div className="ow-snap__footer">
        <div className="ow-row ow-row--wrap">
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={undoStack.length === 0}
            onClick={handleUndo}
            title="Undo (Ctrl+Z)"
          >
            <Undo2 size={13} />
            Undo
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            disabled={redoStack.length === 0}
            onClick={handleRedo}
            title="Redo (Ctrl+Y / Ctrl+Shift+Z)"
          >
            <Redo2 size={13} />
            Redo
          </button>
          <button
            type="button"
            className="ow-btn ow-btn--ghost ow-btn--sm"
            disabled={items.length === 0}
            onClick={() => commitItems([])}
          >
            <Trash2 size={13} />
            Clear
          </button>
          {!standalone && <label className="ow-btn ow-btn--ghost ow-btn--sm" style={{ cursor: "pointer" }}>
            <ImagePlus size={13} />
            Load Image
            <input
              type="file"
              accept="image/*"
              style={{ display: "none" }}
              onChange={(e) => handleUploadBackdrop(e.target.files?.[0])}
            />
          </label>}
          <Badge size="sm" tone="neutral">
            {summarizeAnnotations(items)}
          </Badge>
        </div>

        <div className="ow-row">
          <button
            type="button"
            className="ow-btn ow-btn--neutral ow-btn--sm"
            onClick={handleDownloadPng}
          >
            <Download size={13} />
            Download PNG
          </button>
          {onSave && (
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              ref={saveRef}
              disabled={saving || (!!initialImageUrl && !bgImageRef.current)}
              onClick={() => void handleSave()}
            >
              <Save size={13} />
              {saving ? "Saving…" : saveLabel}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
