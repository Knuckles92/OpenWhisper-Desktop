//! Full-parity Walkthrough Capture, Storyboard Review (`Spoken` + `Write-up`), Searchable
//! Library Modal with Retention Policy, Write-up Prompt & Styles Editor, Send to Agent Popover
//! (with live T3 Code threads), Draft Recovery, and Full-Size Screenshot Zoom Viewer.

use crate::app_models::{SnapDestination, SnapSessionState};
use crate::bridge_walkthrough::{AfterWalkthroughSave, next_writeup_operation_id};
use crate::icons;
use crate::live_ink::{InkSession, STANDALONE};
use crate::media::make_demo_screenshot;
use crate::state::{AppState, DropdownMenu, SettingsPage, ToastTone};
use crate::state_walkthrough::parse_snap_mode;
use crate::state_walkthrough::{
    PendingLibraryAction, PromptModalMode, RETENTION_PRESETS, ReviewViewMode,
    WalkthroughDraftAction, ZoomShotState, active_writeup_version, parse_copy_format,
    style_for_instructions,
};
use crate::theme::{Theme, font};
use crate::widgets::{
    COLUMN_WIDTH, badge, big_button, card, danger_button, day_words, divider, empty_state,
    field_button, fmt_clock, form_row, heading, icon_button, link_button, modal_shell,
    modal_shell_fit, numbered_steps, overline, panel, pill_button, ref_chip, rule, search_field,
    section_label, short_timestamp, single_line_input, solid_danger_button, switch,
};
use ow_app::controller::UiAppSettingsPatch;
use ow_automation::actions::walkthrough::Destination as WalkthroughSendDestination;
use ow_core::{WalkthroughCopyFormat, WalkthroughSnapMode};
use ow_walkthrough::desktop::{LiveBoardEdit, UiWalkthroughDetail, UiWalkthroughSummary};
use ow_walkthrough::library::PromptEdit;
use rune::{Color, El, ScrollSpec, SurfaceFit, TextEdit, Tx, col, el, icon, row, text, text_input};

// ---------------------------------------------------------------------------
// Public Overlay Modals (wired into `shell.rs`)
// ---------------------------------------------------------------------------

#[must_use]
pub fn overlay_modal(s: &AppState, t: &Theme, size: [f32; 2]) -> Option<El> {
    if let Some(del_id) = &s.wt_deep.delete_confirm_id {
        return Some(delete_confirm_modal(t, del_id, size[0]));
    }
    if let Some(pending) = &s.wt_deep.pending_library_action {
        return Some(library_confirm_modal(s, t, pending, size[0]));
    }
    if let Some(zoom) = &s.wt_deep.zoom_shot {
        return Some(screenshot_zoom_modal(s, t, zoom, size));
    }
    if s.wt_deep.prompt_modal.is_some() {
        return Some(prompt_styles_modal(s, t, size));
    }
    if s.wt_deep.library_open {
        return Some(walkthrough_library_modal(s, t, size));
    }
    None
}

/// Dismiss the top-most Walkthrough overlay modal (returns `true` if one was closed).
pub fn dismiss_top_overlay(s: &mut AppState) -> bool {
    if s.wt_deep.delete_confirm_id.is_some() {
        s.wt_deep.delete_confirm_id = None;
        return true;
    }
    if s.wt_deep.pending_library_action.is_some() {
        s.wt_deep.pending_library_action = None;
        return true;
    }
    if s.wt_deep.zoom_shot.is_some() {
        s.wt_deep.zoom_shot = None;
        return true;
    }
    if s.wt_deep.prompt_modal.is_some() {
        s.wt_deep.prompt_modal = None;
        return true;
    }
    if s.wt_deep.library_open {
        close_library(s);
        return true;
    }
    false
}

// ---------------------------------------------------------------------------
// Main Walkthrough Page View
// ---------------------------------------------------------------------------

