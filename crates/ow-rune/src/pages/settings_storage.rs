//! The Settings pages about what is on disk: models and engines, folders, records kept for paired
//! computers, backups and saved keys.

use crate::icons;
use crate::pages::settings_automate::fmt_bytes;
use crate::pages::settings_kit::Kit;
use crate::pages::settings_pages::save;
use crate::state::{AppState, SettingsPage, ToastTone};
use crate::state_remote::{HostFolderEditorState, RemoteHostPrefsPatch};
use crate::state_settings::{FolderPickTarget, PendingFolderChange, ProgramPickTarget};
use crate::theme::{Theme, blend, font};
use crate::widgets::{
    badge, danger_button, icon_button, pill_button, search_field, single_line_input, small_switch,
    switch,
};
use chrono::{Datelike, Days, Local, NaiveDate, TimeZone, Utc};
use ow_app::controller::{UiAppSettingsPatch, UiSpeechModelInfo};
use ow_app::runtime_discovery::UiComponentInfo;
use ow_db::BackupFrequency;
use ow_remote::host_folders::ComputerFolder;
use rune::{Color, Cursor, El, Icon, TextEdit, Tx, col, el, icon, row, text, text_input};

// -----------------------------------------------------------------------------
// Pieces the pages share
// -----------------------------------------------------------------------------

/// A box of rows with a line between them, as wide as its tile.
fn listing(kit: &Kit, rows: Vec<El>) -> El {
    let mut list = col()
        .w_full()
        .radius(9.0)
        .fill(kit.t.field)
        .border(1.0, kit.t.border);
    for (place, line) in rows.into_iter().enumerate() {
        if place > 0 {
            list = list.child(el().w_full().h(1.0).fill(kit.t.border));
        }
        list = list.child(line);
    }
    list
}

/// A name over a line about it, with a control at the right.
fn setting_row(kit: &Kit, name: &str, detail: &str, control: El) -> El {
    row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(14.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(name.to_owned())
                        .w_full()
                        .wrap()
                        .font(font(13.0, 600.0).lh(18.0))
                        .color(kit.t.text),
                )
                .child(kit.note(detail)),
        )
        .child(control)
}

/// Where something is kept: its name and size, the path, and what can be done with it.
struct Place<'a> {
    mark: Option<&'static Icon>,
    name: &'a str,
    detail: &'a str,
    tags: Vec<El>,
    path: String,
    buttons: Vec<El>,
}

fn place_row(kit: &Kit, place: Place) -> El {
    let t = kit.t;
    let line = |left: El, right: Vec<El>| {
        row()
            .flex_wrap()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(left.grow(1.0).min_w(142.0).truncate())
            .children(right)
    };
    row()
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(12.0)
        .children(
            place
                .mark
                .map(|mark| icon(mark, 17.0).color(icons::tint(t, mark, t.muted))),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .child(line(
                    text(place.name.to_owned())
                        .font(font(13.0, 600.0).lh(18.0))
                        .color(t.text),
                    place.tags,
                ))
                .children((!place.detail.is_empty()).then(|| kit.note(place.detail)))
                .child(line(
                    text(place.path)
                        .font(font(12.0, 420.0).lh(17.0))
                        .color(t.muted)
                        .selectable(true),
                    place.buttons,
                )),
        )
}

/// A few muted words beside a badge.
fn aside(t: &Theme, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(12.0, 500.0).lh(16.0))
        .color(t.muted)
}

fn quiet(t: &Theme, words: impl Into<String>) -> El {
    badge(words, t.muted, t.border)
}

fn count(n: usize, one: &str, many: &str) -> String {
    match n {
        0 => format!("No {many}"),
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    }
}

// -----------------------------------------------------------------------------
// Save folders
// -----------------------------------------------------------------------------

/// The row of one save folder, or of the main one that holds the others.
fn folder_row(
    kit: &Kit,
    kind: &'static str,
    label: &'static str,
    (mark, name, detail): (Option<&'static Icon>, &str, &str),
    (path, custom): (String, bool),
    mut tags: Vec<El>,
) -> El {
    let t = kit.t;
    tags.insert(
        0,
        if custom {
            badge("Custom", t.accent_soft, t.tint)
        } else {
            quiet(t, "Default")
        },
    );
    let opened = path.clone();
    let reset = pill_button(t, format!("sf-def-{kind}"), "Reset", None, false).h(28.0);
    place_row(
        kit,
        Place {
            mark,
            name,
            detail,
            tags,
            path: if path.is_empty() {
                "Checking…".into()
            } else {
                path
            },
            buttons: vec![
                kit.button(format!("sf-pick-{kind}"), "Change…", move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_folder(FolderPickTarget::SaveFolder {
                            kind: kind.to_owned(),
                            label: label.to_owned(),
                        });
                    }
                })
                .h(28.0),
                kit.button(format!("sf-open-{kind}"), "Open folder", move |s, _| {
                    if let Some(b) = s.backend.clone()
                        && !opened.is_empty()
                    {
                        b.open_saved_folder(opened.clone());
                    }
                })
                .h(28.0),
                if custom {
                    reset.on_press(move |s: &mut AppState| {
                        s.set_deep.pending_folder_change = Some(PendingFolderChange {
                            kind: kind.to_owned(),
                            label: label.to_owned(),
                            path: String::new(),
                        });
                    })
                } else {
                    reset.opacity(0.5).disabled(true)
                },
            ],
        },
    )
}

#[must_use]
pub fn folders(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let saved = s.save_folders.as_ref();
    let moved = saved.is_some_and(|all| !all.main.is_empty());
    let main = saved.map_or_else(String::new, |all| {
        if moved {
            all.main.clone()
        } else {
            all.data_root.clone()
        }
    });
    let each = [
        (
            "recordings",
            "Dictation recordings",
            &icons::MIC,
            "Saved WAV audio files from Quick Record dictations.",
            ["recording", "recordings"],
        ),
        (
            "meetings",
            "Meeting recordings",
            &icons::USERS,
            "Audio saved for recorded Meeting Mode sessions.",
            ["meeting", "meetings"],
        ),
        (
            "captures",
            "Walkthroughs & screenshots",
            &icons::FILE_TEXT,
            "Walkthrough documents, screenshots, and standalone screen captures.",
            ["item", "items"],
        ),
    ]
    .into_iter()
    .map(|(kind, label, mark, detail, [one, many])| {
        let info = saved.and_then(|all| all.folders.iter().find(|f| f.kind == kind));
        folder_row(
            kit,
            kind,
            label,
            (Some(mark), label, detail),
            (
                info.map(|f| f.path.clone()).unwrap_or_default(),
                info.is_some_and(|f| f.source == "custom"),
            ),
            info.map_or_else(Vec::new, |f| {
                vec![
                    aside(t, count(f.items, one, many)),
                    quiet(t, fmt_bytes(f.bytes)),
                ]
            }),
        )
    })
    .collect();
    col()
        .child(
            kit.tile(
                &icons::HARD_DRIVE,
                "Main save folder",
                "Choose one folder for all local recordings, meetings, and walkthroughs. Leave on default to store them inside RustyWhisper's data folder.",
            )
            .below(listing(
                kit,
                vec![folder_row(
                    kit,
                    "main",
                    "Main Save Folder",
                    (None, "Save location", ""),
                    (main, moved),
                    Vec::new(),
                )],
            ))
            .el(),
        )
        .child(
            kit.tile(
                &icons::FILE_TEXT,
                "Individual folders",
                "Override where dictation recordings, meetings, or walkthroughs are saved independently.",
            )
            .below(listing(kit, each))
            .el(),
        )
        .children((!s.client_only).then(|| {
            kit.tile(
                &icons::SERVER,
                "Host Mode client folders",
                "When sharing this computer as a host, you can set a main save folder for all paired clients and override save locations for individual clients.",
            )
            .below(row().child(kit.go(
                "sf-host-folders",
                "Manage host client folders…",
                SettingsPage::HostMode,
            )))
            .el()
        }))
}

