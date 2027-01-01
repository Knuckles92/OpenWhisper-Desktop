//! The File, View and Help menus, and the drop-down lists that open under a control.

use crate::app_models::WindowMode;
use crate::icons;
use crate::pages::{
    history_panel, meeting, meeting_reader, meeting_setup, settings, walkthrough,
    walkthrough_review,
};
use crate::state::{
    AppState, ConfirmAction, ConfirmDialogState, DropdownMenu, Page, SettingsPage, ToastTone,
};
use crate::state_meeting::ReaderEditorMode;
use crate::state_walkthrough::{
    active_writeup_version, detail_versions, parse_copy_format, style_for_instructions,
};
use crate::theme::{MOTION_CALM, MOTION_INSTANT, MOTION_POP, MOTION_SNAP, Theme, font};
use crate::widgets::modal_shell_fit;
use ow_app::controller::{UiAppSettingsPatch, UiHistoryEntryPatch};
use ow_db::history::TranscriptVersion;
use ow_walkthrough::desktop::WalkthroughDocumentAction;
use ow_walkthrough::library::PromptEdit;
use rune::{
    Align, Color, Cursor, DragItem, El, ScrollSpec, Side, TextEdit, Transition, Tx, col, el, icon,
    row, text,
};

const TITLE_MENUS: [(DropdownMenu, &str, &str); 3] = [
    (DropdownMenu::File, "menu-file", "File"),
    (DropdownMenu::View, "menu-view", "View"),
    (DropdownMenu::Help, "menu-help", "Help"),
];

/// The title bar's three menu names.
#[must_use]
pub fn title_menus(s: &AppState, t: &Theme) -> El {
    let mut bar = row().key("title-menus").role("menubar").h_full().center_y();
    for (menu, key, name) in TITLE_MENUS {
        let open = s.menu == Some(menu);
        bar = bar.child(
            el().key(key)
                .role("menuitem")
                .label(name)
                .focusable(true)
                .h(25.0)
                .px(10.0)
                .center()
                .radius(4.0)
                .fill(if open { t.hover } else { Color::TRANSPARENT })
                .hover_fill(t.hover)
                .focus_ring(1.5, -1.0, t.focus_ring_color())
                .on_press(move |s: &mut AppState| {
                    if open {
                        s.menu = None;
                    } else {
                        s.open_menu(menu, key);
                    }
                })
                .child(
                    text(name)
                        .font(font(12.0, 500.0).lh(16.0))
                        .color(if open { t.text } else { t.muted })
                        .a11y_hidden(),
                ),
        );
    }
    bar
}

/// The open menu, under the control that opened it.
#[must_use]
pub fn overlay(s: &AppState, t: &Theme, menu: DropdownMenu) -> El {
    let own = s
        .choice_menu
        .as_ref()
        .filter(|_| menu == DropdownMenu::Choice);
    let (title, items) = match menu {
        DropdownMenu::Choice => (
            own.map_or("", |list| list.title.as_str()),
            own.map(|list| own_items(t, list)).unwrap_or_default(),
        ),
        DropdownMenu::File => ("File", file_items(s, t)),
        DropdownMenu::View => ("View", view_items(s, t)),
        DropdownMenu::Help => ("Help", help_items(t)),
        DropdownMenu::Mic | DropdownMenu::MeetingMic => ("Microphone", microphone_items(s, t)),
        DropdownMenu::MeetingMore => ("More meeting options", meeting_items(s, t)),
        DropdownMenu::MeetingReader => ("More", meeting_reader_items(s, t)),
        DropdownMenu::History => ("History", history_items(s, t)),
        DropdownMenu::HistoryEntry => ("History entry", entry_items(s, t)),
        DropdownMenu::PastMeetings => ("Past meetings", past_meeting_items(s, t)),
        DropdownMenu::Lang => ("Language", language_items(s, t)),
        DropdownMenu::Look => ("Recording overlay look", look_items(s, t)),
        DropdownMenu::Model => ("Transcription model", model_items(s, t)),
        DropdownMenu::Restyle => ("Write it as", restyle_items(s, t)),
        DropdownMenu::Profile => ("Cleanup profile", profile_items(s, t)),
        DropdownMenu::ReviewCopy => ("Copy as", review_copy_items(s, t)),
        DropdownMenu::ReviewMore => ("More", review_items(s, t)),
        DropdownMenu::ReviewVersion => ("Write-up version", version_items(s, t)),
        DropdownMenu::WalkthroughDelay => ("Capture delay", capture_delay_items(s, t)),
        DropdownMenu::WalkthroughAgent => ("Written by", writer_items(s, t)),
        DropdownMenu::WalkthroughStyle => ("Style", style_items(s, t)),
        DropdownMenu::WalkthroughCopy => ("On finish, copy", copy_items(s, t)),
    };
    let anchor = if let Some(list) = own {
        list.anchor.as_str()
    } else if s.menu_anchor.is_empty() {
        default_anchor(menu)
    } else {
        s.menu_anchor
    };
    let list = items
        .into_iter()
        .fold(col().w_full().padding(4.0), El::child);
    let from_title_bar = TITLE_MENUS.iter().any(|(each, _, _)| *each == menu);
    let sheet = col()
        .key("dropdown-sheet")
        .min_w(if from_title_bar { 212.0 } else { 236.0 })
        .max_w(340.0)
        .radius(8.0)
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(8.0, 24.0, t.shadow)
        .transition(Transition::opacity())
        .transition_motion(MOTION_POP, MOTION_INSTANT)
        .on_escape(|s: &mut AppState, _| s.menu = None)
        .child(
            col()
                .key("dropdown-scroll")
                .role("menu")
                .label(title)
                .focus_group()
                .w_full()
                .max_h(380.0)
                .min_h(0.0)
                .shrink()
                .scroll(ScrollSpec::default())
                .child(list),
        );
    // A right-click menu opens at the pointer; any other under its button.
    let at = match menu {
        DropdownMenu::Profile => Some(s.profile_menu.1),
        DropdownMenu::HistoryEntry => Some(s.entry_menu.1),
        _ => None,
    };
    let sheet = if let Some([x, y]) = at {
        sheet.anchored_rect_fit([x, y, 0.0, 0.0], Side::Bottom, Align::Start, 2.0)
    } else {
        let align = if from_title_bar
            || menu == DropdownMenu::History
            || menu == DropdownMenu::PastMeetings
        {
            Align::Start
        } else {
            Align::End
        };
        sheet.anchored_fit(anchor, Side::Bottom, align, 4.0)
    };
    let backdrop = el()
        .key("dropdown-backdrop")
        .w_full()
        .h_full()
        .on_press(|s: &mut AppState| s.menu = None)
        .a11y_hidden();
    let backdrop = if at.is_some() {
        backdrop.pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
    } else {
        backdrop.anchored_backdrop(anchor)
    };
    el().key("dropdown-layer")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .child(backdrop)
        .child(sheet)
}

