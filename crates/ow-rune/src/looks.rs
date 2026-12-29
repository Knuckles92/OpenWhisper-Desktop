//! All 11 OpenWhisper recording overlay looks rendered with native GPU Rune `Shape` primitives,
//! plus transcribing morph animations, AI cleanup "tidy lines", verdict ticks/crosses, and the
//! main-window level meter.

use crate::voice::Voice;
use ow_core::RecordingOverlayLook;
use rune::{Color, LineCap, Shape};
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

fn ink(dark: bool, hue: f32, alpha: f32) -> Color {
    if dark {
        hsv(hue, 0.745, 0.96, alpha / 255.0)
    } else {
        hsv(hue, 0.92, 0.80, alpha / 255.0)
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

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn circle(s: Shape, c: [f32; 2], r: f32, color: Color) -> Shape {
    let r = r.max(0.2);
    s.rounded_rect([c[0] - r, c[1] - r, 2.0 * r, 2.0 * r], r, color)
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
    s.stroke(arc(c, r, 0.0, TAU), width, color)
}

fn strip(s: Shape, top: &[[f32; 2]], bottom: &[[f32; 2]], color: impl Fn(f32) -> Color) -> Shape {
    let n = top.len().saturating_sub(1);
    if n == 0 {
        return s;
    }
    let (mut pts, mut cols) = (Vec::with_capacity(n * 6), Vec::with_capacity(n * 6));
    for i in 0..n {
        let (a, b) = (color(i as f32 / n as f32), color((i + 1) as f32 / n as f32));
        pts.extend([
            top[i],
            top[i + 1],
            bottom[i + 1],
            top[i],
            bottom[i + 1],
            bottom[i],
        ]);
        cols.extend([a, b, b, a, b, a]);
    }
    s.triangles(pts, cols)
}

fn blend_line(mut s: Shape, pts: &[[f32; 2]], width: f32, color: impl Fn(f32) -> Color) -> Shape {
    let n = pts.len().saturating_sub(1);
    let step = 5;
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

/// Listening state: draws any of the 11 OpenWhisper looks driven by the live voice ribbon.
pub fn listen(
    s: Shape,
    look: RecordingOverlayLook,
    v: &Voice,
    w: f32,
    grow: f32,
    dark: bool,
) -> Shape {
    let (hue, span) = (v.hue, (w - 2.0 * EDGE).max(20.0));
    match look {
        RecordingOverlayLook::Bars => {
            let slots = ((span / 5.0) as usize).max(4);
            let mut s = s;
            for i in 0..slots {
                let f = i as f32 / (slots - 1).max(1) as f32;
                let level = v.at(f);
                let fade = (f / 0.25).min(1.0);
                let half = (1.5 + 18.0 * level) * grow;
                s = s.rounded_rect(
                    [EDGE + i as f32 * 5.0, CY - half, 3.0, half * 2.0],
                    1.5,
                    ink(dark, hue + f * 60.0, (120.0 + 135.0 * level) * fade),
                );
            }
            s
        }
        RecordingOverlayLook::Ribbon => {
            let base = 50.0;
            let top: Vec<_> = (0..=80)
                .map(|i| {
                    let f = i as f32 / 80.0;
                    [EDGE + span * f, base - (30.0 * v.at(f) + 1.2) * grow]
                })
                .collect();
            let floor: Vec<_> = top.iter().map(|p| [p[0], base + 1.0]).collect();
            let s = strip(s, &top, &floor, |f| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.12, 50.0), (0.88, 80.0), (1.0, 0.0)]),
                )
            });
            blend_line(s, &top, 1.8, |f| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.12, 150.0), (0.88, 240.0), (1.0, 0.0)]),
                )
            })
        }
        RecordingOverlayLook::Wave => {
            let edge = |sign: f32| -> Vec<[f32; 2]> {
                (0..=90)
                    .map(|i| {
                        let f = i as f32 / 90.0;
                        [EDGE + span * f, CY + sign * (1.0 + 18.0 * v.at(f)) * grow]
                    })
                    .collect()
            };
            let (top, bottom) = (edge(-1.0), edge(1.0));
            let s = strip(s, &top, &bottom, |f| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.15, 50.0), (0.9, 100.0), (1.0, 40.0)]),
                )
            });
            let line = |f: f32| {
                ink(
                    dark,
                    hue + f * 60.0,
                    grow * stops(f, &[(0.0, 0.0), (0.15, 140.0), (0.9, 240.0), (1.0, 200.0)]),
                )
            };
            let s = blend_line(s, &top, 1.4, line);
            blend_line(s, &bottom, 1.4, line)
        }
        RecordingOverlayLook::Aurora => waves(s, v, w, 0.0, 0.0, grow, dark),
        RecordingOverlayLook::Pulse => {
            let c = [w / 2.0, CY - 1.0];
            let pop = if grow < 1.0 { out_back(grow) } else { 1.0 };
            let r = ((11.0 + 8.0 * v.shown) * pop).max(0.5);
            let s = ripples(s, v, c, r, dark);
            let s = circle(s, c, r, ink(dark, hue, 60.0 * grow));
            let s = ring(s, c, r, 2.0, ink(dark, hue + 30.0, 230.0 * grow));
            circle(
                s,
                c,
                ((6.0 + 3.0 * v.shown) * pop).max(0.5),
                ink(dark, hue + 60.0, 255.0),
            )
        }
        RecordingOverlayLook::Dots => {
            let mut s = s;
            let count = 5usize;
            let spread = (span * 0.42).min(96.0);
            let start_x = w / 2.0 - spread / 2.0;
            for i in 0..count {
                let f = i as f32 / (count - 1) as f32;
                let x = start_x + spread * f;
                let lvl = v.at(0.2 + 0.65 * f);
                let bounce = (v.phase * 1.4 + i as f32 * 0.9).sin() * (2.5 + 8.0 * lvl);
                let r = (3.4 + 4.8 * lvl) * grow;
                let c = [x, CY + bounce * grow];
                s = circle(s, c, r + 3.5, ink(dark, hue + f * 70.0, 55.0 * grow));
                s = circle(s, c, r, ink(dark, hue + f * 70.0, 235.0 * grow));
            }
            s
        }
        RecordingOverlayLook::Baitball => {
            let mut s = draw_ocean_swells(s, v, w, grow, dark, 196.0);
            let cx = w / 2.0;
            let cy = CY + 2.0;
            let radius_x = (24.0 + 18.0 * v.amplitude) * grow;
            let radius_y = (11.0 + 6.0 * v.amplitude) * grow;
            for i in 0..38 {
                let fi = i as f32;
                let ang = v.time * (1.8 + 1.4 * v.shown) + fi * 2.39996;
                let band = 0.25 + 0.75 * ((fi * 0.37).sin().abs());
                let x = cx + ang.cos() * radius_x * band;
                let y = cy + (ang * 1.3 + fi * 0.1).sin() * radius_y * band;
                let r = (1.5 + 1.4 * v.at((fi / 38.0).clamp(0.0, 1.0))) * grow;
                s = circle(
                    s,
                    [x, y],
                    r,
                    ink(dark, 185.0 + (fi * 7.0) % 55.0, 220.0 * grow),
                );
            }
            s
        }
        RecordingOverlayLook::Fish => {
            let mut s = draw_ocean_swells(s, v, w, grow, dark, 200.0);
            for i in 0..18 {
                let fi = i as f32;
                let progress = (fi / 18.0 + v.time * (0.14 + 0.12 * v.amplitude)).rem_euclid(1.0);
                let x = EDGE + span * progress;
                let wave_y = CY
                    + (progress * TAU * 1.5 - v.time * 2.4 + fi * 0.7).sin()
                        * (8.0 + 9.0 * v.at(progress));
                let r = (2.2 + 1.4 * (fi % 3.0) / 2.0) * grow;
                let col = ink(dark, 175.0 + (fi * 11.0) % 65.0, 230.0 * grow);
                s = circle(s, [x, wave_y], r, col);
                s = s.line(
                    [x - r * 2.2, wave_y - r * 0.7],
                    [x - r * 0.6, wave_y],
                    1.4,
                    LineCap::Round,
                    col,
                );
                s = s.line(
                    [x - r * 2.2, wave_y + r * 0.7],
                    [x - r * 0.6, wave_y],
                    1.4,
                    LineCap::Round,
                    col,
                );
            }
            s
        }
        RecordingOverlayLook::Glow => {
            let mut s = draw_ocean_swells(s, v, w, grow, dark, 225.0);
            for i in 0..24 {
                let fi = i as f32;
                let f = (fi / 24.0 + v.time * 0.08).rem_euclid(1.0);
                let x = EDGE + span * f;
                let y = CY + (fi * 1.7 + v.time * 1.8).sin() * (12.0 * grow) - 6.0 * v.at(f) * grow;
                let r = (1.8 + 2.4 * v.at(f)) * grow;
                let h = 165.0 + (fi * 13.0) % 110.0;
                s = circle(s, [x, y], r * 2.6, ink(dark, h, 48.0 * grow));
                s = circle(s, [x, y], r, ink(dark, h, 240.0 * grow));
            }
            s
        }
        RecordingOverlayLook::Fizz => {
            let mut s = s;
            let lanes = 9usize;
            for lane in 0..lanes {
                let f = (lane as f32 + 0.5) / lanes as f32;
                let x = EDGE + span * f;
                let lvl = v.at(f);
                for b in 0..4 {
                    let fb = b as f32;
                    let rise = (v.time * (0.65 + 1.3 * lvl) + fb * 0.25 + lane as f32 * 0.13)
                        .rem_euclid(1.0);
                    let y = 50.0 - rise * (36.0 * (0.35 + 0.65 * lvl)) * grow;
                    let wobble = (rise * TAU + fb + lane as f32).sin() * 3.0;
                    let r = (1.5 + 2.2 * lvl * (1.0 - rise * 0.4)) * grow;
                    let alpha = (1.0 - rise) * (150.0 + 100.0 * lvl) * grow;
                    s = circle(s, [x + wobble, y], r, ink(dark, hue + f * 80.0, alpha));
                }
            }
            s
        }
        RecordingOverlayLook::Legacy => {
            let mut s = s;
            let count = 34usize;
            for i in 0..count {
                let fi = i as f32;
                let f = fi / count as f32;
                let lvl = v.at(f);
                let drift_x = EDGE + span * ((f + v.time * 0.09).rem_euclid(1.0));
                let drift_y = CY + (fi * 2.1 + v.time * 3.2).sin() * (4.0 + 17.0 * lvl) * grow;
                let r = (1.4 + 2.4 * lvl) * grow;
                let h = hue + fi * 11.0;
                s = circle(s, [drift_x, drift_y], r + 2.2, ink(dark, h, 50.0 * grow));
                s = circle(s, [drift_x, drift_y], r, ink(dark, h, 225.0 * grow));
            }
            s
        }
    }
}

