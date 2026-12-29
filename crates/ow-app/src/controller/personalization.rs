//! Dictionary, snippets, app styles and learned cleanup rules.

use super::*;

/// Saved words and rules, with the details only the desktop UI keeps about them.
pub(crate) struct Personalization {
    pub(crate) repo: PersonalizeRepository,
    pub(super) snippet_clipboard: Mutex<HashMap<String, i64>>,
    pub(super) style_labels: Mutex<HashMap<String, (String, String)>>,
    pub(super) rule_sources: Mutex<HashMap<String, String>>,
}

/// Persisted metadata for UI-friendly app-style labels and cleanup rule sources.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct PersonalizeUiMeta {
    /// Local consent attaches to one saved revision. Imported snippets cannot grant it.
    #[serde(default)]
    pub(super) snippet_clipboard: HashMap<String, i64>,
    #[serde(default)]
    pub(super) app_style_labels: HashMap<String, (String, String)>,
    #[serde(default)]
    pub(super) cleanup_rule_sources: HashMap<String, String>,
}

fn db_dict_to_ui(t: DictionaryTerm) -> UiDictionaryEntry {
    UiDictionaryEntry {
        starred: t.starred,
        learned: t.learned,
        protected: t.protected,
        id: t.id,
        phrase: t.phrase,
        replacement: t.replacement,
        case_sensitive: t.case_sensitive,
        notes: t.notes,
    }
}

fn db_snippet_to_ui(s: DbSnippet, allow_clipboard: bool) -> UiSnippetEntry {
    UiSnippetEntry {
        allow_clipboard,
        formatted: s.formatted,
        id: s.id,
        trigger: s.trigger,
        expansion: s.expansion,
        category: s.notes.unwrap_or_else(|| "General".to_owned()),
        enabled: s.enabled,
    }
}

fn ui_style_category_to_db(cat: &str) -> &'static str {
    match cat.trim().to_ascii_lowercase().as_str() {
        "email" => "email",
        "chat" | "personal" => "personal",
        "code" | "docs" | "work" => "work",
        _ => "other",
    }
}

fn ui_style_tone_to_db(tone: &str) -> &'static str {
    match tone.trim().to_ascii_lowercase().as_str() {
        "casual" => "casual",
        "very_casual" => "very_casual",
        _ => "formal",
    }
}

fn db_style_to_ui(
    row: AppStyleOverride,
    label_override: Option<&(String, String)>,
) -> UiAppStyleRule {
    let (category, tone) = match label_override {
        Some((cat, t)) => (cat.clone(), t.clone()),
        None => {
            let cat = match row.category.as_str() {
                "email" => "email",
                "personal" => "chat",
                "work" => "code",
                _ => "general",
            }
            .to_owned();
            let t = match row.tone.as_str() {
                "casual" | "very_casual" => "casual",
                _ => "professional",
            }
            .to_owned();
            (cat, t)
        }
    };
    UiAppStyleRule {
        id: row.id,
        app_name: row.app_pattern,
        category,
        tone,
        custom_instruction: row.custom_prompt.unwrap_or_default(),
        enabled: row.enabled,
    }
}

impl AppController {
    fn persist_personalize_ui_meta(&self) {
        if !self.persist_settings {
            return;
        }
        let meta = PersonalizeUiMeta {
            snippet_clipboard: self
                .personalization
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            app_style_labels: self
                .personalization
                .style_labels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            cleanup_rule_sources: self
                .personalization
                .rule_sources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        };
        let path = self.paths.data_dir.join("personalize_ui_meta.json");
        if let Ok(json_text) = serde_json::to_string_pretty(&meta) {
            let _ = std::fs::write(path, json_text);
        }
    }

    pub(super) fn dictionary_terms(&self) -> ControllerResult<Vec<CoreDictionaryEntry>> {
        Ok(self
            .personalization
            .repo
            .dictionary()
            .list()?
            .into_iter()
            .map(|t| CoreDictionaryEntry {
                id: t.id,
                starred: t.starred,
                heard: ai_dict::parse_heard(&t.phrase)
                    .into_iter()
                    .filter(|p| !p.eq_ignore_ascii_case(&t.replacement))
                    .collect(),
                term: t.replacement,
                learned: t.learned,
                new: false,
                protected: t.protected,
            })
            .collect())
    }