/// Where a list opens when nothing said which control asked for it.
const fn default_anchor(menu: DropdownMenu) -> &'static str {
    match menu {
        DropdownMenu::File => "menu-file",
        DropdownMenu::View => "menu-view",
        DropdownMenu::Help => "menu-help",
        DropdownMenu::Mic => "qr-mic-picker",
        DropdownMenu::MeetingMic | DropdownMenu::MeetingMore => "mtg-more",
        DropdownMenu::MeetingReader => "mtg-reader-more",
        DropdownMenu::History => "hist-menu-btn",
        DropdownMenu::PastMeetings => "sb-mtg-menu-btn",
        DropdownMenu::Lang => "qr-lang-picker",
        DropdownMenu::Look => "qr-look-pick",
        DropdownMenu::Model => "qr-model-change",
        DropdownMenu::Restyle => "qr-restyle",
        DropdownMenu::WalkthroughDelay => "wt-delay-field",
        DropdownMenu::WalkthroughAgent => "wt-writer-field",
        DropdownMenu::WalkthroughStyle => "wt-style-field",
        DropdownMenu::WalkthroughCopy => "wt-copy-field",
        DropdownMenu::ReviewCopy => "wt-copy-caret",
        DropdownMenu::ReviewMore => "wt-more-toggle",
        DropdownMenu::ReviewVersion => "wt-version-picker",
        DropdownMenu::Profile | DropdownMenu::HistoryEntry | DropdownMenu::Choice => "",
    }
}

fn separator(t: &Theme, key: &'static str) -> El {
    el().key(key)
        .w_full()
        .h(1.0)
        .my(4.0)
        .fill(t.border)
        .a11y_hidden()
}

/// One command: `label` on the left, its shortcut or state on the right.
fn command(
    t: &Theme,
    key: impl Into<String>,
    label: impl Into<String>,
    shortcut: &'static str,
    run: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let label = label.into();
    row()
        .key(key.into())
        .role("menuitem")
        .label(label.clone())
        .focusable(true)
        .press_on_return()
        .w_full()
        .h(28.0)
        .pl(12.0)
        .pr(12.0)
        .gap(24.0)
        .center_y()
        .justify_between()
        .radius(4.0)
        .hover_fill(menu_hover(t))
        .focus_fill(menu_hover(t))
        .on_press(move |s: &mut AppState, tx: &mut Tx| {
            s.menu = None;
            run(s, tx);
        })
        .child(
            text(label)
                .font(font(13.0, 450.0).lh(17.0))
                .color(t.text)
                .a11y_hidden(),
        )
        .child(
            text(shortcut)
                .font(font(12.0, 450.0).lh(16.0))
                .color(t.muted)
                .a11y_hidden(),
        )
}

fn menu_hover(t: &Theme) -> Color {
    if t.dark { t.accent } else { t.tint }
}

fn file_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mut items = vec![
        command(t, "file-settings", "Settings", "Ctrl+,", |s, _| {
            open_settings(s);
        }),
        command(t, "file-setup", "Guided setup…", "", |s, _| {
            s.switch_window_mode(WindowMode::Normal);
            s.setup_wizard_open = true;
            if let Some(b) = s.backend.clone() {
                b.refresh_models_and_runtime();
            }
        }),
        command(t, "file-models", "Models & engines…", "", |s, _| {
            crate::pages::settings::open_page(s, SettingsPage::Models);
        }),
        command(t, "file-hotkeys", "Hotkeys", "", |s, _| {
            crate::pages::settings::open_page(s, SettingsPage::General);
        }),
        command(t, "file-export", "Export History…", "", |s, _| {
            s.switch_window_mode(WindowMode::Normal);
            s.history_export = Some(crate::pages::extra_modals::default_export_state());
        }),
        separator(t, "file-sep"),
    ];
    if s.tray_available {
        items.push(command(t, "file-tray", "Minimize to Tray", "", |s, _| {
            s.minimize_to_tray();
        }));
    }
    items.push(command(t, "file-exit", "Exit", "Ctrl+Q", |s, tx| {
        crate::request_quit(s, tx);
    }));
    items
}

