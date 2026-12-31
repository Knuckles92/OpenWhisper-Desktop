//! Recovery after a host has consumed its invite or approved our device. Only
//! the original pairing can be committed, without another request to the host.
use super::{AppController, ControllerError, ControllerResult, PendingClientPairState};
use crate::bootstrap::save_settings_atomic;
use crate::phase8_dtos::{RemotePairingSave, RemoteStatusSummary};
use ow_core::{AppIdentity, AppSettings};
use ow_platform::credentials::CredentialStore;
use ow_remote::{
    ClientPairing, RemoteSpeechBackend, pairing::profile_credential, wire::format_address,
};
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
    active: Option<PendingClientPairState>,
    pending: Option<Approved>,
}

fn inactive() -> ControllerError {
    ControllerError::InvalidInput("This pairing is no longer waiting to be saved.".into())
}

impl PairingSaves {
    /// Reserve the attempt before any network wait. An older window may
    /// still be waiting for comparison digits or a host's final decision.
    pub(crate) fn begin(&mut self) -> String {
        self.stop_active();
        let request_id = format!("pair-{}", Uuid::new_v4());
        self.active = Some(PendingClientPairState {
            request_id: request_id.clone(),
            host_name: String::new(),
            address: String::new(),
            cancel_tx: None,
            result_rx: None,
        });
        request_id
    }

    pub(crate) fn request(&mut self, id: &str) -> ControllerResult<&mut PendingClientPairState> {
        self.active
            .as_mut()
            .filter(|p| p.request_id == id)
            .ok_or_else(|| {
                ControllerError::InvalidInput("This pairing request is no longer active.".into())
            })
    }

    pub(crate) fn cancel(&mut self, id: &str) {
        if self.active.as_ref().is_some_and(|p| p.request_id == id) {
            self.stop_active();
        }
    }

    fn stop_active(&mut self) {
        if let Some(tx) = self.active.take().and_then(|p| p.cancel_tx) {
            let _ = tx.send(());
        }
    }

    pub(crate) fn forget(&mut self) {
        self.stop_active();
        self.pending = None;
    }

    fn approve(
        &mut self,
        id: &str,
        pairing: ClientPairing,
        token: String,
    ) -> ControllerResult<Uuid> {
        self.request(id)?;
        self.active = None;
        Ok(self.stage(pairing, token))
    }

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

/// Use the same scoped Python and legacy Rust slots as the other paired
/// services. A locked credential store is different from a forgotten host.
pub(super) fn restore_speech_pairing(
    remote: &RemoteSpeechBackend,
    settings: &AppSettings,
    credentials: &dyn CredentialStore,
    key: &str,
    retry: bool,
) {
    let Some(client) = settings.remote.remote_engine_client.as_ref() else {
        remote.set_pairing(None);
        return;
    };
    if retry {
        credentials.retry_access();
    }
    if let Some(saved) = crate::remote_ai::saved_pairing(Some(client), credentials, key) {
        remote.set_pairing(Some(saved));
    } else if let Some(pairing) =
        ow_remote::load_client_pairing(&json!({"remote_engine_client":client}))
    {
        remote.set_missing_credential(&pairing.host_name);
    } else {
        remote.set_pairing(None);
    }
}

impl AppController {
    pub(crate) fn refresh_speech_pairing(&self) {
        // Snapshot only after acquiring the same guard as Save and Forget.
        // Release it before opening a socket. connect() takes its own snapshot
        // under the backend lock shared with set_pairing().
        let _saves = self.pairing_attempts();
        restore_speech_pairing(
            &self.speech_router.remote_backend(),
            &self.core_settings_snapshot(),
            self.credential_store.as_ref(),
            &profile_credential(&self.paths),
            true,
        );
    }

