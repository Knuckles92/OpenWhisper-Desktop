//! The PyQt loading card in logical pixels. Cache the full background and
//! update only the 144 px square around the microphone on each pulse.
use std::f64::consts::{FRAC_PI_2, TAU};

pub(super) struct Card {
    pub width: usize,
    pub height: usize,
    pub scale: f64,
    pub background: Vec<u32>,
    pub accent: u32,
    pub text: u32,
    pub secondary: u32,
    cyan: u32,
}

fn mix(bg: u32, fg: u32, alpha: f64) -> u32 {
    let a = (alpha * 256.).round().clamp(0., 256.) as u32;
    let channel =
        |mask: u32| ((bg & mask) * (256 - a) + (fg & mask) * a + (mask & 0x808080)) >> 8 & mask;
    0xff000000u32 | channel(0xff00ff) | channel(0x00ff00)
}

impl Card {
    pub fn new(scale: f64, light: bool, accent: &str) -> Self {
        let width = (450. * scale).round() as usize;
        let height = (300. * scale).round() as usize;
        let (base, border, dim) = if light {
            (0xf7f7fa, 0xcfd8e3, 1.04)
        } else {
            (0x1c1c1e, 0x1e293b, 1.2)
        };
        let mut background = vec![0; width * height];
        for (iy, line) in background.chunks_exact_mut(width).enumerate() {
            let y = (iy as f64 + 0.5) / scale;
            let fill = mix(base, 0, (1. - 1. / dim) * y / 300.);
            let dy = ((y - 150.).abs() - 134.).max(0.);
            for (ix, pixel) in line.iter_mut().enumerate() {
                let x = (ix as f64 + 0.5) / scale;
                let dx = ((x - 225.).abs() - 209.).max(0.);
                let distance = 16. - (dx * dx + dy * dy).sqrt();
                if distance >= 0. {
                    *pixel = if distance <= 0.5 {
                        0xff000000 | border
                    } else {
                        fill
                    };
                }
            }
        }
        Self {
            width,
            height,
            scale,
            background,
            accent: match accent {
                "indigo" => 0x5e5ce6,
                "violet" => 0xbf5af2,
                "emerald" => 0x28c76f,
                "amber" => 0xff9f0a,
                "rose" => 0xff375f,
                _ if light => 0x007aff,
                _ => 0x0a84ff,
            },
            text: if light { 0x1d1d1f } else { 0xf5f5f7 },
            secondary: if light { 0x6e6e73 } else { 0x8e8e93 },
            cyan: if light { 0x0b7fcf } else { 0x64d2ff },
        }
    }

    pub fn animate(&self, pixels: &mut [u32], seconds: f64) {
        let phase = seconds * 4.5;
        let pulse = 0.5 + 0.5 * phase.sin();
        let outer = 58. + 14. * pulse;
        let inner = 28. + 6. * pulse;
        let center = 55. + pulse * 45.;
        let mid = 18. + pulse * 22.;
        let coverage = |d: f64| (0.5 + d * self.scale).clamp(0., 1.);
        self.paint(pixels, 0., 0., 72., |x, y, index, _| {
            let bg = self.background[index];
            let d = (x * x + y * y).sqrt();
            let r = d / outer;
            let a = if r < 0.45 {
                center + (mid - center) * r / 0.45
            } else {
                mid * (1. - r) / 0.55
            };
            let mut color = mix(bg, self.accent, a / 255.);
            if d < inner {
                let t = d / inner;
                let peak = mix(color, self.cyan, (70. + pulse * 70.) / 255.);
                let rim = mix(color, self.accent, (35. + pulse * 40.) / 255.);
                color = if t < 0.55 {
                    mix(peak, rim, t / 0.55)
                } else {
                    mix(rim, color, (t - 0.55) / 0.45)
                };
            }
            if d < 21. {
                let capsule = (x * x + (y.abs() - 4.).max(0.).powi(2)).sqrt();
                let stem = (1. - x.abs()).min(3. - (y - 15.).abs());
                let foot = (9. - x.abs()).min(1. - (y - 18.).abs());
                let ink = (1. - (capsule - 8.).abs()).max(stem).max(foot);
                color = mix(
                    color,
                    self.text,
                    coverage(ink) * (200. + 55. * pulse) / 255.,
                );
                color = mix(
                    color,
                    self.accent,
                    coverage(6. - capsule) * (pulse - 0.35).max(0.) * 55. / (0.65 * 255.),
                );
            }
            color
        });
        for i in 0..5 {
            let angle = i as f64 * TAU / 5. - FRAC_PI_2;
            let p = 0.5 + 0.5 * (phase + i as f64 * 0.7).sin();
            self.paint(
                pixels,
                35. * angle.cos(),
                35. * angle.sin(),
                4.,
                |x, y, _, bg| {
                    let edge = 2.5 + p - (x * x + y * y).sqrt();
                    mix(bg, self.accent, coverage(edge) * (140. + p * 115.) / 255.)
                },
            );
        }
    }

    fn paint(
        &self,
        pixels: &mut [u32],
        x: f64,
        y: f64,
        radius: f64,
        draw: impl Fn(f64, f64, usize, u32) -> u32,
    ) {
        let cx = x + 225.;
        let cy = y + 130.;
        let span = |c: f64| {
            ((c - radius) * self.scale) as usize..((c + radius) * self.scale).ceil() as usize
        };
        for iy in span(cy) {
            for ix in span(cx) {
                let index = iy * self.width + ix;
                pixels[index] = draw(
                    (ix as f64 + 0.5) / self.scale - cx,
                    (iy as f64 + 0.5) / self.scale - cy,
                    index,
                    pixels[index],
                );
            }
        }
    }
}

#[test]
fn pulse_uses_wall_time_without_accumulating_or_overwriting_labels() {
    for scale in [1., 1.25, 1.5, 2.] {
        for light in [false, true] {
            let card = Card::new(scale, light, "blue");
            let mut pixels = card.background.clone();
            assert_eq!(pixels[0], 0);
            card.animate(&mut pixels, 0.);
            let first = pixels.clone();
            card.animate(&mut pixels, 0.3);
            assert_ne!(pixels, first);
            let start = card.width * (205. * scale) as usize;
            assert_eq!(pixels[start..], card.background[start..]);
            card.animate(&mut pixels, 0.);
            assert_eq!(pixels, first);
        }
    }
}
