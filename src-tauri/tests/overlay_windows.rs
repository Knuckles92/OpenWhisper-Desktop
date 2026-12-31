//! Build the UI first, then run with --features tauri/custom-protocol --test overlay_windows -- --ignored.
//! Uses isolated windows and fake audio, speech and screen capture.
#![cfg(windows)]

mod common;

use openwhisper_app_lib::{
    controller::{AppController, EventEmitter, UiAppSettingsPatch},
    ipc::{self, TauriEventEmitter},
    live_windows, snap_windows, windows,
};
use ow_core::settings::StreamingOverlayLayout::{self, Footer, Header};
use serde_json::json;
use std::{
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};
use tauri::{Emitter, Listener, Manager, WebviewWindow};

#[derive(serde::Deserialize, Debug)]
struct Frame {
    #[serde(default)]
    probe: u32,
    painted: u64,
    fits: bool,
    preview: bool,
    #[serde(default)]
    newest_words: bool,
    #[serde(default)]
    hands_free: bool,
    #[serde(default)]
    diagnostics: String,
    #[serde(default)]
    stage: String,
    #[serde(default)]
    look: String,
    #[serde(default)]
    opacity: f64,
    #[serde(default)]
    live_dot: bool,
}

#[tauri::command]
fn sample(tx: tauri::State<'_, mpsc::Sender<Frame>>, frame: Frame) {
    let _ = tx.send(frame);
}

fn frame(overlay: &WebviewWindow, rx: &mpsc::Receiver<Frame>) -> Frame {
    // A cold WebView2 profile can still be at about:blank on the first
    // request. Retry the probe until its IPC bridge exists, without delaying
    // the recording event (we exercise its early-delivery path on purpose).
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT_PROBE: AtomicU32 = AtomicU32::new(1);
    let probe = NEXT_PROBE.fetch_add(1, Ordering::Relaxed);
    let started = Instant::now();
    loop {
        overlay.eval(r#"(() => {
        window.requestAnimationFrame(() => window.__overlayFrames = (window.__overlayFrames ?? 0) + 1);
        const canvas = document.querySelector('canvas');
        const rect = canvas?.getBoundingClientRect();
        const pixels = canvas?.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
        const pill = document.querySelector('[data-overlay-state]');
        const root = document.querySelector('.ow-standalone-overlay-root');
        const words = document.querySelector('.ow-overlay-pill__transcript');
        const rgba = pixels?.data;
        const nav = performance.getEntriesByType("navigation")[0];
        const timing = ["requestStart","responseStart","responseEnd","domInteractive","loadEventEnd"]
            .map(field => field + "=" + Math.round(nav?.[field] ?? 0));
        window.__TAURI_INTERNALS__?.invoke('sample', { frame: {
            probe: PROBE_ID,
            stage: pill?.dataset.overlayState ?? "",
            look: pill?.dataset.overlayLook ?? "",
            opacity: root ? Number(getComputedStyle(root).opacity) : 0,
            live_dot: rgba?.some((c,i) => i%4===0 && c>190 && rgba[i+1]<135 && rgba[i+2]<135 && rgba[i+3]>120) ?? false,
            diagnostics: [location.pathname, location.search, document.readyState, document.visibilityState, innerWidth, innerHeight,
                document.querySelector('.ow-standalone-overlay-root')?.childElementCount,
                canvas?.width, canvas?.height, window.__overlayFrames,
                Math.round(performance.now()), performance.getEntriesByType("resource").length,
                ...timing].join(' '),
            painted: pixels?.data.reduce((total, byte) => total + byte, 0) ?? 0,
            fits: !!rect && rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight,
            preview: !!words,
            hands_free: pill?.querySelector('.ow-overlay-chip--badge')?.textContent.trim() === 'Hands-free',
            newest_words: !!words && words.textContent.endsWith("latest words") &&
                words.scrollHeight - words.scrollTop <= words.clientHeight + 1
        }});
    })()"#.replace("PROBE_ID", &probe.to_string())).unwrap();
        while let Ok(sample) = rx.recv_timeout(Duration::from_millis(500)) {
            if sample.probe == probe {
                return sample;
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(if probe == 1 { 30 } else { 15 }),
            "No WebView2 frame for probe {probe}"
        );
    }
}

// Delay acknowledgement on demand so we can exercise each native look
// even when the machine already has a warm WebView2 profile.
static HOLD_FIRST_PAINT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

#[tauri::command]
async fn overlay_painted(window: WebviewWindow, generation: u32) -> Result<(), String> {
    let start = Instant::now();
    while HOLD_FIRST_PAINT.load(std::sync::atomic::Ordering::Acquire)
        && start.elapsed() < Duration::from_secs(4)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    ipc::overlay_painted(window, generation)
}

fn startup_visible(window: &WebviewWindow) -> bool {
    let (tx, rx) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(openwhisper_app_lib::overlay::startup_visible());
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap()
}

fn startup_frame(window: &WebviewWindow) -> Option<(ow_core::settings::RecordingOverlayLook, u64)> {
    let (tx, rx) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(openwhisper_app_lib::overlay::startup_frame());
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(2)).unwrap()
}

fn native_preview(window: &WebviewWindow) -> Option<(StreamingOverlayLayout, i32, usize)> {
    let (tx, rx) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(openwhisper_app_lib::overlay::startup_preview());
        })
        .unwrap();
    rx.recv_timeout(Duration::from_secs(2)).unwrap()
}

