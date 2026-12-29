//! Recovery after a host has consumed its invite or approved our device. Only
//! the original pairing can be committed, without another request to the host.
use super::{AppController, ControllerError, ControllerResult};
use crate::bootstrap::save_settings_atomic;
use crate::phase8_dtos::{RemotePairingSave, RemoteStatusSummary};
use ow_core::{AppIdentity, AppSettings};
use ow_platform::credentials::CredentialStore;
use ow_remote::{ClientPairing, pairing::profile_credential, wire::format_address};
use serde_json::json;
use std::path::Path;
use uuid::Uuid;

// Deliberately neither Debug nor Serialize. Only summary() crosses IPC.
struct Approved {
    id: Uuid,
    pairing: ClientPairing,
    token: String,
}

#[derive(Default)]
pub(crate) struct PairingSaves {
    pending: Option<Approved>,
}

fn inactive() -> ControllerError {
    ControllerError::InvalidInput("This pairing is no longer waiting to be saved.".into())
}

impl PairingSaves {
    pub(crate) fn summary(&self) -> Option<RemotePairingSave> {
        let item = self.pending.as_ref()?;
        Some(RemotePairingSave {
            id: item.id,
            host_name: item.pairing.host_name.clone(),
            address: format_address(&item.pairing.host, item.pairing.port),
            fingerprint: ow_remote::wire::short_fingerprint(&item.pairing.fingerprint, 4),
        })
    }

    fn stage(&mut self, pairing: ClientPairing, token: String) -> Uuid {
        let id = Uuid::new_v4();
        self.pending = Some(Approved { id, pairing, token });
        id
    }

    fn discard(&mut self, id: Uuid) -> ControllerResult<Approved> {
        self.pending.take_if(|p| p.id == id).ok_or_else(inactive)
    }

    fn commit(
        &mut self,
        id: Uuid,
        settings: &mut AppSettings,
        credentials: &dyn CredentialStore,
        key: &str,
        path: Option<&Path>,
    ) -> ControllerResult<Approved> {
        let item = self
            .pending
            .as_ref()
            .filter(|p| p.id == id)
            .ok_or_else(inactive)?;
        let saved = serde_json::from_value(json!(item.pairing))
            .map_err(|e| ControllerError::InvalidInput(e.to_string()))?;
        let service = AppIdentity::openwhisper().credential_service;
        // Platform errors can contain output from the keychain tool. Do not
        // forward it to the webview or the log.
        let unavailable = |_| {
            ControllerError::InvalidInput(
            "The host approved pairing, but the credential store couldn't save the key. Unlock it and retry in Settings → Remote engine.".into()
        )
        };
        let previous = credentials.get(service, key).map_err(unavailable)?;
        credentials
            .set(service, key, &item.token)
            .map_err(unavailable)?;
        let mut next = settings.clone();
        next.replace_paired_client(Some(saved));
        if let Some(path) = path
            && let Err(error) = save_settings_atomic(path, &next)
        {
            if let Some(previous) = previous {
                let _ = credentials.set(service, key, &previous);
            } else {
                let _ = credentials.remove(service, key);
            }
            return Err(error.into());
        }
        *settings = next;
        self.discard(id)
    }
}

impl AppController {
    pub(crate) fn save_approved_pairing(
        &self,
        pairing: ClientPairing,
        token: String,
    ) -> ControllerResult<()> {
        self.commit_pairing(|saves| Ok(saves.stage(pairing, token)))
    }

    pub fn resolve_pairing_save(
        &self,
        id: Uuid,
        retry: bool,
    ) -> ControllerResult<RemoteStatusSummary> {
        if retry {
            self.commit_pairing(|saves| {
                if saves.pending.as_ref().is_none_or(|p| p.id != id) {
                    return Err(inactive());
                }
                self.credential_store.retry_access();
                Ok(id)
            })?;
        } else {
            self.pairing_saves
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .discard(id)?;
        }
        Ok(self.emit_remote_status())
    }

