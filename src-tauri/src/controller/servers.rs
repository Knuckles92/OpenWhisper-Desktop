//! Local servers, consent answers and the meeting dashboard.

use super::*;

impl AppController {
    #[must_use]
    pub fn respond_consent(&self, request_id: &str, approved: bool) -> RespondConsentResult {
        let ok = self.desktop_consent_gate.respond(request_id, approved);
        RespondConsentResult { ok }
    }

    #[must_use]
    pub fn get_server_statuses(&self) -> ServerStatuses {
        let settings = self.core_settings_snapshot();
        self.servers.statuses(&settings)
    }

    pub fn mcp_connections(&self) -> Result<ow_automation::mcp::setup::McpConnections, String> {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        let profile =
            std::env::var_os("OPENWHISPER_DATA_DIR").map(|_| self.paths.data_dir.as_path());
        Ok(ow_automation::mcp::setup::McpConnections::current(
            self.event_bus(),
            &self.hook_engines().mcp_events,
            &executable,
            profile,
        ))
    }

    pub fn clear_mcp_subscriptions(&self) -> Result<usize, String> {
        self.hook_engines()
            .mcp_events
            .try_clear_subscriptions()
            .map_err(|e| e.to_string())
    }

    pub(crate) fn copy_reviewed_log(&self, bytes: &[u8]) -> Result<(), String> {
        self.clipboard
            .write_text(&String::from_utf8_lossy(bytes))
            .map_err(|e| e.to_string())
    }

    pub fn copy_mcp_setup(
        &self,
        kind: ow_automation::mcp::setup::McpSetupKind,
        expected_url: &str,
    ) -> Result<(), String> {
        self.servers
            .copy_mcp_setup(kind, expected_url, self.clipboard.as_ref())
    }

    pub async fn configure_meeting_agent(
        self: &Arc<Self>,
        action: ow_automation::mcp::setup::MeetingAgentAction,
    ) -> Result<ow_automation::mcp::setup::MeetingAgentAccess, String> {
        self.servers
            .configure_meeting_agent(self, action, self.clipboard.as_ref())
            .await
    }

    pub async fn set_server_enabled(
        self: &Arc<Self>,
        server: &str,
        enabled: bool,
    ) -> ControllerResult<SetServerEnabledResult> {
        self.servers
            .set_server_enabled(self, server, enabled)
            .await
            .map_err(ControllerError::InvalidInput)
    }

    pub async fn open_meeting_dashboard(
        self: &Arc<Self>,
        meeting_id: &str,
    ) -> ControllerResult<MeetingDashboardLinks> {
        let mut links = self
            .servers
            .ensure_meeting_dashboard(self)
            .await
            .map_err(ControllerError::InvalidInput)?;
        let trimmed = meeting_id.trim();
        if !trimmed.is_empty()
            && trimmed != "live"
            && self.meetings.engine.active_meeting_id().as_deref() != Some(trimmed)
        {
            let append_query = |url: &str| -> String {
                let Ok(mut url) = tauri::Url::parse(url) else {
                    return String::new();
                };
                url.query_pairs_mut().append_pair("history", trimmed);
                url.into()
            };
            links.host_url = append_query(&links.host_url);
            links.guest_url = append_query(&links.guest_url);
        }
        Ok(links)
    }
}
