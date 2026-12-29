//! Move the saved thumbnail from the capture area to the recording panel.
//! Use the existing click-through desktop canvases on the affected displays.
use super::{Session, refresh, state};
use crate::controller::UiWalkthroughDetail;
use ow_walkthrough::snap::Rect;
use serde::Serialize;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

const DURATION_MS: u64 = 680;

pub(super) struct Flight {
    shot_id: String,
    source: Rect,
    target: Option<Rect>,
    image: String,
    started: Option<Instant>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub(super) struct Animation {
    shot_id: String,
    image: String,
    source: Rect,
    target: Rect,
    elapsed_ms: u64,
    duration_ms: u64,
}

impl Flight {
    pub(super) fn crosses(&self, display: Rect) -> bool {
        let Some(target) = self.target else {
            return false;
        };
        let span = self.source.union(target);
        let path = Rect::new(
            span.x - 64,
            span.y - 128,
            span.width + 128,
            span.height + 192,
        );
        !display.intersect(path).is_empty()
    }

    pub(super) fn animation(&self, display: Rect) -> Option<Animation> {
        let start = self.started?;
        if !self.crosses(display) {
            return None;
        }
        let local = |r: Rect| Rect::new(r.x - display.x, r.y - display.y, r.width, r.height);
        Some(Animation {
            shot_id: self.shot_id.clone(),
            image: self.image.clone(),
            source: local(self.source),
            target: local(self.target?),
            elapsed_ms: start.elapsed().as_millis() as u64,
            duration_ms: DURATION_MS,
        })
    }
}

/// Called after a successful save, never on cancel or standalone clipboard
/// capture. The panel supplies its target once it has laid out the new card.
pub(crate) fn offer(app: &AppHandle, source: Rect, mut detail: UiWalkthroughDetail) {
    let Some(panel) = app
        .get_webview_window("walkthrough")
        .filter(|w| w.is_visible().unwrap_or(false))
    else {
        return;
    };
    let Some(shot) = detail.shots.pop() else {
        return;
    };
    let Some(image) = shot.image_data_url else {
        return;
    };
    let shot_id = shot.id;
    let accepted = state(app, |s| {
        let Some(s) = s.as_mut().filter(|s| s.active() && s.id == detail.id) else {
            return false;
        };
        s.flight = Some(Flight {
            shot_id: shot_id.clone(),
            source,
            target: None,
            image,
            started: None,
        });
        true
    });
    if !accepted {
        return;
    }
    let _ = panel.emit_to(
        "walkthrough",
        "walkthrough:shot-kept",
        serde_json::json!({"id":detail.id,"shotId":shot_id}),
    );
    // Abandon a pending flight when the panel is hidden or motion is disabled.
    expire(app.clone(), shot_id, Duration::from_secs(3), false);
}

fn expire(app: AppHandle, shot_id: String, after: Duration, started: bool) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(after).await;
        if state(&app, |s| {
            s.as_mut()
                .and_then(|s| {
                    s.flight
                        .take_if(|f| f.shot_id == shot_id && f.started.is_some() == started)
                })
                .is_some()
        }) {
            refresh(&app);
        }
    });
}

#[tauri::command]
pub async fn walkthrough_flight_target(
    window: WebviewWindow,
    shot_id: String,
    target: Rect,
    viewport: Rect,
) -> Result<(), String> {
    if window.label() != "walkthrough"
        || !window.is_visible().unwrap_or(false)
        || viewport.is_empty()
    {
        return Ok(());
    }
    let size = window.inner_size().map_err(|e| e.to_string())?;
    let pos = window.inner_position().map_err(|e| e.to_string())?;
    let sx = f64::from(size.width) / f64::from(viewport.width);
    let sy = f64::from(size.height) / f64::from(viewport.height);
    let scale = |n: i32, s: f64| (f64::from(n) * s).round() as i32;
    if target.is_empty()
        || target.width > viewport.width
        || target.height > viewport.height
        || target.x.abs_diff(0) > viewport.width as u32
        || target.y.abs_diff(0) > viewport.height as u32
    {
        return Ok(());
    }
    let dest = Rect::new(
        pos.x + scale(target.x, sx),
        pos.y + scale(target.y, sy),
        scale(target.width, sx),
        scale(target.height, sy),
    );
    let app = window.app_handle();
    if state(app, |s| {
        let Some(f) = s
            .as_mut()
            .filter(|s| s.active())
            .and_then(|s| s.flight.as_mut())
            .filter(|f| f.shot_id == shot_id && f.target.is_none())
        else {
            return false;
        };
        f.target = Some(dest);
        true
    }) {
        refresh(app);
    }
    Ok(())
}

/// Wait for all affected canvases to finish loading before starting their
/// shared clock. Hidden monitors need no webview and no animation frames.
pub(super) fn update(app: &AppHandle, s: &mut Session) {
    if !s.active() || s.board.busy {
        s.flight = None;
        return;
    }
    let Some(f) = s
        .flight
        .as_mut()
        .filter(|f| f.target.is_some() && f.started.is_none())
    else {
        return;
    };
    for (i, d) in s.board.displays.iter().enumerate() {
        if f.crosses(d.bounds) && !s.loaded.contains(&format!("{}{i}", s.prefix)) {
            return;
        }
    }
    f.started = Some(Instant::now());
    expire(
        app.clone(),
        f.shot_id.clone(),
        Duration::from_millis(DURATION_MS),
        true,
    );
}
