//! Native in-process Meeting Agent loop, prompt charter, request-scoped tool policy,
//! installed-agent delegation, and adaptive checkpoint scheduler.
//!
//! Replaces OpenWhisper's Node (Pi) and Bun (OpenCode) TypeScript sidecars with a single
//! pure-Rust in-process agent loop (`a26-native-agent-loop`, `a27-*`).

pub mod charter;
pub mod external;
pub mod loop_runner;
pub mod remote;
pub mod scheduler;
pub mod tools;

pub use charter::{
    ActivityTick, AgentCoreSelection, ReportView, build_checkpoint_prompt,
    build_consolidation_prompt, build_polish_prompt, copilot_system_prompt, format_segment_line,
    render_compact_state, resolve_agent_core_selection,
};
pub use loop_runner::{
    AgentPassResult, CheckpointPayload, InstalledAgentCore, MeetingAgentCore, NativeAgentConfig,
    NativeAgentCore, PassBudgets,
};
pub use scheduler::{CheckpointScheduler, SchedulerConfig, SchedulerHealth};
pub use tools::{
    MEETING_TOOL_NAMES, MeetingToolHost, REVOKED_AGENT_SOURCES_MESSAGE, ReadSourceProvider,
    StoreToolHost, ToolCallResult, mcp_meeting_tool_definitions, meeting_function_tools,
    noop_function_tool, sanitize_evidence_ids,
};