fn draw_ocean_swells(
    mut s: Shape,
    v: &Voice,
    w: f32,
    grow: f32,
    dark: bool,
    base_hue: f32,
) -> Shape {
    let span = (w - 2.0 * EDGE).max(20.0);
    for layer in 0..4 {
        let fl = layer as f32;
        let pts: Vec<[f32; 2]> = (0..=48)
            .map(|i| {
                let f = i as f32 / 48.0;
                let amp = (3.5 + 7.5 * v.at(f)) * grow;
                let y = 44.0 - fl * 5.2
                    + (f * TAU * (1.2 + fl * 0.25) - v.time * (1.6 + fl * 0.35)).sin() * amp;
                [EDGE + span * f, y]
            })
            .collect();
        s = s.stroke(
            pts,
            1.3,
            ink(dark, base_hue + fl * 12.0, (70.0 + fl * 25.0) * grow),
        );
    }
    s
}

/// Transcribing state: folds the active look into a calm spinner. `morph` runs `0.0..=1.0`.
pub fn work(
    s: Shape,
    look: RecordingOverlayLook,
    v: &Voice,
    w: f32,
    morph: f32,
    clock: f32,
    dark: bool,
) -> Shape {
    let (hue, span, cx) = (v.hue, (w - 2.0 * EDGE).max(20.0), w / 2.0);
    match look {
        RecordingOverlayLook::Bars => {
            let head = clock.rem_euclid(1.0);
            let mut s = s;
            for k in 0..28 {
                let f = k as f32 / 28.0;
                let h = v.at(f);
                let x0 = EDGE + span * f;
                let (sin, cos) = (f * TAU - PI / 2.0).sin_cos();
                let glow = (1.0 - (f - head).rem_euclid(1.0) * 3.2).max(0.0);
                let len = 4.0 + 9.0 * (0.35 * h + 0.65 * glow);
                let half = 1.5 + 18.0 * h;
                let a = [
                    lerp(x0, cx + 9.0 * cos, morph),
                    lerp(CY - half, CY - 1.0 + 9.0 * sin, morph),
                ];
                let b = [
                    lerp(x0, cx + (9.0 + len) * cos, morph),
                    lerp(CY + half, CY - 1.0 + (9.0 + len) * sin, morph),
                ];
                let alpha = 80.0 + 175.0 * (glow * morph).max((1.0 - morph) * (0.4 + h)).min(1.0);
                s = s.line(a, b, 3.0, LineCap::Round, ink(dark, hue + f * 60.0, alpha));
            }
            s
        }
        RecordingOverlayLook::Ribbon => {
            let spin = clock * 1.6 * PI;
            let pts: Vec<_> = (0..=80)
                .map(|i| {
                    let f = i as f32 / 80.0;
                    let h = v.at(f);
                    let a = f * TAU + spin;
                    let r = 13.0 + 6.0 * h * (1.0 - 0.5 * morph);
                    [
                        lerp(EDGE + span * f, cx + r * a.cos() * 1.25, morph),
                        lerp(50.0 - 30.0 * h, CY - 2.0 + r * a.sin(), morph),
                    ]
                })
                .collect();
            let s = blend_line(s, &pts, 2.4, |f| {
                ink(dark, hue + f * 90.0, 40.0 + 215.0 * f)
            });
            circle(
                s,
                pts[pts.len() - 1],
                2.6 * morph + 0.5,
                ink(dark, hue + 90.0, 255.0),
            )
        }
        RecordingOverlayLook::Aurora => waves(s, v, w, morph, clock, 1.0, dark),
        RecordingOverlayLook::Dots => {
            let mut s = s;
            for i in 0..5 {
                let f = i as f32 / 4.0;
                let x = cx - 36.0 + f * 72.0;
                let bounce = (clock * 4.5 - i as f32 * 0.55).sin() * 6.5;
                s = circle(s, [x, CY + bounce], 4.2, ink(dark, hue + f * 60.0, 235.0));
            }
            s
        }
        _ => {
            let c = [cx, CY - 1.0];
            let spin = clock * 2.2 * PI;
            let r = 12.0 + 3.0 * (1.0 - morph);
            let s = ring(s, c, r, 2.0, ink(dark, hue, 65.0));
            let comet = arc(c, r, spin, 2.3);
            let s = blend_line(s, &comet, 2.6, |f| {
                ink(dark, hue + f * 70.0, 50.0 + 205.0 * f)
            });
            circle(s, comet[comet.len() - 1], 3.0, ink(dark, hue + 70.0, 255.0))
        }
    }
}

