//! OpenWhisper Text AI, Personalization, Multi-Provider LLM/SSE, FastJudge,
//! Installed Coding Agents, and Command Mode crate (`ow-ai`).
//!
//! Strictly depends on `ow-core` only and forbids all `unsafe` code.

#![forbid(unsafe_code)]

pub mod agents;
pub mod command;
pub mod error;
pub mod judge;
pub mod llm;
pub mod text;

pub use error::{AiError, AiResult, CancelToken};
pub use ow_core::CoreError;
