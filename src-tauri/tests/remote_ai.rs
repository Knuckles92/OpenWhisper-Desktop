//! Two copies of the app, one doing AI work for the other over real loopback TLS.

mod common;

use std::sync::Arc;

use common::{TestHarness, build_harness};
use openwhisper_app_lib::controller::AppController;
use openwhisper_app_lib::servers::ServerPortOverrides;
use ow_ai::llm::client::MockLlmClient;
use ow_core::host_jobs::HostJob;
use ow_meeting::consent::ConsentDecision;
use serde_json::json;

struct Pair {
    host: Arc<AppController>,
    emitter: Arc<openwhisper_app_lib::controller::RecordingEventEmitter>,
    audio: Arc<ow_meeting::capture::FakeMeetingAudioPort>,
    host_llm: Arc<MockLlmClient>,
    host_speech: Arc<ow_engine::backend::FakeSpeechBackend>,
    here_speech: Arc<ow_engine::backend::FakeSpeechBackend>,
    here: Arc<AppController>,
    here_llm: Arc<MockLlmClient>,
    _dirs: [tempfile::TempDir; 2],
}

fn own(harness: TestHarness) -> (Arc<AppController>, Arc<MockLlmClient>, tempfile::TempDir) {
    (Arc::new(harness.controller), harness.llm, harness._temp)
}

