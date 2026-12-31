//! Check the space around the real walkthrough panel for stray marks.
//! Build the UI first, then run with
//! --features tauri/custom-protocol --test walkthrough_corners -- --ignored --nocapture
//! Set OW_CORNER_FRAMES to a folder to keep each capture as a PNG file.
#![cfg(windows)]

mod common;

use openwhisper_app_lib::{
    controller::{AppController, EventEmitter, UiAppSettingsPatch},
    ipc::{self, TauriEventEmitter},
    windows,
};
use ow_platform::capture::{CaptureRect, CapturedFrame, ScreenCapturePort, WindowsScreenCapture};
use serde_json::json;
use std::{path::PathBuf, sync::Arc, thread, time::Duration};
use tauri::{Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

const MARGIN: i32 = 24;
/// The card's distance from the window edge and its corner radius, in CSS pixels.
const INSET: f64 = 14.;
const RADIUS: f64 = 17.;

fn wait(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

/// Count pixels around the card that differ from the backdrop. The card's own
/// shadow is black, so it can only show inside the window on white.
fn stray_pixels(frame: &CapturedFrame, scale: f64, expected: u8) -> (usize, u8) {
    let margin = f64::from(MARGIN);
    let (width, height) = (f64::from(frame.width), f64::from(frame.height));
    let edge = margin + INSET * scale;
    let radius = RADIUS * scale;
    let (mut count, mut worst) = (0, 0);
    for y in 0..frame.height {
        for x in 0..frame.width {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let in_window =
                px > margin && px < width - margin && py > margin && py < height - margin;
            let dx = (edge + radius - px).max(px - width + edge + radius).max(0.);
            let dy = (edge + radius - py)
                .max(py - height + edge + radius)
                .max(0.);
            // Leave a pixel and a half for the smoothed edge itself.
            if dx.hypot(dy) <= radius + 1.5 || (in_window && expected == 255) {
                continue;
            }
            let pixel = frame.pixel_at(x, y).unwrap();
            let off = pixel[..3]
                .iter()
                .map(|c| c.abs_diff(expected))
                .max()
                .unwrap_or(0);
            if off > 3 {
                count += 1;
                worst = worst.max(off);
            }
        }
    }
    (count, worst)
}

fn exercise(main: &WebviewWindow, emitter: &TauriEventEmitter) {
    let app = main.app_handle();
    let folder = std::env::var_os("OW_CORNER_FRAMES").map(PathBuf::from);
    if let Some(folder) = &folder {
        std::fs::create_dir_all(folder).unwrap();
    }
    // Stay off the main monitor, where someone may be working.
    let primary = main.primary_monitor().unwrap().unwrap();
    let monitors = main.available_monitors().unwrap();
    let second = monitors
        .iter()
        .find(|m| m.position() != primary.position())
        .expect("This check only runs on a second monitor");
    let work = second.work_area();
    let scale = second.scale_factor();
    let at = tauri::PhysicalPosition::new(work.position.x + 60, work.position.y + 60);
    let size = tauri::PhysicalSize::new((324. * scale) as u32, (700. * scale) as u32);

    let backdrop = WebviewWindowBuilder::new(
        app,
        "backdrop",
        WebviewUrl::External("about:blank".parse().unwrap()),
    )
    .title("RustyWhisper corner test")
    .decorations(false)
    .shadow(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focusable(false)
    .focused(false)
    .visible(false)
    .build()
    .unwrap();
    windows::apply_overlay_non_activating(&backdrop);
    backdrop
        .set_position(tauri::PhysicalPosition::new(at.x - 40, at.y - 40))
        .unwrap();
    backdrop
        .set_size(tauri::PhysicalSize::new(size.width + 80, size.height + 80))
        .unwrap();
    backdrop.show().unwrap();

    let controller = app.state::<Arc<AppController>>();
    let id = controller
        .start_walkthrough("Corner test".into())
        .unwrap()
        .id;
    for _ in 0..2 {
        controller.capture_walkthrough_shot(&id, None).unwrap();
    }

    // Showing a hidden panel moves it to the pointer's monitor, so place and
    // reveal it here instead.
    let panel = windows::prepare_walkthrough_panel(app).unwrap();
    windows::apply_overlay_non_activating(&panel);
    panel.set_content_protected(false).unwrap();
    panel.set_position(at).unwrap();
    panel.set_size(size).unwrap();
    assert_eq!(
        panel.current_monitor().unwrap().unwrap().position(),
        second.position()
    );
    let handle = panel.hwnd().unwrap().0 as isize;
    ow_platform::windows_ext::set_overlay_visible(handle, true).unwrap();
    wait(2500);

    let capture = WindowsScreenCapture::new();
    let mut failures = vec![];
    for theme in ["dark", "light"] {
        controller
            .update_settings(UiAppSettingsPatch {
                theme_mode: Some(theme.into()),
                ..Default::default()
            })
            .unwrap();
        emitter.emit("openwhisper://settings-updated", json!({}));
        wait(700);
        let origin = panel.inner_position().unwrap();
        let inner = panel.inner_size().unwrap();
        let area = CaptureRect::new(
            origin.x - MARGIN,
            origin.y - MARGIN,
            inner.width + 2 * MARGIN as u32,
            inner.height + 2 * MARGIN as u32,
        );
        for (shade, color, expected) in [("white", "#ffffff", 255), ("black", "#000000", 0)] {
            backdrop
                .eval(format!(
                    "document.documentElement.style.background='{color}'"
                ))
                .unwrap();
            wait(200);
            let frame = capture.grab_region(area).unwrap();
            let case = format!("{theme}-on-{shade}");
            if let Some(folder) = &folder {
                ow_walkthrough::RgbaImage::from_rgba(frame.width, frame.height, frame.rgba.clone())
                    .unwrap()
                    .save_png(&folder.join(format!("{case}.png")))
                    .unwrap();
            }
            let (count, worst) = stray_pixels(&frame, scale, expected);
            eprintln!("{case}: {count} stray pixels, largest difference {worst}");
            if count > 0 {
                failures.push(format!("{case}: {count} ({worst})"));
            }
        }
    }
    controller.stop_walkthrough(&id).unwrap();
    assert!(
        failures.is_empty(),
        "Marks around the walkthrough panel:\n{}",
        failures.join("\n")
    );
}

#[test]
#[ignore = "interactive"]
fn walkthrough_panel_has_no_stray_marks() {
    assert!(
        !tauri::is_dev(),
        "build ui and enable tauri/custom-protocol"
    );
    let mut context = tauri::generate_context!();
    // Use a separate WebView2 profile from an installed copy.
    context.config_mut().identifier = "com.openwhisper.corner-test".into();
    let window = &mut context.config_mut().app.windows[0];
    window.title = "RustyWhisper corner test".into();
    window.focus = false;
    window.visible = false;
    let test = common::build_harness(vec![]);
    let app = tauri::Builder::default()
        .any_thread()
        .manage(Arc::new(test.controller))
        .invoke_handler(tauri::generate_handler![
            ipc::get_settings,
            ipc::get_core_settings,
            ipc::list_walkthroughs,
            ipc::get_walkthrough_detail,
            ipc::get_walkthrough_preview,
            ipc::get_walkthrough_writing
        ])
        .setup(|app| {
            let emitter = TauriEventEmitter::new(app.handle().clone());
            let main = app.get_webview_window("main").unwrap();
            let handle = app.handle().clone();
            thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    exercise(&main, &emitter);
                }));
                handle.exit(i32::from(result.is_err()));
            });
            Ok(())
        })
        .build(context)
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
}