fn check_partial(
    window: &WebviewWindow,
    emitter: &TauriEventEmitter,
    layout: StreamingOverlayLayout,
) {
    let scale = window.scale_factor().unwrap();
    eprintln!(
        "Overlay scale {scale}, client {:?}, outer {:?}",
        window.inner_size().unwrap(),
        window.outer_size().unwrap()
    );
    let start = Instant::now();
    emitter.emit(
        "dictation:preview",
        json!({
            "stable": "Synthetic voice. ".repeat(75), "tail": "latest words",
        }),
    );
    loop {
        if let Some((shown, height, lines)) = native_preview(window) {
            assert_eq!(shown, layout);
            let logical = f64::from(height) / scale;
            assert!(
                (300.0..=401.).contains(&logical),
                "Unexpected {shown:?} height {logical}"
            );
            assert!(lines >= 2, "{shown:?} only drew {lines} lines");
            eprintln!(
                "Native {shown:?} preview in {:?}, {lines} lines",
                start.elapsed()
            );
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "No native {layout:?} words"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!window.is_focused().unwrap());
}

fn check_startup_looks(main: &WebviewWindow, overlay: &WebviewWindow, emitter: &TauriEventEmitter) {
    use ow_core::settings::RecordingOverlayLook::*;
    use std::sync::atomic::Ordering;
    let cases = [
        ("bars", Bars),
        ("ribbon", Ribbon),
        ("mirror_wave", Wave),
        ("aurora", Aurora),
        ("pulse", Pulse),
        ("dots", Dots),
        ("bait_ball", Baitball),
        ("real_fish", Fish),
        ("glow", Glow),
        ("fizz", Fizz),
        ("classic", Legacy),
    ];
    // Cancel with words still in the native bitmap and restart immediately.
    HOLD_FIRST_PAINT.store(true, Ordering::Release);
    emitter.emit("overlay:state", json!({"state":"Recording","look":"bars"}));
    let until = Instant::now() + Duration::from_secs(2);
    while !startup_visible(overlay) {
        assert!(Instant::now() < until, "No recording to cancel");
        thread::sleep(Duration::from_millis(10));
    }
    check_partial(overlay, emitter, Header);
    emitter.emit("overlay:state", json!({"state":"Hidden"}));
    while startup_visible(overlay) {
        assert!(Instant::now() < until, "Cancel left native words on screen");
        thread::sleep(Duration::from_millis(10));
    }
    let ctrl = main.state::<Arc<AppController>>();
    let mut layout = Header;
    for (name, expected) in cases {
        if name == "pulse" {
            layout = Footer;
            ctrl.update_settings(UiAppSettingsPatch {
                preview_layout: Some("bottom_bar".into()),
                preview_font_size_pt: Some(32),
                ..Default::default()
            })
            .unwrap();
        }
        HOLD_FIRST_PAINT.store(true, Ordering::Release);
        let start = Instant::now();
        emitter.emit("overlay:state", json!({"state":"Recording","look":name}));
        let first = loop {
            if let Some((look, sum)) = startup_frame(overlay) {
                assert_eq!(look, expected);
                break sum;
            }
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "No {name} startup animation"
            );
            thread::sleep(Duration::from_millis(10));
        };
        let latency = start.elapsed();
        assert!(
            native_preview(overlay).is_none(),
            "A previous recording leaked into {name}"
        );
        if name == "ribbon" || name == "pulse" {
            check_partial(overlay, emitter, layout);
            emitter.emit("dictation:preview", json!({"text":"Short"}));
            let until = Instant::now() + Duration::from_secs(2);
            loop {
                if let Some((_, height, 1)) = native_preview(overlay) {
                    let height = f64::from(height) / overlay.scale_factor().unwrap();
                    assert!(
                        if layout == Footer {
                            (130.0..=165.0).contains(&height)
                        } else {
                            (80.0..=86.0).contains(&height)
                        },
                        "Short {layout:?}: {height}"
                    );
                    break;
                }
                assert!(Instant::now() < until, "No resize after a shorter partial");
                thread::sleep(Duration::from_millis(10));
            }
            emitter.emit("dictation:preview", json!({"stable":"", "tail":""}));
            while native_preview(overlay).is_some() {
                assert!(Instant::now() < until, "Empty partial did not clear words");
                thread::sleep(Duration::from_millis(10));
            }
        }
        emitter.emit("audio:level", json!({"source":"mic","level":0.9}));
        loop {
            let (look, now) = startup_frame(overlay).expect("lost the native layer early");
            assert_eq!(look, expected);
            if now != first {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "{name} never moved"
            );
            thread::sleep(Duration::from_millis(15));
        }
        assert!(!overlay.is_focused().unwrap() && !main.is_visible().unwrap());
        let snapshot = tauri::async_runtime::block_on(ipc::get_overlay_state(overlay.clone()))
            .unwrap()
            .unwrap();
        let motion = &snapshot["startup"]["motion"];
        assert!(motion["phase"].is_number(), "{name} missing native motion");
        match expected {
            Baitball | Fish | Glow => {
                assert_eq!(
                    motion["school"]["fish"].as_array().unwrap().len(),
                    if expected == Fish { 44 } else { 56 }
                );
                assert_eq!(motion["school"]["lift"][0].as_array().unwrap().len(), 48);
            }
            Fizz => assert_eq!(motion["glasses"]["levels"].as_array().unwrap().len(), 9),
            Legacy | Ribbon | Wave => assert!(!motion["particles"].as_array().unwrap().is_empty()),
            _ => {}
        }
        HOLD_FIRST_PAINT.store(false, Ordering::Release);
        let until = Instant::now() + Duration::from_secs(2);
        while startup_visible(overlay) {
            assert!(Instant::now() < until, "No handoff for {name}");
            thread::sleep(Duration::from_millis(15));
        }
        eprintln!("Startup {name}: {latency:?}, animated and handed off");
        emitter.emit("overlay:state", json!({"state":"Hidden"}));
        thread::sleep(Duration::from_millis(55));
    }
}

