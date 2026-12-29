//! Paired engine controls. Selecting a ready model and changing its defaults
//! use the authenticated ready frame, independent of catalog/download grants.
use crate::{
    ClientPairing, RemoteConnectOptions, RemoteConnection, RemoteError,
    models::{Dependency, Inventory},
    record_browser::pairing_scope,
    wire::HostModelInfo,
};
use ow_core::{AppSettings, catalog};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, time::Duration};

pub const STALE: &str = "The host changed engines. Reconnect before changing its runtime.";
const DEVICE: &str =
    "That device isn't ready on the host. Check its hardware and installed runtimes.";
const STYLE: &str = "Choose a transcript style supported by the host model.";
const LANGUAGE: &str = "Choose a language supported by this engine on the host.";

fn invalid(text: &str) -> RemoteError {
    RemoteError::InvalidInput(text.into())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Selected {
    pub device: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub compute_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub transcript_style: String,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Runtime {
    pub family: String,
    pub model: String,
    pub selected: Selected,
    pub devices: Vec<String>,
    pub languages: Vec<String>,
    pub compute_types: BTreeMap<String, Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transcript_styles: Vec<String>,
    pub dependencies: Vec<Dependency>,
}

#[derive(Debug, Default)]
pub struct HostSnapshot {
    pub models: Vec<HostModelInfo>,
    pub runtime: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Changes {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compute_type: Option<String>,
}

impl Runtime {
    /// The saved device preference and the device currently running can differ
    /// after an automatic fallback. Python's "cuda" option also covers Vulkan.
    pub fn for_model(
        settings: &AppSettings,
        inventory: &Inventory,
        model: &str,
        active: Option<&str>,
    ) -> Option<Self> {
        let spec = catalog::find_speech_model(model)?;
        let family = spec.backend;
        let deps = inventory.model(family, model).ok()?.dependencies.clone();
        let mut devices = deps
            .iter()
            .filter(|d| d.ready)
            .map(|d| d.device.clone())
            .collect::<Vec<_>>();
        // A preloaded/custom runtime need not have a managed install manifest.
        if let Some(device) = active {
            let device = wire_device(device);
            if !devices.iter().any(|d| d == device) && deps.iter().any(|d| d.device == device) {
                devices.push(device.into());
            }
        }
        if deps.iter().any(|d| d.update_required) {
            devices.clear();
        } else if family != "moonshine" && !devices.is_empty() {
            devices.retain(|d| d != "auto");
            devices.insert(0, "auto".into());
        }
        let language = match spec.language_codes {
            [only] => *only,
            codes if codes.contains(&settings.speech.local_asr_language.as_str()) => {
                &settings.speech.local_asr_language
            }
            _ => "auto",
        };
        let supports_style = family == "cohere_transcribe";
        Some(Self {
            family: family.into(),
            model: model.into(),
            selected: Selected {
                device: wire_device(&catalog::selected_device_for_backend(settings, family)).into(),
                language: language.into(),
                transcript_style: if supports_style {
                    settings.speech.transcript_style.clone()
                } else {
                    String::new()
                },
                ..Default::default()
            },
            devices,
            languages: spec.language_codes.iter().map(|s| (*s).into()).collect(),
            transcript_styles: if supports_style {
                vec!["verbatim".into(), "clean".into()]
            } else {
                vec![]
            },
            dependencies: deps,
            ..Default::default()
        })
    }

    fn check(&self, changes: &Changes) -> Result<(), RemoteError> {
        if let Some(dep) = self.dependencies.iter().find(|d| d.update_required) {
            return Err(invalid(if dep.reason.is_empty() {
                "Update the host runtime first."
            } else {
                &dep.reason
            }));
        }
        if let Some(style) = &changes.transcript_style
            && !self.transcript_styles.contains(style)
        {
            return Err(invalid(STYLE));
        }
        if let Some(device) = &changes.device
            && !self.devices.contains(device)
        {
            return Err(invalid(DEVICE));
        }
        if let Some(language) = &changes.language
            && !self.languages.contains(language)
        {
            return Err(invalid(LANGUAGE));
        }
        if let Some(precision) = &changes.compute_type
            && !self
                .compute_types
                .get(&self.selected.device)
                .is_some_and(|v| v.contains(precision))
        {
            return Err(invalid(
                "That precision isn't supported by the selected device on the host.",
            ));
        }
        Ok(())
    }

    pub fn apply(
        &self,
        current: &AppSettings,
        changes: &Changes,
    ) -> Result<AppSettings, RemoteError> {
        if changes.compute_type.is_some() {
            return Err(invalid(crate::wire::PRECISION_REFUSAL));
        }
        self.check(changes)?;
        let mut next = current.clone();
        if let Some(device) = &changes.device {
            let native = if device == "cuda"
                && self.dependencies.iter().any(|d| {
                    d.device == "cuda"
                        && matches!(
                            d.component.as_str(),
                            catalog::component_id::ASR_TRANSCRIBE
                                | catalog::component_id::ASR_NVIDIA_VULKAN
                        )
                }) {
                "vulkan"
            } else {
                device
            };
            next.speech
                .local_asr_devices
                .insert(self.family.clone(), native.into());
        }
        if let Some(language) = &changes.language {
            next.speech.local_asr_language = language.clone();
        }
        if let Some(style) = &changes.transcript_style {
            next.speech.transcript_style = style.clone();
        }
        Ok(next)
    }
}

fn wire_device(name: &str) -> &str {
    match name {
        "vulkan" => "cuda",
        "metal" => "auto",
        _ => name,
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct EngineControls {
    pub scope: String,
    pub host: String,
    pub engine: HostModelInfo,
    pub available: bool,
    pub device: String,
    pub compute_type: String,
    pub models: Vec<HostModelInfo>,
    pub runtime: Runtime,
    pub can_configure: bool,
    pub can_manage: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum ControlRequest {
    Inspect,
    Select {
        scope: String,
        family: String,
        model: String,
        target: HostModelInfo,
    },
    Configure {
        scope: String,
        family: String,
        model: String,
        settings: Changes,
    },
}

impl EngineControls {
    fn read(scope: String, host: String, ready: &Value) -> Result<Self, RemoteError> {
        let engine = &ready["engine"];
        let report = crate::models::Engine::from_report(engine, &ready["runtime"]);
        let field = |name: &str| engine[name].as_str().unwrap_or_default().to_owned();
        let mut runtime: Runtime = match &ready["runtime"] {
            Value::Null => Runtime::default(),
            data => serde_json::from_value(data.clone())
                .map_err(|_| invalid("The host sent unreadable engine settings."))?,
        };
        let family = field("family");
        let model = field("model");
        let available = engine["available"] == true;
        let can_configure = available
            && !family.is_empty()
            && !model.is_empty()
            && ready["capabilities"]["engine_controls"] == true
            && runtime.family == family
            && runtime.model == model;
        if runtime.selected.device.is_empty() {
            runtime.selected.device = field("device");
        }
        if runtime.selected.compute_type.is_empty() {
            runtime.selected.compute_type = field("compute_type");
        }
        let models = ready["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| serde_json::from_value::<HostModelInfo>(m.clone()).ok())
            .filter(|m| !m.family.is_empty() && !m.model.is_empty())
            .collect();
        Ok(Self {
            scope,
            host,
            engine: HostModelInfo {
                family,
                model,
                label: report.label,
            },
            available,
            device: report.device,
            compute_type: report.compute_type,
            models,
            runtime,
            can_configure,
            can_manage: ready["capabilities"]["model_management"] == true,
        })
    }

    fn command(&self, request: &ControlRequest) -> Result<(&'static str, Value), RemoteError> {
        let (family, model) = match request {
            ControlRequest::Inspect => return Err(invalid("Choose an engine setting to change.")),
            ControlRequest::Select { family, model, .. }
            | ControlRequest::Configure { family, model, .. } => (family, model),
        };
        if self.engine.family != *family || self.engine.model != *model {
            return Err(invalid(STALE));
        }
        if let ControlRequest::Select { target, .. } = request {
            if !self
                .models
                .iter()
                .any(|m| m.family == target.family && m.model == target.model)
            {
                return Err(invalid("That model is no longer ready on the host."));
            }
            return Ok((
                "select_model",
                json!({"family":target.family,"model":target.model}),
            ));
        }
        let ControlRequest::Configure { settings, .. } = request else {
            unreachable!()
        };
        if !self.can_configure {
            return Err(invalid(
                "Connect to a host with remote engine controls enabled.",
            ));
        }
        let fields = json!(settings);
        if fields.as_object().map_or(0, |fields| fields.len()) != 1 {
            return Err(invalid("Choose one runtime setting at a time."));
        }
        self.runtime.check(settings)?;
        Ok((
            "configure_runtime",
            json!({"family":family,"model":model,"settings":fields}),
        ))
    }
}

impl ControlRequest {
    /// Check the pairing and fresh advertised choices before writing. Never
    /// retry a write on disconnect, since the host may have applied it.
    pub async fn run(
        &self,
        pairing: &ClientPairing,
        token: &str,
        options: RemoteConnectOptions,
    ) -> Result<Option<EngineControls>, RemoteError> {
        let identity = pairing_scope(pairing);
        if let Self::Select { scope, .. } | Self::Configure { scope, .. } = self
            && *scope != identity
        {
            return Err(invalid(
                "The paired host changed. Reopen the engine controls.",
            ));
        }
        let conn = RemoteConnection::connect(pairing, token, options).await?;
        let controls = EngineControls::read(identity, pairing.name_for(""), conn.ready())?;
        if matches!(self, Self::Inspect) {
            return Ok(Some(controls));
        }
        let (op, fields) = controls.command(self)?;
        let reply = conn
            .request(op, fields, &[], Some(Duration::from_secs(250)))
            .await?;
        let expected = if let Self::Select { target, .. } = self {
            target
        } else {
            &controls.engine
        };
        if reply["engine"]["family"] != expected.family
            || reply["engine"]["model"] != expected.model
            || reply["engine"]["available"] != true
        {
            return Err(invalid(
                "The host did not confirm the requested engine. Refresh to check its settings.",
            ));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whisper() -> Value {
        json!({
            "engine":{"family":"local_whisper","model":"base","available":true,"device":"cpu","compute_type":"int8"},
            "capabilities":{"engine_controls":true,"model_management":false},
            "models":[{"family":"local_whisper","model":"tiny","label":"Tiny"}],
            "runtime":{
                "family":"local_whisper","model":"base",
                "selected":{"device":"auto","compute_type":"auto"},
                "devices":["auto","cpu"],"compute_types":{"cpu":["int8"],"auto":["auto","float32"]}
            }
        })
    }

    fn configure(settings: Value) -> ControlRequest {
        serde_json::from_value(json!({
            "op":"configure","family":"local_whisper","model":"base","scope":"s","settings":settings
        }))
        .unwrap()
    }

    #[test]
    fn precision_is_scoped_to_the_advertised_device_and_native_hosts_refuse_it() {
        let c = EngineControls::read("s".into(), "h".into(), &whisper()).unwrap();
        assert!(!c.can_manage && c.can_configure);
        assert_eq!(c.device, "cpu");
        assert_eq!(c.compute_type, "int8");
        assert_eq!(c.engine.label, "base");
        assert_eq!(c.runtime.selected.device, "auto");
        assert_eq!(c.runtime.selected.compute_type, "auto");
        let precision = configure(json!({"compute_type":"float32"}));
        let (op, payload) = c.command(&precision).unwrap();
        assert_eq!(op, "configure_runtime");
        assert_eq!(payload["settings"], json!({"compute_type":"float32"}));
        assert!(
            c.command(&configure(json!({"compute_type":"int8"})))
                .is_err()
        );
        let ControlRequest::Configure { settings, .. } = precision else {
            unreachable!()
        };
        let err = c
            .runtime
            .apply(&AppSettings::default(), &settings)
            .unwrap_err();
        assert!(err.to_string().contains(crate::wire::PRECISION_REFUSAL));
    }

    #[test]
    fn a_client_write_requires_one_valid_change_and_matching_runtime() {
        let mut ready = whisper();
        let c = EngineControls::read("s".into(), "h".into(), &ready).unwrap();
        for fields in [
            json!({}),
            json!({"device":"cpu","compute_type":"float32"}),
            json!({"transcript_style":"clean"}),
            json!({"device":"cuda"}),
        ] {
            assert!(c.command(&configure(fields)).is_err());
        }
        let cpu = configure(json!({"device":"cpu"}));
        ready["runtime"]["model"] = json!("tiny");
        let stale = EngineControls::read("s".into(), "h".into(), &ready).unwrap();
        assert!(!stale.can_configure);
        assert!(stale.command(&cpu).is_err());
        ready["engine"]["model"] = json!("tiny");
        let changed = EngineControls::read("s".into(), "h".into(), &ready).unwrap();
        assert!(
            changed
                .command(&cpu)
                .unwrap_err()
                .to_string()
                .contains(STALE)
        );
    }

    #[test]
    fn legacy_host_without_runtime_can_only_select_a_listed_model() {
        let mut ready = whisper();
        ready["runtime"] = Value::Null;
        ready["capabilities"] = json!({});
        let c = EngineControls::read("s".into(), "h".into(), &ready).unwrap();
        assert!(!c.can_configure);
        let select = |model: &str| ControlRequest::Select {
            scope: "s".into(),
            family: "local_whisper".into(),
            model: "base".into(),
            target: HostModelInfo {
                family: "local_whisper".into(),
                model: model.into(),
                label: "ignored".into(),
            },
        };
        assert_eq!(
            c.command(&select("tiny")).unwrap(),
            (
                "select_model",
                json!({"family":"local_whisper","model":"tiny"})
            )
        );
        assert!(c.command(&select("other")).is_err());
        assert!(c.command(&configure(json!({"device":"cpu"}))).is_err());
    }
}
