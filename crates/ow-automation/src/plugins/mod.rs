//! Opt-in plugins: one Python file each, that changes dictated words or answers events.
//!
//! The format is Python OpenWhisper's plugin API 1 (`docs/plugins.md` there), so its plugins work
//! here unchanged. Installing reads a plugin's header and checks its syntax. Its code runs only
//! after the user turns on that exact copy, in a process of its own per call.

mod library;
mod runtime;

pub use library::{
    MAX_PLUGIN_BYTES, MAX_PLUGINS, Plugin, PluginOption, github_file, installed, parse, saved,
};
pub(crate) use runtime::FILTER_TIMEOUT;
pub use runtime::{PluginEngine, PluginRun, PythonFinder, plugins_paused};
