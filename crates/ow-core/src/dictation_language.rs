//! Dictation preferences are shared across models. Switching the next utterance
//! must not reconfigure the speech runtime or change the language of uploads.
use crate::{AppSettings, catalog, settings::SpeechSettings};

#[derive(Clone, Debug, Default)]
pub struct RemoteLanguages {
    pub family: String,
    pub languages: Option<Vec<String>>,
    pub selected: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DictationLanguages {
    pub accepted: Vec<String>,
    pub chosen: Vec<String>,
    pub engine: String,
    pub active: Option<String>,
}

fn concrete(codes: &[String]) -> Vec<String> {
    let mut result = Vec::new();
    for code in codes {
        if code != "auto"
            && catalog::LANGUAGES.iter().any(|lang| lang.code == code)
            && !result.contains(code)
        {
            result.push(code.clone());
        }
    }
    result
}

impl DictationLanguages {
    #[must_use]
    pub fn resolve(settings: &AppSettings, remote: Option<&RemoteLanguages>) -> Self {
        let speech = &settings.speech;
        let backend = speech.selected_model.as_str();
        let model = catalog::selected_model_for_backend(settings, backend).ok();
        let remote = remote.filter(|_| backend == "remote");
        let accepted = remote
            .filter(|r| !r.family.is_empty() && r.family != "local_whisper")
            .and_then(|r| r.languages.as_deref())
            .map(concrete)
            .unwrap_or_else(|| {
                if let Some(custom) = model
                    .as_deref()
                    .and_then(|key| crate::custom_speech::find(settings, key))
                {
                    match custom.multilingual {
                        Some(false) => return vec!["en".to_owned()],
                        Some(true) if backend != "local_whisper" => {
                            return crate::speech_models::PRESET_LANGUAGES
                                .iter()
                                .copied()
                                .filter(|code| *code != "auto")
                                .map(str::to_owned)
                                .collect();
                        }
                        _ => {}
                    }
                }
                catalog::accepted_languages(backend, model.as_deref())
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
        let engine = match backend {
            "remote" => remote
                .map(|r| r.selected.as_str())
                .filter(|v| !v.is_empty())
                .unwrap_or("auto"),
            _ if accepted.len() == 1 => accepted[0].as_str(),
            "api" | "local_whisper" => "auto",
            _ if accepted.contains(&speech.local_asr_language) => &speech.local_asr_language,
            _ => "auto",
        }
        .to_owned();
        let chosen = concrete(&speech.dictation_languages);
        let active = &speech.dictation_active_language;
        let active = (chosen.contains(active) && accepted.contains(active)).then(|| active.clone());
        Self {
            accepted,
            chosen,
            engine,
            active,
        }
    }

    #[must_use]
    pub fn current(&self) -> &str {
        self.active.as_deref().unwrap_or(&self.engine)
    }

    #[must_use]
    pub fn choices(&self) -> Vec<String> {
        self.chosen
            .iter()
            .filter(|code| self.accepted.contains(code))
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn next_language(&self) -> Option<String> {
        let choices = self.choices();
        if choices.len() < 2 {
            return None;
        }
        let next = choices
            .iter()
            .position(|code| code == self.current())
            .map_or(0, |index| (index + 1) % choices.len());
        Some(choices[next].clone())
    }

    pub fn set_chosen(&self, speech: &mut SpeechSettings, codes: &[String]) {
        let chosen = concrete(codes);
        let active = &mut speech.dictation_active_language;
        if !chosen.contains(active) || !self.accepted.contains(active) {
            *active = chosen
                .iter()
                .find(|code| self.accepted.contains(code))
                .cloned()
                .unwrap_or_default();
        }
        speech.dictation_languages = chosen;
    }

    /// Add a chip without silently moving a user off the engine's language.
    pub fn add_chosen(&self, speech: &mut SpeechSettings, code: &str) -> bool {
        if !self.accepted.iter().any(|c| c == code) {
            return false;
        }
        let mut chosen = self.chosen.clone();
        if self.active.is_none() && self.accepted.contains(&self.engine) {
            if !chosen.contains(&self.engine) {
                chosen.push(self.engine.clone());
            }
            speech.dictation_active_language.clone_from(&self.engine);
        }
        chosen.push(code.to_owned());
        self.set_chosen(speech, &chosen);
        true
    }

    /// A direct selection (Quick Record or automation) also joins the switch list.
    /// An empty override returns to the configured engine without losing the list.
    pub fn select(&self, speech: &mut SpeechSettings, code: &str) -> bool {
        if !code.is_empty() {
            if !self.accepted.iter().any(|c| c == code) {
                return false;
            }
            if !self.chosen.iter().any(|c| c == code) {
                self.add_chosen(speech, code);
            }
        }
        speech.dictation_active_language = code.to_owned();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn additions_preserve_default_and_removal_repairs_the_active_choice() {
        let mut s = AppSettings::default();
        s.speech.selected_model = "nemotron".into();
        let resolve = |s: &AppSettings| DictationLanguages::resolve(s, None);
        assert_eq!(resolve(&s).accepted, ["en", "ru", "es", "fr", "pt", "zh"]);
        assert_eq!(resolve(&s).next_language(), None);
        assert!(resolve(&s).add_chosen(&mut s.speech, "ru"));
        assert_eq!(resolve(&s).choices(), ["en", "ru"]);
        assert_eq!(resolve(&s).current(), "en");
        s.speech.dictation_active_language = resolve(&s).next_language().unwrap();
        assert_eq!(resolve(&s).current(), "ru");
        assert_eq!(resolve(&s).next_language().as_deref(), Some("en"));
        resolve(&s).set_chosen(
            &mut s.speech,
            &["de", "auto", "xx", "fr", "fr", "EN", "es"].map(String::from),
        );
        assert_eq!(resolve(&s).chosen, ["de", "fr", "es"]);
        assert_eq!(resolve(&s).current(), "fr");
        assert!(!resolve(&s).select(&mut s.speech, "de"));
        assert_eq!(s.speech.local_asr_language, "en");
        assert!(resolve(&s).select(&mut s.speech, ""));
        assert_eq!(resolve(&s).current(), "en");
        assert_eq!(resolve(&s).next_language().as_deref(), Some("fr"));
    }

    #[test]
    fn multilingual_custom_models_use_presets_and_keep_the_whisper_language_list_separate() {
        use crate::custom_speech::{CustomSpeechModel, register};
        let mut s = AppSettings::default();
        s.speech.dictation_languages = vec!["de".into(), "fr".into(), "zh".into()];
        s.speech.dictation_active_language = "de".into();
        for backend in ["parakeet_unified", "local_whisper"] {
            let model = CustomSpeechModel {
                backend: backend.into(),
                path: format!("{backend}.gguf"),
                label: backend.into(),
                multilingual: Some(true),
                ..Default::default()
            };
            let key = register(&mut s, model).unwrap();
            s.speech.selected_model = backend.into();
            s.speech.local_asr_models.insert(backend.into(), key);
            let prefs = DictationLanguages::resolve(&s, None);
            if backend == "parakeet_unified" {
                assert_eq!(prefs.accepted, ["en", "ru", "es", "fr", "pt", "zh"]);
                assert_eq!(prefs.choices(), ["fr", "zh"]);
                assert!(prefs.active.is_none());
            } else {
                assert_eq!(prefs.choices(), ["de", "fr", "zh"]);
                assert_eq!(prefs.current(), "de");
            }
        }
    }

    #[test]
    fn model_changes_mask_preferences_without_erasing_them() {
        let mut s = AppSettings::default();
        s.speech.selected_model = "parakeet".into();
        s.speech.local_asr_language = "zh".into();
        s.speech.dictation_languages = vec!["ru".into(), "es".into()];
        s.speech.dictation_active_language = "es".into();
        let resolve = |s: &AppSettings| DictationLanguages::resolve(s, None);
        assert_eq!(resolve(&s).current(), "es");
        assert_eq!(resolve(&s).engine, "auto");
        s.speech.selected_model = "parakeet_unified".into();
        assert_eq!(resolve(&s).current(), "en");
        assert!(resolve(&s).choices().is_empty());
        assert_eq!(resolve(&s).next_language(), None);
        s.speech.selected_model = "cohere_transcribe".into();
        assert_eq!(resolve(&s).choices(), ["es"]);
        assert_eq!(resolve(&s).current(), "es");
        assert_eq!(resolve(&s).next_language(), None);
        s.speech.selected_model = "api".into();
        assert_eq!(resolve(&s).engine, "auto");
        assert_eq!(resolve(&s).choices(), ["ru", "es"]);
    }

    #[test]
    fn host_controls_the_default_and_advertises_its_own_languages() {
        let mut s = AppSettings::default();
        s.speech.selected_model = "remote".into();
        s.speech.dictation_languages = vec!["fr".into(), "de".into()];
        s.speech.dictation_active_language = "de".into();
        let mut host = RemoteLanguages {
            family: "parakeet".into(),
            languages: Some(vec!["fr".into(), "auto".into(), "en".into()]),
            selected: "en".into(),
        };
        let prefs = DictationLanguages::resolve(&s, Some(&host));
        assert_eq!(prefs.current(), "en");
        assert_eq!(prefs.choices(), ["fr"]);
        host.family = "local_whisper".into();
        assert_eq!(DictationLanguages::resolve(&s, Some(&host)).current(), "de");
        assert_eq!(DictationLanguages::resolve(&s, None).engine, "auto");
    }
}