fn view_items(s: &AppState, t: &Theme) -> Vec<El> {
    let history = match s.page {
        Page::QuickRecord => "History",
        Page::Walkthrough => "Walkthroughs",
        Page::Meeting => "Past Meetings",
    };
    let compact = s.window_mode == WindowMode::Compact;
    let mut items = vec![
        command(t, "view-history", history, "Ctrl+H", |s, _| {
            s.switch_window_mode(WindowMode::Normal);
            s.history_open = !s.history_open;
        }),
        command(
            t,
            "view-calendar",
            "History Calendar",
            "Ctrl+Shift+D",
            |s, _| {
                s.switch_window_mode(WindowMode::Normal);
                s.open_history_calendar();
            },
        ),
        command(
            t,
            "view-compact",
            if compact {
                "Leave Compact Mode"
            } else {
                "Compact Mode"
            },
            "Ctrl+Shift+C",
            move |s, _| {
                s.switch_window_mode(if compact {
                    WindowMode::Normal
                } else {
                    WindowMode::Compact
                });
            },
        ),
    ];
    if !s.client_only {
        let hosting = s.window_mode == WindowMode::Host;
        items.push(command(
            t,
            "view-host",
            if hosting {
                "✓ Host Mode"
            } else {
                "Host Mode"
            },
            "Ctrl+Shift+H",
            |s, _| s.toggle_host_view(),
        ));
    }
    items.push(separator(t, "view-sep-1"));
    items.push(command(t, "view-scratchpad", "Scratchpad", "", |s, _| {
        s.scratchpad_open = true;
    }));
    items.push(command(t, "view-stats", "Stats", "", |s, _| s.open_stats()));
    items.push(command(
        t,
        "view-library",
        "Walkthrough Library",
        "",
        |s, _| {
            s.switch_window_mode(WindowMode::Normal);
            walkthrough::open_library(s);
        },
    ));
    items.push(command(t, "view-snap", "Quick Snap", "", |s, tx| {
        walkthrough::quick_snap(s, tx);
    }));
    items.push(command(
        t,
        "view-ink",
        if s.ink_session.is_some() {
            "✓ Draw on the Screen"
        } else {
            "Draw on the Screen"
        },
        "",
        walkthrough::toggle_ink,
    ));
    items.push(command(
        t,
        "view-dashboard",
        "Open Meeting Dashboard",
        "",
        open_dashboard,
    ));
    items.push(separator(t, "view-sep-2"));
    for (mode, key, label) in [
        ("system", "view-theme-system", "Theme: System"),
        ("dark", "view-theme-dark", "Theme: Dark"),
        ("light", "view-theme-light", "Theme: Light"),
    ] {
        let label = if s.settings.theme_mode == mode {
            format!("✓ {label}")
        } else {
            label.to_owned()
        };
        items.push(command(t, key, label, "", move |s, tx| {
            s.settings.theme_mode = mode.to_owned();
            s.apply_theme_from_settings();
            tx.color_motion(MOTION_CALM);
            s.dispatch_patch_settings(UiAppSettingsPatch {
                theme_mode: Some(mode.into()),
                ..Default::default()
            });
        }));
    }
    items
}

fn help_items(t: &Theme) -> Vec<El> {
    vec![
        command(t, "help-logs", "View Logs…", "", |s, _| {
            s.open_logs();
        }),
        command(t, "help-export-logs", "Export Logs…", "", |s, _| {
            if let Some(b) = s.backend.clone() {
                b.begin_log_review(true);
            }
        }),
        command(t, "help-logs-folder", "Open Logs Folder", "", |s, _| {
            if let Some(b) = s.backend.clone() {
                b.open_logs_folder();
            }
        }),
        separator(t, "help-sep"),
        command(t, "help-updates", "Check for Updates…", "", |s, _| {
            s.check_for_updates();
        }),
        command(t, "help-about", "About", "", |s, _| s.about_open = true),
    ]
}

pub fn open_settings(s: &mut AppState) {
    s.switch_window_mode(WindowMode::Normal);
    s.settings_open = true;
    s.menu = None;
    if let Some(b) = s.backend.clone() {
        b.refresh_models_and_runtime();
    }
}

/// Opens the running meeting's dashboard, or else the newest saved meeting's.
fn open_dashboard(s: &mut AppState, tx: &mut Tx) {
    let meeting = s
        .active_meeting_id
        .clone()
        .or_else(|| s.meetings.first().map(|m| m.id.clone()));
    match (meeting, s.backend.clone()) {
        (Some(id), Some(b)) => b.open_meeting_dashboard(id),
        (None, _) => s.toast(
            "Record a meeting first. Its dashboard opens from here.",
            ToastTone::Info,
            tx,
        ),
        (Some(_), None) => {}
    }
}

