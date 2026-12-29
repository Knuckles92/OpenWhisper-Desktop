//! Imported and edited meeting preferences shared by the desktop and headless readers.
use crate::catalog::find_speech_model;
use crate::error::{CoreError, CoreResult};
use crate::settings::{AppSettings, MeetingSettings};
use serde_json::{Map, Value};

pub const REVIEW_CONSENT: &str = "typesafe-text-v1";

impl MeetingSettings {
    #[must_use]
    pub fn review_enabled(&self) -> bool {
        self.typesafe_enabled
            && self.meeting_insight_review
            && self.meeting_insight_review_consent == REVIEW_CONSENT
    }
}

impl AppSettings {
    pub(crate) fn validate_review_choice(&mut self, patch: &Map<String, Value>) -> CoreResult<()> {
        if !patch.contains_key("meeting_insight_review")
            && !patch.contains_key("meeting_insight_review_consent")
        {
            return Ok(());
        }
        let m = &mut self.meetings;
        if !m.meeting_insight_review {
            m.meeting_insight_review_consent.clear();
        } else if patch.get("meeting_insight_review").and_then(Value::as_bool) != Some(true)
            || patch
                .get("meeting_insight_review_consent")
                .and_then(Value::as_str)
                != Some(REVIEW_CONSENT)
        {
            return Err(CoreError::validation(
                "meeting_insight_review",
                "Confirm insight review in After the meeting first.",
            ));
        }
        Ok(())
    }

    pub(crate) fn migrate_meeting_model(&mut self) {
        if self.meetings.meeting_asr_model.trim().is_empty()
            && let Some(key) = self
                .extra
                .get("meeting_whisper_model")
                .and_then(Value::as_str)
        {
            let selected = if key == "auto" {
                crate::catalog::default_model_for_backend("local_whisper").unwrap_or_default()
            } else {
                key
            };
            if let Some(model) = find_speech_model(selected)
                && model.backend == "local_whisper"
                && model.meeting_supported
            {
                self.meetings.meeting_asr_model = model.key.into();
            }
        }
    }

    pub(crate) fn sync_meeting_whisper_choice(&mut self) {
        let key = &self.meetings.meeting_asr_model;
        if find_speech_model(key).is_some_and(|model| model.backend == "local_whisper") {
            self.extra
                .insert("meeting_whisper_model".into(), Value::String(key.clone()));
        } else if key.is_empty() {
            self.extra.remove("meeting_whisper_model");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn insight_review_needs_both_a_versioned_opt_in_and_fast_judgments() {
        let mut settings = AppSettings::default();
        settings.meetings.typesafe_enabled = true;
        settings.meetings.meeting_insight_review = true;
        settings.meetings.meeting_insight_review_consent = "old".into();
        assert!(!settings.meetings.review_enabled());
        let enable = json!({"meeting_insight_review":true});
        assert!(settings.with_ui_patch(enable.as_object().unwrap()).is_err());
        let confirmed = json!({"meeting_insight_review":true, "meeting_insight_review_consent": REVIEW_CONSENT});
        let mut yes = settings
            .with_ui_patch(confirmed.as_object().unwrap())
            .unwrap();
        assert!(yes.meetings.review_enabled());
        let no = yes
            .with_ui_patch(json!({"meeting_insight_review":false}).as_object().unwrap())
            .unwrap();
        assert!(no.meetings.meeting_insight_review_consent.is_empty());
        yes.meetings.typesafe_enabled = false;
        assert!(!yes.meetings.review_enabled());
        yes.sanitize_for_restore();
        assert!(yes.meetings.meeting_insight_review_consent.is_empty());
    }

    #[test]
    fn meeting_language_patch_is_independent_from_dictation_and_survives_restart() {
        let mut settings = AppSettings::default();
        settings.speech.local_asr_language = "en".to_owned();
        let patch = json!({"meeting_language": " FR "});
        let next = settings.with_ui_patch(patch.as_object().unwrap()).unwrap();
        let stored = AppSettings::from_json_str(&next.to_json_string_pretty().unwrap()).unwrap();
        assert_eq!(stored.ui_values()["meeting_language"], "fr");
        assert_eq!(stored.speech.local_asr_language, "en");
        let invalid = json!({"meeting_language":"unsupported"});
        assert!(
            settings
                .with_ui_patch(invalid.as_object().unwrap())
                .is_err()
        );
        let imported = AppSettings::from_json_str(&invalid.to_string()).unwrap();
        assert_eq!(imported.meetings.meeting_language, "auto");
    }

    #[test]
    fn imported_meeting_whisper_choice_can_be_changed_and_cleared() {
        let raw = json!({"meeting_whisper_model":"small", "meeting_speech_separate":true});
        let initial = AppSettings::from_json_str(&raw.to_string()).unwrap();
        assert_eq!(
            crate::catalog::resolve_meeting_speech(&initial).model_key,
            "small"
        );
        let next = initial
            .with_ui_patch(json!({"meeting_asr_model":"medium"}).as_object().unwrap())
            .unwrap();
        assert_eq!(next.extra["meeting_whisper_model"], "medium");
        let reset = next
            .with_ui_patch(json!({"meeting_asr_model":""}).as_object().unwrap())
            .unwrap();
        let reopened = AppSettings::from_json_str(&reset.to_json_string_pretty().unwrap()).unwrap();
        assert!(reopened.meetings.meeting_asr_model.is_empty());
    }
}
