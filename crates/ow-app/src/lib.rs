//! UI-framework-agnostic desktop composition root for OpenWhisper.
//!
//! Wires all 10 `ow-*` domain/platform crates into [`controller::AppController`] and
//! supporting services (bootstrap, global hotkeys, background servers, call detection,
//! speech routing, remote AI/models, MCP tools, and diagnostics) with zero dependency on
//! Tauri, WebView2, or any specific GUI toolkit. Both `openwhisper-rune` (Rune GPU UI)
//! and `openwhisper-app` (Tauri v2 shell) build directly on top of this crate.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod bootstrap;
pub mod call_watch;
pub mod consent;
pub mod controller;
pub mod controller_hooks;
pub mod controller_host;
pub mod controller_paired_records;
pub mod controller_plugins;
pub mod controller_storage;
pub mod host_ai;
pub mod hotkeys_runtime;
pub mod logging;
pub mod mcp_app_tools;
pub mod meeting_runtime;
pub mod meeting_setup;
pub mod phase8_dtos;
pub mod remote_ai;
pub mod remote_models;
pub mod runtime;
pub mod runtime_discovery;
pub mod servers;
pub mod speakers;
pub mod speech_router;
pub mod text_endpoints;
