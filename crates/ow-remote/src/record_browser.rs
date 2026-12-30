//! Browse this device's copies on its paired host. Independent of the
//! time-limited direct history channel, which reads a different computer's data.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ow_core::host_records::HostedKind;
use serde_json::{Value, json};
use tempfile::TempPath;

use crate::records::{ManualRecordSync, RecordRequestGuard, safe_record_id, sha256_bytes};
use crate::{ClientPairing, RemoteConnection, RemoteError, record_download};

pub type PreviewAudio = Arc<TempPath>;

type Result<T> = std::result::Result<T, RemoteError>;

#[derive(Default)]
pub(crate) struct BrowserState {
    unavailable: Mutex<Option<(String, Instant)>>,
    // Keep only the most recent complete
    // download and serialize double clicks, including across desktop views.
    recording: tokio::sync::Mutex<Option<CachedTrack>>,
}

struct CachedTrack {
    scope: String,
    kind: HostedKind,
    id: String,
    manifest_digest: String,
    track: Option<(String, u64)>,
    file: Arc<TempPath>,
}

/// Same identity as ClientPairing::same_pairing, without exposing device
/// credentials, addresses or certificate details to the webview.
pub fn pairing_scope(pairing: &ClientPairing) -> String {
    sha256_bytes(
        json!([
            pairing.fingerprint,
            pairing.device_id,
            pairing.paired_at,
            pairing.via
        ])
        .to_string()
        .as_bytes(),
    )
}

pub struct RecordBrowser<'a> {
    _guard: RecordRequestGuard<'a>,
    state: &'a BrowserState,
    pub scope: String,
    pub name: String,
    connection: RemoteConnection,
}

impl ManualRecordSync {
    /// Listings may retry after 30s. A record action is always tied to
    /// the pairing that supplied its card, including after a re-pair.
    pub async fn browse<'a>(
        &'a self,
        pairing: &ClientPairing,
        token: &str,
        expected: Option<&str>,
    ) -> Result<RecordBrowser<'a>> {
        let scope = pairing_scope(pairing);
        if expected.is_some_and(|old| old != scope) {
            return Err(RemoteError::InvalidInput(
                "The paired computer changed. Refresh the list and try again.".into(),
            ));
        }
        let _guard = self
            .gate
            .request()
            .map_err(|busy| RemoteError::RecordsBusy(busy.0))?;
        let name = pairing.name_for("");
        let unavailable =
            || RemoteError::HistoryUnavailable(format!("{name} isn't reachable right now."));
        let state = &self.browser;
        let lock = || {
            state
                .unavailable
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        if expected.is_none()
            && lock()
                .as_ref()
                .is_some_and(|(key, at)| key == &scope && at.elapsed() < Duration::from_secs(30))
        {
            return Err(unavailable());
        }
        let connection = match tokio::time::timeout(
            Duration::from_secs(8),
            RemoteConnection::connect(pairing, token, self.options.clone()),
        )
        .await
        {
            Ok(Ok(conn)) => conn,
            _ => {
                *lock() = Some((scope, Instant::now()));
                return Err(unavailable());
            }
        };
        *lock() = None;
        Ok(RecordBrowser {
            _guard,
            state,
            scope,
            name,
            connection,
        })
    }
}

