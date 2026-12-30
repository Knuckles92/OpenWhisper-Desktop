//! All 11 OpenWhisper recording overlay looks rendered with native GPU Rune `Shape` primitives
//! and gradients, plus transcribing morph animations, AI cleanup "tidy lines", expressive verdict
//! celebrations / cancel bursts, and the main-window / Compact Mode GPU level meter.
//!
//! Mirrors:
//! - `ui/src/overlays/looks.ts` (Bars, Ribbon, Mirror Wave, Aurora, Pulse, Dots, Fizz, Classic)
//! - `ui/src/overlays/oceanLooks.ts` (Bait Ball, Real Fish, Deep-Sea Glow)
//! - `ui/src/overlays/particles.ts` (drift particles & 6-arm processing vortex)
//! - `ui/src/overlays/tidyLines.ts` (AI cleanup combed lines + sweeping purple caret)
//! - `ui/src/overlays/moments.ts` (gathering sparkles, confetti, cancel bubbles, afterglow)

use crate::voice::{FIZZ_LANES, OCEAN_LAYERS, OCEAN_POINTS, SIM_BASE, SIM_EDGE, SIM_WIDTH, Voice};
use ow_core::RecordingOverlayLook;
use rune::{Color, LineCap, Shape, ShapeGradient};
use std::f32::consts::{PI, TAU};

pub const BAND_H: f32 = 56.0;
const EDGE: f32 = 14.0;
const CY: f32 = 29.0;

pub const ALL_LOOKS: [(RecordingOverlayLook, &str, &str); 11] = [
    (RecordingOverlayLook::Bars, "bars", "Bars"),
    (RecordingOverlayLook::Ribbon, "ribbon", "Ribbon"),
    (RecordingOverlayLook::Wave, "wave", "Mirror Wave"),
    (RecordingOverlayLook::Aurora, "aurora", "Aurora"),
    (RecordingOverlayLook::Pulse, "pulse", "Pulse"),
    (RecordingOverlayLook::Dots, "dots", "Dots"),
    (RecordingOverlayLook::Baitball, "baitball", "Bait Ball"),
    (RecordingOverlayLook::Fish, "fish", "School"),
    (RecordingOverlayLook::Glow, "glow", "Deep Glow"),
    (RecordingOverlayLook::Fizz, "fizz", "Fizz"),
    (RecordingOverlayLook::Legacy, "legacy", "Classic"),
];

#[must_use]
pub fn look_key(look: RecordingOverlayLook) -> &'static str {
    ALL_LOOKS
        .iter()
        .find(|(l, _, _)| *l == look)
        .map_or("bars", |(_, k, _)| *k)
}

#[must_use]
pub fn look_label(look: RecordingOverlayLook) -> &'static str {
    ALL_LOOKS
        .iter()
        .find(|(l, _, _)| *l == look)
        .map_or("Bars", |(_, _, n)| *n)
}

fn hsv(h: f32, s: f32, v: f32, a: f32) -> Color {
    let h = h.rem_euclid(360.0) / 60.0;
    let c = v * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let (r, g, b) = match h as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    let u = |k: f32| ((k + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::srgb_u8(u(r), u(g), u(b)).alpha(a.clamp(0.0, 1.0))
}

/// Primary vibrant ink tuned for both dark and light glass surfaces (`types.ts::hueColor`).
fn ink(dark: bool, hue: f32, alpha: f32) -> Color {
    if dark {
        hsv(hue, 0.745, 0.96, alpha / 255.0)
    } else {
        hsv(hue, 0.922, 0.804, alpha / 255.0)
    }
}

/// Brighter core ink (`bright = false` in `types.ts::hueColor`) for hot glowing centers.
fn ink_core(dark: bool, hue: f32, alpha: f32) -> Color {
    if dark {
        hsv(hue, 0.588, 0.965, alpha / 255.0)
    } else {
        hsv(hue, 0.922, 0.78, alpha / 255.0)
    }
}

/// Layered sea palette (`oceanLooks.ts::oceanColor`), crisp on both dark & light backgrounds.
fn ocean_color(dark: bool, layer: usize, time: f32, alpha: f32, light: f32) -> Color {
    let fl = layer as f32;
    let hue = 205.0 - fl * 9.0 + 10.0 * (time * 0.4).sin();
    if dark {
        let sat = ((200.0 - fl * 18.0) / 255.0).clamp(0.0, 1.0);
        let val = ((200.0 + fl * 11.0 + 30.0 * light) / 255.0).clamp(0.0, 1.0);
        hsv(hue, sat, val, alpha / 255.0)
    } else {
        let sat = ((235.0 - fl * 12.0) / 255.0).clamp(0.0, 1.0);
        let val = ((170.0 + fl * 8.0) / 255.0).clamp(0.0, 1.0);
        hsv(hue, sat, val, alpha / 255.0)
    }
}

/// Fish colour that stays visually distinct from sea water (`oceanLooks.ts::fishColor`).
fn fish_color(dark: bool, base_hue: f32, offset_hue: f32, alpha: f32) -> Color {
    let hue = (base_hue + offset_hue).rem_euclid(360.0);
    let diff = (hue - 190.0 + 540.0).rem_euclid(360.0) - 180.0;
    let near = (1.0 - diff.abs() / 90.0).max(0.0);
    if dark {
        hsv(
            hue,
            (200.0 - 170.0 * near) / 255.0,
            (240.0 + 15.0 * near) / 255.0,
            alpha / 255.0,
        )
    } else {
        hsv(
            hue,
            235.0 / 255.0,
            (205.0 - 85.0 * near) / 255.0,
            alpha / 255.0,
        )
    }
}

/// Bioluminescent plankton colour (`oceanLooks.ts::DeepSeaGlowVisual::fishColor`).
fn glow_color(dark: bool, offset_hue: f32, phase: f32, time: f32, alpha: f32) -> Color {
    let hue = 160.0 + offset_hue * 0.6 + 15.0 * (time + phase).sin();
    if dark {
        hsv(hue, 150.0 / 255.0, 1.0, alpha / 255.0)
    } else {
        hsv(hue, 235.0 / 255.0, 190.0 / 255.0, alpha / 255.0)
    }
}

#[must_use]
pub fn smooth(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    c * c * (3.0 - 2.0 * c)
}

fn out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

fn out_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0) - 1.0;
    1.0 + 3.2 * t.powi(3) + 2.2 * t.powi(2)
}