#[must_use]
pub fn view(s: &AppState, t: &Theme, wide: bool, content_w: f32, content_h: f32) -> El {
    if wide {
        row()
            .key("walkthrough-wide")
            .w_full()
            .h_full()
            .pl(25.0)
            .pr(49.0)
            .py(16.0)
            .gap(16.0)
            .child(
                card(t)
                    .w(COLUMN_WIDTH)
                    .h_full()
                    .radius(14.0)
                    .padding(0.0)
                    .gap(0.0)
                    .child(
                        col()
                            .key("wt-left-scroll")
                            .w_full()
                            .grow(1.0)
                            .min_h(0.0)
                            .scroll(ScrollSpec::default())
                            .child(
                                col()
                                    .w_full()
                                    .px(16.0)
                                    .pt(16.0)
                                    .child(start_controls(s, t).key("wt-start-controls"))
                                    .child(options_column(s, t).key("wt-options-col")),
                            ),
                    )
                    .child(settings_link(t).px(16.0).pt(10.0).pb(12.0)),
            )
            .child(
                storyboard_pane(s, t, content_w - COLUMN_WIDTH - 90.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full(),
            )
    } else {
        // Keep live actions and the finished guide directly below Start on one-column
        // windows. Only the shots should scroll inside the recording panel.
        let show_stage = s.walkthrough_recording
            || s.wt_deep.finishing
            || s.walkthrough_writing
            || s.selected_walkthrough.is_some();
        let stage = storyboard_pane(s, t, content_w - 48.0).w_full();
        let options = card(t)
            .gap(10.0)
            .child(options_column(s, t))
            .child(settings_link(t));
        let mut body = col()
            .w_full()
            .pl(16.0)
            .pr(32.0)
            .py(12.0)
            .gap(12.0)
            .child(start_controls(s, t));
        body = if show_stage {
            // 116 points for Start and its shortcuts, 24 of padding and a 12 point gap.
            body.child(stage.h((content_h - 152.0).max(320.0)).min_h(0.0))
                .child(options)
        } else {
            body.child(options).child(stage.min_h(520.0))
        };
        col()
            .key("wt-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(body)
    }
}

pub(crate) fn agent_display_label(id: &str) -> String {
    match id {
        "t3" => "T3 Code".to_owned(),
        "claude_code" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        "opencode" | "opencode_cli" => "OpenCode".to_owned(),
        "remote_host" => "Paired host".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn persist_walkthrough_prefs(s: &AppState) {
    if let Some(b) = s.backend.clone() {
        b.patch_walkthrough_core_settings(
            s.walkthrough_ui.auto_mode,
            s.walkthrough_ui.capture_delay_secs,
            s.walkthrough_ui.snap_mode.clone(),
            s.walkthrough_ui.minimize_to_tray,
            s.walkthrough_ui.follow_notes,
            s.walkthrough_ui.writer_agent.clone(),
            s.walkthrough_ui.writeup_prompt.text.clone(),
        );
    }
}

fn close_library(s: &mut AppState) {
    if s.has_unsaved_walkthrough_edits() {
        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Close);
    } else {
        s.wt_deep.library_open = false;
    }
}

pub(crate) fn select_walkthrough(s: &mut AppState, id: &str) {
    if s.selected_walkthrough.as_ref().is_some_and(|d| d.id != id)
        && s.has_unsaved_walkthrough_edits()
    {
        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Select(id.to_owned()));
    } else if s.wt_deep.library_selected_id.as_deref() != Some(id)
        || s.selected_walkthrough.as_ref().is_none_or(|d| d.id != id)
    {
        s.wt_deep.library_selected_id = Some(id.to_owned());
        if let Some(b) = &s.backend {
            b.load_walkthrough_detail_full(id.to_owned());
        }
    }
}

pub(crate) fn open_library(s: &mut AppState) {
    s.wt_deep.library_open = true;
    s.wt_deep.pending_library_action = None;
    s.wt_deep.library_selected_id = s
        .selected_walkthrough
        .as_ref()
        .map(|d| d.id.clone())
        .or_else(|| s.walkthroughs.first().map(|w| w.id.clone()));
    if let Some(b) = s.backend.clone() {
        b.refresh_walkthroughs();
        b.walkthrough_retention();
        b.walkthrough_styles();
        b.get_walkthrough_writing();
        if let Some(id) = s.wt_deep.library_selected_id.clone() {
            b.load_walkthrough_detail_full(id);
        }
    }
}

pub(super) fn save_current_review(
    s: &mut AppState,
    tx: &mut Tx,
    toast_msg: Option<&'static str>,
    after: AfterWalkthroughSave,
) {
    let Some(detail) = s.selected_walkthrough.clone() else {
        return;
    };
    s.wt_deep.ensure_synced(&detail);
    let mode = s.wt_deep.effective_review_mode(&detail);
    let patch = match mode {
        ReviewViewMode::Spoken => s.wt_deep.build_spoken_patch(),
        ReviewViewMode::Writeup => match s.wt_deep.build_writeup_patch(&detail) {
            Some(p) => p,
            None => s.wt_deep.build_spoken_patch(),
        },
    };
    if let Some(b) = s.backend.clone() {
        s.wt_deep.saving = true;
        b.update_walkthrough(detail.id, patch, toast_msg, after);
    } else {
        // Offline/demo mode local save
        if let Some(sel) = &mut s.selected_walkthrough {
            match mode {
                ReviewViewMode::Spoken => {
                    sel.shots = s
                        .wt_deep
                        .draft_shots
                        .iter()
                        .map(|r| {
                            let mut sh = r.shot.clone();
                            sh.narration = r.narration.text.clone();
                            sh
                        })
                        .collect();
                    sel.shot_count = sel.shots.iter().filter(|sh| sh.included).count();
                    sel.trailing_narration = s.wt_deep.draft_tail.text.clone();
                }
                ReviewViewMode::Writeup => {
                    let md = s.wt_deep.current_writeup_markdown();
                    let ver = active_writeup_version(sel);
                    sel.writeup_markdown = md.clone();
                    if let Some(v) = sel.writeup_versions.iter_mut().find(|v| v.version == ver) {
                        v.markdown = md;
                    }
                }
            }
            let cloned = sel.clone();
            s.wt_deep.sync_from_detail(&cloned, false);
        }
        if let Some(msg) = toast_msg {
            s.toast(msg, ToastTone::Success, tx);
        }
    }
}

pub(super) fn open_zoom_for_shot(
    s: &mut AppState,
    walkthrough_id: String,
    version: u32,
    shot_id: String,
    title: String,
) {
    let media_key = format!("full:{walkthrough_id}:{version}:{shot_id}");
    let cached = s.media.contains(&media_key);
    s.wt_deep.zoom_shot = Some(ZoomShotState {
        walkthrough_id: walkthrough_id.clone(),
        version,
        shot_id: shot_id.clone(),
        title,
        media_key: media_key.clone(),
        loading: !cached && s.backend.is_some(),
        error: None,
    });
    if !cached && let Some(b) = s.backend.clone() {
        b.get_walkthrough_screenshot(walkthrough_id, version, shot_id, media_key);
    }
}

/// The formats "On finish, copy" offers: the format, its saved name and its label.
pub(crate) const COPY_ON_FINISH: [(WalkthroughCopyFormat, &str, &str); 5] = [
    (WalkthroughCopyFormat::Pdf, "pdf", "PDF"),
    (WalkthroughCopyFormat::AgentTask, "agent_task", "Agent"),
    (WalkthroughCopyFormat::Both, "both", "PDF + Markdown"),
    (WalkthroughCopyFormat::Agent, "markdown", "Markdown"),
    (WalkthroughCopyFormat::Word, "docx", "Word"),
];

pub(crate) fn delay_label(seconds: u8) -> String {
    if seconds == 0 {
        "Instant".to_owned()
    } else {
        format!("{seconds}s")
    }
}

/// Whether the last scan found the agent. True until a scan has run.
pub(crate) fn writer_installed(s: &AppState, id: &str) -> bool {
    if id == "remote_host" {
        return s.settings.remote_paired_host.is_some();
    }
    if s.backend.is_none() || s.installed_agents.is_empty() {
        return true;
    }
    s.installed_agents.iter().any(|a| {
        a.available
            && (a.id == id
                || (id == "opencode_cli" && a.id == "opencode")
                || (id == "claude_code" && a.id == "claude"))
    })
}

pub(crate) fn set_ai_writeup(s: &mut AppState, on: bool) {
    s.dispatch_patch_settings(UiAppSettingsPatch {
        walkthrough_ai_writeup: Some(on),
        ..Default::default()
    });
}

fn load_styles(s: &AppState) {
    if let Some(b) = s.backend.clone()
        && !s.wt_deep.styles_loaded
    {
        b.walkthrough_styles();
    }
}

/// Opens the write-up prompt. Asking for it turns the write-up on.
pub(crate) fn edit_prompt(s: &mut AppState) {
    if !s.settings.walkthrough_ai_writeup {
        set_ai_writeup(s, true);
    }
    load_styles(s);
    let words = s.walkthrough_ui.writeup_prompt.text.clone();
    s.wt_deep
        .open_prompt_modal(PromptModalMode::Edit, &words, None);
}

pub(crate) fn new_style(s: &mut AppState) {
    load_styles(s);
    s.wt_deep.open_prompt_modal(PromptModalMode::New, "", None);
}

/// Takes one screenshot that belongs to no walkthrough.
pub(crate) fn quick_snap(s: &mut AppState, tx: &mut Tx) {
    if let Some(b) = s.backend.clone() {
        b.handle_snap_request(ow_walkthrough::snap_session::Request::new(
            None,
            ow_walkthrough::snap_session::Source::Panel,
            WalkthroughSnapMode::Region,
            None,
        ));
    } else {
        s.snap_session = Some(SnapSessionState::new(
            SnapDestination::Standalone,
            make_demo_screenshot(0, 1280, 800),
            false,
        ));
        crate::windows::snap::open(s, tx);
    }
}

/// Starts or stops drawing on the screen, for the walkthrough being recorded if there is one.
pub(crate) fn toggle_ink(s: &mut AppState, tx: &mut Tx) {
    if s.ink_session.is_some() {
        crate::windows::ink::end(s);
        return;
    }
    let recording = s
        .active_walkthrough
        .as_ref()
        .filter(|_| s.walkthrough_recording);
    let (id, auto) = recording.map_or_else(
        || (STANDALONE.to_owned(), false),
        |w| (w.id.clone(), w.auto_mode),
    );
    if let Some(b) = s.backend.clone() {
        b.open_live_ink_session(id, auto);
    } else {
        let delay = u16::from(s.walkthrough_ui.capture_delay_secs);
        let demo = InkSession::demo(&id, auto, delay);
        crate::windows::ink::begin(s, demo.live, tx);
    }
}

pub(crate) fn start_walkthrough(s: &mut AppState, tx: &mut Tx) {
    if s.wt_deep.finishing || s.walkthrough_writing {
        return;
    }
    let prompt = &s.walkthrough_ui.writeup_prompt.text;
    let style = s.settings.walkthrough_ai_writeup.then(|| {
        match style_for_instructions(prompt, s.wt_deep.effective_styles()) {
            Some(style) => style.name.clone(),
            None if prompt.trim().is_empty() => "Walkthrough".to_owned(),
            None => "Your own".to_owned(),
        }
    });
    if let Some(b) = s.backend.clone() {
        b.start_walkthrough_with_style(String::new(), s.walkthrough_ui.auto_mode, style);
    } else {
        s.walkthrough_recording = true;
        s.walkthrough_paused = false;
        s.walkthrough_ui.elapsed_secs = 18.0;
        crate::windows::walkthrough_column::open(s, tx);
        s.toast("Started walkthrough capture", ToastTone::Success, tx);
    }
}

pub(crate) fn finish_walkthrough(s: &mut AppState, id: String, tx: &mut Tx) {
    if s.wt_deep.finishing
        || !s.walkthrough_recording
        || (s.backend.is_some() && !s.is_recording_walkthrough(&id))
    {
        return;
    }
    s.wt_deep.done_delivery_open = false;
    s.wt_deep.pending_auto_send = s
        .wt_deep
        .done_destination
        .clone()
        .map(|target| (id.clone(), target));
    if let Some(b) = s.backend.clone() {
        s.wt_deep.finishing = true;
        if !crate::windows::snap::keep_for_guide(s, &id, tx) {
            b.finish_walkthrough(id);
        }
    } else {
        s.walkthrough_recording = false;
        crate::windows::walkthrough_column::close(s);
        crate::windows::ink::end(s);
    }
}

fn discard_walkthrough(s: &mut AppState, id: String, tx: &mut Tx) {
    if let Some(b) = s.backend.clone() {
        b.cancel_walkthrough(id);
    } else {
        s.walkthrough_recording = false;
        s.walkthrough_ui.cancel_confirming = false;
        crate::windows::walkthrough_column::close(s);
        crate::windows::ink::end(s);
        s.toast("Walkthrough discarded", ToastTone::Info, tx);
    }
}

// ---------------------------------------------------------------------------
// The column: start, what to capture, the write-up, and what to copy
// ---------------------------------------------------------------------------

/// Auto Mode watches clicks, which only Windows and macOS allow.
const AUTO_MODE_HERE: bool = cfg!(any(windows, target_os = "macos"));

fn apply_walkthrough_preset(
    s: &mut AppState,
    auto: bool,
    delay: u8,
    ai_writeup: bool,
    copy_key: &'static str,
) {
    if !s.walkthrough_recording {
        s.walkthrough_ui.auto_mode = auto && AUTO_MODE_HERE;
        s.walkthrough_ui.capture_delay_secs = delay;
    }
    s.settings.walkthrough_ai_writeup = ai_writeup;
    s.settings.walkthrough_default_export = copy_key.to_owned();
    persist_walkthrough_prefs(s);
    s.dispatch_patch_settings(UiAppSettingsPatch {
        walkthrough_ai_writeup: Some(ai_writeup),
        walkthrough_default_export: Some(copy_key.to_owned()),
        ..Default::default()
    });
}

fn preset_chip(
    t: &Theme,
    key: &'static str,
    title: &'static str,
    subtitle: &'static str,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut tile = col()
        .key(key)
        .role("radio")
        .label(format!("{title} · {subtitle}"))
        .checked(active)
        .grow(1.0)
        .min_w(0.0)
        .px(8.0)
        .py(7.0)
        .gap(2.0)
        .radius(9.0)
        .fill(if active { t.tint } else { t.field })
        .border(
            1.0,
            if active {
                t.accent.alpha(0.65)
            } else {
                t.border
            },
        )
        .opacity(if enabled { 1.0 } else { 0.55 })
        .child(
            text(title)
                .font(font(11.5, 650.0))
                .color(if active { t.accent_soft } else { t.text })
                .truncate(),
        )
        .child(
            text(subtitle)
                .font(font(10.0, 440.0))
                .color(t.muted)
                .truncate(),
        );
    if enabled {
        tile = tile
            .focusable(true)
            .hover_fill(if active { t.tint } else { t.hover })
            .on_press(on_click);
    }
    tile
}

fn options_column(s: &AppState, t: &Theme) -> El {
    let live = s.walkthrough_recording;
    let write_up = s.settings.walkthrough_ai_writeup;
    let ui = &s.walkthrough_ui;
    let copy = parse_copy_format(&s.settings.walkthrough_default_export);
    let copy_label = COPY_ON_FINISH
        .iter()
        .find(|(format, _, _)| *format == copy)
        .map_or("PDF", |(_, _, label)| *label);
    let writer = agent_display_label(&ui.writer_agent);
    let style = style_for_instructions(&ui.writeup_prompt.text, s.wt_deep.effective_styles())
        .map_or("Your own", |style| style.name.as_str());

    let bug_active =
        (!AUTO_MODE_HERE || ui.auto_mode) && write_up && copy == WalkthroughCopyFormat::AgentTask;
    let howto_active = !ui.auto_mode && write_up && copy == WalkthroughCopyFormat::Pdf;
    let spoken_active = (!AUTO_MODE_HERE || ui.auto_mode) && !write_up;

    let presets = col()
        .key("wt-presets")
        .w_full()
        .pt(8.0)
        .gap(6.0)
        .child(rule(t))
        .child(overline(t, "Quick presets").pt(8.0))
        .child(
            row()
                .w_full()
                .gap(6.0)
                .child(preset_chip(
                    t,
                    "wt-preset-bug",
                    "Bug → Agent",
                    if AUTO_MODE_HERE {
                        "Auto · AI"
                    } else {
                        "AI · Agent"
                    },
                    bug_active,
                    !live,
                    |s| apply_walkthrough_preset(s, true, 2, true, "agent_task"),
                ))
                .child(preset_chip(
                    t,
                    "wt-preset-howto",
                    "How-to PDF",
                    "Manual · PDF",
                    howto_active,
                    !live,
                    |s| apply_walkthrough_preset(s, false, 0, true, "pdf"),
                ))
                .child(preset_chip(
                    t,
                    "wt-preset-spoken",
                    "Spoken",
                    "Fast · Raw",
                    spoken_active,
                    !live,
                    |s| apply_walkthrough_preset(s, true, 0, false, "pdf"),
                )),
        );

    let summary = format!(
        "{} · {} · Copy {copy_label}",
        if ui.auto_mode && AUTO_MODE_HERE {
            format!("Auto ({})", delay_label(ui.capture_delay_secs))
        } else {
            "Manual".to_owned()
        },
        if write_up {
            format!("{style} via {writer}")
        } else {
            "As spoken".to_owned()
        },
    );
    let expanded = s.wt_deep.setup_options_open;
    let toggle_row = row()
        .key("wt-options-toggle")
        .role("button")
        .label(if expanded {
            "Hide advanced walkthrough options"
        } else {
            "Show advanced walkthrough options"
        })
        .expanded(expanded)
        .focusable(true)
        .w_full()
        .mt(8.0)
        .px(10.0)
        .py(7.0)
        .gap(6.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .fill(t.field)
        .border(1.0, t.border)
        .hover_fill(t.hover)
        .on_press(|s: &mut AppState| {
            s.wt_deep.setup_options_open = !s.wt_deep.setup_options_open;
        })
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text("Options").font(font(12.0, 600.0)).color(t.text))
                .child(
                    text(summary)
                        .font(font(10.5, 430.0))
                        .color(t.muted)
                        .truncate(),
                ),
        )
        .child(
            icon(
                if expanded {
                    &icons::CHEVRON_DOWN
                } else {
                    &icons::CHEVRON_RIGHT
                },
                14.0,
            )
            .color(t.muted),
        );

    let mut out = col().w_full().gap(2.0).child(presets).child(toggle_row);
    if !expanded {
        return out;
    }

    let mut body = col()
        .key("wt-options-body")
        .w_full()
        .gap(2.0)
        .child(section(t, "Capture"));
    if AUTO_MODE_HERE {
        body = body
            .child(
                form_row(
                    t,
                    "Auto Mode",
                    !live,
                    switch(t, "wt-auto-mode", "Auto Mode", ui.auto_mode, |s, _| {
                        if !s.walkthrough_recording {
                            s.walkthrough_ui.auto_mode = !s.walkthrough_ui.auto_mode;
                            persist_walkthrough_prefs(s);
                        }
                    }),
                )
                .help("Automatically save screenshots after clicks and drawings."),
            )
            .child(
                form_row(
                    t,
                    "Capture delay",
                    !live,
                    field_button(
                        t,
                        "wt-delay-field",
                        "Capture delay",
                        delay_label(ui.capture_delay_secs),
                        !live,
                    )
                    .on_press(|s: &mut AppState| {
                        if !s.walkthrough_recording {
                            s.open_menu(DropdownMenu::WalkthroughDelay, "wt-delay-field");
                        }
                    }),
                )
                .help("Wait before each screenshot, to add marks or let the screen settle."),
            );
    }
    let mut writer_field =
        field_button(t, "wt-writer-field", "Written by", writer.clone(), write_up);
    if write_up && !writer_installed(s, &ui.writer_agent) {
        writer_field = writer_field
            .border(1.0, t.amber.alpha(0.55))
            .help(format!("{writer} was not found on this computer."));
    }

    out = out.child(
        body.child(
            form_row(
                t,
                "Minimize to tray",
                true,
                switch(
                    t,
                    "wt-min-tray",
                    "Minimize to tray when a walkthrough starts",
                    ui.minimize_to_tray,
                    |s, _| {
                        s.walkthrough_ui.minimize_to_tray = !s.walkthrough_ui.minimize_to_tray;
                        persist_walkthrough_prefs(s);
                    },
                ),
            )
            .help("Hides this window while you record and brings it back when you stop."),
        )
        .child(section(t, "Write-up"))
        .child(
            form_row(
                t,
                "AI write-up",
                true,
                switch(t, "wt-ai-writeup", "AI write-up", write_up, |s, _| {
                    let on = !s.settings.walkthrough_ai_writeup;
                    set_ai_writeup(s, on);
                }),
            )
            .help(if write_up {
                format!("{writer} lays out a clean document from it. The as-spoken PDF is kept too.")
            } else {
                "Off: you get it as spoken.".to_owned()
            }),
        )
        .child(form_row(
            t,
            "Written by",
            write_up,
            writer_field.on_press(|s: &mut AppState| {
                if s.settings.walkthrough_ai_writeup {
                    s.open_menu(DropdownMenu::WalkthroughAgent, "wt-writer-field");
                }
            }),
        ))
        .child(form_row(
            t,
            "Style",
            write_up,
            field_button(t, "wt-style-field", "Style", style, write_up).on_press(
                |s: &mut AppState| {
                    if s.settings.walkthrough_ai_writeup {
                        load_styles(s);
                        s.open_menu(DropdownMenu::WalkthroughStyle, "wt-style-field");
                    }
                },
            ),
        ))
        .child(
            form_row(
                t,
                "Follow my notes",
                write_up,
                switch(
                    t,
                    "wt-follow-notes",
                    "Follow notes left for the agent",
                    ui.follow_notes,
                    |s, _| {
                        if s.settings.walkthrough_ai_writeup {
                            s.walkthrough_ui.follow_notes = !s.walkthrough_ui.follow_notes;
                            persist_walkthrough_prefs(s);
                        }
                    },
                )
                .opacity(if write_up { 1.0 } else { 0.5 }),
            )
            .help("Say \"note for the agent: skip the setup part\" while you talk, and the agent follows it instead of writing it into the document."),
        )
        .child(
            row().w_full().h(24.0).center_y().justify_end().child(
                link_button(t, "wt-open-prompt-modal", "Edit the prompt…")
                    .opacity(if write_up { 1.0 } else { 0.45 })
                    .help("See and change exactly what the agent is asked for")
                    .on_press(edit_prompt),
            ),
        )
        .child(section(t, "Copy"))
        .child(form_row(
            t,
            "On finish, copy",
            true,
            field_button(t, "wt-copy-field", "Copy when it finishes", copy_label, true)
                .on_press(|s: &mut AppState| {
                    s.open_menu(DropdownMenu::WalkthroughCopy, "wt-copy-field");
                }),
        )),
    );
    out
}

fn section(t: &Theme, name: &str) -> El {
    col()
        .w_full()
        .pt(8.0)
        .child(rule(t))
        .child(overline(t, name).pt(10.0).pb(2.0))
}

/// Start with its shortcuts under it, or Finish and Cancel while a walkthrough records.
fn start_controls(s: &AppState, t: &Theme) -> El {
    if s.wt_deep.finishing {
        return big_button(t, "wt-finishing", "Finishing…", t.green)
            .h(48.0)
            .w_full();
    }
    let slot = col().w_full().h(68.0).pt(8.0);
    if !s.walkthrough_recording {
        let keys = slot
            .gap(4.0)
            .child(key_row(
                t,
                "Start / finish",
                &s.settings.walkthrough_hotkey,
                !s.settings.walkthrough_intro_seen,
            ))
            .child(key_row(
                t,
                "Screenshot",
                &s.settings.screenshot_hotkey,
                false,
            ));
        return col()
            .w_full()
            .child(
                big_button(t, "wt-start-btn", "Start Walkthrough", t.green)
                    .h(48.0)
                    .w_full()
                    .on_press(start_walkthrough),
            )
            .child(keys);
    }

    let id = s
        .active_walkthrough
        .as_ref()
        .map(|w| w.id.clone())
        .unwrap_or_default();
    let finish_id = id.clone();
    let under = if s.walkthrough_ui.cancel_confirming {
        slot.child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    pill_button(t, "wt-cancel-keep", "Keep recording", None, false)
                        .h(40.0)
                        .grow(1.0)
                        .on_press(|s: &mut AppState| {
                            s.walkthrough_ui.cancel_confirming = false;
                        }),
                )
                .child(
                    solid_danger_button(t, "wt-cancel-discard", "Discard", None)
                        .h(40.0)
                        .grow(1.0)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            discard_walkthrough(s, id.clone(), tx);
                        }),
                ),
        )
    } else {
        slot.child(
            big_button(t, "wt-cancel-btn", "Cancel", t.amber)
                .h(40.0)
                .w_full()
                .on_press(|s: &mut AppState| s.walkthrough_ui.cancel_confirming = true),
        )
    };
    col()
        .w_full()
        .child(
            big_button(t, "wt-finish-btn", "Finish Walkthrough", t.green)
                .h(48.0)
                .w_full()
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    finish_walkthrough(s, finish_id.clone(), tx)
                }),
        )
        .child(under)
}

