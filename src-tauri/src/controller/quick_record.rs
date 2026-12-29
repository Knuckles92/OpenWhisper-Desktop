use super::*;

/// Only the visible recording format travels to Quick Record. The prompt
/// and app targets stay with the original snapshot in the controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiRecordingProfile {
    pub id: String,
    pub name: String,
    pub hotkey: String,
}

impl From<&RecordingProfile> for UiRecordingProfile {
    fn from(profile: &RecordingProfile) -> Self {
        match profile {
            RecordingProfile::Standard { .. } => Self {
                id: "standard-cleanup".into(),
                name: "Standard cleanup".into(),
                hotkey: String::new(),
            },
            RecordingProfile::Named(p) => Self {
                id: p.id.clone(),
                name: p.name.clone(),
                hotkey: p.hotkey.clone(),
            },
        }
    }
}

impl AppController {
    pub(super) fn standard_cleanup_enabled(&self) -> bool {
        self.settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .ai
            .transcript_cleanup_enabled
    }

    /// The tab can open after the global shortcut has started recording.
    pub fn recording_profile(&self) -> Option<UiRecordingProfile> {
        let cleanup_enabled = self.standard_cleanup_enabled();
        let mut profile = self
            .active_dictation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recording
            .as_ref()?
            .profile
            .as_ref()
            .filter(|profile| profile.enabled(cleanup_enabled))
            .map(UiRecordingProfile::from)?;
        // A saved key may be unregistered after an import or a settings edit.
        // In particular, never advertise Cancel as a way to stop and save.
        profile.hotkey = self.hotkey_runtime.profile_shortcut(&profile.id);
        Some(profile)
    }

    /// Produce a preview from the local dictation's original speech. This
    /// worker never applies delivery, focus capture or history updates.
    pub fn restyle_dictation(&self, entry_id: &str, profile_id: &str) -> ControllerResult<String> {
        let entry = self
            .history_repo
            .get(entry_id)?
            .filter(|entry| entry.source == "dictation" && !entry.raw_text.trim().is_empty())
            .ok_or_else(|| {
                ControllerError::NotFound("This dictation is no longer available.".into())
            })?;
        let settings = self.core_settings_snapshot();
        let profile = RecordingProfile::resolve(
            &serde_json::to_value(&settings).unwrap_or(Value::Null),
            profile_id,
        )
        .ok_or_else(|| ControllerError::NotFound("Cleanup profile no longer exists.".into()))?;
        self.preview_cleanup(&entry.raw_text, profile.named(), &settings)
    }

    /// Settings can try a new or edited profile before it has an ID, name or shortcut.
    pub fn try_cleanup_profile(
        &self,
        words: &str,
        profile: &CleanupProfile,
    ) -> ControllerResult<String> {
        if words.trim().is_empty() {
            return Err(ControllerError::InvalidInput(
                "Enter some words to try.".into(),
            ));
        }
        if profile.instructions.trim().is_empty() {
            return Err(ControllerError::InvalidInput(
                "Say what should come back first.".into(),
            ));
        }
        let named = (profile.id != "standard-cleanup").then_some(profile);
        self.preview_cleanup(words.trim(), named, &self.core_settings_snapshot())
    }

    fn preview_cleanup(
        &self,
        words: &str,
        profile: Option<&CleanupProfile>,
        settings: &AppSettings,
    ) -> ControllerResult<String> {
        if cleanup_is_an_agent(settings)
            || settings.ai.transcript_cleanup_provider.trim().is_empty()
        {
            return Err(ControllerError::InvalidInput(
                "Set up a text model for AI cleanup in Settings first.".into(),
            ));
        }
        let prepared = self.prepare_personalized_text(words, None)?;
        self.try_ai_transcript_cleanup(
            &prepared,
            settings.ai.transcript_cleanup_level,
            None,
            profile,
            CleanupJob::Restyle(settings),
        )
        .map(|(result, _)| result.plain)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| {
            ControllerError::InvalidInput(
                "The AI cleanup provider didn't answer. Try again.".into(),
            )
        })
    }
}