fn waves(mut s: Shape, v: &Voice, w: f32, morph: f32, clock: f32, grow: f32, dark: bool) -> Shape {
    let (span, cx) = ((w - 2.0 * EDGE).max(20.0), w / 2.0);
    let drift = clock * 40.0 * morph;
    for (k, freq, pen, amp) in [
        (0.0, 1.5, 2.1, 1.0),
        (1.0, 2.2, 1.6, 0.72),
        (2.0, 3.0, 1.2, 0.5),
    ] {
        let shift = v.phase * (1.0 + k * 0.3) + clock * (3.0 + k * 0.9) * morph;
        let pts: Vec<[f32; 2]> = (0..=80)
            .map(|i| {
                let f = i as f32 / 80.0;
                let env = (f * PI).sin();
                let a = (3.0 + 16.0 * lerp(v.amplitude, 0.45, morph)) * amp * env * grow;
                let x = lerp(EDGE + span * f, cx + (f - 0.5) * span * 0.7, morph);
                [x, CY + a * (freq * TAU * f + shift).sin()]
            })
            .collect();
        let hue = v.hue + k * 45.0 + drift;
        s = s
            .stroke(pts.clone(), pen + 4.0, ink(dark, hue, 60.0))
            .stroke(pts, pen, ink(dark, hue, 230.0));
    }
    s
}

