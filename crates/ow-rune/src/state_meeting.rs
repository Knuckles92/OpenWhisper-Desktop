//! Domain-specific Meeting Mode state owned by the Meetings module:
//! Setup Wizard, Live Audio Check & Dual Meters, Finalization Progress & Steps,
//! Custom Reports, MCP Agent Access & Reasoning Effort Levels, Crash Recovery,
//! Screenshots Gallery, Reader/Annotations Editor, Inline Line Editing, and
//! Multi-Select Past Meetings Archive Export.

use ow_app::controller::UiMeetingDetail;
use ow_app::meeting_setup::SetupModels;
use ow_app::phase8_dtos::{MeetingCustomReport, RecoverableMeeting};
use ow_audio::meeting::setup::{CheckResult, Signal};
use ow_automation::mcp::setup::MeetingAgentAccess;
use ow_core::ReasoningEffort;
use ow_meeting::capture::CaptureStatus;
use ow_meeting::screenshots::MeetingScreenshot;
use ow_meeting::state::FinalizationDocument;
use ow_meeting::state::reader::{ReaderEdit, ReaderLine, ReaderSpeaker};
use ow_platform::speaker::SpeakerSetup;
use rune::TextEdit;
use std::collections::{HashMap, HashSet};

/// Number of transcript turns shown per page inside `MeetingReaderEditor`.
pub const READER_TURNS_PER_PAGE: usize = 50;

/// How the Meeting Setup wizard was opened.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MeetingSetupMode {
    #[default]
    Review,
    Start,
    Shortcut,
}

/// Async lifecycle phase inside the Meeting Setup wizard.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MeetingSetupPhase {
    #[default]
    Idle,
    Inspect,
    Download,
    Check,
    Close,
}

/// Live audio-check sample pushed by `"meeting:audio-check"` events.
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioCheckSample {
    pub system: bool,
    pub remaining_ms: u64,
    pub level: f32,
}

/// Computed primary action for `MeetingSetup` (mirrors `setupAction` in `MeetingSetup.tsx`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetupAction {
    pub label: &'static str,
    pub complete: bool,
    pub capture_only: bool,
}

/// Full Meeting Setup Wizard state.
#[derive(Default)]
pub struct MeetingSetupUiState {
    pub open: bool,
    pub mode: MeetingSetupMode,
    pub session_id: Option<String>,
    pub phase: MeetingSetupPhase,
    pub models: Option<SetupModels>,
    pub speaker_setup: Option<SpeakerSetup>,
    pub audio_result: Option<CheckResult>,
    pub audio_sample: Option<AudioCheckSample>,
    pub download_message: String,
    pub speaker_progress_pct: Option<u8>,
    pub error: Option<String>,
}

impl MeetingSetupUiState {
    #[must_use]
    pub fn starting(&self) -> bool {
        self.mode != MeetingSetupMode::Review
    }

    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.phase != MeetingSetupPhase::Idle
    }

    /// Mirrors `setupAction(models, audio, starting)` from `ui/src/pages/MeetingSetup.tsx`.
    #[must_use]
    pub fn action(&self) -> Option<SetupAction> {
        let starting = self.starting();
        let models = self.models.as_ref();
        let audio = self.audio_result.as_ref();
        let ready = models.is_some_and(|m| m.ready)
            && audio.is_some_and(|a| {
                a.microphone == Signal::Detected
                    && matches!(a.system_audio, Signal::Detected | Signal::Disabled)
            });
        if ready {
            return Some(SetupAction {
                label: if starting { "Start Meeting" } else { "Done" },
                complete: audio.is_some_and(|a| a.system_audio == Signal::Detected),
                capture_only: false,
            });
        }
        let models = models?;
        let audio = audio?;
        if !starting
            || models.speech_error.is_some()
            || (models.remote && !models.missing.is_empty())
        {
            return None;
        }
        if !models.missing.is_empty() {
            return Some(SetupAction {
                label: "Start without live transcription",
                complete: false,
                capture_only: true,
            });
        }
        let unverified = audio.microphone != Signal::Detected
            || !matches!(audio.system_audio, Signal::Detected | Signal::Disabled);
        Some(SetupAction {
            label: if unverified {
                "Start with unverified audio"
            } else {
                "Start with basic speaker labels"
            },
            complete: false,
            capture_only: false,
        })
    }

    pub fn reset_for_open(&mut self, mode: MeetingSetupMode) {
        self.open = true;
        self.mode = mode;
        self.session_id = None;
        self.phase = MeetingSetupPhase::Inspect;
        self.models = None;
        self.audio_result = None;
        self.audio_sample = None;
        self.download_message.clear();
        self.speaker_progress_pct = None;
        self.error = None;
    }

    pub fn close_local(&mut self) {
        self.open = false;
        self.session_id = None;
        self.phase = MeetingSetupPhase::Idle;
        self.audio_sample = None;
        self.error = None;
    }
}

