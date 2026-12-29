//! Carries out the MCP tools in `ow_automation::mcp::app_tools`. Permissions and argument shapes
//! were checked before a call gets here.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ow_ai::text::{app_styles, dictionary as ai_dict};
use ow_automation::api::control::AppControlError;
use ow_automation::permissions::{Permission, is_granted, require_permission};
use ow_db::personalize::{
    CleanupRuleUpdate, DictionaryTerm, DictionaryTermUpdate, NewCleanupRule, NewDictionaryTerm,
    NewSnippet, Snippet, SnippetUpdate,
};
use ow_db::refs::{RecordKind, RefRepository};
use ow_db::{AnnotationInput, ExternalRef, HistoryFilter, HistoryRepository, MeetingFilter};
use ow_meeting::state::{ActorType, MeetingStateStore};
use ow_walkthrough::library as styles;
use serde_json::{Map, Value, json};

use crate::adapters::encode_base64;
use crate::controller::{
    AppController, ControllerError, UiAppSettingsPatch, UiUploadFileInput, run_future_sync,
};
use crate::hotkeys_runtime::spawn_async;
use crate::phase8_dtos::MeetingUpdatePatch;

type Args = Map<String, Value>;
type ToolResult = Result<Value, AppControlError>;

const MAX_BULK_IMAGES: usize = 10;
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_IMAGE_FILE_BYTES: u64 = 1024 * 1024;

fn refused(message: impl Into<String>) -> AppControlError {
    AppControlError::Refused(message.into())
}

fn missing(message: impl Into<String>) -> AppControlError {
    AppControlError::NotFound(message.into())
}

impl From<ControllerError> for AppControlErrorBox {
    fn from(err: ControllerError) -> Self {
        Self(match err {
            ControllerError::Busy(m) => AppControlError::Busy(m),
            ControllerError::NotFound(m) => AppControlError::NotFound(m),
            other => AppControlError::Refused(other.to_string()),
        })
    }
}

/// Lets `?` turn app errors into tool errors.
struct AppControlErrorBox(AppControlError);

impl From<AppControlError> for AppControlErrorBox {
    fn from(err: AppControlError) -> Self {
        Self(err)
    }
}

impl From<ow_db::DbError> for AppControlErrorBox {
    fn from(err: ow_db::DbError) -> Self {
        Self(match err {
            ow_db::DbError::NotFound { .. } => AppControlError::NotFound(err.to_string()),
            ow_db::DbError::Validation(m) => AppControlError::Refused(m),
            other => AppControlError::Refused(other.to_string()),
        })
    }
}

type Reply = Result<Value, AppControlErrorBox>;

/// `""` for a missing, null or non-text argument.
fn text<'a>(args: &'a Args, key: &str) -> &'a str {
    args.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

fn flag(args: &Args, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn number(args: &Args, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}

fn clip(text: &str, max: usize) -> (String, bool) {
    let text = text.trim();
    if text.chars().count() <= max {
        return (text.to_owned(), false);
    }
    let cut: String = text.chars().take(max).collect();
    (format!("{}…", cut.trim_end()), true)
}

fn block<T: Send + 'static>(
    fut: impl std::future::Future<Output = T> + Send + 'static,
) -> Result<T, AppControlError> {
    run_future_sync(fut)
        .ok_or_else(|| AppControlError::Unavailable("OpenWhisper is shutting down.".to_owned()))
}

/// Run one tool.
pub fn call(ctrl: &Arc<AppController>, name: &str, args: &Args) -> ToolResult {
    let tools = Tools { ctrl, args };
    // A paired history grant never authorizes writing live notes. Check before
    // dispatch, including activity and completion commands that use no store.
    tools.local_only()?;
    tools.run(name).map_err(|err| err.0)
}

struct Tools<'a> {
    ctrl: &'a Arc<AppController>,
    args: &'a Args,
}