fn microphone_items(s: &AppState, t: &Theme) -> Vec<El> {
    let current = s.settings.audio_input_device_id.as_deref();
    let choose = |id: Option<String>| {
        move |s: &mut AppState| {
            s.menu = None;
            s.dispatch_patch_settings(UiAppSettingsPatch {
                audio_input_device_id: Some(id.clone()),
                ..Default::default()
            });
        }
    };
    let mut items =
        vec![choice(t, "mic-default", "System default", current.is_none()).on_press(choose(None))];
    for (idx, dev) in s.devices.iter().enumerate() {
        items.push(
            choice(
                t,
                format!("mic-dev-{idx}-{}", dev.id),
                &dev.name,
                current == Some(dev.id.as_str()),
            )
            .on_press(choose(Some(dev.id.clone()))),
        );
    }
    items.push(separator(t, "mic-sep"));
    items.push(command(
        t,
        "mic-test",
        if s.mic_test_active {
            "Stop microphone test"
        } else {
            "Test microphone"
        },
        "",
        |s, _| s.toggle_mic_test(),
    ));
    items
}

/// The installed speech models, then where to get more.
fn model_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mut items: Vec<El> = s
        .models
        .iter()
        .filter(|m| m.installed)
        .map(|m| {
            let (id, backend) = (m.id.clone(), m.backend.clone());
            choice(
                t,
                format!("model-{}", m.id),
                &m.name,
                m.id == s.settings.selected_model_id,
            )
            .on_press(move |s: &mut AppState| {
                s.menu = None;
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    selected_model_id: Some(id.clone()),
                    selected_backend: Some(backend.clone()),
                    ..Default::default()
                });
            })
        })
        .collect();
    if !items.is_empty() {
        items.push(separator(t, "model-sep"));
    }
    items.push(command(
        t,
        "model-more",
        "More models & engines…",
        "",
        |s, _| crate::pages::settings::open_page(s, SettingsPage::VoiceModel),
    ));
    items.push(command(
        t,
        "model-remote",
        "Use another computer's engine…",
        "",
        |s, _| crate::pages::settings::open_page(s, SettingsPage::RemoteEngine),
    ));
    items
}

/// The profiles the finished recording can be written in again.
fn restyle_items(s: &AppState, t: &Theme) -> Vec<El> {
    let Some(entry) = &s.last_result else {
        return Vec::new();
    };
    s.profiles
        .iter()
        .map(|p| {
            let (entry_id, id, name) = (entry.id.clone(), p.id.clone(), p.name.clone());
            choice(t, format!("qr-restyle-{}", p.id), &p.name, false).on_press(
                move |s: &mut AppState| {
                    s.menu = None;
                    if let Some(b) = s.backend.clone() {
                        s.quick_extra.restyle_busy = true;
                        b.restyle_dictation(entry_id.clone(), id.clone(), name.clone());
                    }
                },
            )
        })
        .collect()
}

/// What a right-click on a cleanup profile's tile offers.
fn history_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mark = |on: bool, words: &str| {
        if on {
            format!("✓ {words}")
        } else {
            words.to_owned()
        }
    };
    let mut items = vec![
        command(t, "hist-export-btn", "Export history…", "", |s, _| {
            s.history_export = Some(crate::pages::extra_modals::default_export_state());
            s.load_archive();
        }),
        command(
            t,
            "hist-open-folder",
            "Open recordings folder",
            "",
            |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.open_recordings_folder();
                }
            },
        ),
        separator(t, "hist-menu-sep-1"),
        command(
            t,
            "hist-filter-all",
            mark(s.history_source_filter.is_none(), "Show everything"),
            "",
            |s, _| {
                s.history_source_filter = None;
                history_panel::requery(s);
            },
        ),
    ];
    for source in ["dictation", "meeting", "upload"] {
        let on = s.history_source_filter.as_deref() == Some(source);
        let words = format!("{} only", history_panel::source_name(source));
        items.push(command(
            t,
            format!("hist-filter-{source}"),
            mark(on, &words),
            "",
            move |s, _| {
                s.history_source_filter = Some(source.to_owned());
                history_panel::requery(s);
            },
        ));
    }
    items.push(command(
        t,
        "hist-star-filter",
        mark(s.history_starred_only, "Starred only"),
        "",
        |s, _| {
            s.history_starred_only = !s.history_starred_only;
            history_panel::requery(s);
        },
    ));
    items.push(separator(t, "hist-menu-sep-2"));
    items.push(command(
        t,
        "hist-clear-local-btn",
        "Clear history…",
        "",
        |s, _| {
            s.confirm_dialog = Some(ConfirmDialogState {
                title: "Clear all local history?".into(),
                message: "This removes all local transcripts. History on paired computers is kept."
                    .into(),
                confirm_label: "Clear Local History".into(),
                danger: true,
                action: ConfirmAction::ClearLocalHistory {
                    delete_audio: false,
                },
            });
        },
    ));
    items
}