fn ripples(mut s: Shape, v: &Voice, c: [f32; 2], r: f32, dark: bool) -> Shape {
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

/// Cleaning up: scribbled word bars combed straight by a purple caret.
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
    let appear = smooth((now - 0.05) / 0.3);
    let cycle = now.rem_euclid(2.1);
    let left = w / 2.0 - 66.0;
    let caret = left - 10.0 + 152.0 * smooth(cycle / 1.35);
    let loosen = smooth((cycle - 1.75) / 0.35);
    for (row, words) in ROWS.iter().enumerate() {
        let (y, mut x) = (CY - 9.0 + 9.0 * row as f32, left);
        for (len, dx, dy, phase) in words {
            let combed = smooth((caret - (x + len)) / 14.0) * (1.0 - loosen);
            let loose = 1.0 - combed;
            let lit = (1.0 - (caret - (x + len / 2.0)).abs() / 18.0).max(0.0) * (1.0 - loosen);
            let h = 3.0 + if combed <= 0.5 { 0.8 * loose } else { 0.0 };
            let color = text
                .alpha((70.0 + 120.0 * combed) / 255.0 * appear)
                .mix(purple.alpha(appear), lit);
            s = s.rounded_rect(
                [
                    x + loose * dx,
                    y + loose * (dy + 1.2 * (now * 5.0 + phase).sin()) - h / 2.0,
                    len * (0.85 + 0.15 * combed),
                    h,
                ],
                1.5,
                color,
            );
            x += len + 5.0;
        }
    }
    let alpha = 0.9 * appear * (1.0 - smooth((cycle - 1.30) / 0.15));
    s.line(
        [caret, CY - 15.0],
        [caret, CY + 15.0],
        1.8,
        LineCap::Round,
        purple.alpha(alpha),
    )
}