fn check_native_finish(
    main: &WebviewWindow,
    overlay: &WebviewWindow,
    emitter: &TauriEventEmitter,
    rx: &mpsc::Receiver<Frame>,
) {
    use std::sync::atomic::Ordering;
    let wait = |what: &str, condition: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !condition() {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "Timed out: {what}"
            );
            thread::sleep(Duration::from_millis(15));
        }
    };
    let state = || tauri::async_runtime::block_on(ipc::get_overlay_state(overlay.clone())).unwrap();
    // Simulate a take completed before first navigation. Even after the
    // webview subscribes it may acknowledge earlier stages out of order.
    for end in ["handoff", "fade", "cancel", "restart"] {
        HOLD_FIRST_PAINT.store(true, Ordering::Release);
        emitter.emit("overlay:state", json!({"state":"Recording","look":"bars"}));
        wait("native recording", &|| startup_visible(overlay));
        check_partial(overlay, emitter, Header);
        let mut stale = state().unwrap()["recordingGeneration"].as_u64().unwrap() as u32;
        for payload in [
            json!({"state":"Processing","processingStage":"processing","processingLabel":"Retrying..."}),
            json!({"state":"Processing","processingStage":"transcribing"}),
            json!({"state":"CleaningUp"}),
        ] {
            emitter.emit("overlay:state", payload.clone());
            wait("native stage", &|| {
                state().is_some_and(|v| {
                    v["state"] == payload["state"]
                        && v["processingStage"] == payload["processingStage"]
                        && v["paintGeneration"].is_number()
                })
            });
            ipc::overlay_painted(overlay.clone(), stale).unwrap();
            emitter.emit("dictation:preview", json!({"text":"late words"}));
            wait("preview cleared", &|| native_preview(overlay).is_none());
            let start = startup_frame(overlay).expect("Lost the native finish at Stop");
            wait("native animation advancing", &|| {
                startup_frame(overlay).is_some_and(|v| v != start)
            });
            let snap = state().unwrap();
            let feedback = &snap["startup"]["feedback"];
            assert!(snap["startup"]["preview"].is_null());
            assert!(feedback["elapsed"].as_f64().unwrap() > 0.);
            if payload["processingStage"] == "transcribing" {
                assert_eq!(feedback["fromLabel"], "Retrying...");
                assert!(feedback["workRate"].as_f64().unwrap() > 1.);
            } else if payload["state"] == "CleaningUp" {
                assert_eq!(feedback["fromLabel"], "Transcribing...");
            }
            assert!(!overlay.is_focused().unwrap() && !main.is_visible().unwrap());
            stale = snap["paintGeneration"].as_u64().unwrap() as u32;
            if end == "cancel" {
                break;
            }
        }
        match end {
            "handoff" => {
                HOLD_FIRST_PAINT.store(false, Ordering::Release);
                wait("canvas receives cleanup", &|| !startup_visible(overlay));
                let shown = frame(overlay, rx);
                assert_eq!(shown.stage, "CleaningUp");
                assert!(
                    shown.painted > 0 && shown.fits && !shown.preview,
                    "{shown:?}"
                );
                emitter.emit("overlay:state", json!({"state":"Hidden"}));
            }
            "cancel" => {
                emitter.emit("overlay:state", json!({"state":"MomentCanceled"}));
                emitter.emit("overlay:state", json!({"state":"Hidden"}));
                thread::sleep(Duration::from_millis(250));
                assert!(startup_visible(overlay));
                assert_eq!(state().unwrap()["state"], "MomentCanceled");
            }
            _ => {
                emitter.emit("overlay:state", json!({"state":"Hidden"}));
                thread::sleep(Duration::from_millis(85));
                assert!(startup_visible(overlay), "Native fade disappeared early");
                if end == "restart" {
                    emitter.emit(
                        "overlay:state",
                        json!({"state":"Recording","look":"ribbon"}),
                    );
                    thread::sleep(Duration::from_millis(280));
                    assert!(startup_visible(overlay) && native_preview(overlay).is_none());
                    assert_eq!(state().unwrap()["state"], "Recording");
                    let next = frame(overlay, rx);
                    assert_eq!(next.stage, "Recording");
                    assert!(
                        !next.preview,
                        "A previous take leaked into the canvas: {next:?}"
                    );
                    emitter.emit("overlay:state", json!({"state":"Hidden"}));
                }
            }
        }
        wait("native surface and window dismissed", &|| {
            !startup_visible(overlay) && !overlay.is_visible().unwrap()
        });
        assert!(state().is_none());
        HOLD_FIRST_PAINT.store(false, Ordering::Release);
        eprintln!("Native finish passed: {end}");
    }
}