fn entry_items(s: &AppState, t: &Theme) -> Vec<El> {
    let id = &s.entry_menu.0;
    let archive = s.archive.as_ref().and_then(|r| r.as_ref().ok());
    let Some(entry) = s
        .history
        .iter()
        .chain(&s.retry_queue)
        .chain(archive.iter().flat_map(|a| &a.entries))
        .find(|e| e.id == *id)
        .cloned()
    else {
        return Vec::new();
    };
    let local = entry.origin_device_id.is_none();
    let mut items = Vec::new();
    if entry.source != "failed_recording" {
        let words = entry.text.clone();
        items.push(command(t, "entry-copy", "Copy", "", move |s, tx| {
            s.copy_text("entry-copy", words.clone(), tx);
        }));
        if !entry.raw_text.trim().is_empty() {
            let words = entry.raw_text.clone();
            items.push(command(
                t,
                "entry-copy-original",
                "Copy original",
                "",
                move |s, tx| s.copy_text("entry-copy", words.clone(), tx),
            ));
        }
    }
    if let Some(reference) = entry.reference.clone() {
        items.push(command(
            t,
            "entry-copy-ref",
            format!("Copy reference ({reference})"),
            "",
            move |s, tx| s.copy_text("entry-copy", reference.clone(), tx),
        ));
    }
    if local {
        let original = entry.version == Some(TranscriptVersion::Original);
        if !entry.raw_text.trim().is_empty() && (entry.cleaned_up || entry.ai_text.is_some()) {
            let id = entry.id.clone();
            let version = if original {
                TranscriptVersion::Ai
            } else {
                TranscriptVersion::Original
            };
            items.push(command(
                t,
                "entry-version",
                if original {
                    "Use AI version"
                } else {
                    "Undo AI edit"
                },
                "",
                move |s, _| {
                    use_version(s, &id, version);
                },
            ));
        }
        let (id, starred) = (entry.id.clone(), entry.starred);
        items.push(command(
            t,
            "entry-star",
            if starred { "Remove star" } else { "Star" },
            "",
            move |s, _| {
                let patch = UiHistoryEntryPatch {
                    starred: Some(!starred),
                    ..Default::default()
                };
                change_entry(s, &id, patch);
            },
        ));
    }
    if local {
        let open = entry.clone();
        items.push(command(
            t,
            "entry-notes",
            if entry.annotations.is_some() {
                "Agent Notes…"
            } else {
                "Add Agent Note…"
            },
            "",
            move |s, _| s.open_history_entry(open.clone()),
        ));
    }
    if let Some(path) = entry.audio_path.clone() {
        items.push(command(
            t,
            "entry-folder",
            "Show in folder",
            "",
            move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.show_file(path.clone().into());
                }
            },
        ));
    }
    items.push(separator(t, "entry-sep"));
    let label = if s.asks_before_deleting_entry(&entry) {
        "Delete…"
    } else {
        "Delete"
    };
    items.push(command(t, "entry-delete", label, "", move |s, tx| {
        history_panel::delete(s, &entry, tx);
    }));
    items
}

/// Choose which of an entry's two texts History, search and exports use.
pub fn use_version(s: &mut AppState, id: &str, version: TranscriptVersion) {
    let patch = UiHistoryEntryPatch {
        version: Some(version),
        ..Default::default()
    };
    change_entry(s, id, patch);
}

/// Save a change to a History entry, or make it in the sample list.
fn change_entry(s: &mut AppState, id: &str, patch: UiHistoryEntryPatch) {
    if let Some(b) = s.backend.clone() {
        b.update_history_entry(id.to_owned(), patch);
    } else if let Some(entry) = s.history.iter_mut().find(|e| e.id == id) {
        entry.starred = patch.starred.unwrap_or(entry.starred);
        entry.version = patch.version.or(entry.version);
    }
}

fn past_meeting_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mut items = vec![command(t, "sb-mtg-refresh", "Refresh", "", |s, _| {
        if let Some(b) = s.backend.clone() {
            b.refresh_meetings();
        }
    })];
    if meeting::finished_here(s).next().is_some() {
        items.push(command(
            t,
            "sb-mtg-export",
            "Export past meetings…",
            "",
            |s, _| meeting::open_archive_export(s),
        ));
        items.push(separator(t, "sb-mtg-sep"));
        items.push(command(
            t,
            "sb-mtg-clear",
            "Clear past meetings…",
            "",
            |s, _| meeting::ask_to_clear(s),
        ));
    }
    items
}

fn profile_items(s: &AppState, t: &Theme) -> Vec<El> {
    let id = s.profile_menu.0.clone();
    let chosen = s.start_profile_id() == id;
    let use_id = if chosen { String::new() } else { id.clone() };
    let edit_id = id.clone();
    vec![
        command(
            t,
            "profile-use",
            if chosen {
                "Go back to plain dictation"
            } else {
                "Use for Start and the record shortcut"
            },
            "",
            move |s, _| s.choose_start_profile(&use_id),
        ),
        command(
            t,
            "profile-edit",
            if id == "standard-cleanup" {
                "Cleanup settings…"
            } else {
                "Edit this profile…"
            },
            "",
            move |s, _| match s.profiles.iter().find(|p| p.id == edit_id) {
                Some(p) => {
                    s.profile_editor = Some(crate::pages::extra_modals::edit_profile_state(p));
                }
                None => crate::pages::settings::open_page(s, SettingsPage::Profiles),
            },
        ),
        command(
            t,
            "profile-record-once",
            "Record once with this profile",
            "",
            move |s, tx| {
                if let Some(b) = s.backend.clone() {
                    b.start_dictation(Some(id.clone()));
                } else {
                    s.dispatch_toggle_dictation(tx);
                }
            },
        ),
    ]
}