    fn commit_pairing(
        &self,
        select: impl FnOnce(&mut PairingSaves) -> ControllerResult<Uuid>,
    ) -> ControllerResult<()> {
        // Serialize the key write, settings replacement and route change with
        // Forget. A late button press cannot commit a newer host's approval.
        let mut saves = self
            .pairing_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = select(&mut saves)?;
        let mut settings = self
            .settings
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = saves.commit(
            id,
            &mut settings,
            self.credential_store.as_ref(),
            &profile_credential(&self.paths),
            self.persist_settings
                .then(|| self.paths.settings_file())
                .as_deref(),
        );
        let selected = settings.speech.selected_model == "remote";
        drop(settings);
        let approved = match result {
            Ok(approved) => approved,
            Err(err) => {
                drop(saves);
                self.emit_remote_status();
                return Err(err);
            }
        };
        self.meeting_speech.speech.revoke_host();
        self.speech_router
            .configure_remote_pairing(approved.pairing, approved.token);
        drop(saves);
        if selected {
            self.reload_runtime();
        } else {
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_platform::credentials::MemoryCredentialStore;

    fn approval(name: &str, fp: &str) -> ClientPairing {
        ow_remote::PairResult {
            token: String::new(),
            device_id: format!("{name}-device"),
            host_name: name.into(),
            fingerprint: fp.repeat(64),
            addresses: vec![],
            alternates: vec!["192.0.2.7".into()],
            via: "approval".into(),
        }
        .into_client_pairing("192.0.2.5", 47821)
    }

    #[test]
    fn retry_saves_only_the_approved_device_after_credential_store_failure() {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("settings.json");
        let credentials = MemoryCredentialStore::new();
        let mut settings = AppSettings::default();
        let mut saves = PairingSaves::default();
        let service = AppIdentity::openwhisper().credential_service;
        let key = "test_profile";
        let first = saves.stage(approval("Existing", "A"), "first-secret".into());
        saves
            .commit(first, &mut settings, &credentials, key, Some(&file))
            .unwrap();
        let original = std::fs::read(&file).unwrap();
        let approved = approval("New", "B");
        let id = saves.stage(approved.clone(), "second-secret".into());
        for write in [false, true] {
            if write {
                credentials.fail_next_write("second-secret");
            } else {
                credentials.fail_next_read("first-secret");
            }
            let err = saves
                .commit(id, &mut settings, &credentials, key, Some(&file))
                .err()
                .unwrap();
            assert!(!err.to_string().contains("secret"));
            let summary = saves.summary().unwrap();
            assert_eq!(summary.id, id);
            assert_eq!(summary.host_name, "New");
            assert!(!json!(summary).to_string().contains("secret"));
            assert_eq!(
                credentials.get(service, key).unwrap().as_deref(),
                Some("first-secret")
            );
            assert_eq!(std::fs::read(&file).unwrap(), original);
            assert_eq!(settings.paired_fingerprint(), Some("A".repeat(64).as_str()));
        }
        let result = saves
            .commit(id, &mut settings, &credentials, key, Some(&file))
            .unwrap();
        assert!(approved.same_pairing(&result.pairing));
        assert_eq!(
            credentials.get(service, key).unwrap().as_deref(),
            Some("second-secret")
        );
        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("second-secret"));
        let persisted =
            ow_remote::load_client_pairing(&serde_json::from_str(&raw).unwrap()).unwrap();
        assert!(approved.same_pairing(&persisted));
        assert!(saves.summary().is_none());
        assert!(
            saves
                .commit(id, &mut settings, &credentials, key, None)
                .is_err()
        );
    }

    #[test]
    fn stale_or_discarded_retry_never_installs_another_approval() {
        let mut saves = PairingSaves::default();
        let credentials = MemoryCredentialStore::new();
        let mut settings = AppSettings::default();
        let old = saves.stage(approval("Old", "A"), "old-key".into());
        let new = saves.stage(approval("New", "B"), "new-key".into());
        assert!(saves.discard(old).is_err());
        assert!(
            saves
                .commit(old, &mut settings, &credentials, "key", None)
                .is_err()
        );
        assert_eq!(saves.summary().unwrap().id, new);
        saves.discard(new).unwrap();
        assert!(
            saves
                .commit(new, &mut settings, &credentials, "key", None)
                .is_err()
        );
        assert!(settings.remote.remote_engine_client.is_none());
        assert!(
            !credentials
                .has(AppIdentity::openwhisper().credential_service, "key")
                .unwrap()
        );
    }
}