    pub(super) fn supports_recognition_hints(&self) -> bool {
        self.speech_router.capabilities().recognition_support
            == ow_engine::backend::RecognitionSupport::Model
    }

    pub(crate) fn recognition_phrases(&self) -> Vec<String> {
        if !self
            .settings
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .personalize
            .dictionary_steer_recognition
            || !self.supports_recognition_hints()
        {
            return Vec::new();
        }
        self.dictionary_terms()
            .map(|terms| ai_dict::phrases_for_terms(&terms))
            .unwrap_or_default()
    }

    pub fn list_dictionary(&self) -> ControllerResult<Vec<UiDictionaryEntry>> {
        let terms = self.personalization.repo.dictionary().list()?;
        Ok(terms.into_iter().map(db_dict_to_ui).collect())
    }

    pub fn upsert_dictionary_entry(
        &self,
        input: UiDictionaryEntryInput,
    ) -> ControllerResult<UiDictionaryEntry> {
        let repo = self.personalization.repo.dictionary();
        let (replacement, heard) = ai_dict::validate_term_and_heard(
            &input.replacement,
            &ai_dict::parse_heard(&input.phrase),
        )
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        let phrase = if heard.is_empty() {
            replacement.to_lowercase()
        } else {
            heard.join(", ")
        };
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty())
            && repo.get(&id)?.is_some()
        {
            repo.update(
                &id,
                DictionaryTermUpdate {
                    phrase: Some(phrase),
                    replacement: Some(replacement),
                    case_sensitive: Some(input.case_sensitive),
                    notes: Some(input.notes),
                    learned: Some(false),
                    ..Default::default()
                },
            )?
        } else {
            repo.add(NewDictionaryTerm {
                phrase,
                replacement,
                case_sensitive: input.case_sensitive,
                notes: input.notes,
                ..Default::default()
            })?
        };
        Ok(db_dict_to_ui(saved))
    }

    pub fn set_dictionary_starred(
        &self,
        id: &str,
        starred: bool,
    ) -> ControllerResult<UiDictionaryEntry> {
        Ok(db_dict_to_ui(
            self.personalization.repo.dictionary().update(
                id,
                DictionaryTermUpdate {
                    starred: Some(starred),
                    ..Default::default()
                },
            )?,
        ))
    }

    pub fn delete_dictionary_entry(&self, id: &str) -> ControllerResult<bool> {
        Ok(self.personalization.repo.dictionary().delete(id)?)
    }

    pub fn list_snippets(&self) -> ControllerResult<Vec<UiSnippetEntry>> {
        let items = self.personalization.repo.snippets().list(false)?;
        let allowed = self
            .personalization
            .snippet_clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|item| {
                let granted = allowed.get(&item.id) == Some(&item.updated_at.timestamp_millis());
                db_snippet_to_ui(item, granted)
            })
            .collect())
    }

    pub fn upsert_snippet_entry(
        &self,
        input: UiSnippetEntryInput,
    ) -> ControllerResult<UiSnippetEntry> {
        let repo = self.personalization.repo.snippets();
        let notes = Some(input.category);
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty())
            && repo.get(&id)?.is_some()
        {
            repo.update(
                &id,
                SnippetUpdate {
                    trigger: Some(input.trigger),
                    expansion: Some(input.expansion),
                    enabled: Some(input.enabled),
                    formatted: Some(input.formatted),
                    notes: Some(notes),
                },
            )?
        } else {
            repo.add(NewSnippet {
                trigger: input.trigger,
                expansion: input.expansion,
                enabled: input.enabled,
                formatted: input.formatted,
                notes,
            })?
        };
        let granted = input.allow_clipboard && saved.expansion.contains("{{clipboard}}");
        let dirty = {
            let mut allowed = self
                .personalization
                .snippet_clipboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if granted {
                allowed.insert(saved.id.clone(), saved.updated_at.timestamp_millis());
                true
            } else {
                allowed.remove(&saved.id).is_some()
            }
        };
        if dirty {
            self.persist_personalize_ui_meta();
        }
        Ok(db_snippet_to_ui(saved, granted))
    }

    pub fn delete_snippet_entry(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalization.repo.snippets().delete(id)?;
        let dirty = self
            .personalization
            .snippet_clipboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
            .is_some();
        if dirty {
            self.persist_personalize_ui_meta();
        }
        Ok(deleted)
    }

    pub fn list_app_styles(&self) -> ControllerResult<Vec<UiAppStyleRule>> {
        let items = self.personalization.repo.app_styles().list(false)?;
        let labels = self
            .personalization
            .style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|row| {
                let label_pair = labels.get(&row.id);
                db_style_to_ui(row, label_pair)
            })
            .collect())
    }

    pub fn upsert_app_style(&self, input: UiAppStyleRuleInput) -> ControllerResult<UiAppStyleRule> {
        let db_category = ui_style_category_to_db(&input.category);
        let db_tone = ui_style_tone_to_db(&input.tone);
        let saved = self
            .personalization
            .repo
            .app_styles()
            .upsert(UpsertAppStyle {
                app_pattern: input.app_name,
                category: db_category.to_owned(),
                tone: db_tone.to_owned(),
                custom_prompt: Some(input.custom_instruction),
                enabled: input.enabled,
            })?;
        let label_pair = {
            let mut labels = self
                .personalization
                .style_labels
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            labels.insert(saved.id.clone(), (input.category, input.tone));
            labels.get(&saved.id).cloned()
        };
        self.persist_personalize_ui_meta();
        Ok(db_style_to_ui(saved, label_pair.as_ref()))
    }

    pub fn delete_app_style(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalization.repo.app_styles().delete(id)?;
        self.personalization
            .style_labels
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.persist_personalize_ui_meta();
        Ok(deleted)
    }

    pub fn list_cleanup_rules(&self) -> ControllerResult<Vec<UiCleanupRule>> {
        let items = self.personalization.repo.cleanup_rules().list(false)?;
        let sources = self
            .personalization
            .rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(items
            .into_iter()
            .map(|r| {
                let source = sources
                    .get(&r.id)
                    .cloned()
                    .unwrap_or_else(|| "user".to_owned());
                UiCleanupRule {
                    id: r.id,
                    name: r.name,
                    instruction: r.instruction.unwrap_or_default(),
                    source,
                    enabled: r.enabled,
                }
            })
            .collect())
    }

    pub fn upsert_cleanup_rule(
        &self,
        input: UiCleanupRuleInput,
    ) -> ControllerResult<UiCleanupRule> {
        let repo = self.personalization.repo.cleanup_rules();
        let saved = if let Some(id) = input.id.filter(|s| !s.trim().is_empty()) {
            if repo.get(&id)?.is_some() {
                repo.update(
                    &id,
                    CleanupRuleUpdate {
                        name: Some(input.name),
                        instruction: Some(Some(input.instruction)),
                        enabled: Some(input.enabled),
                        ..CleanupRuleUpdate::default()
                    },
                )?
            } else {
                repo.add(NewCleanupRule {
                    name: input.name,
                    instruction: Some(input.instruction),
                    enabled: input.enabled,
                    ..NewCleanupRule::default()
                })?
            }
        } else {
            repo.add(NewCleanupRule {
                name: input.name,
                instruction: Some(input.instruction),
                enabled: input.enabled,
                ..NewCleanupRule::default()
            })?
        };
        let source = if input.source == "learned" {
            "learned".to_owned()
        } else {
            "user".to_owned()
        };
        self.personalization
            .rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(saved.id.clone(), source.clone());
        self.persist_personalize_ui_meta();
        Ok(UiCleanupRule {
            id: saved.id,
            name: saved.name,
            instruction: saved.instruction.unwrap_or_default(),
            source,
            enabled: saved.enabled,
        })
    }

    pub fn delete_cleanup_rule(&self, id: &str) -> ControllerResult<bool> {
        let deleted = self.personalization.repo.cleanup_rules().delete(id)?;
        self.personalization
            .rule_sources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id);
        self.persist_personalize_ui_meta();
        Ok(deleted)
    }
}
