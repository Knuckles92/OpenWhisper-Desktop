//! OpenWhisper API & MCP permission switches (`services/automation/permissions.py`).
//!
//! Checked on every live API and MCP request against current `AppSettings`.

use std::collections::BTreeMap;

use ow_core::AppSettings;
use serde::{Deserialize, Serialize};

use crate::error::{AutomationError, AutomationResult};

/// Fine-grained OpenWhisper API & MCP permissions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    LiveEvents,
    RunActions,
    ControlRecording,
    TextFilters,
    AgentPrompts,
    ControlMeetings,
    MeetingIntelligence,
    ReadWalkthroughs,
    ControlWalkthroughs,
    ManagePersonalization,
    ManageCleanupRules,
    ControlApp,
}

impl Permission {
    /// All defined permissions in canonical OpenWhisper order.
    pub const ALL: &'static [Self] = &[
        Self::LiveEvents,
        Self::RunActions,
        Self::ControlRecording,
        Self::TextFilters,
        Self::AgentPrompts,
        Self::ControlMeetings,
        Self::MeetingIntelligence,
        Self::ReadWalkthroughs,
        Self::ControlWalkthroughs,
        Self::ManagePersonalization,
        Self::ManageCleanupRules,
        Self::ControlApp,
    ];

    /// Settings JSON key name (`api_*`).
    #[must_use]
    pub const fn settings_key(self) -> &'static str {
        match self {
            Self::LiveEvents => "api_live_events",
            Self::RunActions => "api_run_actions",
            Self::ControlRecording => "api_control_recording",
            Self::TextFilters => "api_text_filters",
            Self::AgentPrompts => "api_agent_prompts",
            Self::ControlMeetings => "api_control_meetings",
            Self::MeetingIntelligence => "api_meeting_intelligence",
            Self::ReadWalkthroughs => "api_read_walkthroughs",
            Self::ControlWalkthroughs => "api_control_walkthroughs",
            Self::ManagePersonalization => "api_manage_personalization",
            Self::ManageCleanupRules => "api_manage_cleanup_rules",
            Self::ControlApp => "api_control_app",
        }
    }

    /// Short public permission name used in API and MCP responses.
    #[must_use]
    pub const fn public_name(self) -> &'static str {
        match self {
            Self::LiveEvents => "live_events",
            Self::RunActions => "run_actions",
            Self::ControlRecording => "control_recording",
            Self::TextFilters => "text_filters",
            Self::AgentPrompts => "agent_prompts",
            Self::ControlMeetings => "control_meetings",
            Self::MeetingIntelligence => "meeting_intelligence",
            Self::ReadWalkthroughs => "read_walkthroughs",
            Self::ControlWalkthroughs => "control_walkthroughs",
            Self::ManagePersonalization => "manage_personalization",
            Self::ManageCleanupRules => "manage_cleanup_rules",
            Self::ControlApp => "control_app",
        }
    }

    /// Look up a permission by either its settings key or short public name.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|p| p.settings_key() == key || p.public_name() == key)
    }

    /// Default value when unset in settings.
    #[must_use]
    pub const fn default_granted(self) -> bool {
        matches!(self, Self::LiveEvents)
    }

    /// Exact OpenWhisper user-facing refusal message.
    #[must_use]
    pub const fn denied_message(self) -> &'static str {
        match self {
            Self::LiveEvents => "Allow live events in RustyWhisper Settings > API & MCP.",
            Self::RunActions => "Allow running actions in RustyWhisper Settings > API & MCP.",
            Self::ControlRecording => {
                "Allow starting recordings in RustyWhisper Settings > API & MCP."
            }
            Self::TextFilters => {
                "Allow changing dictated text in RustyWhisper Settings > API & MCP."
            }
            Self::AgentPrompts => {
                "Allow sending words to your coding agents in RustyWhisper Settings > API & MCP."
            }
            Self::ControlMeetings => {
                "Allow controlling Meeting Mode in RustyWhisper Settings > API & MCP."
            }
            Self::MeetingIntelligence => {
                "Allow acting as Meeting Intelligence in RustyWhisper Settings > API & MCP."
            }
            Self::ReadWalkthroughs => {
                "Allow reading saved walkthroughs in RustyWhisper Settings > API & MCP."
            }
            Self::ControlWalkthroughs => {
                "Allow controlling walkthroughs and screenshots in RustyWhisper Settings > API & MCP."
            }
            Self::ManagePersonalization => {
                "Allow managing dictionary, snippets and styles in RustyWhisper Settings > API & MCP."
            }
            Self::ManageCleanupRules => {
                "Allow managing learned cleanup rules in RustyWhisper Settings > API & MCP."
            }
            Self::ControlApp => {
                "Allow controlling models, devices, files and app windows in RustyWhisper Settings > API & MCP."
            }
        }
    }
}

/// Returns whether `permission` is currently granted in `settings`.
#[must_use]
pub fn is_granted(settings: &AppSettings, permission: Permission) -> bool {
    match permission {
        Permission::LiveEvents => settings.automation.api_live_events,
        Permission::RunActions => settings.automation.api_run_actions,
        Permission::ControlRecording => settings.automation.api_control_recording,
        Permission::TextFilters => settings.automation.api_text_filters,
        Permission::AgentPrompts => settings.automation.api_agent_prompts,
        Permission::ManagePersonalization => settings.automation.api_manage_personalization,
        Permission::ControlMeetings => settings.automation.api_control_meetings,
        Permission::MeetingIntelligence => settings.automation.api_meeting_intelligence,
        Permission::ReadWalkthroughs => settings.automation.api_read_walkthroughs,
        Permission::ControlWalkthroughs => settings.automation.api_control_walkthroughs,
        Permission::ManageCleanupRules => settings.automation.api_manage_cleanup_rules,
        Permission::ControlApp => settings.automation.api_control_app,
    }
}

/// Enforce `permission`, returning `AutomationError::PermissionDenied` if disabled.
pub fn require_permission(settings: &AppSettings, permission: Permission) -> AutomationResult<()> {
    if is_granted(settings, permission) {
        Ok(())
    } else {
        Err(AutomationError::PermissionDenied {
            permission: permission.settings_key().to_owned(),
            message: permission.denied_message().to_owned(),
        })
    }
}

/// Map of public permission names to their current boolean state.
#[must_use]
pub fn describe_permissions(settings: &AppSettings) -> BTreeMap<String, bool> {
    Permission::ALL
        .iter()
        .map(|&perm| (perm.public_name().to_owned(), is_granted(settings, perm)))
        .collect()
}