fn key_row(t: &Theme, name: &str, shortcut: &str, new: bool) -> El {
    let mut label = row()
        .gap(6.0)
        .center_y()
        .child(text(name).font(font(12.0, 420.0).lh(16.0)).color(t.muted));
    if new {
        label = label.child(
            badge("New", t.accent_soft, t.tint).help(
                "Talk while you take screenshots, then get one document with your words and pictures in order.",
            ),
        );
    }
    row()
        .w_full()
        .h(24.0)
        .center_y()
        .justify_between()
        .child(label)
        .child(key_chip(t, shortcut))
}

/// A shortcut drawn as a key.
fn key_chip(t: &Theme, shortcut: &str) -> El {
    let set = !shortcut.trim().is_empty();
    el().h(20.0)
        .min_w(56.0)
        .px(7.0)
        .center()
        .radius(6.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            text(if set { shortcut } else { "Not set" }.to_owned())
                .font(font(12.0, if set { 600.0 } else { 420.0 }).lh(16.0))
                .color(if set { t.text } else { t.faint }),
        )
}

fn settings_link(t: &Theme) -> El {
    row().w_full().child(
        link_button(t, "wt-settings-link", "Walkthrough settings  →")
            .help("Shortcuts and how the document looks")
            .on_press(|s: &mut AppState| {
                crate::pages::settings::open_page(s, SettingsPage::Walkthroughs);
            }),
    )
}

// ---------------------------------------------------------------------------
// The stage with nothing open
// ---------------------------------------------------------------------------

/// How many walkthroughs the empty stage offers to open.
pub(crate) const RECENT_SHOWN: usize = 3;

fn empty_stage(s: &AppState, t: &Theme) -> El {
    let recent = &s.walkthroughs[..s.walkthroughs.len().min(RECENT_SHOWN)];
    let mut body = col()
        .key("wt-empty")
        .w_full()
        .max_w(460.0)
        .child(heading(t, "No walkthrough open"))
        .child(
            text(if recent.is_empty() {
                "Start a walkthrough."
            } else {
                "Start a walkthrough, or open a recent one below."
            })
            .font(font(12.0, 420.0).lh(16.0))
            .wrap()
            .w_full()
            .color(t.muted)
            .pt(4.0)
            .pb(22.0),
        )
        .child(numbered_steps(
            t,
            &[
                (
                    "Talk it through",
                    "Press Start and explain what's on screen.",
                ),
                (
                    "Snap as you go",
                    "Each screenshot lands beside what you were saying.",
                ),
                (
                    "Paste the result",
                    "One document, already on your clipboard.",
                ),
            ],
        ));
    if !recent.is_empty() {
        let mut list = col().w_full().gap(2.0).pt(24.0).child(rule(t)).child(
            row()
                .w_full()
                .pt(12.0)
                .pb(2.0)
                .center_y()
                .justify_between()
                .child(overline(t, "Recent"))
                .child(
                    link_button(t, "wt-open-library-top", "All walkthroughs")
                        .on_press(open_library),
                ),
        );
        for item in recent {
            list = list.child(recent_walkthrough(s, t, item));
        }
        body = body.child(list);
    }
    panel(t).center().child(
        col()
            .key("wt-empty-scroll")
            .w_full()
            .min_h(0.0)
            .shrink()
            .scroll(ScrollSpec::default())
            .child(col().w_full().px(28.0).py(24.0).center().child(body)),
    )
}

/// One walkthrough on the empty stage: click it to open it.
fn recent_walkthrough(s: &AppState, t: &Theme, item: &UiWalkthroughSummary) -> El {
    let id = item.id.clone();
    let thumb = el().size(76.0, 48.0).radius(6.0);
    let thumb = match s.media.pixels(&format!("wt-thumb-{id}")) {
        Some(pixels) => thumb.pixels_fit(pixels, SurfaceFit::Fill),
        None => thumb
            .center()
            .fill(t.field)
            .child(icon(&icons::CAMERA, 16.0).color(t.faint)),
    };
    let title = if item.title.trim().is_empty() {
        "Untitled walkthrough"
    } else {
        item.title.trim()
    };
    let meta = [
        item.reference.clone().unwrap_or_default(),
        day_words(&item.created_at),
        format!(
            "{} screenshot{}",
            item.shot_count,
            if item.shot_count == 1 { "" } else { "s" }
        ),
        fmt_clock(item.duration_sec),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    let mut line = row()
        .key(format!("wt-recent-{id}"))
        .role("button")
        .label(format!("Open {title}. {meta}"))
        .focusable(true)
        .w_full()
        .pl(8.0)
        .pr(12.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .radius(10.0)
        .border(1.0, Color::TRANSPARENT)
        .hover_fill(t.surface)
        .hover_border(t.border)
        .focus_ring(1.5, -1.0, t.focus_ring_color())
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(font(14.0, 700.0).lh(18.0))
                        .color(t.text)
                        .truncate(),
                )
                .child(
                    text(meta)
                        .font(font(12.0, 420.0).lh(16.0))
                        .color(t.muted)
                        .truncate(),
                ),
        );
    if item.status == "interrupted" {
        line = line.child(badge("Unfinished", t.amber_text, t.amber_wash));
    } else if item.written_up {
        line = line.child(badge("Written up", t.accent_soft, t.tint));
    }
    line.on_press(move |s: &mut AppState| {
        select_walkthrough(s, &id);
    })
}