fn out_back_overshoot(t: f32, overshoot: f32) -> f32 {
    let c = t.clamp(0.0, 1.0) - 1.0;
    1.0 + (overshoot + 1.0) * c.powi(3) + overshoot * c.powi(2)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn phase_window(now: f32, start: f32, length: f32) -> f32 {
    if length <= 0.0 {
        if now >= start { 1.0 } else { 0.0 }
    } else {
        ((now - start) / length).clamp(0.0, 1.0)
    }
}

fn shake_offset(now: f32, start: f32, length: f32, amp: f32, wiggles: f32) -> f32 {
    let s = phase_window(now, start, length);
    if s <= 0.0 || s >= 1.0 {
        return 0.0;
    }
    amp * (s * TAU * wiggles).sin() * (1.0 - s)
}

fn edge_for(w: f32) -> f32 {
    (EDGE * (w / SIM_WIDTH)).clamp(5.0, EDGE)
}

/// Map canonical 300px simulation x coordinate cleanly into any target overlay/thumbnail width.
fn map_sim_x(sim_x: f32, w: f32) -> f32 {
    let edge = edge_for(w);
    let span = (w - 2.0 * edge).max(12.0);
    let frac = ((sim_x - SIM_EDGE) / (SIM_WIDTH - 2.0 * SIM_EDGE)).clamp(0.0, 1.0);
    edge + span * frac
}

fn circle(s: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    let r = r.max(0.2);
    s.rounded_rect([c[0] - r, c[1] - r, 2.0 * r, 2.0 * r], r, color)
}

fn ellipse_pts(c: [f32; 2], rx: f32, ry: f32, steps: usize) -> Vec<[f32; 2]> {
    let n = steps.max(12);
    (0..=n)
        .map(|i| {
            let a = TAU * i as f32 / n as f32;
            [c[0] + rx * a.cos(), c[1] + ry * a.sin()]
        })
        .collect()
}

fn arc(c: [f32; 2], r: f32, from: f32, sweep: f32) -> Vec<[f32; 2]> {
    let n = ((sweep.abs() / TAU * 56.0) as usize).max(3);
    (0..=n)
        .map(|i| {
            let a = from + sweep * i as f32 / n as f32;
            [c[0] + r * a.cos(), c[1] + r * a.sin()]
        })
        .collect()
}

fn ring(s: Shape, c: [f32; 2], r: f32, width: f32, color: Color) -> Shape {
    s.stroke_with(arc(c, r, 0.0, TAU), true, width, LineCap::Round, color)
}

fn blend_line(mut s: Shape, pts: &[[f32; 2]], width: f32, color: impl Fn(f32) -> Color) -> Shape {
    let n = pts.len().saturating_sub(1);
    if n == 0 {
        return s;
    }
    let step = 4;
    let mut i = 0;
    while i < n {
        let end = (i + step).min(n);
        s = s.stroke(
            pts[i..=end].to_vec(),
            width,
            color((i + end) as f32 / (2 * n) as f32),
        );
        i = end;
    }
    s
}

fn stops(f: f32, table: &[(f32, f32)]) -> f32 {
    for w in table.windows(2) {
        if f <= w[1].0 {
            return lerp(w[0].1, w[1].1, (f - w[0].0) / (w[1].0 - w[0].0));
        }
    }
    table[table.len() - 1].1
}

/// 4-point star sparkle with softer diagonal cross (`moments.ts::drawSparkle`).
fn draw_sparkle(s: Shape, cx: f32, cy: f32, size: f32, main: Color, diag: Color) -> Shape {
    let d = size * 0.45;
    s.segment([cx, cy - size], [cx, cy + size], 1.8, LineCap::Round, main)
        .segment([cx - size, cy], [cx + size, cy], 1.8, LineCap::Round, main)
        .segment(
            [cx - d, cy - d],
            [cx + d, cy + d],
            1.3,
            LineCap::Round,
            diag,
        )
        .segment(
            [cx - d, cy + d],
            [cx + d, cy - d],
            1.3,
            LineCap::Round,
            diag,
        )
}

/// Render live drifting crest/physics particles from `Voice::particles`.
fn draw_particles(mut s: Shape, v: &Voice, w: f32, grow: f32, dark: bool) -> Shape {
    let scale_r = (w / SIM_WIDTH).clamp(0.55, 1.0);
    for p in &v.particles.particles[..v.particles.count] {
        let life = p.life.clamp(0.0, 1.0);
        if life <= 0.05 {
            continue;
        }
        let x = map_sim_x(p.x, w);
        let y = p.y.clamp(4.0, BAND_H - 3.0);
        let r = (p.size * (0.45 + 0.55 * life) * scale_r * grow).max(0.45);
        let col = if dark {
            hsv(p.hue, 200.0 / 255.0, (life * 230.0 + 25.0) / 255.0, grow)
        } else {
            hsv(p.hue, 235.0 / 255.0, 205.0 / 255.0, life * grow)
        };
        if life > 0.35 {
            s = circle(s, [x, y], r + 2.0 * scale_r, col.alpha(col.a * 0.28));
        }
        s = circle(s, [x, y], r, col);
    }
    s
}

/// Listening state: draws any of the 11 OpenWhisper looks driven by the live voice ribbon & physics.
pub fn listen(
    s: Shape,
    look: RecordingOverlayLook,
    v: &Voice,
    w: f32,
    grow: f32,
    dark: bool,
) -> Shape {
    let grow = grow.clamp(0.0, 1.0);
    if grow <= 0.001 {
        return s;
    }
    let edge = edge_for(w);
    let span = (w - 2.0 * edge).max(16.0);
    let hue = v.hue;

    match look {
        RecordingOverlayLook::Bars => {
            let pitch = if w < 140.0 { 4.2 } else { 5.0 };
            let bar_w = if w < 140.0 { 2.4 } else { 3.0 };
            let slots = ((span / pitch) as usize).max(4);
            let mut s = s;
            for i in 0..slots {
                let f = i as f32 / (slots - 1).max(1) as f32;
                let level = v.at(f);
                let fade = (f / 0.25).min(1.0);
                let half = (1.5 + 18.0 * level) * grow;
                let x = edge + i as f32 * pitch;
                let h_col = hue + f * 60.0;
                if level > 0.30 {
                    s = s.rounded_rect(
                        [x - 1.0, CY - half - 1.5, bar_w + 2.0, (half + 1.5) * 2.0],
                        (bar_w + 2.0) * 0.5,
                        ink(dark, h_col, (38.0 + 44.0 * level) * fade * grow),
                    );
                }
                s = s.rounded_rect(
                    [x, CY - half, bar_w, half * 2.0],
                    bar_w * 0.5,
                    ink(dark, h_col, (120.0 + 135.0 * level) * fade),
                );
            }
            s
        }
        RecordingOverlayLook::Ribbon => {
            let base = SIM_BASE;
            let steps = 80usize;
            let mut top = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let f = i as f32 / steps as f32;
                let y = (base - (26.0 * v.at(f) + 1.2) * grow).min(base - 0.5);
                top.push([edge + span * f, y]);
            }
            let mut poly = Vec::with_capacity(steps + 3);
            poly.extend_from_slice(&top);
            poly.push([edge + span, base + 1.0]);
            poly.push([edge, base + 1.0]);

            let fill_grad = ShapeGradient::linear(
                [edge, 0.0],
                [edge + span, 0.0],
                [
                    (0.0, ink(dark, hue, 0.0)),
                    (0.12, ink(dark, hue + 7.2, 48.0 * grow)),
                    (0.55, ink(dark, hue + 33.0, 68.0 * grow)),
                    (0.88, ink(dark, hue + 52.8, 76.0 * grow)),
                    (1.0, ink(dark, hue + 60.0, 0.0)),
                ],
            );
            let s = s.fill_gradient(poly, fill_grad);
            // Soft outer glow under bright crest
            let s = blend_line(s, &top, 4.4, |f| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.12, 46.0), (0.88, 76.0), (1.0, 0.0)]),
                )
            });
            let s = blend_line(s, &top, 1.8, |f| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.12, 160.0), (0.88, 242.0), (1.0, 0.0)]),
                )
            });
            draw_particles(s, v, w, grow * 0.85, dark)
        }
        RecordingOverlayLook::Wave => {
            let steps = 84usize;
            let mut top = Vec::with_capacity(steps + 1);
            let mut bottom = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let f = i as f32 / steps as f32;
                let x = edge + span * f;
                let amp = ((1.0 + 18.0 * v.at(f)) * grow).max(0.6);
                top.push([x, CY - amp]);
                bottom.push([x, CY + amp]);
            }
            let mut poly = Vec::with_capacity((steps + 1) * 2);
            poly.extend_from_slice(&top);
            for p in bottom.iter().rev() {
                poly.push(*p);
            }
            let fill_grad = ShapeGradient::linear(
                [edge, 0.0],
                [edge + span, 0.0],
                [
                    (0.0, ink(dark, hue, 0.0)),
                    (0.15, ink(dark, hue + 9.0, 56.0 * grow)),
                    (0.90, ink(dark, hue + 54.0, 96.0 * grow)),
                    (1.0, ink(dark, hue + 60.0, 44.0 * grow)),
                ],
            );
            let s = s.fill_gradient(poly, fill_grad);
            let glow_line = |f: f32| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.15, 42.0), (0.90, 72.0), (1.0, 48.0)]),
                )
            };
            let crisp_line = |f: f32| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.15, 145.0), (0.90, 245.0), (1.0, 205.0)]),
                )
            };
            let s = blend_line(s, &top, 3.8, glow_line);
            let s = blend_line(s, &bottom, 3.8, glow_line);
            let s = blend_line(s, &top, 1.45, crisp_line);
            let s = blend_line(s, &bottom, 1.45, crisp_line);
            draw_particles(s, v, w, grow * 0.65, dark)
        }
        RecordingOverlayLook::Aurora => draw_aurora(s, v, w, 0.0, 0.0, grow, dark),
        RecordingOverlayLook::Pulse => {
            let c = [w * 0.5, CY - 1.0];
            let pop = if grow < 1.0 { out_back(grow) } else { 1.0 };
            let r = ((11.0 + 8.0 * v.shown) * pop).max(0.6);
            let core_r = ((6.0 + 3.0 * v.shown) * pop).max(0.6);
            let s = draw_ripples(s, v, c, r, dark);
            // Soft radial bloom
            let halo_r = r + 9.0 + 4.0 * v.onset;
            let halo_grad = ShapeGradient::radial(
                c,
                halo_r,
                [
                    (0.0, ink(dark, hue + 20.0, 72.0 * grow)),
                    (0.65, ink(dark, hue, 36.0 * grow)),
                    (1.0, ink(dark, hue, 0.0)),
                ],
            );
            let s = s.rounded_rect_gradient(
                [c[0] - halo_r, c[1] - halo_r, halo_r * 2.0, halo_r * 2.0],
                halo_r,
                halo_grad,
            );
            let s = circle(s, c, r, ink(dark, hue, 62.0 * grow));
            let s = ring(s, c, r, 2.0, ink(dark, hue + 30.0, 232.0 * grow));
            circle(s, c, core_r, ink_core(dark, hue + 60.0, 255.0 * grow))
        }
        RecordingOverlayLook::Dots => {
            let mut s = s;
            let count = 5usize;
            let spacing = (20.0 * (w / SIM_WIDTH)).clamp(11.0, 20.0);
            let lag = 5usize;
            for k in 0..count {
                let appear = if grow < 1.0 {
                    out_back(smooth(grow * 1.6 - k as f32 * 0.15)).max(0.0)
                } else {
                    1.0
                };
                let idx = v.history.len().saturating_sub(1 + (count - 1 - k) * lag);
                let level = v.history[idx];
                let cx = w * 0.5 + (k as f32 - (count - 1) as f32 * 0.5) * spacing;
                let cy = CY - 9.0 * level;
                let r = (3.5 + 3.5 * level) * appear * (w / SIM_WIDTH).clamp(0.65, 1.0);
                if r <= 0.15 {
                    continue;
                }
                let dh = hue + k as f32 * 18.0;
                s = circle(s, [cx, cy], r + 4.2, ink(dark, dh, 74.0 * level.max(0.22)));
                s = circle(s, [cx, cy], r, ink(dark, dh, 255.0));
            }
            s
        }
        RecordingOverlayLook::Baitball => {
            let mut s = draw_baitball_school(s, v, w, grow, 0.0, 0.0, dark);
            s = draw_ocean_swell_lines(s, v, w, grow, 1.0, 0.0, 0.0, dark);
            s
        }
        RecordingOverlayLook::Fish => {
            let voice = v.ocean_level();
            let s = draw_ocean_water_bands(s, v, w, grow, voice, dark);
            draw_teardrop_fish_school(s, v, w, grow, voice, dark)
        }
        RecordingOverlayLook::Glow => {
            let s = draw_bioluminescent_school(s, v, w, grow, dark);
            draw_ocean_swell_lines(s, v, w, grow, 0.62, 0.0, 0.0, dark)
        }
        RecordingOverlayLook::Fizz => draw_fizz_glasses(s, v, w, grow, 0.0, 0.0, dark),
        RecordingOverlayLook::Legacy => draw_particles(s, v, w, grow, dark),
    }
}

