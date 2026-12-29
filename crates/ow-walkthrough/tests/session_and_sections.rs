//! Tests for walkthrough session state machine, board editing, section splitting,
//! Auto Mode click/delay state machine, crash recovery, and injectable port fakes.

use chrono::{FixedOffset, TimeZone};
use ow_core::WalkthroughCopyFormat;
use ow_walkthrough::{
    AutoModeAction, AutoModeConfig, AutoModeEvent, AutoModeState, AutoModeStateMachine, Color,
    FakeWalkthroughAudioPort, FakeWalkthroughSnapPort, FakeWalkthroughSpeechPort, Point, Rect,
    RgbaImage, TranscriptSegment, TranscriptWord, WalkthroughAudioPort, WalkthroughError,
    WalkthroughResult, WalkthroughSession, WalkthroughSessionState, WalkthroughSnapPort,
    WalkthroughSpeechPort, attach_recovered_audio, clip_stretches, cut_frames, draft_has_audio,
    recover_session, split_recording, split_transcript_by_marks, split_transcript_by_storyboard,
    transcribe_sections_with_port, without_gaps, write_pcm16_wav,
};
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;

fn fixed_time() -> chrono::DateTime<FixedOffset> {
    FixedOffset::east_opt(0)
        .unwrap()
        .with_ymd_and_hms(2026, 10, 21, 14, 32, 5)
        .unwrap()
}

fn synthetic_image(w: u32, h: u32, color: Color) -> RgbaImage {
    RgbaImage::new_solid(w, h, color)
}

#[test]
fn session_state_machine_transitions_and_guards() {
    let tmp = tempdir().unwrap();
    let mut session = WalkthroughSession::new(tmp.path().to_path_buf(), fixed_time());
    assert_eq!(session.state(), WalkthroughSessionState::Idle);
    assert!(!session.is_open());

    // Cannot pause or finalize while Idle
    assert!(matches!(
        session.pause(),
        Err(WalkthroughError::InvalidState { .. })
    ));
    assert!(matches!(
        session.begin_finalizing(),
        Err(WalkthroughError::InvalidState { .. })
    ));

    // Idle -> Recording -> Paused -> Recording -> Finalizing -> Ready
    assert_eq!(session.start().unwrap(), WalkthroughSessionState::Recording);
    assert!(session.is_open());
    assert_eq!(session.pause().unwrap(), WalkthroughSessionState::Paused);
    assert!(session.is_open());
    assert_eq!(
        session.resume().unwrap(),
        WalkthroughSessionState::Recording
    );
    assert_eq!(
        session.begin_finalizing().unwrap(),
        WalkthroughSessionState::Finalizing
    );
    assert!(!session.is_open());

    // Cannot add shots once finalizing
    let img = synthetic_image(16, 16, Color::rgb(10, 20, 30));
    assert!(session.add_shot(&img, 2.0).unwrap().is_none());

    let dummy_result = WalkthroughResult {
        folder: tmp.path().to_path_buf(),
        pdf: tmp.path().join("walkthrough.pdf"),
        markdown: tmp.path().join("walkthrough.md"),
        clipboard_text: String::new(),
        history_text: String::new(),
        history_raw: None,
        shots: 0,
        duration_s: 5.0,
        first_shot: None,
        written_up: false,
        write_up_error: String::new(),
        lost_shots: 0,
        number: Some(1),
    };
    assert_eq!(
        session.mark_ready(dummy_result).unwrap(),
        WalkthroughSessionState::Ready
    );
    assert!(matches!(
        session.start(),
        Err(WalkthroughError::InvalidState { .. })
    ));
}