// ---------------------------------------------------------------------------
// Right Stage: Automatic Writing / Live Capture / Draft Recovery / Full Review
// ---------------------------------------------------------------------------

fn storyboard_pane(s: &AppState, t: &Theme, width: f32) -> El {
    // 1. Automatic post-finish AI write-up progress stage
    if let Some(job) = &s.wt_deep.writing_job
        && job.automatic
    {
        return panel(t)
            .key("wt-auto-writing-panel")
            .center()
            .padding(28.0)
            .child(writing_status_banner(s, t, job).w_full().max_w(520.0));
    }

    if s.wt_deep.finishing {
        return panel(t)
            .key("wt-finishing-panel")
            .center()
            .child(heading(t, "Finishing walkthrough…"));
    }

    // 2. Active live recording stage
    if s.walkthrough_recording
        && let Some(active) = &s.active_walkthrough
    {
        return live_capture_pane(s, t, active, width);
    }

    // 3. Selected walkthrough (Interrupted Draft OR Completed Review)
    let Some(detail) = s.selected_walkthrough.as_ref() else {
        return empty_stage(s, t);
    };

    if detail.status == "interrupted" {
        return panel(t)
            .key("wt-draft-panel")
            .child(draft_recovery_view(s, t, detail, false));
    }

    super::walkthrough_review::view(s, t, detail, false, width)
}

pub(super) fn writing_status_banner(
    _s: &AppState,
    t: &Theme,
    job: &ow_walkthrough::write_up::WalkthroughWriting,
) -> El {
    let cancel_id = job.id.clone();
    let cancel_op = job.operation.clone();
    let stopping = job.stopping;
    row()
        .key(format!("wt-writing-status-{}", job.operation))
        .w_full()
        .px(14.0)
        .py(11.0)
        .gap(12.0)
        .center_y()
        .justify_between()
        .radius(12.0)
        .fill(t.purple_wash)
        .border(1.0, t.purple.alpha(0.5))
        .child(
            row()
                .gap(10.0)
                .center_y()
                .grow(1.0)
                .min_w(0.0)
                .child(icon(&icons::WAND_SPARKLES, 18.0).color(t.purple))
                .child(
                    col()
                        .gap(2.0)
                        .grow(1.0)
                        .min_w(0.0)
                        .child(
                            text(crate::state_walkthrough::writing_label(job))
                                .wrap()
                                .w_full()
                                .font(font(13.5, 650.0))
                                .color(t.text),
                        )
                        .child(
                            text(if job.section.is_some() {
                                "If you stop, the recording will stay in Drafts."
                            } else if job.automatic {
                                "Your as-spoken walkthrough is already saved."
                            } else {
                                "Your saved versions are safe while the new write-up runs."
                            })
                            .font(font(11.5, 420.0))
                            .wrap()
                            .w_full()
                            .color(t.muted),
                        ),
                ),
        )
        .child(
            pill_button(
                t,
                "wt-cancel-writeup-btn",
                if stopping {
                    "Stopping…"
                } else if job.section.is_some() {
                    "Stop transcription"
                } else {
                    "Cancel write-up"
                },
                Some(&icons::X),
                false,
            )
            .on_press(move |s: &mut AppState| {
                if !stopping && let Some(b) = s.backend.clone() {
                    b.cancel_walkthrough_writeup(cancel_id.clone(), cancel_op.clone());
                }
            }),
        )
}

pub(crate) fn live_shortcuts(finish: &str, screenshot: &str) -> String {
    let finish = finish.trim();
    let screenshot = screenshot.trim();
    match (finish.is_empty(), screenshot.is_empty()) {
        (true, true) => {
            "Use Take screenshot to add a step, then Finish Walkthrough to save.".into()
        }
        (true, false) => format!("Screenshot with {screenshot}"),
        (false, true) => format!("Finish with {finish}"),
        (false, false) => format!("Finish with {finish} · Screenshot with {screenshot}"),
    }
}

