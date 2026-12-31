//! Windows launch feedback while WebView2 starts. All handles and drawing
//! stay on a dedicated thread, independent of the main window's message loop.
#![allow(unsafe_code)]

mod artwork;
use artwork::Card;
use ow_core::settings::UiTheme;
use std::{
    io,
    ptr::{null, null_mut},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        System::Registry::*,
        UI::{
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
                SetThreadDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

#[derive(Clone, Copy)]
pub enum Stage {
    Components,
    Application,
    Interface,
    Audio,
}

impl Stage {
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::Components => ("Initializing components...", "Preparing startup..."),
            Self::Application => ("Loading application...", "Loading runtime components..."),
            Self::Interface => ("Creating interface...", "Setting up windows..."),
            Self::Audio => ("Initializing audio system...", "Starting services..."),
        }
    }
}

/// Dropping the only sender wakes the window immediately, even on setup error.
pub struct LoadingScreen(mpsc::Sender<Stage>);

impl LoadingScreen {
    pub fn start(theme: UiTheme, accent: String, font_scale: u16) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("loading-screen".into())
            .spawn(move || {
                if let Err(err) = run(theme, &accent, font_scale, rx) {
                    tracing::warn!("Could not display the loading screen: {err}");
                }
            })?;
        Ok(Self(tx))
    }

    pub fn update(&self, stage: Stage) {
        let _ = self.0.send(stage);
    }
}

fn system_light() -> bool {
    let mut light = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: Reads one DWORD into a local buffer. No key handle is retained.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut light).cast(),
            &mut size,
        ) == 0
            && light != 0
    }
}