#[test]
fn board_edits_move_remove_undo_and_held_notes() {
    let tmp = tempdir().unwrap();
    let mut session = WalkthroughSession::new(tmp.path().to_path_buf(), fixed_time());
    session.start().unwrap();
    // Folder is created lazily only when first shot is added.
    assert!(session.existing_folder().is_none());

    let img = synthetic_image(20, 20, Color::rgb(255, 0, 0));
    let s1 = session.add_shot(&img, -3.0).unwrap().unwrap();
    assert_eq!(s1.kept_at_s, 0.0); // Clamped to 0
    let s2 = session.add_shot(&img, 4.0).unwrap().unwrap();
    let s3 = session.add_shot(&img, 8.0).unwrap().unwrap();
    assert_eq!(session.shot_count(), 3);
    assert!(s1.path.is_file() && s2.path.is_file() && s3.path.is_file());

    // Hold a note during section 2 (between 4.0 and 8.0), plus a zero-length note (dropped)
    session.hold_note(5.0);
    session.release_note(5.0); // zero length -> ignored
    session.hold_note(5.5);
    session.release_note(6.5);

    // Move shot 3 up to slot 0: order becomes [shot 3, shot 1, shot 2, trailing]
    assert!(session.move_shot(3, -1));
    assert!(session.move_shot(3, -1));
    assert!(!session.move_shot(3, -1)); // already at top
    // Cannot move shot 2 into trailing slot
    assert!(!session.move_shot(2, 1));

    let board = session.storyboard();
    assert_eq!(board.shots.len(), 3);
    assert_eq!(board.shots[0].kept_at_s, 8.0);
    assert_eq!(board.shots[1].kept_at_s, 0.0);
    assert_eq!(board.shots[2].kept_at_s, 4.0);
    // Piece 2 (4.0..8.0) belongs to moved shot 3 at section 0!
    assert_eq!(board.section_at(6.0), Some(0));

    // Undo removes the newest shot (shot 3) even though it moved to the top!
    assert_eq!(session.undo_last(), Some(3));
    assert_eq!(session.shot_count(), 2);
    assert!(!s3.path.exists());

    // Open note at close runs to infinity
    session.hold_note(9.0);
    session.close();
    let final_board = session.storyboard();
    assert_eq!(final_board.notes_s.len(), 2);
    assert_eq!(final_board.notes_s[0], (5.5, 6.5));
    assert_eq!(final_board.notes_s[1].0, 9.0);
    assert!(final_board.notes_s[1].1.is_infinite());

    // Closed session rejects further board edits
    assert!(!session.remove_shot(1));
    assert!(!session.move_shot(1, 1));
    assert_eq!(session.undo_last(), None);
}

#[test]
fn audio_section_splitting_finds_quiet_pause_and_excises_held_notes() {
    let tmp = tempdir().unwrap();
    let sample_rate = 1000u32; // 1000 Hz for exact frame math
    let total_frames = 4000usize; // 4.0 seconds
    // Loud speech everywhere EXCEPT a quiet pause at [1.6s, 1.9s) (frames 1600..1900)
    let mut samples = vec![10_000i16; total_frames];
    for sample in &mut samples[1600..1900] {
        *sample = 0;
    }

    // Cut near 2.0s should shift within REACH_S (0.75s) into the quiet pause [1600..1900]
    let cuts = cut_frames(&samples, 1, sample_rate, &[2.0]);
    assert_eq!(cuts.len(), 1);
    assert!(
        (1600..=1900).contains(&cuts[0]),
        "expected cut inside quiet pause [1600..1900], got {}",
        cuts[0]
    );

    // Steady loud audio with no quiet pause stays at target mark
    let steady = vec![8_000i16; 3000];
    let steady_cuts = cut_frames(&steady, 1, sample_rate, &[1.5]);
    assert_eq!(steady_cuts, vec![1500]);

    // without_gaps removes overlapping note stretches cleanly
    assert_eq!(
        without_gaps(0, 1000, &[(200, 350), (700, 900)]),
        vec![(0, 200), (350, 700), (900, 1000)]
    );

    // Full WAV split + held note clip extraction
    let wav_path = tmp.path().join("recording.wav");
    write_pcm16_wav(&wav_path, sample_rate, 1, &samples).unwrap();

    let out_dir = tmp.path().join("clips");
    fs::create_dir_all(&out_dir).unwrap();
    let clips = split_recording(&wav_path, &[2.0], &out_dir, &[(0.5, 1.0)]).unwrap();
    assert_eq!(clips.len(), 2);
    assert!(clips[0].path.as_ref().unwrap().is_file());
    assert!(clips[1].path.as_ref().unwrap().is_file());
    // Section 1 lost 0.5s of held note
    assert!(clips[0].duration_s < 1.5);

    let notes = clip_stretches(&wav_path, &[(0.5, 1.0), (3.9, 4.0)], &out_dir).unwrap();
    assert_eq!(notes.len(), 2);
    assert!(notes[0].path.is_some()); // 0.5s >= MIN_CLIP_S (0.25s)
    assert!(notes[1].path.is_none()); // 0.1s < MIN_CLIP_S -> skipped
}