/// Transcribing state: folds each of the 11 active looks smoothly into its signature calm spinner.
pub fn work(
    s: Shape,
    look: RecordingOverlayLook,
    v: &Voice,
    w: f32,
    morph: f32,
    clock: f32,
    dark: bool,
) -> Shape {
    let morph = morph.clamp(0.0, 1.0);
    let edge = edge_for(w);
    let span = (w - 2.0 * edge).max(16.0);
    let (hue, cx) = (v.hue, w * 0.5);

    match look {
        RecordingOverlayLook::Bars => {
            let head = clock.rem_euclid(1.0);
            let mut s = s;
            for k in 0..28 {
                let f = k as f32 / 28.0;
                let h = v.snap_at(f);
                let x0 = edge + span * f;
                let (sin_a, cos_a) = (f * TAU - PI * 0.5).sin_cos();
                let dist = (f - head).rem_euclid(1.0);
                let glow = (1.0 - dist * 3.2).max(0.0);
                let len = 4.0 + 9.0 * (0.35 * h + 0.65 * glow);
                let half = 1.5 + 18.0 * h;
                let a = [
                    lerp(x0, cx + 9.0 * cos_a, morph),
                    lerp(CY - half, CY - 1.0 + 9.0 * sin_a, morph),
                ];
                let b = [
                    lerp(x0, cx + (9.0 + len) * cos_a, morph),
                    lerp(CY + half, CY - 1.0 + (9.0 + len) * sin_a, morph),
                ];
                let alpha = 80.0 + 175.0 * (glow * morph).max((1.0 - morph) * (0.4 + h)).min(1.0);
                s = s.segment(a, b, 3.0, LineCap::Round, ink(dark, hue + f * 60.0, alpha));
            }
            s
        }
        RecordingOverlayLook::Ribbon => {
            let spin = clock * 1.6 * PI;
            let n = 80usize;
            let pts: Vec<[f32; 2]> = (0..=n)
                .map(|i| {
                    let f = i as f32 / n as f32;
                    let h = v.snap_at(f);
                    let a = f * TAU + spin;
                    let r = 13.0 + 6.0 * h * (1.0 - 0.5 * morph);
                    [
                        lerp(edge + span * f, cx + r * a.cos() * 1.25, morph),
                        lerp(SIM_BASE - 26.0 * h, CY - 2.0 + r * a.sin(), morph),
                    ]
                })
                .collect();
            let mut s = s;
            let step = 4usize;
            let mut i = 0;
            while i < n {
                let end = (i + step).min(n);
                let tail = (i + end) as f32 / (2 * n) as f32;
                s = s.stroke(
                    pts[i..=end].to_vec(),
                    1.4 + 1.6 * tail,
                    ink(dark, hue + tail * 90.0, 40.0 + 215.0 * tail),
                );
                i = end;
            }
            let head = pts[n];
            let s = circle(s, head, 4.8 * morph + 1.0, ink(dark, hue + 90.0, 80.0));
            circle(
                s,
                head,
                2.6 * morph + 0.5,
                ink_core(dark, hue + 90.0, 255.0),
            )
        }
        RecordingOverlayLook::Wave => {
            // Mirror Wave `drawWork`: morphs mirrored contour into pulsing luminous capsule
            let pulse = 0.5 + 0.5 * (clock * 4.0).sin();
            let half_span = span * 0.5;
            let half_w = lerp(half_span, 26.0 + 8.0 * pulse, morph);
            let steps = 56usize;
            let mut top = Vec::with_capacity(steps + 1);
            let mut bottom = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let f = i as f32 / steps as f32;
                let x = cx - half_w + 2.0 * half_w * f;
                let frozen = 1.0 + 18.0 * v.snap_at(f);
                let capsule = (6.0 + 2.0 * pulse) * (PI * f).sin().max(0.0).powf(0.35);
                let amp = lerp(frozen, capsule, morph).max(0.5);
                top.push([x, CY - amp]);
                bottom.push([x, CY + amp]);
            }
            let mut poly = Vec::with_capacity((steps + 1) * 2);
            poly.extend_from_slice(&top);
            for p in bottom.iter().rev() {
                poly.push(*p);
            }
            let s = s.rounded_rect(
                [cx - half_w - 6.0, CY - 14.0, 2.0 * half_w + 12.0, 28.0],
                14.0,
                ink(dark, hue + 50.0, 52.0 * pulse * morph),
            );
            let grad = ShapeGradient::linear(
                [cx - half_w, 0.0],
                [cx + half_w, 0.0],
                [
                    (0.0, ink(dark, hue, 130.0)),
                    (0.5, ink(dark, hue + 50.0, 235.0)),
                    (1.0, ink(dark, hue + 100.0, 130.0)),
                ],
            );
            s.fill_gradient(poly, grad)
        }
        RecordingOverlayLook::Aurora => draw_aurora(s, v, w, morph, clock, 1.0, dark),
        RecordingOverlayLook::Pulse => {
            // Pulse `drawWork`: morphs ring to calm orbit with spinning comet & breathing core
            let c = [cx, CY - 1.0];
            let level = v.snap_at(1.0);
            let r = lerp(11.0 + 8.0 * level, 14.0, morph);
            let s = draw_ripples(s, v, c, r, dark);
            let s = ring(s, c, r, 2.2, ink(dark, hue, 58.0 * morph + 30.0));
            let spin = (clock * 430.0).to_radians();
            let sweep = TAU * (1.0 - 0.68 * morph);
            let comet = arc(c, r, spin, sweep);
            let s = blend_line(s, &comet, 2.0 + 0.7 * morph, |f| {
                ink(dark, hue + f * 65.0, 45.0 + 210.0 * f)
            });
            let head = comet[comet.len() - 1];
            let s = circle(
                s,
                head,
                3.2 * morph + 0.8,
                ink_core(dark, hue + 65.0, 240.0),
            );
            let core_r = lerp(6.0 + 3.0 * level, 4.5 + 0.8 * (clock * 5.0).sin(), morph).max(0.6);
            circle(s, c, core_r, ink_core(dark, hue + 60.0, 255.0))
        }
        RecordingOverlayLook::Dots => {
            let mut s = s;
            let count = 5usize;
            let spacing = (20.0 * (w / SIM_WIDTH)).clamp(11.0, 20.0);
            let lag = 5usize;
            for k in 0..count {
                let idx = v
                    .work_snapshot
                    .len()
                    .saturating_sub(1 + (count - 1 - k) * lag);
                let frozen = v.work_snapshot[idx];
                let bounce = (clock * 6.0 - k as f32 * 0.7).sin().max(0.0);
                let from_y = CY - 9.0 * frozen;
                let to_y = CY + 2.0 - 9.0 * bounce;
                let y = lerp(from_y, to_y, morph);
                let r = (3.5 + 1.8 * bounce * morph + 3.5 * frozen * (1.0 - morph))
                    * (w / SIM_WIDTH).clamp(0.65, 1.0);
                let x = cx + (k as f32 - (count - 1) as f32 * 0.5) * spacing;
                let dh = hue + k as f32 * 18.0;
                s = circle(s, [x, y], r + 3.2, ink(dark, dh, 72.0 * bounce * morph));
                s = circle(s, [x, y], r, ink(dark, dh, 255.0));
            }
            s
        }
        RecordingOverlayLook::Baitball => {
            // Pulls into center spinning rapidly under a pulsing Gaussian dome of ocean swells
            let s = draw_baitball_school(s, v, w, 1.0, morph, clock, dark);
            draw_ocean_swell_lines(s, v, w, 1.0, 1.0, morph, clock, dark)
        }
        RecordingOverlayLook::Fish => {
            // School wheels in a circle while caustic shimmer sweeps across the 5 water bands
            let voice = v.ocean_level() * (1.0 - morph);
            let s = draw_ocean_water_bands(s, v, w, 1.0, voice, dark);
            let mut s = draw_teardrop_fish_school(s, v, w, 1.0, voice, dark);
            // Sweeping caustic shimmer highlight across each swell crest
            let shimmer_x = edge + span * (clock * 0.8).rem_euclid(1.0);
            for layer in 0..OCEAN_LAYERS {
                let mut seg = Vec::new();
                for p in 0..OCEAN_POINTS {
                    let x = map_sim_x(crate::voice::OceanState::x_of(p), w);
                    if (x - shimmer_x).abs() <= 46.0 {
                        let y = v.ocean.y_of(layer, p, v.time);
                        seg.push([x, y]);
                    }
                }
                if seg.len() >= 2 {
                    s = blend_line(s, &seg, 2.2, |f| {
                        let bell = (PI * f).sin().max(0.0);
                        ocean_color(dark, layer, v.time, 230.0 * morph * bell, 1.0)
                    });
                }
            }
            s
        }
        RecordingOverlayLook::Glow => {
            // Bioluminescent orbs spiral in center while 3 elliptical sonar pings radiate outward
            let cy = SIM_BASE - 15.0;
            let mut s = s;
            for k in 0..3 {
                let age = (clock / 0.9 + k as f32 / 3.0).rem_euclid(1.0);
                let rx = (8.0 + 115.0 * age) * (w / SIM_WIDTH).clamp(0.45, 1.0);
                let ry = 4.0 + 26.0 * age;
                let pts = ellipse_pts([cx, cy], rx, ry, 40);
                let col = glow_color(dark, 25.0, 0.0, v.time, 175.0 * (1.0 - age).powi(2) * morph);
                s = s.stroke_with(pts, true, 1.3, LineCap::Round, col);
            }
            let s = draw_bioluminescent_school(s, v, w, 1.0, dark);
            draw_ocean_swell_lines(s, v, w, 1.0, 0.62, 0.0, 0.0, dark)
        }
        RecordingOverlayLook::Fizz => draw_fizz_glasses(s, v, w, 1.0, morph, clock, dark),
        RecordingOverlayLook::Legacy => draw_particles(s, v, w, 1.0, dark),
    }
}

