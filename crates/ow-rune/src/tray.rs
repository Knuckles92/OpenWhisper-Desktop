//! Native desktop system tray powered by `rune::tray` (`Shell_NotifyIcon` on Windows,
//! `NSStatusItem` on macOS, StatusNotifierItem / D-Bus on Linux).

use crate::app_models::{SnapDestination, WindowMode};
use crate::bridge::BackendBridge;
use crate::state::{AppState, Page};
use rune::AppHandle;
use rune::tray::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use std::sync::Arc;
use tracing::warn;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../src-tauri/icons/32x32.png");

const ID_SHOW: &str = "openwhisper.show";
const ID_TOGGLE_RECORD: &str = "openwhisper.record";
const ID_SNAP: &str = "openwhisper.snap";
const ID_MEETING: &str = "openwhisper.meeting";
const ID_WALKTHROUGH: &str = "openwhisper.walkthrough";
const ID_SCRATCHPAD: &str = "openwhisper.scratchpad";
const ID_COMPACT: &str = "openwhisper.compact";
const ID_HOST: &str = "openwhisper.host";
const ID_SETTINGS: &str = "openwhisper.settings";
const ID_QUIT: &str = "openwhisper.quit";

pub fn install_tray(handle: AppHandle<AppState>, bridge: Arc<BackendBridge>) -> Option<Tray> {
    if rune::is_headless() {
        return None;
    }
    let icon = match TrayIcon::from_png(TRAY_ICON_PNG) {
        Ok(icon) => icon,
        Err(err) => {
            warn!("Could not decode OpenWhisper tray icon PNG: {err:?}");
            return None;
        }
    };

    let menu = build_menu();
    let spec = TraySpec::new("openwhisper", "OpenWhisper", icon)
        .tooltip("OpenWhisper — Local Speech & Meetings")
        .menu(menu);

    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => {
            handle.show();
            handle.focus();
        }
        TrayEvent::Menu(id) => match id.as_str() {
            ID_SHOW => {
                handle.show();
                handle.focus();
            }
            ID_TOGGLE_RECORD => {
                handle.update(|s, tx| s.dispatch_toggle_dictation(tx));
            }
            ID_SNAP => {
                handle.update(|s, tx| {
                    if let Some(b) = s.backend.clone() {
                        b.capture_snap_frame(SnapDestination::Standalone, false);
                    } else {
                        let frame = crate::media::make_demo_screenshot(0, 1280, 800);
                        s.snap_session = Some(crate::app_models::SnapSessionState::new(
                            SnapDestination::Standalone,
                            frame,
                            false,
                        ));
                        crate::windows::snap::open(s, tx);
                    }
                });
            }
            ID_MEETING => {
                handle.show();
                handle.focus();
                handle.update(|s, _| {
                    s.window_mode = WindowMode::Normal;
                    s.page = Page::Meeting;
                });
            }
            ID_WALKTHROUGH => {
                handle.show();
                handle.focus();
                handle.update(|s, _| {
                    s.window_mode = WindowMode::Normal;
                    s.page = Page::Walkthrough;
                });
            }
            ID_SCRATCHPAD => {
                handle.update(crate::windows::scratchpad::open);
            }
            ID_COMPACT => {
                handle.show();
                handle.focus();
                handle.update(|s, _| s.window_mode = WindowMode::Compact);
            }
            ID_HOST => {
                handle.show();
                handle.focus();
                handle.update(|s, _| s.window_mode = WindowMode::Host);
            }
            ID_SETTINGS => {
                handle.show();
                handle.focus();
                handle.update(|s, _| s.settings_open = true);
            }
            ID_QUIT => {
                let busy = bridge.controller().busy_reasons();
                if busy.is_empty() {
                    bridge.shutdown();
                    handle.quit();
                } else {
                    handle.show();
                    handle.focus();
                    let reasons: Vec<String> = busy.into_iter().map(str::to_string).collect();
                    handle.update(move |s, _| {
                        s.quit_confirm = Some(crate::state::QuitConfirmState { reasons });
                    });
                }
            }
            _ => {}
        },
        _ => {}
    }) {
        Ok(tray) => Some(tray),
        Err(err) => {
            warn!("System tray initialization failed (continuing without tray): {err:?}");
            None
        }
    }
}

fn build_menu() -> Vec<TrayItem> {
    vec![
        TrayItem::action(ID_SHOW, "Open OpenWhisper"),
        TrayItem::Separator,
        TrayItem::action(ID_TOGGLE_RECORD, "Start / Stop Recording"),
        TrayItem::action(ID_SNAP, "Quick Snap Screenshot"),
        TrayItem::action(ID_MEETING, "Meeting Mode"),
        TrayItem::action(ID_WALKTHROUGH, "Walkthrough Capture"),
        TrayItem::action(ID_SCRATCHPAD, "Floating Scratchpad"),
        TrayItem::Separator,
        TrayItem::action(ID_COMPACT, "Compact Mode"),
        TrayItem::action(ID_HOST, "Host Dashboard"),
        TrayItem::action(ID_SETTINGS, "Settings…"),
        TrayItem::Separator,
        TrayItem::action(ID_QUIT, "Quit OpenWhisper"),
    ]
}
