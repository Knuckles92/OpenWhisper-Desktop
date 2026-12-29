//! Shortcut and tray delivery of the original of the most recent live take.
use super::{AppController, ControllerResult, DictationState, UiHistoryEntryPatch};
use ow_core::RemoteRecordsLocation;
use ow_db::{history::TranscriptVersion, last_dictation::LastDictation};
use ow_platform::clipboard::ClipboardPort;
use serde_json::json;
use std::time::Duration;

const PASTE_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd+V"
} else {
    "Ctrl+V"
};

impl AppController {
    pub(super) fn latest_dictation(&self) -> ControllerResult<Option<LastDictation>> {
        let host_only = self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remote
            .remote_records_location
            == RemoteRecordsLocation::Host;
        let host_only = host_only && self.load_active_remote_pairing_and_token().is_some();
        Ok(self
            .dictation
            .recent
            .latest(&self.history_repo, host_only)?)
    }

    pub(crate) fn can_copy_last_original(&self) -> bool {
        matches!(self.latest_dictation(), Ok(Some(entry)) if entry.edited)
    }

    fn original_notice(&self, status: &str, notice: &str, tone: &str) {
        self.emit_ui_event("toast", json!({"message":status, "tone":tone}));
        if self.get_dictation_state() == DictationState::Idle {
            self.emit_overlay_moment("MomentNotice", Some(notice), None);
        }
    }

    fn original_warning(&self, message: &str) {
        self.original_notice(message, message, "warning");
    }

    fn last_edited(&self, empty: &str) -> Option<LastDictation> {
        match self.latest_dictation() {
            Ok(Some(entry)) if entry.edited => return Some(entry),
            Ok(Some(_)) => self.original_warning("AI cleanup didn't change your last dictation"),
            Ok(None) => self.original_warning(empty),
            Err(_) => self.original_warning("Couldn't read your last dictation"),
        }
        None
    }

    /// Copy from the tray without changing the selected History version.
    pub fn copy_last_original(&self) {
        let Some(entry) = self.last_edited("Nothing to copy yet") else {
            return;
        };
        let result = self
            .dictation
            .auto_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clipboard()
            .port()
            .write_text(&entry.raw);
        if result.is_err() {
            self.original_warning("Couldn't copy the original of your last dictation");
        } else {
            self.original_notice(
                &format!("Copied the original of your last dictation — paste it with {PASTE_KEY}"),
                &format!("Copied — paste with {PASTE_KEY}"),
                "success",
            );
        }
    }

    /// Called on the shortcut worker, never the global hook or UI thread.
    pub(crate) fn paste_last_original(&self) {
        if !self
            .synthetic_keys
            .wait_for_modifiers_released(Duration::from_millis(800))
        {
            self.original_warning("Original not pasted. Release the shortcut keys and try again.");
            return;
        }
        if self.get_dictation_state() != DictationState::Idle {
            self.original_warning("Finish the current dictation before pasting.");
            return;
        }
        let Some(entry) = self.last_edited("Nothing to paste yet") else {
            return;
        };
        let focus = self.focus_context.capture_focus().ok().flatten();
        let result = self
            .dictation
            .auto_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_released_shortcut(&entry.raw, focus.as_ref());
        let Ok(outcome) = result else {
            self.original_warning("Couldn't paste the original of your last dictation");
            return;
        };
        if !outcome.pasted {
            self.original_warning(&format!(
                "Couldn't paste. Original copied. Press {PASTE_KEY}."
            ));
            return;
        }
        if let (Some(lease), Some(delay)) = (outcome.clipboard_lease, outcome.restore_delay) {
            self.schedule_clipboard_restore(lease, delay);
        }
        if !entry.on_host
            && !matches!(
                self.update_history_entry(
                    &entry.id,
                    UiHistoryEntryPatch {
                        version: Some(TranscriptVersion::Original),
                        ..Default::default()
                    }
                ),
                Ok(Some(_))
            )
        {
            self.original_warning("Original pasted. Couldn't update History.");
            return;
        }
        self.original_notice(
            "Pasted the original of your last dictation",
            "Original pasted",
            "success",
        );
    }
}
