//! Meeting Intelligence: voice commands, live/final highlights, citation verification,
//! insight review, past-meeting recall, local semantic search, knowledge-folder document
//! indexers (`.txt`, `.md`, `.docx`, `.pptx`, `.xlsx`), and custom reports.
//!
//! Strictly enforces `a29-local-meeting-judgments` & `a30-dashboard-local-judgments`:
//! every background judgment (highlights, citations, voice commands, insight review,
//! semantic search) runs ONLY against a local `FastJudge` (`require_local_judge`).

pub mod citations;
pub mod highlights;
pub mod knowledge;
pub mod recall;
pub mod reports;
pub mod review;
pub mod voice;

pub use citations::CitationVerifier;
pub use highlights::{LiveHighlightsStatus, LiveHighlightsWorker};
pub use knowledge::{
    CombinedReadSources, KnowledgeFileHit, KnowledgeFolderIndex, extract_document_text,
};
pub use recall::{MeetingRecallService, SEMANTIC_SEARCH_LOCAL_MESSAGE, SemanticSearchResult};
pub use reports::{CustomReportOutcome, CustomReportRunner, render_report_corpus};
pub use review::{InsightReviewOutcome, InsightReviewer};
pub use voice::{
    DEFAULT_WAKE_NAMES, VoiceCommandListener, VoiceCommandOutcome, VoiceFeedback,
    compile_wake_pattern, extract_topic, mentions_assistant, parse_spoken_correction,
    voice_command_guide,
};
