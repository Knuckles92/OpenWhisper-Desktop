//! Headless integration test. Tauri's MockRuntime runs the actual command
//! handlers without starting a desktop event loop, a WebView or device hooks.
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::Arc,
    time::Instant,
};

use openwhisper_app_lib::ipc;
use serde_json::Value;
use tauri::{
    WebviewWindowBuilder,
    ipc::{CallbackFn, InvokeBody},
    test::{INVOKE_KEY, get_ipc_response, mock_builder, mock_context, noop_assets},
    webview::InvokeRequest,
};

use super::fixture;

#[test]
#[ignore = "requires production UI and Node with Playwright Chromium"]
fn browser_edits_imported_meeting_through_tauri_commands() {
    let h = fixture::fixture();
    let controller = Arc::new(h.controller);
    let app = mock_builder()
        .manage(controller.clone())
        .invoke_handler(tauri::generate_handler![
            ipc::get_meeting_detail,
            ipc::update_meeting
        ])
        .build(mock_context(noop_assets()))
        .unwrap();
    let webview = WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let mut child = Command::new("node")
        .current_dir(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap(),
        )
        .arg("tools/parity/large_reader.cjs")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("Node and Playwright must be installed");
    let mut stdin = child.stdin.take().unwrap();
    let mut commands = Vec::new();
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let request: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let cmd = request["cmd"].as_str().unwrap().to_owned();
        assert!(matches!(
            cmd.as_str(),
            "get_meeting_detail" | "update_meeting"
        ));
        assert_eq!(request["args"]["id"], fixture::ID);
        commands.push(cmd.clone());
        let started = Instant::now();
        let result = get_ipc_response(
            &webview,
            InvokeRequest {
                cmd,
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(request["args"].clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_owned(),
            },
        )
        .expect("Tauri rejected the reader payload");
        eprintln!(
            "{} completed in {:?}",
            commands.last().unwrap(),
            started.elapsed()
        );
        let data: Value = result.deserialize().unwrap();
        assert_eq!(data["segments"].as_array().unwrap().len(), fixture::TURNS);
        let mut response = serde_json::to_vec(&data).unwrap();
        response.push(b'\n');
        stdin.write_all(&response).unwrap();
        stdin.flush().unwrap();
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(
        commands,
        [
            "get_meeting_detail",
            "update_meeting",
            "get_meeting_detail",
            "get_meeting_detail"
        ]
    );
    let row = controller.get_meeting_detail(fixture::ID).unwrap().unwrap();
    assert_eq!(row.segments[0].text, "Confirmed the agenda.");
    assert_eq!(
        row.segments[fixture::TURNS - 1].text,
        "Closing decision approved."
    );
}