/// Aurora: 3 translucent glowing northern-lights ribbons with subtle crest sparkles, morphing
/// cleanly into a 3-strand spinning luminous braid in `work`.
fn draw_aurora(
    mut s: Shape,
    v: &Voice,
    w: f32,
    morph: f32,
    clock: f32,
    grow: f32,
    dark: bool,
) -> Shape {
    let edge = edge_for(w);
    let span = (w - 2.0 * edge).max(16.0);
    let drift = clock * 40.0 * morph;
    const WAVES: [(f32, f32, f32); 3] = [(2.2, 0.0, 2.2), (3.1, 1.9, 1.6), (1.6, 3.7, 1.2)];
    let steps = 84usize;

    let mut wave_pts: [Vec<[f32; 2]>; 3] = [
        Vec::with_capacity(steps + 1),
        Vec::with_capacity(steps + 1),
        Vec::with_capacity(steps + 1),
    ];

    for (k, &(base_freq, base_shift, _)) in WAVES.iter().enumerate() {
        let fk = k as f32;
        let freq = lerp(base_freq, 2.0, morph);
        let shift = lerp(base_shift, fk * TAU / 3.0, morph);
        let ph = v.phase * (1.0 + 0.3 * fk * (1.0 - morph)) + shift;
        let live_amp = (1.8 + 19.0 * v.amplitude * (1.0 - 0.22 * fk)) * grow;
        let amp = lerp(live_amp, 9.0, morph);
        for i in 0..=steps {
            let f = i as f32 / steps as f32;
            let env = (PI * f).sin().max(0.0).powf(1.4);
            let x = edge + span * f;
            let y = CY + amp * env * (freq * TAU * f + ph).sin();
            wave_pts[k].push([x, y]);
        }
    }

    // Translucent northern-lights curtain between upper & lower wave envelope
    let mut upper = Vec::with_capacity(steps + 1);
    let mut lower = Vec::with_capacity(steps + 1);
    for ((p0, p1), p2) in wave_pts[0]
        .iter()
        .zip(wave_pts[1].iter())
        .zip(wave_pts[2].iter())
    {
        let x = p0[0];
        let y_min = p0[1].min(p1[1]).min(p2[1]) - 0.5;
        let y_max = p0[1].max(p1[1]).max(p2[1]) + 0.5;
        upper.push([x, y_min]);
        lower.push([x, y_max]);
    }
    let mut curtain = Vec::with_capacity((steps + 1) * 2);
    curtain.extend_from_slice(&upper);
    for p in lower.iter().rev() {
        curtain.push(*p);
    }
    let curtain_alpha = (34.0 + 26.0 * v.amplitude.max(morph * 0.5)) * grow;
    let curtain_grad = ShapeGradient::linear(
        [edge, 0.0],
        [edge + span, 0.0],
        [
            (0.0, ink(dark, v.hue + drift, 0.0)),
            (0.25, ink(dark, v.hue + 25.0 + drift, curtain_alpha)),
            (0.75, ink(dark, v.hue + 85.0 + drift, curtain_alpha)),
            (1.0, ink(dark, v.hue + 115.0 + drift, 0.0)),
        ],
    );
    s = s.fill_gradient(curtain, curtain_grad);

    // Three layered glowing ribbons (diffuse aura + mid glow + bright crisp strand)
    for (k, &(_, _, pen)) in WAVES.iter().enumerate() {
        let h = v.hue + k as f32 * 45.0 + drift;
        s = s
            .stroke(wave_pts[k].clone(), pen + 4.8, ink(dark, h, 46.0 * grow))
            .stroke(wave_pts[k].clone(), pen + 2.0, ink(dark, h, 96.0 * grow))
            .stroke(wave_pts[k].clone(), pen, ink(dark, h, 236.0 * grow));
    }

    // Subtle twinkling aurora sparkles dancing along the main crest
    let energy = v.amplitude.max(morph * 0.45);
    if energy > 0.14 && w >= 140.0 {
        for sp in 0..5 {
            let fsp = sp as f32;
            let frac =
                (0.14 + 0.18 * fsp + 0.04 * (v.time * 0.9 + fsp * 1.7).sin()).clamp(0.08, 0.92);
            let idx = ((frac * steps as f32) as usize).min(steps);
            let pt = wave_pts[sp % 3][idx];
            let twinkle = 0.45 + 0.55 * (v.time * 4.5 + fsp * 2.1).sin();
            let size = (2.0 + 2.4 * energy) * twinkle * grow;
            let col = ink_core(dark, v.hue + fsp * 28.0 + drift, 195.0 * twinkle * energy);
            s = draw_sparkle(s, pt[0], pt[1], size, col, col.alpha(col.a * 0.5));
        }
    }
    s
}

