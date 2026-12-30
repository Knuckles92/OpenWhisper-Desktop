//! One independently closable Stats window, including navigation back
//! to the main window without giving it ownership of a recording.

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::windows::{MAIN_WINDOW_LABEL, show_main_window};

const LABEL: &str = "stats";

#[tauri::command]
pub(crate) async fn open_stats_window(window: WebviewWindow, host: bool) -> Result<(), String> {
    open(window, host).await
}

// The tests call this with Tauri's mock runtime.
async fn open<R: Runtime>(window: WebviewWindow<R>, host: bool) -> Result<(), String> {
    if window.label() != MAIN_WINDOW_LABEL {
        return Err("Only the main window can open Stats.".into());
    }
    // A double-click, a tray action and a menu item can arrive together.
    static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _opening = OPENING.lock().await;
    let app = window.app_handle();
    if let Some(stats) = app.get_webview_window(LABEL) {
        stats.unminimize().map_err(|e| e.to_string())?;
        stats.show().map_err(|e| e.to_string())?;
        stats.set_focus().map_err(|e| e.to_string())?;
        return app
            .emit_to(LABEL, "stats:reopen", host)
            .map_err(|e| e.to_string());
    }
    let route = if host {
        "index.html?window=stats&scope=host"
    } else {
        "index.html?window=stats"
    };
    let scale = crate::windows::text_scale(app);
    WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App(route.into()))
        .title("Stats")
        .inner_size(780. * scale, 760. * scale)
        .min_inner_size(360. * scale, 360. * scale)
        .decorations(true)
        .resizable(true)
        .center()
        .focused(true)
        .build()
        .map(|_| ())
        .map_err(|e| format!("Could not open Stats. {e}"))
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub(crate) enum StatsDestination {
    Meeting,
    QuickRecord,
    Walkthrough,
    Actions,
    Commands,
    Snippets,
    Dictionary,
    HostDashboard,
    HostMode,
    RemoteEngine,
    ToggleHostMode,
}

#[tauri::command]
pub(crate) fn navigate_from_stats(
    window: WebviewWindow,
    destination: StatsDestination,
) -> Result<(), String> {
    if window.label() != LABEL {
        return Err("Only Stats can request this navigation.".into());
    }
    let app = window.app_handle();
    if destination != StatsDestination::ToggleHostMode && !show_main_window(app) {
        return Err("The main window is unavailable.".into());
    }
    app.emit_to(MAIN_WINDOW_LABEL, "stats:feature", destination)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::test::{mock_builder, mock_context, noop_assets};

    #[tokio::test]
    async fn repeated_requests_raise_one_window_and_reject_secondary_callers() {
        let app = mock_builder().build(mock_context(noop_assets())).unwrap();
        let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW_LABEL, WebviewUrl::default())
            .build()
            .unwrap();
        open(main.clone(), false).await.unwrap();
        let stats = app.get_webview_window(LABEL).unwrap();
        assert!(open(stats, true).await.is_err());
        open(main, true).await.unwrap();
        assert_eq!(app.webview_windows().len(), 2);
        assert_eq!(
            serde_json::to_value(StatsDestination::QuickRecord).unwrap(),
            "quick_record"
        );
        assert!(serde_json::from_str::<StatsDestination>(r#""quit""#).is_err());
    }
}
