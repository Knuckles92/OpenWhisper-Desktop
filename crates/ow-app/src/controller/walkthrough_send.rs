//! Walkthrough Review and Library share one local handoff path.
use super::*;
use ow_automation::actions::{
    t3_code,
    walkthrough::{Destination, SendOptions, recent_folders},
};

impl AppController {
    pub fn copy_ready_reference(&self, id: &str, version: u32) -> ControllerResult<()> {
        let reference = self
            .walkthrough_ready()
            .filter(|card| card.id == id && card.version == version && !card.paste_pending)
            .and_then(|card| card.reference)
            .ok_or_else(|| {
                ControllerError::NotFound("Walkthrough reference unavailable.".into())
            })?;
        self.clipboard
            .write_text(&reference)
            .map_err(|err| ControllerError::InvalidInput(err.to_string()))
    }

    pub async fn walkthrough_send_options(&self) -> ControllerResult<SendOptions> {
        let saved = self
            .core_settings_snapshot()
            .walkthroughs
            .walkthrough_send_folders;
        let (agents, t3) = tokio::task::spawn_blocking(|| {
            let agents = ow_ai::agents::AGENT_SPECS
                .iter()
                .filter(|spec| crate::adapters::agent_is_on_path(spec))
                .map(|spec| spec.id.to_owned())
                .collect();
            (agents, t3_code::installed())
        })
        .await
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))?;
        let projects = if t3 {
            t3_code::projects().await
        } else {
            Vec::new()
        };
        Ok(SendOptions {
            agents,
            t3,
            recent_folders: recent_folders(&saved, &projects),
            projects,
        })
    }

    pub async fn send_walkthrough_to_agent(
        self: &Arc<Self>,
        id: String,
        version: u32,
        destination: Destination,
    ) -> ControllerResult<String> {
        let ctrl = self.clone();
        let (message, destination) = tokio::task::spawn_blocking(move || {
            destination
                .validate()
                .map_err(ControllerError::InvalidInput)?;
            let result = ctrl.walkthrough_for_copy(&id, Some(version))?;
            if destination.remember
                && let Err(err) = ctrl.commit_core_settings(|current| {
                    let mut next = current.clone();
                    let folders = &mut next.walkthroughs.walkthrough_send_folders;
                    if let Some(saved) = destination.remember_in(folders) {
                        *folders = saved;
                    }
                    Ok(next)
                })
            {
                tracing::warn!("Unable to remember the walkthrough folder: {err}");
            }
            Ok::<_, ControllerError>((result.agent_message(), destination))
        })
        .await
        .map_err(|err| ControllerError::InvalidInput(err.to_string()))??;
        self.action_runtime
            .send_walkthrough(&destination, &message)
            .await
            .map_err(ControllerError::InvalidInput)
    }
}