fn live_capture_pane(s: &AppState, t: &Theme, detail: &UiWalkthroughDetail, width: f32) -> El {
    let paused = s.walkthrough_paused;
    let wid = detail.id.clone();
    let title = row()
        .gap(10.0)
        .center_y()
        .child(
            el().size(12.0, 12.0)
                .radius(6.0)
                .fill(if paused { t.amber } else { t.red }),
        )
        .child(heading(
            t,
            if paused {
                "Walkthrough paused"
            } else {
                "Recording your walkthrough"
            },
        ));
    let tools = live_tools(s, t, detail);
    if detail.shots.is_empty() {
        let keys = live_shortcuts(
            &s.settings.walkthrough_hotkey,
            &s.settings.screenshot_hotkey,
        );
        return panel(t)
            .key("wt-live-panel")
            .child(
                col()
                    .w_full()
                    .grow(1.0)
                    .center()
                    .gap(8.0)
                    .min_h(0.0)
                    .padding(if width < 400.0 { 10.0 } else { 24.0 })
                    .child(title)
                    .child(
                        text(keys)
                            .w_full()
                            .font(font(14.0, 480.0).lh(19.0))
                            .wrap()
                            .color(t.text),
                    )
                    .child(
                        text("It opens here as a storyboard when you finish.")
                            .wrap()
                            .w_full()
                            .font(font(12.0, 420.0).lh(16.0))
                            .color(t.muted),
                    ),
            )
            .child(divider(t))
            .child(tools);
    }

    let header = col()
        .w_full()
        .px(24.0)
        .py(16.0)
        .gap(4.0)
        .child(title)
        .child(
            text(format!(
                "{} · {} screenshot{} · It opens here as a storyboard when you finish.",
                fmt_clock(s.walkthrough_ui.elapsed_secs as u64),
                detail.shots.len(),
                if detail.shots.len() == 1 { "" } else { "s" }
            ))
            .font(font(12.0, 420.0).lh(16.0))
            .wrap()
            .w_full()
            .color(t.muted),
        );

    let mut body = col().w_full().padding(20.0).gap(12.0);
    for (idx, shot) in detail.shots.iter().enumerate() {
        let sid = shot.id.clone();
        let sid_edit = sid.clone();
        let sid_up = sid.clone();
        let sid_dn = sid.clone();
        let sid_rm = sid.clone();
        let wid_edit = wid.clone();
        let wid_up = wid.clone();
        let wid_dn = wid.clone();
        let wid_rm = wid.clone();
        let thumb = if let Some(px) = s.media.pixels(&shot.id) {
            el().w(180.0)
                .h(108.0)
                .radius(8.0)
                .pixels_fit(px, SurfaceFit::Fit)
                .border(1.0, t.border)
        } else {
            el().w(180.0)
                .h(108.0)
                .radius(8.0)
                .center()
                .fill(t.field)
                .border(1.0, t.border)
                .child(icon(&icons::CAMERA, 18.0).color(t.faint))
        };
        body = body.child(
            card(t).key(format!("wt-live-shot-{}", shot.id)).child(
                (if width < 590.0 {
                    col().items_center()
                } else {
                    row().center_y()
                })
                .w_full()
                .gap(12.0)
                .child(thumb)
                .child(
                    (if width < 590.0 {
                        col().w_full()
                    } else {
                        col().grow(1.0)
                    })
                    .min_w(0.0)
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .flex_wrap()
                            .gap(6.0)
                            .justify_between()
                            .center_y()
                            .child(
                                row()
                                    .gap(8.0)
                                    .center_y()
                                    .child(badge(
                                        format!("Step {}", shot.step_number),
                                        Color::WHITE,
                                        t.accent,
                                    ))
                                    .child(
                                        text(format!(
                                            "Captured at {}",
                                            fmt_clock(shot.timestamp_sec as u64)
                                        ))
                                        .font(font(12.0, 500.0))
                                        .color(t.muted),
                                    ),
                            )
                            .child(
                                row()
                                    .gap(4.0)
                                    .child(
                                        icon_button(
                                            t,
                                            format!("live-ed-{sid}"),
                                            "Annotate",
                                            &icons::EDIT,
                                            t.accent_soft,
                                            26.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState, tx: &mut Tx| {
                                                crate::bridge_walkthrough::annotate_shot(
                                                    s, tx, &wid_edit, &sid_edit,
                                                );
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("live-up-{sid}"),
                                            "Move up",
                                            &icons::ARROW_UP,
                                            t.muted,
                                            26.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
                                                if idx > 0
                                                    && let Some(b) = s.backend.clone()
                                                {
                                                    b.edit_walkthrough_board(
                                                        wid_up.clone(),
                                                        LiveBoardEdit::Up {
                                                            shot_id: sid_up.clone(),
                                                        },
                                                    );
                                                }
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("live-dn-{sid}"),
                                            "Move down",
                                            &icons::ARROW_DOWN,
                                            t.muted,
                                            26.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
                                                if let Some(b) = s.backend.clone() {
                                                    b.edit_walkthrough_board(
                                                        wid_dn.clone(),
                                                        LiveBoardEdit::Down {
                                                            shot_id: sid_dn.clone(),
                                                        },
                                                    );
                                                }
                                            },
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            t,
                                            format!("live-rm-{sid}"),
                                            "Remove",
                                            &icons::TRASH,
                                            t.red_text,
                                            26.0,
                                        )
                                        .on_press(
                                            move |s: &mut AppState| {
                                                if let Some(b) = s.backend.clone() {
                                                    b.edit_walkthrough_board(
                                                        wid_rm.clone(),
                                                        LiveBoardEdit::Remove {
                                                            shot_id: sid_rm.clone(),
                                                        },
                                                    );
                                                }
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        text(if shot.window_title.is_empty() {
                            "Desktop capture".to_owned()
                        } else {
                            shot.window_title.clone()
                        })
                        .font(font(12.0, 440.0))
                        .truncate()
                        .w_full()
                        .color(t.faint),
                    ),
                ),
            ),
        );
    }

    panel(t)
        .key("wt-live-panel")
        .child(header)
        .child(divider(t))
        .child(
            col()
                .key("wt-live-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(body),
        )
        .child(divider(t))
        .child(tools)
}

/// What the recording can be told to do from here. The floating column has the same.
fn live_tools(s: &AppState, t: &Theme, detail: &UiWalkthroughDetail) -> El {
    let paused = s.walkthrough_paused;
    let countdown = s.wt_deep.snap_countdown_secs;
    let snap_id = detail.id.clone();
    let undo_id = detail.id.clone();
    let pause_id = detail.id.clone();
    let note_id = detail.id.clone();
    let mut bar = row()
        .w_full()
        .flex_wrap()
        .px(20.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .child(
            pill_button(
                t,
                "wt-snap-btn",
                if countdown > 0 {
                    format!("Cancel · {countdown}s")
                } else {
                    "Take screenshot".to_owned()
                },
                Some(if countdown > 0 {
                    &icons::CLOCK
                } else {
                    &icons::CAMERA
                }),
                true,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| snap_step(s, &snap_id, tx)),
        );
    if !detail.shots.is_empty() {
        bar = bar.child(
            pill_button(t, "wt-undo-live", "Undo", Some(&icons::UNDO), false)
                .help("Undo last capture")
                .on_press(move |s: &mut AppState| {
                    if !s.wt_deep.finishing
                        && let Some(b) = s.backend.clone()
                    {
                        b.edit_walkthrough_board(undo_id.clone(), LiveBoardEdit::Undo);
                    }
                }),
        );
    }
    bar = bar.child(
        pill_button(
            t,
            "wt-pause-btn",
            if paused { "Resume" } else { "Pause" },
            Some(if paused { &icons::PLAY } else { &icons::PAUSE }),
            false,
        )
        .on_press(move |s: &mut AppState| {
            if let Some(b) = s.backend.clone() {
                b.pause_walkthrough(pause_id.clone(), !paused);
            } else {
                s.walkthrough_paused = !paused;
            }
        }),
    );
    if detail.notes_enabled || s.backend.is_none() {
        let on = s.walkthrough_ui.note_held;
        bar = bar.child(
            pill_button(
                t,
                "wt-hold-note",
                if on { "End note" } else { "Note for the agent" },
                Some(&icons::STICKY_NOTE),
                on,
            )
            .help("What you say goes to the AI write-up, not into the document")
            .on_press(move |s: &mut AppState| {
                if s.walkthrough_paused || s.wt_deep.finishing {
                    return;
                }
                let next = !s.walkthrough_ui.note_held;
                if let Some(b) = s.backend.clone() {
                    b.hold_walkthrough_note(note_id.clone(), next);
                } else {
                    s.walkthrough_ui.note_held = next;
                }
            }),
        );
    }
    bar.child(
        pill_button(
            t,
            "wt-live-ink",
            "Draw",
            Some(&icons::EDIT),
            s.ink_session.is_some(),
        )
        .help("Draw on the screen")
        .on_press(toggle_ink),
    )
    .child(
        pill_button(
            t,
            "wt-pop-column",
            "Floating column",
            Some(&icons::EXTERNAL_LINK),
            s.walkthrough_column_window.is_some(),
        )
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            if s.walkthrough_column_window.is_some() {
                crate::windows::walkthrough_column::close(s);
            } else {
                crate::windows::walkthrough_column::open(s, tx);
            }
        }),
    )
}

/// Takes the walkthrough's next screenshot, or stops the countdown to one.
fn snap_step(s: &mut AppState, id: &str, tx: &mut Tx) {
    if s.walkthrough_paused || s.wt_deep.finishing {
        return;
    }
    if s.wt_deep.snap_countdown_secs > 0 {
        if let Some(b) = s.backend.clone() {
            b.cancel_snap_countdown(id.to_owned());
        } else {
            s.wt_deep.snap_countdown_secs = 0;
        }
        return;
    }
    if let Some(b) = s.backend.clone() {
        let mode = parse_snap_mode(&s.walkthrough_ui.snap_mode);
        b.request_walkthrough_snap(id.to_owned(), Some(mode));
    } else {
        s.snap_session = Some(SnapSessionState::new(
            SnapDestination::WalkthroughShot {
                walkthrough_id: id.to_owned(),
                shot_id: None,
            },
            make_demo_screenshot(1, 1280, 800),
            false,
        ));
        crate::windows::snap::open(s, tx);
    }
}

// ---------------------------------------------------------------------------
// Interrupted Draft Recovery View (`WalkthroughDraft.tsx` parity)
// ---------------------------------------------------------------------------

fn draft_recovery_view(
    s: &AppState,
    t: &Theme,
    detail: &UiWalkthroughDetail,
    in_library: bool,
) -> El {
    let id = detail.id.clone();
    let audio_ready = detail.draft_audio_ready == Some(true);
    let busy = s.wt_deep.draft_busy;
    let resume_id = id.clone();
    let attach_id = id.clone();
    let recover_id = id.clone();
    let delete_id = id;

    let mut actions = row().w_full().gap(8.0).center_y().child(
        pill_button(
            t,
            "wt-draft-resume",
            if busy == Some(WalkthroughDraftAction::Resume) {
                "Resuming…"
            } else {
                "Resume recording"
            },
            Some(&icons::MIC),
            true,
        )
        .on_press(move |s: &mut AppState| {
            if s.wt_deep.draft_busy.is_some() {
                return;
            }
            if let Some(b) = s.backend.clone() {
                s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Resume);
                let style = s
                    .settings
                    .walkthrough_ai_writeup
                    .then(|| "Walkthrough".to_owned());
                b.walkthrough_draft(
                    resume_id.clone(),
                    WalkthroughDraftAction::Resume,
                    s.walkthrough_ui.auto_mode,
                    style,
                );
            }
        }),
    );

    if !audio_ready {
        actions = actions.child(
            pill_button(
                t,
                "wt-draft-attach",
                if busy == Some(WalkthroughDraftAction::Attach) {
                    "Attaching…"
                } else {
                    "Choose WAV…"
                },
                Some(&icons::UPLOAD),
                false,
            )
            .on_press(move |s: &mut AppState| {
                if s.wt_deep.draft_busy.is_some() {
                    return;
                }
                if let Some(b) = s.backend.clone() {
                    s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Attach);
                    b.walkthrough_draft(
                        attach_id.clone(),
                        WalkthroughDraftAction::Attach,
                        false,
                        None,
                    );
                }
            }),
        );
    }

    actions = actions.child(
        pill_button(
            t,
            "wt-draft-recover",
            if busy == Some(WalkthroughDraftAction::Recover) {
                "Recovering…"
            } else {
                "Recover draft"
            },
            Some(&icons::FILE_TEXT),
            false,
        )
        .on_press(move |s: &mut AppState| {
            if s.wt_deep.draft_busy.is_some() {
                return;
            }
            if let Some(b) = s.backend.clone() {
                s.wt_deep.draft_busy = Some(WalkthroughDraftAction::Recover);
                b.walkthrough_draft(
                    recover_id.clone(),
                    WalkthroughDraftAction::Recover,
                    false,
                    None,
                );
            }
        }),
    );

    let mut notice = card(t)
        .gap(10.0)
        .fill(t.amber_wash)
        .border(1.0, t.amber.alpha(0.5))
        .child(
            text("This walkthrough was interrupted")
                .font(font(14.5, 650.0))
                .color(t.amber_text),
        )
        .child(
            text(if audio_ready {
                "Continue recording, or turn the saved audio and screenshots into a finished document."
            } else {
                "Your screenshots are saved. Recover draft will look for the recording again, or you can attach a saved WAV file."
            })
            .font(font(12.5, 430.0).lh(18.5))
            .color(t.body)
            .wrap()
            .w_full(),
        )
        .child(actions);

    if let Some(err) = &s.wt_deep.draft_error {
        notice = notice.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let mut body = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(4.0)
                        .child(heading(
                            t,
                            if detail.title.is_empty() {
                                "Interrupted Walkthrough"
                            } else {
                                &detail.title
                            },
                        ))
                        .child(
                            row()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    text(format!(
                                        "{} screenshot{}",
                                        detail.shot_count,
                                        if detail.shot_count == 1 { "" } else { "s" }
                                    ))
                                    .font(font(12.0, 450.0))
                                    .color(t.muted),
                                )
                                .child(if audio_ready {
                                    text(format!("· {}", fmt_clock(detail.duration_sec)))
                                        .font(font(12.0, 450.0))
                                        .color(t.muted)
                                } else {
                                    el()
                                })
                                .child(badge("Interrupted", t.amber_text, t.amber_wash)),
                        ),
                )
                .child(if !in_library {
                    icon_button(t, "wt-draft-close", "Close draft", &icons::X, t.muted, 30.0)
                        .on_press(|s: &mut AppState| {
                            s.selected_walkthrough = None;
                            s.wt_deep.synced_detail_id = None;
                        })
                } else {
                    el()
                }),
        )
        .child(notice);

    if !detail.shots.is_empty() {
        let mut thumbs = row().w_full().gap(10.0);
        for shot in detail.shots.iter().take(5) {
            let tile = if let Some(px) = s.media.pixels(&shot.id) {
                el().key(format!("draft-shot-{}", shot.id))
                    .size(132.0, 84.0)
                    .radius(8.0)
                    .pixels_fit(px, SurfaceFit::Fit)
                    .border(1.0, t.border)
            } else {
                el().key(format!("draft-shot-{}", shot.id))
                    .size(132.0, 84.0)
                    .radius(8.0)
                    .center()
                    .fill(t.field)
                    .border(1.0, t.border)
                    .child(badge(format!("#{}", shot.step_number), t.muted, t.surface))
            };
            thumbs = thumbs.child(tile);
        }
        body = body
            .child(section_label(t, "Saved screenshots"))
            .child(thumbs);
    }

    let delete_bar = if s.wt_deep.draft_delete_confirm {
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("Delete this draft and its recording?")
                    .font(font(12.5, 500.0))
                    .color(t.muted),
            )
            .child(
                pill_button(t, "wt-draft-keep", "Keep draft", None, false).on_press(
                    |s: &mut AppState| {
                        s.wt_deep.draft_delete_confirm = false;
                    },
                ),
            )
            .child(
                danger_button(
                    t,
                    "wt-draft-del-yes",
                    "Delete permanently",
                    Some(&icons::TRASH),
                )
                .on_press(move |s: &mut AppState| {
                    s.wt_deep.draft_delete_confirm = false;
                    if let Some(b) = s.backend.clone() {
                        b.delete_walkthrough(delete_id.clone());
                    } else {
                        s.selected_walkthrough = None;
                    }
                }),
            )
    } else {
        row().child(
            danger_button(t, "wt-draft-del", "Delete draft", Some(&icons::TRASH)).on_press(
                |s: &mut AppState| {
                    s.wt_deep.draft_delete_confirm = true;
                },
            ),
        )
    };

    col()
        .key("wt-draft-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(body.child(divider(t)).child(delete_bar))
}

// ---------------------------------------------------------------------------
// Walkthrough Send Popover (with Real `walkthrough_send_threads` T3 Code list)
// ---------------------------------------------------------------------------