#[test]
fn non_16bit_wav_is_rejected_with_clear_error() {
    let tmp = tempdir().unwrap();
    let bad_wav = tmp.path().join("eight_bit.wav");
    // Minimal 8-bit PCM WAV header
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&1u16.to_le_bytes()); // mono
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&16000u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&8u16.to_le_bytes()); // 8-bit!
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&4u32.to_le_bytes());
    bytes.extend_from_slice(&[128, 128, 128, 128]);
    fs::write(&bad_wav, bytes).unwrap();

    let err = split_recording(&bad_wav, &[0.5], tmp.path(), &[]).unwrap_err();
    assert!(err.to_string().contains("expected 16-bit audio, got 8-bit"));
}

#[test]
fn timestamped_transcript_splitting_handles_words_segments_reorders_and_notes() {
    let segments = vec![
        TranscriptSegment {
            text: "Open settings skip this part then click save".to_owned(),
            start_s: 0.0,
            end_s: 6.0,
            words: vec![
                TranscriptWord {
                    word: "Open".into(),
                    start_s: 0.1,
                    end_s: 0.5,
                },
                TranscriptWord {
                    word: "settings".into(),
                    start_s: 0.6,
                    end_s: 1.2,
                },
                TranscriptWord {
                    word: "skip".into(),
                    start_s: 1.5,
                    end_s: 1.9,
                },
                TranscriptWord {
                    word: "this".into(),
                    start_s: 2.0,
                    end_s: 2.4,
                },
                TranscriptWord {
                    word: "then".into(),
                    start_s: 3.2,
                    end_s: 3.6,
                },
                TranscriptWord {
                    word: "click".into(),
                    start_s: 3.7,
                    end_s: 4.1,
                },
                TranscriptWord {
                    word: "save".into(),
                    start_s: 4.2,
                    end_s: 4.8,
                },
            ],
        },
        TranscriptSegment {
            text: "Finally verify the badge".to_owned(),
            start_s: 6.5,
            end_s: 8.5,
            words: vec![], // segment-level fallback
        },
    ];

    // Shots at 3.0s and 6.0s; held note from 1.4s to 2.6s ("skip this")
    let aligned = split_transcript_by_marks(&segments, &[3.0, 6.0], &[(1.4, 2.6)]);
    assert_eq!(
        aligned.section_texts,
        vec![
            "Open settings",
            "then click save",
            "Finally verify the badge"
        ]
    );
    assert_eq!(aligned.notes, vec![(0, "skip this".to_owned())]);

    // Reordered board: section 0 gets piece 1, section 1 gets piece 0, section 2 gets piece 2
    let reordered = split_transcript_by_storyboard(
        &segments,
        &[3.0, 6.0],
        &[vec![1], vec![0], vec![2]],
        &[(1.4, 2.6)],
    );
    assert_eq!(
        reordered.section_texts,
        vec![
            "then click save",
            "Open settings",
            "Finally verify the badge"
        ]
    );
    // Note at 1.4s is in piece 0, which moved to section 1
    assert_eq!(reordered.notes, vec![(1, "skip this".to_owned())]);
}