fn capture_delay_items(s: &AppState, t: &Theme) -> Vec<El> {
    [0u8, 1, 2, 3, 5, 10]
        .into_iter()
        .map(|seconds| {
            choice(
                t,
                format!("wt-delay-{seconds}"),
                &walkthrough::delay_label(seconds),
                s.walkthrough_ui.capture_delay_secs == seconds,
            )
            .on_press(move |s: &mut AppState| {
                s.menu = None;
                s.walkthrough_ui.capture_delay_secs = seconds;
                walkthrough::persist_walkthrough_prefs(s);
            })
        })
        .collect()
}

/// The agents that can write a walkthrough up. Picking one asks for a write-up.
fn writer_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mut writers = vec!["claude_code", "codex", "opencode_cli"];
    if s.settings.remote_paired_host.is_some() || s.walkthrough_ui.writer_agent == "remote_host" {
        writers.push("remote_host");
    }
    writers
        .into_iter()
        .map(|id| {
            let mut label = walkthrough::agent_display_label(id);
            if !walkthrough::writer_installed(s, id) {
                label.push_str("  ·  Not installed");
            }
            choice(
                t,
                format!("wt-writer-{id}"),
                &label,
                s.walkthrough_ui.writer_agent == id,
            )
            .on_press(move |s: &mut AppState| {
                s.menu = None;
                s.walkthrough_ui.writer_agent = id.to_owned();
                walkthrough::persist_walkthrough_prefs(s);
                if !s.settings.walkthrough_ai_writeup {
                    walkthrough::set_ai_writeup(s, true);
                }
            })
        })
        .collect()
}

fn style_items(s: &AppState, t: &Theme) -> Vec<El> {
    let styles = s.wt_deep.effective_styles();
    let current =
        style_for_instructions(&s.walkthrough_ui.writeup_prompt.text, styles).map(|st| &st.id);
    let mut items: Vec<El> = styles
        .iter()
        .enumerate()
        .map(|(at, style)| {
            // The first style is the default, which saves as an empty prompt.
            let words = if at == 0 {
                String::new()
            } else {
                style.instructions.clone()
            };
            choice(
                t,
                format!("wt-style-{}", style.id),
                &style.name,
                current == Some(&style.id),
            )
            .on_press(move |s: &mut AppState| {
                s.menu = None;
                s.walkthrough_ui.writeup_prompt = TextEdit::new(&words);
                if let Some(b) = s.backend.clone() {
                    b.edit_walkthrough_prompt(
                        PromptEdit::Use {
                            instructions: words.clone(),
                        },
                        false,
                        None,
                    );
                }
            })
        })
        .collect();
    if current.is_none() {
        items.push(
            choice(t, "wt-style-own", "Your own", true).on_press(|s: &mut AppState| s.menu = None),
        );
    }
    items.push(separator(t, "wt-style-sep"));
    items.push(command(
        t,
        "wt-style-edit",
        "Edit the prompt…",
        "",
        |s, _| {
            walkthrough::edit_prompt(s);
        },
    ));
    items.push(command(t, "wt-style-new", "New style…", "", |s, _| {
        walkthrough::new_style(s);
    }));
    items
}

fn copy_items(s: &AppState, t: &Theme) -> Vec<El> {
    let current = parse_copy_format(&s.settings.walkthrough_default_export);
    walkthrough::COPY_ON_FINISH
        .into_iter()
        .map(|(format, id, label)| {
            choice(t, format!("wt-def-copy-{id}"), label, current == format).on_press(
                move |s: &mut AppState| {
                    s.menu = None;
                    s.settings.walkthrough_default_export = id.to_owned();
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        walkthrough_default_export: Some(id.to_owned()),
                        ..Default::default()
                    });
                },
            )
        })
        .collect()
}

fn review_copy_items(s: &AppState, t: &Theme) -> Vec<El> {
    let usual = parse_copy_format(&s.settings.walkthrough_default_export);
    walkthrough::COPY_ON_FINISH
        .into_iter()
        .map(|(format, id, label)| {
            choice(t, format!("wt-copy-as-{id}"), label, usual == format).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    s.menu = None;
                    walkthrough_review::copy_as(s, format, tx);
                },
            )
        })
        .collect()
}

/// The write-ups of the walkthrough on show, newest first.
fn version_items(s: &AppState, t: &Theme) -> Vec<El> {
    let Some(detail) = &s.selected_walkthrough else {
        return Vec::new();
    };
    let shown = active_writeup_version(detail);
    detail_versions(detail)
        .iter()
        .enumerate()
        .skip(1)
        .rev()
        .map(|(place, each)| {
            let version = each.version;
            choice(
                t,
                format!("wt-version-{version}"),
                &format!("Version {place} · {}", each.style),
                version == shown,
            )
            .on_press(move |s: &mut AppState| {
                s.menu = None;
                walkthrough_review::show_version(s, version);
            })
        })
        .collect()
}