pub(super) fn review_send_popover(
    s: &AppState,
    t: &Theme,
    id: &str,
    version: u32,
    dirty: bool,
    busy: bool,
) -> El {
    let mut box_col = col()
        .key("wt-send-popover")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .radius(10.0)
        .fill(t.field)
        .border(1.0, t.border_strong);

    if let Some(target) = s.wt_deep.send_selected_target.clone() {
        let name = agent_display_label(&target);
        box_col = box_col.child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    pill_button(
                        t,
                        "wt-send-back",
                        if target == "t3" {
                            "Back · New T3 Code thread".to_owned()
                        } else {
                            format!("Back · {name}")
                        },
                        Some(&icons::CHEVRON_LEFT),
                        false,
                    )
                    .on_press(|s: &mut AppState| s.wt_deep.send_selected_target = None),
                )
                .child(
                    icon_button(t, "wt-send-close-2", "Close", &icons::X, t.muted, 24.0)
                        .on_press(|s: &mut AppState| s.walkthrough_ui.send_menu_open = false),
                ),
        );

        let mut places: Vec<(String, String)> = Vec::new();
        if let Some(opts) = &s.walkthrough_ui.send_options {
            for p in &opts.projects {
                places.push((p.title.clone(), p.folder.clone()));
            }
            if target != "t3" {
                for folder in &opts.recent_folders {
                    let lbl = std::path::Path::new(folder)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(folder)
                        .to_owned();
                    places.push((lbl, folder.clone()));
                }
            }
        }
        for (idx, (title, folder)) in places.into_iter().enumerate() {
            let sid = id.to_owned();
            let tgt = target.clone();
            let disp = name.clone();
            let folder_sub = folder.clone();
            box_col = box_col.child(
                row()
                    .key(format!("wt-send-folder-{idx}"))
                    .role("button")
                    .label(format!("Send to {title}"))
                    .focusable(true)
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(8.0)
                    .center_y()
                    .radius(8.0)
                    .fill(t.surface)
                    .border(1.0, t.border)
                    .hover_fill(t.hover)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if busy {
                            return;
                        }
                        let dest = WalkthroughSendDestination {
                            target: tgt.clone(),
                            folder: folder.clone(),
                            thread_id: String::new(),
                            thread_title: String::new(),
                            remember: false,
                        };
                        if dirty {
                            save_current_review(
                                s,
                                tx,
                                None,
                                AfterWalkthroughSave::SendToAgent {
                                    version,
                                    destination: dest,
                                    display_name: disp.clone(),
                                },
                            );
                        } else if let Some(b) = s.backend.clone() {
                            s.wt_deep.send_busy = true;
                            s.toast(format!("Sending to {disp}…"), ToastTone::Info, tx);
                            b.send_walkthrough_to_agent_checked(
                                sid.clone(),
                                version,
                                dest,
                                disp.clone(),
                            );
                        } else {
                            s.walkthrough_ui.send_menu_open = false;
                            s.toast(
                                format!("Sent walkthrough to {disp}"),
                                ToastTone::Success,
                                tx,
                            );
                        }
                    })
                    .child(icon(&icons::FOLDER, 14.0).color(t.accent_soft))
                    .child(text(title).font(font(12.5, 560.0)).color(t.text))
                    .child(
                        text(folder_sub)
                            .font(font(11.0, 400.0))
                            .color(t.faint)
                            .truncate()
                            .grow(1.0),
                    ),
            );
        }

        if target != "t3" {
            let sid = id.to_owned();
            let tgt = target.clone();
            let disp = name.clone();
            let manual_sid = id.to_owned();
            let manual_tgt = target;
            let manual_disp = name;
            box_col = box_col
                .child(
                    row()
                        .center_y()
                        .w_full()
                        .gap(6.0)
                        .child(el().grow(1.0).child(single_line_input(
                            t,
                            "wt-send-folder",
                            "Or enter folder path…",
                            &s.walkthrough_ui.send_folder_input,
                            |s| &mut s.walkthrough_ui.send_folder_input,
                        )))
                        .child(
                            pill_button(t, "wt-send-manual-go", "Send", Some(&icons::SEND), true)
                                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                                    let folder =
                                        s.walkthrough_ui.send_folder_input.text.trim().to_owned();
                                    if folder.is_empty() {
                                        s.toast(
                                            "Enter or choose a folder path.",
                                            ToastTone::Warning,
                                            tx,
                                        );
                                        return;
                                    }
                                    let dest = WalkthroughSendDestination {
                                        target: manual_tgt.clone(),
                                        folder,
                                        thread_id: String::new(),
                                        thread_title: String::new(),
                                        remember: true,
                                    };
                                    if let Some(b) = s.backend.clone() {
                                        s.wt_deep.send_busy = true;
                                        b.send_walkthrough_to_agent_checked(
                                            manual_sid.clone(),
                                            version,
                                            dest,
                                            manual_disp.clone(),
                                        );
                                    }
                                }),
                        ),
                )
                .child(
                    pill_button(
                        t,
                        "wt-send-browse",
                        "Choose a folder…",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(move |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.pick_walkthrough_send_folder(
                                tgt.clone(),
                                disp.clone(),
                                sid.clone(),
                                version,
                            );
                        }
                    }),
                );
        }
        return box_col;
    }

    // Root Send menu: T3 Code (New thread + recent open threads) + Coding Agents
    box_col = box_col.child(
        row()
            .w_full()
            .justify_between()
            .center_y()
            .child(section_label(t, "Send walkthrough to agent"))
            .child(
                row()
                    .gap(4.0)
                    .child(
                        icon_button(
                            t,
                            "wt-send-refresh-threads",
                            "Refresh agents & threads",
                            &icons::REFRESH,
                            t.muted,
                            24.0,
                        )
                        .on_press(|s: &mut AppState| {
                            if let Some(b) = s.backend.clone() {
                                s.wt_deep.send_loading_options = true;
                                b.open_walkthrough_send_picker();
                            }
                        }),
                    )
                    .child(
                        icon_button(t, "wt-send-close", "Close", &icons::X, t.muted, 24.0)
                            .on_press(|s: &mut AppState| s.walkthrough_ui.send_menu_open = false),
                    ),
            ),
    );

    if s.wt_deep.send_loading_options && s.walkthrough_ui.send_options.is_none() {
        return box_col.child(
            text("Looking for coding agents and T3 Code threads…")
                .font(font(12.0, 440.0))
                .color(t.muted),
        );
    }

    if let Some(err) = &s.wt_deep.send_error {
        box_col = box_col.child(text(err.clone()).font(font(12.0, 500.0)).color(t.red_text));
    }

    let opts = s.walkthrough_ui.send_options.as_ref();
    let has_t3 = opts.is_some_and(|o| o.t3);
    if has_t3 {
        box_col = box_col.child(
            row()
                .gap(6.0)
                .center_y()
                .child(text("T3 Code").font(font(10.5, 700.0)).color(t.faint))
                .child(badge("Recent Threads", t.accent_soft, t.tint)),
        );
        if opts.is_some_and(|o| !o.projects.is_empty()) {
            box_col = box_col.child(
                pill_button(
                    t,
                    "wt-send-t3-new",
                    "New thread in project…",
                    Some(&icons::PLUS),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.wt_deep.send_selected_target = Some("t3".to_owned());
                }),
            );
        }
        if s.wt_deep.send_loading_threads {
            box_col = box_col.child(
                text("Looking for open threads…")
                    .font(font(11.5, 430.0))
                    .color(t.muted),
            );
        } else if s.wt_deep.send_threads.is_empty() {
            let msg = s
                .wt_deep
                .send_threads_error
                .as_deref()
                .unwrap_or("No open T3 Code threads.");
            box_col = box_col.child(text(msg).font(font(11.5, 430.0)).color(t.faint));
        } else {
            for thread in &s.wt_deep.send_threads {
                let sid = id.to_owned();
                let folder = thread.project.folder.clone();
                let tid = thread.id.clone();
                let ttitle = thread.title.clone();
                let label = format!("{} · {}", thread.title, thread.project.title);
                box_col = box_col.child(
                    row()
                        .key(format!("wt-t3-thread-{}", thread.id))
                        .role("button")
                        .label(format!("Send to T3 thread {label}"))
                        .focusable(true)
                        .w_full()
                        .px(10.0)
                        .h(32.0)
                        .gap(8.0)
                        .center_y()
                        .radius(8.0)
                        .fill(t.surface)
                        .border(1.0, t.border)
                        .hover_fill(t.hover)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if busy {
                                return;
                            }
                            let dest = WalkthroughSendDestination {
                                target: "t3".to_owned(),
                                folder: folder.clone(),
                                thread_id: tid.clone(),
                                thread_title: ttitle.clone(),
                                remember: false,
                            };
                            if dirty {
                                save_current_review(
                                    s,
                                    tx,
                                    None,
                                    AfterWalkthroughSave::SendToAgent {
                                        version,
                                        destination: dest,
                                        display_name: "T3 Code".to_owned(),
                                    },
                                );
                            } else if let Some(b) = s.backend.clone() {
                                s.wt_deep.send_busy = true;
                                s.toast("Sending to T3 Code…", ToastTone::Info, tx);
                                b.send_walkthrough_to_agent_checked(
                                    sid.clone(),
                                    version,
                                    dest,
                                    "T3 Code".to_owned(),
                                );
                            }
                        })
                        .child(badge(thread.state.clone(), t.accent_soft, t.tint))
                        .child(
                            text(label)
                                .font(font(12.0, 520.0))
                                .color(t.text)
                                .truncate()
                                .grow(1.0),
                        ),
                );
            }
        }
    }

    let agents: Vec<String> = opts
        .map(|o| o.agents.clone())
        .filter(|a| !a.is_empty())
        .unwrap_or_else(|| vec!["claude_code".into(), "codex".into(), "opencode_cli".into()]);
    let mut agent_row = row().w_full().gap(6.0).center_y();
    for ag in agents {
        let tgt = ag.clone();
        let lbl = agent_display_label(&ag);
        agent_row = agent_row.child(
            pill_button(
                t,
                format!("wt-send-ag-{ag}"),
                lbl,
                Some(&icons::TERMINAL),
                false,
            )
            .on_press(move |s: &mut AppState| {
                s.wt_deep.send_selected_target = Some(tgt.clone());
            }),
        );
    }

    box_col
        .child(text("New session").font(font(10.5, 700.0)).color(t.faint))
        .child(agent_row)
}

// ---------------------------------------------------------------------------
// Modals: Library, Prompt & Styles Editor, Screenshot Zoom, Confirmations
// ---------------------------------------------------------------------------

