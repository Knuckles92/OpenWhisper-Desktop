import {
  useCallback,
  useEffect,
  useLayoutEffect,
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
import { getCoreSettings, patchCoreSettings, subscribeEvent, type CaptureRegion, type SnapRedactStyle } from "../lib/ipc";
import { arrowControl, changeHistory, fitEndpoint, historyAt, markedPoint, meaningfulMark, tagInk, type MarkupHistory } from "../lib/snapMarkup";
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
  historyRef?: React.MutableRefObject<MarkupHistory | null>;
  origin?: SnapPoint;
  targets?: CaptureRegion[];
  onSnappingChange?: (enabled: boolean) => void;
  standalone?: boolean;
  saveLabel?: string;
  saveRef?: React.Ref<HTMLButtonElement>;
  autoMode?: boolean;
  initialRegionLimit?: SnapRegionRect | null;
  onRegionLimitChange?: (region: SnapRegionRect | null) => void;
  onSave?: (result: { dataUrl: string; summary: string; count: number }) => void | Promise<void>;
  onNotify?: (message: string) => void;
}

const KEEP_MARKS_STORAGE_KEY = "openwhisper.snap.keep_marks.v1";

export const SNAP_CANVAS_W = 840;
export const SNAP_CANVAS_H = 480;

export const SNAP_COLOR_SWATCHES: ReadonlyArray<string> = [
  "#ff4f3a", // 1: Coral
  "#f5a524", // 2: Amber
  "#3a7bfd", // 3: Blue
  "#1fa463", // 4: Green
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
    if ((lower === "y" && !shiftKey) || (lower === "z" && shiftKey)) return { kind: "redo" };
    return null;
  }
  if (shiftKey) return null;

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
  const ux = Math.cos(angle), uy = Math.sin(angle);
  const x = to.x - size * ux, y = to.y - size * uy;
  const half = size * 0.62;
  ctx.beginPath();
  ctx.moveTo(to.x, to.y);
  ctx.lineTo(x - uy * half, y + ux * half);
  ctx.lineTo(to.x - ux * size * 0.78, to.y - uy * size * 0.78);
  ctx.lineTo(x + uy * half, y - ux * half);
  ctx.closePath();
  ctx.fill();
}

