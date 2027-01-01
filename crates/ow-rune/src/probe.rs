//! TEMPORARY: times the walkthrough windows with a drawing region. Removed before merging.
use crate::live_ink::{InkSession, LiveInk};
use crate::state::AppState;
use ow_walkthrough::live::{Action, Display, Tool};
use ow_walkthrough::snap::{PointF, Rect};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

pub fn start(handle: rune::AppHandle<AppState>) {
    let Ok(mode) = std::env::var("OW_PROBE") else { return };
    let secs: u64 = std::env::var("OW_PROBE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(4));
        let h = handle.clone();
        h.hide();
        let m = mode.clone();
        handle.update(move |s, tx| {
            let mut all = rune::displays();
            // Keep off the main monitor when there is another one.
            all.sort_by_key(|d| d.primary);
            let d = &all[0];
            let (x, y) = d.position;
            let (w, h) = d.size;
            eprintln!("PROBE mode={m} display={x},{y} {w}x{h} scale={} primary={}", d.scale, d.primary);
            let prefs = ow_core::WalkthroughSettings::default();
            let live = Arc::new(LiveInk::new("probe".into(), vec![Display {
                name: "probe".into(), bounds: Rect::new(x, y, w as i32, h as i32),
                scale: d.scale, targets: vec![],
            }], false, prefs, Weak::new()));
            let (pw, ph) = (f64::from(w) / d.scale, f64::from(h) / d.scale);
            let mut act = |a| live.board().apply(Some(0), a, 0).unwrap();
            if m.contains("region") {
                act(Action::Tool { tool: Tool::Region });
                act(Action::Draw { tool: Tool::Region, points: vec![PointF::new(pw * 0.2, ph * 0.2), PointF::new(pw * 0.7, ph * 0.7)], text: String::new(), pinned: false });
            }
            if m.contains("mark") {
                act(Action::Tool { tool: Tool::Arrow });
                act(Action::Draw { tool: Tool::Arrow, points: vec![PointF::new(pw * 0.3, ph * 0.3), PointF::new(pw * 0.5, ph * 0.5)], text: String::new(), pinned: true });
                act(Action::Drop);
            }
            crate::windows::ink::begin(s, live, tx);
            s.walkthrough_recording = true;
            s.active_walkthrough = Some(Default::default());
            // The side panel always opens on the main monitor, so it is left out.
            let _ = InkSession::armed;
        });
        std::thread::sleep(Duration::from_secs(3));
        eprintln!("PROBE begin");
        let from = Instant::now();
        let mut i = 0u32;
        while from.elapsed() < Duration::from_secs(secs) {
            let level = f64::from(i % 20) / 20.0;
            handle.update_if(move |s, tx| {
                crate::bridge::probe_event(s, "audio:level", &serde_json::json!({"level": level, "source": "mic"}), tx)
            });
            i += 1;
            std::thread::sleep(Duration::from_millis(33));
        }
        eprintln!("PROBE end");
        std::process::exit(0);
    });
}