fn draw_ripples(mut s: Shape, v: &Voice, c: [f32; 2], r: f32, dark: bool) -> Shape {
    for start in &v.ripples {
        let age = ((v.time - start) / 0.8).clamp(0.0, 1.0);
        s = ring(
            s,
            c,
            r + 22.0 * out_cubic(age),
            1.6 * (1.0 - age) + 0.5,
            ink(dark, v.hue, 200.0 * (1.0 - age).powi(2)),
        );
    }
    s
}

/// 5-layer glowing ocean swell lines (`oceanLooks.ts::drawLines`).
#[allow(clippy::too_many_arguments)]
fn draw_ocean_swell_lines(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    strength: f32,
    work_dome: f32,
    clock: f32,
    dark: bool,
) -> Shape {
    let cx = w * 0.5;
    let dome_scale = (w / SIM_WIDTH).clamp(0.45, 1.0);
    for layer in 0..OCEAN_LAYERS {
        let pts: Vec<[f32; 2]> = (0..OCEAN_POINTS)
            .map(|p| {
                let sim_x = crate::voice::OceanState::x_of(p);
                let x = map_sim_x(sim_x, w);
                let dome = if work_dome > 0.001 {
                    let dx = (x - cx) / (46.0 * dome_scale);
                    (-dx * dx).exp() * (5.0 + 1.5 * (clock * 5.0).sin()) * work_dome
                } else {
                    0.0
                };
                let y = (v.ocean.y_of(layer, p, v.time) - dome).clamp(4.0, SIM_BASE);
                [x, y]
            })
            .collect();

        // Wide translucent sea glow + crisp top line with smooth horizontal edge fades
        let glow_alpha = 60.0 * grow * strength;
        let line_alpha = (150.0 + 20.0 * layer as f32) * grow * strength;
        s = blend_line(s, &pts, 4.4, |f| {
            let fade = stops(f, &[(0.0, 0.0), (0.08, 1.0), (0.92, 1.0), (1.0, 0.0)]);
            ocean_color(dark, layer, v.time, glow_alpha * fade, 0.0)
        });
        s = blend_line(s, &pts, 1.6, |f| {
            let fade = stops(f, &[(0.0, 0.0), (0.08, 1.0), (0.92, 1.0), (1.0, 0.0)]);
            ocean_color(dark, layer, v.time, line_alpha * fade, 0.25)
        });
    }
    s
}

/// 5-layer translucent filled ocean water bands (`oceanLooks.ts::drawBands`).
fn draw_ocean_water_bands(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    light: f32,
    dark: bool,
) -> Shape {
    let edge = edge_for(w);
    let right = w - edge;
    for layer in (0..OCEAN_LAYERS).rev() {
        let mut pts = Vec::with_capacity(OCEAN_POINTS);
        for p in 0..OCEAN_POINTS {
            let sim_x = crate::voice::OceanState::x_of(p);
            let x = map_sim_x(sim_x, w);
            let y = v.ocean.y_of(layer, p, v.time).clamp(4.0, SIM_BASE - 0.6);
            pts.push([x, y]);
        }
        let mut poly = Vec::with_capacity(OCEAN_POINTS + 2);
        poly.extend_from_slice(&pts);
        poly.push([right, SIM_BASE + 0.6]);
        poly.push([edge, SIM_BASE + 0.6]);

        let band_alpha = (34.0 + 6.0 * layer as f32 + 12.0 * light) * grow;
        let fill_grad = ShapeGradient::linear(
            [edge, 0.0],
            [right, 0.0],
            [
                (0.0, ocean_color(dark, layer, v.time, 0.0, light)),
                (0.08, ocean_color(dark, layer, v.time, band_alpha, light)),
                (0.92, ocean_color(dark, layer, v.time, band_alpha, light)),
                (1.0, ocean_color(dark, layer, v.time, 0.0, light)),
            ],
        );
        s = s.fill_gradient(poly, fill_grad);

        let crest_alpha = (185.0 + 65.0 * light) * grow;
        s = blend_line(s, &pts, 1.3 + 0.45 * light, |f| {
            let fade = stops(f, &[(0.0, 0.0), (0.08, 1.0), (0.92, 1.0), (1.0, 0.0)]);
            ocean_color(dark, layer, v.time, crest_alpha * fade, 1.0)
        });
    }
    s
}