fn exercise(main: WebviewWindow, emitter: TauriEventEmitter, rx: mpsc::Receiver<Frame>) {
    let overlay = main.app_handle().get_webview_window("overlay").unwrap();
    let wait = |ms| thread::sleep(Duration::from_millis(ms));
    assert!(!overlay.is_visible().unwrap());
    for tray in [false, true] {
        if tray {
            main.unminimize().unwrap();
            main.hide().unwrap();
        } else {
            main.minimize().unwrap();
        }
        wait(300);
        let start = Instant::now();
        emitter.emit(
            "overlay:state",
            json!({"state":"Recording","look":if tray {"bars"} else {"glow"}}),
        );
        if !tray {
            while !startup_visible(&overlay) {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "No startup waveform"
                );
                wait(10);
            }
            eprintln!(
                "Native waveform visible without activation after {:?}",
                start.elapsed()
            );
            assert!(main.is_minimized().unwrap() && !overlay.is_focused().unwrap());
            for level in [0.05, 0.95, 0.15] {
                emitter.emit("audio:level", json!({"source":"mic","level":level}));
                wait(55);
            }
            check_partial(&overlay, &emitter, Header);
            // The first event during navigation may be a hands-free update,
            // received before the pending state query completes.
            let (tx, update) = mpsc::channel();
            let subscription = main.app_handle().listen("overlay:state", move |event| {
                let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
                if payload["handsFree"] == true {
                    let _ = tx.send(payload["startup"]["preview"]["tail"] == "latest words");
                }
            });
            emitter.emit(
                "overlay:state",
                json!({"state":"Recording", "handsFree":true}),
            );
            assert!(update.recv_timeout(Duration::from_secs(2)).unwrap());
            main.app_handle().unlisten(subscription);
            let snapshot = main.state::<Arc<openwhisper_app_lib::overlay::OverlaySnapshot>>();
            let state = snapshot.read().unwrap();
            assert!(
                state["startup"]["history"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v.as_f64().unwrap() > 0.8)
            );
            assert_eq!(state["startup"]["preview"]["tail"], "latest words");
            let generation = state["recordingGeneration"].as_u64().unwrap() as u32;
            ipc::overlay_painted(overlay.clone(), generation.wrapping_sub(1)).unwrap();
            assert!(
                startup_visible(&overlay),
                "A stale acknowledgement hid the new waveform"
            );
            HOLD_FIRST_PAINT.store(false, std::sync::atomic::Ordering::Release);
        }
        // A new WebView2 profile can spend several seconds navigating from
        // about:blank before JS or IPC is available. Bound that separately
        // (30s for first navigation). Still send Recording *before* loading.
        let mut current = frame(&overlay, &rx);
        let responsive = Instant::now();
        eprintln!(
            "First WebView2 reply, tray={tray}, {:?}, {}",
            start.elapsed(),
            current.diagnostics
        );
        let paint_start = if tray { start } else { responsive };
        let first = loop {
            assert!(
                paint_start.elapsed() < Duration::from_secs(6),
                "missing waveform, tray={tray}, {} (fits={})",
                current.diagnostics,
                current.fits
            );
            if current.painted > 0 {
                break current;
            }
            wait(60);
            current = frame(&overlay, &rx);
        };
        eprintln!(
            "Waveform visible, tray={tray}, {:?} after recording, {:?} after first reply, {}",
            start.elapsed(),
            responsive.elapsed(),
            first.diagnostics
        );
        if tray {
            assert!(first.fits && !first.preview, "{first:?}");
        } else {
            let until = Instant::now() + Duration::from_secs(3);
            let mut shown = frame(&overlay, &rx);
            while !shown.newest_words || !shown.hands_free || !shown.fits {
                assert!(
                    Instant::now() < until,
                    "Lost words during handoff: {shown:?}"
                );
                wait(25);
                shown = frame(&overlay, &rx);
            }
            emitter.emit("dictation:preview", json!({"stable":"", "tail":""}));
            // Clearing text retains the hands-free row (27 px) until the
            // shortcut unlatches. The regular band alone is 80 px.
            for (hands_free, expected) in [(true, 107.), (false, 80.)] {
                if !hands_free {
                    emitter.emit(
                        "overlay:state",
                        json!({"state":"Recording", "handsFree":false}),
                    );
                }
                loop {
                    let shown = frame(&overlay, &rx);
                    let height = f64::from(overlay.inner_size().unwrap().height)
                        / overlay.scale_factor().unwrap();
                    if !shown.preview
                        && shown.hands_free == hands_free
                        && shown.fits
                        && (height - expected).abs() <= 1.0
                    {
                        break;
                    }
                    assert!(
                        Instant::now() < until,
                        "Expected {expected} after clearing words, got {height}: {shown:?}"
                    );
                    wait(25);
                }
            }
        }
        assert_eq!(first.look, if tray { "bars" } else { "deep_sea_glow" });
        let until = Instant::now() + Duration::from_secs(2);
        while startup_visible(&overlay) {
            assert!(
                Instant::now() < until,
                "Native waveform stayed on top of canvas"
            );
            wait(30);
        }
        assert!(if tray {
            !main.is_visible().unwrap()
        } else {
            main.is_minimized().unwrap()
        });
        assert!(overlay.is_visible().unwrap());
        assert!(!overlay.is_focused().unwrap());
        for level in [0.1, 0.9, 0.2, 0.6, 0.05, 0.8] {
            emitter.emit("audio:level", json!({"source":"mic","level":level}));
            wait(55);
        }
        let next = frame(&overlay, &rx);
        assert!(
            next.fits && next.painted > 0 && next.painted != first.painted,
            "{next:?}"
        );
        let original = overlay.inner_size().unwrap();
        emitter.emit(
            "dictation:preview",
            json!({"stable":"Testing live speech. ".repeat(14),"tail":"End"}),
        );
        let start = Instant::now();
        loop {
            wait(80);
            let live = frame(&overlay, &rx);
            if live.preview
                && live.live_dot
                && live.fits
                && live.painted > 0
                && overlay.inner_size().unwrap().height > original.height
            {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "preview missing or clipped, tray={tray}, {live:?}"
            );
        }
        assert!(!overlay.is_focused().unwrap());
        // An idle shortcut gets a moment, but switching language while
        // listening must leave the recording and live words in place.
        emitter.emit(
            "overlay:state",
            json!({"state":"MomentLanguage","languageCode":"en"}),
        );
        emitter.emit(
            "overlay:state",
            json!({"state":"MomentDisabled","noticeText":"Disabled"}),
        );
        wait(100);
        let listening = frame(&overlay, &rx);
        assert_eq!(listening.stage, "Recording");
        assert!(listening.preview && listening.live_dot);
        emitter.emit("overlay:state", json!({"state":"Hidden"}));
        wait(200);
        assert!(!overlay.is_visible().unwrap());
    }

    check_native_finish(&main, &overlay, &emitter, &rx);
    check_startup_looks(&main, &overlay, &emitter);

    // The entire pill must fade, and an old fade timer must never close
    // the next recording. Check both plain and AI-assisted dictation.
    for cleanup in [false, true] {
        emitter.emit(
            "overlay:state",
            json!({"state":"Processing","processingStage":"processing"}),
        );
        wait(110);
        emitter.emit(
            "overlay:state",
            json!({"state":"Processing","processingStage":"transcribing"}),
        );
        if cleanup {
            emitter.emit(
                "overlay:state",
                json!({"state":"CleaningUp","cleaningLabel":"Rewriting..."}),
            );
        }
        wait(160);
        let stage = if cleanup { "CleaningUp" } else { "Processing" };
        let work = frame(&overlay, &rx);
        assert_eq!(work.stage, stage);
        assert!(
            work.opacity == 1. && work.painted > 0 && work.fits,
            "{work:?}"
        );
        emitter.emit("overlay:state", json!({"state":"Hidden"}));
        let start = Instant::now();
        loop {
            wait(25);
            let exiting = frame(&overlay, &rx);
            if exiting.opacity > 0. && exiting.opacity < 1. {
                assert_eq!(exiting.stage, stage);
                break;
            }
            assert!(
                start.elapsed() < Duration::from_millis(450),
                "Missing fade: {exiting:?}"
            );
        }
        if cleanup {
            emitter.emit(
                "overlay:state",
                json!({"state":"CommandMode","look":"aurora"}),
            );
        }
        wait(350);
        assert_eq!(overlay.is_visible().unwrap(), cleanup);
        if cleanup {
            let command = frame(&overlay, &rx);
            assert_eq!(command.stage, "CommandMode");
            assert!(
                command.opacity == 1. && command.painted > 0 && command.fits,
                "{command:?}"
            );
            emitter.emit("overlay:state", json!({"state":"Hidden"}));
        }
    }
    // Like the Qt language menu, only start a language notice when
    // nothing else is visible. Repeats restart the same popup.
    for stage in [
        "MomentLanguage",
        "MomentLanguage",
        "MomentEnabled",
        "MomentDisabled",
    ] {
        emitter.emit(
            "overlay:state",
            json!({"state":stage,"languageCode":"en","languageName":"English"}),
        );
        wait(260);
        let moment = frame(&overlay, &rx);
        assert_eq!(moment.stage, stage);
        assert!(moment.fits && moment.painted > 0 && !overlay.is_focused().unwrap());
    }
    emitter.emit(
        "overlay:state",
        json!({"state":"MomentLanguage","languageCode":"es","languageName":"Spanish"}),
    );
    wait(120);
    assert_eq!(frame(&overlay, &rx).stage, "MomentDisabled");
    wait(1280);
    assert!(!overlay.is_visible().unwrap());

    // The job returns to idle immediately after emitting a moment. The
    // cancellation still paints, expires and must not hide a new recording.
    for restart in [true, false] {
        emitter.emit(
            "overlay:state",
            json!({"state":"MomentCanceled","look":"bars"}),
        );
        emitter.emit("overlay:state", json!({"state":"Hidden","look":"bars"}));
        wait(320);
        assert!(overlay.is_visible().unwrap());
        assert!(frame(&overlay, &rx).painted > 0);
        if restart {
            emitter.emit("overlay:state", json!({"state":"Recording","look":"wave"}));
        }
        wait(1100);
        assert_eq!(overlay.is_visible().unwrap(), restart);
        assert!(!startup_visible(&overlay));
    }
    emitter.emit(
        "overlay:state",
        json!({"state":"Recording","look":"hidden"}),
    );
    emitter.emit(
        "overlay:state",
        json!({"state":"Recording","handsFree":true}),
    );
    wait(200);
    assert!(!overlay.is_visible().unwrap() && !startup_visible(&overlay));

    // A meeting shortcut can require approval while the main window is in the tray.
    // Only the consent prompt should restore it, never the waveform.
    emitter.emit("consent:request", json!({"kind":"remote_meeting_audio"}));
    let until = Instant::now();
    while !main.is_visible().unwrap() || main.is_minimized().unwrap() {
        assert!(
            until.elapsed() < Duration::from_secs(4),
            "approval prompt still hidden"
        );
        wait(40);
    }
    main.hide().unwrap();

    // The tray shortcut can create a new panel with the main window hidden.
    // Only the fake controller receives capture requests in this test.
    let app = main.app_handle();
    let ctrl = app.state::<Arc<AppController>>();
    let id = ctrl.start_walkthrough("Panel".into()).unwrap().id;
    let (tx, navigation) = mpsc::channel();
    app.listen("openwhisper://navigate", move |event| {
        let _ = tx.send(serde_json::from_str::<serde_json::Value>(event.payload()).unwrap());
    });
    emitter.emit(
        "walkthrough:panel",
        json!({"walkthroughId": id, "minimize": true}),
    );
    let start = Instant::now();
    let panel = loop {
        if let Some(panel) = app.get_webview_window("walkthrough")
            && panel.is_visible().unwrap()
        {
            break panel;
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "panel did not open"
        );
        wait(80);
    };
    assert!(!main.is_visible().unwrap());
    assert!(!panel.is_focused().unwrap());
    let start = Instant::now();
    loop {
        wait(100);
        panel
            .eval(
                r#"(() => {
            const buttons = Array.from(document.querySelectorAll('.ow-live-board footer button'));
            window.__TAURI_INTERNALS__.invoke('sample', { frame: {
                painted: buttons.length,
                fits: buttons.every(button => button.getBoundingClientRect().bottom < innerHeight),
                preview: !!document.querySelector('.ow-live-ticks i')
            }});
        })()"#,
            )
            .unwrap();
        if let Ok(measurement) = rx.recv_timeout(Duration::from_millis(500))
            && measurement.probe == 0
            && measurement.painted >= 5
            && measurement.fits
            && measurement.preview
        {
            break;
        }
        emitter.emit("audio:level", json!({"source":"mic","level":0.75}));
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "missing walkthrough controls or meter"
        );
    }
    emitter.emit(
        "walkthrough:updated",
        json!({"walkthroughId":"unrelated","status":"ready"}),
    );
    wait(100);
    assert!(panel.is_visible().unwrap());
    exercise_snap(app, &id);
    exercise_drawing(app, &id, &rx);
    ctrl.stop_walkthrough(&id).unwrap();
    emitter.emit(
        "walkthrough:updated",
        json!({"walkthroughId":id,"status":"ready"}),
    );
    let start = Instant::now();
    while panel.is_visible().unwrap() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "panel still visible"
        );
        wait(40);
    }
    // The user was already in the tray before the session. Review is explicit.
    assert!(!main.is_visible().unwrap());
    assert!(navigation.recv_timeout(Duration::from_millis(100)).is_err());
}

