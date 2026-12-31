//! The Actions, Hooks, Plugins, MCP, transforms, save folder and backup parts of Settings, and the
//! confirmations and editors that open over it (`overlay_modal`).

use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::state_settings::{
    ActionEditModalState, FolderPickTarget, PendingFolderChange, PluginOptionDraft,
    ProgramPickTarget,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, icon_button, modal_shell, pill_button, scroll_area,
    section_label, single_line_input, switch,
};
use chrono::{DateTime, Datelike as _, Local, NaiveDate, TimeZone as _, Utc};
use ow_app::controller_hooks::{HookItem, HookKind};
use ow_app::controller_plugins::PluginChange;
use ow_automation::actions::{Action, ActionKind, ActionPreset};
use ow_automation::hooks::models::{
    FilterKind, FilterStage, ProgramHookConfig, TextFilterConfig, WebhookConfig,
};
use ow_db::BackupFrequency;
use rune::{El, Tx, col, el, icon, row, text, text_input};
use std::collections::BTreeMap;

// =============================================================================
// 3. Text Transforms CRUD Panel (mounted inside Personalize)
// =============================================================================

#[must_use]
pub fn save_folders_card(s: &AppState, t: &Theme) -> El {
    let folders_state = s.save_folders.as_ref();
    let main_path = folders_state
        .map(|st| {
            if st.main.is_empty() {
                st.data_root.clone()
            } else {
                st.main.clone()
            }
        })
        .unwrap_or_else(|| "Default OpenWhisper data folder".to_string());
    let main_custom = folders_state.is_some_and(|st| !st.main.is_empty());

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "Save folders"))
                .child(
                    pill_button(t, "sf-refresh", "Refresh", Some(&icons::REFRESH), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.refresh_save_folders();
                            }
                        },
                    ),
                ),
        )
        .child(
            row()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text("Main Save Folder")
                                        .font(font(13.0, 600.0))
                                        .color(t.text),
                                )
                                .child(if main_custom {
                                    badge("Custom", t.accent_soft, t.tint)
                                } else {
                                    badge("Default", t.muted, t.surface)
                                }),
                        )
                        .child(
                            text(main_path)
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(if main_custom {
                            pill_button(t, "sf-main-def", "Use Default", None, false).on_press(
                                |s: &mut AppState| {
                                    s.set_deep.pending_folder_change = Some(PendingFolderChange {
                                        kind: "main".to_string(),
                                        label: "Main Save Folder".to_string(),
                                        path: String::new(),
                                    });
                                },
                            )
                        } else {
                            el()
                        })
                        .child(
                            pill_button(t, "sf-main-pick", "Change…", Some(&icons::FOLDER), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_folder(FolderPickTarget::SaveFolder {
                                            kind: "main".to_string(),
                                            label: "Main Save Folder".to_string(),
                                        });
                                    }
                                }),
                        ),
                ),
        );

    for (kind, label) in [
        ("recordings", "Dictation Recordings"),
        ("meetings", "Meeting Recordings"),
        ("captures", "Walkthroughs & Screenshots"),
    ] {
        let info = folders_state.and_then(|st| st.folders.iter().find(|f| f.kind == kind));
        let path_str = info
            .map(|f| f.path.clone())
            .unwrap_or_else(|| format!("Default {kind} folder"));
        let is_custom = info.is_some_and(|f| f.source == "custom");
        let stats_lbl = info
            .map(|f| format!("{} items · {}", f.items, fmt_bytes(f.bytes)))
            .unwrap_or_default();

        c = c.child(
            row()
                .key(format!("sf-row-{kind}"))
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(text(label).font(font(12.5, 600.0)).color(t.text))
                                .child(if is_custom {
                                    badge("Custom", t.accent_soft, t.tint)
                                } else {
                                    el()
                                })
                                .child(if !stats_lbl.is_empty() {
                                    text(stats_lbl).font(font(11.0, 440.0)).color(t.faint)
                                } else {
                                    el()
                                }),
                        )
                        .child(
                            text(path_str)
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(if is_custom {
                            pill_button(t, format!("sf-def-{kind}"), "Default", None, false)
                                .on_press(move |s: &mut AppState| {
                                    s.set_deep.pending_folder_change = Some(PendingFolderChange {
                                        kind: kind.to_string(),
                                        label: label.to_string(),
                                        path: String::new(),
                                    });
                                })
                        } else {
                            el()
                        })
                        .child(
                            pill_button(
                                t,
                                format!("sf-pick-{kind}"),
                                "Change…",
                                Some(&icons::FOLDER),
                                false,
                            )
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.pick_folder(FolderPickTarget::SaveFolder {
                                        kind: kind.to_string(),
                                        label: label.to_string(),
                                    });
                                }
                            }),
                        ),
                ),
        );
    }

    c
}

#[must_use]
pub fn create_backup_card(s: &AppState, t: &Theme) -> El {
    let inc_rec = s.set_deep.backup_include_recordings;
    let inc_aud = s.set_deep.backup_include_audio;
    let latest = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref());

    let mut c = card(t)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(section_label(t, "Create backup archive"))
                .child(badge(
                    format!("{} MB used", s.stats.storage_used_mb),
                    t.accent_soft,
                    t.tint,
                )),
        )
        .child(
            text(if let Some(info) = latest {
                format!(
                    "Last backup: {} ({}) · {}",
                    info.created_at,
                    fmt_bytes(info.size_bytes),
                    info.file_name
                )
            } else {
                "No backup archive created yet.".to_string()
            })
            .font(font(12.0, 500.0))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Include saved recordings & captures")
                        .font(font(12.5, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "bk-inc-rec",
                    "Include recordings",
                    inc_rec,
                    move |s, _| {
                        s.set_deep.backup_include_recordings = !inc_rec;
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    text("Include audio WAV files")
                        .font(font(12.5, 520.0))
                        .color(t.text),
                )
                .child(switch(
                    t,
                    "bk-inc-aud",
                    "Include audio",
                    inc_aud,
                    move |s, _| {
                        s.set_deep.backup_include_audio = !inc_aud;
                    },
                )),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "bk-dest-in",
                        "Optional output path (leave blank for default backups folder)…",
                        &s.set_deep.backup_custom_dest,
                        |s| &mut s.set_deep.backup_custom_dest,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "bk-dest-pick", "Folder…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::BackupManualDestination);
                            }
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "bk-create-now",
                        if s.set_deep.backup_busy {
                            "Creating…"
                        } else {
                            "Create Backup Now"
                        },
                        Some(&icons::SAVE),
                        true,
                    )
                    .on_press(|s: &mut AppState| {
                        let dest = s.set_deep.backup_custom_dest.text.trim().to_string();
                        let inc_r = s.set_deep.backup_include_recordings;
                        let inc_a = s.set_deep.backup_include_audio;
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.backup_busy = true;
                            b.create_backup(
                                (!dest.is_empty()).then_some(dest),
                                Some(inc_r),
                                Some(inc_a),
                            );
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "bk-save-as",
                        "Save Backup As…",
                        Some(&icons::DOWNLOAD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        let inc =
                            s.set_deep.backup_include_recordings || s.set_deep.backup_include_audio;
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.backup_busy = true;
                            b.save_backup_archive_dialog(inc);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "bk-open-data",
                        "Open Data Folder",
                        Some(&icons::FOLDER),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.open_data_dir();
                        }
                    }),
                ),
        );

    c = c.child(
        text("Speech models, OS keyring API keys, and paired device credentials are excluded. Backup archives are not encrypted.")
            .font(font(11.5, 420.0))
            .color(t.faint)
            .wrap()
            .w_full(),
    );
    c
}