/// Swirling elliptical bait ball (`oceanLooks.ts::BaitBallVisual`).
fn draw_baitball_school(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    work_morph: f32,
    clock: f32,
    dark: bool,
) -> Shape {
    let scale = (w / SIM_WIDTH).clamp(0.45, 1.0);
    let voice = v.ocean_level() * (1.0 - work_morph);
    let drift_x = (v.time * 0.35).sin() * 68.0 * scale * (1.0 - work_morph);
    let cx = w * 0.5 + drift_x;
    let lift = 4.0 + 38.0 * v.ocean_level();
    let cy =
        lerp(SIM_BASE - 5.0 - lift * 0.72, SIM_BASE - 15.0, work_morph).clamp(15.0, SIM_BASE - 5.0);
    let rx = lerp(
        (14.0 + 26.0 * v.ocean_level()) * scale,
        18.0 * scale,
        work_morph,
    );
    let ry = rx / 2.5;
    let spin_rate = lerp(1.9 + 3.2 * v.ocean_level(), 4.8, work_morph);

    for (i, f) in v.ocean.fish.iter().enumerate() {
        let fi = i as f32;
        let shell = 0.26 + 0.74 * ((fi * 0.618_034).fract());
        let ang = v.time * spin_rate + clock * 2.2 * work_morph + fi * 2.399_96 + f.phase * 0.3;
        let x = cx + ang.cos() * rx * shell;
        let y = (cy + (ang * 1.15 + fi * 0.12).sin() * ry * shell).clamp(7.0, SIM_BASE - 2.0);
        let r = (f.r * 0.85 * scale * grow).max(0.9);
        let col = fish_color(dark, v.hue, f.hue, 255.0 * grow);

        if voice > 0.05 {
            s = circle(
                s,
                [x, y],
                r + 2.5 * voice * scale,
                col.alpha(72.0 / 255.0 * voice * grow),
            );
        }
        s = circle(s, [x, y], r, col);
        s = ring(
            s,
            [x, y],
            r + 0.9,
            0.9,
            col.alpha(((100.0 + 120.0 * voice) / 255.0) * grow),
        );
    }
    s
}

/// Animated boid-flocking teardrop fish with wagging tails (`oceanLooks.ts::RealFishVisual`).
fn draw_teardrop_fish_school(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    voice: f32,
    dark: bool,
) -> Shape {
    let scale = (w / SIM_WIDTH).clamp(0.50, 1.0);
    let size_mult = (1.0 + 0.3 * voice) * scale * grow;

    // Sort depth subtly by index parity (far fish slightly smaller/dimmer for ocean depth parallax)
    for (i, f) in v.ocean.fish.iter().enumerate() {
        let depth = if i % 3 == 0 { 0.78 } else { 1.0 };
        let x = map_sim_x(f.x, w);
        let y = f.y.clamp(7.0, SIM_BASE - 2.0);
        let vx = if f.vx.abs() > 0.1 { f.vx } else { 0.1 };
        let angle = f.vy.atan2(vx);
        let (sin_a, cos_a) = angle.sin_cos();
        let rot = |lx: f32, ly: f32| -> [f32; 2] {
            [x + lx * cos_a - ly * sin_a, y + lx * sin_a + ly * cos_a]
        };

        let r = (f.r * size_mult * depth).max(0.95);
        let len = (2.2 + r * 1.55) * depth;
        let wag = (v.time * (10.0 + 14.0 * voice) + f.phase * 5.0).sin() * r * (0.45 + 0.3 * voice);

        let body_col = fish_color(dark, v.hue, f.hue, 240.0 * grow * depth);
        let tail_col = fish_color(dark, v.hue, f.hue, 172.0 * grow * depth);

        // Curved teardrop body polygon
        let body = vec![
            rot(len, 0.0),
            rot(len * 0.45, -r * 0.56),
            rot(-len * 0.08, -r * 0.52),
            rot(-len * 0.60, 0.0),
            rot(-len * 0.08, r * 0.52),
            rot(len * 0.45, r * 0.56),
        ];
        let tail = vec![
            rot(-len * 0.50, 0.0),
            rot(-len * 1.08, -r * 0.78 + wag),
            rot(-len * 1.08, r * 0.78 + wag),
        ];

        s = s.fill(body, body_col).fill(tail, tail_col);
    }
    s
}

/// Bioluminescent deep-sea orbs with tapered glowing light trails (`oceanLooks.ts::DeepSeaGlowVisual`).
fn draw_bioluminescent_school(mut s: Shape, v: &Voice, w: f32, grow: f32, dark: bool) -> Shape {
    let scale = (w / SIM_WIDTH).clamp(0.50, 1.0);
    for f in &v.ocean.fish {
        let len = f.trail_len as usize;
        for k in 1..len {
            let share = k as f32 / len as f32;
            let p0 = [
                map_sim_x(f.trail[k - 1][0], w),
                f.trail[k - 1][1].clamp(5.0, SIM_BASE),
            ];
            let p1 = [
                map_sim_x(f.trail[k][0], w),
                f.trail[k][1].clamp(5.0, SIM_BASE),
            ];
            let col = glow_color(dark, f.hue, f.phase, v.time, 118.0 * share * grow);
            s = s.segment(p0, p1, (f.r * share * scale).max(0.5), LineCap::Round, col);
        }

        let x = map_sim_x(f.x, w);
        let y = f.y.clamp(5.0, SIM_BASE);
        let twinkle = 0.65 + 0.35 * (v.time * 6.0 + f.phase * 3.0).sin();
        let r = (f.r * scale * grow).max(0.8);
        let halo_col = glow_color(dark, f.hue, f.phase, v.time, 76.0 * twinkle * grow);
        let core_col = glow_color(dark, f.hue, f.phase, v.time, 255.0 * twinkle * grow);
        s = circle(s, [x, y], r + 2.6 * scale, halo_col);
        s = circle(s, [x, y], (r * 0.82).max(0.6), core_col);
    }
    s
}

/// 9 effervescent glasses with gradient liquid, dancing foam beads, rising bubbles & splashes (`looks.ts::FizzVisual`).
fn draw_fizz_glasses(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    work_morph: f32,
    clock: f32,
    dark: bool,
) -> Shape {
    let edge = edge_for(w);
    let span = (w - 2.0 * edge).max(20.0);
    let pitch = span / FIZZ_LANES as f32;
    let glass_w = (pitch - if w < 150.0 { 3.0 } else { 8.0 }).max(4.0);
    let top_y = 8.0;
    let base_y = SIM_BASE;
    let hue = v.hue;
    let foam_speed = 9.0 + 6.0 * work_morph;

    let mut heights = [0.0_f32; FIZZ_LANES];
    for (i, h_slot) in heights.iter_mut().enumerate() {
        let h = if work_morph > 0.001 {
            let wave = 10.0
                + 20.0 * (0.5 + 0.5 * (TAU * (i as f32 / FIZZ_LANES as f32 - clock * 0.7)).sin());
            lerp(v.fizz.work_from[i], wave, work_morph)
        } else {
            v.fizz.levels[i]
        };
        *h_slot = h.clamp(0.0, 38.0) * grow;
    }

    for (i, &h) in heights.iter().enumerate() {
        let cx = edge + pitch * (i as f32 + 0.5);
        let left = cx - glass_w * 0.5;
        let level_y = base_y - h;
        let lane_hue = hue + (i as f32 / FIZZ_LANES as f32) * 60.0;

        // Vertical gradient effervescent liquid inside each glass
        if h > 0.3 {
            let grad = ShapeGradient::vertical(
                ink(dark, lane_hue, 195.0 * grow),
                ink(dark, lane_hue, 72.0 * grow),
            );
            s = s.rounded_rect_gradient(
                [
                    left + 1.0,
                    level_y,
                    (glass_w - 2.0).max(1.0),
                    base_y - level_y,
                ],
                2.0,
                grad,
            );
        }

        // Dancing effervescent foam bubbles across the meniscus
        let foam_col = ink(dark, hue + 40.0, 205.0 * grow);
        let foam_count = if w < 150.0 { 2usize } else { 4usize };
        for k in 0..foam_count {
            let frac = if foam_count == 1 {
                0.5
            } else {
                k as f32 / (foam_count - 1) as f32
            };
            let foam_x = left + 2.5 + frac * (glass_w - 5.0).max(1.0);
            let foam_r = (1.4 + 0.55 * (v.time * foam_speed + k as f32 + i as f32).sin())
                * (w / SIM_WIDTH).clamp(0.55, 1.0);
            s = circle(s, [foam_x, level_y - 1.0], foam_r, foam_col);
        }

        // Crisp rounded glass outline
        let outline = vec![
            [left, top_y],
            [left + glass_w, top_y],
            [left + glass_w, base_y],
            [left, base_y],
        ];
        s = s.stroke_with(
            outline,
            true,
            1.0,
            LineCap::Round,
            ink(dark, lane_hue, 148.0 * grow),
        );
    }

    // Rising bubbles inside the glasses
    let scale_r = (w / SIM_WIDTH).clamp(0.55, 1.0);
    let bubble_col = ink(dark, hue + 30.0, 232.0 * grow);
    for b in &v.fizz.bubbles[..v.fizz.bubble_count] {
        let lane = (b.lane as usize).min(FIZZ_LANES - 1);
        if b.y < base_y - heights[lane] - 1.0 {
            continue;
        }
        let x = map_sim_x(b.x, w);
        s = circle(s, [x, b.y], b.r * scale_r * grow, bubble_col);
    }

    // Expanding surface splashes when bubbles pop
    for sp in &v.fizz.splashes[..v.fizz.splash_count] {
        let age = ((v.time - sp.start) / 0.3).clamp(0.0, 1.0);
        let x = map_sim_x(sp.x, w);
        let rx = (2.0 + 5.0 * age) * scale_r;
        let ry = (1.0 + 2.0 * age) * scale_r;
        let col = ink(dark, hue + 40.0, 200.0 * (1.0 - age) * grow);
        s = s.stroke_with(
            ellipse_pts([x, sp.y], rx, ry, 14),
            true,
            1.0,
            LineCap::Round,
            col,
        );
    }
    s
}

