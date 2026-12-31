//! OpenWhisper MCP tool registry (36 tools covering saved history, meetings,
//! annotations/tags, personalization CRUD, settings, and policy-gated live tools).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use ow_core::{AppInfo, JobSource};
use ow_db::OriginFilter;
use ow_db::agent_search::TranscriptEdits;
use ow_db::refs::{RecordKind, RefRepository};
use ow_db::{
    AnnotationInput, Database, ExternalRef, HistoryFilter, HistoryRepository, HistoryUpdate,
    MeetingFilter, MeetingsRepository, NewDictionaryTerm, NewSnippet, PersonalizeRepository,
    StatsFilter, StatsRepository, UpsertAppStyle,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::api::control::AppControlPort;
use crate::api::history::{
    MAX_PAGE_LIMIT, decode_cursor, encode_cursor, matching_meetings, parse_rfc3339_tz, search_page,
};
use crate::api::live::{MAX_ACTION_TEXT_CHARS, MAX_NOTICE_TEXT_CHARS, MAX_NOTICE_TITLE_CHARS};
use crate::hooks::event_bus::{
    EVENTS_GAP_TYPE, EventBus, LABEL_CLAUDE_CHANNEL, LABEL_SSE, is_public_event_type,
};
use crate::mcp::app_tools::{AppTool, app_tools, check_arguments, find_app_tool};
use crate::permissions::{Permission, describe_permissions, require_permission};

/// Session policy gating live tools, mutations, and MCP Events
/// (`docs/port/differences.md` `a19-live-api-not-served`, `a20-host-mcp-read-only`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpSessionPolicy {
    /// Whether live dictation/recording/action/event tools are exposed and callable.
    /// Defaults to `false` in desktop sessions (`a19-live-api-not-served`).
    pub allow_live_tools: bool,
    /// When `true`, restrict history queries strictly to local database records.
    pub local_history_only: bool,
    /// When `true`, block all write/mutation tools (e.g. time-limited peer read-only session).
    pub read_only: bool,
    /// Whether MCP Events (`events/*`) are permitted on this session.
    pub allow_events: bool,
}

impl Default for McpSessionPolicy {
    fn default() -> Self {
        Self::saved_only()
    }
}

impl McpSessionPolicy {
    /// Safe desktop session default: saved content only, no live tools or recording controls.
    #[must_use]
    pub const fn saved_only() -> Self {
        Self {
            allow_live_tools: false,
            local_history_only: true,
            read_only: false,
            allow_events: false,
        }
    }

    /// Strict read-only session (e.g. 15-minute paired peer grant).
    #[must_use]
    pub const fn read_only_saved() -> Self {
        Self {
            allow_live_tools: false,
            local_history_only: true,
            read_only: true,
            allow_events: false,
        }
    }

    /// Full local automation session (opt-in live tools + MCP Events).
    #[must_use]
    pub const fn full_local() -> Self {
        Self {
            allow_live_tools: true,
            local_history_only: true,
            read_only: false,
            allow_events: true,
        }
    }
}

/// Result returned by executing one MCP tool.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolResult {
    pub is_error: bool,
    pub structured: Option<Value>,
    pub text: String,
}

impl McpToolResult {
    #[must_use]
    pub fn ok(value: Value) -> Self {
        let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
        Self {
            is_error: false,
            structured: Some(value),
            text,
        }
    }

    #[must_use]
    pub fn err(tool_name: &str, message: impl Into<String>) -> Self {
        Self {
            is_error: true,
            structured: None,
            text: format!("Error executing tool {tool_name}: {}", message.into()),
        }
    }

    /// Convert to MCP `tools/call` response content object.
    #[must_use]
    pub fn to_mcp_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert(
            "content".to_owned(),
            json!([{ "type": "text", "text": self.text }]),
        );
        if let Some(ref structured) = self.structured {
            obj.insert("structuredContent".to_owned(), structured.clone());
        }
        obj.insert("isError".to_owned(), json!(self.is_error));
        Value::Object(obj)
    }
}

/// MCP tool descriptor exposed by `tools/list`.
#[derive(Debug, Clone)]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub is_live: bool,
    pub is_write: bool,
    pub input_schema: Value,
    pub annotations: Value,
}

impl ToolDefinition {
    #[must_use]
    pub fn to_wire_json(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.input_schema,
            "annotations": self.annotations,
        })
    }
}

use ow_core::mcp_preferences;
pub use ow_core::mcp_preferences::validate_setting_control;

const HISTORY_READS: &[&str] = &[
    "search_history",
    "list_transcriptions",
    "get_transcription",
    "list_meetings",
    "get_meeting",
    "list_meeting_segments",
    "get_meeting_segment",
    "get_meeting_insights",
    "get_record_annotation",
];

/// OpenWhisper MCP tool registry backed by `ow-db`, [`AppControlPort`], and [`EventBus`].
pub struct McpToolRegistry {
    db: Database,
    control: Arc<dyn AppControlPort>,
    bus: EventBus,
    policy: McpSessionPolicy,
    definitions: Vec<ToolDefinition>,
}

/// Cursors bind to the operation and every selection filter. The caller
/// may change page size without changing the selected records.
struct HistoryPageRequest {
    scope: String,
    limit: usize,
    offset: usize,
}

impl HistoryPageRequest {
    fn parse(name: &str, args: &Map<String, Value>) -> Result<Self, String> {
        let filters: BTreeMap<_, _> = args
            .iter()
            .filter(|(k, v)| !matches!(k.as_str(), "limit" | "offset" | "cursor") && !v.is_null())
            .collect();
        let scope = format!("{name}|{}", json!(filters));
        let limit = parse_opt_limit(args.get("limit"), 20)?;
        let offset = match args.get("cursor") {
            None | Some(Value::Null) => match args.get("offset") {
                None => 0,
                Some(v) => v
                    .as_u64()
                    .filter(|n| *n <= isize::MAX as u64)
                    .ok_or("Invalid offset.")? as usize,
            },
            Some(Value::String(cursor)) if !args.contains_key("offset") => {
                decode_cursor(cursor, &scope).map_err(|err| err.message)?
            }
            _ => return Err("Use a cursor or an offset, not both.".to_owned()),
        };
        Ok(Self {
            scope,
            limit,
            offset,
        })
    }

    fn reply(&self, mut items: Vec<Value>, total: Option<usize>) -> McpToolResult {
        let has_more = items.len() > self.limit;
        items.truncate(self.limit);
        let next = has_more.then(|| encode_cursor(&self.scope, self.offset + items.len()));
        let mut reply = json!({"items":items,"next_cursor":next,"has_more":has_more});
        if let Some(total) = total {
            reply["total"] = json!(total);
        }
        McpToolResult::ok(reply)
    }
}

impl McpToolRegistry {
    #[must_use]
    pub fn new(
        db: Database,
        control: Arc<dyn AppControlPort>,
        bus: EventBus,
        policy: McpSessionPolicy,
    ) -> Self {
        let mut definitions = build_tool_definitions();
        if !policy.read_only {
            for tool in definitions
                .iter_mut()
                .filter(|t| HISTORY_READS.contains(&t.name))
            {
                let props = &mut tool.input_schema["properties"];
                props["include_remote"] = json!({
                    "type":"boolean", "default":false,
                    "description":"Include copies from other computers already stored in this database."
                });
                props["device_id"] = json!({
                    "type":"string", "minLength":1, "maxLength":64,
                    "description":"With include_remote, limit results to this original computer."
                });
                if matches!(
                    tool.name,
                    "search_history" | "list_transcriptions" | "list_meetings"
                ) {
                    props["include_clients"] = json!({
                        "type":"boolean", "default":false,
                        "description":"Compatibility flag. Live client history requires a separate peer session."
                    });
                }
            }
        }
        Self {
            db,
            control,
            bus,
            policy,
            definitions,
        }
    }

