//! BackendBridge extensions and event hooks for Remote Engine, Host Dashboard, Pairing, and Paired Records.

use crate::state::AppState;
use serde_json::Value;

pub fn on_event(_s: &mut AppState, _event_name: &str, _payload: &Value, _tx: &mut rune::Tx) {}
