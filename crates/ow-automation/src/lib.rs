//! OpenWhisper Automation, Actions, Hooks, Live/History HTTP+SSE API, MCP Server,
//! and Claude Code Channel Bridge.
//!
//! Strictly layered on `ow-core` and `ow-db` only, with zero `unsafe` code.

#![forbid(unsafe_code)]

pub mod actions;
pub mod api;
pub mod error;
pub mod hooks;
pub mod mcp;
pub mod permissions;
pub mod plugins;

/// Default loopback port for the standalone OpenWhisper History REST API.
pub const DEFAULT_HISTORY_API_PORT: u16 = 8766;
/// Default loopback port for the in-app OpenWhisper MCP & Live API server.
pub const DEFAULT_MCP_PORT: u16 = 8767;

pub use error::{AutomationError, AutomationResult};
pub use ow_core::CoreError;
pub use permissions::{Permission, describe_permissions, is_granted, require_permission};