// -----------------------------------------------------------------------------
// Host Mode
// -----------------------------------------------------------------------------

fn load_host_records(s: &mut AppState) {
    s.rem_deep.host_folders_loading = true;
    s.rem_deep.host_storage_loading = true;
    if let Some(b) = s.backend.clone() {
        b.get_host_folders();
        b.get_host_storage();
        b.load_remote_host_prefs();
    }
}

fn patch_host(s: &mut AppState, patch: RemoteHostPrefsPatch) {
    if let Some(b) = s.backend.clone() {
        b.patch_remote_host_prefs(patch);
    }
}

#[must_use]
pub fn host_mode(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    if s.client_only {
        return col().child(
            kit.note("This edition uses another computer's engine, so it can't be a host."),
        );
    }
    let remote = s.remote_status.as_ref();
    let sharing = remote.is_some_and(|r| r.host_mode_enabled);
    let clients = remote.map_or(0, |r| r.connected_clients.len());
    let prefs = &s.rem_deep.host_prefs;
    let kept = s.rem_deep.host_folders.as_ref();
    let records: usize = kept.map_or(0, |f| f.computers.iter().map(|c| c.records).sum());
    let bytes: u64 = kept.map_or(0, |f| f.computers.iter().map(|c| c.bytes).sum());
    let paired = kept.map_or(clients, |f| f.computers.iter().filter(|c| c.paired).count());
    let ai = prefs.text_cleanup
        || prefs.fast_judgments
        || prefs.walkthrough_writeup
        || prefs.meeting_ai
        || prefs.agent_ask;

    let mut can = row().w_full().gap(6.0).flex_wrap();
    for (name, on) in [
        ("Record storage", prefs.keep_records),
        ("Model downloads", prefs.model_management),
        ("Shared AI", ai),
        (
            "Pairing code",
            remote.is_some_and(|r| r.active_pairing_code.is_some()),
        ),
    ] {
        let words = format!("{name} · {}", if on { "On" } else { "Off" });
        can = can.child(if on {
            badge(words, t.accent_soft, t.tint)
        } else {
            quiet(t, words)
        });
    }
    let limit = match prefs.max_storage_gb {
        0 => "no host limit set".to_owned(),
        gb => format!("of {gb} GB allowed"),
    };
    let mut numbers = row().flex_wrap().w_full().gap(8.0);
    for (name, value, under) in [
        (
            "Paired clients",
            paired.to_string(),
            match clients {
                0 => "none connected".to_owned(),
                n => format!("{n} connected"),
            },
        ),
        (
            "Stored records",
            records.to_string(),
            "across paired clients".to_owned(),
        ),
        ("Client storage", fmt_bytes(bytes), limit),
    ] {
        numbers = numbers.child(
            col()
                .flex_basis(0.0)
                .grow(1.0)
                .min_w(136.0)
                .px(12.0)
                .py(9.0)
                .gap(1.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(text(name).font(font(12.0, 600.0).lh(16.0)).color(t.muted))
                .child(text(value).font(font(18.0, 700.0).lh(24.0)).color(t.text))
                .child(kit.note(under)),
        );
    }
    let hides = s.set_deep.core_on("remote_host_hide_stats_names");
    let overview = kit
        .tile(
            &icons::SERVER,
            "Host overview",
            "Live sharing status, network addresses, active capabilities, and storage summary.",
        )
        .below(
            row()
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(8.0)
                .center_y()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(4.0)
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    el().size(7.0, 7.0)
                                        .radius(4.0)
                                        .fill(if sharing { t.green } else { t.off }),
                                )
                                .child(
                                    text(if sharing {
                                        "Sharing this computer"
                                    } else {
                                        "Not sharing"
                                    })
                                    .font(font(13.0, 600.0).lh(18.0))
                                    .color(t.text),
                                ),
                        )
                        .child(kit.note(match remote.filter(|_| sharing) {
                            Some(r) => format!("Listening on port {}.", r.host_bind_port),
                            None => "Turn on sharing to let paired computers use this computer's speech engine and storage.".into(),
                        })),
                )
                .child(if sharing {
                    badge("On", t.green_text, t.green_wash)
                } else {
                    quiet(t, "Off")
                }),
        )
        .below(can)
        .below(numbers)
        .below(listing(
            kit,
            vec![setting_row(
                kit,
                "Hide device names in shared stats",
                "Show numbered labels for other devices in Connected host stats. Names stay visible on this host.",
                switch(
                    t,
                    "set-remote_host_hide_stats_names",
                    "Hide device names in shared stats",
                    hides,
                    move |s, _| s.save_core("remote_host_hide_stats_names", !hides),
                ),
            )],
        ))
        .below(
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .child(
                    pill_button(
                        t,
                        "set-remote-host",
                        if sharing { "Stop sharing" } else { "Start sharing" },
                        None,
                        !sharing,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_remote_host_mode(!sharing);
                        }
                    }),
                )
                .child(kit.button("set-host-dashboard", "Host dashboard", |s, _| {
                                        s.switch_window_mode(crate::app_models::WindowMode::Host);
                }))
                .child(kit.go(
                    "set-host-sharing",
                    "Sharing & AI settings…",
                    SettingsPage::RemoteEngine,
                ))
                .child(kit.button("set-host-recover-open", "Recover records…", |s, _| {
                    s.rem_deep.recover_modal.open = true;
                    s.rem_deep.recover_modal.error = None;
                    s.rem_deep.recover_modal.owner_id = None;
                    s.rem_deep.recover_modal.device_id = None;
                    load_host_records(s);
                }))
                .child(kit.button(
                    "set-host-folders-refresh",
                    if s.rem_deep.host_folders_loading {
                        "Refreshing…"
                    } else {
                        "Refresh"
                    },
                    |s, _| load_host_records(s),
                )),
        )
        .el();
    col().child(overview).children(host_records(kit))
}