fn run(theme: UiTheme, accent: &str, font_scale: u16, rx: mpsc::Receiver<Stage>) -> io::Result<()> {
    // SAFETY: Only this short-lived thread changes DPI awareness, before creating any HWND.
    let scale = unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        f64::from(GetDpiForSystem()).clamp(96., 480.) / 96.
    };
    let light = theme == UiTheme::Light || (theme == UiTheme::System && system_light());
    let card = Card::new(scale, light, accent);
    let mut window = Window::new(&card)?;
    let start = Instant::now();
    let mut stage = Stage::Components;
    let mut redraw_text = true;
    while start.elapsed() < Duration::from_secs(30) && window.pump() {
        let frame = Instant::now();
        window.paint(
            &card,
            stage,
            font_scale,
            redraw_text,
            start.elapsed().as_secs_f64(),
        );
        window.present()?;
        redraw_text = false;
        let wait = Duration::from_millis(33).saturating_sub(frame.elapsed());
        match rx.recv_timeout(wait) {
            Ok(next) => {
                stage = next;
                redraw_text = true;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    Ok(())
}

// STATIC otherwise passes mouse events through to its parent.
const SS_NOTIFY: u32 = 0x100;

struct Window {
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u32,
    size: SIZE,
    drag: Option<POINT>,
}

impl Window {
    fn new(card: &Card) -> io::Result<Self> {
        let size = SIZE {
            cx: card.width as i32,
            cy: card.height as i32,
        };
        // SAFETY: The system STATIC class needs no callback or user data. The
        // private top-down DIB is allocated for the bounded dimensions above.
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                w!("STATIC"),
                w!("RustyWhisper"),
                WS_POPUP | SS_NOTIFY,
                (GetSystemMetrics(SM_CXSCREEN) - size.cx) / 2,
                (GetSystemMetrics(SM_CYSCREEN) - size.cy) / 2,
                size.cx,
                size.cy,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            if hwnd.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut window = Self {
                hwnd,
                dc: CreateCompatibleDC(null_mut()),
                bitmap: null_mut(),
                bits: null_mut(),
                size,
                drag: None,
            };
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.cx,
                    biHeight: -size.cy,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = null_mut();
            window.bitmap =
                CreateDIBSection(window.dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if window.dc.is_null()
                || window.bitmap.is_null()
                || bits.is_null()
                || SelectObject(window.dc, window.bitmap).is_null()
            {
                return Err(io::Error::other("could not allocate loading surface"));
            }
            window.bits = bits.cast();
            SetBkMode(window.dc, TRANSPARENT as i32);
            Ok(window)
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: GDI completes any pending writes before the exclusive borrow.
        // The selected 32-bit DIB has exactly width * height aligned pixels.
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, (self.size.cx * self.size.cy) as usize)
        }
    }

    fn paint(
        &mut self,
        card: &Card,
        stage: Stage,
        font_scale: u16,
        redraw_text: bool,
        elapsed: f64,
    ) {
        if redraw_text {
            self.pixels().copy_from_slice(&card.background);
            let (status, progress) = stage.text();
            for (text, y, points, weight, color) in [
                ("RustyWhisper", 225., 16., FW_BOLD, card.text),
                (status, 255., 10., FW_SEMIBOLD, card.accent),
                (progress, 275., 9., FW_NORMAL, card.secondary),
            ] {
                let height =
                    (points * 96. / 72. * card.scale * f64::from(font_scale.clamp(75, 150)) / 100.)
                        .round() as i32;
                let mut rect = RECT {
                    left: 0,
                    right: self.size.cx,
                    top: 0,
                    bottom: (2. * y * card.scale).round() as i32,
                };
                let mut line: Vec<_> = text.encode_utf16().collect();
                // SAFETY: The UTF-16 length is explicit. Restore the memory DC
                // before releasing each temporary font.
                unsafe {
                    let font = CreateFontW(
                        -height,
                        0,
                        0,
                        0,
                        weight as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET as u32,
                        0,
                        0,
                        CLEARTYPE_QUALITY as u32,
                        0,
                        if weight == FW_SEMIBOLD {
                            w!("Segoe UI Semibold")
                        } else {
                            w!("Segoe UI")
                        },
                    );
                    if font.is_null() {
                        continue;
                    }
                    let old = SelectObject(self.dc, font);
                    SetTextColor(self.dc, color.swap_bytes() >> 8);
                    DrawTextW(
                        self.dc,
                        line.as_mut_ptr(),
                        line.len() as i32,
                        &mut rect,
                        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                    );
                    SelectObject(self.dc, old);
                    DeleteObject(font);
                }
            }
            // GDI text clears the alpha channel. The type sits fully inside the card.
            let top = card.width * (200. * card.scale).round() as usize;
            let end = card.width * (292. * card.scale).round() as usize;
            for pixel in &mut self.pixels()[top..end] {
                if *pixel != 0 {
                    *pixel |= 0xff000000;
                }
            }
        }
        card.animate(self.pixels(), elapsed);
    }

    fn present(&self) -> io::Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: The selected bitmap, system class window and DC are owned by this thread.
        unsafe {
            if UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                null(),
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

    fn pump(&mut self) -> bool {
        let mut msg = MSG::default();
        // SAFETY: Only messages for the window on its owning thread are dispatched.
        // Manual dragging keeps dismissal responsive even while the button is held.
        unsafe {
            while PeekMessageW(&mut msg, self.hwnd, 0, 0, PM_REMOVE) != 0 {
                match msg.message {
                    WM_QUIT | WM_CLOSE => return false,
                    WM_LBUTTONDOWN => {
                        let mut offset = msg.pt;
                        ScreenToClient(self.hwnd, &mut offset);
                        self.drag = Some(offset);
                        SetCapture(self.hwnd);
                    }
                    WM_MOUSEMOVE => {
                        if let Some(offset) = self.drag {
                            SetWindowPos(
                                self.hwnd,
                                null_mut(),
                                msg.pt.x - offset.x,
                                msg.pt.y - offset.y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                    WM_LBUTTONUP | WM_CAPTURECHANGED => {
                        self.drag = None;
                        if msg.message == WM_LBUTTONUP {
                            ReleaseCapture();
                        }
                    }
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
        true
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: All handles stay on the creating thread. Removing the DC
        // deselects the DIB before deletion, including on partial setup.
        unsafe {
            DestroyWindow(self.hwnd);
            if !self.dc.is_null() {
                DeleteDC(self.dc);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
        }
    }
}

#[test]
#[ignore = "interactive"]
fn render_loading_screens() {
    let folder = std::env::var_os("OW_LOADING_FRAMES").map(std::path::PathBuf::from);
    for (theme, light) in [("dark", false), ("light", true)] {
        let card = Card::new(1., light, "blue");
        let mut window = Window::new(&card).unwrap();
        window.paint(&card, Stage::Interface, 100, true, 0.);
        window.present().unwrap();
        // SAFETY: The HWND is live and owned by this thread.
        assert_ne!(unsafe { IsWindowVisible(window.hwnd) }, 0);
        let pixels = window.pixels().to_vec();
        if let Some(folder) = &folder {
            std::fs::write(
                folder.join(format!("loading-{theme}.bgra")),
                pixels
                    .iter()
                    .flat_map(|p| p.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        }
        window.paint(&card, Stage::Interface, 100, false, 0.3);
        window.present().unwrap();
        assert_ne!(pixels, window.pixels());
        window.paint(&card, Stage::Audio, 100, true, 0.);
        let labels = card.width * 245;
        assert_ne!(pixels[labels..], window.pixels()[labels..]);
    }
}
