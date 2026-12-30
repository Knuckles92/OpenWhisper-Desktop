//! BackendBridge extensions and event hooks for Settings, Actions, Hooks, Plugins, Transforms, Backups, Stats.

use crate::state::AppState;
use serde_json::Value;

pub fn on_event(_s: &mut AppState, _event_name: &str, _payload: &Value, _tx: &mut rune::Tx) {}
