/**
 * TidyLines — Cleaning up & Rewriting animation: scribbled word-shaped lines
 * combed straight by a sweeping purple caret.
 *
 * Mirrors: ui_qt/overlays/tidy_lines.py & src/uimath/tidy_lines.cpp
 */

import { roundedRectPath } from "./moments";
import {
  SeededRng,
  mixRgba,
  rgbaCss,
  smoothstep,
  themeToken,
  themeTokenCss,
  type OverlayTheme,
} from "./types";

export const TIDY_PERIOD_S = 2.1;
export const TIDY_COMB_S = 1.35;
export const TIDY_LOOSEN_AT_S = 1.75;
export const TIDY_LOOSEN_S = 0.35;
export const TIDY_APPEAR_S = 0.35;
export const TIDY_HALF_SPAN = 66.0;
export const TIDY_LINE_PITCH = 9.0;
export const TIDY_WORD_GAP = 5.0;
export const TIDY_STROKE = 3.0;

interface ScribbleWord {
  length: number;
  dy: number;
  dx: number;
  phase: number;
}

function generateScribbleLines(seed = 7): readonly (readonly ScribbleWord[])[] {
  const rng = new SeededRng(seed);
  const lines: ScribbleWord[][] = [];
  for (let row = 0; row < 3; row++) {
    const words: ScribbleWord[] = [];
    let x = 0;
    while (true) {
      const length = rng.uniform(8, 24);
      if (x + length > 2 * TIDY_HALF_SPAN) break;
      words.push({
        length,
        dy: rng.uniform(-3.5, 3.5),
        dx: rng.uniform(-4, 4),
        phase: rng.uniform(0, Math.PI * 2),
      });
      x += length + TIDY_WORD_GAP;
    }
    lines.push(words);
  }
  return lines;
}

export const TIDY_LINES = generateScribbleLines(7);

/**
 * Draw the three scribbled lines around `(cx, cy)` at `now` seconds into the stage.
 */
export function drawTidyLines(
  ctx: CanvasRenderingContext2D,
  cx: number,
  cy: number,
  now: number,
  theme: OverlayTheme
): void {
  const appear = smoothstep((now - 0.1) / TIDY_APPEAR_S);
  if (appear <= 0) return;

  const cyc = ((now % TIDY_PERIOD_S) + TIDY_PERIOD_S) % TIDY_PERIOD_S;
  const left = cx - TIDY_HALF_SPAN;
  const caret = left - 10 + (2 * TIDY_HALF_SPAN + 20) * smoothstep(cyc / TIDY_COMB_S);
  const loosen = smoothstep((cyc - TIDY_LOOSEN_AT_S) / TIDY_LOOSEN_S);
  const purple = themeToken(theme, "purple", 255 * appear);

  ctx.save();
  for (let row = 0; row < TIDY_LINES.length; row++) {
    const words = TIDY_LINES[row];
    const y = cy - TIDY_LINE_PITCH + TIDY_LINE_PITCH * row;
    let x = left;
    for (const word of words) {
      const combed = smoothstep((caret - (x + word.length)) / 14) * (1 - loosen);
      const loose = 1 - combed;
      const ink = themeToken(theme, "overlay-text", (70 + 120 * combed) * appear);
      const lit = Math.max(0, 1 - Math.abs(caret - (x + word.length / 2)) / 18) * (1 - loosen);
      const color = mixRgba(ink, purple, lit);

      const height = TIDY_STROKE + (combed <= 0.5 ? 0.8 * loose : 0);
      const rx = x + loose * word.dx;
      const ry = y + loose * (word.dy + 1.2 * Math.sin(now * 5 + word.phase)) - height / 2;
      const rw = word.length * (0.85 + 0.15 * combed);

      roundedRectPath(ctx, rx, ry, rw, height, TIDY_STROKE / 2);
      ctx.fillStyle = rgbaCss(color);
      ctx.fill();

      x += word.length + TIDY_WORD_GAP;
    }
  }

  if (cyc < TIDY_COMB_S + 0.1) {
    const caretAlpha =
      230 * appear * (1 - smoothstep((cyc - TIDY_COMB_S + 0.05) / 0.15));
    ctx.strokeStyle = themeTokenCss(theme, "purple", caretAlpha);
    ctx.lineWidth = 1.8;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(caret, cy - 15);
    ctx.lineTo(caret, cy + 15);
    ctx.stroke();
  }

  ctx.restore();
}
