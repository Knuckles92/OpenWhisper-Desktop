//! First-recording feedback while WebView2 is still navigating. The owner is
//! the real overlay, so minimizing the studio never minimizes this window.
//! All handles stay on the thread that created the window.
#![allow(unsafe_code)]

mod preview;
pub use preview::preview_words;
mod visual;
use ow_core::{
    overlay::{Feedback, FeedbackKind},
    settings::{RecordingOverlayLook, StreamingOverlayLayout},
};
use visual::Visual;

use std::{
    io,
    ptr::{null, null_mut},
};

use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    u32::from_le_bytes([r, g, b, 0])
}

/// Color a pixel on the pill's rounded outline, with its color already scaled
/// by its alpha as layered windows expect. The distance is from the center of
/// the corner's arc. Pixels wholly inside the border need no change.
fn corner_pixel(distance: f64, radius: f64, border: u32, background: u32) -> Option<u32> {
    let inside = (radius - 0.5 - distance).clamp(0., 1.);
    if inside >= 1. {
        return None;
    }
    let alpha = (radius + 0.5 - distance).clamp(0., 1.);
    let (edge, fill) = (border.to_le_bytes(), background.to_le_bytes());
    let mix = |i: usize| {
        let color = f64::from(edge[i]) * (1. - inside) + f64::from(fill[i]) * inside;
        (color * alpha).round() as u8
    };
    Some(u32::from_be_bytes([
        (alpha * 255.).round() as u8,
        mix(0),
        mix(1),
        mix(2),
    ]))
}

#[derive(PartialEq, Eq)]
enum BandLayout {
    Full,
    Header,
    Notice,
}

pub struct StartupWaveform {
    hwnd: HWND,
    owner: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    /// The bitmap's pixels, `size.cx` wide and `max_height` tall, top row first.
    pixels: *mut u32,
    font: HFONT,
    preview_font: HFONT,
    preview_font_size: i32,
    preview: Option<(StreamingOverlayLayout, usize)>,
    work_area: Option<RECT>,
    max_height: i32,
    size: SIZE,
    light: bool,
    visual: Visual,
    label: Vec<u16>,
}

