//! Cleanup profiles and saved transforms.

use super::*;

impl AppController {
    /// Settings for Command Mode, with the dictionary from the live library rather than the copy
    /// saved in the settings file. That copy can still list deleted words.
    pub(super) fn command_settings(&self) -> AppSettings {
        let mut settings = self.core_settings_snapshot();
        settings.personalize.dictation_dictionary = self
            .dictionary_terms()
            .unwrap_or_default()
            .iter()
            .map(ai_dict::term_to_json)
            .collect();
        settings
    }

    /// Saved cleanup profiles and the one Start uses ("" for none).
    #[must_use]
    pub fn list_cleanup_profiles(&self) -> CleanupProfileLibrary {
        let settings = self.core_settings_snapshot();
        let selected_id = Some(settings.hotkeys.quick_record_profile.clone())
            .filter(|id| find_cleanup_profile(&settings, id).is_some())
            .unwrap_or_default();
        CleanupProfileLibrary {
            profiles: load_cleanup_profiles(&settings),
            selected_id,
        }
    }

    pub fn save_cleanup_profile(
        &self,
        profile: &CleanupProfile,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.save_cleanup_profile_with_start(profile, None)
    }

    pub fn save_cleanup_profile_with_start(
        &self,
        profile: &CleanupProfile,
        use_for_start: Option<bool>,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.save_profile_edit(profile, use_for_start, None)
    }

    /// An existing editor supplies its last saved shortcut, including an empty
    /// one. Resolve it against the current profile in the same write transaction.
    pub fn save_profile_edit(
        &self,
        profile: &CleanupProfile,
        use_for_start: Option<bool>,
        expected_hotkey: Option<&str>,
    ) -> ControllerResult<CleanupProfileLibrary> {
        self.edit_settings(|settings| {
            ow_ai::text::profiles::save_profile_edit(
                settings,
                profile,
                use_for_start,
                expected_hotkey,
            )
        })?;
        Ok(self.list_cleanup_profiles())
    }

    pub fn delete_cleanup_profile(&self, id: &str) -> ControllerResult<CleanupProfileLibrary> {
        self.edit_settings(|settings| {
            ow_ai::text::profiles::delete_cleanup_profile(settings, id);
            Ok(())
        })?;
        Ok(self.list_cleanup_profiles())
    }

    /// Select plain dictation, standard cleanup, or a saved format.
    pub fn select_cleanup_profile(&self, id: &str) -> ControllerResult<CleanupProfileLibrary> {
        self.edit_settings(|settings| ow_ai::text::profiles::choose_start_profile(settings, id))?;
        Ok(self.list_cleanup_profiles())
    }

    #[must_use]
    pub fn list_transforms(&self) -> Vec<TextTransform> {
        load_transforms(&self.core_settings_snapshot())
    }

    pub fn save_transform(
        &self,
        transform: &TextTransform,
    ) -> ControllerResult<Vec<TextTransform>> {
        self.edit_settings(|settings| {
            ow_ai::text::transforms::save_transform(settings, transform)
        })?;
        Ok(self.list_transforms())
    }

    pub fn delete_transform(&self, id: &str) -> ControllerResult<Vec<TextTransform>> {
        self.edit_settings(|settings| {
            ow_ai::text::transforms::delete_transform(settings, id);
            Ok(())
        })?;
        Ok(self.list_transforms())
    }

    /// The profile a plain dictation uses: the chosen one, else the focused app's.
    /// Only an automatic switch needs a badge. Capture its name with the profile.
    pub(super) fn dictation_profile(
        &self,
        focus: Option<&FocusSnapshot>,
    ) -> (Option<RecordingProfile>, Option<String>) {
        let settings = self.core_settings_snapshot();
        let chosen = &settings.hotkeys.quick_record_profile;
        if let Some(profile) = find_cleanup_profile(&settings, chosen) {
            return (Some(RecordingProfile::Named(profile)), None);
        }
        // Plain dictation opts out of automatic app profiles. An explicit
        // profile selection or its shortcut still authorizes that one format.
        if !settings.ai.transcript_cleanup_enabled {
            return (None, None);
        }
        let matched = focus.and_then(|focus| {
            automatic_profile(
                &load_cleanup_profiles(&settings),
                &focus.app_id,
                &focus.app_name,
                ai_styles::focused_site(
                    &focus.app_id,
                    &focus.window_title,
                    focus.site_hint.as_deref(),
                )
                .or(focus.site_hint.as_deref()),
                focus.is_self,
            )
            .cloned()
        });
        let destination = matched.as_ref().map(|profile| profile.name.clone());
        let profile = matched.map_or(
            RecordingProfile::Standard { explicit: false },
            RecordingProfile::Named,
        );
        (Some(profile), destination)
    }

    /// Rewrite the selected text with a saved transform and paste the result over it.
    pub fn run_transform_on_selection(&self, transform_id: &str) -> ControllerResult<()> {
        if self.get_dictation_state() != DictationState::Idle {
            return Err(ControllerError::Busy(
                "Finish recording before running a transform.".to_owned(),
            ));
        }
        let focus = self.focus_context.capture_focus().ok().flatten();
        let pipeline = self.command_pipeline();
        let (settings, id) = (self.command_settings(), transform_id.to_owned());
        let result = run_future_sync(async move {
            pipeline
                .run_transform_by_id(&id, &settings, &AiCancelToken::new())
                .await
        })
        .ok_or_else(|| ControllerError::Busy("Async runtime unavailable.".to_owned()))?
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        self.dictation
            .auto_paste
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .paste_and_restore_with_delay(&result.text, None, focus.as_ref(), std::thread::sleep)?;
        Ok(())
    }

    /// Run a saved transform on `text` and return the result.
    pub fn transform_text(&self, transform_id: &str, text: &str) -> ControllerResult<String> {
        self.transform_cancelable(transform_id, text, AiCancelToken::new())
    }

    pub(super) fn transform_cancelable(
        &self,
        transform_id: &str,
        text: &str,
        cancel: AiCancelToken,
    ) -> ControllerResult<String> {
        let settings = self.core_settings_snapshot();
        let transform = ow_ai::text::transforms::find_transform(&settings, transform_id)
            .ok_or_else(|| ControllerError::NotFound("That transform no longer exists.".into()))?;
        let cleaner = self.build_cleanup_client().ok_or_else(|| {
            ControllerError::InvalidInput("Set up an AI cleanup model to use transforms.".into())
        })?;
        let words = text.to_owned();
        run_future_sync(async move {
            cleaner
                .rewrite(&words, &transform.instruction, "", "", &cancel)
                .await
        })
        .ok_or_else(|| ControllerError::Busy("RustyWhisper is shutting down.".to_owned()))?
        .map_err(ControllerError::InvalidInput)
    }
}