/// Note-taker selector on idle Meeting Mode controls (always starts on `None` per a04/a31).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum NoteTakerChoice {
    #[default]
    None,
    BuiltIn,
    OwnAgent,
}

/// Live draft caption line from `"meeting:captions"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveCaptionLine {
    pub channel: String,
    pub text: String,
}

/// Foreground post-meeting finalization progress state (mirrors `Finishing` in `MeetingFinalization.tsx`).
#[derive(Clone, Debug)]
pub struct FinishingMeetingState {
    pub id: String,
    pub title: String,
    pub background_available: bool,
    pub finalization: Option<FinalizationDocument>,
}

/// MCP Meeting Agent Card & reasoning effort levels state.
pub struct MeetingAgentUiState {
    pub access: Option<MeetingAgentAccess>,
    pub setup_modal_open: bool,
    pub include_connection: bool,
    pub busy: bool,
    pub copied: bool,
    pub error: Option<String>,
    pub levels_agent_id: String,
    pub levels_model: String,
    pub levels: Vec<ReasoningEffort>,
    pub live_thinking: ReasoningEffort,
    pub final_thinking: ReasoningEffort,
}

impl Default for MeetingAgentUiState {
    fn default() -> Self {
        let agent_id = "claude_code".to_string();
        let model = "claude-sonnet-4-5".to_string();
        let levels = ow_ai::llm::catalog::agent_levels(&agent_id, &model);
        Self {
            access: None,
            setup_modal_open: false,
            include_connection: false,
            busy: false,
            copied: false,
            error: None,
            levels_agent_id: agent_id,
            levels_model: model,
            levels,
            live_thinking: ReasoningEffort::Low,
            final_thinking: ReasoningEffort::Medium,
        }
    }
}

/// Interrupted meeting recovery banner & dialog state (mirrors `MeetingRecovery.tsx`).
#[derive(Default)]
pub struct MeetingRecoveryUiState {
    pub meetings: Vec<RecoverableMeeting>,
    pub error: Option<String>,
    pub scanning: bool,
    pub modal_open: bool,
    /// `(meeting_id, "recover" | "discard")` while a resolution is running.
    pub pending: Option<(String, String)>,
    pub discard_confirm_id: Option<String>,
}

/// Meeting screenshots list & full-size gallery modal state (mirrors `MeetingScreenshots.tsx`).
#[derive(Default)]
pub struct MeetingScreenshotsUiState {
    pub for_meeting_id: Option<String>,
    pub shots: Vec<MeetingScreenshot>,
    pub gallery_open: bool,
    pub selected_idx: usize,
    pub capturing: bool,
    pub saving: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// Mode for the `MeetingReaderEditor` modal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReaderEditorMode {
    Edit,
    Agent,
}

/// Full `MeetingReaderEditor` modal state (mirrors `MeetingReaderEditor.tsx` & `readerDraft.ts`).
pub struct MeetingReaderEditorState {
    pub mode: ReaderEditorMode,
    pub meeting_id: String,
    pub revision: String,
    pub original_title: String,
    pub original_notes: String,
    pub original_roster: Vec<ReaderSpeaker>,
    pub title: TextEdit,
    pub notes: TextEdit,
    pub agent_summary: TextEdit,
    pub agent_notes: TextEdit,
    pub agent_tags: TextEdit,
    pub roster: Vec<ReaderSpeaker>,
    pub new_speaker_input: TextEdit,
    pub rename_speaker_idx: Option<usize>,
    pub rename_speaker_input: TextEdit,
    pub page: usize,
    pub selected_line_id: Option<String>,
    pub line_speaker_input: TextEdit,
    pub line_text_input: TextEdit,
    pub line_edits: HashMap<String, ReaderLine>,
    pub bulk_open: bool,
    pub bulk_selected_ids: HashSet<String>,
    pub saving: bool,
    pub confirm_clear: bool,
    pub confirm_discard: bool,
    pub error: Option<String>,
}