/// How much paired computers may keep here, and where each one's files are.
#[must_use]
pub fn host_records(kit: &Kit) -> [El; 2] {
    let (s, t) = (kit.s, kit.t);
    let prefs = &s.rem_deep.host_prefs;
    let keep = prefs.keep_records;
    let limits = kit
        .tile(
            &icons::HARD_DRIVE,
            "Storage limits",
            "How much disk space paired computers may use here.",
        )
        .below(listing(
            kit,
            vec![
                setting_row(
                    kit,
                    "Keep records for paired computers",
                    "Allow paired computers to store dictations, meetings, and walkthroughs on this host.",
                    switch(
                        t,
                        "set-host-keep-rec-sw",
                        "Keep records for paired computers",
                        keep,
                        move |s, _| {
                            s.rem_deep.host_prefs.keep_records = !keep;
                            patch_host(
                                s,
                                RemoteHostPrefsPatch {
                                    keep_records: Some(!keep),
                                    ..Default::default()
                                },
                            );
                        },
                    ),
                ),
                setting_row(
                    kit,
                    "Total client storage limit",
                    "Cap total disk space across all paired clients combined, in GB (0 = Unlimited).",
                    kit.number(
                        "set-host-max-gb",
                        "Total client storage limit",
                        prefs.max_storage_gb,
                        (0..=100_000, 1),
                        keep,
                        |s, gb| {
                            s.rem_deep.host_prefs.max_storage_gb = gb;
                            patch_host(
                                s,
                                RemoteHostPrefsPatch {
                                    max_storage_gb: Some(gb),
                                    ..Default::default()
                                },
                            );
                        },
                    ),
                ),
                setting_row(
                    kit,
                    "Per-client storage limit",
                    "Cap disk space any single paired computer may store on this host, in GB (0 = Unlimited).",
                    kit.number(
                        "set-host-client-gb",
                        "Per-client storage limit",
                        prefs.max_client_storage_gb,
                        (0..=100_000, 1),
                        keep,
                        |s, gb| {
                            s.rem_deep.host_prefs.max_client_storage_gb = gb;
                            patch_host(
                                s,
                                RemoteHostPrefsPatch {
                                    max_client_storage_gb: Some(gb),
                                    ..Default::default()
                                },
                            );
                        },
                    ),
                ),
            ],
        ))
        .el();
    let kept = s.rem_deep.host_folders.as_ref();
    let main = kept.map(|f| f.main.clone()).unwrap_or_default();
    let (records, bytes) = kept.map_or((0, 0), |f| {
        f.computers
            .iter()
            .filter(|c| !c.custom)
            .fold((0, 0), |(n, size), c| (n + c.records, size + c.bytes))
    });
    let mut rows = vec![host_folder_row(
        kit,
        HostFolder {
            key: "main".into(),
            device: None,
            name: "Main client save folder".into(),
            detail: "Houses all paired clients' dictations, meetings, and walkthroughs. Clients given an individual folder below stay in their own location.".into(),
            folder: main.clone(),
            custom: !main.is_empty(),
            records,
            bytes,
        },
    )];
    if let Some(kept) = kept {
        rows.extend(kept.computers.iter().map(|computer| {
            host_folder_row(
                kit,
                HostFolder {
                    key: computer.device_id.clone(),
                    device: Some(computer.device_id.clone()),
                    name: computer.name.clone(),
                    detail: computer_note(computer, &kept.computers),
                    folder: computer.folder.clone(),
                    custom: computer.custom,
                    records: computer.records,
                    bytes: computer.bytes,
                },
            )
        }));
    }
    let mut clients = kit
        .tile(
            &icons::USERS,
            "Paired clients & per-client storage",
            "Stored records, folder locations and sizes for each computer.",
        )
        .below(listing(kit, rows));
    if kept.is_none_or(|f| f.computers.is_empty()) {
        clients = clients.below(kit.note("No computers are paired with this host yet. Share this computer's engine and pair a client to see its folders and usage here."));
    }
    if let Some((device, name, records)) = &s.rem_deep.delete_storage_confirm {
        let device = device.clone();
        clients = clients.below(
            row()
                .w_full()
                .px(12.0)
                .py(9.0)
                .gap(8.0)
                .center_y()
                .radius(9.0)
                .fill(blend(t.surface, t.red, 0.12))
                .border(1.0, blend(t.surface, t.red, 0.5))
                .child(
                    text(format!(
                        "Delete all {records} stored records from {name}? This cannot be undone."
                    ))
                    .font(font(13.0, 500.0).lh(18.0))
                    .color(t.text)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(kit.button("set-host-del-st-no", "Cancel", |s, _| {
                    s.rem_deep.delete_storage_confirm = None;
                }))
                .child(
                    danger_button(t, "set-host-del-st-yes", "Delete", None).on_press(
                        move |s: &mut AppState| {
                            s.rem_deep.delete_storage_confirm = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_host_storage(device.clone());
                            }
                        },
                    ),
                ),
        );
    }
    [limits, clients.el()]
}

struct HostFolder {
    key: String,
    /// The computer whose files these are, or none for the folder that holds everyone's.
    device: Option<String>,
    name: String,
    detail: String,
    folder: String,
    custom: bool,
    records: usize,
    bytes: u64,
}

fn computer_note(computer: &ComputerFolder, all: &[ComputerFolder]) -> String {
    let state = match &computer.assigned_to {
        _ if computer.paired => return count(computer.records, "record", "records"),
        Some(other) => format!(
            "Access given to {}",
            all.iter()
                .find(|c| &c.device_id == other)
                .map_or(other.as_str(), |c| &c.name)
        ),
        None => "No longer paired".into(),
    };
    let id: String = computer.device_id.chars().take(8).collect();
    format!(
        "{} · {state} · {id}",
        count(computer.records, "record", "records")
    )
}

fn host_folder_row(kit: &Kit, place: HostFolder) -> El {
    let t = kit.t;
    let HostFolder {
        key,
        device,
        name,
        detail,
        folder,
        custom,
        records,
        bytes,
    } = place;
    let edit = {
        let (device, name) = (device.clone(), name.clone());
        let now = if custom {
            folder.clone()
        } else {
            String::new()
        };
        move |s: &mut AppState, reset: bool| {
            s.rem_deep.folder_path_input = TextEdit::new(if reset { "" } else { &now });
            s.rem_deep.folder_editor = Some(HostFolderEditorState {
                device_id: device.clone(),
                computer_name: name.clone(),
                reset,
                affected_records: records,
                affected_bytes: bytes,
                busy: false,
                error: None,
            });
        }
    };
    let change = edit.clone();
    let mut buttons = vec![
        kit.button(
            format!("set-host-chg-{key}"),
            "Change folder…",
            move |s, _| {
                change(s, false);
            },
        )
        .h(28.0),
    ];
    if custom {
        buttons.push(
            kit.button(
                format!("set-host-rst-{key}"),
                "Reset to default",
                move |s, _| {
                    edit(s, true);
                },
            )
            .h(28.0),
        );
    }
    if let Some(device) = device.filter(|_| records > 0) {
        let gone = name.clone();
        buttons.push(
            danger_button(t, format!("set-host-del-{key}"), "Delete records", None)
                .h(28.0)
                .on_press(move |s: &mut AppState| {
                    s.rem_deep.delete_storage_confirm =
                        Some((device.clone(), gone.clone(), records));
                }),
        );
    }
    place_row(
        kit,
        Place {
            mark: None,
            name: &name,
            detail: &detail,
            tags: vec![
                if custom {
                    badge("Custom", t.accent_soft, t.tint)
                } else {
                    quiet(t, "Default")
                },
                quiet(t, fmt_bytes(bytes)),
            ],
            path: if folder.is_empty() {
                "Default (inside RustyWhisper's data folders)".into()
            } else {
                folder
            },
            buttons,
        },
    )
}

// -----------------------------------------------------------------------------
// API keys
// -----------------------------------------------------------------------------

/// A provider's name, the variable its key can come from instead, and what the key is for.
fn provider(id: &str) -> (&str, &'static str, &'static str) {
    match id {
        "openai" => (
            "OpenAI",
            "OPENAI_API_KEY",
            "Used for API transcription with OpenAI, OpenAI transcript cleanup and meeting intelligence, and fast judgments with OpenAI Decisions (choose OpenAI under Meeting Mode → Fast judgments).",
        ),
        "openrouter" => (
            "OpenRouter",
            "OPENROUTER_API_KEY",
            "Used for transcript cleanup, meeting intelligence and fast judgments through OpenRouter.",
        ),
        "anthropic" => (
            "Anthropic",
            "ANTHROPIC_API_KEY",
            "Used for transcript cleanup and meeting intelligence with Claude models.",
        ),
        "groq" => (
            "Groq",
            "GROQ_API_KEY",
            "Used for API transcription and transcript cleanup with Groq.",
        ),
        "opencode_go" => (
            "OpenCode Go",
            "OPENCODE_GO_API_KEY",
            "Used for transcript cleanup and meeting intelligence with an OpenCode Go plan.",
        ),
        "opencode_zen" => (
            "OpenCode Zen",
            "OPENCODE_ZEN_API_KEY",
            "Used for transcript cleanup and meeting intelligence with OpenCode Zen.",
        ),
        "assemblyai" => (
            "AssemblyAI",
            "ASSEMBLYAI_API_KEY",
            "Used for API transcription with AssemblyAI.",
        ),
        "cohere" => (
            "Cohere",
            "COHERE_API_KEY",
            "Used for API transcription with Cohere.",
        ),
        "google" | "gemini" => (
            "Google Gemini",
            "GEMINI_API_KEY",
            "Used for transcript cleanup and meeting intelligence with Gemini models.",
        ),
        "typesafe" => (
            "TypeSafe",
            "TYPESAFE_API_KEY",
            "Used for fast judgments with TypeSafe.",
        ),
        other => (other, "", "Used by the endpoint you added with this name."),
    }
}