/// What else can be done with the walkthrough on show.
/// Meeting options the Python app had no room for on its panel.
fn meeting_items(s: &AppState, t: &Theme) -> Vec<El> {
    let mut items = vec![
        command(t, "mtg-mic-picker", "Microphone…", "", |s, _| {
            s.open_menu(DropdownMenu::MeetingMic, "mtg-more");
        }),
        command(
            t,
            "mtg-sys-loopback-sw",
            if s.mtg_deep.capture_system_audio {
                "✓ Record system audio"
            } else {
                "Record system audio"
            },
            "",
            |s, _| s.mtg_deep.capture_system_audio = !s.mtg_deep.capture_system_audio,
        ),
        separator(t, "mtg-more-sep-1"),
        command(
            t,
            "mtg-test-conn-btn",
            "Test the notes model",
            "",
            |s, _| {
                if let Some(b) = s.backend.clone() {
                    s.mtg_deep.connection_testing = true;
                    b.test_meeting_connection();
                }
            },
        ),
        command(
            t,
            "mtg-agent-conn-btn",
            "Agent connection…",
            "",
            |s, _| {
                meeting_setup::open_agent_connection(s);
            },
        ),
        command(
            t,
            "mtg-agent-mcp-settings",
            "Agent permissions",
            "",
            |s, _| {
                settings::open_page(s, SettingsPage::Mcp);
            },
        ),
        command(
            t,
            "mtg-open-settings-btn",
            "Meeting settings",
            "",
            |s, _| {
                settings::open_page(s, SettingsPage::MeetingInsights);
            },
        ),
        separator(t, "mtg-more-sep-2"),
        command(
            t,
            "mtg-check-recovery-btn",
            "Look for unfinished meetings",
            "",
            |s, tx| {
                if let Some(b) = s.backend.clone() {
                    s.mtg_deep.recovery.scanning = true;
                    b.list_recoverable_meetings();
                    s.toast("Looking for unfinished meetings…", ToastTone::Info, tx);
                }
            },
        ),
    ];
    if meeting::finished_here(s).next().is_some() {
        items.push(command(
            t,
            "mtg-archive-export-btn",
            "Export past meetings…",
            "",
            |s, _| meeting::open_archive_export(s),
        ));
        items.push(command(
            t,
            "mtg-clear-past-btn",
            "Clear past meetings…",
            "",
            |s, _| meeting::ask_to_clear(s),
        ));
    }
    items
}

fn meeting_reader_items(s: &AppState, t: &Theme) -> Vec<El> {
    let Some(detail) = &s.selected_meeting else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let read_only = detail.origin_device_name.is_some();
    if !read_only {
        items.push(command(t, "mtg-ed-edit", "Edit meeting…", "", |s, _| {
            meeting_reader::edit(s, ReaderEditorMode::Edit);
        }));
        items.push(command(t, "mtg-ed-agent", "Agent notes…", "", |s, _| {
            meeting_reader::edit(s, ReaderEditorMode::Agent);
        }));
        items.push(command(t, "mtg-rename-title-btn", "Rename", "", |s, _| {
            meeting_reader::start_rename(s);
        }));
        items.push(command(
            t,
            "mtg-rerun-speakers",
            "Re-run speakers",
            "",
            meeting_reader::rerun_speakers,
        ));
        if detail.has_audio || detail.has_recording_folder || detail.audio_path.is_some() {
            items.push(command(
                t,
                "mtg-open-folder",
                "Show in folder",
                "",
                |s, _| {
                    meeting_reader::open_folder(s);
                },
            ));
        }
        items.push(separator(t, "mtg-reader-sep-1"));
    }
    for (format, key, label) in meeting_reader::SAVE_AS {
        items.push(command(t, key, label, "", move |s, tx| {
            meeting_reader::save_as(s, format, tx);
        }));
    }
    items.push(separator(t, "mtg-reader-sep-2"));
    let asks = s
        .selected_meeting
        .as_ref()
        .is_none_or(|m| s.asks_before_deleting_meeting(m));
    let label = if asks { "Delete…" } else { "Delete" };
    items.push(command(t, "mtg-del", label, "", |s, tx| {
        meeting_reader::delete(s, tx);
    }));
    items
}