fn walkthrough_library_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let modal_w = (w - 32.0).min(1140.0);
    let modal_h = (h - 32.0).min(780.0);
    let stacked = modal_w < 790.0;

    let query = s.wt_deep.library_query.text.trim().to_ascii_lowercase();
    let filtered: Vec<&UiWalkthroughSummary> = s
        .walkthroughs
        .iter()
        .filter(|item| {
            if query.is_empty() {
                return true;
            }
            item.title.to_ascii_lowercase().contains(&query)
                || item
                    .reference
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(&query))
                || item.created_at.to_ascii_lowercase().contains(&query)
                || item.status.to_ascii_lowercase().contains(&query)
        })
        .collect();

    let selected_id = s
        .wt_deep
        .library_selected_id
        .as_deref()
        .or_else(|| s.selected_walkthrough.as_ref().map(|d| d.id.as_str()));
    let cur_dirty = s
        .selected_walkthrough
        .as_ref()
        .is_some_and(|d| s.wt_deep.is_dirty(d));

    let mut list_col = col().w_full().gap(6.0);
    if filtered.is_empty() {
        list_col = list_col.child(
            text(if s.wt_deep.library_loading {
                "Loading…"
            } else {
                "No walkthroughs found"
            })
            .font(font(12.5, 450.0))
            .color(t.muted)
            .px(8.0)
            .py(18.0),
        );
    } else {
        for item in filtered {
            let wid = item.id.clone();
            let active = selected_id == Some(item.id.as_str());
            let mut title_line = row().w_full().gap(6.0).center_y().child(
                text(if item.title.is_empty() {
                    "Untitled Walkthrough".to_owned()
                } else {
                    item.title.clone()
                })
                .font(font(12.5, 620.0))
                .color(t.text)
                .truncate()
                .grow(1.0),
            );
            if let Some(rc) = &item.reference {
                title_line = title_line.child(ref_chip(s, t, "wt-libm", rc));
            }
            let mut meta_line = row().w_full().gap(6.0).center_y();
            if item.status == "interrupted" {
                meta_line = meta_line.child(badge("Interrupted", t.amber_text, t.amber_wash));
            } else if item.written_up {
                meta_line = meta_line.child(badge("Write-up", t.purple_text, t.purple_wash));
            }
            meta_line = meta_line.child(
                text(format!(
                    "{} screenshot{} · {} · {}",
                    item.shot_count,
                    if item.shot_count == 1 { "" } else { "s" },
                    fmt_clock(item.duration_sec),
                    short_timestamp(&item.created_at)
                ))
                .font(font(11.0, 420.0))
                .color(t.faint)
                .truncate(),
            );

            list_col = list_col.child(
                col()
                    .key(format!("lib-modal-item-{}", item.id))
                    .role("button")
                    .label(format!("Select walkthrough {}", item.title))
                    .focusable(true)
                    .w_full()
                    .padding(10.0)
                    .gap(5.0)
                    .radius(10.0)
                    .fill(if active { t.tint } else { t.field })
                    .border(
                        1.0,
                        if active {
                            t.accent.alpha(0.65)
                        } else {
                            t.border
                        },
                    )
                    .hover_fill(if active { t.tint } else { t.hover })
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        select_walkthrough(s, &wid);
                        if stacked && s.wt_deep.pending_library_action.is_none() {
                            tx.scroll_into_view("wt-rev-header");
                        }
                    })
                    .child(title_line)
                    .child(meta_line),
            );
        }
    }

    // Retention policy picker
    let cur_days = s.wt_deep.retention.as_ref().map_or(0, |r| r.days);
    let mut ret_row = row().w_full().gap(4.0);
    for &(days, lbl) in RETENTION_PRESETS {
        let on = cur_days == days;
        ret_row = ret_row.child(
            row()
                .key(format!("wt-ret-{days}"))
                .role("radio")
                .label(format!("Keep walkthroughs {lbl}"))
                .checked(on)
                .focusable(true)
                .grow(1.0)
                .h(26.0)
                .center()
                .radius(7.0)
                .fill(if on { t.tint } else { t.field })
                .border(1.0, if on { t.accent.alpha(0.6) } else { t.border })
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if cur_days == days {
                        return;
                    }
                    if days > 0 {
                        s.wt_deep.pending_library_action = Some(PendingLibraryAction::Retention {
                            days,
                            label: lbl.to_owned(),
                        });
                    } else if let Some(policy) = s.wt_deep.retention.clone()
                        && let Some(b) = s.backend.clone()
                    {
                        s.wt_deep.library_loading = true;
                        b.set_walkthrough_retention(policy, 0);
                    } else {
                        s.toast("Retention set to Forever", ToastTone::Success, tx);
                    }
                })
                .child(
                    text(lbl)
                        .font(font(10.0, if on { 650.0 } else { 460.0 }))
                        .color(if on { t.accent_soft } else { t.muted }),
                ),
        );
    }

    let left_rail = col()
        .w(310.0)
        .h_full()
        .padding(14.0)
        .gap(10.0)
        .fill(t.rail)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(text("Walkthroughs").font(font(14.0, 650.0)).color(t.text))
                        .child(badge(format!("{}", s.walkthroughs.len()), t.muted, t.field)),
                )
                .child(
                    icon_button(
                        t,
                        "wt-lib-refresh",
                        "Refresh library",
                        &icons::REFRESH,
                        t.muted,
                        28.0,
                    )
                    .on_press(move |s: &mut AppState| {
                        if cur_dirty {
                            s.wt_deep.pending_library_action = Some(PendingLibraryAction::Refresh);
                        } else if let Some(b) = s.backend.clone() {
                            b.refresh_walkthroughs();
                            b.walkthrough_retention();
                            b.walkthrough_styles();
                        }
                    }),
                ),
        )
        .child(search_field(
            t,
            "wt-lib-search",
            "Search walkthroughs…",
            &s.wt_deep.library_query,
            |s| &mut s.wt_deep.library_query,
            Some(|s, _| s.wt_deep.library_query = TextEdit::new("")),
        ))
        .child(
            col()
                .key("wt-lib-list-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(list_col),
        )
        .child(divider(t))
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .center_y()
                        .child(section_label(t, "Keep walkthroughs"))
                        .child(badge(
                            if cur_days == 0 {
                                "Forever".to_owned()
                            } else {
                                format!("{cur_days}d")
                            },
                            t.accent_soft,
                            t.tint,
                        )),
                )
                .child(ret_row),
        );

    let right_stage = if s.backend.is_some()
        && selected_id.is_some()
        && s.selected_walkthrough.as_ref().map(|d| d.id.as_str()) != selected_id
    {
        col()
            .w_full()
            .h_full()
            .center()
            .child(text("Loading walkthrough…").color(t.muted))
    } else if let Some(detail) = &s.selected_walkthrough {
        if detail.status == "interrupted" {
            draft_recovery_view(s, t, detail, true)
        } else if matches!(detail.status.as_str(), "ready" | "completed") {
            super::walkthrough_review::view(
                s,
                t,
                detail,
                true,
                if stacked { modal_w } else { modal_w - 311.0 },
            )
        } else {
            col().w_full().h_full().center().child(empty_state(
                t,
                &icons::CAMERA,
                "Walkthrough in progress",
                "Finish this walkthrough to review its storyboard here.",
            ))
        }
    } else {
        col().w_full().h_full().center().child(empty_state(
            t,
            &icons::FOLDER,
            "Select a walkthrough",
            "Choose a walkthrough to inspect, edit, or export it.",
        ))
    };

    let body = if stacked {
        col()
            .key("wt-lib-narrow-scroll")
            .w_full()
            .h_full()
            .scroll(ScrollSpec::default())
            .child(
                col()
                    .w_full()
                    .child(left_rail.w_full().h(316.0))
                    .child(right_stage.w_full().h(650.0)),
            )
    } else {
        row()
            .w_full()
            .h_full()
            .child(left_rail)
            .child(el().w(1.0).h_full().fill(t.border))
            .child(right_stage.grow(1.0).min_w(0.0).h_full())
    };

    modal_shell(
        t,
        "wt-library-modal",
        "Walkthrough Library",
        (modal_w, modal_h),
        |s, _| close_library(s),
        body,
    )
}

fn prompt_styles_modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let Some(pm) = &s.wt_deep.prompt_modal else {
        return el();
    };
    let modal_w = (w - 32.0).min(620.0);
    let modal_h = (h - 32.0).min(560.0);
    let styles = s.wt_deep.effective_styles();
    let current_style = style_for_instructions(&pm.instructions_input.text, styles);
    let is_default_style = current_style
        .zip(styles.first())
        .is_some_and(|(cur, first)| cur.id == first.id);

    let title = match pm.mode {
        PromptModalMode::Redo => "Redo AI Write-up",
        _ if pm.naming => "Save as Write-up Style",
        PromptModalMode::Edit | PromptModalMode::New => "Walkthrough Write-up Prompt & Styles",
    };

    let subtitle = match pm.mode {
        PromptModalMode::Redo => {
            "Use these instructions once. Your default prompt for future walkthroughs stays unchanged."
        }
        _ if pm.naming => "Saving an existing style name replaces that style.",
        _ => "Tell the writer how to structure your screenshots and spoken narration.",
    };

    let mut content = col().w_full().padding(20.0).gap(12.0).child(
        text(subtitle)
            .font(font(12.0, 430.0).lh(17.0))
            .color(t.muted)
            .wrap()
            .w_full(),
    );

    if pm.deleting_confirm {
        let name = current_style
            .map(|st| st.name.as_str())
            .unwrap_or("this style");
        content = content.child(
            card(t)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.45))
                .gap(8.0)
                .child(
                    text(format!(
                        "Delete the style “{name}”? Its words will stay in your current prompt."
                    ))
                    .font(font(13.0, 520.0))
                    .color(t.text)
                    .wrap()
                    .w_full(),
                ),
        );
    } else {
        if !pm.naming {
            let mut preset_row = row().w_full().gap(6.0).flex_wrap();
            for st in styles.iter().take(5) {
                let on = current_style.is_some_and(|c| c.id == st.id);
                let sid = st.id.clone();
                let instr = st.instructions.clone();
                preset_row = preset_row.child(
                    pill_button(t, format!("pm-preset-{sid}"), st.name.clone(), None, on).on_press(
                        move |s: &mut AppState| {
                            if let Some(m) = &mut s.wt_deep.prompt_modal {
                                m.selected_style_id = Some(sid.clone());
                                m.instructions_input = TextEdit::new(&instr);
                                m.deleting_confirm = false;
                                m.error = None;
                            }
                        },
                    ),
                );
            }
            content = content
                .child(section_label(t, "Start from style"))
                .child(preset_row);
        }

        if pm.naming || pm.mode == PromptModalMode::Redo {
            content = content
                .child(section_label(
                    t,
                    if pm.mode == PromptModalMode::Redo {
                        "Name to save as a style (optional)"
                    } else {
                        "Style name"
                    },
                ))
                .child(single_line_input(
                    t,
                    "pm-style-name",
                    "e.g. Support runbook…",
                    &pm.name_input,
                    |s| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            &mut m.name_input
                        } else {
                            &mut s.wt_deep.fallback_edit
                        }
                    },
                ));
        }

        content = content
            .child(section_label(
                t,
                if pm.mode == PromptModalMode::Redo {
                    "What should the write-up be?"
                } else {
                    "Instructions"
                },
            ))
            .child(
                col()
                    .key("pm-instructions-box")
                    .w_full()
                    .h(148.0)
                    .padding(10.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .clip_rounded(10.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        text_input(&pm.instructions_input, font(13.0, 430.0).lh(19.0))
                            .key("pm-instructions")
                            .label("Write-up instructions")
                            .w_full()
                            .color(t.text)
                            .placeholder(
                                "Describe how the AI should organize your walkthrough…",
                                t.faint,
                            )
                            .on_edit(|s: &mut AppState| {
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    &mut m.instructions_input
                                } else {
                                    &mut s.wt_deep.fallback_edit
                                }
                            }),
                    ),
            );

        if pm.mode == PromptModalMode::Edit && !pm.naming {
            let mut helpers = row().w_full().gap(8.0).center_y();
            if current_style.is_some() && !is_default_style {
                helpers = helpers.child(
                    danger_button(t, "pm-delete-style", "Delete style…", Some(&icons::TRASH))
                        .on_press(|s: &mut AppState| {
                            if let Some(m) = &mut s.wt_deep.prompt_modal {
                                m.deleting_confirm = true;
                            }
                        }),
                );
            }
            if current_style.is_none() && !pm.instructions_input.text.trim().is_empty() {
                helpers = helpers.child(
                    pill_button(
                        t,
                        "pm-save-as-style",
                        "Save as style…",
                        Some(&icons::PLUS),
                        false,
                    )
                    .on_press(|s: &mut AppState| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            m.naming = true;
                            m.error = None;
                        }
                    }),
                );
            }
            content = content.child(helpers);
        }
    }

    if let Some(err) = &pm.error {
        content = content.child(
            text(err.clone())
                .font(font(12.0, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full(),
        );
    }

    let primary_label = if pm.deleting_confirm {
        "Delete style"
    } else if pm.mode == PromptModalMode::Redo {
        "Redo write-up"
    } else if pm.naming {
        "Save style"
    } else {
        "Save"
    };

    let del_style_id = current_style.map(|st| st.id.clone());
    let footer = row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .child(
            text(if pm.saving { "Saving…" } else { "" })
                .font(font(11.5, 450.0))
                .color(t.muted),
        )
        .child(
            row()
                .gap(8.0)
                .child(pill_button(t, "pm-cancel", "Cancel", None, false).on_press(
                    |s: &mut AppState| {
                        if let Some(m) = &mut s.wt_deep.prompt_modal {
                            if m.deleting_confirm {
                                m.deleting_confirm = false;
                                return;
                            }
                            if m.mode == PromptModalMode::Edit && m.naming {
                                m.naming = false;
                                m.name_input = TextEdit::new("");
                                m.error = None;
                                return;
                            }
                        }
                        s.wt_deep.prompt_modal = None;
                    },
                ))
                .child(if pm.deleting_confirm {
                    danger_button(t, "pm-confirm-del", primary_label, Some(&icons::TRASH)).on_press(
                        move |s: &mut AppState, tx: &mut Tx| {
                            let Some(id) = del_style_id.clone() else {
                                return;
                            };
                            if let Some(b) = s.backend.clone() {
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    m.saving = true;
                                }
                                b.edit_walkthrough_prompt(PromptEdit::Delete { id }, false, None);
                            } else {
                                s.wt_deep.styles.retain(|st| st.id != id);
                                if let Some(m) = &mut s.wt_deep.prompt_modal {
                                    m.deleting_confirm = false;
                                }
                                s.toast("Deleted style", ToastTone::Info, tx);
                            }
                        },
                    )
                } else {
                    pill_button(t, "pm-submit", primary_label, Some(&icons::SAVE), true).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            let Some(m) = &mut s.wt_deep.prompt_modal else {
                                return;
                            };
                            let words = m.instructions_input.text.trim().to_owned();
                            let name = m.name_input.text.trim().to_owned();
                            let mode = m.mode;
                            let naming = m.naming;
                            let redo_wid = m.redo_walkthrough_id.clone();

                            if words.is_empty() && (naming || mode == PromptModalMode::Redo) {
                                m.error = Some("Enter instructions for the write-up.".to_owned());
                                return;
                            }
                            if naming && name.is_empty() {
                                m.error = Some("Give the style a name.".to_owned());
                                return;
                            }

                            if let Some(b) = s.backend.clone() {
                                m.saving = true;
                                match mode {
                                    PromptModalMode::Redo => {
                                        let style_label = if !name.is_empty() {
                                            name.clone()
                                        } else {
                                            style_for_instructions(&words, &s.wt_deep.styles)
                                                .map(|st| st.name.clone())
                                                .unwrap_or_else(|| "Your own".to_owned())
                                        };
                                        if !name.is_empty() {
                                            let redo_tuple = redo_wid
                                                .map(|wid| (wid, style_label, words.clone()));
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Save {
                                                    name,
                                                    instructions: words,
                                                    preserve_prompt: true,
                                                },
                                                true,
                                                redo_tuple,
                                            );
                                        } else {
                                            s.wt_deep.prompt_modal = None;
                                            if let Some(wid) = redo_wid {
                                                let op = next_writeup_operation_id();
                                                s.walkthrough_writing = true;
                                                s.wt_deep.local_writeup_op = Some(op.clone());
                                                b.generate_walkthrough_writeup_op(
                                                    wid,
                                                    style_label,
                                                    Some(words),
                                                    op,
                                                );
                                            }
                                        }
                                    }
                                    PromptModalMode::New => {
                                        b.edit_walkthrough_prompt(
                                            PromptEdit::Save {
                                                name,
                                                instructions: words,
                                                preserve_prompt: false,
                                            },
                                            true,
                                            None,
                                        );
                                    }
                                    PromptModalMode::Edit => {
                                        if naming {
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Save {
                                                    name,
                                                    instructions: words,
                                                    preserve_prompt: false,
                                                },
                                                false,
                                                None,
                                            );
                                        } else {
                                            b.edit_walkthrough_prompt(
                                                PromptEdit::Use {
                                                    instructions: words,
                                                },
                                                true,
                                                None,
                                            );
                                        }
                                    }
                                }
                            } else {
                                s.walkthrough_ui.writeup_prompt = TextEdit::new(&words);
                                s.wt_deep.prompt_modal = None;
                                s.toast("Saved write-up instructions", ToastTone::Success, tx);
                            }
                        },
                    )
                }),
        );

    let body = col()
        .w_full()
        .h_full()
        .child(
            col()
                .key("pm-body-scroll")
                .w_full()
                .shrink_by(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec::default())
                .child(content),
        )
        .child(divider(t))
        .child(footer);

    modal_shell_fit(
        t,
        "wt-prompt-modal",
        title,
        (modal_w, modal_h),
        |s, _| s.wt_deep.prompt_modal = None,
        body,
    )
}

