//! GPU texture cache (`rune::Pixels`) and pure-Rust RGBA image compositing for screenshots,
//! Walkthrough thumbnails, Snap region cropping, and burned-in vector annotations.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use rune::Pixels;
use std::collections::HashMap;
use std::sync::Arc;

/// Cached RGBA bitmap plus its GPU-uploadable `rune::Pixels` handle.
#[derive(Clone)]
pub struct CachedImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
    pub pixels: Pixels,
}

impl CachedImage {
    #[must_use]
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Self {
        let shared: Arc<[u8]> = Arc::from(rgba);
        let pixels = Pixels::from_shared(width, height, Arc::clone(&shared));
        Self {
            width,
            height,
            rgba: shared,
            pixels,
        }
    }

    /// Encode this image as a `data:image/png;base64,...` URL for `AppController` save APIs.
    pub fn to_png_data_url(&self) -> Result<String, String> {
        let png = rune::encode_png_rgba8(self.width, self.height, &self.rgba)
            .map_err(|e| format!("PNG encode failed: {e}"))?;
        Ok(format!("data:image/png;base64,{}", BASE64.encode(png)))
    }
}

/// In-memory texture cache keyed by shot id, file path, or synthetic preview key.
#[derive(Default)]
pub struct MediaCache {
    items: HashMap<String, CachedImage>,
}

impl MediaCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert_rgba(&mut self, key: impl Into<String>, width: u32, height: u32, rgba: Vec<u8>) {
        if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
            return;
        }
        self.items
            .insert(key.into(), CachedImage::from_rgba(width, height, rgba));
    }

    pub fn insert(&mut self, key: impl Into<String>, img: CachedImage) {
        self.items.insert(key.into(), img);
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&CachedImage> {
        self.items.get(key)
    }

    #[must_use]
    pub fn pixels(&self, key: &str) -> Option<&Pixels> {
        self.items.get(key).map(|img| &img.pixels)
    }

    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.items.contains_key(key)
    }

    pub fn remove(&mut self, key: &str) {
        self.items.remove(key);
    }
}

/// Decode a `data:image/...;base64,...` payload into raw encoded image bytes.
#[must_use]
pub fn decode_data_url(data_url: &str) -> Option<Vec<u8>> {
    let (_, b64) = data_url.split_once("base64,")?;
    BASE64.decode(b64.trim()).ok()
}

/// Pure-Rust RGBA software compositor used to crop captured frames and burn markup annotations
/// cleanly into exported PNGs.
#[derive(Clone)]
pub struct RgbaSurface {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaSurface {
    #[must_use]
    pub fn new(width: u32, height: u32, bg: [u8; 4]) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        let mut data = Vec::with_capacity(count * 4);
        for _ in 0..count {
            data.extend_from_slice(&bg);
        }
        Self {
            width,
            height,
            data,
        }
    }

    #[must_use]
    pub fn from_cached(img: &CachedImage) -> Self {
        Self {
            width: img.width,
            height: img.height,
            data: img.rgba.to_vec(),
        }
    }

    #[must_use]
    pub fn into_cached(self) -> CachedImage {
        CachedImage::from_rgba(self.width, self.height, self.data)
    }