#[must_use]
pub fn api_keys(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let chosen = s.api_key_provider.to_lowercase();
    let mut choices: Vec<(String, String)> = s
        .api_keys
        .iter()
        .map(|key| key.provider.clone())
        .chain([chosen.clone()])
        .map(|id| {
            let (name, variable, _) = provider(&id);
            let label = if variable.is_empty() {
                name.to_owned()
            } else {
                format!("{name} · {variable}")
            };
            (id, label)
        })
        .collect();
    choices.sort_by(|a, b| a.0.cmp(&b.0));
    choices.dedup_by(|a, b| a.0 == b.0);
    let saved = s
        .api_keys
        .iter()
        .find(|key| key.provider == chosen && key.configured);
    let status = match saved {
        Some(key) => row()
            .gap(6.0)
            .center_y()
            .child(icon(&icons::CHECK, 13.0).color(t.green_text))
            .child(
                text(format!("Key set ({}).", key.source))
                    .font(font(12.0, 600.0).lh(16.0))
                    .color(t.green_text),
            ),
        None => row()
            .gap(6.0)
            .center_y()
            .child(icon(&icons::WARNING, 13.0).color(t.amber_text))
            .child(
                text("No key set.")
                    .font(font(12.0, 600.0).lh(16.0))
                    .color(t.amber_text),
            ),
    };
    let masked = s.set_deep.api_key_masked;
    let testing = s.set_deep.api_key_verifying.as_deref() == Some(chosen.as_str());
    let typed = !s.api_key_input.text.trim().is_empty();
    let result = s.set_deep.api_key_verify_results.get(&chosen).map(|r| {
        let models = r
            .models_count
            .map(|n| format!(" · {n} models"))
            .unwrap_or_default();
        text(format!("{}{models}", r.message))
            .font(font(12.0, 500.0).lh(17.0))
            .color(if r.valid { t.green_text } else { t.red_text })
            .wrap()
            .w_full()
    });
    let (test, gone) = (chosen.clone(), chosen.clone());
    let take_away = danger_button(t, "set-apikey-remove", "Remove saved key", None);
    let save_key = pill_button(t, "set-apikey-save", "Save key", None, typed);
    let mut key_field = text_input(&s.api_key_input, font(13.0, 440.0).lh(18.0))
        .key("set-apikey-input")
        .label("API key")
        .single_line()
        .secure();
    if !masked {
        key_field = key_field.revealed(true);
    }
    let mut add = kit
        .tile(
            &icons::PLUS,
            "Add or replace a key",
            "Kept in your operating system's credential manager. You can also set the variable in your environment.",
        )
        .below(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .h(36.0)
                        .px(12.0)
                        .center_y()
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border_strong)
                        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
                        .child(
                            key_field
                                .no_focus_ring()
                                .grow(1.0)
                                .min_w(0.0)
                                .color(t.text)
                                .placeholder("Paste a key to save", t.faint)
                                .on_edit(|s: &mut AppState| &mut s.api_key_input),
                        ),
                )
                .child(
                    kit.button(
                        "set-apikey-mask",
                        if masked { "Show" } else { "Hide" },
                        |s, _| s.set_deep.api_key_masked = !s.set_deep.api_key_masked,
                    )
                    .h(36.0),
                ),
        )
        .below(
            row().flex_wrap()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(if typed {
                    save_key.on_press(|s: &mut AppState| {
                        let key = s.api_key_input.text.trim().to_owned();
                        if let Some(b) = s.backend.clone() {
                            b.save_api_key(s.api_key_provider.clone(), key);
                        }
                    })
                } else {
                    save_key.opacity(0.5).disabled(true)
                })
                .child(kit.button(
                    "set-apikey-test",
                    if testing { "Testing…" } else { "Test saved key" },
                    move |s, _| {
                        let base = s.set_deep.api_key_base_url.text.trim().to_owned();
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.api_key_verifying = Some(test.clone());
                            b.verify_api_key(test.clone(), (!base.is_empty()).then_some(base));
                        }
                    },
                ))
                .child(el().grow(1.0))
                .child(if saved.is_some() {
                    take_away.on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_api_key(gone.clone());
                        }
                    })
                } else {
                    take_away.opacity(0.5).disabled(true)
                }),
        );
    if let Some(result) = result {
        add = add.below(result);
    }
    add = add.below(kit.field(
        "Test against another address (optional)",
        single_line_input(
            t,
            "set-apikey-base",
            "http://127.0.0.1:11434/v1",
            &s.set_deep.api_key_base_url,
            |s| &mut s.set_deep.api_key_base_url,
        ),
    ));
    col()
        .child(
            kit.tile(
                &icons::KEY,
                "Credential",
                "Choose the provider whose key you want to save or test.",
            )
            .below(kit.choice_of(
                "set-apikey-provider",
                "Provider",
                choices,
                &chosen,
                true,
                |s, id| {
                    s.api_key_provider = id.to_owned();
                    s.api_key_input = TextEdit::new("");
                },
            ))
            .below(status)
            .below(kit.note(provider(&chosen).2))
            .el(),
        )
        .child(add.el())
}

// -----------------------------------------------------------------------------
// Models and engines
// -----------------------------------------------------------------------------

const FAMILY_DOTS: [u32; 6] = [0x38bdf8, 0xa78bfa, 0xfb7c5c, 0xfbbf24, 0xf472b6, 0x2dd4bf];

/// The engine that runs a model of this kind.
fn engine_name(backend: &str) -> &'static str {
    match backend {
        "parakeet" | "nemotron" => "NeMo-Speech",
        _ => "transcribe.cpp",
    }
}

/// Whether the model is a file on this computer, not a service.
fn is_local(model: &UiSpeechModelInfo) -> bool {
    !matches!(model.backend.as_str(), "openai_api" | "remote")
}

fn model_bytes(model: &UiSpeechModelInfo) -> u64 {
    model.storage_bytes.unwrap_or(model.size_mb * 1024 * 1024)
}