impl MeetingReaderEditorState {
    #[must_use]
    pub fn open(detail: &UiMeetingDetail, mode: ReaderEditorMode) -> Self {
        let roster = if !detail.speakers.is_empty() {
            detail.speakers.clone()
        } else {
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for seg in &detail.segments {
                let name = seg.speaker.trim();
                if !name.is_empty() && seen.insert(name.to_string()) {
                    out.push(ReaderSpeaker {
                        key: seg.speaker_key.clone().or_else(|| Some(name.to_string())),
                        name: name.to_string(),
                    });
                }
            }
            out
        };
        let existing = detail.agent_annotation.as_ref();
        let agent_summary = existing.and_then(|a| a.summary.clone()).unwrap_or_default();
        let agent_notes = existing.and_then(|a| a.notes.clone()).unwrap_or_default();
        let agent_tags = existing.map(|a| a.tags.join(", ")).unwrap_or_default();

        Self {
            mode,
            meeting_id: detail.id.clone(),
            revision: detail.reader_revision.clone(),
            original_title: detail.title.clone(),
            original_notes: detail.notes_markdown.clone(),
            original_roster: roster.clone(),
            title: TextEdit::new(&detail.title),
            notes: TextEdit::new(&detail.notes_markdown),
            agent_summary: TextEdit::new(&agent_summary),
            agent_notes: TextEdit::new(&agent_notes),
            agent_tags: TextEdit::new(&agent_tags),
            roster,
            new_speaker_input: TextEdit::new(""),
            rename_speaker_idx: None,
            rename_speaker_input: TextEdit::new(""),
            page: 0,
            selected_line_id: None,
            line_speaker_input: TextEdit::new(""),
            line_text_input: TextEdit::new(""),
            line_edits: HashMap::new(),
            bulk_open: false,
            bulk_selected_ids: HashSet::new(),
            saving: false,
            confirm_clear: false,
            confirm_discard: false,
            error: None,
        }
    }

    /// Build a `ReaderEdit` diff against the meeting detail (mirrors `readerDraft` in `readerDraft.ts`).
    #[must_use]
    pub fn build_reader_edit(&self, detail: &UiMeetingDetail) -> ReaderEdit {
        let mut people = self.roster.clone();
        let extra = self.new_speaker_input.text.trim();
        if !extra.is_empty() {
            people.push(ReaderSpeaker {
                key: None,
                name: extra.to_string(),
            });
        }

        let speakers: Vec<ReaderSpeaker> = people
            .iter()
            .enumerate()
            .filter(|(idx, sp)| {
                sp.key.is_none()
                    || self
                        .original_roster
                        .get(*idx)
                        .is_none_or(|orig| orig.name != sp.name)
            })
            .map(|(_, sp)| ReaderSpeaker {
                key: sp.key.clone(),
                name: sp.name.trim().to_string(),
            })
            .collect();

        let mut lines = Vec::new();
        for seg in &detail.segments {
            let Some(draft) = self.line_edits.get(&seg.id) else {
                continue;
            };
            let mut change = ReaderLine {
                id: seg.id.clone(),
                text: None,
                speaker: None,
                use_channel: false,
            };
            if let Some(txt) = &draft.text {
                let trimmed = txt.trim();
                if trimmed != seg.text {
                    change.text = Some(trimmed.to_string());
                }
            }
            if draft.use_channel {
                change.use_channel = true;
            } else if let Some(sp) = &draft.speaker {
                let trimmed = sp.trim();
                if trimmed != seg.speaker {
                    change.speaker = Some(trimmed.to_string());
                }
            }
            if change.text.is_some() || change.speaker.is_some() || change.use_channel {
                lines.push(change);
            }
        }

        let trimmed_title = self.title.text.trim();
        let title = (trimmed_title != self.original_title).then(|| trimmed_title.to_string());
        let notes = (self.notes.text != self.original_notes).then(|| self.notes.text.clone());

        ReaderEdit {
            revision: self.revision.clone(),
            title,
            notes,
            speakers,
            lines,
        }
    }