    #[must_use]
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Self {
        let x0 = x.min(self.width.saturating_sub(1));
        let y0 = y.min(self.height.saturating_sub(1));
        let cw = w.min(self.width.saturating_sub(x0)).max(1);
        let ch = h.min(self.height.saturating_sub(y0)).max(1);
        let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
        for row in 0..ch {
            let src_off = (((y0 + row) as usize) * (self.width as usize) + (x0 as usize)) * 4;
            let dst_off = (row as usize) * (cw as usize) * 4;
            let len = (cw as usize) * 4;
            if src_off + len <= self.data.len() {
                out[dst_off..dst_off + len].copy_from_slice(&self.data[src_off..src_off + len]);
            }
        }
        Self {
            width: cw,
            height: ch,
            data: out,
        }
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let a = f32::from(rgba[3]) / 255.0;
        if a <= 0.0 {
            return;
        }
        if a >= 0.999 {
            self.data[idx..idx + 4].copy_from_slice(&rgba);
            return;
        }
        let inv = 1.0 - a;
        self.data[idx] = (f32::from(rgba[0]) * a + f32::from(self.data[idx]) * inv) as u8;
        self.data[idx + 1] = (f32::from(rgba[1]) * a + f32::from(self.data[idx + 1]) * inv) as u8;
        self.data[idx + 2] = (f32::from(rgba[2]) * a + f32::from(self.data[idx + 2]) * inv) as u8;
        self.data[idx + 3] = 255;
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.blend_px(px, py, rgba);
            }
        }
    }

    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, rgba: [u8; 4]) {
        let r = r.max(0).min(w / 2).min(h / 2);
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                let lx = px - x;
                let ly = py - y;
                let dx = if lx < r {
                    r - lx
                } else if lx >= w - r {
                    lx - (w - r - 1)
                } else {
                    0
                };
                let dy = if ly < r {
                    r - ly
                } else if ly >= h - r {
                    ly - (h - r - 1)
                } else {
                    0
                };
                if dx * dx + dy * dy <= r * r {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, rgba: [u8; 4]) {
        let t = thickness.max(1);
        self.fill_rect(x, y, w, t, rgba);
        self.fill_rect(x, y + h - t, w, t, rgba);
        self.fill_rect(x, y + t, t, (h - 2 * t).max(0), rgba);
        self.fill_rect(x + w - t, y + t, t, (h - 2 * t).max(0), rgba);
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, rgba: [u8; 4]) {
        let x0 = ((cx - radius - 1.0).floor() as i32).max(0);
        let y0 = ((cy - radius - 1.0).floor() as i32).max(0);
        let x1 = ((cx + radius + 1.0).ceil() as i32).min(self.width as i32);
        let y1 = ((cy + radius + 1.0).ceil() as i32).min(self.height as i32);
        let r2 = radius * radius;
        for py in y0..y1 {
            for px in x0..x1 {
                let dx = px as f32 - cx;
                let dy = py as f32 - cy;
                if dx * dx + dy * dy <= r2 {
                    self.blend_px(px, py, rgba);
                }
            }
        }
    }

    pub fn stroke_ellipse(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        thickness: f32,
        rgba: [u8; 4],
    ) {
        if w < 2.0 || h < 2.0 {
            return;
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let rx = (w * 0.5).max(1.0);
        let ry = (h * 0.5).max(1.0);
        let steps = ((rx + ry) * 3.0).clamp(32.0, 480.0) as usize;
        let rad = (thickness * 0.5).max(1.0);
        for i in 0..steps {
            let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
            self.fill_circle(cx + rx * a.cos(), cy + ry * a.sin(), rad, rgba);
        }
    }

    pub fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thickness: f32, rgba: [u8; 4]) {
        let dist = (x1 - x0).hypot(y1 - y0);
        let steps = (dist * 1.5).ceil().max(1.0) as usize;
        let rad = (thickness * 0.5).max(1.0);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            self.fill_circle(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, rad, rgba);
        }
    }

    pub fn draw_arrow(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
        rgba: [u8; 4],
    ) {
        self.draw_line(x0, y0, x1, y1, thickness, rgba);
        let angle = (y1 - y0).atan2(x1 - x0);
        let head = (thickness * 3.8).clamp(12.0, 26.0);
        let spread = 0.45_f32;
        let lx = x1 - head * (angle - spread).cos();
        let ly = y1 - head * (angle - spread).sin();
        let rx = x1 - head * (angle + spread).cos();
        let ry = y1 - head * (angle + spread).sin();
        self.draw_line(x1, y1, lx, ly, thickness, rgba);
        self.draw_line(x1, y1, rx, ry, thickness, rgba);
    }

    /// Apply blackout, pixelate, or box-blur redaction inside a pixel rectangle.
    pub fn apply_redaction(&mut self, x: i32, y: i32, w: i32, h: i32, style: &str) {
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        match style {
            "pixelate" => {
                let block = 10_i32;
                let mut by = y0;
                while by < y1 {
                    let mut bx = x0;
                    while bx < x1 {
                        let ex = (bx + block).min(x1);
                        let ey = (by + block).min(y1);
                        let mut sum = [0u64; 3];
                        let mut n = 0u64;
                        for py in by..ey {
                            for px in bx..ex {
                                let i = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
                                sum[0] += u64::from(self.data[i]);
                                sum[1] += u64::from(self.data[i + 1]);
                                sum[2] += u64::from(self.data[i + 2]);
                                n += 1;
                            }
                        }
                        if let Some(r) = sum[0].checked_div(n) {
                            let c = [r as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255];
                            self.fill_rect(bx, by, ex - bx, ey - by, c);
                        }
                        bx += block;
                    }
                    by += block;
                }
            }
            "blur" => {
                // Fast multi-pass downsample/box-blur privacy mask.
                let block = 6_i32;
                let mut by = y0;
                while by < y1 {
                    let mut bx = x0;
                    while bx < x1 {
                        let ex = (bx + block).min(x1);
                        let ey = (by + block).min(y1);
                        let mut sum = [0u64; 3];
                        let mut n = 0u64;
                        for py in (by - 4).max(y0)..(ey + 4).min(y1) {
                            for px in (bx - 4).max(x0)..(ex + 4).min(x1) {
                                let i = ((py as usize) * (self.width as usize) + (px as usize)) * 4;
                                sum[0] += u64::from(self.data[i]);
                                sum[1] += u64::from(self.data[i + 1]);
                                sum[2] += u64::from(self.data[i + 2]);
                                n += 1;
                            }
                        }
                        if let Some(r) = sum[0].checked_div(n) {
                            let c = [r as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255];
                            self.fill_rect(bx, by, ex - bx, ey - by, c);
                        }
                        bx += block;
                    }
                    by += block;
                }
            }
            _ => {
                self.fill_rect(x0, y0, x1 - x0, y1 - y0, [14, 15, 19, 255]);
            }
        }
    }
}

