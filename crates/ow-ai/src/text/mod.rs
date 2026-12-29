//! Personalization & text processing: personal dictionary, snippets with light Markdown,
//! per-app writing styles, cleanup levels/prompts/profiles, transforms, and recognition context.

pub mod app_styles;
pub mod dictionary;
pub mod profiles;
pub mod prompts;
pub mod recognition;
pub mod snippets;
pub mod transforms;
pub mod vocabulary;

pub use app_styles::{
    AppStyle, AppStyleOverride, BuiltinAppEntry, FocusIdentity, FocusSnapshot, focus_prompt_block,
    is_copy_line_editor, is_terminal_app,
};
pub use dictionary::{
    CorrectionTracker, LEARN_DELAY_S, LEARN_SIGHTINGS, MAX_RECOGNITION_PHRASES, PROMPT_MAX_CHARS,
    PROMPT_MAX_PROTECTED, PROMPT_MAX_TERMS, apply_replacements, correction_tokens, is_common_word,
    learned_correction, load_dictionary, parse_heard, prompt_block as dictionary_prompt_block,
    recognition_phrases, reverted_cleanup,
};
pub use profiles::{
    CleanupProfile, cleanup_may_run, compose_profile_prompt, find_cleanup_profile,
    load_cleanup_profiles, normalize_hotkey, starter_profiles,
};
pub use prompts::{
    CLEANUP_LEVEL_SEGMENTS, CUSTOM_LABEL, CUSTOM_LEVEL_VALUE, CleanupLevelSegment,
    EffectiveCleanupLevel, LEGACY_DEFAULT_PROMPT, PRESET_HIGH_PROMPT, PRESET_LIGHT_PROMPT,
    PRESET_MEDIUM_PROMPT, RULE_POLISH_PROMPT, base_prompt, compose_cleanup_prompt_with_rules,
    custom_prompt, inline_lists_block, is_built_in_prompt, level_label, preset_prompt,
    resolve_cleanup_rules, resolve_level, resolve_transcript_cleanup_prompt,
};
pub use recognition::{
    MAX_PHRASE_CHARS, OPENAI_MAX_KEYWORDS, OPENAI_PROMPT_MAX_CHARS, RecognitionContext,
    SUPPORT_AFTER, SUPPORT_MODEL, engine_support, keywords, language_code, vocabulary_prompt,
};
pub use snippets::{
    SnippetExpansion, SnippetPlan, expand as expand_snippets, load_snippets, markdown_to_html,
    markdown_to_plain, normalize_trigger, plain_text as snippet_plain_text, plan_expansion,
    prompt_guard as snippet_prompt_guard, snippet_html, trigger_note,
};
pub use transforms::{
    MAX_TRANSFORMS, TRANSFORM_NAME_MAX_CHARS, TextTransform, find_transform, load_transforms,
    starter_transforms,
};
pub use vocabulary::{fold_str, fold_with_origin, replace_terms};
