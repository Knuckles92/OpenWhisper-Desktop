//! Desktop dispatch for Paste latest walkthrough and Agent mode at finish.
use super::{AppController, EventEmitter, UiWalkthroughDetail, WalkthroughCopyFormat};
use ow_platform::walkthrough_paste::{Destination, PDF_READ_DELAY};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Transient delivery information for the non-activating ready window. A newly
/// mounted window can read the latest status even if the paste already finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WalkthroughReady {
    pub id: String,
    pub version: u32,
    pub title: String,
    pub reference: Option<String>,
    pub shot_count: usize,
    pub duration_sec: u64,
    pub written_up: bool,
    pub copied: Option<bool>,
    pub export_format: String,
    pub paste_pending: bool,
    pub write_up_error: Option<String>,
    pub paste_status: Option<String>,
    // Match the native document locally without sending its path to the card.
    #[serde(skip)]
    pdf: PathBuf,
}

impl WalkthroughReady {
    /// Construct a preview card for headless UI verification scenes.
    #[must_use]
    pub fn preview_sample(
        id: String,
        title: String,
        reference: Option<String>,
        shot_count: usize,
        duration_sec: u64,
    ) -> Self {
        Self {
            id,
            version: 1,
            title,
            reference,
            shot_count,
            duration_sec,
            written_up: true,
            copied: Some(true),
            export_format: "pdf".into(),
            paste_pending: false,
            write_up_error: None,
            paste_status: None,
            pdf: PathBuf::new(),
        }
    }
}

fn report_paste(
    state: &Mutex<Option<WalkthroughReady>>,
    events: &dyn EventEmitter,
    pdf: &Path,
    message: &str,
    pending: bool,
) {
    let updated = {
        let mut state = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The shortcut can paste a different guide. A late result must neither
        // resurrect a dismissed card nor overwrite the next walkthrough.
        let Some(card) = state.as_mut().filter(|card| card.pdf == pdf) else {
            return;
        };
        card.paste_pending = pending;
        card.paste_status = Some(message.to_owned());
        card.clone()
    };
    events.emit("walkthrough:ready", json!(updated));
}

impl AppController {
    #[must_use]
    pub fn walkthrough_ready(&self) -> Option<WalkthroughReady> {
        self.walkthroughs
            .ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn dismiss_walkthrough_ready(&self, id: &str, version: u32) -> bool {
        let dismissed = self
            .walkthroughs
            .ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take_if(|card| card.id == id && card.version == version);
        let dismissed = dismissed.is_some();
        if dismissed {
            self.emit_ui_event("walkthrough:ready", serde_json::Value::Null);
        }
        dismissed
    }

    pub(super) fn present_walkthrough_ready(
        &self,
        detail: &UiWalkthroughDetail,
        written_up: bool,
        write_up_error: Option<String>,
        paste_pending: bool,
        paste_status: Option<String>,
    ) {
        let pdf_name = if written_up {
            ow_walkthrough::WRITE_UP_PDF_NAME
        } else {
            ow_walkthrough::PDF_NAME
        };
        let card = WalkthroughReady {
            id: detail.id.clone(),
            version: detail.active_writeup_version.unwrap_or(1),
            title: detail.title.clone(),
            reference: detail.reference.clone(),
            shot_count: detail.shot_count,
            duration_sec: detail.duration_sec,
            written_up,
            copied: detail.copied,
            export_format: detail.export_format.clone(),
            paste_pending,
            write_up_error,
            paste_status,
            pdf: self.walkthrough_folder(&detail.id).join(pdf_name),
        };
        *self
            .walkthroughs
            .ready
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(card.clone());
        self.emit_ui_event("walkthrough:ready", json!(card));
    }

    /// Called on a blocking worker so neither waiting for key-up nor opening
    /// the latest document can delay the global hotkey callback.
    pub(crate) fn paste_latest_walkthrough(&self) {
        let Some(destination) = self.walkthroughs.paste.begin() else {
            return;
        };
        if !destination.wait_for_shortcut_release() {
            self.walkthrough_paste_warning(
                "Walkthrough not pasted: the shortcut keys are still held",
            );
            return;
        }
        let result = {
            let _publish = self
                .walkthroughs
                .publish
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ow_walkthrough::library::latest_for_paste(&self.save_folders().captures)
        };
        match result {
            Ok(Some(guide)) => {
                let (_, prompt) = guide.clipboard(WalkthroughCopyFormat::AgentTask);
                self.send_walkthrough(destination, guide.pdf, prompt);
            }
            Ok(None) => self.walkthrough_paste_warning("No completed walkthrough to paste yet"),
            Err(err) => self
                .walkthrough_paste_warning(format!("Couldn't open the latest walkthrough. {err}")),
        }
    }

    pub(super) fn walkthrough_paste_warning(&self, message: impl Into<String>) {
        self.emit_ui_event("toast", json!({"tone":"warning","message": message.into()}));
    }

    pub(super) fn send_walkthrough(&self, destination: Destination, file: PathBuf, prompt: String) {
        let marker = *uuid::Uuid::new_v4().as_bytes();
        let ready = self.walkthroughs.ready.clone();
        let events = self.event_emitter.clone();
        let pending = match destination.paste_pdf(file.clone(), prompt, marker) {
            Ok(pending) => pending,
            Err(err) => {
                report_paste(&ready, events.as_ref(), &file, &err, false);
                self.walkthrough_paste_warning(err);
                return;
            }
        };
        let message = "Pasting PDF, then instructions…";
        report_paste(&ready, events.as_ref(), &file, message, true);
        self.emit_ui_event("toast", json!({"tone":"info","message":message}));
        let closed = self.root_cancel_flag.clone();
        crate::runtime::spawn(async move {
            tokio::time::sleep(PDF_READ_DELAY).await;
            let result = tokio::task::spawn_blocking(move || pending.paste()).await;
            if closed.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let (tone, message) = match result {
                Ok(Ok(())) => (
                    "success",
                    "PDF and instructions pasted. Review them before sending.".to_owned(),
                ),
                Ok(Err(err)) => ("warning", err),
                Err(_) => (
                    "warning",
                    "PDF paste sent. Couldn't paste instructions.".to_owned(),
                ),
            };
            report_paste(&ready, events.as_ref(), &file, &message, false);
            events.emit("toast", json!({"tone":tone,"message":message}));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::RecordingEventEmitter;

    #[test]
    fn paste_status_only_follows_the_matching_open_document() {
        let events = RecordingEventEmitter::new();
        let state = Mutex::new(Some(WalkthroughReady {
            id: "new".into(),
            version: 2,
            title: "New guide".into(),
            reference: None,
            shot_count: 2,
            duration_sec: 15,
            written_up: true,
            copied: Some(true),
            export_format: "agent_task".into(),
            paste_pending: true,
            write_up_error: None,
            paste_status: None,
            pdf: PathBuf::from("new/write-up.pdf"),
        }));
        for wrong in ["old/write-up.pdf", "new/walkthrough.pdf"] {
            report_paste(&state, &events, Path::new(wrong), "stale", false);
        }
        assert!(events.events().is_empty());
        let pdf = Path::new("new/write-up.pdf");
        report_paste(&state, &events, pdf, "sent", false);
        let card = state.lock().unwrap().take().unwrap();
        assert_eq!(card.paste_status.as_deref(), Some("sent"));
        assert!(!card.paste_pending);
        report_paste(&state, &events, pdf, "already dismissed", false);
        assert!(state.lock().unwrap().is_none());
        assert_eq!(events.events().len(), 1);
    }
}