    pub(crate) fn pairing_attempts(&self) -> std::sync::MutexGuard<'_, PairingSaves> {
        self.pairing_saves
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn save_approved_pairing(
        &self,
        request_id: &str,
        pairing: ClientPairing,
        token: String,
    ) -> ControllerResult<()> {
        self.commit_pairing(|saves| saves.approve(request_id, pairing, token))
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
                saves.stop_active();
                self.credential_store.retry_access();
                Ok(id)
            })?;
        } else {
            self.pairing_attempts().discard(id)?;
        }
        Ok(self.emit_remote_status())
    }

    fn commit_pairing(
        &self,
        select: impl FnOnce(&mut PairingSaves) -> ControllerResult<Uuid>,
    ) -> ControllerResult<()> {
        // Serialize the key write, settings replacement and route change with
        // Forget. A late button press cannot commit a newer host's approval.
        let mut saves = self.pairing_attempts();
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
        self.meetings.speech.speech.revoke_host();
        self.speech_router
            .configure_remote_pairing(approved.pairing, approved.token);
        drop(saves);
        if selected {
            // The successful save already installed this exact credential.
            self.reload_configured_runtime(false);
        } else {
            self.emit_ui_event("openwhisper://settings-updated", json!(self.get_settings()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ow_platform::PlatformResult;
    use ow_platform::credentials::{CredentialStatus, MemoryCredentialStore};

    struct LockedStore(MemoryCredentialStore);

    impl CredentialStore for LockedStore {
        fn retry_access(&self) {
            self.0.set_available();
        }
        fn status(&self) -> CredentialStatus {
            self.0.status()
        }
        fn get(&self, service: &str, name: &str) -> PlatformResult<Option<String>> {
            self.0.get(service, name)
        }
        fn set(&self, _: &str, _: &str, _: &str) -> PlatformResult<()> {
            panic!("Reconnect must not overwrite a credential")
        }
        fn remove(&self, _: &str, _: &str) -> PlatformResult<bool> {
            panic!("Reconnect must not remove a credential")
        }
    }

    #[test]
    fn reconnect_recovers_a_legacy_python_host_after_unlock_and_respects_forget() {
        use std::sync::{Arc, RwLock};
        let credentials = LockedStore(MemoryCredentialStore::new());
        let key = "test_profile";
        let service = AppIdentity::openwhisper().credential_service;
        credentials
            .0
            .set(service, ow_remote::TOKEN_CREDENTIAL, "old-checkout-token")
            .unwrap();
        credentials.0.set_unavailable("private failure");
        let mut settings = AppSettings::default();
        settings.remote.remote_engine_client = Some(
            serde_json::from_value(json!({
                "host":"studio.local", "fingerprint":"a".repeat(64), "port":"47821"
            }))
            .unwrap(),
        );
        let remote = RemoteSpeechBackend::unpaired();
        // A deliberately empty live route store rejects the handshake before
        // opening a socket. Reaching it proves the speech worker has a token.
        let routes = ow_remote::HostRoutes::new(
            Arc::new(RwLock::new(AppSettings::default())),
            |_| panic!("must not persist a route"),
            || panic!("must not search the network"),
        );
        remote.set_connect_options(ow_remote::RemoteConnectOptions {
            routes: Some(Arc::new(routes)),
            ..Default::default()
        });
        restore_speech_pairing(&remote, &settings, &credentials, key, false);
        assert!(remote.connect().is_err());
        let status = remote.link_status();
        assert!(status.detail.contains("studio.local"));
        assert!(!status.detail.contains("private failure"));
        assert!(remote.retry_after().is_none());

        restore_speech_pairing(&remote, &settings, &credentials, key, true);
        assert!(remote.connect().is_err());
        assert!(
            remote
                .link_status()
                .detail
                .contains("paired computer changed")
        );
        credentials.0.set(service, key, "current-token").unwrap();
        restore_speech_pairing(&remote, &settings, &credentials, key, true);
        settings.replace_paired_client(None);
        restore_speech_pairing(&remote, &settings, &credentials, key, true);
        assert!(remote.connect().is_err());
        assert!(remote.link_status().detail.starts_with("Pair with a host"));
        assert_eq!(
            credentials.0.get(service, key).unwrap().as_deref(),
            Some("current-token")
        );
        assert_eq!(
            credentials
                .0
                .get(service, ow_remote::TOKEN_CREDENTIAL)
                .unwrap()
                .as_deref(),
            Some("old-checkout-token")
        );
    }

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
    fn only_the_latest_pairing_can_install_a_key_after_a_late_host_reply() {
        let mut saves = PairingSaves::default();
        let mut settings = AppSettings::default();
        let credentials = MemoryCredentialStore::new();
        let service = AppIdentity::openwhisper().credential_service;
        let first = saves.begin();
        let (cancel, mut canceled) = tokio::sync::oneshot::channel();
        saves.request(&first).unwrap().cancel_tx = Some(cancel);

        // A code or invite starts in a second window while the first is
        // still showing comparison digits. Its late Cancel is harmless.
        let next = saves.begin();
        assert_eq!(canceled.try_recv(), Ok(()));
        assert!(saves.request(&first).is_err());
        saves.cancel(&first);
        let approved = saves
            .approve(&next, approval("New", "B"), "new-key".into())
            .unwrap();
        saves
            .commit(approved, &mut settings, &credentials, "key", None)
            .unwrap();
        assert!(
            saves
                .approve(&first, approval("Old", "A"), "old-key".into())
                .is_err()
        );
        assert!(
            saves
                .approve(&next, approval("New", "B"), "duplicate".into())
                .is_err()
        );
        assert!(saves.summary().is_none());
        assert_eq!(settings.paired_fingerprint(), Some("B".repeat(64).as_str()));
        assert_eq!(
            credentials.get(service, "key").unwrap().as_deref(),
            Some("new-key")
        );
    }

    #[test]
    fn forgetting_while_waiting_cancels_the_prompt_and_blocks_late_key_storage() {
        let mut saves = PairingSaves::default();
        let previous = saves.stage(approval("Pending", "A"), "pending-key".into());
        let request = saves.begin();
        let (cancel, mut canceled) = tokio::sync::oneshot::channel();
        saves.request(&request).unwrap().cancel_tx = Some(cancel);
        saves.forget();
        assert_eq!(canceled.try_recv(), Ok(()));
        assert!(saves.discard(previous).is_err());
        assert!(
            saves
                .approve(&request, approval("Late", "B"), "late-key".into())
                .is_err()
        );
        assert!(saves.summary().is_none());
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