fn review_items(s: &AppState, t: &Theme) -> Vec<El> {
    use WalkthroughDocumentAction::{OpenMarkdown, OpenWord, Reveal};
    let Some(on) = walkthrough_review::shown(s) else {
        return Vec::new();
    };
    let (first, again) = if on.written {
        ("Redo AI write-up", "Redo")
    } else {
        ("Write up with AI", "Write up")
    };
    let mut items = vec![
        command(t, "wt-more-word", "Open Word document", "", |s, _| {
            walkthrough_review::open_document(s, OpenWord);
        })
        .drag_out(|s: &AppState| {
            let path = s.wt_deep.review_docx_path.as_ref();
            path.map(|path| DragItem::new().file(path))
        }),
        command(t, "wt-more-md", "Open Markdown", "", |s, _| {
            walkthrough_review::open_document(s, OpenMarkdown);
        })
        .drag_out(|s: &AppState| {
            let path = s.wt_deep.review_md_path.as_ref();
            path.map(|path| DragItem::new().file(path))
        }),
        command(t, "wt-more-reveal", "Show in folder", "", |s, _| {
            walkthrough_review::open_document(s, Reveal);
        }),
        command(t, "wt-send-item", "Send to…", "", |s, _| {
            walkthrough_review::toggle_send(s);
        }),
        separator(t, "wt-more-sep-1"),
    ];
    for (format, key, label) in [
        ("pdf", "wt-exp-v-pdf", "Export PDF…"),
        ("docx", "wt-exp-v-docx", "Export Word…"),
        ("markdown", "wt-exp-v-markdown", "Export Markdown…"),
    ] {
        items.push(command(t, key, label, "", move |s, tx| {
            walkthrough_review::export_as(s, format, tx);
        }));
    }
    items.push(separator(t, "wt-more-sep-2"));
    items.push(command(t, "wt-more-redo", first, "", |s, tx| {
        walkthrough_review::redo(s, None, tx);
    }));
    for style in s.wt_deep.effective_styles() {
        let words = (style.name.clone(), style.instructions.clone());
        items.push(command(
            t,
            format!("wt-redo-st-{}", style.id),
            format!("{again} as {}", style.name),
            "",
            move |s, tx| walkthrough_review::redo(s, Some(words.clone()), tx),
        ));
    }
    items.push(command(
        t,
        "wt-more-redo-prompt",
        format!("{again} with a new prompt…"),
        "",
        |s, _| walkthrough_review::redo_with_prompt(s),
    ));
    items.push(separator(t, "wt-more-sep-3"));
    items.push(command(
        t,
        "wt-more-library",
        "Walkthrough library…",
        "",
        |s, _| {
            walkthrough::open_library(s);
        },
    ));
    items.push(command(t, "wt-more-del", "Delete…", "", |s, _| {
        walkthrough_review::ask_to_delete(s);
    }));
    items
}

fn language_items(s: &AppState, t: &Theme) -> Vec<El> {
    let options = if s.settings.language_options.is_empty() {
        ["auto", "en", "es", "de", "fr"].map(String::from).to_vec()
    } else {
        s.settings.language_options.clone()
    };
    let current = if s.settings.active_language.is_empty() {
        &s.settings.language
    } else {
        &s.settings.active_language
    };
    options
        .into_iter()
        .map(|code| {
            let label = ow_core::catalog::language_label(&code);
            choice(t, format!("lang-{code}"), &label, *current == code).on_press(
                move |s: &mut AppState| {
                    s.menu = None;
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        active_language: Some(code.clone()),
                        language: Some(code.clone()),
                        ..Default::default()
                    });
                },
            )
        })
        .collect()
}

fn look_items(s: &AppState, t: &Theme) -> Vec<El> {
    crate::looks::ALL_LOOKS
        .into_iter()
        .map(|(look, key, name)| {
            choice(t, format!("look-{key}"), name, s.look == look).on_press(
                move |s: &mut AppState| {
                    s.look = look;
                    s.menu = None;
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        overlay_look: Some(key.to_string()),
                        ..Default::default()
                    });
                },
            )
        })
        .collect()
}

/// The values of a drop-down that brought its own.
fn own_items(t: &Theme, list: &crate::state::ChoiceMenu) -> Vec<El> {
    list.options
        .iter()
        .map(|(value, label)| {
            let (picked, pick) = (value.clone(), list.pick.clone());
            choice(t, format!("pick-{value}"), label, *value == list.current).on_press(
                move |s: &mut AppState| {
                    s.menu = None;
                    pick(s, &picked);
                },
            )
        })
        .collect()
}

/// One value of a drop-down list.
fn choice(t: &Theme, key: impl Into<String>, label: &str, selected: bool) -> El {
    row()
        .key(key.into())
        .role("menuitemradio")
        .label(label.to_string())
        .checked(selected)
        .focus_selected(selected)
        .focusable(true)
        .press_on_return()
        .cursor(Cursor::Pointer)
        .w_full()
        .h(30.0)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .radius(4.0)
        .hover_fill(menu_hover(t))
        .focus_fill(menu_hover(t))
        .motion(MOTION_SNAP)
        .child(
            text(label.to_string())
                .key("label")
                .font(font(13.0, if selected { 600.0 } else { 450.0 }).lh(18.0))
                .color(t.text)
                .truncate()
                .a11y_hidden(),
        )
        .child(
            icon(&icons::CHECK, 14.0)
                .key("check")
                .color(t.text)
                .opacity(if selected { 1.0 } else { 0.0 })
                .a11y_hidden(),
        )
}

/// What Help > About shows.
#[must_use]
pub fn about_modal(t: &Theme) -> El {
    let body = col()
        .padding(20.0)
        .gap(8.0)
        .child(
            text(format!("RustyWhisper {}", env!("CARGO_PKG_VERSION")))
                .font(font(17.0, 700.0).lh(22.0))
                .color(t.text),
        )
        .child(
            text("Speech to text, walkthroughs and meeting notes. Recordings and transcripts stay on this computer unless you choose an online model.")
                .font(font(13.0, 420.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        );
    modal_shell_fit(
        t,
        "about",
        "About RustyWhisper",
        (420.0, 190.0),
        |s: &mut AppState, _| s.about_open = false,
        body,
    )
}