#[must_use]
pub fn backup_schedule_card(s: &AppState, t: &Theme, wide: bool) -> El {
    let freq = s
        .backup_status
        .as_ref()
        .map_or(BackupFrequency::Off, |b| b.frequency);
    let dest_str = s
        .backup_status
        .as_ref()
        .map(|b| b.destination.display().to_string())
        .unwrap_or_default();
    let next_at = s.backup_status.as_ref().and_then(|b| b.next_backup_at);
    let last_err = s.set_deep.backup_schedule_error.as_deref().or_else(|| {
        s.backup_status
            .as_ref()
            .map(|b| b.last_error.as_str())
            .filter(|e| !e.is_empty())
    });

    let mut freq_row = row().w_full().gap(6.0);
    for (val, lbl) in [
        (BackupFrequency::Off, "Off"),
        (BackupFrequency::Daily, "Daily"),
        (BackupFrequency::Weekly, "Weekly"),
    ] {
        let on = freq == val;
        freq_row = freq_row.child(
            pill_button(t, format!("bk-freq-{lbl}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    let retention = s
                        .set_deep
                        .backup_retention_input
                        .text
                        .trim()
                        .parse::<usize>()
                        .unwrap_or(7)
                        .clamp(1, 100);
                    let cur_dest = s
                        .backup_status
                        .as_ref()
                        .map(|b| b.destination.display().to_string())
                        .unwrap_or_default();
                    if let Some(b) = s.backend.clone() {
                        if val != BackupFrequency::Off && cur_dest.trim().is_empty() {
                            b.pick_folder(FolderPickTarget::BackupDestination);
                        } else {
                            b.set_backup_schedule(val, retention, cur_dest);
                        }
                    }
                }),
        );
    }

    let mut controls = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(section_label(t, "Automatic schedule"))
        .child(freq_row)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    el().grow(1.0)
                        .min_w(0.0)
                        .px(10.0)
                        .h(34.0)
                        .center_y()
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text(if dest_str.is_empty() {
                                "Choose automatic backup folder…".to_string()
                            } else {
                                dest_str.clone()
                            })
                            .font(font(12.0, 460.0))
                            .color(if dest_str.is_empty() { t.faint } else { t.text })
                            .truncate()
                            .w_full(),
                        ),
                )
                .child(
                    pill_button(t, "bk-sched-pick", "Browse…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::BackupDestination);
                            }
                        }),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text("Keep latest archives (1–100):")
                        .font(font(12.0, 500.0))
                        .color(t.muted),
                )
                .child(
                    single_line_input(
                        t,
                        "bk-ret-in",
                        "7",
                        &s.set_deep.backup_retention_input,
                        |s| &mut s.set_deep.backup_retention_input,
                    )
                    .w(72.0),
                )
                .child(
                    pill_button(t, "bk-sched-save", "Save", Some(&icons::CHECK), false).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            let Ok(count) = s
                                .set_deep
                                .backup_retention_input
                                .text
                                .trim()
                                .parse::<usize>()
                            else {
                                s.toast("Enter a number from 1 to 100", ToastTone::Warning, tx);
                                return;
                            };
                            if !(1..=100).contains(&count) {
                                s.toast("Keep between 1 and 100 backups", ToastTone::Warning, tx);
                                return;
                            }
                            let cur_dest = s
                                .backup_status
                                .as_ref()
                                .map(|b| b.destination.display().to_string())
                                .unwrap_or_default();
                            if let Some(b) = s.backend.clone() {
                                b.set_backup_schedule(freq, count, cur_dest);
                            }
                        },
                    ),
                ),
        );

    if let Some(ts) = next_at
        && let Some(dt) = Utc.timestamp_opt(ts, 0).single()
    {
        let local_dt: DateTime<Local> = dt.with_timezone(&Local);
        controls = controls.child(
            text(format!(
                "Next automatic backup: {}",
                local_dt.format("%Y-%m-%d %H:%M")
            ))
            .font(font(11.5, 500.0))
            .color(t.accent_soft),
        );
    }
    if let Some(err) = last_err {
        controls = controls.child(
            text(err.to_string())
                .font(font(11.5, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let cal = backup_calendar_widget(s, t, freq, next_at);

    card(t).gap(12.0).child(if wide {
        row().w_full().gap(16.0).child(controls).child(cal.w(290.0))
    } else {
        col().w_full().gap(12.0).child(controls).child(cal)
    })
}

fn backup_calendar_widget(
    s: &AppState,
    t: &Theme,
    freq: BackupFrequency,
    next_at: Option<i64>,
) -> El {
    let year = s.set_deep.backup_cal_year;
    let month = s.set_deep.backup_cal_month;
    let first = NaiveDate::from_ymd_opt(year, month, 1)
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2026, 1, 1).expect("valid date"));
    let start_offset = first.weekday().num_days_from_monday() as i64;
    let start_date = first - chrono::Duration::days(start_offset);

    let latest_date: Option<NaiveDate> = s
        .backup_status
        .as_ref()
        .and_then(|b| b.last_backup.as_ref())
        .and_then(|info| info.created_at.get(..10))
        .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok());
    let next_date: Option<NaiveDate> = next_at
        .and_then(|ts| Utc.timestamp_opt(ts, 0).single())
        .map(|dt| dt.with_timezone(&Local).date_naive());

    let month_label = first.format("%B %Y").to_string();

    let mut head = row()
        .w_full()
        .center_y()
        .justify_between()
        .child(text(month_label).font(font(12.5, 620.0)).color(t.text))
        .child(
            row()
                .gap(4.0)
                .child(
                    icon_button(
                        t,
                        "bk-cal-prev",
                        "Previous month",
                        &icons::CHEVRON_LEFT,
                        t.muted,
                        24.0,
                    )
                    .on_press(|s: &mut AppState| {
                        if s.set_deep.backup_cal_month == 1 {
                            s.set_deep.backup_cal_year -= 1;
                            s.set_deep.backup_cal_month = 12;
                        } else {
                            s.set_deep.backup_cal_month -= 1;
                        }
                    }),
                )
                .child(
                    icon_button(
                        t,
                        "bk-cal-next",
                        "Next month",
                        &icons::CHEVRON_RIGHT,
                        t.muted,
                        24.0,
                    )
                    .on_press(|s: &mut AppState| {
                        if s.set_deep.backup_cal_month == 12 {
                            s.set_deep.backup_cal_year += 1;
                            s.set_deep.backup_cal_month = 1;
                        } else {
                            s.set_deep.backup_cal_month += 1;
                        }
                    }),
                ),
        );

    let mut wd_row = row().w_full().gap(3.0);
    for wd in ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"] {
        wd_row = wd_row.child(
            el().grow(1.0)
                .center()
                .child(text(wd).font(font(10.0, 600.0)).color(t.faint)),
        );
    }

    let mut grid = col().w_full().gap(3.0);
    for wk in 0..6 {
        let mut r = row().key(format!("bk-cal-w-{wk}")).w_full().gap(3.0);
        for d in 0..7 {
            let day = start_date + chrono::Duration::days((wk * 7 + d) as i64);
            let in_month = day.month() == month;
            let is_latest = latest_date == Some(day);
            let is_planned = !is_latest
                && next_date.is_some_and(|nd| {
                    day >= nd
                        && match freq {
                            BackupFrequency::Daily => true,
                            BackupFrequency::Weekly => day.weekday() == nd.weekday(),
                            BackupFrequency::Off => false,
                        }
                });
            let bg = if is_latest {
                t.green_wash
            } else if is_planned {
                t.tint
            } else {
                t.field
            };
            let fg = if is_latest {
                t.green_text
            } else if is_planned {
                t.accent_soft
            } else if in_month {
                t.text
            } else {
                t.faint
            };
            r = r.child(
                el().key(format!("bk-cal-d-{wk}-{d}"))
                    .grow(1.0)
                    .h(24.0)
                    .center()
                    .radius(5.0)
                    .fill(bg)
                    .child(
                        text(format!("{}", day.day()))
                            .font(font(10.5, 560.0))
                            .color(fg),
                    ),
            );
        }
        grid = grid.child(r);
    }

    head = head.mb(2.0);
    col()
        .padding(10.0)
        .gap(5.0)
        .radius(10.0)
        .fill(t.sunken)
        .border(1.0, t.border)
        .child(head)
        .child(wd_row)
        .child(grid)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(el().size(7.0, 7.0).radius(4.0).fill(t.green))
                        .child(text("Latest").font(font(10.5, 500.0)).color(t.muted)),
                )
                .child(
                    row()
                        .gap(4.0)
                        .center_y()
                        .child(el().size(7.0, 7.0).radius(4.0).fill(t.accent))
                        .child(text("Planned").font(font(10.5, 500.0)).color(t.muted)),
                ),
        )
}

#[must_use]
pub fn inspect_restore_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "Inspect & stage restore"))
        .child(
            text("Verify an .owbackup or legacy .fvbackup archive before staging a sanitized restore for next launch.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "bk-rest-path",
                        "path/to/archive.owbackup or .fvbackup",
                        &s.set_deep.restore_path_input,
                        |s| &mut s.set_deep.restore_path_input,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "bk-rest-browse", "Browse…", Some(&icons::FOLDER), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_action_program(ProgramPickTarget::BackupArchive);
                            }
                        }),
                )
                .child(
                    pill_button(t, "bk-inspect-btn", "Inspect", Some(&icons::SEARCH), false)
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let path = s.set_deep.restore_path_input.text.trim().to_string();
                            if path.is_empty() {
                                s.toast("Enter or browse a backup archive path", ToastTone::Warning, tx);
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                b.inspect_backup(path);
                            }
                        }),
                ),
        );

    if let Some(info) = &s.set_deep.inspected_backup {
        let valid = info.checksum_valid;
        let mut box_el = col()
            .w_full()
            .padding(11.0)
            .gap(6.0)
            .radius(9.0)
            .fill(t.field)
            .border(1.0, t.border)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .justify_between()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(
                                text(info.file_name.clone())
                                    .font(font(12.5, 620.0))
                                    .color(t.text),
                            )
                            .child(badge(format!(".{}", info.format), t.accent_soft, t.tint))
                            .child(badge(
                                if valid {
                                    "SHA-256 Valid"
                                } else {
                                    "Invalid Checksum"
                                },
                                if valid { t.green_text } else { t.red_text },
                                if valid { t.green_wash } else { t.red_wash },
                            )),
                    )
                    .child(
                        text(format!(
                            "{} · Schema v{}",
                            fmt_bytes(info.size_bytes),
                            info.schema_version
                        ))
                        .font(font(11.5, 450.0))
                        .color(t.muted),
                    ),
            )
            .child(
                text(format!(
                    "{} transcripts · {} meetings · {} dictionary words",
                    info.entry_count, info.meeting_count, info.dictionary_count
                ))
                .font(font(12.0, 480.0))
                .color(t.body),
            );

        for (i, note) in info.sanitizer_notes.iter().enumerate() {
            box_el = box_el.child(
                text(format!("• {note}"))
                    .key(format!("bk-sn-{i}"))
                    .font(font(11.5, 420.0))
                    .color(t.muted)
                    .wrap()
                    .w_full(),
            );
        }

        if valid {
            box_el = box_el.child(
                row().w_full().justify_end().gap(8.0).child(
                    pill_button(
                        t,
                        "bk-stage-open",
                        "Stage Restore & Restart…",
                        Some(&icons::REFRESH),
                        true,
                    )
                    .on_press(|s: &mut AppState| {
                        s.set_deep.restore_confirm_open = true;
                    }),
                ),
            );
        }
        c = c.child(box_el);
    }

    if let Some(msg) = &s.set_deep.restore_staged_message {
        c = c.child(
            row()
                .w_full()
                .padding(10.0)
                .radius(9.0)
                .fill(t.green_wash)
                .border(1.0, t.green.alpha(0.5))
                .child(
                    text(msg.clone())
                        .font(font(12.0, 520.0))
                        .color(t.green_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    c
}

#[must_use]
pub fn profile_import_card(s: &AppState, t: &Theme) -> El {
    let mut c = card(t)
        .gap(10.0)
        .child(section_label(t, "Import OpenWhisper data"))
        .child(
            text("Bring over transcripts, meetings, dictionary, and settings from an earlier OpenWhisper data folder.")
                .font(font(12.0, 420.0))
                .color(t.muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "imp-src-in",
                        "Choose old OpenWhisper data folder…",
                        &s.set_deep.profile_import_path,
                        |s| &mut s.set_deep.profile_import_path,
                    )
                    .grow(1.0),
                )
                .child(
                    pill_button(t, "imp-browse", "Browse…", Some(&icons::FOLDER), false).on_press(
                        |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::ProfileImportSource);
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "imp-review", "Review", Some(&icons::SEARCH), false).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            let path = s.set_deep.profile_import_path.text.trim().to_string();
                            if path.is_empty() {
                                s.toast("Choose a data folder first", ToastTone::Warning, tx);
                                return;
                            }
                            if let Some(b) = s.backend.clone() {
                                s.set_deep.profile_import_busy = true;
                                b.inspect_profile_import(path);
                            }
                        },
                    ),
                ),
        );

    if let Some(entries) = s.set_deep.profile_import_entries {
        let mut custom_box = col().w_full().gap(6.0);
        for (kind, title) in [
            ("meetings", "Meeting recordings"),
            ("recordings", "Dictation audio"),
            ("captures", "Walkthroughs & screenshots"),
        ] {
            let selected_path = match kind {
                "meetings" => s.set_deep.profile_import_selected.meetings.as_ref(),
                "recordings" => s.set_deep.profile_import_selected.recordings.as_ref(),
                "captures" => s.set_deep.profile_import_selected.captures.as_ref(),
                _ => None,
            }
            .or_else(|| {
                s.set_deep
                    .profile_import_suggested
                    .as_ref()
                    .and_then(|sf| match kind {
                        "meetings" => sf.meetings.as_ref(),
                        "recordings" => sf.recordings.as_ref(),
                        "captures" => sf.captures.as_ref(),
                        _ => None,
                    })
            })
            .map(|p| p.display().to_string());
            custom_box = custom_box.child(
                row()
                    .key(format!("imp-cf-{kind}"))
                    .w_full()
                    .center_y()
                    .justify_between()
                    .gap(8.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(text(title).font(font(12.0, 540.0)).color(t.text))
                            .child(
                                text(
                                    selected_path
                                        .unwrap_or_else(|| "Default inside old folder".to_string()),
                                )
                                .font(font(11.0, 420.0))
                                .color(t.muted)
                                .truncate()
                                .w_full(),
                            ),
                    )
                    .child(
                        pill_button(
                            t,
                            format!("imp-cf-pick-{kind}"),
                            "Choose…",
                            Some(&icons::FOLDER),
                            false,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.pick_folder(FolderPickTarget::ProfileImportCustom(
                                    kind.to_string(),
                                ));
                            }
                        }),
                    ),
            );
        }

        c = c.child(
            col()
                .w_full()
                .padding(10.0)
                .gap(8.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(
                            text(format!(
                                "{entries} transcript(s) found. Replaces local data on next restart."
                            ))
                            .font(font(12.0, 540.0))
                            .color(t.text),
                        )
                        .child(
                            pill_button(
                                t,
                                "imp-run",
                                if s.set_deep.profile_import_busy {
                                    "Preparing…"
                                } else {
                                    "Prepare Import"
                                },
                                Some(&icons::DOWNLOAD),
                                true,
                            )
                            .on_press(|s: &mut AppState| {
                                let path = s.set_deep.profile_import_path.text.trim().to_string();
                                let folders = s.set_deep.profile_import_selected.clone();
                                if let Some(b) = s.backend.clone() {
                                    s.set_deep.profile_import_busy = true;
                                    b.run_profile_import(path, folders);
                                }
                            }),
                        ),
                )
                .child(divider(t))
                .child(custom_box),
        );
    }

    if let Some(status) = &s.set_deep.profile_import_status {
        c = c.child(
            text(status.clone())
                .font(font(12.0, 480.0))
                .color(t.accent_soft)
                .wrap()
                .w_full(),
        );
    }
    c
}