    /// Active session policy.
    #[must_use]
    pub const fn policy(&self) -> McpSessionPolicy {
        self.policy
    }

    /// List tool definitions permitted under the current [`McpSessionPolicy`].
    #[must_use]
    pub fn list_tools(&self) -> Vec<Value> {
        self.definitions
            .iter()
            .filter(|t| !t.is_live || self.policy.allow_live_tools)
            .filter(|t| !t.is_write || !self.policy.read_only)
            .map(ToolDefinition::to_wire_json)
            .chain(
                app_tools()
                    .iter()
                    .filter(|t| self.offers_app_tool(t))
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "inputSchema": t.input_schema,
                            "annotations": t.annotations,
                        })
                    }),
            )
            .collect()
    }

    /// Returns `true` if `name` is available under the current policy.
    #[must_use]
    pub fn has_tool(&self, name: &str) -> bool {
        self.definitions.iter().any(|t| {
            t.name == name
                && (!t.is_live || self.policy.allow_live_tools)
                && (!t.is_write || !self.policy.read_only)
        }) || find_app_tool(name).is_some_and(|t| self.offers_app_tool(t))
    }

    fn offers_app_tool(&self, tool: &AppTool) -> bool {
        self.policy.allow_live_tools && !(self.policy.read_only && tool.is_write())
    }

    fn call_app_tool(&self, tool: &AppTool, arguments: &Value) -> McpToolResult {
        if let Some(permission) = tool.permission
            && let Err(err) = require_permission(&self.control.get_settings(), permission)
        {
            return McpToolResult::err(&tool.name, err.to_string());
        }
        match check_arguments(tool, arguments) {
            Ok(args) => match self.control.call_app_tool(&tool.name, &args) {
                Ok(value) => McpToolResult::ok(value),
                Err(err) => McpToolResult::err(&tool.name, err.to_string()),
            },
            Err(why) => McpToolResult::err(&tool.name, why),
        }
    }

    /// Execute `name` with `arguments` (JSON object). Returns `None` if no such tool is exposed.
    pub fn call(&self, name: &str, arguments: &Value) -> Option<McpToolResult> {
        let Some(def) = self.definitions.iter().find(|t| t.name == name) else {
            let tool = find_app_tool(name).filter(|_| self.policy.allow_live_tools)?;
            if self.policy.read_only && tool.is_write() {
                return Some(McpToolResult::err(name, "This MCP session is read-only."));
            }
            return Some(self.call_app_tool(tool, arguments));
        };
        if def.is_live && !self.policy.allow_live_tools {
            return None;
        }
        if def.is_write && self.policy.read_only {
            return Some(McpToolResult::err(name, "This MCP session is read-only."));
        }
        let Some(args) = arguments.as_object() else {
            return Some(McpToolResult::err(name, "arguments must be a JSON object."));
        };

        if let Err(message) = self.check_write_permission(name) {
            return Some(McpToolResult::err(name, message));
        }
        let args = &self.resolve_references(args);
        let origin = if HISTORY_READS.contains(&name) {
            match crate::api::origin::arguments(args, self.policy.read_only) {
                Ok(origin) => origin,
                Err(message) => return Some(McpToolResult::err(name, message)),
            }
        } else {
            OriginFilter::LocalOnly
        };

        let result = match name {
            // Core / Status / Settings
            "get_status" => self.tool_get_status(),
            "get_capabilities" => self.tool_get_capabilities(),
            "get_settings" => self.tool_get_settings(),
            "update_settings" => self.tool_update_settings(args),

            // Saved History
            "search_history" => self.tool_search_history(args, origin),
            "list_transcriptions" => self.tool_list_transcriptions(args, origin),
            "get_transcription" => self.tool_get_transcription(args, origin),
            "retitle_transcription" => self.tool_retitle_transcription(args),
            "tag_transcription" => self.tool_tag_transcription(args),
            "annotate_record" => self.tool_annotate_record(args),
            "get_record_annotation" => self.tool_get_record_annotation(args, origin),
            "organize_transcriptions" => self.tool_organize_transcriptions(args),
            "get_stats" => self.tool_get_stats(args),

            // Meetings
            "list_meetings" => self.tool_list_meetings(args, origin),
            "get_meeting" => self.tool_get_meeting(args, origin),
            "list_meeting_segments" => self.tool_list_meeting_segments(args, origin),
            "get_meeting_segment" => self.tool_get_meeting_segment(args, origin),
            "get_meeting_insights" => self.tool_get_meeting_insights(args, origin),
            "retitle_meeting" => self.tool_retitle_meeting(args),

            // Personalization CRUD
            "list_dictionary_terms" => self.tool_list_dictionary(args),
            "add_dictionary_term" => self.tool_add_dictionary(args),
            "delete_dictionary_term" => self.tool_delete_dictionary(args),
            "list_snippets" => self.tool_list_snippets(args),
            "add_snippet" => self.tool_add_snippet(args),
            "delete_snippet" => self.tool_delete_snippet(args),
            "list_app_styles" => self.tool_list_app_styles(args),
            "upsert_app_style" => self.tool_upsert_app_style(args),
            "delete_app_style" => self.tool_delete_app_style(args),

            // Live Tools (strictly gated by policy.allow_live_tools)
            "get_live_state" => self.tool_get_live_state(),
            "list_actions" => self.tool_list_actions(),
            "run_action" => self.tool_run_action(args),
            "start_dictation" => self.tool_start_dictation(args),
            "stop_dictation" => self.tool_stop_dictation(),
            "cancel_dictation" => self.tool_cancel_dictation(),
            "recent_events" => self.tool_recent_events(args),
            "notify_user" => self.tool_notify_user(args),

            _ => return None,
        };
        Some(result)
    }

    /// Saved-content writes that need the user's permission in Settings > API & MCP. Retitling,
    /// settings and live tools check their own.
    fn check_write_permission(&self, name: &str) -> Result<(), String> {
        let settings = self.control.get_settings();
        match name {
            "tag_transcription" | "annotate_record" | "organize_transcriptions"
                if !settings.automation.mcp_manage_annotations =>
            {
                Err("Allow agent notes and tags in RustyWhisper Settings > API & MCP.".to_owned())
            }
            "add_dictionary_term"
            | "delete_dictionary_term"
            | "add_snippet"
            | "delete_snippet"
            | "upsert_app_style"
            | "delete_app_style" => {
                require_permission(&settings, Permission::ManagePersonalization)
                    .map_err(|err| err.to_string())
            }
            _ => Ok(()),
        }
    }

    // -----------------------------------------------------------------------
    // Core tools
    // -----------------------------------------------------------------------

    fn tool_get_status(&self) -> McpToolResult {
        let info = AppInfo::current();
        let settings = self.control.get_settings();
        McpToolResult::ok(json!({
            "status": "ok",
            "product": info.name,
            "version": info.version,
            "database_open": self.db.is_open(),
            "clients": [],
            "live_tools_enabled": self.policy.allow_live_tools,
            "permissions": describe_permissions(&settings),
        }))
    }

    fn tool_get_capabilities(&self) -> McpToolResult {
        let info = AppInfo::current();
        let settings = self.control.get_settings();
        McpToolResult::ok(json!({
            "product": info.name,
            "version": info.version,
            "allow_live_tools": self.policy.allow_live_tools,
            "read_only": self.policy.read_only,
            "local_history_only": self.policy.local_history_only,
            "mcp_events": self.policy.allow_events
                && settings.automation.mcp_events_enabled
                && settings.automation.api_live_events,
            "retitle_transcriptions": settings.automation.mcp_retitle_transcriptions,
            "retitle_meetings": settings.automation.mcp_retitle_meetings,
            "manage_annotations": settings.automation.mcp_manage_annotations,
            "writable_settings": ow_core::mcp_preferences::writable(&settings),
            "settings_access": settings.automation.mcp_settings_access,
            "permissions": describe_permissions(&settings),
            "tool_count": self.list_tools().len(),
        }))
    }

    fn tool_get_settings(&self) -> McpToolResult {
        let settings = self.control.get_settings();
        if !settings.automation.mcp_settings_access {
            return McpToolResult::err(
                "get_settings",
                "Allow settings access in RustyWhisper Settings > API & MCP.",
            );
        }
        McpToolResult::ok(mcp_preferences::describe(&settings))
    }

    fn tool_update_settings(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let Some(obj) = args.get("changes").and_then(Value::as_object) else {
            return McpToolResult::err("update_settings", "changes must be a JSON object.");
        };
        let changes = obj.clone().into_iter().collect::<BTreeMap<_, _>>();
        // Verify at the public boundary, then recheck inside the write lock
        // so a concurrent revocation takes effect before the settings save.
        if let Err(message) = mcp_preferences::change(&self.control.get_settings(), &changes) {
            return McpToolResult::err("update_settings", message);
        }
        match self.control.update_settings(&changes) {
            Ok((before, after)) => {
                McpToolResult::ok(mcp_preferences::receipt(&before, &after, &changes))
            }
            Err(err) => McpToolResult::err("update_settings", err.to_string()),
        }
    }

    // -----------------------------------------------------------------------
    // Saved history tools
    // -----------------------------------------------------------------------

    fn refs(&self) -> RefRepository {
        RefRepository::new(self.db.clone())
    }

    /// Replace `R-001`, `M-001`, `latest` and the like with the IDs they stand for.
    fn resolve_references(&self, args: &Map<String, Value>) -> Map<String, Value> {
        let refs = self.refs();
        let mut out = args.clone();
        for (key, value) in &mut out {
            let kind = match key.as_str() {
                "meeting_id" => RecordKind::Meeting,
                "record_id" | "record_ids" => match args.get("record_kind").and_then(Value::as_str)
                {
                    Some("meeting") => RecordKind::Meeting,
                    Some("walkthrough") => RecordKind::Walkthrough,
                    _ => RecordKind::Transcription,
                },
                _ => continue,
            };
            let resolve = |item: &mut Value| {
                if let Some(id) = item.as_str()
                    && let Ok(Some(found)) = refs.resolve(kind, id)
                {
                    *item = Value::String(found);
                }
            };
            match value {
                Value::Array(items) => items.iter_mut().for_each(resolve),
                item => resolve(item),
            }
        }
        out
    }

    /// `record` as JSON with its reference number.
    fn with_ref(&self, kind: RecordKind, id: &str, record: &impl serde::Serialize) -> Value {
        let mut out = json!(record);
        if let Some(raw) = out["metadataJson"].as_str()
            && let Some(origin) = ow_db::host_index::origin(Some(raw))
        {
            out["origin_device_id"] = json!(origin.device);
            out["origin_device_name"] = json!(origin.name);
            if let Some(fields) = out.as_object_mut() {
                fields.remove("metadataJson");
                fields.remove("spoolDir");
                fields.remove("audioPath");
            }
            return out;
        }
        out["ref"] = json!(self.refs().get(kind, id).ok().flatten());
        out
    }

    fn tool_search_history(
        &self,
        args: &Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let mut params = BTreeMap::new();
        for name in ["q", "kind", "limit", "cursor", "since", "before"] {
            let raw = match args.get(name) {
                None | Some(Value::Null) => continue,
                Some(Value::String(s)) if name != "limit" => s.clone(),
                Some(Value::Number(n)) if name == "limit" => n.to_string(),
                _ => return McpToolResult::err("search_history", format!("Invalid {name}.")),
            };
            params.insert(name.to_owned(), raw);
        }
        match search_page(&self.db, &params, origin) {
            Ok(value) => McpToolResult::ok(value),
            Err(err) => McpToolResult::err("search_history", err.message),
        }
    }

    fn tool_list_transcriptions(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let request = match HistoryPageRequest::parse("list_transcriptions", args) {
            Ok(request) => request,
            Err(msg) => return McpToolResult::err("list_transcriptions", msg),
        };
        let from = match parse_opt_date(args.get("since")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("list_transcriptions", msg),
        };
        let to = match parse_opt_date(args.get("before")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("list_transcriptions", msg),
        };
        let filter = HistoryFilter {
            source: args
                .get("source")
                .and_then(Value::as_str)
                .map(str::to_owned),
            tag: args.get("tag").and_then(Value::as_str).map(str::to_owned),
            from,
            to,
            starred: args.get("starred").and_then(Value::as_bool),
            archived: args.get("archived").and_then(Value::as_bool),
            limit: request.limit + 1,
            offset: request.offset,
            ..Default::default()
        };
        let repo = HistoryRepository::new(self.db.clone());
        if let Some(q) = args
            .get("q")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match repo.search_by_origin(q, &filter, true, origin) {
                Ok(hits) => {
                    let entries: Vec<Value> = hits
                        .iter()
                        .map(|h| self.with_ref(RecordKind::Transcription, &h.entry.id, &h.entry))
                        .collect();
                    request.reply(entries, None)
                }
                Err(e) => McpToolResult::err("list_transcriptions", e.to_string()),
            }
        } else {
            match repo.list_by_origin(&filter, origin) {
                Ok(page) => request.reply(
                    page.entries
                        .iter()
                        .map(|e| self.with_ref(RecordKind::Transcription, &e.id, e))
                        .collect::<Vec<_>>(),
                    Some(page.total),
                ),
                Err(e) => McpToolResult::err("list_transcriptions", e.to_string()),
            }
        }
    }

    fn tool_get_transcription(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let id = match require_valid_record_id(args.get("record_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_transcription", msg),
        };
        let repo = HistoryRepository::new(self.db.clone());
        match repo.get_by_origin(&id, origin) {
            Ok(Some(entry)) => {
                let annotation = repo.get_annotation("transcription", &id).ok().flatten();
                McpToolResult::ok(json!({
                    "entry": self.with_ref(RecordKind::Transcription, &id, &entry),
                    "effective_text": entry.effective_text(),
                    "annotation": annotation,
                }))
            }
            Ok(None) => McpToolResult::err("get_transcription", "Record not found."),
            Err(e) => McpToolResult::err("get_transcription", e.to_string()),
        }
    }

    fn tool_retitle_transcription(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if !settings.automation.mcp_retitle_transcriptions {
            return McpToolResult::err(
                "retitle_transcription",
                "Allow retitling transcriptions in RustyWhisper Settings > API & MCP.",
            );
        }
        let id = match require_valid_record_id(args.get("record_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("retitle_transcription", msg),
        };
        if !self.visible_record("transcription", &id, OriginFilter::LocalOnly) {
            return McpToolResult::err("retitle_transcription", "Record not found.");
        }
        let Some(title) = args.get("title").and_then(Value::as_str) else {
            return McpToolResult::err("retitle_transcription", "title must be a string.");
        };
        let repo = HistoryRepository::new(self.db.clone());
        match repo.retitle(&id, title) {
            Ok(updated) => McpToolResult::ok(json!({
                "id": updated.id,
                "title": updated.title,
            })),
            Err(e) => McpToolResult::err("retitle_transcription", e.to_string()),
        }
    }

    fn tool_tag_transcription(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let id = match require_valid_record_id(args.get("record_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("tag_transcription", msg),
        };
        if !self.visible_record("transcription", &id, OriginFilter::LocalOnly) {
            return McpToolResult::err("tag_transcription", "Record not found.");
        }
        let repo = HistoryRepository::new(self.db.clone());
        if let Some(tags_arr) = args.get("tags").and_then(Value::as_array) {
            let tags: Vec<String> = tags_arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            return match repo.update(
                &id,
                HistoryUpdate {
                    tags: Some(tags),
                    ..Default::default()
                },
            ) {
                Ok(entry) => McpToolResult::ok(json!({ "id": entry.id, "tags": entry.tags })),
                Err(e) => McpToolResult::err("tag_transcription", e.to_string()),
            };
        }
        if let Some(add) = args.get("add").and_then(Value::as_str)
            && let Err(e) = repo.bulk_add_tag(&[id.as_str()], add)
        {
            return McpToolResult::err("tag_transcription", e.to_string());
        }
        if let Some(rem) = args.get("remove").and_then(Value::as_str)
            && let Err(e) = repo.bulk_remove_tag(&[id.as_str()], rem)
        {
            return McpToolResult::err("tag_transcription", e.to_string());
        }
        match repo.get(&id) {
            Ok(Some(entry)) => McpToolResult::ok(json!({ "id": entry.id, "tags": entry.tags })),
            Ok(None) => McpToolResult::err("tag_transcription", "Record not found."),
            Err(e) => McpToolResult::err("tag_transcription", e.to_string()),
        }
    }

    fn tool_annotate_record(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let kind = args
            .get("record_kind")
            .and_then(Value::as_str)
            .unwrap_or("transcription");
        let id = match require_valid_record_id(args.get("record_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("annotate_record", msg),
        };
        if !self.visible_record(kind, &id, OriginFilter::LocalOnly) {
            return McpToolResult::err("annotate_record", "Record not found.");
        }
        let tags: Vec<String> = args
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let external_refs: Vec<ExternalRef> = args
            .get("external_refs")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            })
            .unwrap_or_default();
        let input = AnnotationInput {
            summary: args
                .get("summary")
                .and_then(Value::as_str)
                .map(str::to_owned),
            notes: args.get("notes").and_then(Value::as_str).map(str::to_owned),
            tags,
            external_refs,
            author: args
                .get("author")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let repo = HistoryRepository::new(self.db.clone());
        match repo.save_annotation(kind, &id, input) {
            Ok(saved) => McpToolResult::ok(json!({ "annotation": saved })),
            Err(e) => McpToolResult::err("annotate_record", e.to_string()),
        }
    }

    fn visible_record(&self, kind: &str, id: &str, origin: OriginFilter<'_>) -> bool {
        match kind {
            "meeting" => MeetingsRepository::new(self.db.clone())
                .get_by_origin(id, origin)
                .ok()
                .flatten()
                .is_some(),
            "transcription" => HistoryRepository::new(self.db.clone())
                .get_by_origin(id, origin)
                .ok()
                .flatten()
                .is_some(),
            "walkthrough" => !matches!(origin, OriginFilter::Origin(_)),
            _ => false,
        }
    }

    fn tool_get_record_annotation(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let kind = args
            .get("record_kind")
            .and_then(Value::as_str)
            .unwrap_or("transcription");
        let id = match require_valid_record_id(args.get("record_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_record_annotation", msg),
        };
        let repo = HistoryRepository::new(self.db.clone());
        if !self.visible_record(kind, &id, origin) {
            return McpToolResult::err("get_record_annotation", "Record not found.");
        }
        match repo.get_annotation(kind, &id) {
            Ok(ann) => McpToolResult::ok(json!({ "annotation": ann })),
            Err(e) => McpToolResult::err("get_record_annotation", e.to_string()),
        }
    }

    fn tool_organize_transcriptions(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let Some(ids_arr) = args.get("record_ids").and_then(Value::as_array) else {
            return McpToolResult::err("organize_transcriptions", "record_ids must be an array.");
        };
        let id_strings: Vec<String> = ids_arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if id_strings
            .iter()
            .any(|id| !self.visible_record("transcription", id, OriginFilter::LocalOnly))
        {
            return McpToolResult::err("organize_transcriptions", "Record not found.");
        }
        let id_refs: Vec<&str> = id_strings.iter().map(String::as_str).collect();
        let Some(op) = args.get("operation").and_then(Value::as_str) else {
            return McpToolResult::err("organize_transcriptions", "operation is required.");
        };
        let repo = HistoryRepository::new(self.db.clone());
        let res = match op {
            "star" => repo.bulk_set_starred(&id_refs, true),
            "unstar" => repo.bulk_set_starred(&id_refs, false),
            "archive" => repo.bulk_set_archived(&id_refs, true),
            "unarchive" => repo.bulk_set_archived(&id_refs, false),
            "add_tag" => {
                let Some(tag) = args.get("tag").and_then(Value::as_str) else {
                    return McpToolResult::err(
                        "organize_transcriptions",
                        "tag is required for add_tag.",
                    );
                };
                repo.bulk_add_tag(&id_refs, tag)
            }
            "remove_tag" => {
                let Some(tag) = args.get("tag").and_then(Value::as_str) else {
                    return McpToolResult::err(
                        "organize_transcriptions",
                        "tag is required for remove_tag.",
                    );
                };
                repo.bulk_remove_tag(&id_refs, tag)
            }
            _ => {
                return McpToolResult::err(
                    "organize_transcriptions",
                    "operation must be one of: star, unstar, archive, unarchive, add_tag, remove_tag.",
                );
            }
        };
        match res {
            Ok(affected) => McpToolResult::ok(json!({ "affected": affected })),
            Err(e) => McpToolResult::err("organize_transcriptions", e.to_string()),
        }
    }

    fn tool_get_stats(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let from = match parse_opt_date(args.get("since")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("get_stats", msg),
        };
        let to = match parse_opt_date(args.get("before")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("get_stats", msg),
        };
        let repo = StatsRepository::new(self.db.clone());
        match repo.summary(
            &StatsFilter {
                from,
                to,
                entry_kind: args
                    .get("entry_kind")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                app_name: args
                    .get("app_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            },
            Utc::now().date_naive(),
            10,
        ) {
            Ok(summary) => {
                McpToolResult::ok(serde_json::to_value(summary).unwrap_or_else(|_| json!({})))
            }
            Err(e) => McpToolResult::err("get_stats", e.to_string()),
        }
    }

    // -----------------------------------------------------------------------
    // Meeting tools
    // -----------------------------------------------------------------------

    fn tool_list_meetings(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let request = match HistoryPageRequest::parse("list_meetings", args) {
            Ok(request) => request,
            Err(msg) => return McpToolResult::err("list_meetings", msg),
        };
        let from = match parse_opt_date(args.get("since")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("list_meetings", msg),
        };
        let to = match parse_opt_date(args.get("before")) {
            Ok(d) => d,
            Err(msg) => return McpToolResult::err("list_meetings", msg),
        };
        match matching_meetings(
            &self.db,
            MeetingFilter {
                status: args
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                from,
                to,
                limit: request.limit + 1,
                offset: request.offset,
            },
            origin,
            args.get("q").and_then(Value::as_str),
        ) {
            Ok(items) => {
                let items: Vec<Value> = items
                    .iter()
                    .map(|m| self.with_ref(RecordKind::Meeting, &m.id, m))
                    .collect();
                request.reply(items, None)
            }
            Err(e) => McpToolResult::err("list_meetings", e.to_string()),
        }
    }

    fn tool_get_meeting(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let id = match require_valid_record_id(args.get("meeting_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_meeting", msg),
        };
        let repo = MeetingsRepository::new(self.db.clone());
        match repo.get_by_origin(&id, origin) {
            Ok(Some(m)) => McpToolResult::ok(self.with_ref(RecordKind::Meeting, &id, &m)),
            Ok(None) => McpToolResult::err("get_meeting", "Record not found."),
            Err(e) => McpToolResult::err("get_meeting", e.to_string()),
        }
    }

    fn tool_list_meeting_segments(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let request = match HistoryPageRequest::parse("list_meeting_segments", args) {
            Ok(request) => request,
            Err(msg) => return McpToolResult::err("list_meeting_segments", msg),
        };
        let id = match require_valid_record_id(args.get("meeting_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("list_meeting_segments", msg),
        };
        let start_s = args.get("start_s").and_then(Value::as_f64);
        let end_s = args.get("end_s").and_then(Value::as_f64);
        if let Some(s) = start_s
            && (!s.is_finite() || s < 0.0)
        {
            return McpToolResult::err("list_meeting_segments", "start_s must be >= 0.");
        }
        if let Some(e) = end_s
            && (!e.is_finite() || e < 0.0)
        {
            return McpToolResult::err("list_meeting_segments", "end_s must be >= 0.");
        }
        if let (Some(s), Some(e)) = (start_s, end_s)
            && s >= e
        {
            return McpToolResult::err("list_meeting_segments", "start_s must be less than end_s.");
        }
        let repo = MeetingsRepository::new(self.db.clone());
        let Some(meeting) = repo.get_by_origin(&id, origin).ok().flatten() else {
            return McpToolResult::err("list_meeting_segments", "Record not found.");
        };
        let edits = TranscriptEdits::load(meeting.state_json.as_deref());
        match repo.list_segments(&id) {
            Ok(mut segs) => {
                if let Some(s) = start_s {
                    let min_ms = (s * 1000.0).round() as i64;
                    segs.retain(|seg| seg.start_ms >= min_ms);
                }
                if let Some(e) = end_s {
                    let max_ms = (e * 1000.0).round() as i64;
                    segs.retain(|seg| seg.start_ms < max_ms);
                }
                let items = segs
                    .into_iter()
                    .skip(request.offset)
                    .take(request.limit + 1)
                    .map(|seg| crate::api::history::segment_json(&seg, &edits))
                    .collect();
                request.reply(items, None)
            }
            Err(e) => McpToolResult::err("list_meeting_segments", e.to_string()),
        }
    }

    fn tool_get_meeting_segment(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let meeting_id = match require_valid_record_id(args.get("meeting_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_meeting_segment", msg),
        };
        let segment_id = match require_valid_record_id(args.get("segment_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_meeting_segment", msg),
        };
        let repo = MeetingsRepository::new(self.db.clone());
        let Some(meeting) = repo.get_by_origin(&meeting_id, origin).ok().flatten() else {
            return McpToolResult::err("get_meeting_segment", "Record not found.");
        };
        let edits = TranscriptEdits::load(meeting.state_json.as_deref());
        match repo.list_segments(&meeting_id) {
            Ok(segs) => match segs.into_iter().find(|s| s.id == segment_id) {
                Some(seg) => McpToolResult::ok(crate::api::history::segment_json(&seg, &edits)),
                None => McpToolResult::err("get_meeting_segment", "Record not found."),
            },
            Err(e) => McpToolResult::err("get_meeting_segment", e.to_string()),
        }
    }

    fn tool_get_meeting_insights(
        &self,
        args: &serde_json::Map<String, Value>,
        origin: OriginFilter<'_>,
    ) -> McpToolResult {
        let id = match require_valid_record_id(args.get("meeting_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("get_meeting_insights", msg),
        };
        match crate::api::insights::saved_insights(&self.db, &id, origin) {
            Ok(value) => McpToolResult::ok(value),
            Err(err) => McpToolResult::err("get_meeting_insights", err.message),
        }
    }

    fn tool_retitle_meeting(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if !settings.automation.mcp_retitle_meetings {
            return McpToolResult::err(
                "retitle_meeting",
                "Allow retitling meetings in RustyWhisper Settings > API & MCP.",
            );
        }
        let id = match require_valid_record_id(args.get("meeting_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("retitle_meeting", msg),
        };
        if !self.visible_record("meeting", &id, OriginFilter::LocalOnly) {
            return McpToolResult::err("retitle_meeting", "Record not found.");
        }
        let Some(title) = args.get("title").and_then(Value::as_str) else {
            return McpToolResult::err("retitle_meeting", "title must be a string.");
        };
        let repo = MeetingsRepository::new(self.db.clone());
        match repo.rename(&id, title) {
            Ok(m) => McpToolResult::ok(json!({ "id": m.id, "title": m.title })),
            Err(e) => McpToolResult::err("retitle_meeting", e.to_string()),
        }
    }

    // -----------------------------------------------------------------------
    // Personalization CRUD tools (dictionary, snippets, app styles)
    // -----------------------------------------------------------------------

    fn tool_list_dictionary(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let dict = PersonalizeRepository::new(self.db.clone()).dictionary();
        let res = match args.get("q").and_then(Value::as_str) {
            Some(q) if !q.trim().is_empty() => dict.search(q),
            _ => dict.list(),
        };
        match res {
            Ok(items) => McpToolResult::ok(json!({ "items": items })),
            Err(e) => McpToolResult::err("list_dictionary_terms", e.to_string()),
        }
    }

    fn tool_add_dictionary(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        if args.contains_key("term") || args.contains_key("heard") {
            // Keep the desktop's spelling, duplicate and merge rules identical
            // for one term and a batch. Preserve the older phrase/replacement form.
            let Some(tool) =
                find_app_tool("bulk_add_dictionary_terms").filter(|_| self.policy.allow_live_tools)
            else {
                return McpToolResult::err(
                    "add_dictionary_term",
                    "This operation needs the desktop app.",
                );
            };
            let mut item = args.clone();
            if item.get("heard").is_some_and(Value::is_null) {
                item.remove("heard");
            }
            let result = self.call_app_tool(tool, &json!({"terms":[item]}));
            let Some(batch) = result.structured else {
                return result;
            };
            for key in ["added", "updated"] {
                if let Some(entry) = batch[key].get(0) {
                    return McpToolResult::ok(entry.clone());
                }
            }
            let reason = ["rejected", "skipped"]
                .iter()
                .find_map(|key| batch[*key][0]["reason"].as_str())
                .unwrap_or("Could not add this dictionary term.");
            return McpToolResult::err("add_dictionary_term", reason);
        }
        let Some(phrase) = args.get("phrase").and_then(Value::as_str) else {
            return McpToolResult::err("add_dictionary_term", "phrase is required.");
        };
        let replacement = args
            .get("replacement")
            .and_then(Value::as_str)
            .unwrap_or(phrase);
        let dict = PersonalizeRepository::new(self.db.clone()).dictionary();
        match dict.add(NewDictionaryTerm {
            phrase: phrase.to_owned(),
            replacement: replacement.to_owned(),
            case_sensitive: args
                .get("case_sensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            starred: args
                .get("starred")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            learned: false,
            protected: args
                .get("protected")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            notes: args.get("notes").and_then(Value::as_str).map(str::to_owned),
        }) {
            Ok(term) => McpToolResult::ok(serde_json::to_value(term).unwrap_or_else(|_| json!({}))),
            Err(e) => McpToolResult::err("add_dictionary_term", e.to_string()),
        }
    }

    fn tool_delete_dictionary(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let id = match require_valid_record_id(args.get("term_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("delete_dictionary_term", msg),
        };
        let dict = PersonalizeRepository::new(self.db.clone()).dictionary();
        match dict.delete(&id) {
            Ok(deleted) => McpToolResult::ok(json!({ "deleted": deleted })),
            Err(e) => McpToolResult::err("delete_dictionary_term", e.to_string()),
        }
    }

    fn tool_list_snippets(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let enabled_only = args
            .get("enabled_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let snippets = PersonalizeRepository::new(self.db.clone()).snippets();
        match snippets.list(enabled_only) {
            Ok(items) => McpToolResult::ok(json!({ "items": items })),
            Err(e) => McpToolResult::err("list_snippets", e.to_string()),
        }
    }

    fn tool_add_snippet(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let Some(trigger) = args.get("trigger").and_then(Value::as_str) else {
            return McpToolResult::err("add_snippet", "trigger is required.");
        };
        let Some(expansion) = args
            .get("expansion")
            .or_else(|| args.get("text"))
            .and_then(Value::as_str)
        else {
            return McpToolResult::err("add_snippet", "expansion is required.");
        };
        let snippets = PersonalizeRepository::new(self.db.clone()).snippets();
        match snippets.add(NewSnippet {
            trigger: trigger.to_owned(),
            expansion: expansion.to_owned(),
            enabled: args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            formatted: args
                .get("formatted")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            notes: args.get("notes").and_then(Value::as_str).map(str::to_owned),
        }) {
            Ok(snip) => McpToolResult::ok(serde_json::to_value(snip).unwrap_or_else(|_| json!({}))),
            Err(e) => McpToolResult::err("add_snippet", e.to_string()),
        }
    }

    fn tool_delete_snippet(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let id = match require_valid_record_id(args.get("snippet_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("delete_snippet", msg),
        };
        let snippets = PersonalizeRepository::new(self.db.clone()).snippets();
        match snippets.delete(&id) {
            Ok(deleted) => McpToolResult::ok(json!({ "deleted": deleted })),
            Err(e) => McpToolResult::err("delete_snippet", e.to_string()),
        }
    }

    fn tool_list_app_styles(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let enabled_only = args
            .get("enabled_only")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let styles = PersonalizeRepository::new(self.db.clone()).app_styles();
        match styles.list(enabled_only) {
            Ok(items) => McpToolResult::ok(json!({ "items": items })),
            Err(e) => McpToolResult::err("list_app_styles", e.to_string()),
        }
    }

    fn tool_upsert_app_style(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let Some(app_pattern) = args.get("app_pattern").and_then(Value::as_str) else {
            return McpToolResult::err("upsert_app_style", "app_pattern is required.");
        };
        let category = args
            .get("category")
            .and_then(Value::as_str)
            .unwrap_or("other");
        let tone = args.get("tone").and_then(Value::as_str).unwrap_or("formal");
        let styles = PersonalizeRepository::new(self.db.clone()).app_styles();
        match styles.upsert(UpsertAppStyle {
            app_pattern: app_pattern.to_owned(),
            category: category.to_owned(),
            tone: tone.to_owned(),
            custom_prompt: args
                .get("custom_prompt")
                .and_then(Value::as_str)
                .map(str::to_owned),
            enabled: args.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        }) {
            Ok(style) => {
                McpToolResult::ok(serde_json::to_value(style).unwrap_or_else(|_| json!({})))
            }
            Err(e) => McpToolResult::err("upsert_app_style", e.to_string()),
        }
    }

    fn tool_delete_app_style(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let id = match require_valid_record_id(args.get("style_id")) {
            Ok(id) => id,
            Err(msg) => return McpToolResult::err("delete_app_style", msg),
        };
        let styles = PersonalizeRepository::new(self.db.clone()).app_styles();
        match styles.delete(&id) {
            Ok(deleted) => McpToolResult::ok(json!({ "deleted": deleted })),
            Err(e) => McpToolResult::err("delete_app_style", e.to_string()),
        }
    }

    // -----------------------------------------------------------------------
    // Live tools (strictly gated by policy.allow_live_tools)
    // -----------------------------------------------------------------------

    fn tool_get_live_state(&self) -> McpToolResult {
        match self.control.live_state() {
            Ok(state) => {
                let settings = self.control.get_settings();
                let mut val = serde_json::to_value(state).unwrap_or_else(|_| json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "permissions".to_owned(),
                        json!(describe_permissions(&settings)),
                    );
                    obj.insert(
                        "listeners".to_owned(),
                        json!({
                            "events": self.bus.subscriber_count(Some(LABEL_SSE)),
                            "claude_channel": self.bus.subscriber_count(Some(LABEL_CLAUDE_CHANNEL)),
                        }),
                    );
                }
                McpToolResult::ok(val)
            }
            Err(e) => McpToolResult::err("get_live_state", e.to_string()),
        }
    }

    fn tool_list_actions(&self) -> McpToolResult {
        match self.control.list_actions() {
            Ok(actions) => McpToolResult::ok(json!({ "actions": actions })),
            Err(e) => McpToolResult::err("list_actions", e.to_string()),
        }
    }

    fn tool_run_action(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::RunActions) {
            return McpToolResult::err("run_action", err.to_string());
        }
        let Some(action_id) = args
            .get("action_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.chars().count() <= 64)
        else {
            return McpToolResult::err("run_action", "action_id must be 1 to 64 characters.");
        };
        let Some(text) = args
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.chars().count() <= MAX_ACTION_TEXT_CHARS)
        else {
            return McpToolResult::err(
                "run_action",
                format!("text must be 1 to {MAX_ACTION_TEXT_CHARS} characters."),
            );
        };
        match self.control.run_action(action_id, text, JobSource::Mcp) {
            Ok(job_id) => McpToolResult::ok(json!({ "job_id": job_id })),
            Err(e) => McpToolResult::err("run_action", e.to_string()),
        }
    }

    fn tool_start_dictation(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::ControlRecording) {
            return McpToolResult::err("start_dictation", err.to_string());
        }
        let target = match crate::api::control::DictationTarget::parse(args) {
            Ok(target) => target,
            Err(err) => return McpToolResult::err("start_dictation", err.to_string()),
        };
        match self
            .control
            .start_targeted_dictation(target, JobSource::Mcp)
        {
            Ok(job_id) => McpToolResult::ok(json!({ "job_id": job_id })),
            Err(e) => McpToolResult::err("start_dictation", e.to_string()),
        }
    }

    fn tool_stop_dictation(&self) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::ControlRecording) {
            return McpToolResult::err("stop_dictation", err.to_string());
        }
        match self.control.stop_dictation() {
            Ok(()) => McpToolResult::ok(json!({ "ok": true })),
            Err(e) => McpToolResult::err("stop_dictation", e.to_string()),
        }
    }

    fn tool_cancel_dictation(&self) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::ControlRecording) {
            return McpToolResult::err("cancel_dictation", err.to_string());
        }
        match self.control.cancel() {
            Ok(()) => McpToolResult::ok(json!({ "ok": true })),
            Err(e) => McpToolResult::err("cancel_dictation", e.to_string()),
        }
    }

    fn tool_recent_events(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::LiveEvents) {
            return McpToolResult::err("recent_events", err.to_string());
        }
        let limit = match parse_opt_limit(args.get("limit"), 50) {
            Ok(l) => l,
            Err(msg) => return McpToolResult::err("recent_events", msg),
        };
        let types: Option<HashSet<String>> = match args.get("types") {
            None => None,
            Some(Value::Array(arr)) if !arr.is_empty() => {
                let mut set = HashSet::new();
                for v in arr {
                    let Some(s) = v.as_str() else {
                        return McpToolResult::err(
                            "recent_events",
                            "types entries must be strings.",
                        );
                    };
                    if s == EVENTS_GAP_TYPE || !is_public_event_type(s) {
                        return McpToolResult::err(
                            "recent_events",
                            format!("Unknown event type: {s}"),
                        );
                    }
                    set.insert(s.to_owned());
                }
                Some(set)
            }
            _ => {
                return McpToolResult::err(
                    "recent_events",
                    "types must be a non-empty array of public event types.",
                );
            }
        };

        let events = if let Some(since_val) = args.get("since_seq") {
            let Some(seq) = since_val.as_u64() else {
                return McpToolResult::err(
                    "recent_events",
                    "since_seq must be a non-negative integer.",
                );
            };
            let (mut evs, gap) = self.bus.since(seq, types.as_ref());
            if evs.len() > limit {
                evs.truncate(limit);
            }
            let wire: Vec<Value> = evs.iter().map(|e| e.to_wire_value()).collect();
            return McpToolResult::ok(json!({
                "events": wire,
                "gap": gap,
                "last_seq": self.bus.last_seq(),
            }));
        } else {
            self.bus.recent(limit, types.as_ref())
        };
        let wire: Vec<Value> = events.iter().map(|e| e.to_wire_value()).collect();
        McpToolResult::ok(json!({
            "events": wire,
            "gap": Value::Null,
            "last_seq": self.bus.last_seq(),
        }))
    }

    fn tool_notify_user(&self, args: &serde_json::Map<String, Value>) -> McpToolResult {
        let settings = self.control.get_settings();
        if let Err(err) = require_permission(&settings, Permission::RunActions) {
            return McpToolResult::err("notify_user", err.to_string());
        }
        let Some(text) = args
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= MAX_NOTICE_TEXT_CHARS)
        else {
            return McpToolResult::err(
                "notify_user",
                format!("text must be 1 to {MAX_NOTICE_TEXT_CHARS} non-blank characters."),
            );
        };
        let title = match args.get("title") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s.chars().count() <= MAX_NOTICE_TITLE_CHARS => {
                if s.trim().is_empty() {
                    None
                } else {
                    Some(s.as_str())
                }
            }
            _ => {
                return McpToolResult::err(
                    "notify_user",
                    format!("title must be text up to {MAX_NOTICE_TITLE_CHARS} characters."),
                );
            }
        };
        match self.control.notify(text, title) {
            Ok(()) => McpToolResult::ok(json!({ "ok": true })),
            Err(e) => McpToolResult::err("notify_user", e.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// Argument helpers & Tool Catalog definitions
// ---------------------------------------------------------------------------

fn require_valid_record_id(val: Option<&Value>) -> Result<String, String> {
    let s = val
        .and_then(Value::as_str)
        .ok_or_else(|| "id must be a non-empty string.".to_owned())?;
    let len = s.chars().count();
    if len == 0 || len > 200 {
        return Err("id must be 1 to 200 characters.".to_owned());
    }
    if s.chars()
        .any(|c| matches!(c, '/' | '\\' | '?' | '#') || (c as u32) < 0x20)
    {
        return Err("id contains invalid characters.".to_owned());
    }
    Ok(s.to_owned())
}

fn parse_opt_limit(val: Option<&Value>, default: usize) -> Result<usize, String> {
    let Some(v) = val else {
        return Ok(default);
    };
    if v.is_boolean() {
        return Err(format!(
            "limit must be an integer from 1 to {MAX_PAGE_LIMIT}."
        ));
    }
    let Some(n) = v.as_u64() else {
        return Err(format!(
            "limit must be an integer from 1 to {MAX_PAGE_LIMIT}."
        ));
    };
    let parsed = usize::try_from(n).unwrap_or(usize::MAX);
    if !(1..=MAX_PAGE_LIMIT).contains(&parsed) {
        return Err(format!(
            "limit must be an integer from 1 to {MAX_PAGE_LIMIT}."
        ));
    }
    Ok(parsed)
}

fn parse_opt_date(val: Option<&Value>) -> Result<Option<chrono::DateTime<Utc>>, String> {
    let Some(v) = val else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(s) = v.as_str() else {
        return Err("Date filter must be an RFC 3339 string with timezone.".to_owned());
    };
    parse_rfc3339_tz(s).map(Some).map_err(|e| e.message)
}

fn ann_read() -> Value {
    json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false })
}

fn ann_write() -> Value {
    json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false })
}