#[test]
fn transcribe_sections_with_port_supports_notes_cancel_and_fallback() {
    let tmp = tempdir().unwrap();
    let wav_path = tmp.path().join("audio.wav");
    let samples = vec![500i16; 16_000 * 3]; // 3 seconds @ 16kHz
    write_pcm16_wav(&wav_path, 16_000, 1, &samples).unwrap();

    let mut session = WalkthroughSession::new(tmp.path().to_path_buf(), fixed_time());
    session.start().unwrap();
    let img = synthetic_image(12, 12, Color::rgb(0, 128, 255));
    session.add_shot(&img, 1.5).unwrap();
    session.hold_note(2.0);
    session.release_note(2.6);
    session.close();
    let board = session.storyboard();

    let mut speech = FakeWalkthroughSpeechPort::default();
    speech
        .responses_by_name
        .insert("section-1.wav".into(), "First part".into());
    speech
        .responses_by_name
        .insert("section-2.wav".into(), "Second part".into());
    speech
        .responses_by_name
        .insert("note-1.wav".into(), "Make it concise".into());

    let mut progress = Vec::new();
    let (texts, notes) =
        transcribe_sections_with_port(&wav_path, &board, &mut speech, |idx, total| {
            progress.push((idx, total));
            Ok(())
        })
        .unwrap();
    assert_eq!(texts, vec!["First part", "Second part"]);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].text, "Make it concise");
    assert_eq!(notes[0].section, 1);
    assert_eq!(progress, vec![(1, 3), (2, 3), (3, 3)]);

    // Cancellation stops before decoding second clip
    let mut speech_cancel = FakeWalkthroughSpeechPort::default();
    let err = transcribe_sections_with_port(&wav_path, &board, &mut speech_cancel, |idx, _| {
        if idx == 2 {
            Err(WalkthroughError::Canceled)
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(matches!(err, WalkthroughError::Canceled));
    assert_eq!(speech_cancel.calls.len(), 1);

    // Corrupt WAV falls back to decoding whole file into section 0
    let corrupt = tmp.path().join("corrupt.wav");
    fs::write(&corrupt, b"not a wav").unwrap();
    let mut speech_fb = FakeWalkthroughSpeechPort {
        queued_responses: vec!["Fallback transcript".into()],
        ..Default::default()
    };
    let (fb_texts, fb_notes) =
        transcribe_sections_with_port(&corrupt, &board, &mut speech_fb, |_, _| Ok(())).unwrap();
    assert_eq!(fb_texts, vec!["Fallback transcript", ""]);
    assert!(fb_notes.is_empty());
}

#[test]
fn auto_mode_state_machine_handles_clicks_delays_pause_and_live_drawing() {
    let mut sm = AutoModeStateMachine::new(AutoModeConfig {
        enabled: false,
        capture_delay_ms: 1000,
        click_settle_ms: 350,
        min_interval_ms: 500,
        keep_marks: false,
        capture_region: Some(Rect::new(10, 20, 400, 300)),
    });
    assert_eq!(sm.state(), AutoModeState::Disabled);

    // Click while disabled is ignored
    assert_eq!(
        sm.handle(AutoModeEvent::PointerClick {
            pos: Point::new(100, 100),
            now_ms: 1000,
            inside_own_window: false,
        }),
        AutoModeAction::None
    );

    sm.handle(AutoModeEvent::Enable);
    assert_eq!(sm.state(), AutoModeState::Armed);

    // Click inside own window is ignored
    assert_eq!(
        sm.handle(AutoModeEvent::PointerClick {
            pos: Point::new(100, 100),
            now_ms: 1000,
            inside_own_window: true,
        }),
        AutoModeAction::None
    );

    // External click schedules capture at 1000 + 350 + 1000 = 2350
    assert_eq!(
        sm.handle(AutoModeEvent::PointerClick {
            pos: Point::new(200, 150),
            now_ms: 1000,
            inside_own_window: false,
        }),
        AutoModeAction::Scheduled { fire_at_ms: 2350 }
    );
    assert_eq!(sm.remaining_ms(2000), Some(350));

    // Tick before deadline does nothing
    assert_eq!(
        sm.handle(AutoModeEvent::Tick { now_ms: 2349 }),
        AutoModeAction::None
    );

    // Tick at deadline triggers CaptureNow with region
    assert_eq!(
        sm.handle(AutoModeEvent::Tick { now_ms: 2350 }),
        AutoModeAction::CaptureNow {
            click_pos: Some(Point::new(200, 150)),
            region: Some(Rect::new(10, 20, 400, 300)),
            from_drawing: false,
        }
    );
    assert_eq!(sm.state(), AutoModeState::Capturing);

    // Live drawing finishing while capturing queues a follow-up capture
    assert_eq!(
        sm.handle(AutoModeEvent::LiveDrawingFinished { now_ms: 2400 }),
        AutoModeAction::None
    );
    assert_eq!(
        sm.handle(AutoModeEvent::CaptureCompleted { now_ms: 2500 }),
        AutoModeAction::CaptureNow {
            click_pos: None,
            region: Some(Rect::new(10, 20, 400, 300)),
            from_drawing: true,
        }
    );
    assert_eq!(
        sm.handle(AutoModeEvent::CaptureCompleted { now_ms: 2600 }),
        AutoModeAction::None
    );
    assert_eq!(sm.state(), AutoModeState::Armed);

    // Pause cancels a pending capture
    sm.set_capture_delay_ms(0);
    assert_eq!(
        sm.handle(AutoModeEvent::PointerClick {
            pos: Point::new(50, 50),
            now_ms: 3000,
            inside_own_window: false,
        }),
        AutoModeAction::Scheduled { fire_at_ms: 3350 }
    );
    assert_eq!(sm.handle(AutoModeEvent::Pause), AutoModeAction::Canceled);
    assert_eq!(sm.state(), AutoModeState::Paused);
    assert_eq!(sm.handle(AutoModeEvent::Resume), AutoModeAction::None);
    assert_eq!(sm.state(), AutoModeState::Armed);
}

#[test]
fn crash_recovery_restores_valid_shots_notes_audio_and_continuation_cancel() {
    let tmp = tempdir().unwrap();
    let captures = tmp.path().join("captures");
    let recordings = tmp.path().join("recordings");
    fs::create_dir_all(&recordings).unwrap();

    let journal_id = "0123456789abcdef0123456789abcdef";
    let mut session = WalkthroughSession::new(captures.clone(), fixed_time());
    session.start().unwrap();
    session.checkpoint_recording(journal_id).unwrap();

    let img = synthetic_image(16, 16, Color::rgb(40, 180, 90));
    let s1 = session.add_shot(&img, 1.0).unwrap().unwrap();
    let s2 = session.add_shot(&img, 2.5).unwrap().unwrap();
    session.hold_note(1.2); // Still held at crash time!
    let folder = session.existing_folder().unwrap().to_path_buf();

    // Simulate corrupt PNG for shot-2 (crash mid-write)
    fs::write(&s2.path, b"truncated png").unwrap();
    assert!(!draft_has_audio(&folder));

    // Place recovered WAV matching journal_id in recordings dir
    let recovered_wav = recordings.join(format!("recording_2026-recovered-{journal_id}.wav"));
    write_pcm16_wav(&recovered_wav, 16_000, 1, &vec![100i16; 16_000 * 4]).unwrap();

    assert_eq!(attach_recovered_audio(&captures, &recordings), 1);
    assert!(draft_has_audio(&folder));

    // Recover for finalization: shot-1 survives, corrupt shot-2 is skipped, open note ends at inf
    let recovered = recover_session(&folder, false).unwrap();
    assert_eq!(recovered.state(), WalkthroughSessionState::Finalizing);
    assert_eq!(recovered.shot_count(), 1);
    let board = recovered.storyboard();
    assert_eq!(board.shots.len(), 1);
    assert_eq!(board.shots[0].path, s1.path);
    assert_eq!(board.notes_s.len(), 1);
    assert_eq!(board.notes_s[0].0, 1.2);
    assert!(board.notes_s[0].1.is_infinite());

    // Recover for continuation recording, add a new shot, then discard -> restores pre-resume draft
    let mut resumed = recover_session(&folder, true).unwrap();
    assert_eq!(resumed.state(), WalkthroughSessionState::Recording);
    let new_journal = "fedcba9876543210fedcba9876543210";
    resumed.checkpoint_recording(new_journal).unwrap();
    let s3 = resumed.add_shot(&img, 5.0).unwrap().unwrap();
    assert!(s3.path.is_file());
    resumed.discard().unwrap();
    assert!(!s3.path.exists());
    assert!(s1.path.is_file());
    assert!(folder.join("draft.json").is_file());
}

#[test]
fn walkthrough_result_clipboard_formats_and_fake_ports() {
    let tmp = tempdir().unwrap();
    let pdf = tmp.path().join("walkthrough.pdf");
    fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    let result = WalkthroughResult {
        folder: tmp.path().to_path_buf(),
        pdf: pdf.clone(),
        markdown: tmp.path().join("walkthrough.md"),
        clipboard_text: "# Walkthrough\n\nHello".into(),
        history_text: "Hello\n\n[Screenshot 1]".into(),
        history_raw: None,
        shots: 1,
        duration_s: 12.0,
        first_shot: Some(tmp.path().join("shot-1.png")),
        written_up: false,
        write_up_error: String::new(),
        lost_shots: 0,
        number: Some(7),
    };

    assert_eq!(result.formatted_ref(), "W-007");
    assert_eq!(result.display_name(), "Walkthrough");
    assert_eq!(result.docx_path(), tmp.path().join("walkthrough.docx"));

    assert_eq!(
        result.clipboard(WalkthroughCopyFormat::Pdf),
        (vec![pdf.clone()], String::new())
    );
    assert_eq!(
        result.clipboard(WalkthroughCopyFormat::Word),
        (vec![tmp.path().join("walkthrough.docx")], String::new())
    );
    assert_eq!(
        result.clipboard(WalkthroughCopyFormat::Both),
        (vec![pdf.clone()], "# Walkthrough\n\nHello".to_owned())
    );
    assert_eq!(
        result.clipboard(WalkthroughCopyFormat::Agent),
        (Vec::new(), "# Walkthrough\n\nHello".to_owned())
    );
    let (files, prompt) = result.clipboard(WalkthroughCopyFormat::AgentTask);
    assert!(files.is_empty());
    assert!(prompt.contains("PDF file (if the attachment is unavailable):"));
    assert!(
        result
            .agent_message()
            .contains("The same walkthrough as a PDF:")
    );

    // Exercise FakeWalkthroughAudioPort & FakeWalkthroughSnapPort
    let mut audio = FakeWalkthroughAudioPort::new("j1", PathBuf::from("a.wav"), 4.2);
    assert_eq!(audio.start_capture().unwrap(), "j1");
    audio.pause().unwrap();
    assert!(audio.paused);
    audio.resume().unwrap();
    assert!(!audio.paused);
    assert_eq!(audio.elapsed_s(), 4.2);
    assert_eq!(audio.stop_capture().unwrap(), PathBuf::from("a.wav"));

    let mut snap = FakeWalkthroughSnapPort::new(synthetic_image(64, 48, Color::rgb(10, 20, 30)));
    assert_eq!(snap.monitors().len(), 1);
    let cropped = snap
        .capture_screen(Some("display-1"), Some(Rect::new(4, 4, 20, 10)))
        .unwrap();
    assert_eq!((cropped.width, cropped.height), (20, 10));
    assert_eq!(snap.capture_calls.len(), 1);

    let mut speech = FakeWalkthroughSpeechPort {
        queued_responses: vec!["spoken words".into()],
        ..Default::default()
    };
    let segs = speech.transcribe_timed(&PathBuf::from("clip.wav")).unwrap();
    assert_eq!(segs.len(), 1);
    assert_eq!(segs[0].text, "spoken words");
}

#[test]
fn board_edits_assign_each_spoken_piece_and_private_note_to_its_section() {
    use ow_walkthrough::{sections::AlignedTranscript, session::Storyboard};
    let board = Storyboard {
        shots: vec![],
        cuts_s: vec![1., 2., 3.],
        sections: vec![vec![2, 0], vec![1], vec![3]],
        notes_s: vec![],
    };
    let arranged = board.arrange(AlignedTranscript {
        section_texts: ["first", "second", "third", "after"]
            .map(str::to_owned)
            .to_vec(),
        notes: vec![(2, "private".into()), (3, "end".into())],
    });
    assert_eq!(arranged.section_texts, ["third first", "second", "after"]);
    assert_eq!(arranged.notes, [(0, "private".into()), (2, "end".into())]);
}
