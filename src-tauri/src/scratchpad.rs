//! The native Scratchpad is the only draft editor. Queue input while its
//! webview is loading, then let the editor insert it at the current selection.
use crate::controller::AppController;
use crate::windows::SCRATCHPAD_WINDOW_LABEL as LABEL;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

#[derive(Default)]
pub(crate) struct Inbox(Mutex<Vec<Input>>);

#[derive(serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub(crate) struct Input {
    text: String,
    insert: bool,
}

pub(crate) fn deliver(app: &AppHandle, text: &str, insert: bool) -> bool {
    if text.is_empty()
        || (insert
            && !app.get_webview_window(LABEL).is_some_and(|win| {
                win.is_visible().unwrap_or(false) && win.is_focused().unwrap_or(false)
            }))
    {
        return false;
    }
    let Some(inbox) = app.try_state::<Inbox>() else {
        return false;
    };
    inbox
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(Input {
            text: text.to_owned(),
            insert,
        });
    let _ = app.emit_to(LABEL, "scratchpad:input", ());
    true
}

fn check(win: &WebviewWindow) -> Result<(), String> {
    if win.label() == LABEL {
        Ok(())
    } else {
        Err("Open the Scratchpad first.".into())
    }
}

#[tauri::command]
pub(crate) fn take_scratchpad_input(
    window: WebviewWindow,
    inbox: State<'_, Inbox>,
    before: String,
    selected: String,
    after: String,
) -> Result<Vec<Input>, String> {
    check(&window)?;
    let mut items = std::mem::take(&mut *inbox.0.lock().map_err(|e| e.to_string())?);
    let mut context = ow_platform::focus::TextContext {
        before,
        selected,
        after,
        caret_known: true,
        selection_known: true,
        source: "scratchpad".into(),
    };
    for item in items.iter_mut().filter(|item| item.insert) {
        item.text = ow_platform::focus::join_with_context(&item.text, Some(&context));
        context.before.push_str(&item.text);
        context.selected.clear();
    }
    Ok(items)
}

#[tauri::command]
pub(crate) fn read_scratchpad(
    window: WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
) -> Result<Option<String>, String> {
    check(&window)?;
    ctrl.scratchpad.load().map_err(|e| e.to_string())
}

#[tauri::command]
pub(crate) fn edit_scratchpad(
    window: WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    text: String,
) -> Result<(), String> {
    check(&window)?;
    let ctrl = Arc::clone(ctrl.inner());
    let revision = ctrl.scratchpad.edit(text);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        if let Err(err) = ctrl.scratchpad.flush(Some(revision)) {
            let _ = window.emit_to(LABEL, "scratchpad:error", err.to_string());
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) async fn transform_scratchpad(
    window: WebviewWindow,
    ctrl: State<'_, Arc<AppController>>,
    id: String,
    text: String,
) -> Result<String, String> {
    check(&window)?;
    let ctrl = Arc::clone(ctrl.inner());
    tauri::async_runtime::spawn_blocking(move || {
        ctrl.transform_text(&id, &text).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}
