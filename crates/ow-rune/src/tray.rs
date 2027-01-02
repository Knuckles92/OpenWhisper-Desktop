//! Native desktop system tray powered by `rune::tray` (`Shell_NotifyIcon` on Windows,
//! `NSStatusItem` on macOS, StatusNotifierItem / D-Bus on Linux) with dynamic state-aware
//! menu labels, checkmarks, Language submenu, Share This Computer toggle, Copy Last Raw,
//! Meeting Dashboard, Stats, and live tooltips mirroring `src-tauri/src/tray.rs`.

use crate::app_models::{SnapDestination, WindowMode};
use crate::state::{AppState, OverlayPhase, Page};
use rune::AppHandle;
use rune::tray::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use std::sync::{Arc, Mutex};
use tracing::warn;

const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../src-tauri/icons/32x32.png");

const ID_SHOW: &str = "openwhisper.show";
const ID_TOGGLE_RECORD: &str = "openwhisper.record";
const ID_COPY_RAW: &str = "openwhisper.copy_raw";
const ID_SNAP: &str = "openwhisper.snap";
const ID_MEETING: &str = "openwhisper.meeting";
const ID_MEETING_DASHBOARD: &str = "openwhisper.meeting_dashboard";
const ID_WALKTHROUGH: &str = "openwhisper.walkthrough";
const ID_WALKTHROUGH_SETTINGS: &str = "openwhisper.walkthrough_settings";
const ID_SCRATCHPAD: &str = "openwhisper.scratchpad";
const ID_SHARE_HOST: &str = "openwhisper.share_host";
const ID_COMPACT: &str = "openwhisper.compact";
const ID_HOST: &str = "openwhisper.host";
const ID_STATS: &str = "openwhisper.stats";
const ID_SETTINGS: &str = "openwhisper.settings";
const ID_UPDATES: &str = "openwhisper.updates";
const ID_QUIT: &str = "openwhisper.quit";
const LANG_PREFIX: &str = "openwhisper.lang.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TraySnapshot {
    recording: bool,
    meeting_recording: bool,
    walkthrough_recording: bool,
    walkthrough_auto: bool,
    walkthrough_copy: String,
    hosting: bool,
    client_only: bool,
    update_version: Option<String>,
    active_language: String,
    languages: Vec<String>,
    window_mode: WindowMode,
}

impl TraySnapshot {
    fn from_state(s: &AppState) -> Self {
        let active_language = if s.settings.active_language.is_empty() {
            s.settings.language.clone()
        } else {
            s.settings.active_language.clone()
        };
        let update_version = s
            .update_outcome
            .as_ref()
            .filter(|u| u.update_available && !u.latest_version.is_empty())
            .map(|u| u.latest_version.clone());
        Self {
            recording: s.is_busy_dictating() || s.overlay_phase == OverlayPhase::Recording,
            meeting_recording: s.meeting_recording,
            walkthrough_recording: s.walkthrough_recording,
            walkthrough_auto: s.walkthrough_ui.auto_mode,
            walkthrough_copy: crate::state_walkthrough::copy_format_label(
                &s.settings.walkthrough_default_export,
            )
            .to_owned(),
            hosting: s
                .remote_status
                .as_ref()
                .is_some_and(|r| r.host_mode_enabled),
            client_only: s.client_only,
            update_version,
            active_language,
            languages: s.settings.dictation_languages.clone(),
            window_mode: s.window_mode,
        }
    }

    fn signature(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{:?}:{}:{}|{:?}",
            self.recording,
            self.meeting_recording,
            self.walkthrough_recording,
            self.walkthrough_auto,
            self.walkthrough_copy,
            self.hosting,
            self.client_only,
            self.update_version,
            self.active_language,
            self.languages.join(","),
            self.window_mode,
        )
    }

    fn tooltip(&self) -> String {
        if self.recording {
            "RustyWhisper — Recording dictation…".into()
        } else if self.meeting_recording {
            "RustyWhisper — Meeting Mode active".into()
        } else if self.walkthrough_recording {
            "RustyWhisper — Walkthrough capture active".into()
        } else if self.hosting {
            "RustyWhisper — Sharing this computer (Host)".into()
        } else if let Some(ver) = &self.update_version {
            format!("RustyWhisper — Update {ver} available")
        } else {
            "RustyWhisper — Local Speech & Meetings".into()
        }
    }
}