export function drawAnnotation(ctx: CanvasRenderingContext2D, item: SnapAnnotationItem, dpr: number) {
  ctx.save();
  ctx.strokeStyle = item.color;
  ctx.fillStyle = item.color;
  ctx.lineWidth = item.strokeWidth;
  ctx.lineCap = "round";
  ctx.lineJoin = "round";

  switch (item.tool) {
    case "arrow": {
      const control = arrowControl(item.start, item.end);
      const length = Math.hypot(item.end.x-item.start.x, item.end.y-item.start.y);
      const size = Math.min(4 + item.strokeWidth * 3.2, length * 0.6);
      const angle = Math.atan2(item.end.y-control.y, item.end.x-control.x);
      ctx.beginPath();
      ctx.moveTo(item.start.x, item.start.y);
      ctx.quadraticCurveTo(control.x, control.y,
        item.end.x - Math.cos(angle)*size*0.6, item.end.y - Math.sin(angle)*size*0.6);
      ctx.stroke();
      drawArrowHead(ctx, control, item.end, size);
      break;
    }
    case "box": {
      const x = Math.min(item.start.x, item.end.x);
      const y = Math.min(item.start.y, item.end.y);
      const w = Math.abs(item.end.x - item.start.x);
      const h = Math.abs(item.end.y - item.start.y);
      ctx.beginPath();
      ctx.roundRect(x, y, w, h, 6);
      if (item.infill) {
        ctx.save();
        ctx.globalAlpha = 24 / 255;
        ctx.fill();
        ctx.restore();
      }
      ctx.stroke();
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
        ctx.globalAlpha = 24 / 255;
        ctx.fill();
        ctx.restore();
      }
      ctx.stroke();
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
    case "highlight":
    case "pen": {
      const pts = item.points ?? [item.start, item.end];
      if (item.tool === "highlight") {
        ctx.lineWidth = 4.5 * item.strokeWidth;
        ctx.globalAlpha = 120 / 255;
      }
      ctx.beginPath();
      if (pts.length === 1) {
        ctx.arc(pts[0].x, pts[0].y, ctx.lineWidth / 2, 0, Math.PI * 2);
        ctx.fill();
      } else if (pts.length > 1) {
        ctx.moveTo(pts[0].x, pts[0].y);
        for (let i = 1; i < pts.length - 1; i++) {
          const a = pts[i], b = pts[i + 1];
          ctx.quadraticCurveTo(a.x, a.y, (a.x + b.x) / 2, (a.y + b.y) / 2);
        }
        ctx.lineTo(pts[pts.length - 1].x, pts[pts.length - 1].y);
        ctx.stroke();
      }
      break;
    }
    case "step": {
      const r = 13;
      ctx.beginPath();
      ctx.arc(item.start.x, item.start.y, r, 0, Math.PI * 2);
      ctx.fill();
      ctx.lineWidth = 2;
      ctx.strokeStyle = "#ffffff";
      ctx.stroke();
      ctx.fillStyle = tagInk(item.color);
      ctx.font = `700 ${(item.stepNumber ?? 1) < 100 ? 14 : 11}px "Segoe UI", sans-serif`;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(String(item.stepNumber ?? 1), item.start.x, item.start.y + 1);
      break;
    }
    case "text": {
      const label = item.text || "Note";
      ctx.font = '600 16px "Segoe UI", sans-serif';
      const metrics = ctx.measureText(label);
      const padX = 8;
      const h = 24;
      const width = metrics.width + 2 * padX;
      ctx.beginPath();
      ctx.roundRect(item.start.x, item.start.y, width, h, 6);
      ctx.fill();
      ctx.fillStyle = tagInk(item.color);
      ctx.textAlign = "left";
      ctx.textBaseline = "middle";
      ctx.fillText(label, item.start.x + padX, item.start.y + h / 2);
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
  historyRef,
  origin = { x: 0, y: 0 },
  targets = [],
  onSnappingChange,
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
  const [background, setBackground] = useState<{ src?: string; image: HTMLImageElement }>();
  const image = background?.src === initialImageUrl ? background?.image : undefined;
  const dpr = image ? window.devicePixelRatio || 1 : 1;
  const width = image ? image.naturalWidth / dpr : SNAP_CANVAS_W;
  const height = image ? image.naturalHeight / dpr : SNAP_CANVAS_H;
  const area = { x: 0, y: 0, width, height };

  const [tool, setTool] = useState<SnapTool>("arrow");
  const [redactStyle, setRedactStyle] = useState<SnapRedactStyle>("blackout");
  const revision = useRef(0);
  const [saveError, setSaveError] = useState("");
  useEffect(() => {
    const sync = () => {
      const token = ++revision.current;
      void getCoreSettings().then(settings => {
        if (revision.current !== token) return;
        setRedactStyle(settings.snap_redact_style ?? "blackout");
        setInfill(settings.snap_box_infill ?? false);
        setSnapping(settings.snap_to_edges !== false);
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
  const [label, setLabel] = useState<SnapAnnotationItem | null>(null);
  const labelRef = useRef<HTMLInputElement>(null);
  const [infill, setInfill] = useState(false);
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

  const [history, setHistory] = useState(() => historyAt(historyRef?.current, origin));
  const { items, undo: undoStack, redo: redoStack } = history;
  useLayoutEffect(() => {
    if (historyRef) historyRef.current = history;
  }, [history, historyRef]);
  const [draft, setDraft] = useState<SnapAnnotationItem | null>(null);

  useEffect(() => {
    setRegionLimit(initialRegionLimit);
  }, [initialRegionLimit]);

  useEffect(() => {
    if (!initialImageUrl) return;
    const img = new Image();
    img.onload = () => setBackground({ src: initialImageUrl, image: img });
    img.onerror = () => setSaveError("Could not open this screenshot.");
    img.src = initialImageUrl;
    return () => { img.onload = img.onerror = null; };
  }, [initialImageUrl]);

  const nextStepNumber = items.filter((i) => i.tool === "step").length + 1;

  const renderCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.resetTransform();
    ctx.clearRect(0, 0, canvas.width, canvas.height);

    // Draw background image or crisp simulated desktop capture canvas
    if (image) {
      ctx.drawImage(image, 0, 0);
      ctx.scale(dpr, dpr);
    } else if (initialImageUrl) {
      return;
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
        ctx.lineTo(activeSnapLines.x, height);
        ctx.stroke();
      }
      if (activeSnapLines.y !== null) {
        ctx.beginPath();
        ctx.moveTo(0, activeSnapLines.y);
        ctx.lineTo(width, activeSnapLines.y);
        ctx.stroke();
      }
      ctx.restore();
    }

    for (const item of items) drawAnnotation(ctx, item, dpr);
    if (draft) drawAnnotation(ctx, draft, dpr);
  }, [items, draft, title, image, initialImageUrl, width, height, dpr, regionLimit, regionDraft, snapping, activeSnapLines]);

  useEffect(() => {
    renderCanvas();
  }, [renderCanvas]);

  const commitItems = useCallback((next: SnapAnnotationItem[]) =>
    setHistory(prev => changeHistory(prev, next)), []);
  const handleUndo = useCallback(() => setHistory(prev => changeHistory(prev, "undo")), []);
  const handleRedo = useCallback(() => setHistory(prev => changeHistory(prev, "redo")), []);

  const handleToggleInfill = useCallback(() => {
    ++revision.current;
    setInfill(!infill);
    void patchCoreSettings({ snap_box_infill: !infill }).catch(() =>
      setSaveError("Couldn't save the infill setting for future screenshots."));
  }, [infill]);

  const handleToggleSnapping = useCallback(() => {
    ++revision.current;
    setSnapping(!snapping);
    onSnappingChange?.(!snapping);
    void patchCoreSettings({ snap_to_edges: !snapping }).catch(() =>
      setSaveError("Couldn't save the edge snapping setting for future screenshots."));
  }, [snapping, onSnappingChange]);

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

  // Capture, so the dialog around the canvas does not close on the same Escape.
  useEffect(() => {
    if (!pickingRegion) return;
    const escape = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      e.preventDefault();
      e.stopPropagation();
      setPickingRegion(false);
      setRegionDraft(null);
    };
    window.addEventListener("keydown", escape, true);
    return () => window.removeEventListener("keydown", escape, true);
  }, [pickingRegion]);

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
      if (isEditable || e.altKey || e.isComposing || e.defaultPrevented) return;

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
          handleToggleSnapping();
          break;
        case "toggle_infill":
          handleToggleInfill();
          break;
        case "toggle_keep_marks":
          if (!initialImageUrl) handleToggleKeepMarks();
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
    handleToggleSnapping,
    handleToggleKeepMarks,
    initialImageUrl,
    handleClearMarks,
    pickingRegion,
  ]);

  function position(e: ReactPointerEvent<HTMLCanvasElement>, magnetic: boolean) {
    const rect = e.currentTarget.getBoundingClientRect();
    const raw = {
      x: (e.clientX - rect.left) * width / rect.width,
      y: (e.clientY - rect.top) * height / rect.height,
    };
    const enabled = magnetic && snapping && !e.altKey;
    const snapped = image ? markedPoint(raw, area, targets, enabled) : applyEdgeSnap(raw, enabled);
    setActiveSnapLines({ x: snapped.snappedX, y: snapped.snappedY });
    return snapped.point;
  }

  function withPendingLabel() {
    const text = labelRef.current?.value.trim();
    const ctx = canvasRef.current?.getContext("2d");
    if (!label || !text || !ctx) return items;
    ctx.save();
    ctx.font = '600 16px "Segoe UI", sans-serif';
    const size = ctx.measureText(text).width + 16;
    ctx.restore();
    const pt = {
      x: Math.max(0, Math.min(width - size, label.start.x)),
      y: Math.max(0, Math.min(height - 24, label.start.y)),
    };
    return [...items, { ...label, text, start: pt, end: pt }];
  }

  function finishLabel() {
    const next = withPendingLabel();
    setLabel(null);
    if (next !== items) commitItems(next);
  }

  function handlePointerDown(e: ReactPointerEvent<HTMLCanvasElement>) {
    if (e.button !== 0 || (initialImageUrl && !image) || draft || regionDraft) return;
    if (label) {
      e.preventDefault();
      finishLabel();
      return;
    }
    const pt = position(e, pickingRegion || ["arrow", "box", "ellipse"].includes(tool));
    if (pickingRegion) {
      e.currentTarget.setPointerCapture(e.pointerId);
      setRegionDraft({ start: pt, end: pt });
      return;
    }
    const mark = {
      id: `ann-${Date.now()}`, tool, color, start: pt, end: pt,
      strokeWidth: strokeWidth === 4 && (tool === "box" || tool === "ellipse") ? 3 : strokeWidth,
      pinned: keepMarks || e.ctrlKey || e.metaKey,
    };
    if (tool === "step") {
      commitItems([...items, { ...mark, stepNumber: nextStepNumber }]);
      return;
    }
    if (tool === "text") {
      e.preventDefault();
      setLabel(mark);
      return;
    }
    e.currentTarget.setPointerCapture(e.pointerId);
    setDraft({
      ...mark,
      redactStyle: tool === "redact" ? redactStyle : undefined,
      points: tool === "pen" || tool === "highlight" ? [pt] : undefined,
      infill: tool === "box" || tool === "ellipse" ? infill : undefined,
    });
  }

  function extend(e: ReactPointerEvent<HTMLCanvasElement>, mark: SnapAnnotationItem) {
    const point = position(e, ["arrow", "box", "ellipse"].includes(mark.tool));
    const end = fitEndpoint(mark.start, constrainSnapPoint(mark.tool, mark.start, point, e.shiftKey), area);
    if (!mark.points) return { ...mark, end };
    const prev = mark.points.at(-1) ?? mark.start;
    if (Math.hypot(prev.x - end.x, prev.y - end.y) < 1.5) return mark;
    return { ...mark, end, points: [...mark.points, end] };
  }

  function handlePointerMove(e: ReactPointerEvent<HTMLCanvasElement>) {
    if (regionDraft) setRegionDraft({ ...regionDraft, end: position(e, true) });
    else if (draft) setDraft(extend(e, draft));
  }

  function cancelGesture() {
    setActiveSnapLines({ x: null, y: null });
    setRegionDraft(null);
    setDraft(null);
  }

  function handlePointerUp(e: ReactPointerEvent<HTMLCanvasElement>) {
    if (regionDraft) {
      const { start } = regionDraft, end = position(e, true);
      const x = Math.round(Math.min(start.x, end.x));
      const y = Math.round(Math.min(start.y, end.y));
      const w = Math.round(Math.abs(end.x - start.x));
      const h = Math.round(Math.abs(end.y - start.y));
      setPickingRegion(false);
      if (w >= 24 && h >= 24) {
        const nextRegion = { x, y, w, h };
        setRegionLimit(nextRegion);
        onRegionLimitChange?.(nextRegion);
        onNotify?.(`Auto Mode region limit set (${w}×${h})`);
      }
    } else if (draft) {
      const mark = extend(e, draft);
      if (meaningfulMark(mark.tool, mark.start, mark.end)) commitItems([...items, mark]);
    }
    cancelGesture();
  }

  const handleUploadBackdrop = (file: File | undefined) => {
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const img = new Image();
      img.onload = () => {
        setBackground({ image: img });
        onNotify?.(`Loaded screenshot ${file.name}`);
      };
      img.src = String(reader.result);
    };
    reader.readAsDataURL(file);
  };

  // Keep guide lines and the in-progress pointer gesture out of the file.
  const exportPng = (canvas: HTMLCanvasElement, marks: SnapAnnotationItem[]) => {
    if (initialImageUrl && !image) throw Error("The screenshot has not loaded yet.");
    if (!image) return canvas.toDataURL("image/png");
    const output = document.createElement("canvas");
    output.width = image.naturalWidth;
    output.height = image.naturalHeight;
    const ctx = output.getContext("2d");
    if (!ctx) throw new Error("Unable to prepare image.");
    ctx.drawImage(image, 0, 0);
    ctx.scale(dpr, dpr);
    for (const item of marks) drawAnnotation(ctx, item, dpr);
    return output.toDataURL("image/png");
  };

  const handleDownloadPng = () => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const dataUrl = exportPng(canvas, withPendingLabel());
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
    const marks = withPendingLabel();
    const summary = summarizeAnnotations(marks);
    if (!onSave) {
      onNotify?.(`Saved snap markup (${summary})`);
      return;
    }
    setSaving(true);
    try {
      await onSave({ dataUrl: exportPng(canvas, marks), summary, count: marks.length });
    } catch (error) {
      setSaveError(String(error));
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
                aria-pressed={active}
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
            aria-pressed={infill}
            onClick={handleToggleInfill}
            title="Toggle translucent shape fill for Box and Ellipse (I)"
          >
            <PaintBucket size={13} />
            <span>Infill</span>
          </button>

          <button
            type="button"
            className={`ow-snap__tool-btn ${snapping ? "ow-snap__tool-btn--active" : ""}`}
            aria-pressed={snapping}
            onClick={handleToggleSnapping}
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
            <option value={4}>Medium ({supportsInfill ? 3 : 4}px)</option>
            <option value={7}>Bold (7px)</option>
          </select>

          {tool === "text" && <span className="ow-muted">Click the image to add a label</span>}
        </div>
      </div>

      {/* Live-desktop Auto Mode mark pinning & region limit strip (WT-43, WT-44) */}
      {!standalone && !initialImageUrl && <div className="ow-snap__auto-bar">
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

      <div className="ow-snap__canvas-wrap" style={{position:"relative",alignItems:"center"}}>
        <canvas
          ref={canvasRef}
          width={image?.naturalWidth ?? SNAP_CANVAS_W}
          height={image?.naturalHeight ?? SNAP_CANVAS_H}
          className="ow-snap__canvas"
          style={image ? {
            maxWidth: `min(100%, ${(standalone ? 100 : 48) * width / height}${standalone ? "cqh" : "vh"})`,
          } : undefined}
          onPointerDown={handlePointerDown}
          onPointerMove={handlePointerMove}
          onPointerUp={handlePointerUp}
          onPointerCancel={cancelGesture}
        />
        {label && canvasRef.current && <input
          ref={labelRef} key={label.id} className="ow-input" autoFocus aria-label="Text label"
          maxLength={200} placeholder="Label text…"
          style={{
            position: "absolute", borderColor: label.color, backgroundColor: label.color,
            color: tagInk(label.color), width: "min(100%, 220px)", fontWeight: 600,
            left: Math.max(0, Math.min(canvasRef.current.parentElement!.clientWidth - 220,
              canvasRef.current.offsetLeft + canvasRef.current.clientWidth * label.start.x / width)),
            top: Math.max(0, Math.min(canvasRef.current.parentElement!.clientHeight - 36,
              canvasRef.current.offsetTop + canvasRef.current.clientHeight * label.start.y / height)),
          }}
          onBlur={finishLabel} onKeyDown={e => {
            e.stopPropagation();
            if (e.nativeEvent.isComposing) return;
            const command = e.ctrlKey || e.metaKey;
            const key = e.key.toLowerCase();
            if (e.key === "Escape" || (command && key === "z" && !e.shiftKey)) {
              e.preventDefault();
              setLabel(null);
            } else if (e.key === "Enter") {
              e.preventDefault();
              finishLabel();
            } else if (e.key === "Tab" || (command && ["y", "z"].includes(key))) {
              e.preventDefault();
            }
          }}
        />}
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
          {!standalone && !initialImageUrl && <label className="ow-btn ow-btn--ghost ow-btn--sm" style={{ cursor: "pointer" }}>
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
            disabled={!!initialImageUrl && !image}
          >
            <Download size={13} />
            Download PNG
          </button>
          {onSave && (
            <button
              type="button"
              className="ow-btn ow-btn--primary ow-btn--sm"
              ref={saveRef}
              disabled={saving || (!!initialImageUrl && !image)}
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
