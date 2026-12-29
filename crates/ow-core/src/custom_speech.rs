//! User-owned speech models. Keep references in the local profile, separate
//! from the published catalog used for downloads, removal and paired devices.
use crate::{catalog, settings::AppSettings};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct CustomSpeechModel {
    #[serde(default)]
    pub key: String,
    pub backend: String,
    #[serde(default)]
    pub label: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meeting: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multilingual: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vad_gate: Option<bool>,
}

impl CustomSpeechModel {
    #[must_use]
    pub fn base(&self) -> Option<&'static catalog::SpeechModelDescriptor> {
        let id = match self.backend.as_str() {
            "moonshine" if self.arch == "small" => "moonshine-small",
            "moonshine" if self.arch == "medium" => "moonshine-medium",
            "moonshine" => return None,
            other => catalog::default_model_for_backend(other).ok()?,
        };
        catalog::find_speech_model(id)
    }

    #[must_use]
    pub fn supports_meetings(&self) -> bool {
        self.meeting
            .unwrap_or_else(|| self.base().is_some_and(|m| m.meeting_supported))
    }

    #[must_use]
    pub fn supports_preview(&self) -> bool {
        self.streaming
            .unwrap_or_else(|| self.base().is_some_and(|m| m.preview))
    }
}

/// Python keeps these as independent dictionaries and ignores malformed optional
/// capability overrides. A bad label or an old override must not orphan a key.
fn from_profile(value: &serde_json::Value) -> Option<CustomSpeechModel> {
    let key = value["key"].as_str()?.strip_prefix("custom-")?;
    let backend = value["backend"].as_str()?;
    let path = value["path"].as_str()?.trim();
    if key.is_empty() || path.is_empty() {
        return None;
    }
    let label = value["label"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
            name.rsplit_once('.').map_or(name, |(stem, _)| stem)
        });
    let model = CustomSpeechModel {
        key: format!("custom-{key}"),
        backend: backend.to_owned(),
        path: path.to_owned(),
        label: label.to_owned(),
        arch: if backend == "moonshine" {
            value["arch"].as_str()?.to_owned()
        } else {
            String::new()
        },
        streaming: value["streaming"].as_bool(),
        meeting: value["meeting"].as_bool(),
        multilingual: value["multilingual"].as_bool(),
        vad_gate: value["vad_gate"].as_bool(),
    };
    model.base()?;
    Some(model)
}

pub fn registered(settings: &AppSettings) -> impl Iterator<Item = CustomSpeechModel> + '_ {
    let mut seen = std::collections::HashSet::new();
    settings
        .speech
        .custom_speech_models
        .iter()
        .filter_map(from_profile)
        .filter(move |m| seen.insert(m.key.clone()))
}