fn ann_destructive() -> Value {
    json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": false })
}

fn ann_action() -> Value {
    json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true })
}

pub(crate) fn build_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "get_status",
            description: "Check RustyWhisper server health, version, and active permissions.",
            is_live: false,
            is_write: false,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_capabilities",
            description: "Inspect enabled RustyWhisper MCP features, permissions, and session policy.",
            is_live: false,
            is_write: false,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_settings",
            description: "Read non-secret RustyWhisper preferences when settings access is enabled.",
            is_live: false,
            is_write: false,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "update_settings",
            description: "Update explicitly allowlisted RustyWhisper preferences.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": { "changes": { "type": "object" } },
                "required": ["changes"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "search_history",
            description: "Full-text search across saved dictations and meeting transcripts.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string", "minLength": 1, "maxLength": 500 },
                    "kind": { "type": "string", "enum": ["all", "transcription", "meeting"] },
                    "cursor": { "type": "string", "maxLength": 2048 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "since": { "type": "string" },
                    "before": { "type": "string" }
                },
                "required": ["q"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "list_transcriptions",
            description: "List saved transcriptions newest first with optional filters.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string" },
                    "tag": { "type": "string" },
                    "source": { "type": "string" },
                    "starred": { "type": "boolean" },
                    "archived": { "type": "boolean" },
                    "cursor": { "type": "string", "maxLength": 2048 },
                    "since": { "type": "string" },
                    "before": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "offset": { "type": "integer", "minimum": 0 }
                }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_transcription",
            description: "Retrieve one saved transcription record and its annotation by ID.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "record_id": { "type": "string", "minLength": 1 } },
                "required": ["record_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "retitle_transcription",
            description: "Rename a saved transcription when retitling is enabled.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "record_id": { "type": "string", "minLength": 1 },
                    "title": { "type": "string", "minLength": 1, "maxLength": 200 }
                },
                "required": ["record_id", "title"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "tag_transcription",
            description: "Add, remove, or replace tags on a saved transcription.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "record_id": { "type": "string", "minLength": 1 },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "add": { "type": "string" },
                    "remove": { "type": "string" }
                },
                "required": ["record_id"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "annotate_record",
            description: "Attach or update structured summary, notes, tags, and external refs on a record.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "record_kind": { "type": "string", "enum": ["transcription", "meeting", "walkthrough"] },
                    "record_id": { "type": "string", "minLength": 1 },
                    "summary": { "type": "string" },
                    "notes": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "external_refs": { "type": "array", "items": { "type": "object" } },
                    "author": { "type": "string" }
                },
                "required": ["record_id"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "get_record_annotation",
            description: "Read the stored annotation for a transcription, meeting, or walkthrough.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "record_kind": { "type": "string", "enum": ["transcription", "meeting", "walkthrough"] },
                    "record_id": { "type": "string", "minLength": 1 }
                },
                "required": ["record_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "organize_transcriptions",
            description: "Bulk star, unstar, archive, unarchive, or tag multiple saved transcriptions.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "record_ids": { "type": "array", "items": { "type": "string" } },
                    "operation": { "type": "string", "enum": ["star", "unstar", "archive", "unarchive", "add_tag", "remove_tag"] },
                    "tag": { "type": "string" }
                },
                "required": ["record_ids", "operation"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "get_stats",
            description: "Retrieve dictation usage statistics, WPM, streaks, and per-app breakdown.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "since": { "type": "string" },
                    "before": { "type": "string" },
                    "entry_kind": { "type": "string" },
                    "app_name": { "type": "string" }
                }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "list_meetings",
            description: "List saved Meeting Mode sessions newest first.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "q": { "type": "string", "maxLength": 500 },
                    "cursor": { "type": "string", "maxLength": 2048 },
                    "status": { "type": "string" },
                    "since": { "type": "string" },
                    "before": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "offset": { "type": "integer", "minimum": 0 }
                }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_meeting",
            description: "Get metadata for one saved meeting by ID.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "meeting_id": { "type": "string", "minLength": 1 } },
                "required": ["meeting_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "list_meeting_segments",
            description: "List timestamped transcript segments for a meeting.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "meeting_id": { "type": "string", "minLength": 1 },
                    "cursor": { "type": "string", "maxLength": 2048 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 },
                    "start_s": { "type": "number", "minimum": 0 },
                    "end_s": { "type": "number", "minimum": 0 }
                },
                "required": ["meeting_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_meeting_segment",
            description: "Retrieve a single transcript segment from a meeting.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "meeting_id": { "type": "string", "minLength": 1 },
                    "segment_id": { "type": "string", "minLength": 1 }
                },
                "required": ["meeting_id", "segment_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "get_meeting_insights",
            description: "Retrieve saved summary, notes, insights, cards, and questions for a meeting.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "meeting_id": { "type": "string", "minLength": 1 } },
                "required": ["meeting_id"]
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "retitle_meeting",
            description: "Rename a saved meeting when meeting retitling is enabled.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "meeting_id": { "type": "string", "minLength": 1 },
                    "title": { "type": "string", "minLength": 1, "maxLength": 200 }
                },
                "required": ["meeting_id", "title"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "list_dictionary_terms",
            description: "List or search personal dictionary terms.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "q": { "type": "string" } }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "add_dictionary_term",
            description: "Add or update a spelling with term and up to five heard variants. The legacy phrase/replacement form is also accepted.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "term": { "type": "string", "minLength": 1, "maxLength": 200 },
                    "heard": { "type": "array", "items": { "type": "string", "minLength": 1, "maxLength": 200 }, "maxItems": 5 },
                    "phrase": { "type": "string", "minLength": 1 },
                    "replacement": { "type": "string" },
                    "case_sensitive": { "type": "boolean" },
                    "starred": { "type": "boolean" },
                    "protected": { "type": "boolean" },
                    "notes": { "type": "string" }
                },
                "oneOf": [{"required": ["term"]}, {"required": ["phrase"]}]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "delete_dictionary_term",
            description: "Delete a personal dictionary term by ID.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": { "term_id": { "type": "string", "minLength": 1 } },
                "required": ["term_id"]
            }),
            annotations: ann_destructive(),
        },
        ToolDefinition {
            name: "list_snippets",
            description: "List saved voice expansion snippets.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "enabled_only": { "type": "boolean" } }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "add_snippet",
            description: "Create a spoken-trigger text expansion snippet.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "trigger": { "type": "string", "minLength": 2, "maxLength": 60 },
                    "expansion": { "type": "string", "minLength": 1 },
                    "enabled": { "type": "boolean" },
                    "formatted": { "type": "boolean" },
                    "notes": { "type": "string" }
                },
                "required": ["trigger", "expansion"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "delete_snippet",
            description: "Delete a voice snippet by ID.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": { "snippet_id": { "type": "string", "minLength": 1 } },
                "required": ["snippet_id"]
            }),
            annotations: ann_destructive(),
        },
        ToolDefinition {
            name: "list_app_styles",
            description: "List per-application writing style overrides.",
            is_live: false,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": { "enabled_only": { "type": "boolean" } }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "upsert_app_style",
            description: "Create or update a per-application writing style override.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "app_pattern": { "type": "string", "minLength": 1 },
                    "category": { "type": "string", "enum": ["email", "work", "personal", "other"] },
                    "tone": { "type": "string", "enum": ["formal", "casual", "very_casual"] },
                    "custom_prompt": { "type": "string" },
                    "enabled": { "type": "boolean" }
                },
                "required": ["app_pattern"]
            }),
            annotations: ann_write(),
        },
        ToolDefinition {
            name: "delete_app_style",
            description: "Delete a per-application writing style override by ID.",
            is_live: false,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": { "style_id": { "type": "string", "minLength": 1 } },
                "required": ["style_id"]
            }),
            annotations: ann_destructive(),
        },
        // --- Live Tools (policy.allow_live_tools) ---
        ToolDefinition {
            name: "get_live_state",
            description: "Read RustyWhisper's current recording, busy, and meeting state.",
            is_live: true,
            is_write: false,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "list_actions",
            description: "List RustyWhisper's enabled automation actions (redacted public views).",
            is_live: true,
            is_write: false,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "run_action",
            description: "Run an enabled RustyWhisper action with supplied text.",
            is_live: true,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action_id": { "type": "string", "minLength": 1, "maxLength": 64 },
                    "text": { "type": "string", "minLength": 1, "maxLength": 20000 }
                },
                "required": ["action_id", "text"]
            }),
            annotations: ann_action(),
        },
        ToolDefinition {
            name: "start_dictation",
            description: "Record once. Optionally specify one action_id, profile_id, or route=true to choose an action by voice.",
            is_live: true,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "action_id": { "type": "string", "maxLength": 64 },
                    "profile_id": { "type": "string", "maxLength": 64 },
                    "route": { "type": "boolean", "default": false }
                }
            }),
            annotations: ann_action(),
        },
        ToolDefinition {
            name: "stop_dictation",
            description: "Stop the active dictation recording so it transcribes and delivers.",
            is_live: true,
            is_write: true,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_action(),
        },
        ToolDefinition {
            name: "cancel_dictation",
            description: "Cancel the active dictation recording or in-flight transcription.",
            is_live: true,
            is_write: true,
            input_schema: json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            annotations: ann_action(),
        },
        ToolDefinition {
            name: "recent_events",
            description: "Read recent buffered automation events from the in-memory EventBus.",
            is_live: true,
            is_write: false,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "since_seq": { "type": "integer", "minimum": 0 },
                    "types": { "type": "array", "items": { "type": "string" } },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
                }
            }),
            annotations: ann_read(),
        },
        ToolDefinition {
            name: "notify_user",
            description: "Show a short notice near the user's pointer in RustyWhisper.",
            is_live: true,
            is_write: true,
            input_schema: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string", "minLength": 1, "maxLength": 500 },
                    "title": { "type": "string", "maxLength": 100 }
                },
                "required": ["text"]
            }),
            annotations: ann_action(),
        },
    ]
}
