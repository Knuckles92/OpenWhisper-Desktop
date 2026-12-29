//! Live words for the non-activating Windows recording surface. The text
//! stays in the backing bitmap until the next partial, independently of the
//! animation clock.
use super::*;
use ow_core::settings::StreamingOverlayLayout::{self, Footer, Header};

/// Retain at most the last few screens of a growing transcript. No full
/// recording is measured at every streaming update.
fn suffix(text: &str) -> &str {
    let text = text.trim();
    let start = text.char_indices().rev().nth(4095).map_or(0, |(i, _)| i);
    &text[start..]
}

/// Match the stable + changing words shown by WaveformOverlay. Older
/// recognizers only send the aggregate text.
pub fn preview_words(payload: &serde_json::Value) -> String {
    let part = |key: &str| suffix(payload[key].as_str().unwrap_or_default());
    match (part("stable"), part("tail")) {
        ("", "") => part("text").to_owned(),
        ("", tail) => tail.to_owned(),
        (stable, "") => stable.to_owned(),
        (stable, tail) => format!("{stable} {tail}"),
    }
}

fn wrap(text: &[u16], mut fit: impl FnMut(&[u16]) -> usize) -> Vec<&[u16]> {
    const SPACE: u16 = b' ' as u16;
    let mut lines = Vec::new();
    for mut rest in text.split(|&c| c == b'\n' as u16) {
        rest = rest.strip_suffix(&[b'\r' as u16]).unwrap_or(rest);
        if rest.is_empty() {
            lines.push(rest);
        }
        while !rest.is_empty() {
            let mut n = fit(rest).clamp(1, rest.len());
            if n < rest.len() {
                // Win32 reports UTF-16 units. Never split a surrogate pair,
                // even for an unbroken URL or a single very wide glyph.
                if (0xdc00..=0xdfff).contains(&rest[n]) {
                    n = if n == 1 { 2 } else { n - 1 };
                }
                if n < rest.len()
                    && rest[n] != SPACE
                    && let Some(space) = rest[..n].iter().rposition(|&c| c == SPACE)
                    && space > 0
                {
                    n = space;
                }
            }
            lines.push(&rest[..n]);
            rest = &rest[n..];
            while rest.first() == Some(&SPACE) {
                rest = &rest[1..];
            }
        }
    }
    lines
}