#[must_use]
pub fn logs_and_reset_card(t: &Theme) -> El {
    card(t)
        .gap(10.0)
        .child(section_label(t, "Logs & factory reset"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "set-open-logs",
                        "Open Logs Folder",
                        Some(&icons::FOLDER),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.open_logs_folder();
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "set-reveal-log",
                        "Reveal Log Export",
                        Some(&icons::EXTERNAL_LINK),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        let exported = s.set_deep.last_exported_log_path.clone();
                        if let Some(b) = s.backend.clone() {
                            b.reveal_log_export(exported);
                        }
                    }),
                )
                .child(
                    pill_button(
                        t,
                        "set-review-logs",
                        "Review & Redact Logs",
                        Some(&icons::SHIELD),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.begin_log_review(true);
                        } else {
                            s.log_review = Some(crate::pages::extra_modals::sample_log_review());
                        }
                    }),
                ),
        )
        .child(divider(t))
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .gap(12.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text("Reset all settings to defaults")
                                .font(font(13.0, 580.0))
                                .color(t.text),
                        )
                        .child(
                            text("Restore preferences to factory defaults. Your history, meetings, and walkthroughs remain untouched.")
                                .font(font(12.0, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(
                    danger_button(t, "set-reset-all", "Reset Settings…", Some(&icons::REFRESH))
                        .on_press(|s: &mut AppState| {
                            s.set_deep.reset_settings_confirm_open = true;
                        }),
                ),
        )
}

// =============================================================================
// 5. Overlay Modals Hooked into `shell.rs`
// =============================================================================

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if let Some(el) = rotate_secret_confirm_modal(s, t, size) {
        return Some(el);
    }
    if let Some((id, name)) = &s.set_deep.action_delete_confirm {
        return Some(action_delete_confirm_modal(
            t,
            id.clone(),
            name.clone(),
            size,
        ));
    }
    if s.set_deep.action_draft.is_some() {
        return Some(rich_action_editor_modal(s, t, size));
    }
    if s.set_deep.action_gallery_open {
        return Some(action_gallery_modal(s, t, size));
    }
    if s.set_deep.hook_editor.is_some() {
        return Some(hook_editor_modal(s, t, size));
    }
    if let Some((id, digest, name)) = &s.set_deep.plugin_trust_confirm {
        return Some(plugin_trust_modal(
            t,
            id.clone(),
            digest.clone(),
            name.clone(),
            size,
        ));
    }
    if let Some((id, digest, name)) = &s.set_deep.plugin_remove_confirm {
        return Some(plugin_remove_modal(
            t,
            id.clone(),
            digest.clone(),
            name.clone(),
            size,
        ));
    }
    if s.set_deep.plugin_details_id.is_some() {
        return Some(plugin_details_modal(s, t, size));
    }
    if s.set_deep.mcp_confirm_start_open {
        return Some(local_mcp_confirm_modal(s, t, size));
    }
    if s.set_deep.cleanup_runner_consent.is_some() {
        return Some(cleanup_runner_consent_modal(s, t, size));
    }
    if s.set_deep.profile_trial.is_some() {
        return Some(profile_trial_modal(s, t, size));
    }
    if s.set_deep.binding_hotkey_modal.is_some() {
        return Some(binding_hotkey_modal(s, t, size));
    }
    if s.set_deep.pending_folder_change.is_some() {
        return Some(folder_move_confirm_modal(s, t, size));
    }
    if s.set_deep.restore_confirm_open {
        return Some(restore_confirm_modal(s, t, size));
    }
    if s.set_deep.reset_settings_confirm_open {
        return Some(reset_settings_confirm_modal(t, size));
    }
    None
}

/// Dismiss the top-most Settings nested overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if let Some(draft) = &mut s.set_deep.action_draft
        && draft.confirm_rotate_secret
    {
        draft.confirm_rotate_secret = false;
        return true;
    }
    if let Some(ed) = &mut s.set_deep.hook_editor
        && ed.confirm_rotate_secret
    {
        ed.confirm_rotate_secret = false;
        return true;
    }
    if s.set_deep.action_delete_confirm.is_some() {
        s.set_deep.action_delete_confirm = None;
        return true;
    }
    if s.set_deep.action_draft.is_some() {
        s.set_deep.action_draft = None;
        return true;
    }
    if s.set_deep.action_gallery_open {
        s.set_deep.action_gallery_open = false;
        return true;
    }
    if s.set_deep.hook_editor.is_some() {
        s.set_deep.hook_editor = None;
        return true;
    }
    if s.set_deep.plugin_trust_confirm.is_some() {
        s.set_deep.plugin_trust_confirm = None;
        return true;
    }
    if s.set_deep.plugin_remove_confirm.is_some() {
        s.set_deep.plugin_remove_confirm = None;
        return true;
    }
    if s.set_deep.plugin_details_id.is_some() {
        s.set_deep.plugin_details_id = None;
        return true;
    }
    if s.set_deep.mcp_confirm_start_open {
        s.set_deep.mcp_confirm_start_open = false;
        return true;
    }
    if s.set_deep.cleanup_runner_consent.is_some() {
        s.set_deep.cleanup_runner_consent = None;
        return true;
    }
    if s.set_deep.profile_trial.is_some() {
        s.set_deep.profile_trial = None;
        return true;
    }
    if s.set_deep.binding_hotkey_modal.is_some() {
        s.close_hotkey_capture();
        return true;
    }
    if s.set_deep.pending_folder_change.is_some() {
        s.set_deep.pending_folder_change = None;
        return true;
    }
    if s.set_deep.restore_confirm_open {
        s.set_deep.restore_confirm_open = false;
        return true;
    }
    if s.set_deep.reset_settings_confirm_open {
        s.set_deep.reset_settings_confirm_open = false;
        return true;
    }
    false
}

