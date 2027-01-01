//! Walkthrough capture sessions, timed section splitting, Snap annotation & geometry math,
//! storyboard library, AI write-up orchestration, and native PDF/DOCX/Markdown exporters.

#![forbid(unsafe_code)]

pub mod desktop;
pub mod document;
pub mod error;
pub mod library;
pub mod live;
pub mod markdown;
pub mod sections;
pub mod session;
pub mod snap;
pub mod snap_session;
pub mod storage;
pub mod word;
pub mod write_up;

// Both live capture and PDF export use installed fonts. Avoid a second
// discovery pass when exporting a guide with annotated screenshots.
static FONTS: std::sync::LazyLock<std::sync::Mutex<cosmic_text::FontSystem>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(cosmic_text::FontSystem::new()));

// Preserve top-level re-exports used across workspace crates.
pub use document::{
    PdfLayoutReport, encode_pdf_metadata_string, encode_pdf_text_winansi, page_dimensions_pt,
    render_markdown_pdf_bytes, render_pdf_bytes, write_markdown_pdf, write_pdf,
};
pub use error::{Result, WalkthroughError};
pub use library::{
    LibraryEntry, LibrarySearchHit, MAX_RETENTION_DAYS, MAX_STYLE_NAME, MAX_STYLES, ReviewEdit,
    WriteUpStyle, WriteUpVersionInfo, allocate_number, build_documents, default_style,
    delete_entry, delete_style, entries, expired_entries, folder_numbers, format_number,
    held_notes, join_write_up, latest_completed_folder, list_library, load_result, load_styles,
    number_for, parse_ref_number, prune, read_number, resolve_folder, retention_days,
    retry_write_up, save_review, save_style, save_write_up, saved_styles, search_library,
    set_retention, starter_styles, style_for, style_named, write_up_parts, write_up_shot,
    write_up_versions,
};
pub use markdown::{
    ABOUT_LINE, MarkdownBlock, ORDER_LINE, RenderPart, clock, escape_block_markers, format_about,
    format_label, format_meta, format_step_heading, format_when, header_lines, image_target,
    is_default_step_caption, is_placeholder_step_title, marked_text, paragraphs,
    parse_markdown_blocks, part_shot_count, render_markdown, strip_inline_markdown,
    walkthrough_parts, write_markdown,
};
pub use ow_core::CoreError;
pub use sections::{
    AlignedTranscript, Clip, FRAME_S, MIN_CLIP_S, PcmWav, QUIET_RATIO, REACH_S, Stretch,
    TranscriptSegment, TranscriptWord, check_wav_complete, clip_stretches, cut_frames,
    encode_pcm16_wav_bytes, parse_pcm16_wav_bytes, piece_for_time, quietest_frame, read_pcm16_wav,
    split_recording, split_transcript_by_marks, split_transcript_by_storyboard, without_gaps,
    write_pcm16_wav,
};
pub use session::{
    AGENT_DUTY, AutoModeAction, AutoModeConfig, AutoModeEvent, AutoModeState, AutoModeStateMachine,
    DEFAULT_AUTO_CLICK_SETTLE_MS, DEFAULT_AUTO_MIN_INTERVAL_MS, DraftMetadata, DraftShot,
    FakeWalkthroughAudioPort, FakeWalkthroughSnapPort, FakeWalkthroughSpeechPort,
    FakeWalkthroughWriteUpPort, Note, Shot, Storyboard, WalkthroughAudioPort, WalkthroughResult,
    WalkthroughSession, WalkthroughSessionState, WalkthroughSnapPort, WalkthroughSpeechPort,
    WalkthroughWriteUpPort, WriteUpPortRequest, WriteUpPortResponse, attach_draft_audio,
    attach_recovered_audio, consolidate_resumed_audio, draft_audio_name, draft_has_audio,
    find_draft_audio, read_draft, recover_session, transcribe_sections_with_port,
};
pub use snap::{
    ARROW_BEND, ARROW_MAX_BEND, ARROW_WIDTH, Annotation, AnnotationStack, BLUR_BLOCK_SIZE,
    BOX_FILL_ALPHA, BOX_RADIUS, BOX_WIDTH, Color, EDGE_MARGIN, GRAB_CORNER, GRAB_INSIDE,
    GRAB_OUTSIDE, Grab, HIGHLIGHTER_ALPHA, HIGHLIGHTER_WIDTH, LABEL_PAD_X, LABEL_PAD_Y,
    LABEL_RADIUS, MIN_DRAG, MIN_SELECTION, MIN_WINDOW_TARGET, MonitorInfo, PEN_WIDTH, Point,
    PointF, REDACTION_COLOR, Rect, RectF, RgbaImage, SNAP_DISTANCE, SNAP_GRIM_REASON,
    SNAP_MAC_REASON, SNAP_MIN_REFRESH_HZ, SNAP_OTHER_REASON, SNAP_SETTLE_HYPRLAND_MS,
    SNAP_SETTLE_MACOS_MS, SNAP_SETTLE_MIN_MS, SNAP_WAYLAND_REASON, STEP_RADIUS, STEP_RING,
    SWATCHES, Size, SnapDesktop, SnapSupport, SnapTool, Swatch, TOOLBAR_GAP, WindowInfo,
    annotation_bounds, badge_rect, composite_annotations, crop_and_composite, device_rect,
    extend_draft, grab_at, ink_for, label_rect, logical_frame, meaningful, monitor_at, new_draft,
    place_toolbar, resized, settle_ms, snap_point, snap_support, span, uses_grim, virtual_bounds,
    window_targets, window_under_pointer,
};
pub use storage::{
    AUDIO_NAME, CAPTURES_FOLDER, COUNTER_NAME, DOCX_NAME, DRAFT_NAME, DocumentFormat,
    FIXED_WALKTHROUGH_FILES, Look, MANIFEST_NAME, MANIFEST_VERSION, MARKDOWN_NAME,
    MAX_METADATA_BYTES, ORIGINAL_MANIFEST_NAME, PDF_NAME, PREFERENCES_NAME, SCREENSHOTS_FOLDER,
    Section, TITLE, WRITE_UP_DOCX_NAME, WRITE_UP_MARKDOWN_NAME, WRITE_UP_PDF_NAME, Walkthrough,
    atomic_json, atomic_write_bytes, captures_root, document_settings, earlier_write_up_version,
    is_fixed_walkthrough_file, is_symlink, is_valid_folder_name, is_valid_resumed_audio_name,
    is_valid_shot_name, load_document, local_file, new_capture_folder, new_capture_folder_naive,
    new_screenshot_path, new_screenshot_path_naive, parse_timestamp, publish_files,
    read_json_value, relative_posix, tidy_text, write_manifest,
};
pub use word::{
    render_docx_bytes, render_markdown_docx_bytes, write_docx, write_markdown_docx, xml_escape,
};
pub use write_up::{
    DEFAULT_INSTRUCTIONS, WRITE_UP_AGENT_SETTING, WRITE_UP_STALL_S, WRITE_UP_TIMEOUT_S,
    WriteUpOptions, agent_display_name, build_reading_prompt, build_system_charter,
    build_viewing_prompt, earlier_write_ups, format_held_notes, parse_document_text,
    publish_write_up, run_write_up, split_look, write_up_names, written_up,
};