// The controller has two small synthetic displays. This never reads the desktop.
fn exercise_snap(app: &tauri::AppHandle, id: &str) {
    use ow_core::WalkthroughSnapMode as Mode;
    use ow_walkthrough::snap_session::{Request, Source};
    let ctrl = app.state::<Arc<AppController>>();
    let request = |mode| {
        snap_windows::request(
            app,
            Request::new(Some(id.into()), Source::Panel, mode, None),
        )
    };
    let pickers = || {
        app.webview_windows()
            .into_values()
            .filter(|win| win.label().starts_with("snap-") && win.is_visible().unwrap_or(false))
            .collect::<Vec<_>>()
    };
    let count = || ctrl.get_walkthrough_detail(id).unwrap().shot_count;
    let wait_for = |message: &str, ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(12), "{message}");
            thread::sleep(Duration::from_millis(80));
        }
    };
    request(Mode::Window);
    wait_for("missing window crop", &|| count() == 1);
    let dimensions = |index: usize| {
        let detail = ctrl.get_walkthrough_detail(id).unwrap();
        let frame = ow_walkthrough::RgbaImage::load_png(std::path::Path::new(
            detail.shots[index].image_path.as_deref().unwrap(),
        ))
        .unwrap();
        (frame.width, frame.height)
    };
    assert_eq!(dimensions(0), (320, 180));
    let (tx, rx) = mpsc::channel();
    let listener = app.listen("snap:countdown", move |ev| {
        let payload: serde_json::Value = serde_json::from_str(ev.payload()).unwrap();
        if payload["seconds"] == 3 {
            let _ = tx.send(());
        }
    });
    request(Mode::Delayed);
    rx.recv_timeout(Duration::from_secs(3))
        .expect("countdown did not start");
    app.unlisten(listener);
    // Repeat the shortcut while counting down. No physical keys are injected.
    request(Mode::Delayed);
    wait_for("two frozen displays did not appear", &|| {
        pickers().len() == 2
    });
    assert_eq!(count(), 1);
    let second = pickers()
        .into_iter()
        .find(|w| w.label().ends_with("-1"))
        .unwrap();
    let size = second.inner_size().unwrap();
    second.set_focus().unwrap();
    second.eval(r#"Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('Whole screen')).click()"#).unwrap();
    thread::sleep(Duration::from_millis(200));
    request(Mode::Region);
    wait_for("second shortcut did not keep the selection", &|| {
        count() == 2 && pickers().is_empty()
    });
    assert_eq!(dimensions(1), (size.width, size.height));
    thread::sleep(Duration::from_millis(350));
    request(Mode::Screen);
    wait_for("whole screen capture missing", &|| count() == 3);
    assert!(matches!(dimensions(2), (620, 400) | (640, 400)));
    assert!(pickers().is_empty());
}

