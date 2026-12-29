//! Project selection and explicit handoff of an already rendered walkthrough.

use super::{
    Action, ActionKind, ActionShaping, AgentDispatcher, INSTALLED_AGENTS, agent_display_name,
    t3_code,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;

const RECENT_FOLDERS: usize = 6;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Destination {
    pub target: String,
    pub folder: String,
    #[serde(default)]
    pub thread_id: String,
    #[serde(default)]
    pub thread_title: String,
    #[serde(default)]
    pub remember: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SendOptions {
    pub agents: Vec<String>,
    pub t3: bool,
    pub projects: Vec<t3_code::Project>,
    pub recent_folders: Vec<String>,
}

fn folder_key(folder: &str) -> String {
    let path: std::path::PathBuf = Path::new(folder).components().collect();
    let name = path.to_string_lossy();
    if cfg!(windows) {
        name.to_lowercase()
    } else {
        name.into_owned()
    }
}

fn usable(folder: &str) -> bool {
    let path = Path::new(folder);
    path.is_absolute() && path.is_dir()
}

/// Keep the order chosen by the user. Projects already offered by T3 appear only once.
#[must_use]
pub fn recent_folders(saved: &[String], projects: &[t3_code::Project]) -> Vec<String> {
    let mut seen: std::collections::HashSet<_> =
        projects.iter().map(|p| folder_key(&p.folder)).collect();
    saved
        .iter()
        .filter(|p| usable(p) && seen.insert(folder_key(p)))
        .take(RECENT_FOLDERS)
        .cloned()
        .collect()
}

impl Destination {
    pub fn validate(&self) -> Result<(), String> {
        if self.target == "t3" {
            if self.remember || (!self.thread_id.is_empty() && !t3_code::valid_id(&self.thread_id))
            {
                return Err("Choose an open T3 Code thread or a project.".into());
            }
        } else if !INSTALLED_AGENTS.contains(&self.target.as_str())
            || !self.thread_id.is_empty()
            || !self.thread_title.is_empty()
        {
            return Err("Choose an installed coding agent.".into());
        }
        if !usable(&self.folder) {
            return Err("That project folder doesn't exist anymore. Choose another.".into());
        }
        Ok(())
    }

    /// Only a folder picked explicitly for an installed agent enters history.
    #[must_use]
    pub fn remember_in(&self, saved: &[String]) -> Option<Vec<String>> {
        if !self.remember || self.target == "t3" {
            return None;
        }
        let mut candidates = Vec::with_capacity(saved.len() + 1);
        candidates.push(self.folder.clone());
        candidates.extend_from_slice(saved);
        Some(recent_folders(&candidates, &[]))
    }

    fn handoff(&self) -> Action {
        Action {
            id: "walkthrough_send".into(),
            name: "Send walkthrough".into(),
            kind: ActionKind::InstalledAgent,
            params: [
                ("agent".into(), json!(self.target)),
                ("mode".into(), json!("handoff")),
                ("folder".into(), json!(self.folder)),
            ]
            .into(),
            hotkey: String::new(),
            shaping: ActionShaping::Raw,
            spoken_names: Vec::new(),
            description: String::new(),
            enabled: true,
        }
    }

    pub(super) async fn send(
        &self,
        agents: &dyn AgentDispatcher,
        message: &str,
    ) -> Result<String, String> {
        self.validate()?;
        if self.target == "t3" {
            let project = Path::new(&self.folder)
                .file_name()
                .and_then(|p| p.to_str())
                .unwrap_or(&self.folder);
            if self.thread_id.is_empty() {
                t3_code::start(&self.folder, message).await?;
                return Ok(format!("Started a new thread in {project} in T3 Code."));
            }
            t3_code::send(&self.folder, &self.thread_id, message).await?;
            let thread = if self.thread_title.is_empty() {
                format!("a thread in {project}")
            } else {
                format!("“{}”", self.thread_title)
            };
            return Ok(format!("Sent to {thread} in T3 Code."));
        }

        let result = agents.dispatch(&self.handoff(), message, None).await;
        if !result.ok {
            return Err(result.message);
        }
        Ok(format!("Sent to {}.", agent_display_name(&self.target)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::FakeAgentDispatcher;

    fn destination(folder: &Path) -> Destination {
        Destination {
            target: "codex".into(),
            folder: folder.to_string_lossy().into_owned(),
            thread_id: String::new(),
            thread_title: String::new(),
            remember: true,
        }
    }

    #[test]
    fn send_folders_prioritize_latest_pick_and_omit_missing_folders_and_t3_duplicates() {
        let root = tempfile::tempdir().unwrap();
        let mut saved = Vec::new();
        for n in 0..8 {
            let path = root.path().join(format!("project {n}"));
            std::fs::create_dir(&path).unwrap();
            saved = destination(&path).remember_in(&saved).unwrap();
        }
        assert_eq!(saved.len(), 6);
        let mut chosen = destination(&root.path().join("project 4"));
        let result = chosen.remember_in(&saved).unwrap();
        assert_eq!(
            result,
            [
                saved[3].clone(),
                saved[0].clone(),
                saved[1].clone(),
                saved[2].clone(),
                saved[4].clone(),
                saved[5].clone()
            ]
        );
        chosen.remember = false;
        assert!(chosen.remember_in(&saved).is_none());
        std::fs::remove_dir(&result[2]).unwrap();
        let projects = [t3_code::Project {
            id: "p".into(),
            title: "Four".into(),
            folder: format!("{}/", result[0]),
        }];
        let folders = recent_folders(&result, &projects);
        assert_eq!(folders.len(), 4);
        assert_eq!(folders[0], result[1]);
    }

    #[tokio::test]
    async fn selected_agent_receives_the_exact_message_without_routing_or_shaping() {
        let root = tempfile::tempdir().unwrap();
        let mut dest = destination(root.path());
        let fake = FakeAgentDispatcher::new();
        let message = "Line one\n\n![shot](C:/my guide/shot-1.png)";
        assert_eq!(dest.handoff().param_str("folder"), dest.folder);
        assert_eq!(dest.handoff().param_str("mode"), "handoff");
        assert_eq!(dest.handoff().param_str("agent"), "codex");
        assert_eq!(dest.send(&fake, message).await.unwrap(), "Sent to Codex.");
        dest.target = "remote_host".into();
        assert!(dest.send(&fake, message).await.is_err());
        dest.target = "t3".into();
        dest.remember = false;
        dest.thread_id = "--help".into();
        assert!(dest.send(&fake, message).await.is_err());
        dest.thread_id = "thread-1".into();
        assert!(dest.validate().is_ok());
        dest.folder = ".".into();
        assert!(dest.validate().is_err());
        assert_eq!(
            fake.recorded_prompts(),
            [("walkthrough_send".to_owned(), message.to_owned())]
        );
    }
}
