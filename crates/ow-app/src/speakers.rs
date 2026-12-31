//! Desktop wiring for the on-device speaker model. The installer and session
//! preparation run off the UI thread. No download starts from a recording.

use crate::controller::AppController;
use ow_core::{catalog::component_id::ONNXRUNTIME_CPU, settings::MeetingSpeakerIdBackend};
use ow_meeting::asr::{MeetingAsrConfig, MeetingAsrWorker};
use ow_platform::{components::ReqwestHttpTransfer, speaker::SpeakerSetup};
use serde_json::json;

fn offline() -> bool {
    ow_core::hf_access::is_hf_hub_offline(std::env::var("HF_HUB_OFFLINE").ok().as_deref())
}

impl AppController {
    pub(crate) fn saved_meeting_worker(&self) -> Option<MeetingAsrWorker> {
        if self.client_only() {
            return None;
        }
        let m = self.core_settings_snapshot().meetings;
        let worker = MeetingAsrWorker::new(
            self.speech_router.local_backend(),
            MeetingAsrConfig::for_rerun(&m),
        );
        Some(
            if m.meeting_speaker_id_backend == MeetingSpeakerIdBackend::Off {
                worker
            } else {
                worker.with_local_speakers(self.speaker_embedder.clone())
            },
        )
    }

    pub fn speaker_setup(&self) -> SpeakerSetup {
        if let Err(err) = self.require_local_models() {
            return SpeakerSetup {
                model_ready: false,
                runtime_ready: false,
                download_bytes: 0,
                requires_consent: false,
                blocked: Some(err.to_string()),
            };
        }
        let mut status = self.speaker_files.status(
            self.core_settings_snapshot().speech.hf_access_policy,
            offline(),
        );
        if status.model_ready
            && status.runtime_ready
            && let Err(err) = self.speaker_embedder.prepare()
        {
            status.blocked = Some(format!("Speaker identification could not start. {err}"));
        }
        status
    }

    pub fn install_speaker_model(&self, consent: bool) -> Result<SpeakerSetup, String> {
        self.require_local_models().map_err(|e| e.to_string())?;
        let _claim = self
            .model_jobs
            .local(ONNXRUNTIME_CPU)
            .ok_or_else(|| "The speaker runtime is already being updated.".to_owned())?;
        let client = ReqwestHttpTransfer::new().map_err(|e| e.to_string())?;
        self.speaker_files.install(&client, self.core_settings_snapshot().speech.hf_access_policy,
            offline(), consent, &self.root_platform_cancel, |phase, done, total| {
                self.event_emitter.emit("speaker:progress", json!({
                    "bytesDownloaded":done, "totalBytes": total,
                    "installing": !matches!(phase, ow_platform::components::DownloadPhase::Downloading),
                }));
            }).map_err(|e| e.to_string())?;
        let status = self.speaker_setup();
        if let Some(reason) = status.blocked {
            return Err(reason);
        }
        Ok(status)
    }
}
