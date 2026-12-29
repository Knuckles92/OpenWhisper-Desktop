//! Small top-down 32-bit DIB for the animated part of the pill. All drawing
//! uses logical pixels. Only the final write to the window needs a Win32 DC.
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) struct Ink(u32, f64);

impl Ink {
    pub(super) fn hsv(hue: f64, saturation: f64, value: f64, alpha: f64) -> Self {
        let h = hue.rem_euclid(360.) / 60.;
        let c = value * saturation / 255.;
        let x = c * (1. - (h % 2. - 1.).abs());
        let (r, g, b) = match h as u8 {
            0 => (c, x, 0.),
            1 => (x, c, 0.),
            2 => (0., c, x),
            3 => (0., x, c),
            4 => (x, 0., c),
            _ => (c, 0., x),
        };
        let byte = |channel: f64| (channel + value - c).round() as u8;
        Self(u32::from_be_bytes([0, byte(r), byte(g), byte(b)]), alpha)
    }

    pub(super) fn opacity(self, factor: f64) -> Self {
        Self(self.0, self.1 * factor)
    }

    fn blend(self, pixel: &mut u32, coverage: f64) {
        let a = (self.1 * coverage.clamp(0., 1.) * 256.)
            .round()
            .clamp(0., 256.) as u32;
        let mix = |mask| ((self.0 & mask) * a + (*pixel & mask) * (256 - a)) >> 8 & mask;
        *pixel = mix(0xff00ff) | mix(0x00ff00);
    }
}

type Point = (f64, f64);

pub(crate) struct Surface {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
    pub light: bool,
    scale: f64,
}

impl Surface {
    pub(super) fn new(scale: f64, light: bool) -> Self {
        let width = (288. * scale).round() as usize;
        let height = (49. * scale).round() as usize;
        Self {
            width,
            height,
            light,
            scale,
            pixels: vec![0; width * height],
        }
    }

    pub(super) fn clear(&mut self) {
        self.pixels
            .fill(if self.light { 0xfcfcfe } else { 0x1c1c1e });
    }

    pub(super) fn fade(&mut self, amount: f64) {
        let bg = Ink(if self.light { 0xfcfcfe } else { 0x1c1c1e }, amount);
        for pixel in &mut self.pixels {
            bg.blend(pixel, 1.);
        }
    }

    pub(super) fn color(&self, hue: f64, alpha: f64) -> Ink {
        if self.light {
            Ink::hsv(hue, 235., 205., alpha)
        } else {
            Ink::hsv(hue, 190., 245., alpha)
        }
    }

    fn span(&self, lo: f64, hi: f64, origin: f64, limit: usize) -> Range<usize> {
        let start = (((lo - origin) * self.scale - 1.) as usize).min(limit);
        let end = (((hi - origin) * self.scale + 1.) as usize).min(limit);
        start..end
    }

    // Iterate only the projected bounds. A single-pixel ramp smooths edges
    // at fractional display scalings without a second full-size bitmap.
    pub(super) fn plot(
        &mut self,
        (x0, y0): Point,
        (x1, y1): Point,
        ink: Ink,
        coverage: impl Fn(f64, f64) -> f64,
    ) {
        let xs = self.span(x0, x1, 6., self.width);
        for iy in self.span(y0, y1, 5., self.height) {
            let y = 5. + (iy as f64 + 0.5) / self.scale;
            for ix in xs.clone() {
                let x = 6. + (ix as f64 + 0.5) / self.scale;
                let a = coverage(x, y) * self.scale + 0.5;
                if a > 0. {
                    ink.blend(&mut self.pixels[iy * self.width + ix], a);
                }
            }
        }
    }

    pub(super) fn dot(&mut self, (cx, cy): Point, r: f64, ink: Ink) {
        self.plot((cx - r, cy - r), (cx + r, cy + r), ink, |x, y| {
            r - ((x - cx).powi(2) + (y - cy).powi(2)).sqrt()
        });
    }

    pub(super) fn ring(&mut self, (cx, cy): Point, r: f64, w: f64, ink: Ink) {
        let m = r + w / 2.;
        self.plot((cx - m, cy - m), (cx + m, cy + m), ink, |x, y| {
            w / 2. - (((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r).abs()
        });
    }

    pub(super) fn line(&mut self, (x0, y0): Point, (x1, y1): Point, w: f64, ink: Ink) {
        let (dx, dy, r) = (x1 - x0, y1 - y0, w / 2.);
        let inv = 1. / (dx * dx + dy * dy).max(1e-9);
        self.plot(
            (x0.min(x1) - r, y0.min(y1) - r),
            (x0.max(x1) + r, y0.max(y1) + r),
            ink,
            |x, y| {
                let u = (((x - x0) * dx + (y - y0) * dy) * inv).clamp(0., 1.);
                r - ((x - x0 - u * dx).powi(2) + (y - y0 - u * dy).powi(2)).sqrt()
            },
        );
    }

    /// A translucent band with variable top, bottom and ink.
    pub(super) fn fill(&mut self, left: f64, right: f64, band: impl Fn(f64) -> (f64, f64, Ink)) {
        for ix in self.span(left, right, 6., self.width) {
            let x = 6. + (ix as f64 + 0.5) / self.scale;
            if x < left || x > right {
                continue;
            }
            let (top, bottom, ink) = band(x);
            for iy in self.span(top, bottom, 5., self.height) {
                let y = 5. + (iy as f64 + 0.5) / self.scale;
                ink.blend(
                    &mut self.pixels[iy * self.width + ix],
                    0.5 + (y - top).min(bottom - y) * self.scale,
                );
            }
        }
    }
}