fn rotate_secret_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> Option<El> {
    if let Some(draft) = &s.set_deep.action_draft
        && draft.confirm_rotate_secret
    {
        let id = draft.id.clone();
        let body = col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(
                text("Your receiver will need the new signing secret before it accepts requests again.")
                    .font(font(13.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "rot-act-cancel", "Cancel", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft {
                                    d.confirm_rotate_secret = false;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "rot-act-go",
                            "Make New Secret",
                            Some(&icons::KEY),
                            true,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.action_signing_secret(id.clone(), true);
                            }
                        }),
                    ),
            );
        return Some(modal_shell(
            t,
            "rotate-action-secret",
            "Rotate Action Signing Secret?",
            ((w - 64.0).min(460.0), (h - 64.0).min(220.0)),
            |s, _| {
                if let Some(d) = &mut s.set_deep.action_draft {
                    d.confirm_rotate_secret = false;
                }
            },
            body,
        ));
    }
    if let Some(ed) = &s.set_deep.hook_editor
        && ed.confirm_rotate_secret
    {
        let id = ed.id.clone();
        let body = col()
            .w_full()
            .padding(20.0)
            .gap(14.0)
            .child(
                text("Generate a new webhook signing secret? Your receiver must be updated with the new secret.")
                    .font(font(13.0, 440.0))
                    .color(t.body)
                    .wrap()
                    .w_full(),
            )
            .child(
                row()
                    .w_full()
                    .justify_end()
                    .gap(8.0)
                    .child(
                        pill_button(t, "rot-hk-cancel", "Cancel", None, false).on_press(
                            |s: &mut AppState| {
                                if let Some(e) = &mut s.set_deep.hook_editor {
                                    e.confirm_rotate_secret = false;
                                }
                            },
                        ),
                    )
                    .child(
                        pill_button(
                            t,
                            "rot-hk-go",
                            "Rotate & Copy Secret",
                            Some(&icons::KEY),
                            true,
                        )
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.webhook_secret(id.clone(), true);
                            }
                        }),
                    ),
            );
        return Some(modal_shell(
            t,
            "rotate-hook-secret",
            "Rotate Webhook Signing Secret?",
            ((w - 64.0).min(460.0), (h - 64.0).min(220.0)),
            |s, _| {
                if let Some(e) = &mut s.set_deep.hook_editor {
                    e.confirm_rotate_secret = false;
                }
            },
            body,
        ));
    }
    None
}

fn action_delete_confirm_modal(t: &Theme, id: String, name: String, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Delete \"{name}\" and release its shortcut and signing secret?"
            ))
            .font(font(13.0, 450.0))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "del-act-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.action_delete_confirm = None),
                )
                .child(
                    danger_button(t, "del-act-ok", "Delete Action", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.action_delete_confirm = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_automation_action(id.clone());
                                b.action_library();
                            } else {
                                s.automation_actions.retain(|a| a.id != id);
                            }
                        },
                    ),
                ),
        );
    modal_shell(
        t,
        "action-del-confirm",
        "Delete Action?",
        ((w - 64.0).min(460.0), (h - 64.0).min(210.0)),
        |s, _| s.set_deep.action_delete_confirm = None,
        body,
    )
}

fn action_gallery_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let presets: Vec<ActionPreset> = s
        .set_deep
        .action_library
        .as_ref()
        .map(|l| l.presets.clone())
        .unwrap_or_else(ow_automation::actions::action_presets);

    let mut body = col().w_full().padding(18.0).gap(10.0).child(
        text("Choose a starting preset to customize:")
            .font(font(12.5, 450.0))
            .color(t.muted),
    );

    for preset in presets {
        let disabled = preset.kind == ActionKind::Scripts;
        let p_clone = preset.clone();
        body = body.child(
            row()
                .key(format!("preset-{}", preset.id))
                .role("button")
                .label(preset.name.clone())
                .focusable(!disabled)
                .w_full()
                .padding(12.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .radius(10.0)
                .fill(t.field)
                .border(1.0, t.border)
                .hover_fill(if disabled { t.field } else { t.hover })
                .on_press(move |s: &mut AppState| {
                    if disabled {
                        return;
                    }
                    let draft = Action {
                        id: if p_clone.id == "agent" {
                            "agent".to_string()
                        } else {
                            String::new()
                        },
                        name: p_clone.name.clone(),
                        kind: p_clone.kind,
                        params: p_clone.params.clone(),
                        hotkey: String::new(),
                        shaping: p_clone.shaping.clone(),
                        spoken_names: Vec::new(),
                        description: p_clone.description.clone(),
                        enabled: true,
                    };
                    s.set_deep.action_gallery_open = false;
                    s.set_deep.action_draft = Some(ActionEditModalState::from_action(draft, None));
                })
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(6.0)
                                .center_y()
                                .child(
                                    text(preset.name.clone())
                                        .font(font(13.0, 620.0))
                                        .color(if disabled { t.faint } else { t.text }),
                                )
                                .child(badge(preset.kind.wire_name(), t.accent_soft, t.tint)),
                        )
                        .child(
                            text(preset.description.clone())
                                .font(font(11.5, 420.0))
                                .color(t.muted)
                                .wrap()
                                .w_full(),
                        ),
                )
                .child(icon(&icons::CHEVRON_RIGHT, 15.0).color(t.muted)),
        );
    }

    modal_shell(
        t,
        "action-gallery-modal",
        "Action Presets",
        ((w - 56.0).min(620.0), (h - 56.0).min(560.0)),
        |s, _| s.set_deep.action_gallery_open = false,
        scroll_area("action-gallery-scroll", body),
    )
}

