//! Desktop-only bridge for browsing copies kept by the current pairing.

use ow_core::host_records::HostedKind;
use ow_db::host_index;
use ow_remote::record_browser::{RecordBrowser, pairing_scope};
use serde::Serialize;

use crate::controller::{
    AppController, ControllerError, ControllerResult, UiHistoryEntry, UiMeetingDetail,
    UiMeetingSummary, db_history_to_ui,
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PairedRecordList {
    pub scope: String,
    pub host: String,
    pub dictations: Vec<UiHistoryEntry>,
    pub meetings: Vec<UiMeetingSummary>,
    pub recordings: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PairedMeeting {
    pub detail: UiMeetingDetail,
    pub has_audio: bool,
}

impl AppController {
    async fn paired_records(&self, scope: &str) -> ControllerResult<RecordBrowser<'_>> {
        let (pair, token) = self
            .load_active_remote_pairing_and_token()
            .ok_or_else(|| ControllerError::NotFound("No computer is paired.".into()))?;
        Ok(self
            .manual_record_sync
            .browse(&pair, &token, Some(scope))
            .await?)
    }

    fn check_record_pairing(&self, scope: &str) -> ControllerResult<()> {
        if self
            .load_active_remote_pairing_and_token()
            .is_some_and(|(pair, _)| pairing_scope(&pair) == scope)
        {
            Ok(())
        } else {
            Err(ControllerError::InvalidInput(
                "The paired computer changed. Refresh the list and try again.".into(),
            ))
        }
    }

    pub async fn list_paired_records(
        &self,
        kind: HostedKind,
        query: &str,
        limit: usize,
    ) -> ControllerResult<Option<PairedRecordList>> {
        let Some((pair, token)) = self.load_active_remote_pairing_and_token() else {
            return Ok(None);
        };
        let browser = self.manual_record_sync.browse(&pair, &token, None).await?;
        let rows = browser.list(kind, query, limit).await?;
        self.check_record_pairing(&browser.scope)?;
        let mut list = PairedRecordList {
            scope: browser.scope,
            host: browser.name,
            dictations: vec![],
            meetings: vec![],
            recordings: vec![],
        };
        for row in rows {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            match kind {
                HostedKind::Dictation => {
                    let entry = host_index::preview_dictation(id, &row)?;
                    if row["has_audio"] == true {
                        list.recordings.push(id.into());
                    }
                    list.dictations.push(db_history_to_ui(entry));
                }
                HostedKind::Meeting => {
                    let m = host_index::preview_card(id, &row)?;
                    list.meetings
                        .push(self.meeting_summary(&m, 0, 0, false, true));
                }
            }
        }
        Ok(Some(list))
    }

    pub async fn get_paired_meeting(
        &self,
        scope: &str,
        id: &str,
    ) -> ControllerResult<PairedMeeting> {
        let browser = self.paired_records(scope).await?;
        let (doc, has_audio) = browser.meeting(id).await?;
        let (meeting, repo) = host_index::preview_meeting(&doc)?;
        let detail = self.meeting_detail_from(meeting, &repo, true)?;
        self.check_record_pairing(scope)?;
        Ok(PairedMeeting { detail, has_audio })
    }

    pub async fn paired_audio(
        &self,
        scope: &str,
        kind: HostedKind,
        id: &str,
    ) -> ControllerResult<ow_remote::record_browser::PreviewAudio> {
        let browser = self.paired_records(scope).await?;
        let audio = browser
            .audio(kind, id, ow_meeting::playback::render_mono)
            .await?;
        self.check_record_pairing(scope)?;
        Ok(audio)
    }

    pub async fn delete_paired_record(
        &self,
        scope: &str,
        kind: HostedKind,
        id: &str,
    ) -> ControllerResult<bool> {
        let browser = self.paired_records(scope).await?;
        self.check_record_pairing(scope)?;
        let deleted = browser.delete(kind, id).await?;
        if deleted && kind == HostedKind::Dictation {
            self.dictation.recent.forget(id);
        }
        Ok(deleted)
    }
}