/// Generate crisp synthetic desktop UI mockup screenshots for offline `--demo` / `--snap` scenes
/// so Walkthrough steps, Walkthrough Ready cards, Snap Picker, and Meeting screenshots display
/// realistic GPU textures without accessing live screens.
#[must_use]
pub fn make_demo_screenshot(variant: u8, width: u32, height: u32) -> CachedImage {
    let mut s = RgbaSurface::new(width, height, [18, 20, 26, 255]);
    let w = width as i32;
    let h = height as i32;

    // Subtle desktop wallpaper gradient
    for py in 0..h {
        let t = py as f32 / h.max(1) as f32;
        let r = (18.0 + t * 14.0) as u8;
        let g = (21.0 + t * 18.0) as u8;
        let b = (30.0 + t * 24.0) as u8;
        for px in 0..w {
            let idx = ((py as usize) * (width as usize) + (px as usize)) * 4;
            s.data[idx] = r;
            s.data[idx + 1] = g;
            s.data[idx + 2] = b;
            s.data[idx + 3] = 255;
        }
    }

    // Simulated application window card
    let wx = w / 10;
    let wy = h / 10;
    let ww = (w * 8) / 10;
    let wh = (h * 78) / 100;
    s.fill_rounded_rect(wx, wy, ww, wh, 14, [26, 28, 35, 255]);
    s.stroke_rect(wx, wy, ww, wh, 2, [58, 64, 78, 255]);

    // Window header bar + traffic lights
    s.fill_rounded_rect(wx + 2, wy + 2, ww - 4, 34, 12, [33, 36, 44, 255]);
    s.fill_circle((wx + 20) as f32, (wy + 19) as f32, 5.0, [255, 95, 87, 255]);
    s.fill_circle((wx + 36) as f32, (wy + 19) as f32, 5.0, [254, 188, 46, 255]);
    s.fill_circle((wx + 52) as f32, (wy + 19) as f32, 5.0, [40, 200, 64, 255]);

    // Left sidebar
    let sb_w = (ww / 4).max(80);
    s.fill_rect(wx + 2, wy + 36, sb_w, wh - 38, [22, 24, 30, 255]);
    for i in 0..5 {
        let iy = wy + 52 + i * 32;
        let active = (i as u8) == (variant % 4);
        let fill = if active {
            [10, 132, 255, 70]
        } else {
            [42, 46, 56, 180]
        };
        s.fill_rounded_rect(wx + 12, iy, sb_w - 24, 22, 6, fill);
    }

    // Main content cards
    let cx = wx + sb_w + 18;
    let cw = (ww - sb_w - 36).max(60);
    let accent = match variant % 3 {
        0 => [10, 132, 255, 255],
        1 => [48, 209, 88, 255],
        _ => [191, 90, 242, 255],
    };

    // Hero banner
    s.fill_rounded_rect(cx, wy + 52, cw, (wh / 4).max(48), 10, [34, 38, 48, 255]);
    s.fill_rounded_rect(
        cx + 16,
        wy + 68,
        (cw / 2).max(40),
        14,
        5,
        [225, 230, 240, 230],
    );
    s.fill_rounded_rect(
        cx + 16,
        wy + 90,
        (cw * 2 / 3).max(40),
        10,
        4,
        [130, 138, 155, 190],
    );
    s.fill_rounded_rect(cx + cw - 92, wy + 66, 76, 28, 8, accent);

    // Lower content rows / chart blocks
    let row_y = wy + 52 + (wh / 4).max(48) + 16;
    let row_h = ((wh - (row_y - wy) - 20) / 2).max(32);
    for r in 0..2 {
        let ry = row_y + r * (row_h + 10);
        s.fill_rounded_rect(cx, ry, cw, row_h, 10, [31, 34, 42, 255]);
        s.fill_rounded_rect(cx + 14, ry + 12, cw / 3, 10, 4, [195, 202, 215, 210]);
        s.fill_rounded_rect(cx + 14, ry + 28, (cw * 3) / 4, 8, 3, [105, 114, 130, 170]);
    }

    // Add a highlight callout ring on variants 1 and 2 so thumbnails show visual progression
    if variant % 3 == 1 {
        s.stroke_rect(cx + cw - 96, wy + 62, 84, 36, 3, [255, 159, 10, 255]);
        s.draw_arrow(
            (cx + cw - 150) as f32,
            (wy + 126) as f32,
            (cx + cw - 96) as f32,
            (wy + 94) as f32,
            4.0,
            [255, 69, 58, 255],
        );
    } else if variant % 3 == 2 {
        s.stroke_rect(cx - 4, row_y - 4, cw + 8, row_h + 8, 3, [48, 209, 88, 255]);
        s.fill_circle(
            (cx + 16) as f32,
            (row_y + 12) as f32,
            11.0,
            [10, 132, 255, 255],
        );
    }

    s.into_cached()
}