fn rich_action_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.set_deep.action_draft else {
        return el();
    };
    let is_edit = ed.baseline.is_some();
    let kind = ed.kind;
    let action_id = ed.id.clone();

    let mut kind_row = row().w_full().gap(6.0);
    for (k, lbl) in [
        (ActionKind::Webhook, "Webhook"),
        (ActionKind::RunProgram, "Program"),
        (ActionKind::OpenUrl, "Open Link"),
        (ActionKind::InstalledAgent, "AI Agent"),
        (ActionKind::CopyOnly, "Clipboard"),
    ] {
        let on = kind == k;
        kind_row = kind_row.child(
            pill_button(t, format!("ra-kind-{lbl}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.set_deep.action_draft
                        && d.baseline.is_none()
                    {
                        d.kind = k;
                    }
                }),
        );
    }

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(11.0)
        .child(section_label(t, "Action name"))
        .child(single_line_input(
            t,
            "ra-name",
            "e.g. Send to Slack, Ask Claude…",
            &ed.name,
            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").name,
        ));

    if !is_edit {
        body = body.child(section_label(t, "KIND")).child(kind_row);
    } else {
        body = body.child(
            row()
                .gap(6.0)
                .center_y()
                .child(section_label(t, "KIND:"))
                .child(badge(kind.wire_name(), t.accent_soft, t.tint)),
        );
    }

    // Kind-specific fields
    match kind {
        ActionKind::OpenUrl => {
            body = body
                .child(section_label(t, "LINK TEMPLATE (USE {text})"))
                .child(single_line_input(
                    t,
                    "ra-tpl",
                    "https://example.com/?q={text}",
                    &ed.template,
                    |s| &mut s.set_deep.action_draft.as_mut().expect("draft").template,
                ));
        }
        ActionKind::Webhook => {
            body = body
                .child(section_label(t, "Webhook URL"))
                .child(single_line_input(
                    t,
                    "ra-url",
                    "https://example.com/hooks/openwhisper",
                    &ed.url,
                    |s| &mut s.set_deep.action_draft.as_mut().expect("draft").url,
                ))
                .child(output_target_selector(t, "ra-wh-out", &ed.output, false))
                .child(if is_edit {
                    let id_copy = action_id.clone();
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(section_label(t, "Signing secret"))
                        .child(
                            row()
                                .gap(6.0)
                                .child(
                                    pill_button(
                                        t,
                                        "ra-sec-copy",
                                        "Copy Secret",
                                        Some(&icons::COPY),
                                        false,
                                    )
                                    .on_press(
                                        move |s: &mut AppState| {
                                            if let Some(b) = s.backend.clone() {
                                                b.action_signing_secret(id_copy.clone(), false);
                                            }
                                        },
                                    ),
                                )
                                .child(
                                    pill_button(
                                        t,
                                        "ra-sec-rot",
                                        "Rotate Secret…",
                                        Some(&icons::KEY),
                                        false,
                                    )
                                    .on_press(
                                        |s: &mut AppState| {
                                            if let Some(d) = &mut s.set_deep.action_draft {
                                                d.confirm_rotate_secret = true;
                                            }
                                        },
                                    ),
                                ),
                        )
                } else {
                    text("Save the webhook first to copy or rotate its HMAC signing secret.")
                        .font(font(11.5, 420.0))
                        .color(t.muted)
                });
        }
        ActionKind::RunProgram => {
            body = body
                .child(section_label(t, "Program path"))
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .child(
                            single_line_input(
                                t,
                                "ra-prog",
                                "Full path to executable or script",
                                &ed.program,
                                |s| &mut s.set_deep.action_draft.as_mut().expect("draft").program,
                            )
                            .grow(1.0),
                        )
                        .child(
                            pill_button(t, "ra-prog-pick", "Choose…", Some(&icons::FOLDER), false)
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_action_program(ProgramPickTarget::ActionEditor);
                                    }
                                }),
                        ),
                )
                .child(section_label(t, "Arguments (one per line)"))
                .child(
                    el().w_full()
                        .h(68.0)
                        .padding(8.0)
                        .radius(9.0)
                        .fill(t.field)
                        .border(1.0, t.border)
                        .child(
                            text_input(&ed.args, font(12.0, 420.0).lh(17.0))
                                .key("ra-args")
                                .label("Arguments")
                                .w_full()
                                .color(t.text)
                                .placeholder("--flag\nvalue", t.faint)
                                .on_edit(|s: &mut AppState| {
                                    &mut s.set_deep.action_draft.as_mut().expect("draft").args
                                }),
                        ),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .center_y()
                        .child(output_target_selector(t, "ra-pr-out", &ed.output, false).grow(1.0))
                        .child(
                            col()
                                .w(110.0)
                                .gap(4.0)
                                .child(section_label(t, "Timeout (s)"))
                                .child(single_line_input(
                                    t,
                                    "ra-timeout",
                                    "30",
                                    &ed.timeout_s,
                                    |s| {
                                        &mut s
                                            .set_deep
                                            .action_draft
                                            .as_mut()
                                            .expect("draft")
                                            .timeout_s
                                    },
                                )),
                        ),
                );
        }
        ActionKind::InstalledAgent => {
            let mut ag_row = row().w_full().gap(6.0);
            for (aid, lbl) in [
                ("claude_code", "Claude Code"),
                ("codex", "Codex"),
                ("opencode_cli", "OpenCode"),
                ("remote_host", "Paired Host"),
            ] {
                let on = ed.agent == aid;
                ag_row = ag_row.child(
                    pill_button(t, format!("ra-ag-{aid}"), lbl, None, on)
                        .grow(1.0)
                        .on_press(move |s: &mut AppState| {
                            if let Some(d) = &mut s.set_deep.action_draft {
                                d.agent = aid.to_string();
                                if aid == "remote_host" {
                                    d.agent_mode = "ask".to_string();
                                    if d.output == "none" {
                                        d.output = "scratchpad".to_string();
                                    }
                                }
                            }
                        }),
                );
            }
            body = body
                .child(section_label(t, "Coding agent"))
                .child(ag_row)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .child(
                            pill_button(
                                t,
                                "ra-amode-handoff",
                                "Open Session",
                                None,
                                ed.agent_mode != "ask",
                            )
                            .grow(1.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft
                                    && d.agent != "remote_host"
                                {
                                    d.agent_mode = "handoff".to_string();
                                }
                            }),
                        )
                        .child(
                            pill_button(
                                t,
                                "ra-amode-ask",
                                "Quick Answer",
                                None,
                                ed.agent_mode == "ask",
                            )
                            .grow(1.0)
                            .on_press(|s: &mut AppState| {
                                if let Some(d) = &mut s.set_deep.action_draft {
                                    d.agent_mode = "ask".to_string();
                                }
                            }),
                        ),
                );
            if ed.agent_mode == "ask" {
                body = body
                    .child(output_target_selector(t, "ra-ag-out", &ed.output, true))
                    .child(section_label(t, "Model (optional)"))
                    .child(single_line_input(
                        t,
                        "ra-ag-model",
                        "Default model",
                        &ed.agent_model,
                        |s| &mut s.set_deep.action_draft.as_mut().expect("draft").agent_model,
                    ));
            } else {
                body = body
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .child(
                                single_line_input(
                                    t,
                                    "ra-ag-folder",
                                    "Working folder (optional)…",
                                    &ed.agent_folder,
                                    |s| {
                                        &mut s
                                            .set_deep
                                            .action_draft
                                            .as_mut()
                                            .expect("draft")
                                            .agent_folder
                                    },
                                )
                                .grow(1.0),
                            )
                            .child(
                                pill_button(
                                    t,
                                    "ra-ag-fpick",
                                    "Choose…",
                                    Some(&icons::FOLDER),
                                    false,
                                )
                                .on_press(|s: &mut AppState| {
                                    if let Some(b) = s.backend.clone() {
                                        b.pick_folder(FolderPickTarget::ActionWorkingFolder);
                                    }
                                }),
                            ),
                    )
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(
                                text("Include selected text as context")
                                    .font(font(12.5, 500.0))
                                    .color(t.text),
                            )
                            .child(switch(
                                t,
                                "ra-ag-sel",
                                "Include selected text",
                                ed.agent_include_selection,
                                |s, _| {
                                    if let Some(d) = &mut s.set_deep.action_draft {
                                        d.agent_include_selection = !d.agent_include_selection;
                                    }
                                },
                            )),
                    );
            }
        }
        ActionKind::CopyOnly | ActionKind::ClaudeChannel | ActionKind::Scripts => {}
    }

    // Shaping mode selector
    let mut shaping_row = row().w_full().gap(6.0);
    for (mode, lbl) in [
        ("cleanup", "Cleaned up"),
        ("raw", "Raw"),
        ("profile", "Profile"),
        ("transform", "Transform"),
    ] {
        let on = ed.shaping_mode == mode;
        shaping_row = shaping_row.child(
            pill_button(t, format!("ra-shp-{mode}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    let first_prof = s.profiles.first().map(|p| p.id.clone()).unwrap_or_default();
                    let first_tr = s
                        .set_deep
                        .transforms
                        .first()
                        .map(|t| t.id.clone())
                        .unwrap_or_default();
                    if let Some(d) = &mut s.set_deep.action_draft {
                        d.shaping_mode = mode.to_string();
                        if mode == "profile" && d.shaping_target_id.is_empty() {
                            d.shaping_target_id = first_prof;
                        } else if mode == "transform" && d.shaping_target_id.is_empty() {
                            d.shaping_target_id = first_tr;
                        }
                    }
                }),
        );
    }

    body = body
        .child(section_label(t, "How your words are prepared"))
        .child(shaping_row);

    if ed.shaping_mode == "profile" && !s.profiles.is_empty() {
        let mut p_row = row().w_full().gap(6.0);
        for p in s.profiles.iter().take(6) {
            let pid = p.id.clone();
            let on = ed.shaping_target_id == p.id;
            p_row = p_row.child(
                pill_button(t, format!("ra-shprof-{}", p.id), p.name.clone(), None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(d) = &mut s.set_deep.action_draft {
                            d.shaping_target_id = pid.clone();
                        }
                    },
                ),
            );
        }
        body = body.child(p_row);
    } else if ed.shaping_mode == "transform" && !s.set_deep.transforms.is_empty() {
        let mut tr_row = row().w_full().gap(6.0);
        for tr in s.set_deep.transforms.iter().take(6) {
            let tid = tr.id.clone();
            let on = ed.shaping_target_id == tr.id;
            tr_row = tr_row.child(
                pill_button(t, format!("ra-shtr-{}", tr.id), tr.name.clone(), None, on).on_press(
                    move |s: &mut AppState| {
                        if let Some(d) = &mut s.set_deep.action_draft {
                            d.shaping_target_id = tid.clone();
                        }
                    },
                ),
            );
        }
        body = body.child(tr_row);
    }

    body = body
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(section_label(t, "Shortcut (optional)"))
                        .child(single_line_input(
                            t,
                            "ra-hk",
                            "e.g. Ctrl+Alt+K",
                            &ed.hotkey,
                            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").hotkey,
                        )),
                )
                .child(
                    col()
                        .grow(1.0)
                        .gap(4.0)
                        .child(section_label(t, "Spoken names (comma-separated)"))
                        .child(single_line_input(
                            t,
                            "ra-spoken",
                            "Claude, ask Claude",
                            &ed.spoken_names,
                            |s| {
                                &mut s
                                    .set_deep
                                    .action_draft
                                    .as_mut()
                                    .expect("draft")
                                    .spoken_names
                            },
                        )),
                ),
        )
        .child(section_label(t, "Description"))
        .child(single_line_input(
            t,
            "ra-desc",
            "Helps Route by Voice choose this action…",
            &ed.description,
            |s| &mut s.set_deep.action_draft.as_mut().expect("draft").description,
        ))
        .child(divider(t))
        .child(section_label(t, "Live trial"))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    single_line_input(
                        t,
                        "ra-sample",
                        "Sample dictated text…",
                        &ed.sample_text,
                        |s| &mut s.set_deep.action_draft.as_mut().expect("draft").sample_text,
                    )
                    .grow(1.0),
                )
                .child(
                    if let Some(handle) = s.set_deep.active_action_trial.clone() {
                        danger_button(t, "ra-stop-trial", "Stop Test", Some(&icons::SQUARE))
                            .on_press(move |s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.cancel_action_trial(handle.clone());
                                } else {
                                    s.set_deep.active_action_trial = None;
                                }
                            })
                    } else {
                        pill_button(
                            t,
                            "ra-try-btn",
                            if ed.trial_busy { "Trying…" } else { "Try It" },
                            Some(&icons::PLAY),
                            false,
                        )
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            let Some(draft) = &mut s.set_deep.action_draft else {
                                return;
                            };
                            let edit = draft.to_action_edit();
                            let sample = draft.sample_text.text.clone();
                            draft.trial_busy = true;
                            draft.trial_error = None;
                            draft.trial_status = Some("Running trial…".into());
                            if let Some(b) = s.backend.clone() {
                                b.try_action_edit(edit, sample, None);
                            } else {
                                draft.trial_busy = false;
                                draft.trial_status = Some("Trial completed (demo mode)".into());
                                s.toast("Action trial completed", ToastTone::Success, tx);
                            }
                        })
                    },
                ),
        );

    if let Some(st) = &ed.trial_status {
        body = body.child(
            row()
                .w_full()
                .padding(9.0)
                .radius(8.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.4))
                .child(
                    text(st.clone())
                        .font(font(12.0, 480.0))
                        .color(t.text)
                        .wrap()
                        .w_full(),
                ),
        );
    }
    if let Some(err) = ed.trial_error.as_ref().or(ed.save_error.as_ref()) {
        body = body.child(
            row()
                .w_full()
                .padding(9.0)
                .radius(8.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.45))
                .child(
                    text(err.clone())
                        .font(font(12.0, 500.0))
                        .color(t.red_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    body = body.child(divider(t)).child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(pill_button(t, "ra-cancel", "Cancel", None, false).on_press(
                |s: &mut AppState| {
                    if let (Some(b), Some(h)) =
                        (s.backend.clone(), s.set_deep.active_action_trial.take())
                    {
                        b.cancel_action_trial(h);
                    }
                    s.set_deep.action_draft = None;
                },
            ))
            .child(
                pill_button(
                    t,
                    "ra-save",
                    if ed.saving {
                        "Saving…"
                    } else {
                        "Save Action"
                    },
                    Some(&icons::SAVE),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    if let (Some(b), Some(h)) =
                        (s.backend.clone(), s.set_deep.active_action_trial.take())
                    {
                        b.cancel_action_trial(h);
                    }
                    let Some(draft) = &mut s.set_deep.action_draft else {
                        return;
                    };
                    let edit = draft.to_action_edit();
                    if edit.draft.name.is_empty() {
                        draft.save_error = Some("Action name is required.".into());
                        return;
                    }
                    draft.saving = true;
                    draft.save_error = None;
                    if let Some(b) = s.backend.clone() {
                        b.save_action_edit(edit);
                    } else {
                        s.set_deep.action_draft = None;
                        s.toast("Saved action (demo mode)", ToastTone::Success, tx);
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "rich-action-editor",
        if is_edit {
            "Edit Automation Action"
        } else {
            "New Automation Action"
        },
        ((w - 52.0).min(680.0), (h - 52.0).min(620.0)),
        |s, _| {
            if let (Some(b), Some(h)) = (s.backend.clone(), s.set_deep.active_action_trial.take()) {
                b.cancel_action_trial(h);
            }
            s.set_deep.action_draft = None;
        },
        scroll_area("ra-scroll", body),
    )
}

fn output_target_selector(t: &Theme, key: &'static str, current: &str, skip_none: bool) -> El {
    let mut r = row().w_full().gap(5.0);
    for (val, lbl) in [
        ("none", "None"),
        ("paste", "Paste"),
        ("scratchpad", "Scratchpad"),
        ("notice", "Notice"),
        ("clipboard", "Clipboard"),
    ] {
        if skip_none && val == "none" {
            continue;
        }
        let on = current == val;
        r = r.child(
            pill_button(t, format!("{key}-{val}"), lbl, None, on)
                .grow(1.0)
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.set_deep.action_draft {
                        d.output = val.to_string();
                    }
                }),
        );
    }
    col()
        .w_full()
        .gap(5.0)
        .child(section_label(t, "Reply / output goes to"))
        .child(r)
}

fn hook_editor_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(ed) = &s.set_deep.hook_editor else {
        return el();
    };
    let is_new = ed.id.is_empty();
    let kind = ed.kind;
    let id_owned = ed.id.clone();
    let uses_program = kind == HookKind::Program
        || (kind == HookKind::Filter && ed.filter_kind == FilterKind::Program);
    let event_types = s
        .hooks_state
        .as_ref()
        .map(|h| h.event_types.clone())
        .unwrap_or_else(|| {
            vec![
                (
                    "transcription.completed".into(),
                    "When a dictation finishes".into(),
                ),
                ("meeting.ended".into(), "When a meeting ends".into()),
                (
                    "walkthrough.finished".into(),
                    "When a walkthrough finishes".into(),
                ),
            ]
        });

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(11.0)
        .child(section_label(t, "NAME"))
        .child(single_line_input(
            t,
            "hk-ed-name",
            "Hook name…",
            &ed.name,
            |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").name,
        ));

    if kind == HookKind::Filter {
        body = body
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "hk-fk-http",
                            "HTTP URL",
                            None,
                            ed.filter_kind == FilterKind::Http,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_kind = FilterKind::Http;
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "hk-fk-prog",
                            "Program",
                            None,
                            ed.filter_kind == FilterKind::Program,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_kind = FilterKind::Program;
                            }
                        }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(6.0)
                    .child(
                        pill_button(
                            t,
                            "hk-fs-before",
                            "Before Cleanup",
                            None,
                            ed.filter_stage == FilterStage::BeforeCleanup,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_stage = FilterStage::BeforeCleanup;
                            }
                        }),
                    )
                    .child(
                        pill_button(
                            t,
                            "hk-fs-after",
                            "After Cleanup",
                            None,
                            ed.filter_stage == FilterStage::AfterCleanup,
                        )
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.filter_stage = FilterStage::AfterCleanup;
                            }
                        }),
                    ),
            );
    }

    if uses_program {
        body = body
            .child(section_label(t, "Program path"))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        single_line_input(
                            t,
                            "hk-ed-prog",
                            "Full path to program…",
                            &ed.program,
                            |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").program,
                        )
                        .grow(1.0),
                    )
                    .child(
                        pill_button(t, "hk-ed-pick", "Browse…", Some(&icons::FOLDER), false)
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.pick_action_program(ProgramPickTarget::HookEditor);
                                }
                            }),
                    ),
            )
            .child(section_label(t, "Arguments (one per line)"))
            .child(
                el().w_full()
                    .h(62.0)
                    .padding(8.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(
                        text_input(&ed.args, font(12.0, 420.0).lh(17.0))
                            .key("hk-ed-args")
                            .label("Arguments")
                            .w_full()
                            .color(t.text)
                            .on_edit(|s: &mut AppState| {
                                &mut s.set_deep.hook_editor.as_mut().expect("hook ed").args
                            }),
                    ),
            );
    } else {
        body = body
            .child(section_label(t, "Endpoint URL"))
            .child(single_line_input(
                t,
                "hk-ed-url",
                "https://…",
                &ed.url,
                |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").url,
            ));
    }

    if kind == HookKind::Program || kind == HookKind::Filter {
        body = body
            .child(section_label(
                t,
                if kind == HookKind::Filter {
                    "TIMEOUT (MILLISECONDS)"
                } else {
                    "TIMEOUT (SECONDS)"
                },
            ))
            .child(single_line_input(
                t,
                "hk-ed-to",
                if kind == HookKind::Filter {
                    "1500"
                } else {
                    "30"
                },
                &ed.timeout,
                |s| &mut s.set_deep.hook_editor.as_mut().expect("hook ed").timeout,
            ));
    }

    if kind != HookKind::Filter {
        let mut ev_list = col().w_full().gap(5.0).child(section_label(t, "Events"));
        for (ev_key, ev_about) in event_types {
            let checked = ed.events.iter().any(|e| e == &ev_key);
            let ek = ev_key.clone();
            ev_list = ev_list.child(
                row()
                    .key(format!("hk-ev-{ev_key}"))
                    .w_full()
                    .py(3.0)
                    .center_y()
                    .justify_between()
                    .child(text(ev_about).font(font(12.0, 480.0)).color(t.body))
                    .child(switch(
                        t,
                        format!("hk-ev-sw-{ev_key}"),
                        ev_key,
                        checked,
                        move |s, _| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                if let Some(pos) = e.events.iter().position(|x| x == &ek) {
                                    e.events.remove(pos);
                                } else {
                                    e.events.push(ek.clone());
                                }
                            }
                        },
                    )),
            );
        }
        body = body.child(ev_list);
    }

    if kind == HookKind::Webhook && !is_new {
        let sec_id = id_owned.clone();
        body = body.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(
                        t,
                        "hk-sec-copy",
                        "Copy Signing Secret",
                        Some(&icons::COPY),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.webhook_secret(sec_id.clone(), false);
                        }
                    }),
                )
                .child(
                    pill_button(t, "hk-sec-rot", "Rotate Secret…", Some(&icons::KEY), false)
                        .on_press(|s: &mut AppState| {
                            if let Some(e) = &mut s.set_deep.hook_editor {
                                e.confirm_rotate_secret = true;
                            }
                        }),
                ),
        );
    }

    if let Some(err) = &ed.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let del_id = id_owned.clone();
    body = body.child(divider(t)).child(
        row()
            .w_full()
            .gap(8.0)
            .child(if !is_new {
                danger_button(t, "hk-ed-del", "Delete", Some(&icons::TRASH)).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.delete_hook(kind, del_id.clone());
                        } else {
                            s.set_deep.hook_editor = None;
                        }
                    },
                )
            } else {
                el()
            })
            .child(el().grow(1.0))
            .child(
                pill_button(t, "hk-ed-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.set_deep.hook_editor = None),
            )
            .child(
                pill_button(
                    t,
                    "hk-ed-save",
                    if ed.saving { "Saving…" } else { "Save Hook" },
                    Some(&icons::SAVE),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    let Some(ed) = &mut s.set_deep.hook_editor else {
                        return;
                    };
                    let args: Vec<String> = ed
                        .args
                        .text
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                        .map(str::to_string)
                        .collect();
                    let item = match ed.kind {
                        HookKind::Webhook => HookItem::Webhook(WebhookConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            url: ed.url.text.trim().to_string(),
                            events: ed.events.clone(),
                            enabled: ed.enabled,
                        }),
                        HookKind::Program => HookItem::Program(ProgramHookConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            program: ed.program.text.trim().to_string(),
                            args,
                            events: ed.events.clone(),
                            enabled: ed.enabled,
                            timeout_s: ed.timeout.text.trim().parse::<u32>().unwrap_or(30).max(1),
                        }),
                        HookKind::Filter => HookItem::Filter(TextFilterConfig {
                            id: ed.id.clone(),
                            name: ed.name.text.trim().to_string(),
                            kind: ed.filter_kind,
                            stage: ed.filter_stage,
                            url: ed.url.text.trim().to_string(),
                            program: ed.program.text.trim().to_string(),
                            args,
                            timeout_ms: ed
                                .timeout
                                .text
                                .trim()
                                .parse::<u32>()
                                .unwrap_or(1500)
                                .max(100),
                            enabled: ed.enabled,
                        }),
                    };
                    ed.saving = true;
                    ed.error = None;
                    if let Some(b) = s.backend.clone() {
                        b.save_hook(item);
                    } else {
                        s.set_deep.hook_editor = None;
                    }
                }),
            ),
    );

    let title = match (is_new, kind) {
        (true, HookKind::Webhook) => "Add Webhook",
        (false, HookKind::Webhook) => "Edit Webhook",
        (true, HookKind::Program) => "Add Program Hook",
        (false, HookKind::Program) => "Edit Program Hook",
        (true, HookKind::Filter) => "Add Text Filter",
        (false, HookKind::Filter) => "Edit Text Filter",
    };

    modal_shell(
        t,
        "hook-editor-modal",
        title,
        ((w - 56.0).min(580.0), (h - 56.0).min(580.0)),
        |s, _| s.set_deep.hook_editor = None,
        scroll_area("hk-ed-scroll", body),
    )
}

