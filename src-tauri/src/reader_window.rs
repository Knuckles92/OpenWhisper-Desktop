//! Non-modal transcript readers. Only the creating main window supplies a
//! document. A reader can retrieve only its own snapshot, including on reload.
use std::collections::HashMap;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{Manager, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use uuid::Uuid;

use crate::windows::MAIN_WINDOW_LABEL;

const READER_URL: &str = "index.html?window=reader";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
struct ReaderPage {
    id: String,
    label: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tooltip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_text: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub(crate) struct ReaderDocument {
    title: String,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ref_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    transcription_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pages: Option<Vec<ReaderPage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    meeting_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    page_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    raw: Option<bool>,
}

impl ReaderDocument {
    fn window_title(&self) -> String {
        let kind = if self.meeting_id.is_some() {
            "Meeting"
        } else {
            "Transcript"
        };
        let title = self
            .title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .replace('\0', "");
        if title.is_empty() {
            kind.into()
        } else {
            format!("{kind} — {title}")
        }
    }
}

#[derive(Default)]
pub(crate) struct ReaderWindows(Mutex<HashMap<String, ReaderDocument>>);

impl ReaderWindows {
    fn open(
        &self,
        caller: &str,
        document: ReaderDocument,
        build: impl FnOnce(&str, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        if caller != MAIN_WINDOW_LABEL {
            return Err("Only the main window can open a reader.".into());
        }
        let label = format!("reader-{}", Uuid::new_v4());
        let title = document.window_title();
        // The page can invoke its initial read before build returns. Publish
        // first and never hold the lock while the native event loop runs.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(label.clone(), document);
        let result = build(&label, &title);
        if result.is_err() {
            self.forget(&label);
        }
        result
    }

    fn read(&self, caller: &str) -> Result<ReaderDocument, String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(caller)
            .cloned()
            .ok_or_else(|| "This reader is no longer available.".into())
    }

    fn forget(&self, label: &str) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(label);
    }
}

/// Reader windows have their own lifecycle. A cancelled close keeps the
/// snapshot available. Only destruction of this particular reader releases it.
pub(crate) fn handle_window_event<R: Runtime>(
    app: &tauri::AppHandle<R>,
    label: &str,
    event: &tauri::WindowEvent,
) -> bool {
    if !label.starts_with("reader-") {
        return false;
    }
    if matches!(event, tauri::WindowEvent::Destroyed) {
        app.state::<ReaderWindows>().forget(label);
    }
    true
}

// Creating another WebView2 window from a synchronous command can deadlock
// the UI thread on Windows. Keep creation on Tauri's async command path.
#[tauri::command]
pub(crate) async fn open_reader_window(
    window: WebviewWindow,
    document: ReaderDocument,
) -> Result<(), String> {
    open(&window, document)
}

#[tauri::command]
pub(crate) fn read_reader_window(window: WebviewWindow) -> Result<ReaderDocument, String> {
    read(&window)
}

// The tests call these with Tauri's mock runtime.
fn open<R: Runtime>(window: &WebviewWindow<R>, document: ReaderDocument) -> Result<(), String> {
    let app = window.app_handle();
    app.state::<ReaderWindows>()
        .open(window.label(), document, |label, title| {
            let scale = crate::windows::text_scale(app);
            WebviewWindowBuilder::new(app, label, WebviewUrl::App(READER_URL.into()))
                .title(title)
                .inner_size(940.0 * scale, 760.0 * scale)
                .min_inner_size(560.0 * scale, 440.0 * scale)
                .decorations(true)
                .resizable(true)
                .maximizable(true)
                .center()
                .focused(true)
                .build()
                .map(|_| ())
                .map_err(|error| format!("Could not open the reader window. {error}"))
        })
}

fn read<R: Runtime>(window: &WebviewWindow<R>) -> Result<ReaderDocument, String> {
    window.state::<ReaderWindows>().read(window.label())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tauri::{
        ipc::{CallbackFn, InvokeBody},
        test::{
            INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context, noop_assets,
        },
        webview::InvokeRequest,
    };

    #[tauri::command]
    async fn mock_open_reader_window(
        window: WebviewWindow<MockRuntime>,
        document: ReaderDocument,
    ) -> Result<(), String> {
        open(&window, document)
    }

    #[tauri::command]
    fn mock_read_reader_window(
        window: WebviewWindow<MockRuntime>,
    ) -> Result<ReaderDocument, String> {
        read(&window)
    }

    fn invoke(
        window: &WebviewWindow<MockRuntime>,
        command: &str,
        args: Value,
    ) -> Result<Value, Value> {
        get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_owned(),
            },
        )
        .map(|body| body.deserialize().unwrap())
    }

    #[test]
    fn command_only_opens_from_main_and_reads_by_caller_even_with_a_forged_label() {
        let app = mock_builder()
            .manage(ReaderWindows::default())
            .invoke_handler(tauri::generate_handler![
                mock_open_reader_window,
                mock_read_reader_window
            ])
            .build(mock_context(noop_assets()))
            .unwrap();
        let main = WebviewWindowBuilder::new(&app, MAIN_WINDOW_LABEL, WebviewUrl::default())
            .build()
            .unwrap();
        let transcript = json!({
            "title":"Transcription", "refCode":"R-001", "transcriptionId":"t1",
            "text":"Private text", "rawText":"Recognized words",
            "pageId":"a", "raw":true,
            "pages":[{"id":"a","label":"File A","text":"Clean text","rawText":"Raw text","tooltip":"File name"}]
        });
        let meeting = json!({"title":"Review","text":"","meetingId":"m1","raw":false});
        assert_eq!(
            invoke(
                &main,
                "mock_open_reader_window",
                json!({"document":transcript})
            ),
            Ok(Value::Null)
        );
        let first = app
            .webview_windows()
            .into_values()
            .find(|w| w.label().starts_with("reader-"))
            .unwrap();
        assert!(Uuid::parse_str(first.label().trim_start_matches("reader-")).is_ok());
        assert!(
            invoke(
                &first,
                "mock_open_reader_window",
                json!({"document":meeting})
            )
            .is_err()
        );
        assert!(
            invoke(
                &main,
                "mock_read_reader_window",
                json!({"label":first.label()})
            )
            .is_err()
        );
        assert_eq!(
            invoke(
                &main,
                "mock_open_reader_window",
                json!({"document":meeting})
            ),
            Ok(Value::Null)
        );
        let second = app
            .webview_windows()
            .into_values()
            .find(|w| w.label().starts_with("reader-") && w.label() != first.label())
            .unwrap();
        for _ in 0..2 {
            assert_eq!(
                invoke(
                    &first,
                    "mock_read_reader_window",
                    json!({"label":second.label()})
                ),
                Ok(transcript.clone())
            );
            assert_eq!(
                invoke(
                    &second,
                    "mock_read_reader_window",
                    json!({"label":first.label()})
                ),
                Ok(meeting.clone())
            );
        }
        assert!(!handle_window_event(
            app.handle(),
            main.label(),
            &tauri::WindowEvent::Focused(true)
        ));
        assert!(handle_window_event(
            app.handle(),
            first.label(),
            &tauri::WindowEvent::Focused(false)
        ));
        assert_eq!(
            invoke(&first, "mock_read_reader_window", json!({})),
            Ok(transcript)
        );
        assert!(handle_window_event(
            app.handle(),
            first.label(),
            &tauri::WindowEvent::Destroyed
        ));
        assert!(app.get_webview_window(main.label()).is_some());
        assert!(invoke(&first, "mock_read_reader_window", json!({})).is_err());
        assert_eq!(
            invoke(&second, "mock_read_reader_window", json!({})),
            Ok(meeting)
        );
    }

    #[test]
    fn document_is_published_before_load_and_removed_when_creation_fails() {
        let state = ReaderWindows::default();
        let document =
            serde_json::from_value(json!({"title":" ", "text":"Private draft","rawText":null}))
                .unwrap();
        let mut failed = String::new();
        let result = state.open(MAIN_WINDOW_LABEL, document, |label, title| {
            failed = label.to_owned();
            assert_eq!(title, "Transcript");
            assert_eq!(state.read(label).unwrap().text, "Private draft");
            Err("window failed".into())
        });
        assert!(result.is_err());
        assert!(state.read(&failed).is_err());
        assert!(state.0.lock().unwrap().is_empty());
        assert_eq!(READER_URL, "index.html?window=reader");
    }
}
