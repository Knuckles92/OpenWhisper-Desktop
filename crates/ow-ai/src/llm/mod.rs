//! Multi-provider LLM catalog, SSE streaming with tool calls, sanitized provider error
//! formatting (`a27-provider-error-text`), local server discovery, and cleanup/rewrite client.

pub mod catalog;
pub mod client;
pub mod endpoints;
pub mod errors;
pub mod profiles;
pub mod protocol;
pub mod sse;

pub use catalog::{
    MAX_CONTEXT_WINDOW, MAX_OUTPUT_TOKENS, MIN_CONTEXT_WINDOW, MIN_OUTPUT_TOKENS, ReasoningFormat,
    THINKING_ORDER, TextModelSpec, agent_levels, describe_llama_cpp_model, describe_lm_studio,
    describe_localai, describe_ollama_model, describe_vllm_model, effective_level,
    effective_level_str, endpoint_levels, filter_openai_chat_models, forget_server_specs,
    levels_for, model_spec, nearest_level, remember_server_specs, server_root, server_spec,
    server_specs_known, spec_by_name, spec_from_mapping, thinking_label,
};
pub use client::{
    ByteStream, CANCELED_MESSAGE, CleanupCallResult, EMPTY_REWRITE_MESSAGE, HttpLlmClient,
    HttpRequest, HttpResponse, HttpStreamResponse, LONG_TEXT_CHARS, LONG_TEXT_TIMEOUT_S,
    LlmTransport, MAX_REWRITE_TEXT_CHARS, MockHttpReply, MockHttpTransport, MockLlmClient,
    NEEDS_SELECTION_MESSAGE, NEEDS_SELECTION_SENTINEL, NO_INSTRUCTION_MESSAGE, NO_PROVIDER_MESSAGE,
    REWRITE_TIMEOUT_S, ReqwestLlmClient, ReqwestLlmTransport, TIMED_OUT_MESSAGE, TOO_LONG_MESSAGE,
    TextLlmClient, TranscriptCleanupClient, cleanup_attempt_budget, compose_rewrite_prompt,
    describe_rewrite_error, is_rewrite_refusal, provider_env_key, rewrite_budget_s,
};
pub use errors::{
    CORRUPTED_SIGNATURE_SENTENCE, KeyCheckResult, STREAM_CONNECTION_ERROR, STREAM_DROPPED_ERROR,
    STREAM_FAILED_ERROR, STREAM_MALFORMED_ERROR, STREAM_TIMEOUT_ERROR, clean_provider_message,
    error_type_status, format_model_turn_error, names_corrupted_signature, parse_retry_after,
    provider_error_message, provider_error_message_json, status_stream_error,
};
pub use profiles::{
    ANTHROPIC_BASE_URL, AUTH_FREE_API_KEY, BUILTIN_KINDS, DEFAULT_CLEANUP_OPENAI_MODEL,
    DEFAULT_CLEANUP_OPENROUTER_MODEL, DEFAULT_CLEANUP_PROVIDER, DEFAULT_CLEANUP_TIMEOUT_S,
    GOOGLE_BASE_URL, GROQ_BASE_URL, KeyStatus, LOCAL_SERVERS, LlmProtocol, LocalServerPreset,
    MAX_CUSTOM_PROFILES, MAX_PROFILE_NAME_LEN, OPENAI_BASE_URL, OPENCODE_GO_BASE_URL,
    OPENCODE_ZEN_BASE_URL, OPENROUTER_BASE_URL, TextLlmProfile, TextLlmSnapshot, builtin_profile,
    builtin_profiles, chat_request_options, consent_destination, credential_label,
    credential_status, default_model_for_profile, destination_is_remote, get_profile,
    is_builtin_kind, is_local_server_id, is_loopback_url, is_profile_kind, known_profile_ids,
    list_custom_profiles, list_profiles, local_server_default_url, new_custom_profile_id,
    normalize_base_url, normalize_local_server_url, parse_custom_profile, parse_reasoning_effort,
    profile_display_name, profile_from_agent_config, provider_headers, reasoning_effort_str,
    remove_custom_profile, resolve_api_key, resolve_meeting_llm_model, resolve_meeting_llm_profile,
    resolve_meeting_llm_provider, resolve_transcript_cleanup_model,
    resolve_transcript_cleanup_provider, resolve_transcript_cleanup_reasoning, save_local_server,
    snapshot_from_meeting, snapshot_from_profile, upsert_custom_profile, url_host,
    validate_api_key_env, validate_custom_protocol, validate_profile_name,
};
pub use protocol::{
    GenerateRequest, LlmUsage, StreamAccumulator, StreamDelta, StreamEvent, StreamOptions,
    TextResult, ToolCall, ToolFunction, WireRequest, accumulator_for, build_wire_request,
    parse_wire_response,
};
pub use sse::{SseEvent, SseParser};