fn plugin_trust_modal(t: &Theme, id: String, digest: String, name: String, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("This Python code runs with your account's permissions. It can read files, start programs, and send data over the network, including what you dictate.")
                .font(font(13.0, 460.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            text("Only turn on plugins you trust. You can inspect the full source code in Details.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "plug-trust-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_trust_confirm = None),
                )
                .child(
                    pill_button(
                        t,
                        "plug-trust-ok",
                        "I Trust This Code — Turn On",
                        Some(&icons::SHIELD),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.change_plugin(id.clone(), digest.clone(), PluginChange::TurnOn);
                        } else {
                            s.set_deep.plugin_trust_confirm = None;
                        }
                    }),
                ),
        );
    modal_shell(
        t,
        "plugin-trust-modal",
        format!("Turn on \"{name}\"?"),
        ((w - 64.0).min(500.0), (h - 64.0).min(260.0)),
        |s, _| s.set_deep.plugin_trust_confirm = None,
        body,
    )
}

fn plugin_remove_modal(
    t: &Theme,
    id: String,
    digest: String,
    name: String,
    [w, h]: [f32; 2],
) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Remove plugin \"{name}\" and all its saved options?"
            ))
            .font(font(13.0, 450.0))
            .color(t.body),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "plug-rm-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_remove_confirm = None),
                )
                .child(
                    danger_button(t, "plug-rm-ok", "Remove Plugin", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.change_plugin(id.clone(), digest.clone(), PluginChange::Remove);
                            } else {
                                s.set_deep.plugin_remove_confirm = None;
                            }
                        },
                    ),
                ),
        );
    modal_shell(
        t,
        "plugin-remove-modal",
        "Remove Plugin?",
        ((w - 64.0).min(460.0), (h - 64.0).min(210.0)),
        |s, _| s.set_deep.plugin_remove_confirm = None,
        body,
    )
}