/// Verdict disc when a recording completes (check mark) or is canceled/errored (cross).
pub fn verdict(
    mut s: Shape,
    w: f32,
    now: f32,
    good: bool,
    tone: Color,
    sparks: [Color; 3],
) -> Shape {
    let c = [w / 2.0, CY];
    for k in 0..2 {
        let age = (now - 0.12 - 0.12 * k as f32) / 0.6;
        if (0.0..1.0).contains(&age) {
            s = ring(
                s,
                c,
                14.0 + 20.0 * out_cubic(age),
                2.0 * (1.0 - age) + 0.3,
                tone.alpha(0.6 * (1.0 - age)),
            );
        }
    }
    if good {
        let age = ((now - 0.1) / 0.85).clamp(0.0, 1.0);
        if age > 0.0 && age < 1.0 {
            for i in 0..14 {
                let a = i as f32 * TAU / 14.0 + (i % 3) as f32 * 0.13;
                let far = (30.0 + 22.0 * ((i * 7 % 5) as f32 / 4.0)) * out_cubic(age);
                let p = [
                    c[0] + a.cos() * far * 1.5,
                    c[1] + a.sin() * far * 0.62 + 5.0 * age * age,
                ];
                s = circle(
                    s,
                    p,
                    1.9 * (1.0 - age) + 0.4,
                    sparks[i % 3].alpha(1.0 - age * age),
                );
            }
        }
    }
    let r = 14.0 * out_back(now / 0.32);
    if r > 0.2 {
        s = circle(s, c, r, tone);
    }
    let draw = out_cubic((now - 0.16) / 0.28);
    if draw > 0.0 {
        let at = |x: f32, y: f32| [c[0] + x, c[1] + y];
        let mark = if good {
            Shape::new()
                .stroke(
                    vec![at(-6.0, 0.4), at(-1.8, 4.6), at(6.2, -4.4)],
                    2.6,
                    Color::WHITE,
                )
                .drawn(draw)
        } else {
            Shape::new()
                .stroke(vec![at(-4.6, -4.6), at(4.6, 4.6)], 2.6, Color::WHITE)
                .stroke(vec![at(4.6, -4.6), at(-4.6, 4.6)], 2.6, Color::WHITE)
                .drawn(draw)
        };
        s.ops.extend(mark.ops);
    }
    s
}

/// 36-bar wide audio level meter for the main Quick Record panel and Mic Test.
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
    for i in 0..N {
        let f = i as f32 / N as f32;
        let wobble = 0.5 + 0.5 * (i as f32 * 1.9 + v.time * 5.0).sin();
        let on = (lit - i as f32).clamp(0.0, 1.0);
        let tone = if f < 0.42 {
            blue
        } else if f < 0.70 {
            green
        } else {
            amber
        };
        let tall = lerp(
            9.0 + 4.0 * wobble,
            (12.0 + 16.0 * wobble) * (0.65 + 0.35 * v.shown),
            on,
        )
        .min(h);
        s = s.rounded_rect(
            [i as f32 * pitch + pitch * 0.1, h - tall, pitch * 0.8, tall],
            pitch * 0.4,
            off.mix(tone, on),
        );
    }
    s
}