fn patch(ctrl: &AppController, values: serde_json::Value) {
    ctrl.patch_core_settings(values.as_object().unwrap())
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn desktop_update_reserves_local_and_shared_speech_until_cancel_or_stop() {
    let (host, _, _dir) = own(build_harness(vec![]));
    assert_eq!(
        host.desktop_update_status(),
        json!({"running": false, "engine_ready": false})
    );
    assert_eq!(
        host.prepare_desktop_update(),
        json!({"reason": "Speech sharing is off"})
    );
    assert!(!host.cancel_desktop_update("missing"));
    host.servers().set_port_overrides(ServerPortOverrides {
        remote_host_port: Some(0),
        ..Default::default()
    });
    host.set_remote_host_mode(true).await.unwrap();
    let idle = host.desktop_update_status();
    assert_eq!(
        idle,
        json!({
            "running": true, "engine_ready": true, "maintenance": false,
            "recordings": 0, "requests": 0, "untracked_clients": 0, "reconnecting_recording": false,
        })
    );
    let busy = json!({"reason": "RustyWhisper is in use on this computer"});
    let backup = host
        .backup_gate()
        .try_acquire_backup(ow_db::BackupOperation::Backup)
        .unwrap();
    assert_eq!(host.prepare_desktop_update(), busy);
    drop(backup);
    let job = host
        .speech_scheduler()
        .try_acquire_lease(
            ow_engine::scheduler::SpeechLane::Dictation,
            "active",
            Default::default(),
        )
        .unwrap();
    assert_eq!(host.prepare_desktop_update(), busy);
    drop(job);
    let held = host.prepare_desktop_update();
    assert_eq!(held["expires_in"], 60.0);
    let token = held["token"].as_str().unwrap();
    assert_eq!(token.len(), 32);
    assert_eq!(host.desktop_update_status()["maintenance"], true);
    assert_eq!(host.desktop_update_status()["engine_ready"], false);
    assert_eq!(
        host.prepare_desktop_update()["reason"],
        "Another update already reserved the host"
    );
    assert!(!host.cancel_desktop_update("wrong"));
    assert!(
        host.start_dictation()
            .unwrap_err()
            .to_string()
            .contains("preparing an update")
    );
    assert!(host.start_meeting("Meeting".into(), false).await.is_err());
    assert!(host.start_walkthrough("Steps".into()).is_err());
    assert!(host.start_mic_test(None).is_err());
    assert!(host.cancel_desktop_update(token));
    assert!(!host.cancel_desktop_update(token));
    assert!(host.backup_gate().is_idle());
    assert_eq!(host.desktop_update_status(), idle);
    assert!(host.prepare_desktop_update()["token"].is_string());
    host.set_remote_host_mode(false).await.unwrap();
    assert!(host.backup_gate().is_idle());
}

async fn pair() -> Pair {
    let server = build_harness(vec![]);
    let host_speech = server.speech.clone();
    let (host, host_llm, dir_a) = own(server);
    let client = build_harness(vec![ConsentDecision::Approved]);
    let emitter = client.emitter.clone();
    let audio = client.meeting_audio.clone();
    let here_speech = client.speech.clone();
    let (here, here_llm, dir_b) = own(client);
    host.servers().set_port_overrides(ServerPortOverrides {
        history_api_port: Some(0),
        mcp_port: Some(0),
        remote_host_port: Some(0),
        meeting_dashboard_port: Some(0),
        invite_port: Some(0),
    });
    // The host cleans text up with a model on its own computer.
    host.apply_cleanup_runner("ollama".into(), "small".into(), None, false)
        .unwrap();
    let status = host.set_remote_host_mode(true).await.unwrap();
    let code = host.generate_remote_pair_code().unwrap().code;
    let address = format!("127.0.0.1:{}", status.host_bind_port);
    let paired = here
        .request_remote_pair(address, None, Some(code), None)
        .await
        .unwrap();
    assert_eq!(paired.status, "paired");
    Pair {
        emitter,
        audio,
        host,
        host_llm,
        host_speech,
        here_speech,
        here,
        here_llm,
        _dirs: [dir_a, dir_b],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paired_meeting_checkout_and_explicit_resend_preserve_source_and_local_edits() {
    let p = pair().await;
    p.host.servers().set_remote_host_keep_records(true);
    let source = p
        .here
        .start_meeting("Planning".into(), false)
        .await
        .unwrap()
        .id;
    p.here.stop_meeting(&source).await.unwrap();
    let dir = p.here.save_folders().meetings.join(&source);
    std::fs::create_dir_all(&dir).unwrap();
    ow_audio::wav::write_wav_16k_mono_i16(&dir.join("meeting-mix.wav"), &[22; 1600]).unwrap();
    p.here
        .meetings_repo()
        .add_segment(ow_db::NewMeetingSegment {
            meeting_id: source.clone(),
            seq: 1,
            text: "A saved local decision".into(),
            end_ms: 100,
            channel: Some("mic".into()),
            ..Default::default()
        })
        .unwrap();
    let scope = p.here.get_remote_status().paired_scope.unwrap();
    let send = |id: &str, audio| {
        p.here
            .transfer_remote_records_for(Some(&scope), vec![id.to_owned()], "meeting", audio)
            .unwrap()
    };
    assert!(
        p.here
            .transfer_remote_records_for(Some("old"), vec![source.clone()], "meeting", true)
            .is_err()
    );
    assert!(
        p.here
            .bring_back_remote_dictations_for(Some("old"))
            .is_err()
    );
    let sent = send(&source, true);
    assert_eq!(sent.transferred, 1, "{}", sent.message);
    assert!(p.here.delete_meeting(&source).unwrap());
    let preview = p.here.get_paired_meeting(&scope, &source).await.unwrap();
    assert!(preview.has_audio && preview.editable_id.is_none());
    assert!(
        p.here
            .checkout_paired_meeting("old", &source, true, false)
            .await
            .is_err()
    );
    let backup = p
        .here
        .backup_gate()
        .try_acquire_backup(ow_db::BackupOperation::Backup)
        .unwrap();
    assert!(
        p.here
            .checkout_paired_meeting(&scope, &source, true, false)
            .await
            .is_err()
    );
    drop(backup);
    let copy = p
        .here
        .checkout_paired_meeting(&scope, &source, true, false)
        .await
        .unwrap();
    assert_ne!(copy.id, source);
    assert_eq!(copy.segments[0].text, "A saved local decision");
    assert!(copy.origin_device_name.is_none());
    let wav = std::path::PathBuf::from(copy.audio_path.unwrap());
    assert!(wav.starts_with(p.here.save_folders().meetings.join(&copy.id)));
    assert_eq!(
        ow_audio::wav::read_wav_as_16k_mono_i16(&wav).unwrap(),
        vec![22; 1600]
    );
    let edit = serde_json::from_value(json!({"title":"Client edit"})).unwrap();
    p.here.update_meeting(&copy.id, edit).unwrap().unwrap();
    let repeated = p
        .here
        .checkout_paired_meeting(&scope, &source, false, false)
        .await
        .unwrap();
    assert_eq!(repeated.id, copy.id);
    assert_eq!(repeated.title, "Client edit");
    let preview = p.here.get_paired_meeting(&scope, &source).await.unwrap();
    assert_eq!(preview.editable_id.as_deref(), Some(copy.id.as_str()));
    assert_eq!(preview.detail.title, "Planning");
    assert_eq!(p.host.list_meetings().unwrap().len(), 1);
    assert_eq!(send(&copy.id, false).transferred, 1);
    let sent = p.here.get_paired_meeting(&scope, &copy.id).await.unwrap();
    assert_eq!(sent.detail.title, "Client edit");
    assert!(!sent.has_audio);
    assert!(
        p.here
            .get_paired_meeting(&scope, &source)
            .await
            .unwrap()
            .has_audio
    );
    assert!(p.here.delete_meeting(&copy.id).unwrap());
    let text = p
        .here
        .checkout_paired_meeting(&scope, &source, false, false)
        .await
        .unwrap();
    assert!(!text.has_audio && text.audio_path.is_none() && !text.has_recording_folder);
    assert_ne!(text.id, copy.id);
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn only_explicit_recording_transfers_include_meeting_screenshots() {
    let p = pair().await;
    p.host.servers().set_remote_host_keep_records(true);
    let id = p
        .here
        .start_meeting("Source".into(), false)
        .await
        .unwrap()
        .id;
    let target = p.here.begin_meeting_screenshot(&id).unwrap();
    let png = ow_walkthrough::snap::RgbaImage::from_rgba(1, 1, vec![0, 0, 255, 255])
        .unwrap()
        .to_png_bytes()
        .unwrap();
    let shot = p.here.keep_meeting_screenshot(&target, &png).unwrap();
    p.here.stop_meeting(&id).await.unwrap();
    let dir = p.here.save_folders().meetings.join(&id);
    std::fs::write(dir.join("private.png"), &png).unwrap();
    std::fs::write(dir.join("snap-bad.png"), &png).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        dir.join("private.png"),
        dir.join(format!("snap-000000012-{}.png", "e".repeat(32))),
    )
    .unwrap();
    let saved = p.here.meetings_repo().get(&id).unwrap().unwrap();
    for media in [false, true] {
        let export = ow_db::remote_records::meeting(p.here.meetings_repo(), &saved, media).unwrap();
        let images: Vec<_> = export
            .files
            .keys()
            .filter(|s| s.ends_with(".png"))
            .collect();
        assert_eq!(images.len(), usize::from(media));
        assert_eq!(export.manifest.to_string().contains(&shot.id), media);
        let result = p
            .here
            .transfer_remote_records(vec![id.clone()], "meeting", media)
            .unwrap();
        assert_eq!(result.transferred, 1, "{}", result.message);
        let stored = p.host.list_meetings().unwrap().pop().unwrap();
        assert!(p.host.begin_meeting_screenshot(&stored.id).is_err());
        let shots = p.host.list_meeting_screenshots(&stored.id).unwrap();
        let scope = p.here.get_remote_status().paired_scope.unwrap();
        let remote = p.here.get_paired_meeting(&scope, &id).await.unwrap();
        assert_eq!(remote.has_screenshots, media);
        if media {
            let saved_copy = p
                .here
                .checkout_paired_meeting(&scope, &id, false, true)
                .await
                .unwrap();
            assert!(saved_copy.has_recording_folder && !saved_copy.has_audio);
            assert_eq!(
                p.here.list_meeting_screenshots(&saved_copy.id).unwrap(),
                vec![shot.clone()]
            );
            assert_eq!(
                p.here
                    .read_meeting_screenshot(&saved_copy.id, &shot.id)
                    .unwrap(),
                png
            );
            assert_eq!(shots, vec![shot.clone()]);
            assert_eq!(
                p.host
                    .read_meeting_screenshot(&stored.id, &shot.id)
                    .unwrap(),
                png
            );
            assert!(p.host.delete_meeting(&stored.id).unwrap());
            assert!(
                p.host
                    .read_meeting_screenshot(&stored.id, &shot.id)
                    .is_err()
            );
            assert_eq!(p.here.read_meeting_screenshot(&id, &shot.id).unwrap(), png);
        } else {
            assert!(shots.is_empty());
        }
    }
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn saved_meeting_recovery_and_retry_stay_local_with_remote_dictation() {
    use ow_meeting::capture::{AudioChannel, AudioFrame, MeetingSpool};

    let p = pair().await;
    let mut route = change(&p);
    route.dictation = true;
    route.meetings = false;
    p.here.move_remote_routes(route).await.unwrap();
    assert_eq!(p.here.get_settings().selected_backend, "remote");
    let id = "m_saved_audio";
    let spool =
        MeetingSpool::open(&p.here.save_folders().meetings, id, "Local recovery", true).unwrap();
    spool
        .write_chunk(&AudioFrame {
            channel: AudioChannel::Me,
            start_s: 3.25,
            end_s: 4.25,
            samples_16k: vec![0.25; 16_000],
        })
        .unwrap();
    drop(spool);
    p.here_speech.set_responder(|_, _| {
        Ok(ow_engine::Transcript {
            text: "Restored using local speech".into(),
            ..Default::default()
        })
    });
    let recovered = p.here.resolve_recoverable_meeting(id, "recover").unwrap();
    assert!(recovered.ok, "{}", recovered.message);
    let rows = p.here.meetings_repo().list_segments(id).unwrap();
    assert_eq!(rows[0].text, "Restored using local speech");
    assert_eq!(rows[0].start_ms, 3250);
    let result = p.here.rerun_meeting_step(id, "retranscribe").await.unwrap();
    assert!(result.ok, "{}", result.message);
    let after = p.here.meetings_repo().list_segments(id).unwrap();
    assert_eq!(rows[0].id, after[0].id);
    assert_eq!(p.here_speech.transcribe_calls(), 2);
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    assert_eq!(p.here.get_settings().selected_backend, "remote");
    p.host.set_remote_host_mode(false).await.unwrap();
}

fn change(p: &Pair) -> ow_core::host_jobs::RouteChange {
    ow_core::host_jobs::RouteChange {
        fingerprint: p.here.get_remote_status().paired_fingerprint.unwrap(),
        to_host: true,
        dictation: false,
        meetings: true,
        ai: vec![],
        meeting_services: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn send_all_checks_the_paired_host_and_current_offers_and_leaves_storage_alone() {
    let p = pair().await;
    let mut batch = change(&p);
    batch.dictation = true;
    batch.ai.push(HostJob::TextCleanup);
    let before = p.here.core_settings_snapshot();
    assert!(p.here.move_remote_routes(batch.clone()).await.is_err());
    assert_eq!(p.here.core_settings_snapshot(), before);
    patch(
        &p.host,
        json!({"remote_host_text_cleanup":true, "remote_host_keep_records":true}),
    );
    let mut stale = batch.clone();
    stale.fingerprint = "other".into();
    assert!(p.here.move_remote_routes(stale).await.is_err());
    let jobs = p.here.get_remote_jobs().await;
    assert_eq!(jobs.fingerprint, batch.fingerprint);
    assert!(!jobs.engine.is_empty());
    p.here.move_remote_routes(batch.clone()).await.unwrap();
    let after = p.here.core_settings_snapshot();
    assert_eq!(after.speech.selected_model, "remote");
    assert!(after.meeting_on_host());
    assert!(HostJob::TextCleanup.on_host(&after));
    assert!(!HostJob::FastJudgments.on_host(&after));
    assert_eq!(
        after.remote.remote_host_keep_records,
        before.remote.remote_host_keep_records
    );
    assert_eq!(
        json!(after)["remote_records_location"],
        json!(before)["remote_records_location"]
    );
    assert!(p.here.get_remote_status().connected);
    batch.to_host = false;
    p.here.move_remote_routes(batch).await.unwrap();
    let restored = p.here.core_settings_snapshot();
    assert_eq!(restored.speech.selected_model, before.speech.selected_model);
    assert!(!restored.meeting_on_host());
    assert!(!HostJob::TextCleanup.on_host(&restored));
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn meeting_connection_test_only_checks_a_selected_compatible_host_without_recording() {
    use ow_engine::backend::{ModelLoadConfig, SpeechBackend};
    let p = pair().await;
    assert!(p.here.test_meeting_connection().await.is_err());
    patch(
        &p.here,
        json!({"meeting_speech_separate":true, "meeting_asr_source":"remote"}),
    );
    let before = p.here.core_settings_snapshot();
    let status = p.here.test_meeting_connection().await.unwrap();
    assert!(status.contains("Parakeet"), "{status}");
    assert_eq!(p.here.core_settings_snapshot(), before);
    let unsupported = ow_core::catalog::SPEECH_MODELS
        .iter()
        .find(|m| !m.meeting_supported)
        .unwrap();
    p.host_speech
        .load_model(ModelLoadConfig {
            model_key: unsupported.key.into(),
            ..Default::default()
        })
        .unwrap();
    let problem = p.here.test_meeting_connection().await.unwrap_err();
    assert!(problem.contains("does not support meetings"), "{problem}");
    p.here.forget_remote_host().unwrap();
    assert!(p.here.test_meeting_connection().await.is_err());
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    assert_eq!(p.here_speech.transcribe_calls(), 0);
    assert_eq!(p.here.desktop_consent_gate().pending_count(), 0);
    assert!(!p.here.meeting_engine().is_active());
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn meetings_use_a_separate_host_only_after_per_meeting_approval() {
    use ow_meeting::capture::{AudioChannel, AudioFrame};
    use std::time::Duration;
    let p = pair().await;
    p.here.move_remote_routes(change(&p)).await.unwrap();
    assert_ne!(p.here.get_settings().selected_backend, "remote");
    let id = p.here.open_meeting_setup().unwrap();
    let setup = p.here.inspect_meeting_setup(id.clone()).await.unwrap();
    assert!(setup.remote && setup.speech_error.is_none(), "{setup:?}");
    assert!(setup.missing.is_empty());
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    assert_eq!(p.here.desktop_consent_gate().pending_count(), 0);
    p.here.close_meeting_setup(&id, false).unwrap();
    p.host_speech.set_responder(|_, _| {
        Ok(ow_engine::Transcript {
            text: "Speech from the paired host".into(),
            ..Default::default()
        })
    });
    let mut previous = String::new();
    p.here_speech.set_responder(|_, _| {
        Ok(ow_engine::Transcript {
            text: "Saved audio on this computer".into(),
            ..Default::default()
        })
    });
    for (allow, redecode) in [(false, false), (true, false), (false, true), (true, true)] {
        patch(&p.here, json!({"meeting_end_redecode": redecode}));
        let host_calls = p.host_speech.transcribe_calls();
        let local_calls = p.here_speech.transcribe_calls();
        let here = p.here.clone();
        let start = tokio::spawn(async move { here.start_meeting("Standup".into(), false).await });
        let request = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some((_, req)) = p
                    .emitter
                    .events()
                    .into_iter()
                    .rev()
                    .find(|(_, data)| data["kind"] == "remote_meeting_audio")
                    .filter(|(_, data)| {
                        data["requestId"] != previous
                            && p.here.desktop_consent_gate().pending_count() == 1
                    })
                {
                    break req;
                }
                assert!(!start.is_finished(), "meeting finished before approval");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!p.here.meeting_engine().is_active());
        assert!(
            request["destination"]
                .as_str()
                .unwrap()
                .contains(&p.here.get_remote_status().paired_host_name.unwrap())
        );
        previous = request["requestId"].as_str().unwrap().into();
        assert!(p.here.respond_consent(&previous, allow).ok);
        let result = start.await.unwrap();
        if !allow {
            assert!(result.is_err());
            assert!(!p.here.meeting_engine().is_active());
            continue;
        }
        let meeting = result.unwrap();
        assert_eq!(
            p.host.prepare_desktop_update(),
            json!({"reason":"A connected client cannot report its recording state"})
        );
        assert!(p.audio.push_frame(AudioFrame {
            channel: AudioChannel::Me,
            samples_16k: vec![0.3; 48000],
            start_s: 0.,
            end_s: 3.
        }));
        for _ in 0..300 {
            if !p
                .here
                .meetings_repo()
                .list_segments(&meeting.id)
                .unwrap()
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let done = p.here.stop_meeting(&meeting.id).await.unwrap().unwrap();
        assert_eq!(p.host_speech.transcribe_calls(), host_calls + 1);
        assert_eq!(
            p.here_speech.transcribe_calls(),
            local_calls + usize::from(redecode)
        );
        assert_eq!(
            done.segments[0].text,
            if redecode {
                "Saved audio on this computer"
            } else {
                "Speech from the paired host"
            }
        );
    }
    p.here.forget_remote_host().unwrap();
    assert!(!p.here.core_settings_snapshot().meeting_on_host());
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_live_meeting_refuses_a_different_model_and_does_not_replay_audio() {
    use ow_engine::backend::{ModelLoadConfig, SpeechBackend};
    use ow_remote::backend::MeetingConnection;
    use std::time::Duration;
    let p = pair().await;
    let (pairing, token) = openwhisper_app_lib::remote_ai::pairing_of(&p.here)().unwrap();
    let link = MeetingConnection::open(pairing, token).unwrap();
    let original = link.runtime_info().model_key.unwrap();
    let changed = |model: &str| {
        p.host_speech
            .load_model(ModelLoadConfig {
                model_key: model.into(),
                model_label: model.into(),
                ..Default::default()
            })
            .unwrap();
        p.host.servers().remote_engine_changed();
    };
    let offline = || async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while link.runtime_info().state == ow_engine::backend::ReadyState::Ready {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("host change should close the existing connection");
    };
    changed("another-model");
    offline().await;
    let err = link
        .transcribe(&[0.3; 1600], &Default::default(), None)
        .unwrap_err();
    assert!(
        err.to_string().contains("changed its speech model"),
        "{err}"
    );
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    changed(&original);
    offline().await;
    link.ensure_ready().unwrap();
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    link.revoke();
    assert!(link.ensure_ready().is_err());
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairing_management_renames_both_sides_and_closing_a_code_invalidates_it() {
    let p = pair().await;
    let id = p.host.get_remote_status().connected_clients[0].id.clone();
    let status = p
        .host
        .rename_remote_computer(Some(&id), "Front desk")
        .unwrap();
    assert_eq!(status.connected_clients[0].name, "Front desk");
    let original = p.here.get_remote_status().paired_host_name;
    assert_eq!(
        p.here
            .rename_remote_computer(None, "Studio")
            .unwrap()
            .paired_host_name
            .as_deref(),
        Some("Studio")
    );
    assert_eq!(
        p.here
            .rename_remote_computer(None, "")
            .unwrap()
            .paired_host_name,
        original
    );
    let code = p.host.generate_remote_pair_code().unwrap().code;
    let status = p.host.cancel_remote_pair_code();
    assert!(status.active_pairing_code.is_none());
    assert!(
        p.here
            .request_remote_pair(
                format!("127.0.0.1:{}", status.host_bind_port),
                None,
                Some(code),
                None
            )
            .await
            .is_err()
    );
    p.host.set_remote_host_mode(false).await.unwrap();
}

fn state(jobs: &openwhisper_app_lib::remote_ai::RemoteJobsInfo, id: HostJob) -> (bool, bool) {
    let job = jobs.jobs.iter().find(|j| j.id == id).unwrap();
    (job.offered, job.on_host)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_computer_cleans_up_text_and_the_job_comes_back() {
    let p = pair().await;
    let job = HostJob::TextCleanup;

    // Nothing is shared until the host's owner says so.
    let initial = p.here.get_remote_jobs().await;
    assert_eq!(state(&initial, job), (false, false));
    let fp = initial.fingerprint;
    let refused = p
        .here
        .move_remote_job(job, true, fp.clone())
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("doesn't share this yet"));

    patch(&p.host, json!({ "remote_host_text_cleanup": true }));
    let jobs = p.here.move_remote_job(job, true, fp.clone()).await.unwrap();
    assert_eq!(state(&jobs, job), (true, true));
    assert_eq!(jobs.jobs[0].available, Some(true));
    assert_eq!(jobs.jobs[0].with, "Ollama · small");

    p.host_llm.push_text_reply("Hello there.");
    let here = Arc::clone(&p.here);
    let done = tokio::task::spawn_blocking(move || here.transform_text("polish", "hello there"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done, "Hello there.");
    assert!(p.here_llm.recorded_requests().is_empty());
    let asked = p.host_llm.recorded_requests();
    assert_eq!(asked[0].model, "small");
    assert!(asked[0].messages[1]["content"] == "hello there");

    // Turned off while it is in use: the user is told where to turn it on.
    patch(&p.host, json!({ "remote_host_text_cleanup": false }));
    let here = Arc::clone(&p.here);
    let why = tokio::task::spawn_blocking(move || here.transform_text("polish", "hello"))
        .await
        .unwrap()
        .unwrap_err();
    assert!(why.to_string().contains("isn't sharing"), "{why}");

    assert!(
        p.here
            .move_remote_job(job, false, "other".into())
            .await
            .is_err()
    );
    assert!(job.on_host(&p.here.core_settings_snapshot()));
    p.host.set_remote_host_mode(false).await.unwrap();
    let jobs = p.here.move_remote_job(job, false, fp).await.unwrap();
    assert!(!jobs.offers_checked);
    assert_eq!(jobs.problem, None);
    assert!(!state(&jobs, job).1);
    assert_eq!(
        p.here
            .core_settings_snapshot()
            .ai
            .transcript_cleanup_provider,
        "openrouter"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_that_uses_another_host_passes_nothing_on() {
    let p = pair().await;
    p.host
        .apply_cleanup_runner("remote_host".into(), String::new(), None, false)
        .unwrap();
    patch(
        &p.host,
        json!({ "remote_host_text_cleanup": true, "remote_host_fast_judgments": true,
                "typesafe_provider": "remote_host" }),
    );
    let ai =
        ow_remote::ai_client::RemoteAi::new(openwhisper_app_lib::remote_ai::pairing_of(&p.here));
    let ready = ai.ready().await.unwrap();
    assert_eq!(ready["capabilities"]["text_cleanup"], true);
    assert_eq!(ready["ai"]["text_cleanup"]["available"], false);
    assert_eq!(ready["ai"]["fast_judgments"]["available"], false);
    assert_eq!(ready["ai"]["fast_judgments"]["label"], "Not configured");
    let jobs = p.here.get_remote_jobs().await;
    assert!(jobs.jobs[0].offered && jobs.jobs[1].offered);
    assert_eq!(jobs.jobs[0].available, Some(false));
    assert_eq!(jobs.jobs[1].available, Some(false));
    let soon = std::time::Duration::from_secs(10);
    let why = ai.text("hello", "", None, soon).await.unwrap_err();
    assert!(why.to_string().contains("cannot be passed on"), "{why}");
    let questions = json!({ "q": { "type": "noul", "instructions": "Is it?" } });
    let why = ai.judge(&json!("x"), &questions, soon).await.unwrap_err();
    assert!(why.to_string().contains("cannot be passed on"), "{why}");
    // Borrowing a cleanup profile must not create an indirect relay.
    patch(
        &p.host,
        json!({"typesafe_provider":"text_model","typesafe_text_model":"cleanup"}),
    );
    assert_eq!(
        ai.ready().await.unwrap()["ai"]["fast_judgments"]["available"],
        false
    );
    let why = ai.judge(&json!("x"), &questions, soon).await.unwrap_err();
    assert!(why.to_string().contains("cannot be passed on"), "{why}");
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_remembers_its_computers_and_what_it_did_for_them() {
    let p = pair().await;
    patch(&p.host, json!({ "remote_host_text_cleanup": true }));
    let source = openwhisper_app_lib::remote_ai::pairing_of(&p.here);
    let ai = ow_remote::ai_client::RemoteAi::new(source);
    let soon = std::time::Duration::from_secs(10);
    p.host_llm.push_text_reply("One two three.");
    ai.text("one two three", "", None, soon).await.unwrap();

    let stats = p.host.get_host_stats().unwrap();
    assert_eq!(stats.summary.requests_all_time, 1);
    let live = p.host.get_host_telemetry(true);
    assert!(live.session.sharing_running);
    assert!(live.storage.is_some());
    assert_eq!(live.paired_count, 1);
    assert_eq!(
        live.session.session_transcriptions, 0,
        "AI work isn't a transcription"
    );
    assert!(p.host.get_host_telemetry(false).storage.is_none());
    assert!(!stats.summary.periods[0].top_clients[0].device_id.is_empty());
    assert!(
        stats.summary.periods[0].top_clients[0]
            .last_active
            .is_some()
    );
    assert_eq!(stats.recent[0].kind, "text_cleanup");
    let client = stats.recent[0].client.clone();
    let shared = p.here.get_paired_host_stats().await.unwrap();
    assert_eq!(shared.periods[0].top_clients[0].name, client);
    assert!(shared.periods[0].top_clients[0].device_id.is_empty());
    assert!(shared.periods[0].top_clients[0].last_active.is_none());
    patch(&p.host, json!({ "remote_host_hide_stats_names": true }));
    let shared = p.here.get_paired_host_stats().await.unwrap();
    assert_eq!(shared.periods[0].top_clients[0].name, "This computer");

    // Sharing stops and starts again on another port. The pairing still holds.
    assert_eq!(p.host.saved_paired_computers().len(), 1);
    assert!(p.host.core_settings_snapshot().remote.remote_host_enabled);
    let off = p.host.set_remote_host_mode(false).await.unwrap();
    assert_eq!(off.connected_clients.len(), 1);
    let stopped = p.host.get_host_telemetry(false);
    assert!(!stopped.session.sharing_running);
    assert!(stopped.session.connected.is_empty());
    assert!(!off.connected_clients[0].online);
    let on = p.host.set_remote_host_mode(true).await.unwrap();
    let source = openwhisper_app_lib::remote_ai::pairing_of(&p.here);
    let moved = ow_remote::ai_client::RemoteAi::new(Arc::new(move || {
        source().map(|(mut pairing, token)| {
            pairing.port = on.host_bind_port;
            (pairing, token)
        })
    }));
    moved.ready().await.unwrap();

    // Removed while sharing is off, it stays removed.
    p.host.set_remote_host_mode(false).await.unwrap();
    let id = p.host.saved_paired_computers()[0].id.clone();
    assert!(
        p.host
            .revoke_remote_client(&id)
            .connected_clients
            .is_empty()
    );
    p.host.set_remote_host_mode(true).await.unwrap();
    assert!(moved.ready().await.is_err());
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn renewing_a_pairing_keeps_jobs_but_forgetting_or_replacing_it_restores_them() {
    let p = pair().await;
    let other = pair().await;
    let initial = p.here.core_settings_snapshot();
    let mut route = change(&p);
    route.ai.push(HostJob::TextCleanup);
    for host in [&p.host, &other.host] {
        patch(host, json!({"remote_host_text_cleanup":true}));
    }
    p.here.move_remote_routes(route.clone()).await.unwrap();
    for host in [&p.host, &other.host] {
        let port = host.get_remote_status().host_bind_port;
        let code = host.generate_remote_pair_code().unwrap().code;
        p.here
            .request_remote_pair(format!("127.0.0.1:{port}"), None, Some(code), None)
            .await
            .unwrap();
        let now = p.here.core_settings_snapshot();
        let same = Arc::ptr_eq(host, &p.host);
        assert_eq!(now.meeting_on_host(), same);
        assert_eq!(HostJob::TextCleanup.on_host(&now), same);
    }
    assert_eq!(p.here.core_settings_snapshot().ai, initial.ai);
    assert!(p.here.move_remote_routes(route).await.is_err());
    let mut new_route = change(&p);
    new_route.ai.push(HostJob::TextCleanup);
    p.here.move_remote_routes(new_route).await.unwrap();
    p.here.forget_remote_host().unwrap();
    let forgotten = p.here.core_settings_snapshot();
    assert_eq!(forgotten.ai, initial.ai);
    assert!(!forgotten.meeting_on_host());
    p.host.set_remote_host_mode(false).await.unwrap();
    other.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_invite_port_does_not_leave_pairing_open() {
    let p = pair().await;
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    p.host.servers().set_port_overrides(ServerPortOverrides {
        invite_port: Some(occupied.local_addr().unwrap().port()),
        ..Default::default()
    });
    assert!(p.host.open_remote_invite().await.is_err());
    assert!(p.host.get_remote_invite().is_none());
    assert!(p.host.servers().active_pair_code().is_none());
    drop(occupied);
    let opened = p.host.open_remote_invite().await.unwrap();
    assert!(opened.page.starts_with("http://127.0.0.1:"));
    p.host.close_remote_invite();
    assert!(p.host.servers().active_pair_code().is_none());
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invite_pairs_another_computer_and_asks_before_replacing_a_host() {
    let p = pair().await;
    let invite = p.host.open_remote_invite().await.unwrap();
    assert!(invite.page.starts_with("http://127.0.0.1:"));
    assert!(invite.page.contains("/join/") && invite.qr.starts_with("<svg"));
    assert_eq!(p.host.get_remote_invite().unwrap().link, invite.link);

    // A computer already paired with this host is not asked to replace it.
    assert_eq!(
        p.here.read_remote_invite(&invite.link).unwrap().replaces,
        None
    );
    let (third, _, _dir) = own(build_harness(vec![]));
    let preview = third.read_remote_invite(&invite.link).unwrap();
    assert_eq!(preview.replaces, None);
    let paired = third
        .accept_remote_invite(&invite.link, false)
        .await
        .unwrap();
    assert_eq!(paired.paired_host_name, Some(preview.host_name));

    // One paired with a different host is.
    let stranger = pair().await;
    let other = stranger.host.open_remote_invite().await.unwrap();
    let asked = third.accept_remote_invite(&other.link, false).await;
    assert!(
        asked
            .unwrap_err()
            .to_string()
            .contains("Confirm to replace")
    );
    third.accept_remote_invite(&other.link, true).await.unwrap();

    p.host.close_remote_invite();
    assert!(p.host.get_remote_invite().is_none());
    let late = third.accept_remote_invite(&invite.link, true).await;
    assert!(late.is_err());
    p.host.set_remote_host_mode(false).await.unwrap();
    stranger.host.set_remote_host_mode(false).await.unwrap();
}

#[test]
fn an_invite_is_forwarded_to_the_right_profile_before_the_ui_listens() {
    use openwhisper_app_lib::bootstrap::{
        BootstrapError, BootstrapOptions, run_bootstrap_with_invite,
    };
    use ow_remote::invite::{InviteInbox, InviteLink};
    let dir = tempfile::tempdir().unwrap();
    let paths = ow_core::AppPaths::for_data_dir(dir.path(), ow_core::AppIdentity::openwhisper());
    let opts = BootstrapOptions {
        paths_override: Some(paths),
        in_memory_db: true,
        single_instance_options: ow_platform::single_instance::SingleInstanceOptions {
            lock_dir: Some(dir.path().join("locks")),
            ..Default::default()
        },
        ..Default::default()
    };
    let ctx = run_bootstrap_with_invite(opts.clone(), None).unwrap();
    let guard = ctx.single_instance_guard.unwrap();
    let one = InviteLink::new(
        "studio.local",
        47821,
        &"AB".repeat(32),
        "004200",
        "Room",
        &[],
    )
    .unwrap();
    let file = dir.path().join("My Studio.openwhisper-invite");
    std::fs::write(&file, one.file()).unwrap();
    let args = vec![
        "app".into(),
        "--hidden".into(),
        file.to_string_lossy().to_string(),
    ];
    let inbox = Arc::new(InviteInbox::default());
    let other = Arc::clone(&inbox);
    let secondary = std::thread::spawn(move || {
        let received = InviteLink::from_args(&args).unwrap().unwrap();
        assert!(matches!(
            run_bootstrap_with_invite(opts, Some(&received)),
            Err(BootstrapError::AlreadyRunning(_))
        ));
    });
    // Start the receiver after the secondary has had time to find the lock.
    std::thread::sleep(std::time::Duration::from_millis(150));
    let _server = guard
        .start_wake_server(move |cmd| {
            other.push(InviteLink::parse(cmd).unwrap());
        })
        .unwrap();
    secondary.join().unwrap();
    assert_eq!(inbox.take(), Some(one));
    assert!(inbox.take().is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn remote_dictation_connects_delivers_the_language_and_forgets_the_pair() {
    use openwhisper_app_lib::controller::UiAppSettingsPatch;
    let p = pair().await;
    let here = p.here.clone();
    p.host_speech.push_response(Ok(ow_engine::Transcript {
        text: "This recording came from the paired host.".into(),
        ..Default::default()
    }));
    // The host stays on its local model for incoming requests, even when its
    // owner has switched their own dictation to another destination.
    p.host
        .update_settings(UiAppSettingsPatch {
            selected_backend: Some("remote".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(!p.host.get_runtime_status().ready);
    tokio::task::spawn_blocking(move || {
        let settings = here
            .update_settings(UiAppSettingsPatch {
                selected_backend: Some("remote".into()),
                streaming_enabled: Some(false),
                ..Default::default()
            })
            .unwrap();
        let status = here.get_runtime_status();
        assert!(status.ready, "{status:?}");
        assert!(settings.remote_connected);
        assert!(here.get_remote_status().connected);
        assert!(status.loaded_model_name.is_some());
        assert_eq!(settings.language_options, ["en", "ru", "es", "fr", "pt"]);
        assert_eq!(settings.language, "en");
        assert!(
            here.update_settings(UiAppSettingsPatch {
                active_language: Some("de".into()),
                ..Default::default()
            })
            .is_err()
        );
        here.update_settings(UiAppSettingsPatch {
            active_language: Some("ru".into()),
            ..Default::default()
        })
        .unwrap();
        here.start_dictation().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let result = here.stop_dictation().unwrap();
        assert_eq!(
            result.entry.unwrap().raw_text,
            "This recording came from the paired host."
        );
        assert!(here.reload_runtime().ready);
        assert_eq!(here.get_settings().language, "ru");
    })
    .await
    .unwrap();
    assert_eq!(p.host_speech.last_language().as_deref(), Some("ru"));
    p.host.set_remote_host_mode(false).await.unwrap();
    for _ in 0..50 {
        if !p.here.get_runtime_status().ready {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!p.here.get_runtime_status().ready);
    assert!(!p.here.get_settings().remote_connected);
    p.here.forget_remote_host().unwrap();
    assert!(!p.here.reload_runtime().ready);
    assert!(!p.here.get_settings().remote_connected);
    assert!(p.here.start_dictation().is_err());
}

#[tokio::test]
async fn idle_remote_recovers_the_new_engine_without_sending_audio_or_reviving_a_forgotten_host() {
    use openwhisper_app_lib::controller::UiAppSettingsPatch;
    use ow_engine::backend::{ModelLoadConfig, SpeechBackend};
    use std::time::Duration;

    let p = pair().await;
    p.here.start_remote_link_watch();
    let here = p.here.clone();
    tokio::task::spawn_blocking(move || {
        let ui = here
            .update_settings(UiAppSettingsPatch {
                selected_backend: Some("remote".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(ui.remote_connected);
    })
    .await
    .unwrap();
    let change_model = |label: &str| {
        p.host_speech
            .load_model(ModelLoadConfig {
                model_label: label.into(),
                ..Default::default()
            })
            .unwrap();
        p.host.servers().remote_engine_changed();
    };
    let waiting = || async {
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let state = p.here.get_remote_status();
                if !state.connected && state.retry_after_ms.is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("idle engine change should schedule a retry");
    };
    change_model("Replacement model");
    waiting().await;
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let status = p.here.get_remote_status();
            if status.connected && status.link_latency_ms.is_some() {
                assert_eq!(status.retry_after_ms, None);
                assert!(!status.reconnecting);
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("remote should reconnect without a recording or UI refresh");
    let runtime = p.here.get_runtime_status();
    assert!(runtime.ready, "{runtime:?}");
    assert_eq!(
        runtime.loaded_model_name.as_deref(),
        Some("Replacement model")
    );
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    change_model("Another model");
    waiting().await;
    p.here.forget_remote_host().unwrap();
    tokio::time::sleep(Duration::from_millis(2200)).await;
    let state = p.here.get_remote_status();
    assert!(!state.connected && !state.reconnecting && state.retry_after_ms.is_none());
    assert!(!p.here.get_runtime_status().ready);
    assert_eq!(p.host_speech.transcribe_calls(), 0);
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tailscale_pairing_follows_the_host_switch_and_never_trusts_loopback() {
    let mut harness = build_harness(vec![]);
    let mut cli = ow_remote::FakeTailscaleCli::default();
    cli.status.state = "running".into();
    cli.status.self_ip = "100.64.0.9".into();
    cli.status.owner = "owner@example.test".into();
    harness.controller = harness.controller.with_tailscale_cli(Arc::new(cli));
    let (host, _, _dir) = own(harness);
    host.servers().set_port_overrides(ServerPortOverrides {
        remote_host_port: Some(0),
        ..Default::default()
    });
    let client = ow_remote::RemoteClient::default();
    let addr = "127.0.0.1";
    let port = host
        .set_remote_host_mode(true)
        .await
        .unwrap()
        .host_bind_port;
    assert_eq!(
        host.get_core_settings()["remote_host_tailscale_trust"],
        true
    );
    assert!(
        client
            .probe_host(addr, port)
            .await
            .unwrap()
            .tailscale_pairing
    );
    assert!(
        client
            .pair_with_tailscale(addr, port, "Office")
            .await
            .is_err()
    );
    assert!(host.get_remote_status().connected_clients.is_empty());
    let code = host.generate_remote_pair_code().unwrap().code;
    patch(&host, json!({"remote_host_tailscale_trust":false}));
    assert!(
        !client
            .probe_host(addr, port)
            .await
            .unwrap()
            .tailscale_pairing
    );
    let paired = client
        .pair_with_code(addr, port, &code, "Office")
        .await
        .unwrap();
    assert_eq!(paired.via, "code");
    assert!(paired.addresses.iter().any(|ip| ip == "100.64.0.9"));
    assert_eq!(host.get_remote_status().connected_clients.len(), 1);
    host.set_remote_host_mode(false).await.unwrap();
    let next = host
        .set_remote_host_mode(true)
        .await
        .unwrap()
        .host_bind_port;
    assert!(
        !client
            .probe_host(addr, next)
            .await
            .unwrap()
            .tailscale_pairing
    );
    patch(&host, json!({"remote_host_tailscale_trust":true}));
    assert!(
        client
            .probe_host(addr, next)
            .await
            .unwrap()
            .tailscale_pairing
    );
    host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn model_catalog_and_mutations_obey_both_pairing_and_host_permissions() {
    use ow_remote::models::ModelRequest::*;
    let p = pair().await;
    let catalog = || p.here.remote_model_request(ModelCatalog { scope: None });
    let err = catalog().await.unwrap_err();
    assert!(err.to_string().contains("disabled on the host"), "{err}");
    patch(&p.host, json!({"remote_host_model_management":true}));
    let view = catalog().await.unwrap().unwrap();
    let scope = view.scope;
    assert!(view.can_install_runtime && view.can_select);
    let model = view
        .models
        .iter()
        .find(|m| m.model == "parakeet-v3")
        .unwrap();
    assert_eq!(model.family, "parakeet");
    assert!(!model.cached && !model.runtime_ready);
    assert!(
        model
            .dependencies
            .iter()
            .any(|d| d.device == "cpu" && d.installable)
    );
    let raw = serde_json::to_string(&view.models).unwrap();
    assert!(!raw.contains("https://") && !raw.contains("component") && !raw.contains("gpt-4o"));
    let download = |family: &str, scope: &str| DownloadModel {
        scope: scope.into(),
        family: family.into(),
        model: "parakeet-v3".into(),
    };
    let err = p
        .here
        .remote_model_request(download("parakeet", "stale"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("paired host changed"));
    let err = p
        .here
        .remote_model_request(download("wrong", &scope))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("catalog"), "{err}");
    let err = p
        .here
        .remote_model_request(download("parakeet", &scope))
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("consent") || err.to_string().contains("disabled"),
        "{err}"
    );
    let err = p
        .here
        .remote_model_request(InstallRuntime {
            scope: scope.clone(),
            family: "parakeet".into(),
            model: "../other".into(),
            device: "cpu".into(),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("catalog"));
    let before = p.host.get_settings();
    let err = p
        .here
        .remote_model_request(SelectModel {
            scope: scope.clone(),
            family: "parakeet".into(),
            model: "parakeet-v3".into(),
            device: Some("cpu".into()),
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Download"), "{err}");
    assert_eq!(
        p.host.get_settings().selected_model_id,
        before.selected_model_id
    );
    patch(&p.host, json!({"remote_host_model_management":false}));
    let err = p
        .here
        .remote_model_request(download("parakeet", &scope))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("disabled"));
    p.host.set_remote_host_mode(false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paired_controls_work_without_download_access_and_preserve_client_preferences() {
    use ow_engine::backend::{ModelLoadConfig, SpeechBackend};
    use ow_remote::controls::{Changes, ControlRequest};
    let p = pair().await;
    let (pairing, token) = openwhisper_app_lib::remote_ai::pairing_of(&p.here)().unwrap();
    let observe = || ow_remote::RemoteConnection::connect(&pairing, &token, Default::default());
    let idle = observe().await.unwrap();
    let read = || p.here.remote_engine_request(ControlRequest::Inspect);
    let before = read().await.unwrap().unwrap();
    assert!(before.can_configure && !before.can_manage);
    assert_eq!(before.engine.model, "parakeet-v3");
    assert!(before.runtime.languages.contains(&"ru".to_owned()));
    assert!(before.runtime.devices.contains(&"cpu".to_owned()));
    assert!(!before.runtime.devices.contains(&"cuda".to_owned()));
    let update = |changes| ControlRequest::Configure {
        scope: before.scope.clone(),
        family: before.engine.family.clone(),
        model: before.engine.model.clone(),
        settings: changes,
    };
    let client_settings = p.here.core_settings_snapshot();
    let host_settings = p.host.core_settings_snapshot();
    let load_count = p.host_speech.load_calls();
    for invalid in [
        Changes {
            device: Some("cuda".into()),
            ..Default::default()
        },
        Changes {
            language: Some("invalid".into()),
            ..Default::default()
        },
        Changes {
            transcript_style: Some("verbatim".into()),
            ..Default::default()
        },
        Changes {
            compute_type: Some("int8".into()),
            ..Default::default()
        },
    ] {
        assert!(p.here.remote_engine_request(update(invalid)).await.is_err());
    }
    assert_eq!(host_settings, p.host.core_settings_snapshot());
    assert!(
        idle.describe().await.is_ok(),
        "refused writes preserve the speech link"
    );
    let lang = || {
        update(Changes {
            language: Some("ru".into()),
            ..Default::default()
        })
    };
    p.here.remote_engine_request(lang()).await.unwrap();
    expect_engine_change(&idle).await;
    let refreshed = observe().await.unwrap();
    assert_eq!(refreshed.ready()["runtime"]["selected"]["language"], "ru");
    p.here.remote_engine_request(lang()).await.unwrap();
    assert!(
        refreshed.describe().await.is_ok(),
        "a no-op must preserve the speech link"
    );
    refreshed.close();
    assert_eq!(
        read().await.unwrap().unwrap().runtime.selected.language,
        "ru"
    );
    assert_eq!(
        p.host.core_settings_snapshot().speech.local_asr_language,
        "ru"
    );
    assert_eq!(p.host_speech.load_calls(), load_count);
    p.host_speech
        .transcribe(&[0.1; 1600], &Default::default(), None)
        .unwrap();
    assert_eq!(p.host_speech.last_language().as_deref(), Some("ru"));
    if ow_core::catalog::PlatformTag::current()
        .is_some_and(|tag| ow_core::catalog::component_is_published("asr-transcribe", tag))
    {
        p.host_speech
            .load_model(ModelLoadConfig {
                model_key: "cohere-transcribe-2.0-nano".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(
            p.here
                .remote_engine_request(lang())
                .await
                .unwrap_err()
                .to_string()
                .contains("changed engines")
        );
        let cohere = read().await.unwrap().unwrap();
        assert_eq!(cohere.runtime.transcript_styles, ["verbatim", "clean"]);
        let count = p.host_speech.load_calls();
        let before = p.host.core_settings_snapshot();
        let idle = observe().await.unwrap();
        p.here
            .remote_engine_request(ControlRequest::Configure {
                scope: cohere.scope,
                family: cohere.engine.family,
                model: cohere.engine.model,
                settings: Changes {
                    transcript_style: Some("verbatim".into()),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        let mut expected = before;
        expected.speech.transcript_style = "verbatim".into();
        assert_eq!(p.host.core_settings_snapshot(), expected);
        expect_engine_change(&idle).await;
        assert_eq!(p.host_speech.load_calls(), count);
        assert!(!p.host_speech.clean_transcript());
        assert_eq!(
            read()
                .await
                .unwrap()
                .unwrap()
                .runtime
                .selected
                .transcript_style,
            "verbatim"
        );
    }
    assert_eq!(client_settings, p.here.core_settings_snapshot());
    // The owner editing Voice model must invalidate a peer's ready frame too.
    let idle = observe().await.unwrap();
    p.host
        .update_settings(openwhisper_app_lib::controller::UiAppSettingsPatch {
            language: Some("es".into()),
            ..Default::default()
        })
        .unwrap();
    expect_engine_change(&idle).await;
    p.host.set_remote_host_mode(false).await.unwrap();
}

async fn expect_engine_change(connection: &ow_remote::RemoteConnection) {
    use std::time::Duration;
    tokio::time::timeout(Duration::from_secs(4), async {
        while connection.alive() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("an idle peer must refresh its cached engine defaults");
    assert!(connection.closed_for_engine_change());
}