/// Cleaning up: scribbled word bars combed straight by a glowing sweeping purple caret (`tidyLines.ts`).
pub fn tidy(mut s: Shape, w: f32, now: f32, text: Color, purple: Color) -> Shape {
    const ROWS: [[(f32, f32, f32, f32); 7]; 3] = [
        [
            (17.0, 2.1, -2.8, 0.4),
            (11.0, -3.0, 1.9, 2.2),
            (20.0, 1.2, 3.1, 4.0),
            (9.0, -1.8, -1.2, 5.1),
            (15.0, 3.3, 2.4, 1.0),
            (22.0, -2.2, -3.0, 3.3),
            (8.0, 0.6, 1.0, 5.8),
        ],
        [
            (10.0, -2.4, 2.9, 1.7),
            (23.0, 1.9, -1.5, 3.9),
            (13.0, -0.8, 3.3, 0.2),
            (18.0, 3.6, -2.6, 2.7),
            (12.0, -3.1, 0.9, 4.8),
            (9.0, 2.0, -3.2, 5.5),
            (14.0, -1.1, 2.0, 1.3),
        ],
        [
            (21.0, 0.9, 1.4, 2.9),
            (8.0, -3.4, -2.2, 0.8),
            (16.0, 2.7, 3.0, 5.0),
            (12.0, -1.5, -3.1, 1.5),
            (19.0, 1.1, 2.2, 3.6),
            (10.0, -2.8, -0.7, 4.4),
            (13.0, 3.0, 1.6, 0.1),
        ],
    ];
    let appear = smooth((now - 0.05) / 0.35);
    let cycle = now.rem_euclid(2.1);
    let left = w * 0.5 - 66.0;
    let caret = left - 10.0 + 152.0 * smooth(cycle / 1.35);
    let loosen = smooth((cycle - 1.75) / 0.35);

    for (row, words) in ROWS.iter().enumerate() {
        let (y, mut x) = (CY - 9.0 + 9.0 * row as f32, left);
        for &(len, dx, dy, phase) in words {
            let combed = smooth((caret - (x + len)) / 14.0) * (1.0 - loosen);
            let loose = 1.0 - combed;
            let lit = (1.0 - (caret - (x + len * 0.5)).abs() / 18.0).max(0.0) * (1.0 - loosen);
            let h = 3.0 + if combed <= 0.5 { 0.8 * loose } else { 0.0 };
            let color = text
                .alpha((70.0 + 125.0 * combed) / 255.0 * appear)
                .mix(purple.alpha(appear), lit);
            s = s.rounded_rect(
                [
                    x + loose * dx,
                    y + loose * (dy + 1.2 * (now * 5.0 + phase).sin()) - h * 0.5,
                    len * (0.85 + 0.15 * combed),
                    h,
                ],
                1.5,
                color,
            );
            x += len + 5.0;
        }
    }

    // Glowing caret beam + crisp purple sweep + subtle AI cleanup sparkles around the caret
    let caret_alpha = 0.92 * appear * (1.0 - smooth((cycle - 1.30) / 0.15));
    if caret_alpha > 0.01 {
        s = s
            .segment(
                [caret, CY - 16.0],
                [caret, CY + 16.0],
                6.0,
                LineCap::Round,
                purple.alpha(caret_alpha * 0.24),
            )
            .segment(
                [caret, CY - 15.0],
                [caret, CY + 15.0],
                1.9,
                LineCap::Round,
                purple.alpha(caret_alpha),
            );
        let tw = 0.55 + 0.45 * (now * 7.5).sin();
        s = draw_sparkle(
            s,
            caret + 3.0,
            CY - 13.0,
            3.6 * tw,
            purple.alpha(caret_alpha * tw),
            purple.alpha(caret_alpha * tw * 0.5),
        );
    }
    s
}

