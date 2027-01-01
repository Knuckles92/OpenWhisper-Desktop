//! A single saved microphone order for dictation, meetings, setup and automation.
//! CPAL enumeration indices, like PortAudio's, can change between discoveries.

use crate::backend::{AudioDevice, DeviceKey, match_device, normalize_priority};
use serde_json::{Value, json};

/// The IPC string identifies a saved choice independently of its current index.
/// Bare names preserve compatibility with the older Rust settings and CLI callers.
#[must_use]
pub fn token(key: &DeviceKey) -> String {
    if key.host_api.is_empty() && !key.name.starts_with('[') && !key.name.starts_with("input:") {
        return key.name.clone();
    }
    json!([key.host_api, key.name]).to_string()
}

fn from_token(value: &str) -> Option<DeviceKey> {
    let key = if let Ok([host, name]) = serde_json::from_str::<[String; 2]>(value) {
        DeviceKey::new(name, host)
    } else if let Some((host, rest)) = value.strip_prefix("input:").and_then(|s| s.split_once(':'))
        && let Some((index, name)) = rest.split_once(':')
        && index.parse::<usize>().is_ok()
    {
        // Early Rust builds persisted CPAL's input:host:index:name id.
        DeviceKey::new(name, host)
    } else {
        DeviceKey::new(value, "")
    };
    (!key.name.trim().is_empty()).then_some(key)
}

fn from_value(value: &Value) -> Option<DeviceKey> {
    if let Some(value) = value.as_str() {
        return from_token(value);
    }
    // A PortAudio integer index is not a CPAL device index.
    value.as_object()?;
    serde_json::from_value(value.clone()).ok()
}

/// Prefer the exact legacy id, then use the same name/API ladder as capture.
#[must_use]
pub fn resolve<'a>(key: &DeviceKey, devices: &'a [AudioDevice]) -> Option<&'a AudioDevice> {
    if key.host_api.is_empty()
        && let Some(device) = devices.iter().find(|device| device.id == key.name)
    {
        return Some(device);
    }
    match_device(key, devices)
}

#[must_use]
pub fn resolve_selection<'a>(id: &str, devices: &'a [AudioDevice]) -> Option<&'a AudioDevice> {
    resolve(&from_token(id)?, devices)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct InputPreferences(Vec<DeviceKey>);

impl InputPreferences {
    #[must_use]
    pub fn read(primary: Option<&Value>, priority: &[Value]) -> Self {
        let keys = primary
            .into_iter()
            .chain(priority)
            .filter_map(from_value)
            .collect::<Vec<_>>();
        Self(normalize_priority(&keys))
    }

    #[must_use]
    pub fn saved(&self) -> Vec<Value> {
        self.0
            .iter()
            .map(|key| json!({"name":key.name,"hostapi":key.host_api}))
            .collect()
    }

    #[must_use]
    pub fn selection(&self) -> (Option<String>, Vec<String>) {
        let mut order = self.0.iter().map(token);
        (order.next(), order.collect())
    }

    /// Promote in the current order under the settings lock. An explicit list of
    /// backups replaces the tail. System default always removes all choices.
    pub fn update(&mut self, selected: Option<Option<String>>, backups: Option<Vec<String>>) {
        if let Some(id) = selected {
            let Some(key) = id.as_deref().and_then(from_token) else {
                self.0.clear();
                return;
            };
            self.0.retain(|other| other != &key);
            self.0.insert(0, key);
        }
        if let Some(ids) = backups {
            self.0.truncate(1);
            if !self.0.is_empty() {
                self.0.extend(ids.iter().filter_map(|id| from_token(id)));
                self.0 = normalize_priority(&self.0);
            }
        }
    }

    /// Keep a saved choice selected even if a replug changed its label or API.
    #[must_use]
    pub fn device_token(&self, device: &AudioDevice, devices: &[AudioDevice]) -> String {
        self.0
            .iter()
            .find(|key| resolve(key, devices).is_some_and(|found| found.id == device.id))
            .map_or_else(|| token(&device.key()), token)
    }

    /// The recorder already ranks saved name/API pairs against live devices.
    /// Only bare legacy IDs need an extra lookup before capture starts.
    #[must_use]
    pub fn into_capture_keys(self, list: impl FnOnce() -> Vec<AudioDevice>) -> Vec<DeviceKey> {
        if self.0.iter().any(|key| key.host_api.is_empty()) {
            self.capture_keys(&list())
        } else {
            self.0
        }
    }

    #[must_use]
    pub fn capture_keys(&self, devices: &[AudioDevice]) -> Vec<DeviceKey> {
        self.0
            .iter()
            .map(|key| resolve(key, devices).map_or_else(|| key.clone(), AudioDevice::key))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{AudioBackend, FakeAudioBackend};

    #[test]
    fn only_legacy_ids_require_a_device_lookup_before_ranking() {
        let (backend, _) = FakeAudioBackend::manual(16_000, 1);
        let devices = backend.list_input_devices().unwrap();
        let mic = &devices[0];
        let no_scan = || panic!("unexpected device enumeration");
        assert!(
            InputPreferences::default()
                .into_capture_keys(no_scan)
                .is_empty()
        );
        let saved = InputPreferences::read(Some(&json!(mic.key())), &[]);
        assert_eq!(saved.into_capture_keys(no_scan), vec![mic.key()]);
        let legacy = InputPreferences::read(Some(&json!(mic.id)), &[]);
        assert_eq!(
            legacy.into_capture_keys(|| devices.clone()),
            vec![mic.key()]
        );
    }
}