pub fn install_tray(handle: AppHandle<AppState>) -> Option<Arc<Mutex<Tray>>> {
    if rune::is_headless() {
        return None;
    }
    let icon = match TrayIcon::from_png(TRAY_ICON_PNG) {
        Ok(icon) => icon,
        Err(err) => {
            warn!("Could not decode RustyWhisper tray icon PNG: {err:?}");
            return None;
        }
    };

    let initial = TraySnapshot::default();
    let spec = TraySpec::new("openwhisper", "RustyWhisper", icon)
        .tooltip(initial.tooltip())
        .menu(build_menu(&initial));

    let tray_slot: Arc<Mutex<Option<Arc<Mutex<Tray>>>>> = Arc::new(Mutex::new(None));
    let slot_cb = Arc::clone(&tray_slot);

    match Tray::new(spec, move |event| match event {
        TrayEvent::Activate { .. } => {
            handle.show();
            handle.focus();
        }
        TrayEvent::MenuOpened => {
            let slot_inner = Arc::clone(&slot_cb);
            handle.update(move |s, _| {
                let snap = TraySnapshot::from_state(s);
                if let Ok(guard) = slot_inner.lock()
                    && let Some(tray) = guard.as_ref()
                    && let Ok(t) = tray.lock()
                {
                    t.set_menu(build_menu(&snap));
                    t.set_tooltip(snap.tooltip());
                }
            });
        }
        TrayEvent::Menu(id) => {
            if let Some(code) = id.strip_prefix(LANG_PREFIX) {
                let code = code.to_string();
                handle.update(move |s, _| {
                    s.dispatch_patch_settings(ow_app::controller::UiAppSettingsPatch {
                        active_language: Some(code.clone()),
                        language: Some(code),
                        ..Default::default()
                    });
                });
                return;
            }
            match id.as_str() {
                ID_SHOW => {
                    handle.show();
                    handle.focus();
                }
                ID_TOGGLE_RECORD => {
                    handle.update(|s, tx| s.dispatch_toggle_dictation(tx));
                }
                ID_COPY_RAW => {
                    handle.update(|s, tx| {
                        if let Some(b) = s.backend.clone() {
                            b.copy_last_raw_dictation();
                        } else if let Some(first) = s.history.first() {
                            s.copy_text("tray-raw", first.raw_text.clone(), tx);
                        }
                    });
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
                        s.switch_window_mode(WindowMode::Normal);
                        s.navigate_to_page(Page::Meeting);
                    });
                }
                ID_MEETING_DASHBOARD => {
                    handle.update(|s, _| {
                        if let Some(b) = s.backend.clone() {
                            let mid = s
                                .active_meeting_id
                                .clone()
                                .or_else(|| s.selected_meeting.as_ref().map(|m| m.id.clone()))
                                .unwrap_or_else(|| "live".into());
                            b.open_meeting_dashboard(mid);
                        }
                    });
                }
                ID_WALKTHROUGH => {
                    handle.update(|s, tx| {
                        if s.walkthrough_recording
                            && let Some(active) = s.active_walkthrough.as_ref()
                        {
                            crate::pages::walkthrough::finish_walkthrough(s, active.id.clone(), tx);
                            return;
                        }
                        crate::pages::walkthrough::start_walkthrough(s, tx);
                    });
                }
                ID_WALKTHROUGH_SETTINGS => {
                    handle.update(|s, _| {
                        if let Some(h) = &s.main_handle {
                            h.show();
                            h.focus();
                        }
                        s.switch_window_mode(WindowMode::Normal);
                        s.navigate_to_page(Page::Walkthrough);
                    });
                }
                ID_SCRATCHPAD => {
                    handle.update(crate::windows::scratchpad::open);
                }
                ID_SHARE_HOST => {
                    handle.update(|s, _| {
                        let currently_hosting = s
                            .remote_status
                            .as_ref()
                            .is_some_and(|r| r.host_mode_enabled);
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!currently_hosting);
                        }
                    });
                }
                ID_COMPACT => {
                    handle.show();
                    handle.focus();
                    handle.update(|s, _| {
                        let next = if s.window_mode == WindowMode::Compact {
                            WindowMode::Normal
                        } else {
                            WindowMode::Compact
                        };
                        s.switch_window_mode(next);
                    });
                }
                ID_HOST => {
                    handle.show();
                    handle.focus();
                    handle.update(|s, _| {
                        let next = if s.window_mode == WindowMode::Host {
                            WindowMode::Normal
                        } else {
                            WindowMode::Host
                        };
                        s.switch_window_mode(next);
                    });
                }
                ID_STATS => {
                    handle.show();
                    handle.focus();
                    handle.update(|s, _| {
                        s.switch_window_mode(WindowMode::Normal);
                        s.open_stats();
                    });
                }
                ID_SETTINGS => {
                    handle.show();
                    handle.focus();
                    handle.update(|s, _| crate::menus::open_settings(s));
                }
                ID_UPDATES => {
                    handle.show();
                    handle.focus();
                    handle.update(|s, _| {
                        s.switch_window_mode(WindowMode::Normal);
                        s.update_modal.open = true;
                        if let Some(b) = s.backend.clone() {
                            s.update_checking = true;
                            b.check_for_updates();
                        }
                    });
                }
                ID_QUIT => {
                    let h = handle.clone();
                    handle.update(move |s, _| {
                        let reasons = crate::collect_quit_reasons(s);
                        if reasons.is_empty() {
                            s.shutdown();
                            h.quit();
                        } else {
                            h.show();
                            h.focus();
                            s.quit_confirm = Some(crate::state::QuitConfirmState { reasons });
                        }
                    });
                }
                _ => {}
            }
        }
        _ => {}
    }) {
        Ok(tray) => {
            let shared = Arc::new(Mutex::new(tray));
            if let Ok(mut guard) = tray_slot.lock() {
                *guard = Some(Arc::clone(&shared));
            }
            Some(shared)
        }
        Err(err) => {
            warn!("System tray initialization failed (continuing without tray): {err:?}");
            None
        }
    }
}