#[must_use]
pub fn models(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    if s.client_only {
        return col().child(
            kit.tile(
                &icons::DOWNLOAD,
                "Client edition",
                "Speech models run on your paired computer. Install the Full edition to run them directly on this one.",
            )
            .below(row().child(
                pill_button(t, "set-full-ed-dl", "Download Full edition", None, true).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.open_full_edition_download();
                        }
                    },
                ),
            ))
            .el(),
        );
    }
    let local: Vec<&UiSpeechModelInfo> = s.models.iter().filter(|m| is_local(m)).collect();
    let runtimes: Vec<&UiComponentInfo> = s
        .remote_extra
        .components
        .iter()
        .filter(|c| c.kind != "model")
        .collect();
    let installed = local.iter().filter(|m| m.installed).count();
    let used: u64 = local
        .iter()
        .filter(|m| m.installed)
        .map(|m| model_bytes(m))
        .sum();
    let folder = s
        .remote_extra
        .components
        .iter()
        .find_map(|c| c.models_dir.clone())
        .map(|dir| format!(" · {dir}"))
        .unwrap_or_default();
    let right = if s.set_deep.models_shown == "components" {
        components(kit, &runtimes)
    } else {
        model_list(kit, &local)
    };
    let left = shelf(kit, &local, &runtimes, installed);
    col()
        .child(
            row()
                .flex_wrap()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    kit.note(format!(
                        "{installed} of {} speech models · {} used{folder}",
                        local.len(),
                        fmt_bytes(used)
                    ))
                    .max_lines(1)
                    .grow(1.0)
                    .min_w(200.0),
                )
                .child(kit.button("set-pick-custom-speech", "Add custom…", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_and_inspect_custom_speech_model();
                    }
                }))
                .child(kit.button("set-reload-rt", "Reload engine", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.reload_runtime();
                    }
                }))
                .child(kit.button("set-models-folder", "Open folder", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.open_models_folder();
                    }
                })),
        )
        .children(found_model(kit))
        .children(s.remote_extra.gpu_crash_offer_message.clone().map(|words| {
            kit.warning("The speech engine stopped on your graphics card", words)
                .below(row().child(
                    pill_button(t, "gpu-fallback-cpu", "Switch to CPU", None, true).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.dismiss_gpu_crash_offer(true);
                            } else {
                                s.remote_extra.gpu_crash_offer_message = None;
                            }
                        },
                    ),
                ))
                .el()
        }))
        .child(if kit.wide {
            row()
                .w_full()
                .gap(12.0)
                .child(left.w(238.0).shrink_by(0.0))
                .child(right.grow(1.0).min_w(0.0))
        } else {
            col().w_full().gap(12.0).child(left).child(right)
        })
        .child(
            row()
                .flex_wrap()
                .w_full()
                .gap(10.0)
                .center_y()
                .child(
                    text("When a model is missing from this computer")
                        .font(font(13.0, 450.0).lh(18.0))
                        .color(t.text),
                )
                .child(
                    kit.choice(
                        "set-hf-policy",
                        "When a model is missing",
                        &[
                            ("ask", "Ask before downloading"),
                            ("always", "Always allow downloads"),
                            ("offline", "Never connect (fully offline)"),
                        ],
                        &s.settings.hf_access_policy,
                        true,
                        |s, policy| save!(s, hf_access_policy: policy.to_owned()),
                    )
                    .w(290.0),
                ),
        )
}

/// The list at the left: everything, then each family or engine, then the engines themselves.
fn shelf(
    kit: &Kit,
    local: &[&UiSpeechModelInfo],
    runtimes: &[&UiComponentInfo],
    installed: usize,
) -> El {
    let (s, t) = (kit.s, kit.t);
    let by_engine = s.set_deep.models_by_engine;
    let heading = |words: &'static str| {
        text(words)
            .mt(6.0)
            .font(font(11.0, 700.0).lh(18.0).tracking(0.6))
            .color(t.muted)
    };
    let item = |id: String, dot: Option<Color>, name: &str, tally: String| {
        let on = s.set_deep.models_shown == id;
        let pick = id.clone();
        row()
            .key(format!("set-shelf-{id}"))
            .role("button")
            .label(name.to_owned())
            .a11y_selected(on)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .h(31.0)
            .px(7.0)
            .gap(8.0)
            .center_y()
            .radius(8.0)
            .fill(if on {
                blend(t.bg, t.accent, 0.2)
            } else {
                Color::TRANSPARENT
            })
            .border(1.0, if on { t.accent } else { Color::TRANSPARENT })
            .hover_fill(if on {
                blend(t.bg, t.accent, 0.2)
            } else {
                t.hover
            })
            .focus_ring(2.0, -1.0, t.focus_ring_color())
            .on_press(move |s: &mut AppState| s.set_deep.models_shown = pick.clone())
            .children(dot.map(|ink| el().size(7.0, 7.0).radius(4.0).fill(ink)))
            .child(
                text(name.to_owned())
                    .font(font(13.0, 600.0).lh(18.0))
                    .color(t.text)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(text(tally).font(font(13.0, 600.0).lh(18.0)).color(t.muted))
    };
    let mut groups: Vec<&str> = Vec::new();
    for model in local {
        let group = if by_engine {
            engine_name(&model.backend)
        } else {
            &model.family
        };
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    let usable = runtimes.iter().filter(|c| c.usable()).count();
    let mut list = col()
        .padding(8.0)
        .gap(2.0)
        .radius(10.0)
        .fill(t.sunken)
        .border(1.0, t.border_strong)
        .child(kit.options(
            "set-shelf-by",
            &[("model", "By Model", ""), ("engine", "By Engine", "")],
            if by_engine { "engine" } else { "model" },
            true,
            |s, by, _| {
                s.set_deep.models_by_engine = by == "engine";
                s.set_deep.models_shown = "all".into();
            },
        ))
        .child(heading("OVERVIEW"))
        .child(item(
            "all".into(),
            None,
            "All models",
            format!("{installed}/{}", local.len()),
        ))
        .child(item(
            "installed".into(),
            None,
            "Installed",
            installed.to_string(),
        ))
        .child(heading(if by_engine {
            "ENGINES"
        } else {
            "MODEL FAMILIES"
        }));
    for (place, group) in groups.into_iter().enumerate() {
        let of_group = |m: &&&UiSpeechModelInfo| {
            group
                == if by_engine {
                    engine_name(&m.backend)
                } else {
                    m.family.as_str()
                }
        };
        let have = local
            .iter()
            .filter(of_group)
            .filter(|m| m.installed)
            .count();
        list = list.child(item(
            format!("in:{group}"),
            Some(Color::srgb(FAMILY_DOTS[place % FAMILY_DOTS.len()])),
            group,
            format!("{have}/{}", local.iter().filter(of_group).count()),
        ));
    }
    list.child(heading("EXTRAS")).child(item(
        "components".into(),
        None,
        "Components",
        format!("{usable}/{}", runtimes.len()),
    ))
}

fn model_list(kit: &Kit, local: &[&UiSpeechModelInfo]) -> El {
    let (s, t) = (kit.s, kit.t);
    let deep = &s.set_deep;
    let wanted = deep.models_search.text.trim().to_lowercase();
    let mut shown: Vec<&UiSpeechModelInfo> = local
        .iter()
        .copied()
        .filter(|m| match deep.models_shown.strip_prefix("in:") {
            Some(group) => m.family == group || engine_name(&m.backend) == group,
            None => deep.models_shown != "installed" || m.installed,
        })
        .filter(|m| match deep.models_status {
            "have" => m.installed,
            "missing" => !m.installed,
            _ => true,
        })
        .filter(|m| {
            [&m.name, &m.languages, &m.description]
                .iter()
                .any(|words| words.to_lowercase().contains(&wanted))
        })
        .collect();
    match deep.models_order {
        "have" => shown.sort_by_key(|m| !m.installed),
        "size" => shown.sort_by_key(|m| model_bytes(m)),
        "name" => shown.sort_by_key(|m| m.name.to_lowercase()),
        _ => {}
    }
    let mut list = col()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    search_field(
                        t,
                        "set-models-search",
                        "Search models",
                        &deep.models_search,
                        |s| &mut s.set_deep.models_search,
                        Some(|s, _| s.set_deep.models_search = TextEdit::new("")),
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    kit.choice(
                        "set-models-status",
                        "Show",
                        &[
                            ("", "All"),
                            ("have", "Downloaded"),
                            ("missing", "Not downloaded"),
                        ],
                        deep.models_status,
                        true,
                        |s, status| {
                            s.set_deep.models_status = match status {
                                "have" => "have",
                                "missing" => "missing",
                                _ => "",
                            };
                        },
                    )
                    .w(140.0),
                )
                .child(
                    kit.choice(
                        "set-models-order",
                        "Sort by",
                        &[
                            ("", "Recommended"),
                            ("have", "Downloaded first"),
                            ("size", "Smallest first"),
                            ("name", "Name A–Z"),
                        ],
                        deep.models_order,
                        true,
                        |s, order| {
                            s.set_deep.models_order = match order {
                                "have" => "have",
                                "size" => "size",
                                "name" => "name",
                                _ => "",
                            };
                        },
                    )
                    .w(170.0),
                ),
        )
        .children(missing_engine(kit, &shown));
    if shown.is_empty() {
        list = list.child(kit.note("No models match these filters."));
    }
    for model in shown {
        list = list.child(model_row(kit, model));
    }
    list
}