impl StartupWaveform {
    /// A click-through, non-activating window. Allocate one bitmap and reuse
    /// it for the whole handoff. No desktop pixels are read.
    pub fn new(
        owner: isize,
        light: bool,
        look: RecordingOverlayLook,
        accent: &str,
    ) -> io::Result<Self> {
        let owner = owner as HWND;
        let mut rect = RECT::default();
        // SAFETY: User32 validates the borrowed owner handle. All output pointers
        // refer to stack storage. The system STATIC class needs no user data.
        unsafe {
            // A borderless WebView2 owner can still have invisible resize
            // borders. Only the client area matches its canvas and DPI.
            if owner.is_null() || GetClientRect(owner, &mut rect) == 0 {
                return Err(io::Error::last_os_error());
            }
            let size = SIZE {
                cx: rect.right - rect.left,
                cy: rect.bottom - rect.top,
            };
            if !(48..=4096).contains(&size.cx) || !(1..=4096).contains(&size.cy) {
                return Err(io::Error::other("Invalid recording window size"));
            }
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                w!("STATIC"),
                w!("RustyWhisper recording"),
                WS_POPUP,
                rect.left,
                rect.top,
                size.cx,
                size.cy,
                owner,
                null_mut(),
                null_mut(),
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut band = Self {
                hwnd,
                owner,
                dc: null_mut(),
                bitmap: null_mut(),
                pixels: null_mut(),
                font: null_mut(),
                preview_font: null_mut(),
                preview_font_size: 0,
                preview: None,
                work_area: None,
                max_height: 0,
                size,
                light,
                label: Vec::with_capacity(48),
                visual: Visual::new(f64::from(size.cx) / 300., light, look, accent),
            };
            band.size.cy = band.px(80.);
            band.max_height = band.px(400.);
            let monitor = MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) != 0 {
                let work = info.rcWork;
                let available = work.bottom - work.top - 2 * band.px(8.);
                band.max_height = available.clamp(band.size.cy, band.max_height);
                band.work_area = Some(work);
            }
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return Err(io::Error::last_os_error());
            }
            band.dc = CreateCompatibleDC(screen);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.cx,
                    biHeight: -band.max_height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = null_mut();
            band.bitmap =
                CreateDIBSection(screen, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            band.pixels = pixels.cast();
            ReleaseDC(null_mut(), screen);
            if band.dc.is_null()
                || band.bitmap.is_null()
                || band.pixels.is_null()
                || SelectObject(band.dc, band.bitmap).is_null()
            {
                return Err(io::Error::other("Could not allocate the recording surface"));
            }
            band.font = CreateFontW(
                -band.px(13.),
                0,
                0,
                0,
                FW_SEMIBOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET.into(),
                0,
                0,
                ANTIALIASED_QUALITY.into(),
                0,
                w!("Segoe UI"),
            );
            if !band.font.is_null() {
                SelectObject(band.dc, band.font);
            }
            SelectObject(band.dc, GetStockObject(NULL_PEN));
            SelectObject(band.dc, GetStockObject(DC_BRUSH));
            SetBkMode(band.dc, TRANSPARENT as i32);
            SetStretchBltMode(band.dc, HALFTONE);
            SetBrushOrgEx(band.dc, 0, 0, null_mut());
            band.paint_background();
            Ok(band)
        }
    }

    fn px(&self, value: f64) -> i32 {
        (value * f64::from(self.size.cx) / 300.).round() as i32
    }

    fn border(&self) -> u32 {
        if self.light {
            rgb(218, 218, 220)
        } else {
            rgb(70, 70, 72)
        }
    }

    fn background(&self) -> u32 {
        if self.light {
            rgb(252, 252, 254)
        } else {
            rgb(28, 28, 30)
        }
    }

    fn foreground(&self) -> u32 {
        if self.light {
            rgb(29, 29, 31)
        } else {
            rgb(245, 245, 247)
        }
    }

    fn paint_background(&self) {
        let (dc, width, height) = (self.dc, self.size.cx, self.size.cy);
        // SAFETY: The private memory DC has a selected brush and bitmap
        // large enough for every height up to max_height.
        unsafe {
            SetDCBrushColor(dc, self.border());
            Rectangle(dc, 0, 0, width + 1, height + 1);
            SetDCBrushColor(dc, self.background());
            Rectangle(dc, 1, 1, width, height);
        }
    }

    /// GDI has no smoothed shapes and leaves alpha at zero. Make the frame
    /// opaque and round its corners before each update.
    fn round_corners(&mut self) {
        let (width, height) = (self.size.cx as usize, self.size.cy as usize);
        let radius = self.px(12.) as usize;
        let (border, background) = (self.border(), self.background());
        // SAFETY: The bitmap holds size.cx by max_height 32-bit pixels, and
        // size.cy never exceeds max_height. It lives as long as this window.
        // GdiFlush finishes this thread's drawing before we touch the pixels.
        let pixels = unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.pixels, width * height)
        };
        for pixel in pixels.iter_mut() {
            *pixel |= 0xff00_0000;
        }
        let r = radius as f64;
        for y in 0..radius {
            for x in 0..radius {
                let distance = (r - x as f64 - 0.5).hypot(r - y as f64 - 0.5);
                let Some(color) = corner_pixel(distance, r, border, background) else {
                    continue;
                };
                for row in [y, height - 1 - y] {
                    pixels[row * width + x] = color;
                    pixels[row * width + width - 1 - x] = color;
                }
            }
        }
    }

    /// Update the selected recording animation in a reusable top-down DIB.
    pub fn paint(
        &mut self,
        history: &[f64],
        level: f64,
        label: &str,
        dot: bool,
        elapsed: f64,
    ) -> io::Result<()> {
        self.draw(history, level, label, dot, elapsed)?;
        self.present(1.)
    }

    /// Finish a take without releasing the backing bitmap or resetting its
    /// animation. The live transcript is cleared before any finish frame.
    pub fn paint_feedback(
        &mut self,
        history: &[f64],
        time: f64,
        feedback: &Feedback,
        caption: Option<&str>,
        opacity: f64,
    ) -> io::Result<()> {
        self.draw_feedback(history, time, feedback, caption)?;
        let moment = feedback
            .duration
            .map_or(1., |d| ((d - feedback.elapsed) / 0.3).clamp(0., 1.));
        self.present(opacity * moment)
    }

    fn draw_feedback(
        &mut self,
        history: &[f64],
        time: f64,
        feedback: &Feedback,
        caption: Option<&str>,
    ) -> io::Result<()> {
        if history.is_empty() {
            return Err(io::Error::other("Recording history is empty"));
        }
        if self.preview.take().is_some() {
            self.size.cy = self.px(80.);
            self.paint_background();
        }
        self.visual.feedback(time, history, feedback);
        let layout = if feedback.kind == FeedbackKind::Notice {
            BandLayout::Notice
        } else {
            BandLayout::Full
        };
        self.blit("", false, time, layout)?;
        let label = caption.unwrap_or(&feedback.label);
        let t = feedback.elapsed;
        let cross = if feedback.from_label.is_empty() || caption.is_some() {
            1.
        } else {
            visual::smooth(t / 0.28)
        };
        if cross < 1. {
            self.draw_caption(
                &feedback.from_label,
                62. - 6. * cross,
                self.foreground(),
                1. - cross,
            );
        }
        let color = if caption.is_some() {
            if self.light {
                rgb(160, 87, 0)
            } else {
                rgb(255, 190, 82)
            }
        } else if feedback.kind.cleaning() {
            if self.light {
                rgb(126, 56, 165)
            } else {
                rgb(218, 164, 255)
            }
        } else {
            self.foreground()
        };
        if feedback.kind == FeedbackKind::Notice {
            self.draw_notice(label, t);
        } else {
            self.draw_caption(label, 62. + 6. * (1. - cross), color, cross);
        }
        if feedback.kind == FeedbackKind::Language && t > 0.06 {
            self.draw_caption(&feedback.language, 29., rgb(255, 255, 255), 1.);
        }
        Ok(())
    }

    fn draw_notice(&mut self, text: &str, elapsed: f64) {
        // Keep the text beside the warning disc, with room for two lines.
        self.label.clear();
        self.label
            .extend(text[..text.floor_char_boundary(1024)].encode_utf16());
        let mut area = RECT {
            left: self.px(48. - 8. * (1. - visual::smooth((elapsed - 0.06) / 0.24))),
            right: self.size.cx - self.px(14.),
            ..Default::default()
        };
        let flags = DT_NOPREFIX | DT_WORDBREAK | DT_EDITCONTROL;
        let len = self.label.len() as i32;
        let mut metrics = TEXTMETRICW::default();
        // SAFETY: DrawTextW reads the same counted UTF-16 slice while sizing
        // and painting. The memory DC still holds the window's status font.
        unsafe {
            GetTextMetricsW(self.dc, &mut metrics);
            let mut measured = area;
            let height = DrawTextW(
                self.dc,
                self.label.as_ptr(),
                len,
                &mut measured,
                flags | DT_CALCRECT,
            )
            .min(metrics.tmHeight * 2);
            area.top = (self.size.cy - height) / 2;
            area.bottom = area.top + height;
            SetTextColor(self.dc, self.foreground());
            DrawTextW(
                self.dc,
                self.label.as_ptr(),
                len,
                &mut area,
                flags | DT_END_ELLIPSIS,
            );
        }
    }

    fn draw_caption(&mut self, label: &str, cy: f64, color: u32, alpha: f64) {
        let bg = self.background().to_le_bytes();
        let ink = color.to_le_bytes();
        let mix =
            |i: usize| (f64::from(bg[i]) * (1. - alpha) + f64::from(ink[i]) * alpha).round() as u8;
        let mut bounds = RECT {
            left: self.px(12.),
            top: self.px(cy - 10.),
            right: self.size.cx - self.px(12.),
            bottom: self.px(cy + 10.),
        };
        self.label.clear();
        self.label
            .extend(label[..label.floor_char_boundary(1024)].encode_utf16());
        // SAFETY: This window owns the memory DC. The UTF-16 buffer remains
        // live for the counted call and no modify-string flag is set.
        unsafe {
            SetTextColor(self.dc, rgb(mix(0), mix(1), mix(2)));
            DrawTextW(
                self.dc,
                self.label.as_ptr(),
                self.label.len() as i32,
                &mut bounds,
                DT_END_ELLIPSIS | DT_SINGLELINE | DT_NOPREFIX | DT_CENTER | DT_VCENTER,
            );
        }
    }

    fn present(&mut self, opacity: f64) -> io::Result<()> {
        self.round_corners();
        let mut origin = POINT::default();
        // SAFETY: User32 checks the borrowed owner, and origin lives through the call.
        unsafe {
            if IsWindowVisible(self.owner) == 0 || ClientToScreen(self.owner, &mut origin) == 0 {
                return Err(io::Error::other("Recording window is hidden"));
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (opacity.clamp(0., 1.) * 255.).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let dest = POINT {
            x: origin.x,
            y: self.work_area.map_or(origin.y, |work| {
                let first = work.top + self.px(8.);
                origin
                    .y
                    .clamp(first, (work.bottom - self.px(8.) - self.size.cy).max(first))
            }),
        };
        // SAFETY: The memory DC and selected bitmap are owned by this window
        // thread and the destination and size live through the update.
        unsafe {
            if UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &dest,
                &self.size,
                self.dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if IsWindowVisible(self.hwnd) == 0 {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        Ok(())
    }

    fn draw(
        &mut self,
        history: &[f64],
        level: f64,
        label: &str,
        dot: bool,
        elapsed: f64,
    ) -> io::Result<()> {
        if history.is_empty() {
            return Err(io::Error::other("Recording history is empty"));
        }
        let compact = matches!(self.preview, Some((StreamingOverlayLayout::Header, _)));
        self.visual.draw(elapsed, level, history, compact);
        self.blit(
            label,
            dot,
            elapsed,
            if compact {
                BandLayout::Header
            } else {
                BandLayout::Full
            },
        )
    }

    fn blit(&mut self, label: &str, dot: bool, elapsed: f64, layout: BandLayout) -> io::Result<()> {
        let compact = layout == BandLayout::Header;
        let frame = &self.visual.buffer;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: frame.width as i32,
                biHeight: -(frame.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        self.label.clear();
        self.label.extend(label.encode_utf16());
        let dc = self.dc;
        let px = |n| self.px(n);
        let width = self.size.cx;
        let height = self.size.cy;
        let label = &self.label;
        let mut text = SIZE::default();
        let band_top = if compact { 0 } else { height - px(80.) };
        let mid_y = if compact { px(18.) } else { band_top + px(62.) };
        // SAFETY: Only the owner thread can use these handles. The memory DC
        // contains our bitmap and all GDI calls clip to its bounds. Text is
        // counted in UTF-16 units and remains alive through both calls.
        unsafe {
            // Keep the transcript pixels untouched between partial updates.
            SetDCBrushColor(dc, self.background());
            // A rising label can extend below its resting baseline. Clear
            // its whole travel, leaving the bottom border untouched.
            let band_bottom = if compact {
                px(33.)
            } else {
                height - px(2.) + 1
            };
            Rectangle(dc, px(8.), band_top + px(4.), width - px(8.), band_bottom);
            let n = label.len() as i32;
            if n > 0 {
                GetTextExtentPoint32W(dc, label.as_ptr(), n, &mut text);
            }
            let gap = if dot {
                px(if n > 0 { 14. } else { 8. })
            } else {
                0
            };
            let x = if compact {
                px(12.)
            } else {
                (width - text.cx - gap) / 2
            };
            let (left, top, w, h) = if compact {
                let start = x + text.cx + gap + if n > 0 || dot { px(10.) } else { 0 };
                let available = width - px(12.) - start;
                let h = px(24.);
                // Only horizontal traces fill the header. Preserve the
                // proportions of circles, fish and Classic particles.
                use RecordingOverlayLook::{Aurora, Bars, Ribbon, Wave};
                let (w, h) = if matches!(self.visual.look, Bars | Ribbon | Wave | Aurora) {
                    (available, h)
                } else {
                    let w = available.min(h * frame.width as i32 / frame.height as i32);
                    (w, w * frame.height as i32 / frame.width as i32)
                };
                (start + (available - w) / 2, mid_y - h / 2, w, h)
            } else {
                (
                    px(6.),
                    band_top
                        + px(if layout == BandLayout::Notice {
                            16.
                        } else {
                            5.
                        }),
                    frame.width as i32,
                    frame.height as i32,
                )
            };
            // The header is shorter than the usual band. Scale the current
            // DIB without creating a second animation or resetting its phase.
            if w >= px(40.)
                && StretchDIBits(
                    dc,
                    left,
                    top,
                    w,
                    h,
                    0,
                    0,
                    frame.width as i32,
                    frame.height as i32,
                    frame.pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if dot {
                let r = px(3.8 + 0.65 * (elapsed * std::f64::consts::TAU / 1.4).sin());
                let mid = x + px(4.);
                SetDCBrushColor(dc, rgb(255, 69, 58));
                Ellipse(dc, mid - r, mid_y - r, mid + r + 1, mid_y + r + 1);
            }
            if n > 0 {
                SetTextColor(dc, self.foreground());
                let mut bounds = RECT {
                    left: (x + gap).max(px(12.)),
                    top: mid_y - text.cy / 2,
                    right: width - px(12.),
                    bottom: height,
                };
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    n,
                    &mut bounds,
                    DT_END_ELLIPSIS | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            Ok(())
        }
    }

    #[must_use]
    pub fn motion(&self) -> serde_json::Value {
        self.visual.snapshot()
    }

    #[must_use]
    pub fn frame_signature(&self) -> (RecordingOverlayLook, u64) {
        (
            self.visual.look,
            self.visual
                .buffer
                .pixels
                .iter()
                .map(|&p| u64::from(p))
                .sum(),
        )
    }

    #[must_use]
    pub fn visible(&self) -> bool {
        // SAFETY: User32 checks both borrowed window handles.
        unsafe { IsWindowVisible(self.hwnd) != 0 && GetForegroundWindow() != self.hwnd }
    }
}

impl Drop for StartupWaveform {
    fn drop(&mut self) {
        // SAFETY: The creating thread owns these resources. Release the DC
        // before deleting the selected objects, including on partial setup.
        unsafe {
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
            if !self.preview_font.is_null() {
                DeleteObject(self.preview_font);
            }
            if GetWindow(self.hwnd, GW_OWNER) == self.owner {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_fade_smoothly_from_the_border_to_nothing() {
        let (border, fill) = (rgb(70, 70, 72), rgb(28, 29, 30));
        let at = |distance| corner_pixel(distance, 12., border, fill);
        assert_eq!(at(16.), Some(0));
        assert_eq!(at(12.5), Some(0));
        assert_eq!(at(11.5), Some(0xff46_4648));
        assert_eq!(at(10.5), None);
        assert_eq!(at(12.), Some(0x8023_2324));
        assert_eq!(at(11.), Some(0xff31_3233));
    }
}