fn screenshot_zoom_modal(s: &AppState, t: &Theme, zoom: &ZoomShotState, [w, h]: [f32; 2]) -> El {
    let modal_w = (w - 32.0).min(980.0);
    let modal_h = (h - 32.0).min(720.0);
    let wid = zoom.walkthrough_id.clone();
    let ver = zoom.version;
    let sid = zoom.shot_id.clone();

    let stage = if let Some(err) = &zoom.error {
        col().w_full().grow(1.0).center().child(
            text(format!("Couldn't open screenshot: {err}"))
                .font(font(13.0, 500.0))
                .color(t.red_text),
        )
    } else if zoom.loading {
        col().w_full().grow(1.0).center().child(
            text("Loading full-resolution screenshot…")
                .font(font(13.0, 500.0))
                .color(t.muted),
        )
    } else if let Some(px) = s
        .media
        .pixels(&zoom.media_key)
        .or_else(|| s.media.pixels(&zoom.shot_id))
    {
        el().w_full()
            .grow(1.0)
            .min_h(0.0)
            .padding(14.0)
            .pixels_fit(px, SurfaceFit::Fit)
    } else {
        col().w_full().grow(1.0).center().child(
            text("Screenshot preview unavailable.")
                .font(font(13.0, 500.0))
                .color(t.muted),
        )
    };

    let body = col()
        .w_full()
        .h_full()
        .child(stage)
        .child(divider(t))
        .child(
            row()
                .w_full()
                .px(18.0)
                .py(11.0)
                .gap(8.0)
                .center_y()
                .justify_between()
                .child(
                    text(zoom.title.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(font(12.0, 500.0))
                        .color(t.muted),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            pill_button(
                                t,
                                "wt-zoom-copy",
                                "Copy Screenshot",
                                Some(&icons::COPY),
                                true,
                            )
                            .on_press(
                                move |s: &mut AppState, tx: &mut Tx| {
                                    if let Some(b) = s.backend.clone() {
                                        b.copy_walkthrough_screenshot(
                                            wid.clone(),
                                            ver,
                                            sid.clone(),
                                        );
                                    } else {
                                        s.toast("Screenshot copied.", ToastTone::Success, tx);
                                    }
                                },
                            ),
                        )
                        .child(
                            pill_button(t, "wt-zoom-close", "Close", None, false).on_press(
                                |s: &mut AppState| {
                                    s.wt_deep.zoom_shot = None;
                                },
                            ),
                        ),
                ),
        );

    modal_shell(
        t,
        "wt-zoom-modal",
        format!("Screenshot · {}", zoom.title),
        (modal_w, modal_h),
        |s, _| s.wt_deep.zoom_shot = None,
        body,
    )
}

fn delete_confirm_modal(t: &Theme, id: &str, width: f32) -> El {
    let del_id = id.to_owned();
    let body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(
            text("Delete this walkthrough and all of its saved screenshots and documents permanently?")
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
                    pill_button(t, "wt-del-cancel", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            s.wt_deep.delete_confirm_id = None;
                        },
                    ),
                )
                .child(
                    danger_button(t, "wt-del-confirm", "Delete walkthrough", Some(&icons::TRASH))
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            s.wt_deep.delete_confirm_id = None;
                            if let Some(b) = s.backend.clone() {
                                b.delete_walkthrough(del_id.clone());
                            } else {
                                s.walkthroughs.retain(|w| w.id != del_id);
                                if s.selected_walkthrough
                                    .as_ref()
                                    .is_some_and(|w| w.id == del_id)
                                {
                                    s.selected_walkthrough = None;
                                }
                                s.toast("Walkthrough deleted", ToastTone::Info, tx);
                            }
                        }),
                ),
        );

    modal_shell_fit(
        t,
        "wt-delete-confirm-modal",
        "Delete walkthrough?",
        ((width - 24.0).min(440.0), 400.0),
        |s, _| s.wt_deep.delete_confirm_id = None,
        body,
    )
}

fn library_confirm_modal(
    s: &AppState,
    t: &Theme,
    pending: &PendingLibraryAction,
    width: f32,
) -> El {
    let is_retention = matches!(pending, PendingLibraryAction::Retention { .. });
    let title = if is_retention {
        "Keep walkthroughs"
    } else {
        "Discard unsaved changes?"
    };
    let msg = match pending {
        PendingLibraryAction::Retention { label, .. } => format!(
            "Delete completed walkthroughs older than {} now and at each startup? Interrupted drafts and standalone screenshots are kept.",
            label.to_lowercase()
        ),
        _ => {
            let cur_title = s
                .selected_walkthrough
                .as_ref()
                .map_or("this walkthrough", |d| d.title.as_str());
            format!("Unsaved changes to “{cur_title}” will be discarded.")
        }
    };
    let confirm_lbl = if is_retention {
        "Delete expired walkthroughs"
    } else {
        "Discard changes"
    };
    let action_clone = pending.clone();

    let body = col()
        .w_full()
        .padding(20.0)
        .gap(16.0)
        .child(
            text(msg)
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
                    pill_button(t, "wt-lib-cfm-cancel", "Cancel", None, false).on_press(
                        |s: &mut AppState| {
                            s.wt_deep.pending_library_action = None;
                        },
                    ),
                )
                .child(
                    danger_button(t, "wt-lib-cfm-ok", confirm_lbl, None).on_press(
                        move |s: &mut AppState| {
                            s.wt_deep.pending_library_action = None;
                            if !is_retention && let Some(d) = s.selected_walkthrough.clone() {
                                s.wt_deep.discard_draft(&d);
                            }
                            match action_clone.clone() {
                                PendingLibraryAction::Close => {
                                    s.wt_deep.library_open = false;
                                }
                                PendingLibraryAction::Select(id) => {
                                    s.wt_deep.library_selected_id = Some(id.clone());
                                    if let Some(b) = s.backend.clone() {
                                        b.load_walkthrough_detail_full(id);
                                    }
                                }
                                PendingLibraryAction::Refresh => {
                                    if let Some(b) = s.backend.clone() {
                                        b.refresh_walkthroughs();
                                        b.walkthrough_retention();
                                        b.walkthrough_styles();
                                    }
                                }
                                PendingLibraryAction::Retention { days, .. } => {
                                    if let Some(policy) = s.wt_deep.retention.clone()
                                        && let Some(b) = s.backend.clone()
                                    {
                                        s.wt_deep.library_loading = true;
                                        b.set_walkthrough_retention(policy, days);
                                    }
                                }
                            }
                        },
                    ),
                ),
        );

    modal_shell_fit(
        t,
        "wt-lib-confirm-modal",
        title,
        ((width - 24.0).min(460.0), 400.0),
        |s, _| s.wt_deep.pending_library_action = None,
        body,
    )
}