/// The engine the shown models need and don't have, with a button that installs it.
fn missing_engine(kit: &Kit, shown: &[&UiSpeechModelInfo]) -> Option<El> {
    let parts = &kit.s.remote_extra.components;
    let part = |id: &str| parts.iter().find(|c| c.id == id);
    let engine = shown
        .iter()
        .filter_map(|m| part(part(&m.id)?.runtime_id.as_deref()?))
        .find(|engine| !engine.usable())?;
    let id = engine.id.clone();
    Some(
        kit.warning(
            format!(
                "{} required (~{})",
                engine.name,
                fmt_bytes(engine.size_bytes)
            ),
            "Install this engine so these models can run on your selected device.",
        )
        .side(match progress(kit, &engine.id) {
            Some(words) => aside(kit.t, words),
            None => pill_button(kit.t, "set-install-engine", "Install engine", None, true)
                .on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.download_component(id.clone());
                    }
                }),
        })
        .el(),
    )
}

fn progress(kit: &Kit, id: &str) -> Option<String> {
    let download = kit.s.quick_extra.downloads.get(id)?;
    Some(format!("{}%", download.percent))
}

/// The buttons that fetch, stop or remove something that can be downloaded.
fn download_buttons(kit: &Kit, id: &str, name: &str, have: bool) -> Vec<El> {
    let t = kit.t;
    let id = id.to_owned();
    if have {
        return vec![
            icon_button(
                t,
                format!("comp-rm-{id}"),
                format!("Remove {name}"),
                &icons::TRASH,
                t.red_text,
                28.0,
            )
            .on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.remove_component(id.clone());
                }
            }),
        ];
    }
    if let Some(done) = progress(kit, &id) {
        return vec![
            aside(t, done),
            kit.button(format!("comp-cancel-{id}"), "Cancel", move |s, _| {
                if let Some(b) = s.backend.clone() {
                    b.cancel_component_download(id.clone());
                }
            }),
        ];
    }
    vec![
        pill_button(t, format!("comp-dl-{id}"), "Download", None, false)
            .fill(blend(t.surface, t.accent, 0.3))
            .border(1.0, blend(t.surface, t.accent, 0.55))
            .hover_fill(blend(t.surface, t.accent, 0.42))
            .on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.download_component(id.clone());
                }
            }),
    ]
}

/// One card of the list: a name over a line about it, its badges and its buttons.
fn stock_row(kit: &Kit, key: String, name: &str, detail: &str, right: Vec<El>) -> El {
    let t = kit.t;
    row()
        .flex_wrap()
        .key(key)
        .w_full()
        .min_h(54.0)
        .px(14.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(10.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            col()
                .grow(1.0)
                .min_w(158.0)
                .gap(1.0)
                .child(
                    text(name.to_owned())
                        .w_full()
                        .wrap()
                        .font(font(13.5, 600.0).lh(18.0))
                        .color(t.text)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(detail.to_owned())
                        .font(font(12.5, 420.0).lh(17.0))
                        .color(t.muted)
                        .truncate()
                        .w_full(),
                ),
        )
        .child(row().gap(8.0).center_y().flex_wrap().children(right))
}

fn model_row(kit: &Kit, model: &UiSpeechModelInfo) -> El {
    let (s, t) = (kit.s, kit.t);
    let mut right = vec![badge(
        engine_name(&model.backend).to_owned(),
        t.accent_soft,
        t.tint,
    )];
    if model.meeting_supported {
        right.push(quiet(t, "Meetings"));
    }
    if model.size_mb > 0 {
        right.push(aside(t, fmt_bytes(model_bytes(model))));
    }
    let custom = s
        .set_deep
        .custom_speech_models
        .iter()
        .any(|m| m.key == model.id);
    if model.installed {
        let on = model.active || model.id == s.settings.selected_model_id;
        let (id, backend) = (model.id.clone(), model.backend.clone());
        right.push(if on {
            badge("In use", t.green_text, t.green_wash)
        } else {
            kit.button(
                format!("use-model-{}", model.id),
                "Use model",
                move |s, _| {
                    save!(s, selected_model_id: id.clone(), selected_backend: backend.clone());
                },
            )
        });
    }
    if custom {
        let id = model.id.clone();
        right.push(
            icon_button(
                t,
                format!("set-csm-rm-{id}"),
                format!("Forget {}", model.name),
                &icons::TRASH,
                t.red_text,
                28.0,
            )
            .on_press(move |s: &mut AppState| {
                if let Some(b) = s.backend.clone() {
                    b.forget_custom_speech_model(id.clone());
                }
            }),
        );
    } else {
        right.extend(download_buttons(
            kit,
            &model.id,
            &model.name,
            model.installed,
        ));
    }
    stock_row(
        kit,
        format!("model-{}", model.id),
        &model.name,
        &format!("{} · {}", model.languages, model.description),
        right,
    )
}

fn components(kit: &Kit, runtimes: &[&UiComponentInfo]) -> El {
    let t = kit.t;
    let mut list = col().gap(8.0).child(
        kit.note("Engines that run the models. Changes to one in use finish after a restart."),
    );
    for part in runtimes {
        let (words, ink, wash) = match part.status.as_str() {
            "installed" => ("Installed", t.green_text, t.green_wash),
            "external" => ("Your own copy", t.green_text, t.green_wash),
            "staged" => ("Ready after a restart", t.amber_text, t.amber_wash),
            "pending_removal" => ("Removed after a restart", t.amber_text, t.amber_wash),
            "update_available" => ("Update available", t.amber_text, t.amber_wash),
            "broken" => ("Needs repair", t.red_text, t.red_wash),
            "incompatible" | "unavailable" => ("Not for this computer", t.muted, t.border),
            _ => ("Not installed", t.muted, t.border),
        };
        let mut right = vec![badge(words, ink, wash)];
        if part.size_bytes > 0 {
            right.push(aside(t, fmt_bytes(part.size_bytes)));
        }
        match part.status.as_str() {
            "installed" => right.extend(download_buttons(kit, &part.id, &part.name, true)),
            "available" | "broken" | "update_available" => {
                right.extend(download_buttons(kit, &part.id, &part.name, false));
            }
            _ => {}
        }
        list = list.child(stock_row(
            kit,
            format!("comp-{}", part.id),
            &part.name,
            &part.detail,
            right,
        ));
    }
    list
}

/// The model file that was just picked, before it joins the list.
fn found_model(kit: &Kit) -> Option<El> {
    let found = kit.s.set_deep.custom_speech_inspect.as_ref()?;
    let model = ow_core::custom_speech::CustomSpeechModel {
        key: format!(
            "custom:{}",
            found.label.to_ascii_lowercase().replace(' ', "-")
        ),
        label: found.label.clone(),
        path: found.path.clone(),
        backend: found
            .backend
            .clone()
            .unwrap_or_else(|| "whisper".to_owned()),
        arch: found.architecture.clone(),
        streaming: None,
        meeting: None,
        multilingual: None,
        vad_gate: None,
    };
    Some(
        kit.tile(
            &icons::PLUS,
            format!("{} ({})", found.label, found.architecture),
            found.path.clone(),
        )
        .side(
            pill_button(kit.t, "set-reg-custom-speech", "Add model", None, true).on_press(
                move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.register_custom_speech_model(model.clone());
                    }
                },
            ),
        )
        .el(),
    )
}

// -----------------------------------------------------------------------------
// Backup and restore
// -----------------------------------------------------------------------------

fn strong(t: &Theme, words: impl Into<String>) -> El {
    text(words.into())
        .font(font(13.0, 600.0).lh(18.0))
        .color(t.body)
        .wrap()
        .w_full()
}