// Operate the real toolbar in WebView2. The two displays and all pixels
// come from snap_desktop, and synthetic events never leave the canvas.
fn exercise_drawing(app: &tauri::AppHandle, id: &str, rx: &mpsc::Receiver<Frame>) {
    use ow_walkthrough::snap::{REDACTION_COLOR, RgbaImage};
    use ow_walkthrough::snap_session::{Request, Source};
    let ctrl = app.state::<Arc<AppController>>();
    let wait_for = |message: &str, condition: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !condition() {
            assert!(start.elapsed() < Duration::from_secs(15), "{message}");
            thread::sleep(Duration::from_millis(85));
        }
    };
    let ink = |suffix: &str| {
        app.webview_windows().into_iter().find_map(|(name, w)| {
            (name.starts_with("ink-") && name.ends_with(suffix) && w.is_visible().unwrap_or(false))
                .then_some(w)
        })
    };
    let click = |bar: &WebviewWindow, label: &str| {
        bar.eval(format!(
            r#"document.querySelector('button[aria-label="{label}"]')?.click()"#
        ))
        .unwrap();
    };
    let drag = |canvas: &WebviewWindow| {
        canvas.eval(r#"(()=>{
            const svg=document.querySelector('.ink-surface > svg');
            svg.setPointerCapture=()=>{};
            for (const [type,x,y] of [['pointerdown',.25,.25],['pointermove',.4,.4],['pointerup',.5,.5]]) {
                svg.dispatchEvent(new PointerEvent(type,{bubbles:true,clientX:x*innerWidth,clientY:y*innerHeight,pointerId:1}));
            }
        })()"#).unwrap();
    };
    let count = || ctrl.get_walkthrough_detail(id).unwrap().shot_count;
    let before = count();
    // Register against the same fake matcher as the headless shortcut tests.
    ctrl.hotkey_runtime().sync_bindings(&ctrl);
    live_windows::open(app, id, false);
    wait_for("live toolbar did not open", &|| ink("-bar").is_some());
    let bar = ink("-bar").unwrap();
    assert!(!bar.is_focused().unwrap());
    let (tx, countdown) = mpsc::channel();
    let listener = app.listen("snap:countdown", move |ev| {
        let payload: serde_json::Value = serde_json::from_str(ev.payload()).unwrap();
        let _ = tx.send(payload["seconds"].as_u64().unwrap());
    });
    snap_windows::request(
        app,
        Request::new(
            Some(id.to_string()),
            Source::Panel,
            ow_core::WalkthroughSnapMode::Region,
            Some(ow_core::WalkthroughSnapMode::Delayed),
        ),
    );
    for second in [3, 2, 0] {
        if second == 0 {
            live_windows::cancel_countdown(app, id);
        }
        assert_eq!(
            countdown.recv_timeout(Duration::from_secs(3)).unwrap(),
            second
        );
    }
    app.unlisten(listener);
    assert_eq!(count(), before);
    click(&bar, "Redact");
    wait_for("missing live canvases", &|| {
        ink("-0").is_some() && ink("-1").is_some()
    });
    let second = ink("-1").unwrap();
    let expected_width = if second.outer_position().unwrap().x == 700 {
        640
    } else {
        620
    };
    second.set_focus().unwrap();
    thread::sleep(Duration::from_millis(250));
    drag(&second);
    wait_for("live redaction was not retained", &|| {
        live_windows::get_live_drawing(second.clone())
            .ok()
            .and_then(|s| serde_json::to_value(s).ok())
            .is_some_and(|s| s["canvas"]["marks"][0]["tool"] == "redact")
    });
    assert_eq!(count(), before);
    second
        .eval(
            r#"window.__TAURI_INTERNALS__.invoke('sample', {frame: {
        painted: 0, fits: false, preview: matchMedia('(prefers-reduced-motion: reduce)').matches
    }})"#,
        )
        .unwrap();
    let reduced = rx.recv_timeout(Duration::from_secs(3)).unwrap().preview;
    let desktop = app.state::<Arc<ow_platform::capture::FakeScreenCapture>>();
    let grabs = desktop.grab_history().len();
    click(&bar, "Snap");
    wait_for("live capture not attached", &|| count() == before + 1);
    let detail = ctrl.get_walkthrough_detail(id).unwrap();
    let path = detail.shots.last().unwrap().image_path.as_deref().unwrap();
    let shot = RgbaImage::load_png(std::path::Path::new(path)).unwrap();
    assert_eq!((shot.width, shot.height), (expected_width, 400));
    assert_eq!(shot.get_pixel(200, 130), Some(REDACTION_COLOR));
    assert_ne!(shot.get_pixel(120, 85), Some(REDACTION_COLOR));
    // The fake controller records events in memory. Deliver the same UI
    // update the production emitter publishes when the shot is attached.
    app.emit(
        "walkthrough:updated",
        json!({"walkthroughId":id,"status":"capturing","shotCount":count()}),
    )
    .unwrap();
    let view = |w: &WebviewWindow| {
        serde_json::to_value(live_windows::get_live_drawing(w.clone()).unwrap()).unwrap()
    };
    if !reduced {
        wait_for("missing thumbnail flight", &|| {
            view(&second)["flight"]["durationMs"] == 680
        });
        let flight = view(&second)["flight"].clone();
        assert_eq!(flight["source"]["width"], expected_width);
        assert!(flight["target"]["width"].as_i64().unwrap() > 0);
        assert!(!second.is_focused().unwrap());
        second
            .eval(
                r#"(() => {
            let first;
            const step = () => {
                const image = document.querySelector('.ink-flight');
                if (image?.naturalWidth && !image.hidden) {
                    const w = image.getBoundingClientRect().width;
                    if (first && w < first) {
                        window.__TAURI_INTERNALS__.invoke('sample', {frame: {
                            painted: image.naturalWidth, fits: image.offsetWidth <= 540,
                            preview: getComputedStyle(image).pointerEvents === 'none'
                        }});
                        return;
                    }
                    first = w;
                }
                requestAnimationFrame(step);
            };
            step();
        })()"#,
            )
            .unwrap();
        let image = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("animated thumbnail");
        assert!(
            image.preview && image.fits && (1..=540).contains(&image.painted),
            "{image:?}"
        );
    }
    wait_for("temporary marks not cleared", &|| ink("-1").is_none());
    assert_eq!(desktop.grab_history().len(), grabs + 1);
    let owner = bar.label().strip_suffix("bar").unwrap();
    assert_eq!(view(&bar)["shortcuts"], json!([true, true]));
    live_windows::shortcut(app, owner, "keep_marks");
    assert_eq!(view(&bar)["keep"], true);
    click(&bar, "Redact");
    wait_for("redaction canvas not restored", &|| ink("-1").is_some());
    bar.eval(r#"Array.from(document.querySelectorAll('button')).find(b=>b.textContent==='Pixelate')?.click()"#).unwrap();
    wait_for("redaction style not shared", &|| {
        view(&second)["redactStyle"] == "pixelate"
    });
    second.set_focus().unwrap();
    thread::sleep(Duration::from_millis(200));
    let grabs = desktop.grab_history().len();
    drag(&second);
    wait_for("live redaction did not request preview", &|| {
        desktop.grab_history().len() > grabs
    });
    wait_for("no pinned mark", &|| {
        view(&second)["canvas"]["marks"][0]["pinned"] == true
    });
    click(&bar, "Snap");
    wait_for("pixelated capture not saved", &|| count() == before + 2);
    let detail = ctrl.get_walkthrough_detail(id).unwrap();
    let path = detail.shots.last().unwrap().image_path.as_deref().unwrap();
    let shot = RgbaImage::load_png(std::path::Path::new(path)).unwrap();
    let y = 140;
    let changes = (181..270)
        .filter(|&x| shot.get_pixel(x, y) != shot.get_pixel(x - 1, y))
        .count();
    assert!(
        (5..=8).contains(&changes),
        "expected a pixelated strip: {changes}"
    );
    assert!(ink("-1").is_some());
    wait_for("still capturing", &|| view(&bar)["busy"] == false);
    live_windows::shortcut(app, owner, "clear");
    wait_for("Clear did not release the pinned canvas", &|| {
        ink("-1").is_none()
    });
    live_windows::shortcut(app, owner, "keep_marks");
    assert_eq!(view(&bar)["keep"], false);
    live_windows::lifecycle(app, id, "paused");
    wait_for("drawing controls remained during pause", &|| {
        ink("-bar").is_none()
    });
    live_windows::lifecycle(app, id, "capturing");
    wait_for("toolbar did not resume", &|| ink("-bar").is_some());
    // Disconnect the display that holds the toolbar. The next toolbar must
    // target the surviving display, and reject events from the old owner.
    use ow_platform::capture::ScreenCapturePort;
    let mut monitors = desktop.list_monitors().unwrap();
    let old_x = bar.outer_position().unwrap().x;
    monitors.retain(|m| !m.bounds.contains_point(old_x, 120));
    assert_eq!(monitors.len(), 1);
    let x = monitors[0].bounds.x;
    desktop.set_monitors(monitors);
    wait_for("toolbar did not move to surviving display", &|| {
        ink("-bar")
            .is_some_and(|w| w.label() != bar.label() && w.outer_position().unwrap().x == x + 8)
    });
    let next = ink("-bar").unwrap();
    live_windows::shortcut(app, owner, "keep_marks");
    assert_eq!(view(&next)["keep"], false);
    assert!(live_windows::get_live_drawing(bar.clone()).is_err());
    live_windows::finish(app, id);
    wait_for("drawing controls not closed", &|| ink("-bar").is_none());

    live_windows::open(app, id, true);
    wait_for("auto toolbar did not open", &|| ink("-bar").is_some());
    snap_windows::request(
        app,
        Request::new(
            Some(id.to_string()),
            Source::Panel,
            ow_core::WalkthroughSnapMode::Region,
            None,
        ),
    );
    wait_for("Draw did not arm the pen", &|| ink("-0").is_some());
    thread::sleep(Duration::from_millis(150));
    drag(&ink("-0").unwrap());
    wait_for("Auto Mode did not keep the drawing", &|| {
        count() == before + 3
    });
    live_windows::finish(app, id);
    wait_for("canvases left open after Done", &|| {
        app.webview_windows()
            .keys()
            .all(|label| !label.starts_with("ink-"))
    });
}

