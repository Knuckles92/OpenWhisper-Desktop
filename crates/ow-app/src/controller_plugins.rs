//! Plugins (Settings > Plugins): adding, reviewing and turning them on.
//!
//! Only the desktop window can do this. Programs and assistants have no way to add or approve
//! one, and none of these settings can be changed by name.

use std::collections::BTreeMap;
use std::time::Duration;

use ow_automation::error::AutomationError;
use ow_automation::hooks::webhooks::HttpRequest;
use ow_automation::plugins::{
    MAX_PLUGIN_BYTES, MAX_PLUGINS, Plugin, PluginOption, PluginRun, github_file, installed, parse,
    plugins_paused, saved,
};
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::controller::{AppController, ControllerError, ControllerResult};

/// Mirrors `InstalledPlugin` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct InstalledPlugin {
    #[serde(flatten)]
    pub plugin: Plugin,
    /// Its latest calls since the app started, newest first.
    pub runs: Vec<PluginRun>,
}

/// Mirrors `PluginsState` in `ui/src/lib/ipc.ts`.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct PluginsState {
    pub plugins: Vec<InstalledPlugin>,
    /// Paused for this launch by `OPENWHISPER_DISABLE_PLUGINS`.
    pub paused: bool,
}

/// What to do to an installed plugin. Mirrors `PluginChange`.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum PluginChange {
    TurnOn,
    TurnOff,
    Options {
        options: BTreeMap<String, PluginOption>,
    },
    Remove,
}

fn refused(err: AutomationError) -> ControllerError {
    ControllerError::InvalidInput(err.to_string())
}

impl AppController {
    #[must_use]
    pub fn plugins_state(&self) -> PluginsState {
        let engines = self.hook_engines();
        PluginsState {
            plugins: installed(&self.core_settings_snapshot())
                .into_iter()
                .map(|plugin| InstalledPlugin {
                    runs: engines.plugins.recent(&plugin),
                    plugin,
                })
                .collect(),
            paused: plugins_paused(),
        }
    }

    /// Add a plugin from a file's contents. It stays off until the user turns it on.
    pub async fn add_plugin(&self, source: &str) -> ControllerResult<PluginsState> {
        self.install(parse(source.as_bytes(), "Local file").map_err(refused)?)
            .await
    }

    /// Download a plugin from GitHub once. It stays off until the user turns it on.
    pub async fn add_plugin_from_github(&self, link: &str) -> ControllerResult<PluginsState> {
        let file = github_file(link).map_err(refused)?;
        let engines = self.hook_engines();
        let reply = engines
            .transport
            .send(HttpRequest {
                method: "GET".to_owned(),
                url: file,
                headers: BTreeMap::new(),
                body: Vec::new(),
                timeout: Duration::from_secs(15),
                follow_redirects: false,
                bypass_proxy: false,
                max_response_bytes: MAX_PLUGIN_BYTES + 1,
            })
            .await
            .map_err(|_| {
                ControllerError::InvalidInput(
                    "Couldn't reach GitHub. Check the connection or choose a local file."
                        .to_owned(),
                )
            })?;
        if reply.status != 200 {
            return Err(ControllerError::InvalidInput(format!(
                "GitHub returned HTTP {}. Check the public plugin URL.",
                reply.status
            )));
        }
        self.install(parse(&reply.body, link.trim()).map_err(refused)?)
            .await
    }

    async fn install(&self, plugin: Plugin) -> ControllerResult<PluginsState> {
        // Said before the check too, so a full list doesn't wait for it.
        let fits = |all: &[Plugin]| {
            if all.iter().any(|p| p.id == plugin.id) {
                return Err(ControllerError::InvalidInput(
                    "This plugin ID is already installed. Remove the old copy first.".to_owned(),
                ));
            }
            if all.len() >= MAX_PLUGINS {
                return Err(ControllerError::InvalidInput(format!(
                    "Remove a plugin first. You can install up to {MAX_PLUGINS}."
                )));
            }
            Ok(())
        };
        fits(&installed(&self.core_settings_snapshot()))?;
        self.hook_engines()
            .plugins
            .check(&plugin)
            .await
            .map_err(refused)?;
        self.edit_plugins(|all| {
            fits(all)?;
            all.push(plugin.clone());
            Ok(())
        })?;
        info!("Plugin {} installed, off", plugin.label());
        Ok(self.plugins_state())
    }

    /// Change the copy of a plugin the user was looking at. `digest` names that copy, so one
    /// replaced meanwhile is never turned on by mistake.
    pub fn change_plugin(
        &self,
        id: &str,
        digest: &str,
        change: PluginChange,
    ) -> ControllerResult<PluginsState> {
        self.edit_plugins(|all| {
            let at = all
                .iter()
                .position(|p| p.id == id && p.digest == digest)
                .ok_or_else(|| {
                    ControllerError::NotFound(
                        "This plugin changed. Review the current copy and try again.".to_owned(),
                    )
                })?;
            let label = all[at].label();
            match change {
                PluginChange::TurnOn => {
                    all[at].enabled = true;
                    info!("Plugin {label} turned on");
                }
                PluginChange::TurnOff => {
                    all[at].enabled = false;
                    info!("Plugin {label} turned off");
                }
                PluginChange::Options { options } => {
                    all[at] = all[at].clone().with_options(options).map_err(refused)?;
                }
                PluginChange::Remove => {
                    all.remove(at);
                    info!("Plugin {label} removed");
                }
            }
            Ok(())
        })?;
        Ok(self.plugins_state())
    }

    /// Turn every plugin off. Each needs the user's approval again.
    pub fn disable_plugins(&self) -> ControllerResult<PluginsState> {
        self.edit_plugins(|all| {
            for plugin in all {
                plugin.enabled = false;
            }
            Ok(())
        })?;
        info!("All plugins turned off");
        Ok(self.plugins_state())
    }

    fn edit_plugins(
        &self,
        edit: impl FnOnce(&mut Vec<Plugin>) -> ControllerResult<()>,
    ) -> ControllerResult<()> {
        self.commit_core_settings(|now| {
            let mut plugins = installed(now);
            edit(&mut plugins)?;
            let mut next = now.clone();
            next.automation.automation_plugins = saved(&plugins);
            Ok(next)
        })?;
        self.hook_engines().plugins.plugins_changed();
        Ok(())
    }
}