fn detail_row(t: &Theme, label: &str, value: &str) -> El {
    row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            text(label.to_string())
                .font(font(12.5, 460.0))
                .color(t.muted),
        )
        .child(
            text(value.to_string())
                .font(font(12.5, 600.0))
                .color(t.text)
                .truncate(),
        )
}

fn plugin_details_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let target_id = s.set_deep.plugin_details_id.as_deref().unwrap_or("");
    let Some(inst) = s
        .plugins_state
        .as_ref()
        .and_then(|st| st.plugins.iter().find(|p| p.plugin.id == target_id))
    else {
        return el();
    };
    let p = &inst.plugin;
    let id_save = p.id.clone();
    let digest_save = p.digest.clone();
    let id_rm = p.id.clone();
    let digest_rm = p.digest.clone();
    let name_rm = p.name.clone();

    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(
            text(p.description.clone())
                .font(font(13.0, 460.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            card(t)
                .gap(5.0)
                .child(detail_row(t, "Version", &p.version))
                .child(detail_row(t, "Origin", &p.origin))
                .child(detail_row(t, "Triggers", &p.triggers.join(", ")))
                .child(detail_row(t, "SHA-256", &p.digest)),
        );

    if !p.options.is_empty() {
        let mut opts_card = card(t).gap(8.0).child(section_label(t, "Plugin options"));
        for key in p.options.keys() {
            let k_label = key.replace('_', " ");
            let k_clone = key.clone();
            match s.set_deep.plugin_option_drafts.get(key) {
                Some(PluginOptionDraft::Switch(cur)) => {
                    let cur_val = *cur;
                    opts_card = opts_card.child(
                        row()
                            .key(format!("popt-{key}"))
                            .w_full()
                            .center_y()
                            .justify_between()
                            .child(text(k_label.clone()).font(font(12.5, 520.0)).color(t.text))
                            .child(switch(
                                t,
                                format!("popt-sw-{key}"),
                                k_label,
                                cur_val,
                                move |s, _| {
                                    s.set_deep.plugin_option_drafts.insert(
                                        k_clone.clone(),
                                        PluginOptionDraft::Switch(!cur_val),
                                    );
                                },
                            )),
                    );
                }
                Some(PluginOptionDraft::Number(ed)) | Some(PluginOptionDraft::Text(ed)) => {
                    let range_hint = p
                        .ranges
                        .get(key)
                        .map(|(lo, hi)| format!(" ({lo}..{hi})"))
                        .unwrap_or_default();
                    let k_edit = key.clone();
                    opts_card = opts_card.child(
                        col()
                            .key(format!("popt-{key}"))
                            .w_full()
                            .gap(4.0)
                            .child(
                                text(format!("{k_label}{range_hint}"))
                                    .font(font(12.0, 540.0))
                                    .color(t.muted),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .h(34.0)
                                    .px(10.0)
                                    .center_y()
                                    .radius(8.0)
                                    .fill(t.field)
                                    .border(1.0, t.border)
                                    .child(
                                        text_input(ed, font(12.5, 440.0))
                                            .key(format!("popt-in-{key}"))
                                            .label(k_label)
                                            .single_line()
                                            .grow(1.0)
                                            .color(t.text)
                                            .on_edit(move |s: &mut AppState| {
                                                match s
                                                    .set_deep
                                                    .plugin_option_drafts
                                                    .get_mut(&k_edit)
                                                {
                                                    Some(PluginOptionDraft::Number(e))
                                                    | Some(PluginOptionDraft::Text(e)) => e,
                                                    _ => &mut s.set_deep.plugin_local_path,
                                                }
                                            }),
                                    ),
                            ),
                    );
                }
                None => {}
            }
        }
        body = body.child(opts_card);
    }

    body = body
        .child(
            card(t)
                .gap(6.0)
                .child(section_label(t, "Source code"))
                .child(
                    text(p.source.clone())
                        .font(font(11.0, 420.0).lh(16.0))
                        .color(t.body)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    danger_button(t, "plug-det-rm", "Remove…", Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.plugin_remove_confirm =
                                Some((id_rm.clone(), digest_rm.clone(), name_rm.clone()));
                        },
                    ),
                )
                .child(el().grow(1.0))
                .child(
                    pill_button(t, "plug-det-close", "Close", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.plugin_details_id = None),
                )
                .child(if !p.options.is_empty() {
                    pill_button(t, "plug-det-save", "Save Options", Some(&icons::SAVE), true)
                        .on_press(move |s: &mut AppState| {
                            let options: BTreeMap<String, ow_automation::plugins::PluginOption> = s
                                .set_deep
                                .plugin_option_drafts
                                .iter()
                                .map(|(k, v)| (k.clone(), v.to_option()))
                                .collect();
                            if let Some(b) = s.backend.clone() {
                                b.change_plugin(
                                    id_save.clone(),
                                    digest_save.clone(),
                                    PluginChange::Options { options },
                                );
                            }
                        })
                } else {
                    el()
                }),
        );

    modal_shell(
        t,
        "plugin-details-modal",
        format!("Plugin: {}", p.name),
        ((w - 52.0).min(700.0), (h - 52.0).min(600.0)),
        |s, _| s.set_deep.plugin_details_id = None,
        scroll_area("plug-det-scroll", body),
    )
}

fn local_mcp_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let port = if s.settings.mcp_port == 0 {
        8767
    } else {
        s.settings.mcp_port
    };
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Only this computer can connect at http://127.0.0.1:{port}/mcp."
            ))
            .font(font(13.0, 560.0))
            .color(t.text),
        )
        .child(
            row()
                .w_full()
                .padding(12.0)
                .radius(10.0)
                .fill(t.tint)
                .border(1.0, t.accent.alpha(0.45))
                .child(
                    text("Connected assistants can read saved dictations, meetings, and walkthroughs. Review write and recording permissions in Settings → Automation → API & MCP.")
                        .font(font(12.0, 440.0).lh(17.5))
                        .color(t.body)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "mcp-start-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.mcp_confirm_start_open = false),
                )
                .child(
                    pill_button(t, "mcp-start-go", "Start MCP Session", Some(&icons::SERVER), true)
                        .on_press(|s: &mut AppState| {
                            s.set_deep.mcp_confirm_start_open = false;
                            if let Some(b) = s.backend.clone() {
                                b.set_server_enabled("mcp_server".into(), true);
                                b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "local-mcp-confirm",
        "Start Local MCP Server Session?",
        ((w - 64.0).min(520.0), (h - 64.0).min(290.0)),
        |s, _| s.set_deep.mcp_confirm_start_open = false,
        body,
    )
}

fn cleanup_runner_consent_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(c) = s.set_deep.cleanup_runner_consent.clone() else {
        return el();
    };
    let dest = c.destination_label.clone();
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text(format!(
                "Send dictated transcripts to \"{dest}\" for AI text cleanup?"
            ))
            .font(font(13.5, 580.0))
            .color(t.text)
            .wrap()
            .w_full(),
        )
        .child(
            text("Installed CLI agents execute under your local account and send text according to that agent's configuration.")
                .font(font(12.0, 430.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "cr-cons-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.cleanup_runner_consent = None),
                )
                .child(
                    pill_button(
                        t,
                        "cr-cons-approve",
                        "Approve & Apply Runner",
                        Some(&icons::CHECK),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            s.set_deep.cleanup_runner_busy = true;
                            b.apply_cleanup_runner(
                                c.provider.clone(),
                                c.model.clone(),
                                c.agent_id.clone(),
                                true,
                            );
                        } else {
                            s.set_deep.cleanup_runner_consent = None;
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "cleanup-runner-consent",
        "Confirm Installed Agent Cleanup",
        ((w - 64.0).min(520.0), (h - 64.0).min(270.0)),
        |s, _| s.set_deep.cleanup_runner_consent = None,
        body,
    )
}

fn profile_trial_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(trial) = &s.set_deep.profile_trial else {
        return el();
    };
    let pname = trial.profile.name.clone();
    let mut body = col()
        .w_full()
        .padding(18.0)
        .gap(12.0)
        .child(section_label(t, "Sample spoken words"))
        .child(
            el().w_full()
                .h(96.0)
                .padding(10.0)
                .radius(9.0)
                .fill(t.field)
                .border(1.0, t.border)
                .child(
                    text_input(&trial.sample_words, font(13.0, 420.0).lh(19.0))
                        .key("pt-sample-in")
                        .label("Sample spoken words")
                        .w_full()
                        .color(t.text)
                        .on_edit(|s: &mut AppState| {
                            &mut s
                                .set_deep
                                .profile_trial
                                .as_mut()
                                .expect("profile trial")
                                .sample_words
                        }),
                ),
        )
        .child(
            row().w_full().justify_end().child(
                pill_button(
                    t,
                    "pt-run-btn",
                    if trial.busy {
                        "Cleaning…"
                    } else {
                        "Try Cleanup Profile"
                    },
                    Some(&icons::WAND_SPARKLES),
                    true,
                )
                .on_press(|s: &mut AppState| {
                    let Some(pt) = &mut s.set_deep.profile_trial else {
                        return;
                    };
                    let words = pt.sample_words.text.clone();
                    let prof = pt.profile.clone();
                    pt.busy = true;
                    pt.error = None;
                    if let Some(b) = s.backend.clone() {
                        b.try_cleanup_profile(words, prof);
                    } else {
                        pt.busy = false;
                        pt.output = Some(
                            "Could we push the release to Thursday? The audio pipeline still needs one more pass."
                                .to_string(),
                        );
                    }
                }),
            ),
        );

    if let Some(out) = &trial.output {
        body = body.child(
            card(t)
                .gap(6.0)
                .child(section_label(t, "Cleaned output"))
                .child(
                    text(out.clone())
                        .font(font(13.0, 450.0).lh(19.5))
                        .color(t.text)
                        .wrap()
                        .w_full()
                        .selectable(true),
                ),
        );
    }
    if let Some(err) = &trial.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    modal_shell(
        t,
        "profile-trial-modal",
        format!("Try Profile: {pname}"),
        ((w - 56.0).min(600.0), (h - 56.0).min(480.0)),
        |s, _| s.set_deep.profile_trial = None,
        scroll_area("pt-scroll", body),
    )
}

fn binding_hotkey_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(m) = &s.set_deep.binding_hotkey_modal else {
        return el();
    };
    let kind = m.kind;
    let id = m.id.clone();
    let label = m.label.clone();

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text(format!(
                "Enter a shortcut chord (e.g. Ctrl+Alt+K) or clear to unbind \"{label}\"."
            ))
            .font(font(12.5, 440.0))
            .color(t.muted)
            .wrap()
            .w_full(),
        )
        .child(single_line_input(
            t,
            "bhk-in",
            "Ctrl+Alt+K",
            &m.input,
            |s| {
                &mut s
                    .set_deep
                    .binding_hotkey_modal
                    .as_mut()
                    .expect("binding modal")
                    .input
            },
        ));

    if let Some(err) = &m.error {
        body = body.child(
            text(err.clone())
                .font(font(12.0, 520.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let id_clear = id.clone();
    body = body.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                pill_button(t, "bhk-clear", "Clear Shortcut", None, false).on_press(
                    move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.set_binding_hotkey(kind, id_clear.clone(), String::new());
                        } else {
                            s.set_deep.binding_hotkey_modal = None;
                        }
                    },
                ),
            )
            .child(el().grow(1.0))
            .child(
                pill_button(t, "bhk-cancel", "Cancel", None, false).on_press(|s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.set_hotkey_capture(false);
                    }
                    s.set_deep.binding_hotkey_modal = None;
                }),
            )
            .child(
                pill_button(
                    t,
                    "bhk-save",
                    if m.saving {
                        "Saving…"
                    } else {
                        "Save Shortcut"
                    },
                    Some(&icons::CHECK),
                    true,
                )
                .on_press(move |s: &mut AppState| {
                    let hk = s
                        .set_deep
                        .binding_hotkey_modal
                        .as_ref()
                        .map(|bm| bm.input.text.trim().to_string())
                        .unwrap_or_default();
                    if let Some(bm) = &mut s.set_deep.binding_hotkey_modal {
                        bm.saving = true;
                        bm.error = None;
                    }
                    if let Some(b) = s.backend.clone() {
                        b.set_binding_hotkey(kind, id.clone(), hk);
                    } else {
                        s.set_deep.binding_hotkey_modal = None;
                    }
                }),
            ),
    );

    modal_shell(
        t,
        "binding-hotkey-modal",
        "Set Binding Shortcut",
        ((w - 64.0).min(480.0), (h - 64.0).min(260.0)),
        |s, _| {
            if let Some(b) = s.backend.clone() {
                b.set_hotkey_capture(false);
            }
            s.set_deep.binding_hotkey_modal = None;
        },
        body,
    )
}

