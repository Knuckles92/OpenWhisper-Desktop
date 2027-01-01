//! Desktop timers for clipboard staging and restoration. The platform
//! implementation checks the sequence number and the individual paste lease.
use super::{ActiveDictation, AppController, ControllerError, ControllerResult};
use ow_platform::clipboard::{ClipboardLease, ClipboardPrefetch, RestoreOutcome};
use ow_platform::context_capture::allows_nearby_text;
use ow_platform::focus::{TextContext, join_with_context};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::oneshot;

impl AppController {
    /// True only for nonempty text sent to the target. A failed shortcut
    /// can leave a successful manual clipboard fallback behind.
    pub(super) fn paste_dictation(
        &self,
        active: &mut ActiveDictation,
        final_text: &str,
        html: Option<&str>,
        before_ai: Option<String>,
        requested_at: Instant,
        result_at: Instant,
    ) -> ControllerResult<bool> {
        let prefs = self.core_settings_snapshot().paste;
        let cursor = active
            .focus
            .as_ref()
            .filter(|f| allows_nearby_text(f, &prefs))
            .and_then(TextContext::from_snapshot)
            .filter(|text| text.caret_known);
        let delivered = join_with_context(final_text, cursor.as_ref());
        let delivered_html = html.map(|fragment| {
            ow_platform::focus::join_html_with_context(fragment, final_text, cursor.as_ref())
        });
        let outcome = self
            .dictation
            .auto_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_dictation(
                &delivered,
                delivered_html.as_deref(),
                active.paste_target.as_ref(),
                active.prefetch.take().and_then(|mut rx| rx.try_recv().ok()),
            )
            .map_err(ControllerError::Delivery)?;
        if let (Some(lease), Some(delay)) = (outcome.clipboard_lease, outcome.restore_delay) {
            self.schedule_clipboard_restore(lease, delay);
        }
        if let Some(timing) = outcome.timing {
            self.diagnostics.record(&[
                (
                    "stop_to_paste_s",
                    (timing.sent_at - requested_at).as_secs_f64(),
                ),
                (
                    "result_to_paste_s",
                    (timing.sent_at - result_at).as_secs_f64(),
                ),
                ("clipboard_stage_s", timing.staged_in.as_secs_f64()),
            ]);
        }
        if outcome.pasted
            && cursor.is_some()
            && !active.command_mode
            && let Some(focus) = active.focus.as_ref()
        {
            self.schedule_correction_check(focus, delivered, before_ai);
        }
        if !outcome.pasted && !outcome.delivered_text.is_empty() {
            let shortcut = if cfg!(target_os = "macos") {
                "Cmd+V"
            } else {
                "Ctrl+V"
            };
            self.emit_ui_event("toast", json!({"message":format!("Auto-paste failed. Copied. Press {shortcut}."), "tone":"warning"}));
        } else if outcome.snapshot_failed {
            self.emit_ui_event("toast", json!({"message":"Pasted. The previous clipboard could not be saved.", "tone":"warning"}));
        }
        Ok(outcome.pasted && !outcome.delivered_text.trim().is_empty())
    }

    pub(super) fn prefetch_clipboard(&self) -> oneshot::Receiver<ClipboardPrefetch> {
        let (tx, rx) = oneshot::channel();
        let engine = Arc::downgrade(&self.dictation.auto_paste);
        crate::runtime::spawn(async move {
            tokio::time::sleep(ClipboardPrefetch::DELAY).await;
            if tx.is_closed() {
                return;
            }
            let _ = tokio::task::spawn_blocking(move || {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let port = {
                    let Ok(paste) = engine.try_lock() else { return };
                    if !paste.config().restore_clipboard
                        || paste.clipboard().pending_lease().is_some()
                    {
                        return;
                    }
                    paste.clipboard().port().clone()
                };
                // No clipboard mutex or controller lock is held during the OS read.
                if !tx.is_closed()
                    && let Some(snapshot) = ClipboardPrefetch::capture(&port)
                {
                    let _ = tx.send(snapshot);
                }
            })
            .await;
        });
        rx
    }

    pub(super) fn schedule_clipboard_restore(&self, lease: ClipboardLease, delay: Duration) {
        let engine = Arc::downgrade(&self.dictation.auto_paste);
        let events = self.event_emitter.clone();
        crate::runtime::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = tokio::task::spawn_blocking(move || {
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                let outcome = engine
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .complete_restore(&lease);
                if let RestoreOutcome::Failed(reason) = outcome {
                    events.emit("toast", serde_json::json!({
                        "message": format!("Could not restore the previous clipboard: {reason}"),
                        "tone":"warning"
                    }));
                }
            })
            .await;
        });
    }
}