/// Synchronize the live tray tooltip and menu whenever key app state changes.
pub fn sync_tray(s: &mut AppState) {
    let Some(tray) = s.tray.as_ref().cloned() else {
        return;
    };
    let snap = TraySnapshot::from_state(s);
    let sig = snap.signature();
    if sig == s.last_tray_sig {
        return;
    }
    s.last_tray_sig = sig;
    if let Ok(t) = tray.lock() {
        t.set_tooltip(snap.tooltip());
        t.set_menu(build_menu(&snap));
    }
}

fn build_menu(snap: &TraySnapshot) -> Vec<TrayItem> {
    let mut items = vec![
        TrayItem::action(ID_SHOW, "Open RustyWhisper"),
        TrayItem::Separator,
        TrayItem::action(
            ID_TOGGLE_RECORD,
            if snap.recording {
                "Stop Recording"
            } else {
                "Start Recording"
            },
        ),
        TrayItem::action(ID_COPY_RAW, "Copy Last Raw Dictation"),
        TrayItem::action(ID_SNAP, "Quick Snap Screenshot"),
    ];

    if snap.languages.len() >= 2 {
        let lang_items: Vec<TrayItem> = snap
            .languages
            .iter()
            .map(|code| {
                let checked = code.eq_ignore_ascii_case(&snap.active_language);
                TrayItem::Check {
                    id: format!("{LANG_PREFIX}{code}"),
                    label: ow_core::catalog::language_label(code),
                    enabled: true,
                    checked,
                }
            })
            .collect();
        items.push(TrayItem::Submenu {
            label: format!(
                "Language ({})",
                ow_core::catalog::language_short_label(&snap.active_language)
            ),
            enabled: true,
            items: lang_items,
        });
    }

    items.push(TrayItem::Separator);
    items.push(TrayItem::action(
        ID_MEETING,
        if snap.meeting_recording {
            "Meeting Mode (Recording…)"
        } else {
            "Meeting Mode"
        },
    ));
    items.push(TrayItem::action(
        ID_MEETING_DASHBOARD,
        "Open Meeting Dashboard",
    ));
    items.push(TrayItem::action(
        ID_WALKTHROUGH,
        if snap.walkthrough_recording {
            "Finish Walkthrough".to_owned()
        } else {
            let mode = if snap.walkthrough_auto {
                "Auto"
            } else {
                "Manual"
            };
            let copy = if snap.walkthrough_copy.is_empty() {
                "PDF"
            } else {
                &snap.walkthrough_copy
            };
            format!("Start Walkthrough ({mode} · {copy})")
        },
    ));
    if !snap.walkthrough_recording {
        items.push(TrayItem::action(
            ID_WALKTHROUGH_SETTINGS,
            "Walkthrough Options…",
        ));
    }
    items.push(TrayItem::action(ID_SCRATCHPAD, "Floating Scratchpad"));
    items.push(TrayItem::Separator);

    if !snap.client_only {
        items.push(TrayItem::Check {
            id: ID_SHARE_HOST.into(),
            label: "Share This Computer (Host)".into(),
            enabled: true,
            checked: snap.hosting,
        });
    }
    items.push(TrayItem::Check {
        id: ID_COMPACT.into(),
        label: "Compact Mode".into(),
        enabled: true,
        checked: snap.window_mode == WindowMode::Compact,
    });
    if !snap.client_only {
        items.push(TrayItem::Check {
            id: ID_HOST.into(),
            label: "Host Dashboard".into(),
            enabled: true,
            checked: snap.window_mode == WindowMode::Host,
        });
    }
    items.push(TrayItem::action(ID_STATS, "Usage Stats"));
    items.push(TrayItem::action(ID_SETTINGS, "Settings…"));
    if let Some(ver) = &snap.update_version {
        items.push(TrayItem::action(
            ID_UPDATES,
            format!("Update Available ({ver})…"),
        ));
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::action(ID_QUIT, "Quit RustyWhisper"));
    items
}