/// Verdict disc when a recording completes (sparkles + confetti + check + afterglow) or is
/// canceled/errored (core flash + shockwave rings + cancel bubbles + shake + cross).
pub fn verdict(
    mut s: Shape,
    w: f32,
    now: f32,
    good: bool,
    tone: Color,
    sparks: [Color; 3],
) -> Shape {
    let home = [w * 0.5, CY];
    if good {
        // 1. Gathering lead-in sparkles (`moments.ts::drawGatheringSparkles`)
        let pop_at = 0.12;
        if now < pop_at {
            let gather = phase_window(now, 0.0, pop_at);
            let pull = gather * gather;
            let a = 1.0 - 0.45 * gather;
            const LEAD: [(f32, f32, f32); 5] = [
                (0.50, 0.42, 8.5),
                (0.37, 0.28, 5.0),
                (0.64, 0.30, 6.2),
                (0.41, 0.58, 4.5),
                (0.61, 0.55, 5.5),
            ];
            for (xf, yf, sz) in LEAD {
                let sx = xf * w;
                let sy = yf * BAND_H;
                s = draw_sparkle(
                    s,
                    lerp(sx, home[0], pull),
                    lerp(sy, home[1], pull),
                    sz * (1.0 - 0.65 * pull),
                    sparks[2].alpha(a),
                    sparks[2].alpha(a * 0.55),
                );
            }
        }

        // 2. Partner & tone expanding celebration rings
        let ring_tones = [sparks[2], tone];
        for (k, &rt) in ring_tones.iter().enumerate() {
            let age = phase_window(now, pop_at + 0.09 * k as f32, 0.60);
            if age > 0.0 && age < 1.0 {
                let fade = (1.0 - age).powi(2);
                s = ring(
                    s,
                    home,
                    13.0 + 21.0 * out_cubic(age),
                    0.6 + 2.2 * fade,
                    rt.alpha(0.82 * fade),
                );
            }
        }

        // 3. Celebratory confetti burst (24 particles fanning wide with smooth ease)
        let burst_age = phase_window(now, pop_at, 0.90);
        if burst_age > 0.0 && burst_age < 1.0 {
            for i in 0..24 {
                let fi = i as f32;
                let angle = fi * TAU / 24.0 + ((i * 5) % 7) as f32 * 0.06;
                let reach = (28.0 + 26.0 * (((i * 11) % 7) as f32 / 6.0)) * out_cubic(burst_age);
                let p = [
                    home[0] + angle.cos() * reach * 1.58,
                    home[1] + angle.sin() * reach * 0.58 + 4.5 * burst_age * burst_age,
                ];
                let r = (1.5 + 1.1 * ((i % 3) as f32 * 0.5)) * (1.0 - 0.72 * burst_age);
                s = circle(
                    s,
                    p,
                    r,
                    sparks[i % 3].alpha((1.0 - burst_age * burst_age).max(0.0)),
                );
            }
        }

        // 4. Breathing halo + popped disc (`moments.ts::drawDisc`)
        let pop = phase_window(now, pop_at * 0.5, 0.28);
        let r = 13.5 * out_back(pop);
        if r > 0.2 {
            let settled = phase_window(now, pop_at * 0.5 + 0.28, 0.4);
            let breathe = 0.5 + 0.5 * (now * 2.6).sin();
            let halo = r + 3.0 + 2.5 * breathe * settled;
            s = circle(
                s,
                home,
                halo,
                tone.alpha((28.0 + 24.0 * breathe * settled) / 255.0),
            );
            s = circle(s, home, r, tone);
        }

        // 5. Animated check stroke
        let draw = out_cubic(phase_window(now, pop_at + 0.08, 0.26));
        if draw > 0.0 {
            let at = |x: f32, y: f32| [home[0] + x, home[1] + y];
            let mark = Shape::new()
                .stroke(
                    vec![at(-5.8, 0.4), at(-1.8, 4.4), at(6.0, -4.4)],
                    2.6,
                    Color::WHITE,
                )
                .drawn(draw);
            s.ops.extend(mark.ops);
        }

        // 6. Twinkling afterglow sparkles beside the check (`moments.ts::AFTERGLOW`)
        let glow = phase_window(now, pop_at + 0.26, 0.30);
        if glow > 0.0 {
            const AFTERGLOW: [(f32, f32, f32, f32); 3] = [
                (23.0, -11.0, 4.5, 0.0),
                (-22.0, -8.0, 3.6, 2.1),
                (19.0, 11.0, 3.2, 4.2),
            ];
            for (dx, dy, sz, off) in AFTERGLOW {
                let tw = 0.5 + 0.5 * (now * 3.0 + off).sin();
                let alpha = glow * (70.0 + 155.0 * tw) / 255.0;
                s = draw_sparkle(
                    s,
                    home[0] + dx,
                    home[1] + dy,
                    sz * (0.6 + 0.4 * tw),
                    sparks[2].alpha(alpha),
                    sparks[2].alpha(alpha * 0.55),
                );
            }
        }
    } else {
        // Canceled / Error choreography (`moments.ts::drawCanceledChoreography`)
        let pop_at = 0.10;
        let center = [
            home[0] + shake_offset(now, pop_at + 0.10, 0.40, 4.0, 3.5),
            home[1],
        ];

        // 1. Triple expanding shockwave rings
        let ring_tones = [sparks[0], tone, tone];
        for (k, &rt) in ring_tones.iter().enumerate() {
            let age = phase_window(now, pop_at + 0.08 * k as f32, 0.60);
            if age > 0.0 && age < 1.0 {
                let fade = (1.0 - age).powi(2);
                s = ring(
                    s,
                    home,
                    13.0 + 30.0 * out_cubic(age),
                    0.6 + 2.3 * fade,
                    rt.alpha(0.78 * fade),
                );
            }
        }

        // 2. Cancel bubble burst with outer stroke rings (`moments.ts::drawBubbles`)
        let burst_age = phase_window(now, pop_at, 0.85);
        if burst_age > 0.0 && burst_age < 1.0 {
            let life = 1.0 - burst_age;
            for i in 0..22 {
                let fi = i as f32;
                let angle = fi * TAU / 22.0 + ((i * 7) % 5) as f32 * 0.14;
                let reach = (24.0 + 32.0 * (((i * 13) % 7) as f32 / 6.0)) * out_cubic(burst_age);
                let p = [
                    home[0] + angle.cos() * reach * 1.42,
                    home[1] + angle.sin() * reach * 0.62,
                ];
                let r = (2.0 + 1.6 * ((i % 3) as f32 * 0.5)) * (0.5 + 0.5 * life);
                let col = sparks[i % 3].alpha(life * 0.88);
                s = circle(s, p, r, col);
                if life > 0.35 {
                    s = ring(s, p, r + 1.6, 0.9, col.alpha(col.a * 0.45));
                }
            }
        }

        // 3. Hot core flash
        let core = phase_window(now, pop_at, 0.18);
        if core > 0.0 && core < 1.0 {
            s = circle(
                s,
                home,
                6.0 + 20.0 * out_cubic(core),
                Color::srgb(0xffd08a).alpha(0.85 * (1.0 - core)),
            );
        }

        // 4. Slam disc with settle halo
        let slam = phase_window(now, pop_at * 0.5, 0.22);
        if slam > 0.0 {
            let r = (13.5 * (1.65 - 0.65 * out_back_overshoot(slam, 3.0))).max(0.5);
            let settled = phase_window(now, pop_at * 0.5 + 0.22, 0.4);
            let breathe = 0.5 + 0.5 * (now * 2.6).sin();
            s = circle(
                s,
                center,
                r + 3.0 + 2.2 * breathe * settled,
                tone.alpha((38.0 + 22.0 * breathe * settled) / 255.0),
            );
            s = circle(s, center, r, tone.alpha((slam * 4.0).min(1.0)));
        }

        // 5. Animated cross stroke
        let draw = out_cubic(phase_window(now, pop_at + 0.06, 0.24));
        if draw > 0.0 {
            let at = |x: f32, y: f32| [center[0] + x, center[1] + y];
            let mark = Shape::new()
                .stroke(vec![at(-4.4, -4.4), at(4.4, 4.4)], 2.6, Color::WHITE)
                .stroke(vec![at(4.4, -4.4), at(-4.4, 4.4)], 2.6, Color::WHITE)
                .drawn(draw);
            s.ops.extend(mark.ops);
        }
    }
    s
}

/// 36-bar wide audio level meter for the main Quick Record panel, Compact Mode, and Mic Test.
pub fn meter(
    mut s: Shape,
    v: &Voice,
    w: f32,
    h: f32,
    [blue, green, amber, off]: [Color; 4],
) -> Shape {
    const N: usize = 36;
    let pitch = (w / N as f32).max(2.0);
    let lit = v.shown * N as f32;
    let peak_idx = ((v.peak_hold * N as f32).round() as usize).min(N.saturating_sub(1));

    for i in 0..N {
        let f = i as f32 / N as f32;
        let band_idx = (i * crate::voice::BANDS) / N;
        let band_energy = v.band(band_idx);
        let wobble = 0.5 + 0.5 * (i as f32 * 1.7 + v.time * 5.2).sin();
        let on = (lit - i as f32).clamp(0.0, 1.0);
        let is_peak = v.peak_hold > 0.06 && i == peak_idx && on < 0.75;
        let tone = if f < 0.45 {
            blue
        } else if f < 0.76 {
            green
        } else {
            amber
        };
        let idle_tall = (h * 0.24 + h * 0.12 * wobble).clamp(4.0, h);
        let active_tall =
            (h * (0.34 + 0.56 * (0.55 * band_energy + 0.45 * wobble)) * (0.65 + 0.35 * v.shown))
                .clamp(5.0, h);
        let tall = if is_peak {
            (h * 0.72).max(active_tall).min(h)
        } else {
            lerp(idle_tall, active_tall, on).min(h)
        };
        let col = if is_peak {
            tone.alpha(0.92)
        } else {
            off.mix(tone, on)
        };
        s = s.rounded_rect(
            [
                i as f32 * pitch + pitch * 0.12,
                h - tall,
                pitch * 0.76,
                tall,
            ],
            pitch * 0.38,
            col,
        );
    }
    s
}