    #[must_use]
    pub fn has_duplicate_speaker(&self) -> bool {
        let mut seen = HashSet::new();
        for sp in &self.roster {
            let lower = sp.name.trim().to_ascii_lowercase();
            if !lower.is_empty() && !seen.insert(lower) {
                return true;
            }
        }
        let extra = self.new_speaker_input.text.trim().to_ascii_lowercase();
        !extra.is_empty() && !seen.insert(extra)
    }

    #[must_use]
    pub fn is_valid(&self, draft: &ReaderEdit) -> bool {
        if self.mode == ReaderEditorMode::Agent {
            return true;
        }
        if self.title.text.trim().is_empty() {
            return false;
        }
        if self.roster.iter().any(|s| s.name.trim().is_empty()) {
            return false;
        }
        if !draft.speakers.is_empty() && self.has_duplicate_speaker() {
            return false;
        }
        if draft.lines.iter().any(|l| {
            l.text.as_deref() == Some("") || (!l.use_channel && l.speaker.as_deref() == Some(""))
        }) {
            return false;
        }
        true
    }
}

/// Multi-select Past Meetings ZIP archive export modal state (mirrors `MeetingArchive.tsx`).
pub struct MeetingArchiveExportState {
    pub open: bool,
    pub selected_ids: HashSet<String>,
    /// `"md"`, `"txt"`, or `"json"`.
    pub format: String,
    pub busy: bool,
    pub saved_path: Option<String>,
    pub error: Option<String>,
}

impl Default for MeetingArchiveExportState {
    fn default() -> Self {
        Self {
            open: false,
            selected_ids: HashSet::new(),
            format: "md".to_string(),
            busy: false,
            saved_path: None,
            error: None,
        }
    }
}

/// Deep Meeting Mode UI state attached to `AppState.mtg_deep`.
pub struct MeetingDeepState {
    pub initialized: bool,

    // Setup wizard
    pub setup: MeetingSetupUiState,

    // Pre-start & live controls
    pub capture_system_audio: bool,
    pub note_taker: NoteTakerChoice,
    pub brief_open: bool,
    pub meeting_brief_input: TextEdit,
    pub live_note_input: TextEdit,
    pub live_title_input: TextEdit,
    pub live_title_for_id: Option<String>,
    pub live_insights_on: bool,
    pub live_mic_level: f32,
    pub live_loopback_level: f32,
    pub live_captions: Vec<LiveCaptionLine>,
    pub live_capture_status: Option<CaptureStatus>,
    pub live_note_taker_message: Option<String>,
    pub live_workspace_tab: u8, // 0 = Transcript, 1 = Notes & Insights, 2 = Ask Question
    pub recording_meeting_id: Option<String>,
    pub dashboard_changing: bool,

    // Finalization & reruns & custom reports
    pub finishing: Option<FinishingMeetingState>,
    pub background_dismissed: HashSet<String>,
    pub rerun_busy: Option<String>,
    pub report_prompt_input: TextEdit,
    pub report_busy: bool,
    pub custom_reports: Vec<MeetingCustomReport>,
    pub qa_busy: bool,
    pub qa_citations: Vec<String>,

    // Agent access & reasoning effort levels
    pub agent: MeetingAgentUiState,

    // Recovery
    pub recovery: MeetingRecoveryUiState,

    // Screenshots
    pub screenshots: MeetingScreenshotsUiState,

    // Reader editor, inline edits, archive export, playback
    pub reader_editor: Option<MeetingReaderEditorState>,
    pub inline_edit_line_id: Option<String>,
    pub inline_edit_speaker: TextEdit,
    pub inline_edit_text: TextEdit,
    pub inline_title_editing: bool,
    pub inline_title_draft: TextEdit,
    pub delete_confirm_id: Option<String>,
    pub archive_export: MeetingArchiveExportState,
    pub reader_saving: bool,
    pub reader_save_menu_open: bool,
    pub welcome_dismissed: bool,
    pub connection_testing: bool,
    pub connection_test_result: Option<String>,
    pub checkout_busy: bool,
    pub active_audio_meeting_id: Option<String>,
}