impl RecordBrowser<'_> {
    pub async fn list(&self, kind: HostedKind, query: &str, limit: usize) -> Result<Vec<Value>> {
        // false means new uploads are disabled. Previously stored files
        // are still accessible. Legacy hosts omit the capability entirely.
        if self.connection.ready()["capabilities"]
            .get("records")
            .is_none()
        {
            return Ok(Vec::new());
        }
        record_download::summaries(&self.connection, kind, query, limit).await
    }

    /// Return only record.json. Never transfer media just to read a transcript.
    pub async fn meeting(&self, id: &str) -> Result<(Value, bool, bool)> {
        safe_record_id(id)?;
        let doc = record_download::download(&self.connection, HostedKind::Meeting, id).await?;
        Ok((
            doc.manifest,
            doc.audio.is_some() || !doc.chunks.is_empty(),
            !doc.screenshots.is_empty(),
        ))
    }

    /// Fetch the document and optional playable recording from one export.
    /// Never let a second records_open pair newer audio with an older transcript.
    pub async fn checkout_meeting(
        &self,
        id: &str,
        include_audio: bool,
        include_screenshots: bool,
        root: &std::path::Path,
        render: ow_core::meeting_audio::MixMeeting,
    ) -> Result<(Value, Option<tempfile::TempDir>)> {
        safe_record_id(id)?;
        let mut cached = self.state.recording.lock().await;
        let doc = record_download::download(&self.connection, HostedKind::Meeting, id).await?;
        if !include_audio && !include_screenshots {
            return Ok((doc.manifest, None));
        }
        tokio::fs::create_dir_all(root).await?;
        let staged = tempfile::Builder::new()
            .prefix("m_")
            .rand_bytes(24)
            .tempdir_in(root)?;
        if include_screenshots {
            record_download::save_screenshots(&self.connection, id, &doc, staged.path()).await?;
        }
        if !include_audio {
            return Ok((doc.manifest, Some(staged)));
        }
        let manifest = doc.manifest.clone();
        let recording = self
            .audio_from(HostedKind::Meeting, id, doc, render, &mut cached)
            .await?;
        tokio::fs::copy(recording.as_ref(), staged.path().join("meeting-mix.wav")).await?;
        Ok((manifest, Some(staged)))
    }

    pub async fn audio(
        &self,
        kind: HostedKind,
        id: &str,
        render: ow_core::meeting_audio::MixMeeting,
    ) -> Result<Arc<TempPath>> {
        safe_record_id(id)?;
        let mut cached = self.state.recording.lock().await;
        // Ask the host to confirm ownership and the current manifest on each
        // play. A deleted record or an expired grant must not replay from disk.
        let doc = record_download::download(&self.connection, kind, id).await?;
        self.audio_from(kind, id, doc, render, &mut cached).await
    }

    async fn audio_from(
        &self,
        kind: HostedKind,
        id: &str,
        doc: record_download::Download,
        render: ow_core::meeting_audio::MixMeeting,
        cached: &mut Option<CachedTrack>,
    ) -> Result<PreviewAudio> {
        if doc.audio.is_none() && doc.chunks.is_empty() {
            return Err(RemoteError::NotFound(
                "No recording is available on this computer.".into(),
            ));
        }
        let manifest_digest = doc.manifest_digest();
        if let Some(track) = cached.as_ref()
            && track.scope == self.scope
            && track.kind == kind
            && track.id == id
            && track.manifest_digest == manifest_digest
            && track.track == doc.audio
            && track.file.is_file()
        {
            return Ok(Arc::clone(&track.file));
        }
        let track = doc.audio.clone();
        let file = Arc::new(if let Some((name, size)) = &track {
            let size = *size;
            if !record_download::wav_size(size) {
                return Err(RemoteError::InvalidInput(
                    "Invalid WAV recording size.".into(),
                ));
            }
            record_download::recording(
                &self.connection,
                kind,
                id,
                name,
                size,
                &std::env::temp_dir(),
            )
            .await?
        } else {
            record_download::mix_download(&self.connection, id, doc, render).await?
        });
        *cached = Some(CachedTrack {
            scope: self.scope.clone(),
            kind,
            id: id.into(),
            manifest_digest,
            track,
            file: Arc::clone(&file),
        });
        Ok(file)
    }

    pub async fn delete(&self, kind: HostedKind, id: &str) -> Result<bool> {
        safe_record_id(id)?;
        let reply = self
            .connection
            .request(
                "records_delete",
                json!({"kind":kind.name(),"record_id":id}),
                &[],
                Some(Duration::from_secs(60)),
            )
            .await?;
        let deleted = reply["deleted"]
            .as_bool()
            .ok_or_else(|| RemoteError::Protocol("Invalid record deletion response.".into()))?;
        let mut cached = self.state.recording.lock().await;
        if cached
            .as_ref()
            .is_some_and(|t| t.scope == self.scope && t.kind == kind && t.id == id)
        {
            *cached = None;
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_pairing_and_backup_are_rejected_before_connecting() {
        let mut host:ClientPairing=serde_json::from_value(json!({"host":"localhost","port":1,"fingerprint":"test","host_name":"Desk","device_id":"device","paired_at":"first"})).unwrap();
        let scope = pairing_scope(&host);
        host.host = "new address".to_owned();
        assert_eq!(scope, pairing_scope(&host));
        host.paired_at = "second".to_owned();
        let sync = ManualRecordSync::new();
        assert!(matches!(
            sync.browse(&host, "", Some(&scope)).await,
            Err(RemoteError::InvalidInput(_))
        ));
        let _pause = sync.pause_for_backup(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            sync.browse(&host, "", None).await,
            Err(RemoteError::RecordsBusy(_))
        ));
    }
}
