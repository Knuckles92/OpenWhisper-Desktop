//! Redaction operates on physical pixels. Reduce directly from the requested
//! rectangle and expand into the destination, keeping full-screen copies out
//! of the live capture path.
use super::{PointF, REDACTION_COLOR, Rect, RectF, RgbaImage, SnapRedactStyle, fill_rect_solid};

pub(super) fn bounds(a: PointF, b: PointF) -> RectF {
    let x = a.x.min(b.x).floor();
    let y = a.y.min(b.y).floor();
    RectF::new(x, y, a.x.max(b.x).ceil() - x, a.y.max(b.y).ceil() - y).expand(1.)
}

fn reduced_size(r: Rect, factor: f64) -> (usize, usize) {
    let size = |n| (f64::from(n) / factor).round_ties_even().max(1.) as usize;
    (size(r.width), size(r.height))
}

// Each output pixel includes the fractional areas at the four edges of its
// source tile. In particular, thin text cannot fall between sample points.
fn reduce(src: &RgbaImage, r: Rect, (w, h): (usize, usize)) -> RgbaImage {
    let mut pixels = Vec::with_capacity(w * h * 4);
    let rw = r.width as usize;
    let rh = r.height as usize;
    let area = (rw * rh) as u64;
    for y in 0..h {
        let top = y * rh;
        let bottom = top + rh;
        for x in 0..w {
            let left = x * rw;
            let right = left + rw;
            let mut sum = [0u64; 3];
            for sy in top / h..bottom.div_ceil(h) {
                let dy = bottom.min((sy + 1) * h) - top.max(sy * h);
                let row = (sy + r.y as usize) * src.width as usize + r.x as usize;
                for sx in left / w..right.div_ceil(w) {
                    let dx = right.min((sx + 1) * w) - left.max(sx * w);
                    let weight = (dx * dy) as u64;
                    let i = (row + sx) * 4;
                    for (ch, s) in sum.iter_mut().enumerate() {
                        *s += u64::from(src.pixels[i + ch]) * weight;
                    }
                }
            }
            pixels.extend(sum.map(|s| ((s + area / 2) / area) as u8));
            pixels.push(255);
        }
    }
    RgbaImage {
        width: w as u32,
        height: h as u32,
        pixels,
    }
}

fn axis(i: i32, size: i32, n: u32) -> (usize, usize, u32) {
    let p =
        ((f64::from(i) + 0.5) * f64::from(n) / f64::from(size) - 0.5).clamp(0., f64::from(n - 1));
    let a = p as usize;
    (
        a,
        (a + 1).min(n as usize - 1),
        (p.fract() * 256.).round() as u32,
    )
}

// Upscale with bilinear interpolation. Only write the unpadded part of
// the backdrop so pixels around the user's selection remain unchanged.
fn smooth(src: &RgbaImage, dest: &mut RgbaImage, patch: Rect, clip: Rect) {
    let cols: Vec<_> = (clip.x..clip.right())
        .map(|x| axis(x - patch.x, patch.width, src.width))
        .collect();
    for y in clip.y..clip.bottom() {
        let (a, b, fy) = axis(y - patch.y, patch.height, src.height);
        let top = a * src.width as usize * 4;
        let bottom = b * src.width as usize * 4;
        let offset = (y as usize * dest.width as usize + clip.x as usize) * 4;
        let row = dest.pixels[offset..].as_chunks_mut::<4>().0.iter_mut();
        for (pixel, &(l, r, fx)) in row.zip(&cols) {
            for (ch, out) in pixel[..3].iter_mut().enumerate() {
                let line = |i: usize| {
                    u32::from(src.pixels[i + 4 * l + ch]) * (256 - fx)
                        + u32::from(src.pixels[i + 4 * r + ch]) * fx
                };
                *out = ((line(top) * (256 - fy) + line(bottom) * fy + 32768) >> 16) as u8;
            }
            pixel[3] = 255;
        }
    }
}

fn pixelate(canvas: &mut RgbaImage, r: Rect, scale: f64) {
    let block = (14. * scale).round_ties_even().max(2.);
    let (w, h) = reduced_size(r, block);
    let tiles = reduce(canvas, r, (w, h));
    let nearest = |n: usize, extent: i32, size: usize| (2 * n + 1) * size / (2 * extent as usize);
    let indices: Vec<_> = (0..r.width as usize)
        .map(|x| nearest(x, r.width, w) * 4)
        .collect();
    for y in 0..r.height as usize {
        let start = 4 * ((y + r.y as usize) * canvas.width as usize + r.x as usize);
        let row = nearest(y, r.height, h) * w * 4;
        for (pixel, &x) in canvas.pixels[start..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(&indices)
        {
            pixel.copy_from_slice(&tiles.pixels[row + x..row + x + 4]);
        }
    }
}

pub(super) fn paint(canvas: &mut RgbaImage, r: RectF, scale: f64, style: SnapRedactStyle) {
    if style == SnapRedactStyle::Blackout {
        fill_rect_solid(canvas, r, REDACTION_COLOR);
        return;
    }
    let width = canvas.width as i32;
    let height = canvas.height as i32;
    let left = (r.x.floor() as i32).clamp(0, width);
    let top = (r.y.floor() as i32).clamp(0, height);
    let right = (r.right().ceil() as i32).clamp(0, width);
    let bottom = (r.bottom().ceil() as i32).clamp(0, height);
    if left >= right || top >= bottom {
        return;
    }
    let rect = Rect::new(left, top, right - left, bottom - top);
    let scale = scale.clamp(0.5, 8.);
    if style == SnapRedactStyle::Pixelate {
        pixelate(canvas, rect, scale);
        return;
    }
    let pad = (24. * scale).round_ties_even().max(6.) as i32;
    let padded = Rect::new(
        left - pad,
        top - pad,
        rect.width + 2 * pad,
        rect.height + 2 * pad,
    )
    .intersect(Rect::new(0, 0, width, height));
    let mid_size = reduced_size(padded, 4. * scale);
    let mut mid = reduce(canvas, padded, mid_size);
    let mid_rect = Rect::new(0, 0, mid.width as i32, mid.height as i32);
    let low = reduce(&mid, mid_rect, reduced_size(padded, 18. * scale));
    smooth(&low, &mut mid, mid_rect, mid_rect);
    smooth(&mid, canvas, padded, rect);
}