fn folder_move_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(pending) = s.set_deep.pending_folder_change.clone() else {
        return el();
    };
    let dest_label = if pending.path.is_empty() {
        "the default RustyWhisper folder".to_string()
    } else {
        pending.path.clone()
    };
    let kind_leave = pending.kind.clone();
    let path_leave = pending.path.clone();
    let kind_move = pending.kind.clone();
    let path_move = pending.path.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text(format!(
                "New files for {} will be saved in {dest_label}.",
                pending.label
            ))
            .font(font(13.0, 540.0))
            .color(t.text)
            .wrap()
            .w_full(),
        )
        .child(
            text("Choose whether to move existing files into the new folder or leave them where they are.")
                .font(font(12.0, 420.0))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "sf-mv-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.pending_folder_change = None),
                )
                .child(
                    pill_button(t, "sf-mv-leave", "Leave Existing", None, false).on_press(
                        move |s: &mut AppState| {
                            s.set_deep.folder_busy = true;
                            if let Some(b) = s.backend.clone() {
                                b.set_save_folder(kind_leave.clone(), path_leave.clone(), false);
                            } else {
                                s.set_deep.pending_folder_change = None;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(
                        t,
                        "sf-mv-move",
                        if s.set_deep.folder_busy {
                            "Moving…"
                        } else {
                            "Move Files"
                        },
                        Some(&icons::FOLDER),
                        true,
                    )
                    .on_press(move |s: &mut AppState| {
                        s.set_deep.folder_busy = true;
                        if let Some(b) = s.backend.clone() {
                            b.set_save_folder(kind_move.clone(), path_move.clone(), true);
                        } else {
                            s.set_deep.pending_folder_change = None;
                        }
                    }),
                ),
        );

    modal_shell(
        t,
        "folder-move-confirm",
        "Move Existing Files?",
        ((w - 64.0).min(520.0), (h - 64.0).min(260.0)),
        |s, _| s.set_deep.pending_folder_change = None,
        body,
    )
}

fn restore_confirm_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let path = s
        .set_deep
        .inspected_backup
        .as_ref()
        .map(|i| {
            if i.file_path.is_empty() {
                i.file_name.clone()
            } else {
                i.file_path.clone()
            }
        })
        .unwrap_or_else(|| s.set_deep.restore_path_input.text.trim().to_string());
    let path_safe = path.clone();
    let path_det = path.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(12.0)
        .child(
            text("Stage sanitized restore for next restart?")
                .font(font(13.5, 600.0))
                .color(t.text),
        )
        .child(
            row()
                .w_full()
                .padding(11.0)
                .radius(9.0)
                .fill(t.amber_wash)
                .border(1.0, t.amber.alpha(0.45))
                .child(
                    text("Restore sanitizer strips machine-specific paths, stale tokens, and paired remote bindings before applying atomically on next launch. Your current data is preserved for rollback.")
                        .font(font(12.0, 450.0).lh(17.5))
                        .color(t.amber_text)
                        .wrap()
                        .w_full(),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "rest-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.restore_confirm_open = false),
                )
                .child(
                    pill_button(t, "rest-detailed", "Stage Detailed", None, false).on_press(
                        move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.stage_restore(path_det.clone());
                            } else {
                                s.set_deep.restore_confirm_open = false;
                            }
                        },
                    ),
                )
                .child(
                    pill_button(t, "rest-stage", "Stage Sanitized Restore", Some(&icons::REFRESH), true)
                        .on_press(move |s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                b.stage_backup_restore(path_safe.clone());
                            } else {
                                s.set_deep.restore_confirm_open = false;
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "restore-confirm-modal",
        "Confirm Backup Restore",
        ((w - 64.0).min(540.0), (h - 64.0).min(290.0)),
        |s, _| s.set_deep.restore_confirm_open = false,
        body,
    )
}

fn reset_settings_confirm_modal(t: &Theme, [w, h]: [f32; 2]) -> El {
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            text("Theme, hotkeys, speech engine defaults, and overlay preferences will return to factory defaults. History, Meetings, and Walkthroughs stay untouched.")
                .font(font(13.0, 440.0).lh(19.0))
                .color(t.body)
                .wrap()
                .w_full(),
        )
        .child(
            row()
                .w_full()
                .justify_end()
                .gap(8.0)
                .child(
                    pill_button(t, "rst-cancel", "Cancel", None, false)
                        .on_press(|s: &mut AppState| s.set_deep.reset_settings_confirm_open = false),
                )
                .child(
                    danger_button(t, "rst-go", "Reset All Settings", Some(&icons::REFRESH))
                        .on_press(|s: &mut AppState, tx: &mut Tx| {
                            if let Some(b) = s.backend.clone() {
                                b.reset_settings();
                            } else {
                                s.set_deep.reset_settings_confirm_open = false;
                                s.toast("Settings restored to defaults", ToastTone::Success, tx);
                            }
                        }),
                ),
        );

    modal_shell(
        t,
        "reset-settings-confirm",
        "Reset All Settings to Defaults?",
        ((w - 64.0).min(500.0), (h - 64.0).min(240.0)),
        |s, _| s.set_deep.reset_settings_confirm_open = false,
        body,
    )
}

// =============================================================================
// Helpers
// =============================================================================

pub(super) fn agent_label(id: &str) -> &'static str {
    match id {
        "claude_code" => "Claude Code",
        "codex" => "Codex",
        "opencode_cli" => "OpenCode",
        "remote_host" => "Paired host",
        _ => "Coding agent",
    }
}

pub(super) fn describe_action(a: &Action) -> String {
    match a.kind {
        ActionKind::InstalledAgent => {
            let who = agent_label(&a.param_str("agent"));
            if a.param_str("mode") == "ask" {
                format!("Ask {who} for a quick answer")
            } else {
                format!("Start a session with {who}")
            }
        }
        ActionKind::RunProgram => {
            let prog = a.param_str("program");
            if prog.is_empty() {
                "Choose a program to run".to_string()
            } else {
                prog
            }
        }
        ActionKind::OpenUrl => {
            let tpl = a.param_str("template");
            if tpl.is_empty() {
                "Open a web or chat link".to_string()
            } else {
                format!("Open {tpl}")
            }
        }
        ActionKind::Webhook => {
            let url = a.param_str("url");
            if url.is_empty() {
                "Send signed webhook request".to_string()
            } else {
                format!("POST {url}")
            }
        }
        ActionKind::CopyOnly => "Copy formatted words to clipboard".to_string(),
        ActionKind::ClaudeChannel => "Send words to a listening Claude Code session".to_string(),
        ActionKind::Scripts => "Broadcast to scripts (unavailable)".to_string(),
    }
}

#[must_use]
pub fn fmt_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