impl StartupWaveform {
    /// Repaint the background and words only when the transcript changes.
    pub fn set_preview(&mut self, words: &str, layout: StreamingOverlayLayout, points: u16) {
        let text: Vec<u16> = suffix(words).encode_utf16().collect();
        self.preview = None;
        self.size.cy = self.px(80.);
        if text.is_empty() {
            self.paint_background();
            return;
        }
        let width = self.size.cx - self.px(12.) * 2;
        let font_size = self.px(f64::from(points.clamp(10, 48)) * 96. / 72.);
        let dc = self.dc;
        // SAFETY: Our memory DC, font and backing bitmap stay on the window
        // thread. The slices passed to GDI are counted in UTF-16 units and
        // outlive the calls. The previous font is reselected before returning.
        unsafe {
            if !self.preview_font.is_null() && self.preview_font_size != font_size {
                DeleteObject(self.preview_font);
                self.preview_font = null_mut();
            }
            if self.preview_font.is_null() {
                self.preview_font_size = font_size;
                self.preview_font = CreateFontW(
                    -font_size,
                    0,
                    0,
                    0,
                    FW_NORMAL as i32,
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
            }
            if self.preview_font.is_null() {
                self.paint_background();
                return;
            }
            let old = SelectObject(dc, self.preview_font);
            let mut metrics = TEXTMETRICW::default();
            GetTextMetricsW(dc, &mut metrics);
            let line_height = metrics.tmHeight.max((font_size * 21 + 8) / 16);
            let lines = wrap(&text, |rest| {
                let mut count = 0;
                let mut extent = SIZE::default();
                // Bound each measurement even when there are no word breaks.
                let mut len = rest.len().min(512);
                if len < rest.len() && (0xdc00..=0xdfff).contains(&rest[len]) {
                    len -= 1;
                }
                if GetTextExtentExPointW(
                    dc,
                    rest.as_ptr(),
                    len as i32,
                    width,
                    &mut count,
                    null_mut(),
                    &mut extent,
                ) == 0
                {
                    return len;
                }
                count as usize
            });
            let (above, below) = match layout {
                Header => (self.px(42.), self.px(12.)),
                Footer => (self.px(10.), self.px(84.)),
            };
            let total = above + line_height * lines.len() as i32 + below;
            self.size.cy = total.clamp(self.px(80.), self.max_height);
            self.paint_background();
            let y = match layout {
                Header => self.px(36.),
                Footer => self.size.cy - self.px(80.),
            };
            let margin = self.px(12.);
            SetDCBrushColor(dc, self.border());
            Rectangle(
                dc,
                margin,
                y,
                self.size.cx - margin + 1,
                y + self.px(1.).max(1) + 1,
            );
            SetTextColor(dc, self.foreground());
            let mut bottom = self.size.cy - below;
            let mut drawn = 0;
            for line in lines.iter().rev() {
                let top = bottom - line_height;
                if top < above {
                    break;
                }
                if !line.is_empty() {
                    let mut area = RECT {
                        left: margin,
                        top,
                        right: self.size.cx - margin,
                        bottom,
                    };
                    if DrawTextW(
                        dc,
                        line.as_ptr(),
                        line.len() as i32,
                        &mut area,
                        DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER,
                    ) > 0
                    {
                        drawn += 1;
                    }
                }
                bottom = top;
            }
            SelectObject(dc, old);
            self.preview = Some((layout, drawn));
        }
    }

    /// Layout, physical height and number of text lines painted. No content
    /// from the recording is exposed by the native window probe.
    pub fn preview_frame(&self) -> Option<(StreamingOverlayLayout, i32, usize)> {
        self.preview
            .map(|(layout, lines)| (layout, self.size.cy, lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Save only the synthetic memory bitmap. Neither the owner nor the
    /// native overlay is ever shown, and no display pixels are sampled.
    #[test]
    #[ignore = "writes synthetic preview frames"]
    fn render_native_preview() {
        use std::path::PathBuf;
        let folder = PathBuf::from(std::env::var_os("OW_PREVIEW_FRAMES").unwrap());
        std::fs::create_dir_all(&folder).unwrap();
        for (width, layout, points, light, look) in [
            (300, Header, 16, false, RecordingOverlayLook::Ribbon),
            (375, Footer, 16, true, RecordingOverlayLook::Bars),
            (450, Header, 24, true, RecordingOverlayLook::Glow),
            (600, Footer, 48, false, RecordingOverlayLook::Pulse),
        ] {
            // SAFETY: All windows are private, hidden and confined to this
            // thread. GetPixel reads the test surface's in-memory DC only.
            unsafe {
                let owner = CreateWindowExW(
                    0,
                    w!("STATIC"),
                    null(),
                    WS_POPUP,
                    0,
                    0,
                    width,
                    80,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!owner.is_null());
                {
                    let mut band =
                        StartupWaveform::new(owner as isize, light, look, "blue").unwrap();
                    let (label, words) = match layout {
                        Header => (
                            "0:07",
                            "The train leaves at nine. We can meet by the station.",
                        ),
                        Footer => (
                            "Recording 0:07",
                            "Can you pick up coffee & tea on the way home?",
                        ),
                    };
                    let history = [0.25, 0.56, 0.9, 0.4, 0.75, 0.1].repeat(20);
                    band.set_preview(words, layout, points);
                    let pixels = |band: &StartupWaveform| {
                        let mut rgb = Vec::new();
                        for y in 0..band.size.cy {
                            for x in 0..band.size.cx {
                                let pixel = GetPixel(band.dc, x, y);
                                assert_ne!(pixel, u32::MAX);
                                rgb.extend_from_slice(&pixel.to_le_bytes()[..3]);
                            }
                        }
                        rgb
                    };
                    band.draw(&history, 0.7, label, true, 7.1).unwrap();
                    let first = pixels(&band);
                    band.draw(&history, 0.35, label, true, 7.3).unwrap();
                    let last = pixels(&band);
                    assert!(first != last);
                    let row = |y| (width * y * 3) as usize;
                    let body = match layout {
                        Header => row(band.px(42.))..last.len(),
                        Footer => 0..row(band.size.cy - band.px(84.)),
                    };
                    assert!(first[body.clone()] == last[body]);
                    let path = folder.join(format!("{width}x{}.rgb", band.size.cy));
                    std::fs::write(path, last).unwrap();
                    if width <= 375 {
                        use serde_json::json;
                        let mut stages = Vec::new();
                        let mut previous = None;
                        let mut time = 7.3;
                        for event in [
                            json!({"state":"Processing"}),
                            json!({"state":"Processing","processingStage":"transcribing"}),
                            json!({"state":"CleaningUp"}),
                            json!({"state":"MomentCanceled"}),
                            json!({"state":"MomentLanguage","languageCode":"de","languageName":"German"}),
                            json!({"state":"MomentNotice","noticeText":"The remote engine is busy. Try recording again in a moment."}),
                            json!({"state":"MomentCopied"}),
                        ] {
                            let mut f = Feedback::start(&event, previous.as_ref(), None).unwrap();
                            for _ in 0..6 {
                                f.advance(std::time::Duration::from_millis(80));
                                time += 0.08;
                                band.draw_feedback(&history, time, &f, None).unwrap();
                            }
                            assert!(band.preview_frame().is_none());
                            assert_eq!(band.size.cy, band.px(80.));
                            let frame = pixels(&band);
                            let bg = band.background().to_le_bytes();
                            for y in band.px(74.)..band.px(77.) {
                                let strip = &frame[row(y) + 3 * band.px(12.) as usize
                                    ..row(y + 1) - 3 * band.px(12.) as usize];
                                assert!(
                                    strip.as_chunks::<3>().0.iter().all(|p| p == &bg[..3]),
                                    "Label left old pixels at {width}px, y={y}"
                                );
                            }
                            stages.extend(frame);
                            previous = Some(f);
                        }
                        std::fs::write(
                            folder.join(format!("{width}x{}.rgb", 7 * band.size.cy)),
                            stages,
                        )
                        .unwrap();
                    }
                }
                DestroyWindow(owner);
            }
        }
    }

    #[test]
    fn partial_words_and_legacy_text_match_the_canvas() {
        use serde_json::json;
        assert_eq!(preview_words(&json!({"text":" full "})), "full");
        assert_eq!(
            preview_words(&json!({"text":"old","stable":" one ", "tail":" two "})),
            "one two"
        );
        assert!(preview_words(&json!({"stable":"  ","tail":""})).is_empty());
        let long = "言".repeat(10000) + " end";
        let visible = preview_words(&json!({"text":long}));
        assert!(visible.ends_with(" end"));
        assert_eq!(visible.chars().count(), 4096);
    }

    #[test]
    fn wrap_keeps_words_newlines_and_unicode_pairs() {
        let split = |s: &str, columns| {
            let units = s.encode_utf16().collect::<Vec<_>>();
            wrap(&units, |_| columns)
                .into_iter()
                .map(|line| String::from_utf16(line).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(split("one two three", 6), ["one", "two", "three"]);
        assert_eq!(split("明日\r\n\nnow", 5), ["明日", "", "now"]);
        assert_eq!(split("xx🙂z", 3), ["xx", "🙂z"]);
        assert_eq!(split("🙂a", 0), ["🙂", "a"]);
    }
}
