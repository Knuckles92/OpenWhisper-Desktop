//! Origin filters select copies already saved in this database. Looking up an
//! online client's live history requires a separate, explicit peer session.
use std::collections::BTreeMap;

use ow_db::OriginFilter;
use serde_json::{Map, Value};

use super::{ApiError, ApiState};

fn select(
    include_remote: bool,
    device: Option<&str>,
    peer: bool,
) -> Result<OriginFilter<'_>, &'static str> {
    if let Some(id) = device {
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("Invalid device_id.");
        }
        if !include_remote {
            return Err("Set include_remote to read a stored copy for a device.");
        }
    }
    if !include_remote {
        return Ok(OriginFilter::LocalOnly);
    }
    if peer {
        return Err("This session cannot read another computer's records.");
    }
    Ok(device.map_or(OriginFilter::All, OriginFilter::Origin))
}

pub(crate) fn query<'a>(
    state: &ApiState,
    params: &'a BTreeMap<String, String>,
) -> Result<OriginFilter<'a>, ApiError> {
    let flag = |key: &str| match params.get(key).map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("false" | "no" | "0" | "off") => Ok(false),
        Some("true" | "yes" | "1" | "on") => Ok(true),
        _ => Err(ApiError::invalid_parameters(format!(
            "{key} must be a boolean."
        ))),
    };
    flag("include_clients")?;
    let peer = state
        .mcp
        .as_ref()
        .is_some_and(|server| server.tools().policy().read_only);
    select(
        flag("include_remote")?,
        params.get("device_id").map(String::as_str),
        peer,
    )
    .map_err(ApiError::invalid_query)
}

pub(crate) fn arguments(
    args: &Map<String, Value>,
    peer: bool,
) -> Result<OriginFilter<'_>, &'static str> {
    let flag = |key: &str| match args.get(key) {
        None => Ok(false),
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err("include_remote and include_clients must be booleans."),
    };
    flag("include_clients")?;
    let device = match args.get("device_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => Some(id.as_str()),
        _ => return Err("Invalid device_id."),
    };
    select(flag("include_remote")?, device, peer)
}

/// Public location for saved copies. Keep filesystem and indexing details private.
pub(crate) fn label(mut item: Value, metadata: Option<&str>) -> Value {
    if let Some(origin) = ow_db::host_index::origin(metadata) {
        item["origin_device_id"] = Value::String(origin.device);
        item["origin_device_name"] = Value::String(origin.name);
    }
    item
}