fn snap_desktop() -> ow_platform::capture::FakeScreenCapture {
    use ow_platform::capture::{CaptureRect, FakeScreenCapture, MonitorInfo, WindowInfo};
    let mut monitors = vec![];
    let mut windows = vec![];
    for (i, x, width) in [(1, 40, 620), (2, 700, 640)] {
        let bounds = CaptureRect::new(x, 100, width, 400);
        monitors.push(MonitorInfo {
            id: i.to_string(),
            name: format!("Display {i}"),
            bounds,
            work_area: bounds,
            scale_factor: 1.,
            refresh_hz: 60.,
            is_primary: i == 1,
        });
        windows.push(WindowInfo {
            handle: i,
            title: format!("Test {i}"),
            bounds: CaptureRect::new(x + 32, 140, 320, 180),
            is_visible: true,
            is_cloaked: false,
            is_minimized: false,
        });
    }
    FakeScreenCapture::with_layout(monitors, windows)
}

#[test]
#[ignore = "interactive"]
fn waveform_animates_without_activating_while_minimized_and_hidden() {
    assert!(
        !tauri::is_dev(),
        "build ui and enable tauri/custom-protocol"
    );
    let mut startup = ow_platform::diagnostics::StartupProfiler::default();
    let mut context = tauri::generate_context!();
    let window = &mut context.config_mut().app.windows[0];
    window.title = "RustyWhisper waveform test".into();
    window.focus = false;
    let (tx, rx) = mpsc::channel::<Frame>();
    let test = common::build_harness(vec![]);
    test.controller
        .update_settings(UiAppSettingsPatch {
            overlay_look: Some("glow".to_owned()),
            ..Default::default()
        })
        .unwrap();
    let log_dir = test.controller.paths().log_dir.clone();
    let diagnostics = ow_platform::diagnostics::Diagnostics::start(log_dir.clone());
    let desktop = Arc::new(snap_desktop());
    let app = tauri::Builder::default()
        .manage(Arc::clone(&desktop))
        .any_thread()
        .manage(tx)
        .manage(Arc::new(test.controller.with_screen_capture(desktop)))
        .invoke_handler(tauri::generate_handler![
            sample,
            live_windows::get_live_drawing,
            live_windows::flight::walkthrough_flight_target,
            live_windows::live_redaction_backdrop,
            live_windows::live_drawing_action,
            snap_windows::get_snap_frame,
            snap_windows::choose_snap_screen,
            snap_windows::snap_ready,
            snap_windows::close_snap,
            ipc::get_settings,
            ipc::get_core_settings,
            ipc::get_walkthrough_detail,
            ipc::list_walkthroughs,
            ipc::get_overlay_state,
            overlay_painted,
            ipc::resize_overlay
        ])
        .setup(move |app| {
            windows::measure_main_window(app.handle(), &mut startup, &diagnostics);
            let emitter = TauriEventEmitter::new(app.handle().clone());
            windows::prepare_overlay(app.handle())?;
            let main = app.get_webview_window("main").unwrap();
            let handle = app.handle().clone();
            thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    exercise(main, emitter, rx)
                }));
                handle.exit(i32::from(result.is_err()));
            });
            Ok(())
        })
        .build(context)
        .unwrap();
    assert_eq!(app.run_return(|_, _| {}), 0);
    let metrics = ow_platform::diagnostics::read_bounded_json(
        &log_dir.join(ow_platform::diagnostics::METRICS_NAME),
    )
    .unwrap();
    let samples = metrics["startup_to_window_s"].as_array().unwrap();
    assert_eq!(samples.len(), 1);
    let seconds = samples[0].as_f64().unwrap();
    assert!(seconds > 0.);
    eprintln!("Test shell native window visible after {seconds:.3} s");
}