#[must_use]
pub fn backup(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let deep = &s.set_deep;
    let last = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref());
    let with_audio = deep.backup_include_recordings;
    let create = pill_button(
        t,
        "bk-save-as",
        if deep.backup_busy {
            "Creating…"
        } else {
            "Create backup…"
        },
        None,
        true,
    );
    let local = kit
        .tile(
            &icons::HARD_DRIVE,
            "Back up local data",
            "Keep a local copy of your settings, transcripts, meetings, and walkthroughs.",
        )
        .below(strong(
            t,
            match last {
                Some(info) => format!(
                    "Last backup {} · {} · {}",
                    info.created_at,
                    fmt_bytes(info.size_bytes),
                    info.file_name
                ),
                None => "No backup created yet".into(),
            },
        ))
        .below(
            // The buttons go under the switch where the window is too narrow for both.
            row()
                .w_full()
                .gap(8.0)
                .flex_wrap()
                .center_y()
                .child(
                    row()
                        .grow(1.0)
                        .gap(8.0)
                        .center_y()
                        .child(small_switch(
                            t,
                            "bk-inc-rec",
                            "Include saved recordings and captures",
                            with_audio,
                            |s, _| {
                                s.set_deep.backup_include_recordings =
                                    !s.set_deep.backup_include_recordings;
                            },
                        ))
                        .child(
                            text("Include saved recordings and captures")
                                .font(font(13.0, 440.0).lh(18.0))
                                .color(t.text),
                        ),
                )
                .child(kit.button("bk-open-data", "Open data folder", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.open_data_dir();
                    }
                }))
                .child(kit.button("bk-create-now", "Back up now", move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.backup_busy = true;
                        b.create_backup(None, Some(with_audio), Some(with_audio));
                    }
                }))
                .child(create.on_press(move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        s.set_deep.backup_busy = true;
                        b.save_backup_archive_dialog(with_audio);
                    }
                })),
        )
        .below(kit.note("Speech models, API keys, and paired devices are excluded."))
        .below(kit.note("Backup files are not encrypted. Keep them in a private location."))
        .el();
    col()
        .child(local)
        .child(schedule(kit))
        .child(restore(kit))
        .child(import(kit))
}

fn schedule(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let plan = s.backup_status.as_ref();
    let often = plan.map_or(BackupFrequency::Off, |b| b.frequency);
    let on = often != BackupFrequency::Off;
    let keep = plan.map_or(7, |b| b.retention_count);
    let folder = plan
        .map(|b| b.destination.display().to_string())
        .unwrap_or_default();
    let next = plan
        .and_then(|b| b.next_backup_at)
        .and_then(|at| Local.timestamp_opt(at, 0).single());
    let problem = s
        .set_deep
        .backup_schedule_error
        .clone()
        .or_else(|| plan.map(|b| b.last_error.clone()))
        .filter(|words| !words.is_empty());
    let current = match often {
        BackupFrequency::Off => "off",
        BackupFrequency::Daily => "daily",
        BackupFrequency::Weekly => "weekly",
    };
    let to = folder.clone();
    let controls = col()
        .gap(9.0)
        .child(strong(
            t,
            match next {
                _ if !on => "Automatic backups are off".to_owned(),
                Some(at) => format!("Next backup {}", at.format("%b %-d, %-I:%M %p")),
                None => "Automatic backups are on".into(),
            },
        ))
        .child(kit.field(
            "Frequency",
            kit.choice(
                "bk-freq",
                "Frequency",
                &[("off", "Off"), ("daily", "Daily"), ("weekly", "Weekly")],
                current,
                true,
                move |s, often| {
                    let often = match often {
                        "daily" => BackupFrequency::Daily,
                        "weekly" => BackupFrequency::Weekly,
                        _ => BackupFrequency::Off,
                    };
                    let Some(b) = s.backend.clone() else {
                        return;
                    };
                    if often != BackupFrequency::Off && to.trim().is_empty() {
                        b.pick_folder(FolderPickTarget::BackupDestination(Some(often)));
                    } else {
                        b.set_backup_schedule(often, keep, to.clone());
                    }
                },
            ),
        ))
        .child(kit.field(
            "Save to",
            row()
                .w_full()
                .gap(8.0)
                .child(
                    row()
                        .grow(1.0)
                        .min_w(0.0)
                        .h(36.0)
                        .px(12.0)
                        .center_y()
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text(if folder.is_empty() {
                                "Choose a local folder".to_owned()
                            } else {
                                folder.clone()
                            })
                            .font(font(13.0, 440.0).lh(18.0))
                            .color(if folder.is_empty() { t.faint } else { t.text })
                            .truncate()
                            .min_w(0.0),
                        ),
                )
                .child(
                    kit.button("bk-sched-pick", "Browse…", |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.pick_folder(FolderPickTarget::BackupDestination(None));
                        }
                    })
                    .h(36.0),
                ),
        ))
        .child(
            kit.field(
                "Keep latest",
                kit.number(
                    "bk-keep",
                    "Backups to keep",
                    keep as u32,
                    (1..=100, 1),
                    on,
                    |s, keep| {
                        if let Some(plan) = s.backup_status.clone()
                            && let Some(b) = s.backend.clone()
                        {
                            b.set_backup_schedule(
                                plan.frequency,
                                keep as usize,
                                plan.destination.display().to_string(),
                            );
                        }
                    },
                )
                .w_full(),
            ),
        )
        .child(kit.note("Runs while RustyWhisper is open and idle, with saved recordings included. Older automatic backups are removed after the limit is reached. Planned dates follow your saved schedule and may shift while the app is closed or busy."))
        .children(problem.map(|words| {
            text(words)
                .font(font(12.0, 500.0).lh(16.0))
                .color(t.red_text)
                .wrap()
                .w_full()
        }));
    let calendar = backup_calendar(kit, often, plan.and_then(|b| b.next_backup_at));
    kit.tile(
        &icons::LAYOUT_GRID,
        "Schedule",
        "Plan automatic backups and see the dates at a glance.",
    )
    .below(if kit.wide {
        let half = |side: El| side.flex_basis(0.0).grow(1.0).min_w(0.0);
        row()
            .w_full()
            .gap(22.0)
            .child(half(controls))
            .child(half(calendar))
    } else {
        col().w_full().gap(14.0).child(controls).child(calendar)
    })
    .el()
}