impl Default for MeetingDeepState {
    fn default() -> Self {
        Self {
            initialized: false,
            setup: MeetingSetupUiState::default(),
            capture_system_audio: true,
            note_taker: NoteTakerChoice::None,
            brief_open: false,
            meeting_brief_input: TextEdit::new(""),
            live_note_input: TextEdit::new(""),
            live_title_input: TextEdit::new(""),
            live_title_for_id: None,
            live_insights_on: false,
            live_mic_level: 0.0,
            live_loopback_level: 0.0,
            live_captions: Vec::new(),
            live_capture_status: None,
            live_note_taker_message: None,
            live_workspace_tab: 0,
            recording_meeting_id: None,
            dashboard_changing: false,
            finishing: None,
            background_dismissed: HashSet::new(),
            rerun_busy: None,
            report_prompt_input: TextEdit::new(""),
            report_busy: false,
            custom_reports: Vec::new(),
            qa_busy: false,
            qa_citations: Vec::new(),
            agent: MeetingAgentUiState::default(),
            recovery: MeetingRecoveryUiState::default(),
            screenshots: MeetingScreenshotsUiState::default(),
            reader_editor: None,
            inline_edit_line_id: None,
            inline_edit_speaker: TextEdit::new(""),
            inline_edit_text: TextEdit::new(""),
            inline_title_editing: false,
            inline_title_draft: TextEdit::new(""),
            delete_confirm_id: None,
            archive_export: MeetingArchiveExportState::default(),
            reader_saving: false,
            reader_save_menu_open: false,
            welcome_dismissed: false,
            connection_testing: false,
            connection_test_result: None,
            checkout_busy: false,
            active_audio_meeting_id: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge_meeting::{meeting_agent_levels_sync, meeting_processing_failed};
    use crate::pages::meeting_setup::{
        build_reader_html, build_reader_markdown, build_reader_txt, format_bytes,
    };
    use ow_app::controller::UiMeetingSpeakerSegment;
    use ow_app::runtime_discovery::UiComponentInfo;
    use ow_meeting::state::FinalizationStepState;

    fn sample_detail() -> UiMeetingDetail {
        UiMeetingDetail {
            capture: None,
            note_taker_message: None,
            id: "mtg-test-1".into(),
            origin_device_id: None,
            origin_device_name: None,
            reference: Some("M-001".into()),
            title: "Design Sync".into(),
            started_at: "2026-12-30T10:00:00Z".into(),
            duration_sec: 120,
            speaker_count: 2,
            word_count: 14,
            status: "completed".into(),
            finalization_status: Some("complete".into()),
            background_available: false,
            finalization: None,
            has_notes: true,
            has_insights: false,
            engine_label: "Parakeet".into(),
            audio_path: None,
            has_audio: false,
            has_recording_folder: false,
            reader_revision: "rev-1".into(),
            speakers: vec![
                ReaderSpeaker {
                    key: Some("you".into()),
                    name: "You".into(),
                },
                ReaderSpeaker {
                    key: Some("pat".into()),
                    name: "Pat".into(),
                },
            ],
            agent_annotation: None,
            reader_report: None,
            summary_markdown: "Summary text".into(),
            notes_markdown: "- Initial note".into(),
            captured_notes_markdown: String::new(),
            segments: vec![
                UiMeetingSpeakerSegment {
                    id: "seg-1".into(),
                    speaker_key: Some("you".into()),
                    channel_label: "You".into(),
                    speaker: "You".into(),
                    speaker_color: "#0a84ff".into(),
                    start_sec: 2.0,
                    end_sec: 6.0,
                    text: "Hello team.".into(),
                },
                UiMeetingSpeakerSegment {
                    id: "seg-2".into(),
                    speaker_key: Some("pat".into()),
                    channel_label: "Others".into(),
                    speaker: "Pat".into(),
                    speaker_color: "#30d158".into(),
                    start_sec: 7.0,
                    end_sec: 12.0,
                    text: "Ready to ship.".into(),
                },
            ],
            insights: Vec::new(),
        }
    }

    #[test]
    fn setup_action_covers_ready_capture_only_and_unverified_audio() {
        let mut st = MeetingSetupUiState::default();
        st.reset_for_open(MeetingSetupMode::Start);
        st.models = Some(SetupModels {
            speech: "Parakeet".into(),
            remote: false,
            speech_error: None,
            missing: Vec::new(),
            speakers: None,
            remote_speakers: None,
            ready: true,
        });
        st.audio_result = Some(CheckResult {
            microphone: Signal::Detected,
            microphone_name: "USB Mic".into(),
            system_audio: Signal::Detected,
        });
        let act = st.action().expect("ready action");
        assert_eq!(act.label, "Start Meeting");
        assert!(act.complete);
        assert!(!act.capture_only);

        // Missing local speech model -> capture-only audio fallback
        st.models.as_mut().unwrap().ready = false;
        st.models.as_mut().unwrap().missing.push(UiComponentInfo {
            id: "parakeet".into(),
            name: "Parakeet".into(),
            kind: "model".into(),
            status: "not_installed".into(),
            version: "v3".into(),
            size_bytes: 640_000_000,
            restart_required: false,
            detail: String::new(),
            downloading: false,
            models_dir: None,
            hf_offline: false,
            runtime_id: None,
            gpu_runtime: None,
            gpu_name: None,
        });
        let cap = st.action().expect("capture-only action");
        assert_eq!(cap.label, "Start without live transcription");
        assert!(cap.capture_only);

        // Models ready, mic quiet -> unverified audio
        st.models.as_mut().unwrap().missing.clear();
        st.models.as_mut().unwrap().ready = true;
        st.audio_result.as_mut().unwrap().microphone = Signal::Quiet;
        let unv = st.action().expect("unverified action");
        assert_eq!(unv.label, "Start with unverified audio");
        assert!(!unv.complete);
    }

    #[test]
    fn reader_editor_builds_diffs_and_rejects_duplicate_speakers() {
        let detail = sample_detail();
        let mut ed = MeetingReaderEditorState::open(&detail, ReaderEditorMode::Edit);
        ed.title = TextEdit::new("Design Sync v2");
        ed.roster[1].name = "Patricia".into();
        ed.line_edits.insert(
            "seg-1".into(),
            ReaderLine {
                id: "seg-1".into(),
                text: Some("Hello everyone.".into()),
                speaker: None,
                use_channel: false,
            },
        );
        let draft = ed.build_reader_edit(&detail);
        assert_eq!(draft.title.as_deref(), Some("Design Sync v2"));
        assert_eq!(draft.speakers.len(), 1);
        assert_eq!(draft.speakers[0].name, "Patricia");
        assert_eq!(draft.lines.len(), 1);
        assert!(ed.is_valid(&draft));

        // Duplicate speaker name must fail validation
        ed.new_speaker_input = TextEdit::new("patricia");
        assert!(ed.has_duplicate_speaker());
        let dup_draft = ed.build_reader_edit(&detail);
        assert!(!ed.is_valid(&dup_draft));
    }

    #[test]
    fn meeting_helpers_cover_levels_processing_failure_and_reader_exports() {
        let levels = meeting_agent_levels_sync("claude_code", "claude-sonnet-4-5");
        assert!(levels.contains(&ReasoningEffort::High));
        assert!(levels.contains(&ReasoningEffort::Max));

        let mut detail = sample_detail();
        assert!(!meeting_processing_failed(&detail));
        detail.finalization = Some(FinalizationDocument {
            status: "complete".into(),
            headline: String::new(),
            detail: String::new(),
            can_skip: false,
            summary_stats: None,
            steps: vec![FinalizationStepState {
                key: "cleanup_report".into(),
                label: "Final Cleanup & Report".into(),
                detail: "timeout".into(),
                status: "failed".into(),
            }],
            updated_at: String::new(),
        });
        assert!(meeting_processing_failed(&detail));

        let md = build_reader_markdown(&detail);
        assert!(md.contains("# Design Sync") && md.contains("M-001") && md.contains("Hello team."));
        let txt = build_reader_txt(&detail);
        assert!(txt.contains("Design Sync") && txt.contains("Pat: Ready to ship."));
        let html = build_reader_html(&detail);
        assert!(html.contains("<h1>Design Sync</h1>") && html.contains("Ready to ship."));
        assert_eq!(format_bytes(2048), "2 KB");
    }
}