impl Tools<'_> {
    fn run(&self, name: &str) -> Reply {
        match name {
            // Notes, tags and digests
            "set_record_annotation" => self.set_annotation(),
            "delete_record_annotation" => self.delete_annotation(),
            "list_annotations" => self.list_annotations(),
            "list_tags" => self.list_tags(),
            "organize_records" => self.organize_records(),
            "get_history_digest" => self.history_digest(),
            // Personalization
            "get_personalization_summary" => self.personalization_summary(),
            "list_dictionary" => self.list_dictionary(),
            "bulk_add_dictionary_terms" => self.bulk_add_terms(),
            "remove_dictionary_term" => self.remove_term(),
            "upsert_snippet" => self.upsert_snippet(),
            "bulk_upsert_snippets" => self.bulk_upsert_snippets(),
            "list_profiles" => Ok(json!({ "profiles": self.profiles() })),
            "set_quick_record_profile" => {
                let library = self
                    .ctrl
                    .select_cleanup_profile(text(self.args, "profile_id"))?;
                Ok(json!({ "quick_record_profile": library.selected_id }))
            }
            "list_transforms" => Ok(json!({ "transforms": self.ctrl.list_transforms() })),
            "run_transform" => self.run_transform(),
            "list_languages" => Ok(self.languages()),
            "set_active_language" => self.set_language(),
            "get_app_styles" => self.app_styles(),
            "set_app_style_tone" | "set_app_style_override" | "remove_app_style_override" => {
                self.change_app_style(name)
            }
            "list_walkthrough_styles" => Ok(json!({ "styles": self.walkthrough_styles() })),
            "upsert_walkthrough_style" | "delete_walkthrough_style" => {
                self.change_walkthrough_style(name)
            }
            "list_cleanup_rules" => self.list_rules(),
            "add_cleanup_rule" => self.add_rule(),
            "update_cleanup_rule" => self.update_rule(),
            "remove_cleanup_rule" => self.remove_rule(),
            // Models, devices, files and windows
            "get_engine_status" => Ok(self.engine_status()),
            "list_models" => Ok(self.models()),
            "select_model" => self.select_model(),
            "download_model" => self.download_model(),
            "list_audio_devices" => self.audio_devices(),
            "select_audio_device" => self.select_device(),
            "transcribe_audio_file" => self.transcribe_file(),
            "get_remote_status" => Ok(self.remote_status()),
            "reconnect_remote" => self.reconnect_remote(),
            "control_window" => self.control_window(),
            // Meeting Mode
            "get_meeting_live_state" => Ok(self.meeting_status()),
            "get_meeting_dashboard_state" => self.dashboard_state(),
            "get_meeting_intelligence_context" => self.intelligence_context(),
            "start_meeting" => self.start_meeting(),
            "pause_meeting" | "resume_meeting" | "end_meeting" | "background_meeting" => {
                self.control_meeting(name)
            }
            "retry_meeting_finalization" => self.retry_finalization(),
            "manage_recovered_meeting" => self.recovered_meeting(),
            "open_meeting_view" => self.open_meeting(),
            "update_live_meeting" => self.update_live_meeting(),
            "manage_meeting_card_item" => self.card_item(),
            "manage_meeting_question" => self.question(),
            "update_meeting_transcript_or_speaker" => self.speaker(),
            "request_meeting_note_adjustment" => self.note_adjustment(),
            "request_meeting_custom_report" => self.custom_report(),
            "undo_live_meeting_action" => self.undo(),
            "patch_meeting_state" => self.patch_state(),
            "report_meeting_agent_activity" => self.agent_activity(),
            "complete_meeting_note_adjustment" => self.complete_note(),
            "complete_meeting_finalization" => self.complete_finalization(),
            "submit_meeting_custom_report" => self.submit_report(),
            // Walkthroughs
            "list_walkthroughs" => self.list_walkthroughs(),
            "get_walkthrough" => self.get_walkthrough(),
            "start_walkthrough" => self.start_walkthrough(),
            "finish_walkthrough"
            | "cancel_walkthrough"
            | "set_walkthrough_paused"
            | "snap_walkthrough" => self.control_walkthrough(name),
            "choose_walkthrough_snap_mode" => self.snap_mode(text(self.args, "mode")),
            "edit_walkthrough_shots" => self.edit_shots(),
            "take_screenshot" => self.screenshot(),
            "run_walkthrough_writeup" => self.write_up(),
            other => Err(AppControlError::Unavailable(format!("Unknown tool: {other}")).into()),
        }
    }

    fn settings(&self) -> ow_core::AppSettings {
        self.ctrl.core_settings_snapshot()
    }

    fn settings_json(&self) -> Value {
        serde_json::to_value(self.settings()).unwrap_or(Value::Null)
    }

    fn refs(&self) -> RefRepository {
        RefRepository::new(self.ctrl.database().clone())
    }

    fn history(&self) -> HistoryRepository {
        HistoryRepository::new(self.ctrl.database().clone())
    }

    /// The desktop's session grant covers saved peer history only.
    fn local_only(&self) -> Result<(), AppControlError> {
        if self.args.get("device_id").is_none_or(Value::is_null) {
            Ok(())
        } else {
            Err(AppControlError::Unavailable(
                "Run meeting tools on the computer recording that meeting.".to_owned(),
            ))
        }
    }

    // ---- Notes, tags and digests

    fn may_read_walkthroughs(&self) -> bool {
        is_granted(&self.settings(), Permission::ReadWalkthroughs)
    }

    fn may_annotate(&self) -> Result<(), AppControlError> {
        if self.settings().automation.mcp_manage_annotations {
            Ok(())
        } else {
            Err(refused(
                "Allow agent notes and tags in OpenWhisper Settings > API & MCP.",
            ))
        }
    }

    /// The canonical ID behind an ID or reference, when that record exists.
    fn record(&self, kind: &str, id: &str) -> Result<String, AppControlErrorBox> {
        let kind_of = match kind {
            "meeting" => RecordKind::Meeting,
            "walkthrough" => {
                if !self.may_read_walkthroughs() {
                    return Err(
                        refused(Permission::ReadWalkthroughs.denied_message().to_owned()).into(),
                    );
                }
                RecordKind::Walkthrough
            }
            _ => RecordKind::Transcription,
        };
        let found = if kind_of == RecordKind::Meeting && id.eq_ignore_ascii_case("active") {
            self.ctrl.meeting_engine().active_meeting_id()
        } else {
            self.refs().resolve(kind_of, id)?
        };
        let found = found.filter(|id| match kind_of {
            RecordKind::Transcription => self.history().get(id).is_ok_and(|r| r.is_some()),
            RecordKind::Meeting => self.ctrl.meetings_repo().get(id).is_ok_and(|r| r.is_some()),
            RecordKind::Walkthrough => self.ctrl.get_walkthrough_detail(id).is_some(),
        });
        found.ok_or_else(|| missing(format!("No {kind} matches {id:?}.")).into())
    }

    /// Write annotation fields of `item`. With `merge`, fields it leaves out keep their values.
    fn annotate(&self, item: &Args, merge: bool) -> Reply {
        let kind = text(item, "record_kind");
        let id = self.record(kind, text(item, "record_id"))?;
        let history = self.history();
        let old = history.get_annotation(kind, &id)?.filter(|_| merge);
        let given = |key: &str| item.get(key).filter(|v| !v.is_null());
        let words = |key: &str, old: Option<String>| match given(key) {
            Some(value) => value.as_str().map(str::to_owned),
            None => old,
        };
        let mut tags: Vec<String> = match given("tags") {
            Some(tags) => serde_json::from_value(tags.clone()).unwrap_or_default(),
            None => old.as_ref().map(|a| a.tags.clone()).unwrap_or_default(),
        };
        let mut external_refs: Vec<ExternalRef> = match given("external_refs") {
            Some(refs) => serde_json::from_value(refs.clone())
                .map_err(|_| refused("external_refs has an invalid entry."))?,
            None => old
                .as_ref()
                .map(|a| a.external_refs.clone())
                .unwrap_or_default(),
        };
        if let Some(old) = &old {
            // Merging adds to the lists instead of replacing them.
            for tag in &old.tags {
                if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                    tags.push(tag.clone());
                }
            }
            for known in &old.external_refs {
                if !external_refs
                    .iter()
                    .any(|r| r.system == known.system && r.id == known.id)
                {
                    external_refs.push(known.clone());
                }
            }
        }
        let input = AnnotationInput {
            summary: words("summary", old.as_ref().and_then(|a| a.summary.clone())),
            notes: words("notes", old.as_ref().and_then(|a| a.notes.clone())),
            tags,
            external_refs,
            author: words("author", old.as_ref().and_then(|a| a.author.clone())),
        };
        let saved = history.save_annotation(kind, &id, input)?;
        Ok(json!(saved))
    }

    fn set_annotation(&self) -> Reply {
        self.may_annotate()?;
        let merge = self
            .args
            .get("merge")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.annotate(self.args, merge)
    }

    fn delete_annotation(&self) -> Reply {
        self.may_annotate()?;
        let kind = text(self.args, "record_kind");
        let id = self.record(kind, text(self.args, "record_id"))?;
        let deleted = self.history().delete_annotation(kind, &id)?;
        Ok(json!({ "deleted": deleted, "record_id": id }))
    }

    fn annotations(&self, kind: &str) -> Result<Vec<ow_db::RecordAnnotation>, AppControlErrorBox> {
        let walkthroughs = self.may_read_walkthroughs();
        if kind == "walkthrough" && !walkthroughs {
            return Err(refused(Permission::ReadWalkthroughs.denied_message()).into());
        }
        let mut out = Vec::new();
        for each in ["transcription", "meeting", "walkthrough"] {
            if (kind == "all" || kind == each) && (each != "walkthrough" || walkthroughs) {
                out.extend(self.history().list_annotations(each, None)?);
            }
        }
        Ok(out)
    }

    fn list_annotations(&self) -> Reply {
        let (tag, system, q) = (
            text(self.args, "tag").to_lowercase(),
            text(self.args, "external_system").to_lowercase(),
            text(self.args, "q").to_lowercase(),
        );
        let limit = number(self.args, "limit").unwrap_or(50) as usize;
        let mut found = self.annotations(text(self.args, "record_kind"))?;
        found.retain(|a| {
            let words = [&a.summary, &a.notes];
            (tag.is_empty() || a.tags.iter().any(|t| t.to_lowercase() == tag))
                && (system.is_empty()
                    || a.external_refs
                        .iter()
                        .any(|r| r.system.to_lowercase() == system))
                && (q.is_empty()
                    || words
                        .iter()
                        .filter_map(|w| w.as_ref())
                        .any(|w| w.to_lowercase().contains(&q)))
        });
        found.sort_by_key(|a| std::cmp::Reverse(a.updated_at));
        found.truncate(limit);
        Ok(json!({ "annotations": found }))
    }

    fn list_tags(&self) -> Reply {
        let mut counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for annotation in self.annotations(text(self.args, "record_kind"))? {
            for tag in annotation.tags {
                counts.entry(tag.to_lowercase()).or_insert((tag, 0)).1 += 1;
            }
        }
        let mut tags: Vec<(String, usize)> = counts.into_values().collect();
        tags.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        let tags: Vec<Value> = tags
            .into_iter()
            .map(|(tag, count)| json!({ "tag": tag, "count": count }))
            .collect();
        Ok(json!({ "tags": tags }))
    }

    fn organize_records(&self) -> Reply {
        let items: Vec<&Args> = self.args["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .collect();
        let settings = self.settings().automation;
        const FIELDS: [&str; 5] = ["summary", "notes", "tags", "external_refs", "author"];
        let mut checked = Vec::new();
        // Everything is checked before anything is written.
        for item in items {
            let kind = text(item, "record_kind");
            let title = text(item, "title");
            let annotates = FIELDS
                .iter()
                .any(|f| item.get(*f).is_some_and(|v| !v.is_null()));
            if title.is_empty() && !annotates {
                return Err(refused("Each item needs a title or annotation fields.").into());
            }
            match (title.is_empty(), kind) {
                (false, "walkthrough") => {
                    return Err(refused("Walkthroughs cannot be retitled here.").into());
                }
                (false, "meeting") if !settings.mcp_retitle_meetings => {
                    return Err(refused(
                        "Allow retitling meetings in OpenWhisper Settings > API & MCP.",
                    )
                    .into());
                }
                (false, "transcription") if !settings.mcp_retitle_transcriptions => {
                    return Err(refused(
                        "Allow retitling transcriptions in OpenWhisper Settings > API & MCP.",
                    )
                    .into());
                }
                _ => {}
            }
            if annotates {
                self.may_annotate()?;
            }
            checked.push((
                item,
                kind,
                self.record(kind, text(item, "record_id"))?,
                title,
                annotates,
            ));
        }
        let dry_run = flag(self.args, "dry_run");
        let mut results = Vec::new();
        for (item, kind, id, title, annotates) in checked {
            if !dry_run {
                if !title.is_empty() && kind == "meeting" {
                    self.ctrl.update_meeting(
                        &id,
                        MeetingUpdatePatch {
                            title: Some(title.to_owned()),
                            ..Default::default()
                        },
                    )?;
                } else if !title.is_empty() {
                    self.history().retitle(&id, title)?;
                    self.ctrl.emit_ui_event(
                        "history:changed",
                        json!({ "action": "updated", "entryId": id }),
                    );
                }
                if annotates {
                    let merge = item.get("merge").and_then(Value::as_bool).unwrap_or(true);
                    self.annotate(item, merge)?;
                }
            }
            results.push(json!({
                "record_kind": kind,
                "record_id": id,
                "retitled": !title.is_empty(),
                "annotated": annotates,
            }));
        }
        Ok(json!({ "dry_run": dry_run, "results": results }))
    }

    fn history_digest(&self) -> Reply {
        let time = |key: &str| -> Result<Option<DateTime<Utc>>, AppControlError> {
            match text(self.args, key) {
                "" => Ok(None),
                raw => DateTime::parse_from_rfc3339(raw)
                    .map(|t| Some(t.with_timezone(&Utc)))
                    .map_err(|_| {
                        refused(format!(
                            "{key} must include a timezone, for example 2026-01-01T00:00:00Z."
                        ))
                    }),
            }
        };
        let (since, before) = (time("since")?, time("before")?);
        let kind = text(self.args, "kind");
        let wants = |k: &str| kind == "all" || kind == k;
        let limit = number(self.args, "limit").unwrap_or(30) as usize;
        let max = number(self.args, "max_chars_per_item").unwrap_or(1500) as usize;
        let with_text = flag(self.args, "include_text");
        let with_notes = flag(self.args, "include_annotations");
        let only_new = flag(self.args, "only_unannotated");
        let within =
            |at: DateTime<Utc>| since.is_none_or(|s| at >= s) && before.is_none_or(|b| at < b);
        let notes: BTreeMap<(String, String), Value> = self
            .annotations(kind)?
            .into_iter()
            .map(|a| ((a.record_kind.clone(), a.record_id.clone()), json!(a)))
            .collect();
        let refs = self.refs();
        let mut entries: Vec<(DateTime<Utc>, Value)> = Vec::new();
        let mut add = |kind: &str, id: &str, at: DateTime<Utc>, mut item: Value| {
            let note = notes.get(&(kind.to_owned(), id.to_owned()));
            if only_new && note.is_some() {
                return;
            }
            item["record_kind"] = json!(kind);
            item["record_id"] = json!(id);
            item["timestamp"] = json!(at);
            if with_notes && let Some(note) = note {
                item["annotation"] = note.clone();
            }
            entries.push((at, item));
        };
        if wants("transcription") {
            let numbers = refs.all(RecordKind::Transcription)?;
            let page = self.history().list(&HistoryFilter {
                limit: if only_new { limit * 4 } else { limit },
                from: since,
                to: before,
                ..Default::default()
            })?;
            for e in page.entries {
                if !within(e.created_at) {
                    continue;
                }
                let mut item = json!({
                    "ref": numbers.get(&e.id),
                    "title": e.title,
                    "source": e.source,
                    "app_name": e.app_name,
                    "duration_ms": e.duration_ms,
                });
                if with_text {
                    let (words, truncated) = clip(e.effective_text(), max);
                    item["text"] = json!(words);
                    item["truncated"] = json!(truncated);
                }
                add("transcription", &e.id, e.created_at, item);
            }
        }
        if wants("meeting") {
            let numbers = refs.all(RecordKind::Meeting)?;
            for m in self.ctrl.meetings_repo().list(&MeetingFilter::default())? {
                if !within(m.started_at) {
                    continue;
                }
                let segments = self.ctrl.meetings_repo().displayed_segments(&m.id)?;
                let mut item = json!({
                    "ref": numbers.get(&m.id),
                    "title": m.title,
                    "status": m.status,
                    "ended_at": m.ended_at,
                    "segment_count": segments.len(),
                });
                if with_text {
                    let words = if m.summary.trim().is_empty() {
                        segments
                            .iter()
                            .map(|s| s.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    } else {
                        m.summary.clone()
                    };
                    let (words, truncated) = clip(&words, max);
                    item["preview"] = json!(words);
                    item["truncated"] = json!(truncated);
                }
                add("meeting", &m.id, m.started_at, item);
            }
        }
        if wants("walkthrough") && self.may_read_walkthroughs() {
            let numbers = refs.all(RecordKind::Walkthrough)?;
            for w in self.ctrl.list_walkthroughs() {
                let Some(at) = DateTime::parse_from_rfc3339(&w.created_at)
                    .ok()
                    .map(|t| t.with_timezone(&Utc))
                    .filter(|t| within(*t))
                else {
                    continue;
                };
                add(
                    "walkthrough",
                    &w.id,
                    at,
                    json!({
                        "ref": numbers.get(&w.id),
                        "title": w.title,
                        "shots": w.shot_count,
                        "duration_s": w.duration_sec,
                    }),
                );
            }
        }
        entries.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let more = entries.len() > limit;
        entries.truncate(limit);
        let items: Vec<Value> = entries.into_iter().map(|(_, item)| item).collect();
        Ok(json!({ "items": items, "count": items.len(), "truncated": more }))
    }

    // ---- Personalization

    /// Older libraries used one row per spelling. Group them alongside multi-spelling rows.
    fn terms(&self) -> Result<Vec<(String, Vec<DictionaryTerm>)>, AppControlErrorBox> {
        let mut out: Vec<(String, Vec<DictionaryTerm>)> = Vec::new();
        for row in self.ctrl.personalize_repo().dictionary().list()? {
            let key = row.replacement.to_lowercase();
            match out.iter_mut().find(|(k, _)| *k == key) {
                Some((_, rows)) => rows.push(row),
                None => out.push((key, vec![row])),
            }
        }
        Ok(out)
    }

    fn term_json(rows: &[DictionaryTerm]) -> Value {
        let term = &rows[0].replacement;
        let mut seen = std::collections::HashSet::from([term.to_lowercase()]);
        let heard: Vec<String> = rows
            .iter()
            .flat_map(|r| ai_dict::parse_heard(&r.phrase))
            .filter(|p| seen.insert(p.to_lowercase()))
            .collect();
        json!({
            "id": rows[0].id,
            "term": term,
            "starred": rows.iter().any(|r| r.starred),
            "heard": heard,
            "learned": rows.iter().all(|r| r.learned),
            "protected": rows.iter().any(|r| r.protected),
        })
    }

    fn list_dictionary(&self) -> Reply {
        let settings = self.settings().personalize;
        let terms: Vec<Value> = self
            .terms()?
            .iter()
            .map(|(_, rows)| Self::term_json(rows))
            .collect();
        Ok(json!({
            "learn_enabled": settings.dictionary_learn_enabled,
            "steer_recognition": settings.dictionary_steer_recognition,
            "terms": terms,
        }))
    }

    fn bulk_add_terms(&self) -> Reply {
        let dry_run = flag(self.args, "dry_run");
        let dictionary = self.ctrl.personalize_repo().dictionary();
        let (mut added, mut updated, mut skipped, mut rejected) = (vec![], vec![], vec![], vec![]);
        let items = self.args["terms"]
            .as_array()
            .filter(|items| (1..=50).contains(&items.len()))
            .ok_or_else(|| refused("Provide between 1 and 50 dictionary terms per call."))?;
        let mut library = self.list_dictionary()?;
        let mut doc = json!({"dictation_dictionary": library["terms"].take()});
        for item in items {
            let Some(item) = item.as_object() else {
                rejected.push(json!({"term":"", "reason":"Expected a dictionary entry."}));
                continue;
            };
            let term = text(item, "term");
            let heard: Vec<_> = item
                .get("heard")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            // Apply each edit to the same preview that Python's dictionary helpers use.
            // A rejected database write must not affect the next edit in this batch.
            let mut next = doc.clone();
            let mut entry = match ai_dict::add_term(&mut next, term, &heard, flag(item, "starred"))
            {
                Ok(entry) => entry,
                Err(err) => {
                    let reason = err.to_string();
                    let bucket = if reason.contains("already in your dictionary") {
                        &mut skipped
                    } else {
                        &mut rejected
                    };
                    bucket.push(json!({"term":term, "reason":reason}));
                    continue;
                }
            };
            let exists = doc["dictation_dictionary"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["id"] == entry.id));
            if !dry_run {
                let phrase = if entry.heard.is_empty() {
                    entry.term.to_lowercase()
                } else {
                    entry.heard.join(", ")
                };
                let result = if exists {
                    dictionary.update(
                        &entry.id,
                        DictionaryTermUpdate {
                            phrase: Some(phrase),
                            replacement: Some(entry.term.clone()),
                            starred: Some(entry.starred),
                            learned: Some(false),
                            ..Default::default()
                        },
                    )
                } else {
                    dictionary.add(NewDictionaryTerm {
                        phrase,
                        replacement: entry.term.clone(),
                        starred: entry.starred,
                        ..Default::default()
                    })
                };
                match result {
                    Ok(saved) if !exists => {
                        next["dictation_dictionary"][0]["id"] = json!(saved.id);
                        entry.id = saved.id;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        rejected.push(json!({"term":term, "reason":err.to_string()}));
                        continue;
                    }
                }
            }
            doc = next;
            let bucket = if exists { &mut updated } else { &mut added };
            bucket.push(json!({"id":entry.id,"term":entry.term,"starred":entry.starred,"heard":entry.heard}));
        }
        let after = doc["dictation_dictionary"].as_array().map_or(0, Vec::len);
        Ok(json!({
            "dry_run": dry_run,
            "added": added,
            "updated": updated,
            "skipped": skipped,
            "rejected": rejected,
            "total_after": after,
        }))
    }

    fn remove_term(&self) -> Reply {
        let wanted = text(self.args, "term_or_id");
        let terms = self.terms()?;
        let (_, rows) = terms
            .iter()
            .find(|(key, rows)| {
                *key == wanted.to_lowercase() || rows.iter().any(|r| r.id == wanted)
            })
            .ok_or_else(|| missing("That word is not in your dictionary."))?;
        for row in rows {
            self.ctrl.personalize_repo().dictionary().delete(&row.id)?;
        }
        Ok(json!({ "removed": true, "id": rows[0].id, "term": rows[0].replacement }))
    }

    fn snippet_json(s: &Snippet) -> Value {
        json!({ "id": s.id, "trigger": s.trigger, "text": s.expansion, "formatted": s.formatted })
    }

    fn save_snippet(&self, item: &Args, id: Option<&str>) -> Result<Snippet, AppControlErrorBox> {
        let repo = self.ctrl.personalize_repo().snippets();
        let (trigger, words) = (
            text(item, "trigger").to_owned(),
            text(item, "text").to_owned(),
        );
        let formatted = flag(item, "formatted");
        Ok(match id {
            Some(id) => repo.update(
                id,
                SnippetUpdate {
                    trigger: Some(trigger),
                    expansion: Some(words),
                    formatted: Some(formatted),
                    ..Default::default()
                },
            )?,
            None => repo.add(NewSnippet {
                trigger,
                expansion: words,
                formatted,
                ..Default::default()
            })?,
        })
    }

    fn upsert_snippet(&self) -> Reply {
        let id = Some(text(self.args, "snippet_id")).filter(|id| !id.is_empty());
        Ok(Self::snippet_json(&self.save_snippet(self.args, id)?))
    }

    fn bulk_upsert_snippets(&self) -> Reply {
        let dry_run = flag(self.args, "dry_run");
        let skip = flag(self.args, "skip_existing");
        let repo = self.ctrl.personalize_repo().snippets();
        let (mut added, mut updated, mut skipped, mut rejected) = (vec![], vec![], vec![], vec![]);
        for item in self.args["snippets"].as_array().into_iter().flatten() {
            let Some(item) = item.as_object() else {
                continue;
            };
            let trigger = text(item, "trigger");
            let old = repo.find_by_trigger(trigger)?;
            if let Some(old) = old.as_ref().filter(|_| skip) {
                skipped.push(json!({
                    "trigger": trigger, "id": old.id, "reason": "Trigger already exists."
                }));
                continue;
            }
            let row = if dry_run {
                json!({ "trigger": trigger, "text": text(item, "text") })
            } else {
                match self.save_snippet(item, old.as_ref().map(|s| s.id.as_str())) {
                    Ok(saved) => Self::snippet_json(&saved),
                    Err(err) => {
                        rejected.push(json!({ "trigger": trigger, "reason": err.0.to_string() }));
                        continue;
                    }
                }
            };
            if old.is_some() {
                updated.push(row);
            } else {
                added.push(row);
            }
        }
        let after = repo.list(false)?.len() + if dry_run { added.len() } else { 0 };
        Ok(json!({
            "dry_run": dry_run,
            "added": added,
            "updated": updated,
            "skipped": skipped,
            "rejected": rejected,
            "total_after": after,
        }))
    }

    fn profiles(&self) -> Vec<Value> {
        let library = self.ctrl.list_cleanup_profiles();
        library
            .profiles
            .iter()
            .map(|p| {
                json!({
                    "id": p.id,
                    "name": p.name,
                    "hotkey": p.hotkey,
                    "active_for_quick_record": p.id == library.selected_id,
                })
            })
            .collect()
    }

    fn run_transform(&self) -> Reply {
        let text = self
            .ctrl
            .transform_text(text(self.args, "transform_id"), text(self.args, "text"))?;
        Ok(json!({ "text": text }))
    }

    fn languages(&self) -> Value {
        let languages = self.ctrl.dictation_preferences(&self.settings());
        let supported: Vec<Value> = languages
            .accepted
            .iter()
            .map(|code| json!({ "code": code, "name": ow_core::catalog::language_label(code) }))
            .collect();
        json!({
            "current": languages.current(),
            "active_override": languages.active,
            "engine_language": languages.engine,
            "chosen": languages.chosen,
            "choices": languages.choices(),
            "accepted": languages.accepted,
            // Preserve the previous Rust field names for existing clients.
            "active": languages.active.as_deref().unwrap_or(""),
            "default": languages.engine,
            "supported": supported,
        })
    }

    fn set_language(&self) -> Reply {
        let code = text(self.args, "code").trim().to_lowercase();
        self.ctrl.update_settings(UiAppSettingsPatch {
            active_language: Some(code),
            ..Default::default()
        })?;
        Ok(self.languages())
    }

    fn app_styles(&self) -> Reply {
        let settings = self.settings_json();
        let tones: BTreeMap<String, &str> = app_styles::resolve_tones(&settings)
            .into_iter()
            .map(|(category, tone)| (category, app_styles::tone_str(tone)))
            .collect();
        let overrides: Vec<Value> = self
            .ctrl
            .list_app_styles()?
            .into_iter()
            .filter(|o| o.enabled)
            .map(|o| {
                json!({
                    "match": o.app_name,
                    "category": o.style_category(),
                })
            })
            .collect();
        Ok(json!({
            "enabled": self.settings().personalize.app_styles_enabled,
            "tones": tones,
            "overrides": overrides,
        }))
    }

    fn change_app_style(&self, tool: &str) -> Reply {
        let category = app_styles::parse_category(text(self.args, "category"));
        let tone = app_styles::parse_tone(text(self.args, "tone"));
        let name = text(self.args, "match");
        match (tool, category, tone) {
            ("set_app_style_tone", Some(category), Some(tone)) => {
                self.ctrl.commit_settings_json(|doc| {
                    app_styles::set_tone(doc, category, tone)?;
                    Ok(())
                })?;
            }
            ("set_app_style_override", Some(category), _) => {
                let current = self.ctrl.list_app_styles()?.into_iter().find(|row| {
                    row.enabled && row.app_name.to_lowercase() == name.trim().to_lowercase()
                });
                self.ctrl
                    .upsert_app_style(crate::controller::UiAppStyleRuleInput {
                        id: None,
                        app_name: name.into(),
                        category: app_styles::category_str(category).into(),
                        tone: current
                            .as_ref()
                            .map_or_else(|| "inherit".into(), |row| row.tone.clone()),
                        custom_instruction: current
                            .map(|row| row.custom_instruction)
                            .unwrap_or_default(),
                        enabled: true,
                    })?;
            }
            ("remove_app_style_override", _, _) => {
                if let Some(row) = self.ctrl.list_app_styles()?.into_iter().find(|row| {
                    row.enabled && row.app_name.to_lowercase() == name.trim().to_lowercase()
                }) {
                    self.ctrl.delete_app_style(&row.id)?;
                }
            }
            _ => return Err(refused("Choose a supported style and tone.").into()),
        }
        self.app_styles()
    }

    fn walkthrough_styles(&self) -> Vec<styles::WriteUpStyle> {
        styles::load_styles(&self.settings().walkthroughs)
    }

    fn change_walkthrough_style(&self, tool: &str) -> Reply {
        let id = text(self.args, "style_id");
        if tool == "delete_walkthrough_style" {
            let saved = styles::saved_styles(&self.settings().walkthroughs);
            if !saved.iter().any(|s| s.id == id) {
                return Err(missing("That custom style was not found.").into());
            }
        }
        self.ctrl.commit_core_settings(|current| {
            let mut next = current.clone();
            if tool == "delete_walkthrough_style" {
                styles::delete_style(&mut next.walkthroughs, id);
            } else {
                styles::save_style(
                    &mut next.walkthroughs,
                    text(self.args, "name"),
                    text(self.args, "instructions"),
                )?;
            }
            Ok(next)
        })?;
        Ok(json!({ "styles": self.walkthrough_styles() }))
    }

    /// Learned rules in list order; their position is the index the tools use.
    fn rules(&self) -> Result<Vec<(String, String)>, AppControlErrorBox> {
        Ok(self
            .ctrl
            .personalize_repo()
            .cleanup_rules()
            .list(false)?
            .into_iter()
            .filter_map(|r| Some((r.id, r.instruction?.trim().to_owned())))
            .filter(|(_, rule)| !rule.is_empty())
            .collect())
    }

    fn list_rules(&self) -> Reply {
        let rules: Vec<Value> = self
            .rules()?
            .into_iter()
            .enumerate()
            .map(|(index, (_, rule))| json!({ "index": index, "rule": rule }))
            .collect();
        Ok(json!({
            "cleanup_enabled": self.settings().ai.transcript_cleanup_enabled,
            "count": rules.len(),
            "rules": rules,
        }))
    }

    fn add_rule(&self) -> Reply {
        let rule = text(self.args, "rule")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let exists = self
            .rules()?
            .iter()
            .any(|(_, r)| r.to_lowercase() == rule.to_lowercase());
        let dry_run = flag(self.args, "dry_run");
        if rule.is_empty() {
            return Err(refused("Provide a cleanup rule.").into());
        }
        if !exists && !dry_run {
            self.ctrl
                .personalize_repo()
                .cleanup_rules()
                .add(NewCleanupRule {
                    name: clip(&rule, 60).0,
                    instruction: Some(rule.clone()),
                    ..Default::default()
                })?;
        }
        Ok(
            json!({ "added": !exists && !dry_run, "duplicate": exists, "dry_run": dry_run, "rule": rule }),
        )
    }

    fn rule_at(&self, index: i64) -> Result<(String, String), AppControlErrorBox> {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.rules().ok()?.into_iter().nth(i))
            .ok_or_else(|| missing(format!("No cleanup rule has index {index}.")).into())
    }

    fn update_rule(&self) -> Reply {
        let index = number(self.args, "index").unwrap_or(-1);
        let (id, before) = self.rule_at(index)?;
        let rule = text(self.args, "rule").to_owned();
        if rule.is_empty() {
            return Err(refused("Provide a cleanup rule.").into());
        }
        self.ctrl.personalize_repo().cleanup_rules().update(
            &id,
            CleanupRuleUpdate {
                name: Some(clip(&rule, 60).0),
                instruction: Some(Some(rule.clone())),
                ..Default::default()
            },
        )?;
        Ok(json!({ "index": index, "before": before, "rule": rule }))
    }

    fn remove_rule(&self) -> Reply {
        let wanted = text(self.args, "rule");
        let (id, rule) = match number(self.args, "index") {
            Some(index) => {
                let found = self.rule_at(index)?;
                if !wanted.is_empty() && found.1 != wanted {
                    return Err(refused("The index and the rule text do not match.").into());
                }
                found
            }
            None => self
                .rules()?
                .into_iter()
                .find(|(_, r)| !wanted.is_empty() && r == wanted)
                .ok_or_else(|| missing("Provide the index or exact text of a saved rule."))?,
        };
        self.ctrl.personalize_repo().cleanup_rules().delete(&id)?;
        Ok(json!({ "removed": true, "rule": rule }))
    }

    fn personalization_summary(&self) -> Reply {
        let snippets: Vec<Value> = self
            .ctrl
            .personalize_repo()
            .snippets()
            .list(false)?
            .iter()
            .map(Self::snippet_json)
            .collect();
        let meetings = self.settings().meetings;
        Ok(json!({
            "dictionary": self.list_dictionary()?,
            "snippets": { "count": snippets.len(), "snippets": snippets },
            "cleanup_rules": self.list_rules()?,
            "app_styles": self.app_styles()?,
            "languages": self.languages(),
            "profiles": self.profiles(),
            "walkthrough_styles": self.walkthrough_styles(),
            "meeting_context": {
                "past_recall_enabled": meetings.meeting_past_recall_enabled,
                "context_folder_enabled": meetings.meeting_context_folder_enabled,
            },
        }))
    }

    // ---- Models, devices, files and windows

    fn engine_status(&self) -> Value {
        let status = self.ctrl.get_runtime_status();
        json!({
            "engine": self.settings().speech.selected_model,
            "model": self.ctrl.get_settings().selected_model_id,
            "loaded_local_model": status.loaded_model_id,
            "device": status.device_active,
            "ready": status.ready,
            "readiness_message": (!status.ready).then_some(status.message),
            "transcribing": self.ctrl.get_dictation_state() != ow_core::DictationState::Idle,
        })
    }

    fn models(&self) -> Value {
        let models: Vec<Value> = self
            .ctrl
            .list_speech_models()
            .into_iter()
            .map(|m| {
                json!({
                    "id": m.id,
                    "label": m.name,
                    "engine": m.backend,
                    "languages": m.languages,
                    "downloaded": m.installed,
                    "active": m.active,
                })
            })
            .collect();
        json!({ "selected_engine": self.settings().speech.selected_model, "models": models })
    }

    fn select_model(&self) -> Reply {
        let engine = text(self.args, "engine").to_owned();
        let model = text(self.args, "model").to_owned();
        self.ctrl.update_settings(UiAppSettingsPatch {
            selected_backend: Some(match engine.as_str() {
                "api" => "openai_api".to_owned(),
                _ => engine,
            }),
            selected_model_id: Some(model).filter(|m| !m.is_empty()),
            ..Default::default()
        })?;
        Ok(self.engine_status())
    }

    fn download_model(&self) -> Reply {
        let model = text(self.args, "model_name");
        // An assistant cannot give the consent the "ask" policy wants from the user.
        let policy = self.settings().speech.hf_access_policy;
        if policy != ow_core::settings::HfAccessPolicy::Always {
            return Err(refused(
                "Allow model downloads in OpenWhisper Settings > Downloads & runtimes first.",
            )
            .into());
        }
        let started = self.ctrl.download_component(model, false);
        if !started.started {
            return Err(refused(started.message).into());
        }
        Ok(json!({ "started": true, "model": model }))
    }

    fn audio_devices(&self) -> Reply {
        let devices: Vec<Value> = self
            .ctrl
            .audio_backend
            .list_input_devices()
            .map_err(ControllerError::from)?
            .into_iter()
            .map(|d| {
                json!({
                    "name": d.name,
                    "display": d.display_name(),
                    "hostapi": d.host_api,
                    "channels": d.channels,
                    "samplerate": d.default_sample_rate,
                    "default": d.is_default,
                    "default_api": d.default_api,
                })
            })
            .collect();
        Ok(json!({
            "priority": crate::controller::input_preferences(&self.ctrl.core_settings_snapshot()).saved(),
            "devices": devices,
        }))
    }

    fn select_device(&self) -> Reply {
        let (name, api) = (text(self.args, "name"), text(self.args, "hostapi"));
        if name.is_empty() {
            return Err(refused("Provide a microphone name.").into());
        }
        let devices = self
            .ctrl
            .audio_backend
            .list_input_devices()
            .map_err(ControllerError::from)?;
        let device =
            ow_audio::backend::match_device(&ow_audio::DeviceKey::new(name, api), &devices)
                .or_else(|| {
                    devices.iter().find(|d| {
                        d.name.eq_ignore_ascii_case(name)
                            || d.display_name().eq_ignore_ascii_case(name)
                    })
                })
                .ok_or_else(|| missing(format!("No input device matched {name:?}.")))?;
        let preferences = crate::controller::input_preferences(&self.ctrl.core_settings_snapshot());
        self.ctrl.update_settings(UiAppSettingsPatch {
            audio_input_device_id: Some(Some(preferences.device_token(device, &devices))),
            ..Default::default()
        })?;
        Ok(json!({
            "selected": { "name": device.name, "hostapi": device.host_api },
            "display": device.display_name(),
        }))
    }

    fn transcribe_file(&self) -> Reply {
        let path = std::path::PathBuf::from(text(self.args, "path"));
        if !path.is_absolute() || !path.is_file() {
            return Err(missing("Provide the full path of an audio or video file.").into());
        }
        if !text(self.args, "language").is_empty() {
            return Err(refused(
                "Choose the language with set_active_language before transcribing.",
            )
            .into());
        }
        let file = UiUploadFileInput {
            request_id: None,
            file_name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            file_size_bytes: path.metadata().map_or(0, |m| m.len()),
            file_path: Some(path.display().to_string()),
        };
        let status = self.ctrl.get_runtime_status();
        if !status.ready {
            return Err(AppControlError::Busy(status.message).into());
        }
        let ctrl = Arc::clone(self.ctrl);
        let model = ctrl.get_settings().selected_model_id;
        let name = file.file_name.clone();
        std::thread::spawn(move || {
            if let Err(err) = ctrl.enqueue_upload_files(vec![file], model) {
                tracing::warn!("A file queued over MCP was not transcribed: {err}");
            }
        });
        Ok(json!({ "queued": true, "file": name }))
    }

    fn remote_status(&self) -> Value {
        let status = self.ctrl.get_remote_status();
        json!({
            "host_mode_enabled": status.host_mode_enabled,
            "paired_to_host": status.paired_host_name.is_some(),
            "paired_host_name": status.paired_host_name,
            "connected": status.connected,
        })
    }

    fn reconnect_remote(&self) -> Reply {
        if self.ctrl.get_remote_status().paired_host_name.is_none() {
            return Err(refused("This computer is not paired with a remote host.").into());
        }
        self.ctrl.reload_runtime();
        Ok(json!({ "reconnecting": true }))
    }

    fn control_window(&self) -> Reply {
        let action = text(self.args, "action");
        let words = self
            .args
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if action == "show_in_scratchpad" && words.is_empty() {
            return Err(refused("Provide text to show in the Scratchpad.").into());
        }
        let tab = text(self.args, "tab");
        if action == "switch_tab" && tab.is_empty() {
            return Err(refused("Provide a tab.").into());
        }
        self.ctrl.emit_ui_event(
            "window:control",
            json!({ "action": action, "text": words, "tab": tab }),
        );
        Ok(json!({ "ok": true, "action": action }))
    }

    // ---- Meeting Mode

    fn meeting_status(&self) -> Value {
        use ow_core::MeetingState;

        let engine = self.ctrl.meeting_engine();
        let phase = engine.lifecycle_state();
        let active_id = engine.active_meeting_id();
        let jobs: Vec<_> = self
            .ctrl
            .refinalize_coordinator()
            .in_flight_ids()
            .into_iter()
            .filter(|id| Some(id) != active_id.as_ref())
            .filter_map(|id| self.ctrl.meetings_repo().get(&id).ok().flatten())
            .filter(|meeting| meeting.status == "finalizing")
            .map(|meeting| {
                json!({
                    "meeting_id": meeting.id,
                    "ref": self.refs().get(RecordKind::Meeting, &meeting.id).ok().flatten(),
                    "title": meeting.title,
                    "status": meeting.status,
                })
            })
            .collect();
        let status = match phase {
            MeetingState::Starting => "starting",
            MeetingState::Active => "active",
            MeetingState::Paused => "paused",
            MeetingState::Ending | MeetingState::Finalizing => "finalizing",
            _ => "idle",
        };
        let mut result = json!({
            "active": engine.is_active(),
            "starting": phase == MeetingState::Starting,
            "paused": phase == MeetingState::Paused,
            "finalizing": status == "finalizing",
            "status": status,
            "meeting_id": null,
            "ref": null,
            "elapsed_s": 0,
            "background_count": jobs.len(),
            "background_jobs": jobs,
            "finalization": null,
            "meeting_intelligence_enabled": self.settings().automation.api_meeting_intelligence,
        });
        let Some(store) = engine.active_store() else {
            return result;
        };
        let state = store.snapshot();
        let elapsed = engine
            .elapsed_seconds(&state.meeting_id)
            .unwrap_or_default();
        let extra = json!({
            "meeting_id": state.meeting_id,
            "ref": self.refs().get(RecordKind::Meeting, &state.meeting_id).ok().flatten(),
            "title": state.title,
            "display_title": state.title,
            "elapsed_s": elapsed.max(0),
            "cloud_enabled": state.cloud_enabled,
            "topic": state.topic,
            "intent": { "text": state.meeting_brief },
            "capture": engine.capture_status(&state.meeting_id),
            "external_agent": engine.external_notes().map(|notes| notes.status()),
            "live_highlights_status": state.live_highlights_status,
            "counts": {
                "segments": store.segments().len(),
                "questions": state.questions.len(),
                "cards": state.cards.iter().map(|(k, v)| (k.clone(), v.len())).collect::<BTreeMap<_, _>>(),
            },
            "finalization": state.finalization,
        });
        if let (Value::Object(base), Value::Object(fields)) = (&mut result, extra) {
            base.extend(fields);
        }
        result
    }

    /// The store of the running meeting, or of a saved one.
    fn meeting_store(&self) -> Result<Arc<MeetingStateStore>, AppControlErrorBox> {
        let engine = self.ctrl.meeting_engine();
        let wanted = text(self.args, "meeting_id");
        let active = engine.active_store();
        if wanted.is_empty() {
            return active.ok_or_else(|| {
                refused("No active meeting; pass meeting_id for a saved one.").into()
            });
        }
        let id = self.record("meeting", wanted)?;
        match active.filter(|s| s.snapshot().meeting_id == id) {
            Some(store) => Ok(store),
            None => MeetingStateStore::open_from_db(Arc::clone(self.ctrl.meetings_repo()), &id)
                .map(Arc::new)
                .map_err(|err| refused(err.to_string()).into()),
        }
    }

    fn dashboard_state(&self) -> Reply {
        let store = self.meeting_store()?;
        let state = store.snapshot();
        Ok(json!({
            "ref": self.refs().get(RecordKind::Meeting, &state.meeting_id)?,
            "state": state,
            "segment_count": store.segments().len(),
        }))
    }

    fn intelligence_context(&self) -> Reply {
        use ow_meeting::agent::external::{ContextQuery, intelligence_context};
        let store = self.meeting_store()?;
        let state = store.snapshot();
        let query = ContextQuery {
            since_segment_id: text(self.args, "since_segment_id"),
            after_start_s: self.args.get("after_start_s").and_then(Value::as_f64),
            limit: number(self.args, "limit").unwrap_or(150) as usize,
            recent: number(self.args, "include_recent_context").unwrap_or(24) as usize,
            elapsed_s: self
                .ctrl
                .meeting_engine()
                .elapsed_seconds(&state.meeting_id)
                .unwrap_or_default() as f64,
        };
        Ok(intelligence_context(
            &state,
            store.segments(),
            query,
            self.assistant_seen(&state.meeting_id),
        ))
    }

    fn start_meeting(&self) -> Reply {
        let ctrl = Arc::clone(self.ctrl);
        let title = text(self.args, "title").to_owned();
        // The preference requests insights. The meeting controller still checks
        // approval for this meeting and destination before sending anything.
        let insights = self
            .args
            .get("cloud")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| self.settings().privacy.meeting_cloud_last_enabled);
        let previous = ctrl.get_server_statuses().meeting_dashboard.auto_start;
        let web_ui = self
            .args
            .get("web_ui")
            .and_then(Value::as_bool)
            .unwrap_or(previous);
        let detail = block(async move {
            if web_ui != previous {
                if ctrl.meeting_engine().active_meeting_id().is_some() {
                    return Err(ControllerError::Busy(
                        "A meeting is already in progress.".into(),
                    ));
                }
                ctrl.set_server_enabled("meeting_dashboard", web_ui).await?;
            }
            let started = ctrl.start_desktop_meeting(title, insights).await;
            if started.is_err() && web_ui != previous {
                let _ = ctrl.set_server_enabled("meeting_dashboard", previous).await;
            }
            started
        })??;
        let brief = text(self.args, "intent");
        if !brief.is_empty() {
            self.apply(json!({ "op": "set_meeting_intent", "text": brief }))?;
        }
        Ok(json!({
            "started": true,
            "meeting_id": detail.id,
            "title": detail.title,
            "intent": brief,
            "status": "active",
            "cloud": detail.has_insights,
            "web_ui": self.ctrl.get_server_statuses().meeting_dashboard.running,
            "cloud_enabled": detail.has_insights,
        }))
    }

    fn active_meeting(&self) -> Result<String, AppControlError> {
        self.ctrl
            .meeting_engine()
            .active_meeting_id()
            .ok_or_else(|| refused("No meeting is running."))
    }

    fn control_meeting(&self, tool: &str) -> Reply {
        if tool == "background_meeting" {
            // The engine releases the foreground capture automatically at handoff.
            let state = self.meeting_status();
            if state["background_count"] == 0 {
                return Err(
                    refused("No finalizing meeting is ready to move to the background.").into(),
                );
            }
            return Ok(json!({ "backgrounded": true, "meeting_state": state }));
        }
        let id = self.active_meeting()?;
        match tool {
            "pause_meeting" => {
                self.ctrl.pause_meeting(&id)?;
            }
            "resume_meeting" => {
                self.ctrl.resume_meeting(&id)?;
            }
            "end_meeting" => {
                let (ctrl, meeting) = (Arc::clone(self.ctrl), id.clone());
                spawn_async(async move {
                    if let Err(err) = ctrl.stop_meeting(&meeting).await {
                        tracing::warn!("Could not end the meeting: {err}");
                    }
                });
                return Ok(
                    json!({ "ending": true, "meeting_id": id, "meeting_state": self.meeting_status() }),
                );
            }
            _ => return Err(refused("Unknown meeting command.").into()),
        }
        let mut result = self.meeting_status();
        result["meeting_state"] = result.clone();
        if tool == "resume_meeting" {
            result["resumed"] = json!(true);
        }
        Ok(result)
    }

    fn retry_finalization(&self) -> Reply {
        if self.ctrl.meeting_engine().active_meeting_id().is_some() {
            return Err(AppControlError::Busy(
                "End the active meeting before retrying finalization.".into(),
            )
            .into());
        }
        let id = match text(self.args, "meeting_id") {
            "" => self.record("meeting", "latest")?,
            wanted => self.record("meeting", wanted)?,
        };
        if self.ctrl.refinalize_coordinator().is_busy(&id) {
            return Err(
                AppControlError::Busy("This meeting is already being processed.".into()).into(),
            );
        }
        let step = match text(self.args, "step") {
            "" => "failed",
            other => other,
        };
        let doc = self
            .ctrl
            .get_meeting_detail(&id)?
            .and_then(|detail| detail.finalization);
        let steps = ow_meeting::refinalize::agent_retry_steps(step, doc.as_ref())
            .map_err(|err| refused(err.to_string()))?;
        let (ctrl, meeting) = (Arc::clone(self.ctrl), id.clone());
        spawn_async(async move {
            for step in steps {
                let message = match ctrl.rerun_meeting_step(&meeting, step).await {
                    Ok(outcome) if outcome.ok => continue,
                    Ok(outcome) => outcome.message,
                    Err(err) => err.to_string(),
                };
                tracing::warn!("Retrying {step} failed: {message}");
                break;
            }
        });
        Ok(
            json!({ "started": true, "retrying": true, "meeting_id": id, "step": step, "steps": steps }),
        )
    }

    fn recovered_meeting(&self) -> Reply {
        if self.ctrl.meeting_engine().active_meeting_id().is_some() {
            return Err(AppControlError::Busy(
                "End the active meeting before managing recovered meetings.".into(),
            )
            .into());
        }
        let wanted = text(self.args, "meeting_id");
        let id = self
            .refs()
            .resolve(RecordKind::Meeting, wanted)?
            .unwrap_or_else(|| wanted.to_owned());
        let action = match text(self.args, "action") {
            "finalize" => "recover",
            other => other,
        };
        let done = self.ctrl.resolve_recoverable_meeting(&id, action)?;
        if !done.ok {
            return Err(missing(done.message).into());
        }
        Ok(
            json!({ "ok": true, "meeting_id": id, "message": done.message,
            "action": text(self.args, "action"), "started": action == "recover", "discarded": action == "discard" }),
        )
    }

    fn open_meeting(&self) -> Reply {
        let id = match text(self.args, "meeting_id") {
            "" => match self.ctrl.meeting_engine().active_meeting_id() {
                Some(id) => id,
                None => self.record("meeting", "latest")?,
            },
            wanted => self.record("meeting", wanted)?,
        };
        let ctrl = Arc::clone(self.ctrl);
        let meeting = id.clone();
        let links = block(async move { ctrl.open_meeting_dashboard(&meeting).await })??;
        let mut url = tauri::Url::parse(&links.host_url)
            .map_err(|_| refused("Invalid meeting dashboard link."))?;
        let view = if text(self.args, "view") == "report" {
            url.query_pairs_mut().append_pair("view", "report");
            "report"
        } else {
            "dashboard"
        };
        // A host link contains a capability token. Keep it local even when
        // the browser launcher includes the URL in an error message.
        self.ctrl
            .link_opener
            .open_url(url.as_str())
            .map_err(|_| refused("Could not open the meeting dashboard."))?;
        Ok(json!({ "opened": true, "meeting_id": id, "view": view }))
    }

    /// Apply one edit to the running meeting as the user.
    fn apply(&self, op: Value) -> Reply {
        let done = self
            .ctrl
            .meeting_engine()
            .apply_client_action(ActorType::Host, None, op)
            .map_err(|err| refused(err.to_string()))?;
        accepted(&done)?;
        let seq = self
            .ctrl
            .meeting_engine()
            .active_store()
            .map(|s| s.snapshot().seq);
        Ok(json!({ "ok": true, "seq": seq, "result": done.first() }))
    }

    fn update_live_meeting(&self) -> Reply {
        let id = self.active_meeting()?;
        let mut last = Value::Null;
        for (key, op) in [
            ("title", "set_title"),
            ("intent", "set_meeting_intent"),
            ("topic", "set_topic"),
        ] {
            if let Some(words) = self.args.get(key).and_then(Value::as_str) {
                last = self.apply(json!({ "op": op, "text": words }))?;
            }
        }
        if let Some(on) = self.args.get("cloud_enabled").and_then(Value::as_bool) {
            let (ctrl, meeting) = (Arc::clone(self.ctrl), id);
            let set = block(async move { ctrl.set_meeting_insights_enabled(&meeting, on).await })??;
            last = json!({ "ok": true, "result": set });
        }
        if last.is_null() {
            return Err(refused("Provide title, intent, topic or cloud_enabled.").into());
        }
        Ok(last)
    }

    fn need<'a>(&'a self, key: &str) -> Result<&'a str, AppControlError> {
        match text(self.args, key) {
            "" => Err(refused(format!("{key} is required for this action."))),
            value => Ok(value),
        }
    }

    fn card_item(&self) -> Reply {
        let action = text(self.args, "action");
        let given = |key: &str| self.args.get(key).filter(|v| !v.is_null()).cloned();
        let op = match action {
            "add" => json!({
                "op": "add_item",
                "card": self.need("card")?,
                "text": self.need("text")?,
                "data": given("data").unwrap_or_else(|| json!({})),
                "evidence": given("evidence").unwrap_or_else(|| json!([])),
            }),
            "update" => {
                let mut set = Map::new();
                for key in ["text", "data", "evidence"] {
                    if let Some(value) = given(key) {
                        set.insert(key.to_owned(), value);
                    }
                }
                json!({ "op": "update_item", "id": self.need("item_id")?, "set": set })
            }
            _ => json!({ "op": format!("{action}_item"), "id": self.need("item_id")? }),
        };
        self.apply(op)
    }

    fn question(&self) -> Reply {
        let evidence = self
            .args
            .get("evidence")
            .filter(|v| !v.is_null())
            .cloned()
            .unwrap_or_else(|| json!([]));
        let op = match text(self.args, "action") {
            "ask" => json!({ "op": "ask_question", "text": self.need("text")? }),
            "answer" => json!({
                "op": "answer_question",
                "question_id": self.need("question_id")?,
                "text": self.need("answer_text")?,
                "evidence": evidence,
            }),
            other => json!({
                "op": format!("{other}_question"),
                "question_id": self.need("question_id")?,
            }),
        };
        self.apply(op)
    }

    fn speaker(&self) -> Reply {
        let person = self.need("participant_id")?;
        let op = if text(self.args, "action") == "rename_participant" {
            json!({
                "op": "rename_participant",
                "participant_id": person,
                "display_name": self.need("display_name")?,
            })
        } else {
            json!({
                "op": "reassign_segment_speaker",
                "segment_id": self.need("segment_id")?,
                "participant_id": person,
            })
        };
        if text(self.args, "meeting_id").is_empty() {
            return self.apply(op);
        }
        let done = self.meeting_store()?.apply(ActorType::Host, None, &[op]);
        accepted(&done)?;
        Ok(json!({ "ok": true, "result": done.first() }))
    }

    fn note_adjustment(&self) -> Reply {
        let id = self.active_meeting()?;
        let words = text(self.args, "text");
        let request = self
            .ctrl
            .meeting_engine()
            .queue_note_adjustment(&id, words)
            .map_err(|err| refused(err.to_string()))?;
        let (send, receive) = tokio::sync::oneshot::channel();
        spawn_async(async move {
            let _ = send.send(request.finish().await);
        });
        if !flag(self.args, "wait") {
            return Ok(json!({ "ok":true, "accepted":true, "status":"queued", "meeting_id":id }));
        }
        let seconds = self
            .args
            .get("timeout_s")
            .and_then(Value::as_f64)
            .unwrap_or(60.0)
            .clamp(1.0, 120.0);
        match block(async move {
            tokio::time::timeout(std::time::Duration::from_secs_f64(seconds), receive).await
        })? {
            Err(_) => Ok(json!({ "ok":true, "status":"running", "meeting_id":id,
                "message":"Note adjustment is still running. Poll get_meeting_live_state to track progress." })),
            Ok(Err(_)) => Err(refused("The note request stopped.").into()),
            Ok(Ok(Err(err))) => Err(refused(err.to_string()).into()),
            Ok(Ok(Ok(result))) => Ok(json!({
                "ok":result.ok, "completed":true, "status":"completed", "meeting_id":id,
                "applied":result.applied, "rejected":result.rejected, "error":result.error,
            })),
        }
    }

    /// The user's assistant finished a note request.
    fn complete_note(&self) -> Reply {
        let meeting_id = self.meeting_store()?.snapshot().meeting_id;
        let external = self
            .ctrl
            .meeting_engine()
            .external_notes_for(&meeting_id)
            .ok_or_else(|| refused("This meeting is not using an external MCP note agent."))?;
        let id = text(self.args, "request_id");
        let ok = self.args.get("ok").and_then(Value::as_bool).unwrap_or(true);
        let outcome = ow_meeting::agent::external::NoteOutcome {
            ok,
            applied: number(self.args, "applied").unwrap_or(0) as usize,
            rejected: 0,
            error: (!ok).then(|| match text(self.args, "message") {
                "" => "Note adjustment failed.".to_owned(),
                reason => reason.to_owned(),
            }),
        };
        if !external.complete(id, outcome) {
            return Err(missing(format!("No note request {id:?} is waiting.")).into());
        }
        external.seen("");
        Ok(json!({ "ok": true, "meeting_id": meeting_id, "request_id": id }))
    }

    /// Note that the user's assistant is at work on the running meeting.
    fn assistant_seen(&self, id: &str) -> Value {
        self.ctrl
            .meeting_engine()
            .external_notes_for(id)
            .map_or_else(
                || json!({}),
                |external| {
                    external.seen(text(self.args, "agent_name"));
                    external.status()
                },
            )
    }

    fn custom_report(&self) -> Reply {
        let store = self.meeting_store()?;
        let id = store.snapshot().meeting_id;
        let request = text(self.args, "request_text").to_owned();
        let report_id = ow_meeting::intel::reports::request_report(&store, &request)
            .map_err(|err| refused(err.to_string()))?;
        let result = json!({"ok":true,"started":true,"meeting_id":id,"report_id":report_id,"run_id":report_id,"status":"running"});
        let ctrl = Arc::clone(self.ctrl);
        spawn_async(async move {
            if let Err(err) = ctrl
                .write_meeting_report(&id, &request, Some(&report_id))
                .await
            {
                ow_meeting::intel::reports::fail_report(&store, &report_id);
                tracing::warn!("A custom report failed: {err}");
            }
        });
        Ok(result)
    }

    fn undo(&self) -> Reply {
        let seq = number(self.args, "event_seq").unwrap_or_default() as u64;
        let done = self
            .ctrl
            .meeting_engine()
            .undo(seq, None)
            .map_err(|err| refused(err.to_string()))?;
        accepted(std::slice::from_ref(&done))?;
        Ok(json!({ "ok": true, "undone": seq }))
    }

    fn patch_state(&self) -> Reply {
        let store = self.meeting_store()?;
        let id = store.snapshot().meeting_id;
        if self.ctrl.meeting_engine().active_meeting_id().as_deref() != Some(&id)
            && self.ctrl.refinalize_coordinator().is_busy(&id)
        {
            return Err(refused("The saved meeting is busy.").into());
        }
        let ops = self.args["ops"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let pass = match text(self.args, "pass_kind") {
            "" => "cards",
            kind => kind,
        };
        let actor = match text(self.args, "agent_name") {
            "" => "external_mcp",
            name => name,
        };
        self.assistant_seen(&id);
        let results = ow_meeting::agent::external::apply_external_ops(&store, actor, pass, ops)
            .map_err(|err| refused(err.to_string()))?;
        let applied = results.iter().filter(|r| r.ok).count();
        Ok(json!({
            "ok": true,
            "meeting_id": id,
            "pass_kind": pass,
            "applied": applied,
            "rejected": results.len() - applied,
            "results": results,
        }))
    }

    fn agent_activity(&self) -> Reply {
        let id = self.meeting_store()?.snapshot().meeting_id;
        let pass = text(self.args, "pass_kind");
        let tool = text(self.args, "tool");
        let kind = match text(self.args, "kind") {
            "" => "update",
            kind => kind,
        };
        let label = text(self.args, "label");
        let tick = ow_meeting::agent::charter::ActivityTick {
            kind: kind.into(),
            label: label.into(),
            tool_name: (!tool.is_empty()).then(|| tool.to_owned()),
        };
        self.ctrl
            .meeting_engine()
            .report_external_activity(&id, tick, pass)
            .map_err(|err| refused(err.to_string()))?;
        self.assistant_seen(&id);
        let activity = json!({
            "label": label, "kind": kind, "tool": tool, "pass_kind": pass,
            "ts": chrono::Utc::now().to_rfc3339(),
            "agent": text(self.args, "agent_name"),
        });
        self.ctrl.emit_ui_event(
            "meeting:agent_activity",
            json!({ "meetingId": id, "activity": activity }),
        );
        Ok(json!({ "ok": true, "meeting_id": id, "activity": activity }))
    }

    fn complete_finalization(&self) -> Reply {
        let store = self.meeting_store()?;
        let id = store.snapshot().meeting_id;
        let repair = self
            .args
            .get("run_repair")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let failed = text(self.args, "status") == "failed";
        let status = if failed { "failed" } else { "completed" };
        let message = match text(self.args, "message") {
            "" if failed => "The external agent could not finish.",
            "" => "The external agent's summary and action items are ready.",
            words => words,
        }
        .to_owned();
        let engine = self.ctrl.meeting_engine();
        if engine.active_meeting_id().as_deref() == Some(&id) {
            if engine.is_active() {
                return Err(refused("End the meeting before completing finalization.").into());
            }
            if !engine
                .external_notes_for(&id)
                .is_some_and(|notes| notes.complete_finalization(failed, &message, repair))
            {
                return Err(refused("This meeting is not waiting for an external agent.").into());
            }
            return Ok(json!({
                "ok": true, "meeting_id": id, "status": status, "mode": "live_finalization",
            }));
        }
        let _claim = self
            .ctrl
            .refinalize_coordinator()
            .claim(&id)
            .map_err(|err| refused(err.to_string()))?;
        let doc =
            ow_meeting::finalization::EndRun::complete_saved(&store, failed, &message, repair);
        Ok(json!({
            "ok": true, "meeting_id": id, "status": status, "message": message,
            "mode": "saved_meeting", "summary_stats": doc.summary_stats,
        }))
    }

    fn submit_report(&self) -> Reply {
        let store = self.meeting_store()?;
        let id = ow_meeting::intel::reports::submit_external(
            &store,
            text(self.args, "report_id"),
            text(self.args, "request_text"),
            text(self.args, "title"),
            text(self.args, "markdown"),
            (text(self.args, "status") == "failed").then(|| text(self.args, "message")),
        )
        .map_err(|err| refused(err.to_string()))?;
        let state = store.snapshot();
        let report = state.custom_reports.iter().find(|r| r.id == id);
        Ok(json!({
            "ok": true, "meeting_id": state.meeting_id, "report_id": id,
            "status": report.map(|r| &r.status), "title": report.map(|r| &r.title), "report": report
        }))
    }

    // ---- Walkthroughs

    fn list_walkthroughs(&self) -> Reply {
        let numbers = self.refs().all(RecordKind::Walkthrough)?;
        let q = text(self.args, "q").to_lowercase();
        let limit = number(self.args, "limit").unwrap_or(20) as usize;
        let all = self.ctrl.list_walkthroughs();
        let total = all.len();
        let found: Vec<Value> = all
            .into_iter()
            .map(|w| (numbers.get(&w.id).cloned().unwrap_or_default(), w))
            .filter(|(number, w)| {
                q.is_empty()
                    || number.to_lowercase() == q
                    || w.title.to_lowercase().contains(&q)
                    || self.ctrl.get_walkthrough_detail(&w.id).is_some_and(|d| {
                        d.shots
                            .iter()
                            .any(|s| s.narration.to_lowercase().contains(&q))
                    })
            })
            .take(limit)
            .map(|(number, w)| {
                json!({
                    "ref": number,
                    "id": w.id,
                    "title": w.title,
                    "started_at": w.created_at,
                    "duration_s": w.duration_sec,
                    "shots": w.shot_count,
                    "status": w.status,
                })
            })
            .collect();
        Ok(json!({ "walkthroughs": found, "total": total }))
    }

    fn get_walkthrough(&self) -> Reply {
        let id = self.record("walkthrough", text(self.args, "ref"))?;
        let detail = self
            .ctrl
            .get_walkthrough_detail(&id)
            .ok_or_else(|| missing("That walkthrough was not found."))?;
        let written_up = detail.writeup_versions.len() > 1;
        let spoken = flag(self.args, "spoken");
        let version = if spoken {
            detail.writeup_versions.first()
        } else {
            detail.writeup_versions.last()
        };
        let markdown = version.map_or(&detail.writeup_markdown, |v| &v.markdown);
        let folder = self.ctrl.walkthrough_folder(&id);
        let mut sections = Vec::new();
        let mut images = Vec::new();
        let mut total = 0;
        let mut truncated = false;
        let mut count = 0;
        for (idx, shot) in detail.shots.iter().enumerate() {
            let name = shot
                .image_path
                .as_deref()
                .filter(|_| shot.included)
                .and_then(|p| std::path::Path::new(p).file_name()?.to_str())
                .filter(|n| n.starts_with("shot-") && n.ends_with(".png"));
            sections.push(json!({
                "index":idx+1, "title":shot.title, "text":shot.narration, "shot":name,
                "kept_at_s":shot.timestamp_sec, "included":shot.included,
            }));
            let Some(name) = name else {
                continue;
            };
            count += 1;
            if !flag(self.args, "include_images") {
                continue;
            }
            let Ok(file) = ow_walkthrough::storage::local_file(&folder, name) else {
                continue;
            };
            let Ok(meta) = file.metadata() else {
                continue;
            };
            if images.len() >= MAX_BULK_IMAGES
                || meta.len() > MAX_IMAGE_FILE_BYTES
                || total + meta.len() as usize > MAX_IMAGE_BYTES
            {
                truncated = true;
                continue;
            }
            if let Ok(bytes) = std::fs::read(file)
                && bytes.len() == meta.len() as usize
                && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
            {
                total += bytes.len();
                images.push(json!({
                    "number":count, "shot":name, "mime_type":"image/png",
                    "size_bytes":bytes.len(), "data_base64":encode_base64(&bytes),
                }));
            }
        }
        if !detail.trailing_narration.is_empty() {
            sections.push(json!({"index":sections.len()+1, "text":detail.trailing_narration, "shot":null, "kept_at_s":null}));
        }
        let (number, reference) = self.ctrl.walkthrough_number(&id);
        let mut out = json!({
            "ref":reference, "number":number, "id":id, "title":detail.title, "started_at":detail.created_at,
            "duration_s":detail.duration_sec, "shots":count, "written_up":written_up,
            "showing_write_up":written_up && !spoken, "markdown":markdown, "sections":sections,
        });
        if flag(self.args, "include_images") {
            out["images"] = json!(images);
            if truncated {
                out["images_truncated"] = json!(true);
            }
        }
        Ok(out)
    }

    fn active_walkthrough(&self) -> Result<String, AppControlError> {
        self.ctrl
            .list_walkthroughs()
            .into_iter()
            .find(|w| matches!(w.status.as_str(), "capturing" | "paused"))
            .map(|w| w.id)
            .ok_or_else(|| refused("No walkthrough is being recorded."))
    }

    fn snap_mode(&self, mode: &str) -> Reply {
        let mode: ow_core::WalkthroughSnapMode = serde_json::from_value(json!(mode))
            .map_err(|_| refused("Use region, window, screen or delayed."))?;
        self.ctrl.commit_core_settings(|current| {
            let mut next = current.clone();
            next.walkthroughs.walkthrough_snap_mode = mode;
            Ok(next)
        })?;
        Ok(json!({ "snap_mode": mode }))
    }

    fn start_walkthrough(&self) -> Reply {
        let mode = text(self.args, "snap_mode");
        if !mode.is_empty() {
            self.snap_mode(mode)?;
        }
        let started = self.ctrl.start_walkthrough(String::new())?;
        self.ctrl.emit_ui_event(
            "window:control",
            json!({ "action": "show_walkthrough", "text": "", "tab": "" }),
        );
        Ok(json!({
            "started": true,
            "id": started.id,
            "ref": self.refs().get(RecordKind::Walkthrough, &started.id)?,
        }))
    }

    fn control_walkthrough(&self, tool: &str) -> Reply {
        let id = self.active_walkthrough()?;
        Ok(match tool {
            "finish_walkthrough" => {
                let ctrl = Arc::clone(self.ctrl);
                let walkthrough = id.clone();
                // Transcribing the narration can take a while.
                std::thread::spawn(move || {
                    if let Err(err) = ctrl.stop_walkthrough(&walkthrough) {
                        tracing::warn!("Could not finish the walkthrough: {err}");
                    }
                });
                json!({ "finishing": true, "id": id })
            }
            "cancel_walkthrough" => json!({ "canceled": self.ctrl.cancel_walkthrough(&id)? }),
            "set_walkthrough_paused" => {
                let paused = flag(self.args, "paused");
                self.ctrl.pause_walkthrough(&id, paused)?;
                json!({ "paused": paused, "id": id })
            }
            _ => {
                let detail = self.ctrl.capture_live_shot(&id, None)?;
                json!({ "captured": true, "shots": detail.shots.len(), "id": id })
            }
        })
    }

    fn edit_shots(&self) -> Reply {
        use ow_walkthrough::desktop::LiveBoardEdit;
        let id = self.active_walkthrough()?;
        let action = text(self.args, "action");
        let edit = if action == "undo" {
            LiveBoardEdit::Undo
        } else {
            let index = number(self.args, "number")
                .and_then(|n| n.checked_sub(1))
                .and_then(|i| usize::try_from(i).ok());
            let shot_id = self
                .ctrl
                .get_walkthrough_detail(&id)
                .and_then(|d| d.shots.get(index?).map(|s| s.id.clone()))
                .ok_or_else(|| missing("No screenshot has that number."))?;
            match (action, number(self.args, "step")) {
                ("remove", _) => LiveBoardEdit::Remove { shot_id },
                ("move", Some(-1)) => LiveBoardEdit::Up { shot_id },
                ("move", Some(1)) => LiveBoardEdit::Down { shot_id },
                _ => return Err(refused("Move a screenshot up or down one step.").into()),
            }
        };
        let updated = self.ctrl.edit_walkthrough_board(&id, edit)?;
        Ok(json!({ "id": id, "shots": updated.shots.len() }))
    }

    fn screenshot(&self) -> Reply {
        self.ctrl.take_screenshot()?;
        Ok(json!({ "started": true }))
    }

    fn write_up(&self) -> Reply {
        let id = self.record("walkthrough", text(self.args, "ref"))?;
        let wanted = text(self.args, "style");
        let all = self.walkthrough_styles();
        let style = if wanted.is_empty() {
            None
        } else {
            let found = all
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(wanted) || s.name.eq_ignore_ascii_case(wanted));
            Some(found.ok_or_else(|| {
                let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
                missing(format!(
                    "Unknown write-up style {wanted:?}. Available: {}.",
                    names.join(", ")
                ))
            })?)
        };
        let name = style.map_or("Default", |s| &s.name).to_owned();
        let instructions = style.map(|s| s.instructions.clone());
        let (ctrl, walkthrough, label) = (Arc::clone(self.ctrl), id.clone(), name.clone());
        std::thread::spawn(move || {
            if let Err(err) = ctrl.generate_walkthrough_writeup(&walkthrough, label, instructions) {
                tracing::warn!("A walkthrough write-up failed: {err}");
            }
        });
        Ok(json!({
            "started": true,
            "id": id,
            "ref": self.refs().get(RecordKind::Walkthrough, &id)?,
            "style": name,
        }))
    }
}

fn accepted(results: &[ow_meeting::state::OpResult]) -> Result<(), AppControlError> {
    match results.iter().find(|r| !r.ok) {
        Some(bad) => Err(refused(format!(
            "The meeting did not accept this: {}.",
            bad.reason.as_deref().unwrap_or("rejected")
        ))),
        None => Ok(()),
    }
}

/// Check a permission for a request that arrives outside the tool registry.
pub(crate) fn allow(
    settings: &ow_core::AppSettings,
    permission: Permission,
) -> Result<(), AppControlError> {
    require_permission(settings, permission).map_err(|err| AppControlError::PermissionDenied {
        permission: permission.public_name().to_owned(),
        message: err.to_string(),
    })
}
