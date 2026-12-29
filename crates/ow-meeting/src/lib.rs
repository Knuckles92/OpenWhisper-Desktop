//! OpenWhisper Meeting Mode & Meeting Intelligence crate (`ow-meeting`).
//!
//! # Architecture & Privacy Invariants
//! - Allowed internal dependencies: `ow-core`, `ow-db`, `ow-engine`, `ow-ai` ONLY.
//! - Native in-process Rust agent loop (`agent::NativeAgentCore`) over `ow_ai::llm`
//!   streaming + tool calls — zero Node/Bun sidecars (`a26-native-agent-loop`, `a27-*`).
//! - Per-meeting destination consent via [`consent::MeetingConsentGate`], never stored
//!   across meetings (`a04-meeting-insights-per-meeting`, `a24-insights-on-after-approval`,
//!   `a30-dashboard-fresh-approval`).
//! - Local-only Fast Judgments for highlights, citations, voice commands, semantic search,
//!   and insight review (`a29-local-meeting-judgments`, `a30-dashboard-local-judgments`).
//! - Revoked agents cannot read past meetings or the knowledge folder (`a29-revoked-agent-reads`).
//! - Explicit desktop-only OpenAI speaker pass sending ONLY system audio
//!   (`a04-meeting-speaker-pass-desktop-only`, `a10-openai-speakers-read-local`,
//!   `a25-openai-speakers-desktop-only`).
//! - Dynamic ONNX Runtime FFI (`libloading`, never statically linked) is delegated to
//!   `ow_engine::onnx` so `ow-meeting` contains zero `unsafe` code (`AGENTS.md` Rule 3).

pub mod agent;
pub mod asr;
pub mod calls;
pub mod capture;
pub mod consent;
pub mod diarize;
pub mod echo;
pub mod engine;
pub mod error;
pub mod export;
pub mod finalization;
pub mod intel;
pub mod live;
pub mod playback;
pub mod recovery;
pub mod refinalize;
pub mod state;
pub mod web;

pub use consent::{
    ConsentDecision, ConsentDestination, ConsentPurpose, DenyAllConsentGate,
    InsightsConsentRequest, MeetingConsentGate, MeetingConsentGrant, OpenAiSpeakerPassGrant,
    ScriptedConsentGate, SpeakerPassConsentRequest, automatic_speaker_pass_refusal,
    resolve_meeting_speaker_backend,
};
pub use engine::{
    AgentCoreFactory, INSIGHTS_APPROVAL_REQUIRED_MSG, IngestFrameOutcome, MeetingEndOutcome,
    MeetingEngine, MeetingEngineDeps, MeetingStartOptions, MeetingStartOutcome,
    NOTE_ADJUSTMENT_REQUIRES_INSIGHTS_MSG, RotatedTokens, screenshots,
};
pub use error::{MeetingError, MeetingResult};
pub use ow_core::CoreError;
