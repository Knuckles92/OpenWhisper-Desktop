//! Explicit consent and policy gate for actions and voice routing
//! (`docs/port/differences.md` `a19-confirmed-actions` and `a19-explicit-routing`).

use std::sync::{Arc, Mutex};

use ow_core::EventAppInfo;

use crate::actions::catalog::{
    Action, ActionKind, agent_display_name, build_webhook_action_payload, expand_link_template,
    shape_agent_prompt,
};
use crate::actions::routing::RoutePlan;

/// Exact destination and payload material shown to the user before an action executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionDisclosure {
    pub action_id: String,
    pub action_name: String,
    pub kind: ActionKind,
    pub destination: String,
    pub material: String,
}

/// Decision returned by [`ActionConsentGate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentDecision {
    Approved,
    Declined(String),
}

/// Explicit consent & safety gate enforcing `a19-confirmed-actions` and `a19-explicit-routing`.
pub trait ActionConsentGate: Send + Sync {
    /// Confirm delivery of an action after displaying its destination and exact material.
    ///
    /// Note: `CopyOnly` actions keep text local on the clipboard and do not require disclosure approval.
    fn confirm_action(&self, disclosure: &ActionDisclosure) -> ConsentDecision;

    /// Desktop prompts can be dismissed by dropping this future when a job stops.
    fn confirm_action_async<'a>(
        &'a self,
        disclosure: &'a ActionDisclosure,
    ) -> crate::hooks::webhooks::BoxFuture<'a, ConsentDecision> {
        Box::pin(async move { self.confirm_action(disclosure) })
    }

    /// Confirm sending dictation text to a voice routing judge before invoking it.
    fn confirm_route_judgment(&self, destination: &str, plan: &RoutePlan) -> ConsentDecision;

    /// Whether plain dictations may be automatically routed without the Route by voice hotkey.
    /// Default is `false` (`a19-explicit-routing`).
    fn allow_auto_routing(&self) -> bool {
        false
    }

    /// Whether `"Send to my scripts"` (`ActionKind::Scripts`) broadcast delivery is permitted.
    /// Default is `false` (`a19-confirmed-actions`: listener count names no recipient).
    fn allow_scripts_broadcast(&self) -> bool {
        false
    }

    /// Whether program-initiated (`api`/`mcp`) action deliveries are permitted without interactive approval.
    /// Default is `false` (`a19-confirmed-actions`: only user-started jobs deliver by default).
    fn allow_program_initiated(&self) -> bool {
        false
    }
}

/// Build the exact disclosure shown to the user for `action`.
#[must_use]
pub fn build_action_disclosure(
    action: &Action,
    text: &str,
    selection: Option<&str>,
    job_id: &str,
    source: &str,
    app: Option<&EventAppInfo>,
) -> ActionDisclosure {
    let (destination, material) = match action.kind {
        ActionKind::CopyOnly => ("Clipboard".to_owned(), text.to_owned()),
        ActionKind::OpenUrl => {
            let tpl = action.param_str("template");
            let expanded = expand_link_template(&tpl, text).unwrap_or(tpl);
            (expanded.clone(), text.to_owned())
        }
        ActionKind::Webhook => {
            let url = action.param_str("url");
            let body = build_webhook_action_payload(action, text, job_id, source, app);
            let pretty = serde_json::to_string_pretty(&body).unwrap_or_else(|_| body.to_string());
            (url, pretty)
        }
        ActionKind::RunProgram => {
            let prog = action.param_str("program");
            let args = action.param_str_list("args");
            let dest = if args.is_empty() {
                prog
            } else {
                format!("{prog} {args:?}")
            };
            (dest, text.to_owned())
        }
        ActionKind::InstalledAgent => {
            let name = agent_display_name(&action.param_str("agent"));
            let agent = if action.param_str("mode") == "handoff" {
                let folder = if action.param_bool("new_folder") {
                    "new task folder".into()
                } else {
                    action.param_str("folder")
                };
                let surface = action.param_str("surface");
                let target = if folder.is_empty() {
                    String::new()
                } else {
                    format!(" in {folder}")
                };
                format!("{name} session ({surface}){target}")
            } else {
                let model = action.param_str("model");
                if model.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name} ({model})")
                }
            };
            let prompt = shape_agent_prompt(
                text,
                selection.filter(|_| action.param_bool("include_selection")),
            );
            (agent, prompt)
        }
        ActionKind::ClaudeChannel => ("Claude Code channel".to_owned(), text.to_owned()),
        ActionKind::Scripts => ("Listening scripts (event bus)".to_owned(), text.to_owned()),
    };

    ActionDisclosure {
        action_id: action.id.clone(),
        action_name: action.name.clone(),
        kind: action.kind,
        destination,
        material,
    }
}