fn same_path(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        // Python's Path.resolve and Rust's absolute can spell a Windows drive
        // path differently. Compare the file names without changing storage.
        let normalize = |path: &str| path.trim_start_matches(r"\\?\").replace('/', "\\");
        normalize(a).eq_ignore_ascii_case(&normalize(b))
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[must_use]
pub fn find(settings: &AppSettings, key: &str) -> Option<CustomSpeechModel> {
    if !key.starts_with("custom-") {
        return None;
    }
    registered(settings).find(|m| m.key == key)
}

#[must_use]
pub fn descriptor(
    settings: &AppSettings,
    key: &str,
) -> Option<&'static catalog::SpeechModelDescriptor> {
    catalog::find_speech_model(key).or_else(|| find(settings, key)?.base())
}

fn assigned(settings: &AppSettings, key: &str) -> bool {
    settings.speech.local_asr_models.values().any(|v| v == key)
        || settings.meetings.meeting_asr_model == key
}

/// Store an inspected model, assigning the key locally. A file added twice
/// updates the existing entry and cannot steal another model's key.
pub fn register(
    settings: &mut AppSettings,
    mut model: CustomSpeechModel,
) -> Result<String, String> {
    model.label = model.label.trim().to_owned();
    if model.path.is_empty() || model.label.is_empty() || model.base().is_none() {
        return Err("Choose a supported speech engine, model size and file.".into());
    }
    if model.backend != "moonshine" {
        model.arch.clear();
    }
    if let Some(existing) =
        registered(settings).find(|m| m.backend == model.backend && same_path(&m.path, &model.path))
    {
        model.key = existing.key;
    } else {
        let slug = model
            .label
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        let slug = slug[..slug.len().min(40)].trim_end_matches('-');
        let stem = format!("custom-{}", if slug.is_empty() { "model" } else { slug });
        model.key = stem.clone();
        let mut counter = 2;
        while settings
            .speech
            .custom_speech_models
            .iter()
            .any(|entry| entry["key"].as_str() == Some(&model.key))
        {
            model.key = format!("{stem}-{counter}");
            counter += 1;
        }
    }
    let value = serde_json::to_value(&model).map_err(|e| e.to_string())?;
    let models = &mut settings.speech.custom_speech_models;
    if let Some(slot) = models
        .iter_mut()
        .find(|entry| entry["key"].as_str() == Some(&model.key))
    {
        *slot = value;
    } else {
        models.push(value);
    }
    Ok(model.key)
}

/// Forget only the reference. The source is owned by the user.
pub fn forget(settings: &mut AppSettings, key: &str) -> Result<(), String> {
    if find(settings, key).is_none() {
        return Err("Choose an added speech model.".into());
    }
    if assigned(settings, key) {
        return Err("Choose a different model for dictation and meetings first.".into());
    }
    settings
        .speech
        .custom_speech_models
        .retain(|entry| entry["key"].as_str() != Some(key));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_profile_preserves_custom_keys_and_skips_invalid_optional_metadata() {
        let mut settings = AppSettings::from_json_str(r#"{
            "selected_model": "parakeet",
            "local_asr_models": {"parakeet": "custom-kept"},
            "custom_speech_models": [
                null,
                {"key":"custom-invalid", "backend":"moonshine", "path":"bad.gguf"},
                {"key":"custom-kept", "backend":"parakeet", "path":"D:\\audio\\take.gguf",
                 "label":null, "streaming":"unknown", "meeting":true, "multilingual":false, "vad_gate":true},
                {"key":"custom-kept", "backend":"parakeet", "path":"duplicate.gguf"},
                {"key":"custom-size", "backend":"moonshine", "arch":"medium", "path":"moon.gguf"}
            ],
            "custom_whisper_models":["user/ct2-model"]
        }"#).unwrap();
        assert_eq!(registered(&settings).count(), 2);
        let mut model = find(&settings, "custom-kept").unwrap();
        assert_eq!(model.label, "take");
        assert_eq!(model.streaming, None);
        assert_eq!(model.meeting, Some(true));
        assert_eq!(model.multilingual, Some(false));
        assert_eq!(model.vad_gate, Some(true));
        assert_eq!(
            descriptor(&settings, "custom-size").unwrap().key,
            "moonshine-medium"
        );
        assert_eq!(
            catalog::selected_model_for_backend(&settings, "parakeet").unwrap(),
            "custom-kept"
        );
        if cfg!(windows) {
            model.path = "d:/Audio/take.gguf".into();
        }
        model.label = "New display name".into();
        assert_eq!(register(&mut settings, model).unwrap(), "custom-kept");
        let serialized = settings.to_json_string_pretty().unwrap();
        assert!(serialized.contains("user/ct2-model"));
        let again = AppSettings::from_json_str(&serialized).unwrap();
        assert_eq!(
            find(&again, "custom-kept").unwrap().label,
            "New display name"
        );
        assert_eq!(registered(&again).count(), 2);
    }

    #[test]
    fn registration_uses_stable_keys_and_never_overwrites_the_selected_model() {
        let mut settings = AppSettings::default();
        settings.speech.selected_model = "parakeet".into();
        let mut m = CustomSpeechModel {
            backend: "parakeet".into(),
            label: "Example Model".into(),
            path: "first.gguf".into(),
            ..Default::default()
        };
        let first = register(&mut settings, m.clone()).unwrap();
        assert_eq!(first, "custom-example-model");
        let mut own = settings.clone();
        own.meetings.meeting_speech_separate = true;
        own.meetings.meeting_asr_model = first.clone();
        assert_eq!(
            catalog::meeting_speech_plan(&own, Some(&first)),
            Ok(catalog::MeetingSpeechPlan::Loaded)
        );
        m.path = "another.gguf".into();
        assert_eq!(
            register(&mut settings, m.clone()).unwrap(),
            "custom-example-model-2"
        );
        m.path = "first.gguf".into();
        m.label = "new name".into();
        m.meeting = Some(false);
        assert_eq!(register(&mut settings, m).unwrap(), first);
        settings
            .speech
            .local_asr_models
            .insert("parakeet".into(), first.clone());
        assert_eq!(
            catalog::selected_model_for_backend(&settings, "parakeet").unwrap(),
            first
        );
        assert!(matches!(
            catalog::meeting_speech_plan(&settings, Some(&first)),
            Ok(catalog::MeetingSpeechPlan::Local { model, .. }) if model != first
        ));
        assert!(forget(&mut settings, &first).is_err());
        settings.speech.local_asr_models.clear();
        settings.meetings.meeting_speech_separate = true;
        settings.meetings.meeting_asr_model = first.clone();
        assert!(catalog::meeting_speech_plan(&settings, Some(&first)).is_err());
        assert!(forget(&mut settings, &first).is_err());
        settings.meetings.meeting_asr_model.clear();
        forget(&mut settings, &first).unwrap();
        assert_eq!(registered(&settings).count(), 1);
    }
}