/// The month's days, with the last backup in green and the planned ones underlined in blue.
fn backup_calendar(kit: &Kit, often: BackupFrequency, next: Option<i64>) -> El {
    let (s, t) = (kit.s, kit.t);
    let today = Local::now().date_naive();
    let month = NaiveDate::from_ymd_opt(s.set_deep.backup_cal_year, s.set_deep.backup_cal_month, 1)
        .unwrap_or(today);
    let turn = |to: NaiveDate| {
        move |s: &mut AppState| {
            s.set_deep.backup_cal_year = to.year();
            s.set_deep.backup_cal_month = to.month();
        }
    };
    let last = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref())
        .and_then(|info| info.created_at.get(..10)?.parse::<NaiveDate>().ok());
    let next = next
        .and_then(|at| Utc.timestamp_opt(at, 0).single())
        .map(|at| at.with_timezone(&Local).date_naive());
    let planned = |day: NaiveDate| {
        next.is_some_and(|next| {
            day >= next
                && match often {
                    BackupFrequency::Daily => true,
                    BackupFrequency::Weekly => day.weekday() == next.weekday(),
                    BackupFrequency::Off => false,
                }
        })
    };
    let step = |key: &'static str, name: &'static str, mark: &'static Icon, to: NaiveDate| {
        icon_button(t, key, name, mark, t.body, 30.0)
            .border(1.0, t.border_strong)
            .on_press(turn(to))
    };
    let mut names = row().w_full();
    for name in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] {
        names = names.child(
            el().flex_basis(0.0)
                .grow(1.0)
                .center()
                .child(text(name).font(font(12.0, 500.0).lh(18.0)).color(t.muted)),
        );
    }
    let first = month - Days::new(month.weekday().num_days_from_monday().into());
    let mut weeks = col().w_full();
    let mut day = first;
    // As many weeks as the month touches.
    while day < month || day.month() == month.month() {
        let mut week = row().w_full();
        for _ in 0..7 {
            let is_today = day == today;
            let ink = if is_today {
                Color::WHITE
            } else if last == Some(day) {
                t.green_text
            } else if planned(day) {
                t.accent_soft
            } else if day.month() == month.month() {
                t.text
            } else {
                t.faint
            };
            week = week.child(
                el().flex_basis(0.0).grow(1.0).h(38.0).center().child(
                    col()
                        .size(26.0, 26.0)
                        .center()
                        .radius(13.0)
                        .fill(if is_today {
                            t.accent
                        } else if last == Some(day) {
                            t.green_wash
                        } else if planned(day) {
                            t.tint
                        } else {
                            Color::TRANSPARENT
                        })
                        .child(
                            text(day.day().to_string())
                                .font(font(12.5, 600.0).lh(18.0))
                                .color(ink),
                        ),
                ),
            );
            day = day + Days::new(1);
        }
        weeks = weeks.child(week);
    }
    let sign = |ink: Color, words: &'static str| {
        row()
            .gap(5.0)
            .center_y()
            .child(el().size(7.0, 7.0).radius(4.0).fill(ink))
            .child(text(words).font(font(12.0, 500.0).lh(16.0)).color(ink))
    };
    let after = (month + Days::new(31)).with_day(1).unwrap_or(month);
    let before = (month - Days::new(1)).with_day(1).unwrap_or(month);
    col()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(
                    text(month.format("%B %Y").to_string())
                        .font(font(15.0, 620.0).lh(22.0))
                        .color(t.text)
                        .grow(1.0),
                )
                .child(
                    kit.button("bk-cal-today", "Today", move |s, _| turn(today)(s))
                        .h(30.0),
                )
                .child(step(
                    "bk-cal-prev",
                    "Previous month",
                    &icons::CHEVRON_LEFT,
                    before,
                ))
                .child(step(
                    "bk-cal-next",
                    "Next month",
                    &icons::CHEVRON_RIGHT,
                    after,
                )),
        )
        .child(names)
        .child(weeks)
        .child(
            row()
                .gap(12.0)
                .child(sign(t.green_text, "Latest backup"))
                .child(sign(t.accent_soft, "Planned")),
        )
}

fn restore(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let found = s.set_deep.inspected_backup.as_ref();
    let ready = found.is_some_and(|info| info.checksum_valid);
    let go = pill_button(t, "bk-stage-open", "Restore and restart", None, ready);
    let mut tile = kit
        .tile(
            &icons::REFRESH,
            "Inspect and restore",
            "Review a backup before restoring. Your current data is kept for recovery.",
        )
        .below(
            row()
                .gap(8.0)
                .child(kit.button("bk-rest-browse", "Choose backup…", |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_action_program(ProgramPickTarget::BackupArchive);
                    }
                }))
                .child(if ready {
                    go.on_press(|s: &mut AppState| s.set_deep.restore_confirm_open = true)
                } else {
                    go.opacity(0.5).disabled(true)
                }),
        );
    if let Some(info) = found {
        tile = tile
            .below(strong(
                t,
                format!("{} · {}", info.file_name, fmt_bytes(info.size_bytes)),
            ))
            .below(kit.note(format!(
                "{} transcripts · {} meetings · {} dictionary words",
                info.entry_count, info.meeting_count, info.dictionary_count
            )));
        if !info.checksum_valid {
            tile = tile.below(
                text("This backup is damaged, so it can't be restored.")
                    .font(font(12.0, 500.0).lh(16.0))
                    .color(t.red_text),
            );
        }
        for note in &info.sanitizer_notes {
            tile = tile.below(kit.note(note.clone()));
        }
    } else {
        tile = tile.below(kit.note(match s.set_deep.restore_path_input.text.trim() {
            "" => "No backup selected".to_owned(),
            path => format!("Checking {path}…"),
        }));
    }
    if let Some(words) = &s.set_deep.restore_staged_message {
        tile = tile.below(
            text(words.clone())
                .font(font(12.0, 500.0).lh(16.0))
                .color(t.green_text)
                .wrap()
                .w_full(),
        );
    }
    tile.el()
}

/// Brings over what an earlier copy of the app kept.
fn import(kit: &Kit) -> El {
    let (s, t) = (kit.s, kit.t);
    let deep = &s.set_deep;
    let mut tile = kit
        .tile(
            &icons::DOWNLOAD,
            "Import OpenWhisper data",
            "Bring over transcripts, meetings, dictionary, and settings from an earlier OpenWhisper data folder.",
        )
        .below(
            row()
                .center_y()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "imp-src-in",
                        "Choose the old data folder",
                        &deep.profile_import_path,
                        |s| &mut s.set_deep.profile_import_path,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    kit.button("imp-browse", "Browse…", |s, _| {
                        if let Some(b) = s.backend.clone() {
                            b.pick_folder(FolderPickTarget::ProfileImportSource);
                        }
                    })
                    .h(36.0),
                )
                .child(
                    kit.button("imp-review", "Review", |s, tx: &mut Tx| {
                        let path = s.set_deep.profile_import_path.text.trim().to_owned();
                        if path.is_empty() {
                            s.toast("Choose a data folder first", ToastTone::Warning, tx);
                        } else if let Some(b) = s.backend.clone() {
                            s.set_deep.profile_import_busy = true;
                            b.inspect_profile_import(path);
                        }
                    })
                    .h(36.0),
                ),
        );
    if let Some(entries) = deep.profile_import_entries {
        let (picked, found) = (
            &deep.profile_import_selected,
            deep.profile_import_suggested.as_ref(),
        );
        let rows = [
            (
                "meetings",
                "Meeting recordings",
                picked.meetings.as_ref(),
                found.and_then(|f| f.meetings.as_ref()),
            ),
            (
                "recordings",
                "Dictation audio",
                picked.recordings.as_ref(),
                found.and_then(|f| f.recordings.as_ref()),
            ),
            (
                "captures",
                "Walkthroughs & screenshots",
                picked.captures.as_ref(),
                found.and_then(|f| f.captures.as_ref()),
            ),
        ]
        .into_iter()
        .map(|(kind, name, picked, found)| {
            setting_row(
                kit,
                name,
                &picked.or(found).map_or_else(
                    || "Default inside the old folder".to_owned(),
                    |path| path.display().to_string(),
                ),
                kit.button(format!("imp-cf-pick-{kind}"), "Choose…", move |s, _| {
                    if let Some(b) = s.backend.clone() {
                        b.pick_folder(FolderPickTarget::ProfileImportCustom(kind.to_owned()));
                    }
                }),
            )
        })
        .collect();
        tile = tile.below(listing(kit, rows)).below(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    kit.note(format!(
                        "{entries} transcripts found. They replace this computer's data at the next restart."
                    ))
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(
                    pill_button(
                        t,
                        "imp-run",
                        if deep.profile_import_busy {
                            "Preparing…"
                        } else {
                            "Prepare import"
                        },
                        None,
                        true,
                    )
                    .on_press(|s: &mut AppState| {
                        let path = s.set_deep.profile_import_path.text.trim().to_owned();
                        let folders = s.set_deep.profile_import_selected.clone();
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.profile_import_busy = true;
                            b.run_profile_import(path, folders);
                        }
                    }),
                ),
        );
    }
    if let Some(words) = &deep.profile_import_status {
        tile = tile.below(kit.note(words.clone()));
    }
    tile.el()
}