/// Safe fail-closed default consent gate: approves `CopyOnly` (local clipboard),
/// declines all external/program/agent/script destinations and unconfirmed judgments.
#[derive(Debug, Default, Clone, Copy)]
pub struct FailClosedConsentGate;

impl ActionConsentGate for FailClosedConsentGate {
    fn confirm_action(&self, disclosure: &ActionDisclosure) -> ConsentDecision {
        if disclosure.kind == ActionKind::CopyOnly {
            ConsentDecision::Approved
        } else {
            ConsentDecision::Declined("Action canceled.".to_owned())
        }
    }

    fn confirm_route_judgment(&self, _destination: &str, _plan: &RoutePlan) -> ConsentDecision {
        ConsentDecision::Declined("Routing canceled.".to_owned())
    }
}

/// Permissive consent gate for explicitly opted-in automation sessions and tests.
#[derive(Debug, Clone, Copy)]
pub struct AlwaysConfirmGate {
    pub allow_auto_routing: bool,
    pub allow_scripts: bool,
    pub allow_program_initiated: bool,
}

impl Default for AlwaysConfirmGate {
    fn default() -> Self {
        Self {
            allow_auto_routing: true,
            allow_scripts: true,
            allow_program_initiated: true,
        }
    }
}

impl ActionConsentGate for AlwaysConfirmGate {
    fn confirm_action(&self, _disclosure: &ActionDisclosure) -> ConsentDecision {
        ConsentDecision::Approved
    }

    fn confirm_route_judgment(&self, _destination: &str, _plan: &RoutePlan) -> ConsentDecision {
        ConsentDecision::Approved
    }

    fn allow_auto_routing(&self) -> bool {
        self.allow_auto_routing
    }

    fn allow_scripts_broadcast(&self) -> bool {
        self.allow_scripts
    }

    fn allow_program_initiated(&self) -> bool {
        self.allow_program_initiated
    }
}

/// Recording consent gate for unit tests verifying disclosures and approval/decline branches.
#[derive(Clone)]
pub struct ScriptedConsentGate {
    approve_actions: Arc<Mutex<bool>>,
    approve_routes: Arc<Mutex<bool>>,
    allow_auto: bool,
    allow_scripts: bool,
    allow_program: bool,
    disclosures: Arc<Mutex<Vec<ActionDisclosure>>>,
    route_prompts: Arc<Mutex<Vec<String>>>,
}

impl ScriptedConsentGate {
    #[must_use]
    pub fn new(approve_actions: bool, approve_routes: bool) -> Self {
        Self {
            approve_actions: Arc::new(Mutex::new(approve_actions)),
            approve_routes: Arc::new(Mutex::new(approve_routes)),
            allow_auto: false,
            allow_scripts: false,
            allow_program: false,
            disclosures: Arc::new(Mutex::new(Vec::new())),
            route_prompts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[must_use]
    pub fn with_auto_routing(mut self, allow: bool) -> Self {
        self.allow_auto = allow;
        self
    }

    #[must_use]
    pub fn with_scripts_broadcast(mut self, allow: bool) -> Self {
        self.allow_scripts = allow;
        self
    }

    #[must_use]
    pub fn with_program_initiated(mut self, allow: bool) -> Self {
        self.allow_program = allow;
        self
    }

    #[must_use]
    pub fn recorded_disclosures(&self) -> Vec<ActionDisclosure> {
        self.disclosures.lock().expect("disclosures lock").clone()
    }

    #[must_use]
    pub fn recorded_route_destinations(&self) -> Vec<String> {
        self.route_prompts
            .lock()
            .expect("route prompts lock")
            .clone()
    }
}

impl ActionConsentGate for ScriptedConsentGate {
    fn confirm_action(&self, disclosure: &ActionDisclosure) -> ConsentDecision {
        self.disclosures
            .lock()
            .expect("disclosures lock")
            .push(disclosure.clone());
        if disclosure.kind == ActionKind::CopyOnly
            || *self.approve_actions.lock().expect("approve_actions lock")
        {
            ConsentDecision::Approved
        } else {
            ConsentDecision::Declined("Action canceled.".to_owned())
        }
    }

    fn confirm_route_judgment(&self, destination: &str, _plan: &RoutePlan) -> ConsentDecision {
        self.route_prompts
            .lock()
            .expect("route prompts lock")
            .push(destination.to_owned());
        if *self.approve_routes.lock().expect("approve_routes lock") {
            ConsentDecision::Approved
        } else {
            ConsentDecision::Declined("Routing canceled.".to_owned())
        }
    }

    fn allow_auto_routing(&self) -> bool {
        self.allow_auto
    }

    fn allow_scripts_broadcast(&self) -> bool {
        self.allow_scripts
    }

    fn allow_program_initiated(&self) -> bool {
        self.allow_program
    }
}
