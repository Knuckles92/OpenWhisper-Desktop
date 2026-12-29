//! Actions catalog, voice routing, explicit consent gate, and action runtime.

pub mod agents;
pub mod catalog;
pub mod consent;
pub mod desktop;
pub mod routing;
pub mod runtime;
pub mod t3_code;
pub mod walkthrough;

pub use agents::{
    AgentAskResult, app_links, extract_codex_message, format_agent_failure, npm_shim_command,
    parse_claude_answer, parse_claude_result, parse_codex_answer, parse_codex_events,
    parse_codex_tool_features, parse_opencode_result, pick_opencode_model, refuse_acp_request,
    signed_out_message, stopped_message, terminal_argv,
};
pub use catalog::{
    ACTION_DESCRIPTION_MAX_CHARS, ACTION_NAME_MAX_CHARS, AGENT_ACTION_ID, Action, ActionKind,
    ActionOutput, ActionPreset, ActionShaping, AgentActionMode, AgentSurface, CLAUDE_APP_TEXT_MAX,
    CONTEXT_CLOSE, CONTEXT_OPEN, INSTALLED_AGENTS, LINK_TEMPLATE_MAX_CHARS, MAX_ACTIONS,
    MAX_SPOKEN_NAMES, PublicAction, REFUSED_LINK_SCHEMES, SPOKEN_NAME_MAX_CHARS, action_presets,
    action_secret_name, action_summary_copy, agent_display_name, build_webhook_action_payload,
    default_params_for, delete_action, expand_link_template, find_action, link_scheme,
    load_actions, new_action_id, normalize_spoken_names, prompt_with_context, sanitize_params,
    save_action, shape_agent_prompt, validate_action,
};
pub use consent::{
    ActionConsentGate, ActionDisclosure, AlwaysConfirmGate, ConsentDecision, FailClosedConsentGate,
    ScriptedConsentGate, build_action_disclosure,
};
pub use routing::{
    ChoiceAnswer, FakeVoiceRouteJudge, GateMatch, JudgeAnswers, Judgment, ROUTE_CONFIDENCE,
    ROUTE_NONE, ROUTE_TIMEOUT_SECS, RouteDecision, RoutePlan, RouteTrigger, RoutingFailure,
    RoutingStatus, TEXT_MODEL_ROUTE_TIMEOUT_SECS, VoiceRouteJudge, VoiceRouter, gate,
    phonetic_sound, routing_status, words_sound_alike,
};
pub use runtime::{
    ActionExecutionContext, ActionOutcome, ActionRuntime, AgentDispatcher, ClipboardSink,
    DISABLED_ACTION_MESSAGE, FakeAgentDispatcher, FakeClipboardSink, FakeLinkOpener, LinkOpener,
    MISSING_ACTION_MESSAGE, NO_CHANNEL_LISTENER_MESSAGE, NO_SCRIPTS_LISTENER_MESSAGE,
    PROGRAM_WORDS_REFUSED_MESSAGE, parse_reply_text, program_words_allowed, short_notice_text,
};
