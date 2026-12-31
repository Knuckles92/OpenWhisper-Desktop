//! Main desktop window chrome: top status header bar, left navigation rail, responsive
//! bottom tab bar, History edge tab & slide-over column, dropdown menus, modals, and toasts.

use crate::app_models::WindowMode;
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::overlay;
use crate::pages;
use crate::state::{AppState, DropdownMenu, Page, SettingsGroup, ToastTone};
use crate::theme::{
    MORPH, MOTION_CALM, MOTION_INSTANT, MOTION_POP, MOTION_SNAP, Theme, font, mono,
};
use crate::widgets::icon_button;
use crate::windows;
use ow_app::controller::UiAppSettingsPatch;
use rune::{
    ChromeInsets, Color, Cursor, El, Icon, ScrollSpec, SurfaceFit, Transition, Tx, col, el, icon,
    row, text,
};

pub const WIDE_BREAKPOINT: f32 = 900.0;
pub const HISTORY_WIDTH: f32 = 340.0;

const DROP_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wma", "webm", "mp4", "mkv", "mov", "avi",
    "mpeg", "mpg", "m4v", "py", "owbackup",
];

fn attach_global_overlays(mut root: El, s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    if let Some(confirm) = &s.confirm_dialog {
        root = root.child(pages::modals::confirm_dialog_modal(t, confirm, size[0]));
    }
    if let Some(consent) = s.active_consent() {
        root = root.child(pages::modals::consent_modal(s, t, consent, size[0]));
    }
    if let Some(quit) = &s.quit_confirm {
        root = root.child(pages::modals::quit_confirm_modal(t, quit, size[0]));
    }
    if let Some(menu) = s.menu {
        root = root.child(dropdown_overlay(s, t, menu));
    }
    if s.file_drag_hover {
        root = root.child(
            col()
                .key("file-drop-overlay")
                .pin(Some(12.0), Some(52.0), Some(12.0), Some(12.0))
                .center()
                .radius(16.0)
                .fill(t.tint.alpha(0.92))
                .border(2.0, t.accent)
                .child(
                    col()
                        .items_center()
                        .gap(8.0)
                        .child(icon(&icons::UPLOAD, 32.0).color(t.accent_soft))
                        .child(
                            text("Drop audio/video to transcribe, .py to install plugin, or .owbackup to restore")
                                .font(font(14.5, 620.0))
                                .color(t.text),
                        ),
                ),
        );
    }
    if let Some(toast) = &s.toast {
        root = root.child(toast_banner(t, &toast.message, toast.tone));
    }
    root
}

#[must_use]
pub fn window(s: &AppState, t: &Theme, size: [f32; 2], chrome: ChromeInsets) -> El {
    // Fullscreen headless preview scenes for Snap Picker / Markup / Live Ink overlays.
    if rune::is_headless()
        && let Some(preview) = s.headless_surface_preview
    {
        match preview {
            "snap" => return windows::snap::snap_surface(s, t, size),
            "ink" => {
                let demo_bg = make_demo_screenshot(0, 1280, 800);
                return el()
                    .key("headless-ink-stage")
                    .w_full()
                    .h_full()
                    .child(
                        el().key("headless-ink-bg")
                            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                            .pixels_fit(&demo_bg.pixels, SurfaceFit::Stretch),
                    )
                    .child(windows::ink::ink_surface(s, t, size));
            }
            _ => {}
        }
    }

    if s.booting || s.boot_error.is_some() {
        let mut root = col()
            .key("startup")
            .w_full()
            .h_full()
            .fill(t.bg)
            .child(header_bar(s, t, size[0], chrome));
        let mut body = col().w_full().grow(1.0).center().padding(28.0).gap(14.0);
        if let Some(err) = &s.boot_error {
            body = body
                .child(icon(&icons::WARNING, 28.0).color(t.amber_text))
                .child(
                    text("RustyWhisper couldn't start")
                        .font(font(21.0, 640.0))
                        .color(t.text),
                )
                .child(
                    text(err.clone())
                        .font(font(14.0, 440.0))
                        .color(t.body)
                        .max_w(520.0)
                        .wrap(),
                )
                .child(
                    crate::widgets::pill_button(t, "boot-quit", "Quit", None, false)
                        .on_press(crate::request_quit),
                );
        } else {
            body = body
                .child(icon(&icons::MIC, 32.0).color(t.accent_soft))
                .child(
                    text("Opening RustyWhisper…")
                        .font(font(17.0, 600.0))
                        .color(t.text),
                );
        }
        root = root.child(body);
        return root;
    }

    if s.window_mode == WindowMode::Compact {
        let mode_bar = row()
            .key("compact-titlebar-drag")
            .w_full()
            .h(chrome.height.max(36.0))
            .pl(chrome.leading + 12.0)
            .pr(chrome.trailing + 10.0)
            .center_y()
            .justify_between()
            .fill(t.rail)
            .window_drag()
            .child(
                row()
                    .gap(7.0)
                    .center_y()
                    .child(icon(&icons::AUDIO_LINES, 14.0).color(t.accent_soft))
                    .child(
                        text("RustyWhisper · Compact")
                            .font(font(12.5, 620.0))
                            .color(t.text),
                    ),
            )
            .child(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(
                        icon_button(
                            t,
                            "cmp-bar-settings",
                            "Settings",
                            &icons::SLIDERS_HORIZONTAL,
                            t.muted,
                            26.0,
                        )
                        .on_press(|s: &mut AppState| {
                            s.switch_window_mode(WindowMode::Normal);
                            s.settings_open = true;
                        }),
                    )
                    .child(
                        icon_button(
                            t,
                            "cmp-bar-expand",
                            "Return to Studio",
                            &icons::MAXIMIZE,
                            t.muted,
                            26.0,
                        )
                        .on_press(|s: &mut AppState| s.switch_window_mode(WindowMode::Normal)),
                    ),
            );
        let root = col()
            .key("compact-mode-shell")
            .w_full()
            .h_full()
            .fill(t.bg)
            .child(mode_bar)
            .child(pages::compact::view(s, t).grow(1.0).min_h(0.0).w_full());
        return attach_global_overlays(root, s, t, size);
    }
    if s.window_mode == WindowMode::Host {
        let mode_bar = row()
            .key("host-titlebar-drag")
            .w_full()
            .h(chrome.height.max(38.0))
            .pl(chrome.leading + 14.0)
            .pr(chrome.trailing + 10.0)
            .center_y()
            .justify_between()
            .fill(t.rail)
            .window_drag()
            .child(
                row()
                    .gap(7.0)
                    .center_y()
                    .child(icon(&icons::SERVER, 14.0).color(t.purple_text))
                    .child(
                        text("RustyWhisper · Host Dashboard")
                            .font(font(13.0, 620.0))
                            .color(t.text),
                    ),
            )
            .child(
                icon_button(
                    t,
                    "host-bar-normal",
                    "Return to Studio",
                    &icons::ARROW_LEFT,
                    t.muted,
                    26.0,
                )
                .on_press(|s: &mut AppState| s.switch_window_mode(WindowMode::Normal)),
            );
        let root = col()
            .key("host-mode-shell")
            .w_full()
            .h_full()
            .fill(t.bg)
            .child(mode_bar)
            .child(pages::host::view(s, t, size).grow(1.0).min_h(0.0).w_full());
        return attach_global_overlays(root, s, t, size);
    }

    let [w, _h] = size;
    let wide = w >= WIDE_BREAKPOINT;
    let beside = if wide && s.history_open {
        HISTORY_WIDTH
    } else {
        0.0
    };
    let content_w = (w - beside - if wide { 100.0 } else { 0.0 }).max(320.0);

    let columns = content_w >= 760.0;
    let main_page = match s.page {
        Page::QuickRecord => pages::quick_record::view(s, t, columns, content_w),
        Page::Walkthrough => pages::walkthrough::view(s, t, columns, content_w),
        Page::Meeting => pages::meeting::view(s, t, columns, content_w),
    };

    let page_row = if wide {
        row()
            .key("page-row")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(nav_rail(s, t))
            .child(
                col()
                    .key("main-stage")
                    .role("main")
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .child(main_page.grow(1.0).min_w(0.0).h_full()),
            )
    } else {
        col()
            .key("page-row")
            .role("main")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(main_page.grow(1.0).min_h(0.0).w_full())
    };

    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(t.bg)
        .accepts_extensions(DROP_EXTENSIONS)
        .on_drop_hover(|s: &mut AppState, over, _| s.file_drag_hover = over)
        .on_drop_files(|s: &mut AppState, files, tx| s.handle_dropped_files(files, tx))
        .child(header_bar(s, t, w, chrome));

    if let Some(gpu_msg) = &s.remote_extra.gpu_crash_offer_message {
        root = root.child(
            row()
                .key("global-gpu-crash-banner")
                .w_full()
                .px(16.0)
                .py(7.0)
                .gap(10.0)
                .center_y()
                .justify_between()
                .fill(t.amber_wash)
                .border(t.hairline(), t.amber.alpha(0.42))
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(icon(&icons::WARNING, 14.0).color(t.amber_text))
                        .child(
                            text(gpu_msg.clone())
                                .font(font(12.0, 540.0))
                                .color(t.amber_text)
                                .truncate(),
                        ),
                )
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            crate::widgets::pill_button(
                                t,
                                "gpu-banner-cpu",
                                "Switch to CPU",
                                None,
                                true,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(true);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            }),
                        )
                        .child(
                            crate::widgets::pill_button(
                                t,
                                "gpu-banner-dismiss",
                                "Dismiss",
                                None,
                                false,
                            )
                            .on_press(|s: &mut AppState| {
                                if let Some(b) = s.backend.clone() {
                                    b.dismiss_gpu_crash_offer(false);
                                } else {
                                    s.remote_extra.gpu_crash_offer_message = None;
                                }
                            }),
                        ),
                ),
        );
    }

    let history_drawer = |shift: f32| {
        el().key("history-drawer")
            .h_full()
            .transition(Transition::offset(shift, 0.0))
            .transition_motion(MORPH, MOTION_SNAP)
            .child(pages::history::sidebar(s, t))
    };

    if wide {
        let mut workspace = row().key("workspace").w_full().grow(1.0).min_h(0.0).child(
            col()
                .key("workspace-body")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(page_row),
        );
        if s.history_open {
            workspace = workspace.child(history_drawer(60.0));
        }
        root = root.child(workspace);
        if !s.history_open {
            root = root.child(pages::history::edge_tab(s, t).key("history-edge-wrap"));
        }
    } else {
        root = root.child(page_row).child(bottom_tabs(s, t));
        if s.history_open {
            root = root.child(
                history_drawer(HISTORY_WIDTH)
                    .pin(None, Some(46.0), Some(0.0), Some(0.0))
                    .shadow(0.0, 30.0, t.shadow),
            );
        }
    }

    // In headless snapshots, show active floating secondary surfaces inline so scenes can verify them.
    if rune::is_headless() {
        if s.overlay_phase != crate::state::OverlayPhase::Idle {
            root = root.child(
                row()
                    .key("headless-overlay-host")
                    .pin(Some(0.0), None, Some(0.0), Some(18.0))
                    .justify_center()
                    .child(overlay::overlay_pill(s, t)),
            );
        }
        if s.headless_surface_preview == Some("walkthrough-column") {
            root = root.child(
                el().key("headless-wt-col-host")
                    .pin(None, Some(56.0), Some(18.0), Some(18.0))
                    .w(328.0)
                    .child(
                        windows::walkthrough_column::column_card(s, t)
                            .w_full()
                            .h_full(),
                    ),
            );
        }
        if s.headless_surface_preview == Some("walkthrough-ready") && s.walkthrough_ready.is_some()
        {
            root = root.child(
                el().key("headless-wt-ready-host")
                    .pin(None, None, Some(22.0), Some(22.0))
                    .w(432.0)
                    .child(windows::walkthrough_ready::ready_card(s, t).w_full()),
            );
        }
        if s.headless_surface_preview == Some("call-card") && s.call_card.is_some() {
            root = root.child(
                el().key("headless-call-card-host")
                    .pin(None, Some(58.0), Some(22.0), None)
                    .w(412.0)
                    .h(168.0)
                    .child(windows::call_card::card_view(s, t).w_full().h_full()),
            );
        }
    }

    // Modals (layered in priority order)
    if let Some(entry) = &s.viewing_entry {
        root = root.child(pages::history::viewer_modal(s, t, entry, size));
    }
    if s.history_calendar.is_some() {
        root = root.child(pages::extra_modals::history_calendar_modal(s, t, size));
    }
    if s.history_export.is_some() {
        root = root.child(pages::extra_modals::history_export_modal(s, t, size));
    }
    if s.stats_open {
        root = root.child(pages::stats::modal(s, t, size));
    }
    if s.settings_open {
        root = root.child(pages::settings::modal(s, t, size));
    }
    if s.profile_editor.is_some() {
        root = root.child(pages::extra_modals::profile_editor_modal(s, t, size));
    }
    if s.hotkey_capture.is_some() {
        root = root.child(pages::extra_modals::hotkey_capture_modal(s, t, size));
    }
    if s.update_modal.open {
        root = root.child(pages::extra_modals::app_update_modal(s, t, size));
    }
    if s.scratchpad_open {
        root = root.child(pages::modals::scratchpad_modal(s, t, size));
    }
    if s.logs_open {
        root = root.child(pages::modals::logs_modal(s, t, size));
    }
    if s.log_review.is_some() {
        root = root.child(pages::extra_modals::log_review_modal(s, t, size));
    }
    if s.setup_wizard_open {
        root = root.child(pages::modals::setup_wizard_modal(s, t, size));
    }
    if let Some(el) = pages::walkthrough::overlay_modal(s, t, size) {
        root = root.child(el);
    }
    if let Some(el) = pages::meeting_setup::overlay_modal(s, t, size) {
        root = root.child(el);
    }
    if let Some(el) = pages::settings_automate::overlay_modal(s, t, size) {
        root = root.child(el);
    }
    if let Some(el) = pages::remote_panels::overlay_modal(s, t, size) {
        root = root.child(el);
    }
    attach_global_overlays(root, s, t, size)
}

fn toast_banner(t: &Theme, message: &str, tone: ToastTone) -> El {
    let (dot_color, wash_color, border_color) = match tone {
        ToastTone::Success => (t.green, t.green_wash, t.green.alpha(0.48)),
        ToastTone::Warning => (t.amber, t.amber_wash, t.amber.alpha(0.5)),
        ToastTone::Danger => (t.red, t.red_wash, t.red.alpha(0.56)),
        ToastTone::Info => (t.accent, t.tint, t.border_strong),
    };
    row()
        .key("toast-wrap")
        .pin(Some(0.0), Some(56.0), Some(0.0), None)
        .justify_center()
        .transition(Transition::offset(0.0, -14.0).combined(Transition::opacity()))
        .transition_motion(MOTION_POP, MOTION_SNAP)
        .child(
            row()
                .key("toast")
                .role("status")
                .pl(12.0)
                .pr(8.0)
                .h(40.0)
                .gap(9.0)
                .center()
                .radius(20.0)
                .continuous_corners()
                .fill(t.surface)
                .border(t.hairline(), border_color)
                .shadow(10.0, 28.0, t.shadow)
                .shadow(1.0, 3.0, t.card_shadow())
                .child(
                    el().key("toast-dot-ring")
                        .size(16.0, 16.0)
                        .radius(8.0)
                        .center()
                        .fill(wash_color)
                        .child(
                            el().key("toast-dot")
                                .size(7.0, 7.0)
                                .radius(3.5)
                                .fill(dot_color),
                        )
                        .a11y_hidden(),
                )
                .child(
                    text(message.to_string())
                        .key("toast-msg")
                        .font(font(13.0, 520.0).lh(18.0))
                        .color(t.text),
                )
                .child(
                    icon_button(
                        t,
                        "toast-dismiss",
                        "Dismiss notification",
                        &icons::X,
                        t.muted,
                        24.0,
                    )
                    .radius(12.0)
                    .on_press(|s: &mut AppState| s.toast = None),
                ),
        )
}

fn header_sep(t: &Theme, key: &'static str) -> El {
    el().key(key)
        .w(t.hairline())
        .h(18.0)
        .mx(3.0)
        .fill(t.border_subtle())
        .a11y_hidden()
}

fn header_toggle_button(
    t: &Theme,
    key: &'static str,
    label: &'static str,
    mark: &'static Icon,
    active: bool,
) -> El {
    let mut btn = icon_button(
        t,
        key,
        label,
        mark,
        icons::tint(t, mark, if active { t.accent_soft } else { t.muted }),
        30.0,
    );
    if active {
        btn = btn
            .fill(t.tint)
            .border(t.hairline(), t.accent.alpha(0.38))
            .hover_fill(t.tint.mix(t.accent, 0.12));
    }
    btn
}

fn header_bar(s: &AppState, t: &Theme, w: f32, chrome: ChromeInsets) -> El {
    let available = w - chrome.leading - chrome.trailing - 26.0;
    let wide = w >= WIDE_BREAKPOINT;
    let dark = t.dark;
    let model_label = s
        .runtime_status
        .loaded_model_name
        .as_deref()
        .unwrap_or(&s.settings.selected_model_id);
    let device_label = s.runtime_status.device_active.as_str();

    let mut left = row().key("hdr-left").gap(9.0).center_y().child(
        row()
            .key("hdr-brand")
            .gap(8.0)
            .center_y()
            .child(
                el().key("hdr-logo")
                    .size(26.0, 26.0)
                    .radius(7.5)
                    .continuous_corners()
                    .center()
                    .fill(t.tint)
                    .border(t.hairline(), t.accent.alpha(0.32))
                    .child(icon(&icons::AUDIO_LINES, 15.0).color(t.accent_soft))
                    .a11y_hidden(),
            )
            .child(if available < 405.0 {
                el()
            } else {
                text(if s.client_only {
                    "RustyWhisper Client"
                } else {
                    "RustyWhisper"
                })
                .key("hdr-title")
                .font(font(14.0, 650.0).tracking(-0.15).lh(18.0))
                .color(t.text)
            }),
    );

    if wide && !s.booting && s.boot_error.is_none() {
        let (dot_color, pill_fg, pill_bg, pill_border, pill_text, pill_help) = if s.booting {
            (
                t.amber,
                t.amber_text,
                t.amber_wash,
                t.amber.alpha(0.35),
                "Starting RustyWhisper…".to_string(),
                "Initializing local speech engine and workspace".to_string(),
            )
        } else if let Some(err) = &s.boot_error {
            (
                t.red,
                t.red_text,
                t.red_wash,
                t.red.alpha(0.45),
                "Startup error".to_string(),
                format!("Startup error: {err}"),
            )
        } else if s.runtime_status.ready {
            (
                t.green,
                t.green_text,
                t.green_wash,
                t.green.alpha(0.32),
                format!("{model_label} · {device_label}"),
                format!(
                    "Speech engine ready — {model_label} on {device_label}. Click to open Audio & Speech settings."
                ),
            )
        } else {
            (
                t.amber,
                t.amber_text,
                t.amber_wash,
                t.amber.alpha(0.35),
                format!("{model_label} · {device_label}"),
                format!(
                    "Speech engine loading ({model_label} on {device_label}). Click to open Audio & Speech settings."
                ),
            )
        };

        let status_pill = row()
            .key("hdr-status-pill")
            .role("button")
            .label(format!("Speech engine status: {pill_text}"))
            .help(pill_help)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .h(24.0)
            .px(9.0)
            .gap(6.0)
            .center_y()
            .radius(12.0)
            .continuous_corners()
            .fill(pill_bg)
            .border(t.hairline(), pill_border)
            .hover_brightness(1.07)
            .press_scale(0.97)
            .focus_ring(2.0, 1.5, t.focus_ring_color())
            .motion(MOTION_SNAP)
            .on_press(|s: &mut AppState| {
                crate::pages::settings::open_group(s, SettingsGroup::AudioSpeech);
            })
            .child(
                el().key("hdr-status-dot")
                    .size(7.0, 7.0)
                    .radius(3.5)
                    .fill(dot_color)
                    .a11y_hidden(),
            )
            .child(
                text(pill_text)
                    .key("hdr-status-text")
                    .max_w((available - 520.0).clamp(96.0, 360.0))
                    .truncate()
                    .font(font(11.5, 580.0).lh(15.0))
                    .color(pill_fg)
                    .a11y_hidden(),
            );
        left = left.child(status_pill);

        if available >= 940.0 && s.settings.remote_connected {
            left = left.child(
                row()
                    .key("hdr-remote-badge")
                    .help("Connected to Remote Engine host")
                    .h(22.0)
                    .px(8.0)
                    .gap(5.0)
                    .center_y()
                    .radius(11.0)
                    .continuous_corners()
                    .fill(t.purple_wash)
                    .border(t.hairline(), t.purple.alpha(0.32))
                    .child(el().size(6.0, 6.0).radius(3.0).fill(t.purple).a11y_hidden())
                    .child(
                        text("Remote")
                            .font(font(11.0, 600.0).lh(14.0))
                            .color(t.purple_text),
                    ),
            );
        }
        if available >= 990.0
            && s.server_statuses
                .as_ref()
                .is_some_and(|st| st.mcp_server.running)
        {
            left = left.child(
                row()
                    .key("hdr-mcp-badge")
                    .help("Local MCP server running")
                    .h(22.0)
                    .px(8.0)
                    .gap(5.0)
                    .center_y()
                    .radius(11.0)
                    .continuous_corners()
                    .fill(t.green_wash)
                    .border(t.hairline(), t.green.alpha(0.32))
                    .child(el().size(6.0, 6.0).radius(3.0).fill(t.green).a11y_hidden())
                    .child(
                        text("MCP")
                            .font(mono(10.5, 620.0).lh(14.0))
                            .color(t.green_text),
                    ),
            );
        }
    }

    let mut right = row().key("hdr-right").gap(3.0).center_y();
    if available >= 555.0
        && let Some(upd) = s.update_outcome.as_ref().filter(|u| u.update_available)
    {
        right = right.child(
            row()
                .key("hdr-update-pill")
                .role("button")
                .label(format!("Update {} available", upd.latest_version))
                .help("Open Software Updates")
                .focusable(true)
                .cursor(Cursor::Pointer)
                .h(24.0)
                .px(9.0)
                .gap(5.0)
                .center_y()
                .radius(12.0)
                .fill(t.green_wash)
                .border(t.hairline(), t.green.alpha(0.45))
                .hover_brightness(1.08)
                .press_scale(0.96)
                .on_press(|s: &mut AppState| s.update_modal.open = true)
                .child(icon(&icons::DOWNLOAD, 11.0).color(t.green_text))
                .child(
                    text(format!("Update {}", upd.latest_version))
                        .font(font(11.0, 620.0))
                        .color(t.green_text),
                ),
        );
    }

    let theme_mode_now = s.settings.theme_mode.clone();
    let (theme_tip, theme_icon) = match theme_mode_now.as_str() {
        "system" => ("Theme: System (click for Dark)", &icons::MONITOR),
        "dark" => ("Theme: Dark (click for Light)", &icons::MOON),
        "light" => ("Theme: Light (click for System)", &icons::SUN),
        _ => (
            if dark {
                "Switch to light theme"
            } else {
                "Switch to dark theme"
            },
            if dark { &icons::SUN } else { &icons::MOON },
        ),
    };

    right = right
        .child(
            icon_button(
                t,
                "hdr-compact",
                "Compact Mode (Ctrl+Shift+C)",
                &icons::MINIMIZE,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| s.switch_window_mode(WindowMode::Compact)),
        )
        .child(if s.client_only {
            el()
        } else {
            icon_button(
                t,
                "hdr-host",
                "Host Dashboard (Ctrl+Shift+H)",
                &icons::SERVER,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| s.switch_window_mode(WindowMode::Host))
        })
        .child(header_sep(t, "hdr-sep-1"))
        .child(
            header_toggle_button(
                t,
                "hdr-scratchpad",
                "Scratchpad",
                &icons::NOTEBOOK,
                s.scratchpad_open,
            )
            .on_press(|s: &mut AppState| {
                s.menu = None;
                s.scratchpad_open = !s.scratchpad_open;
            }),
        )
        .child(
            header_toggle_button(
                t,
                "hdr-logs",
                "Application Logs",
                &icons::TERMINAL,
                s.logs_open,
            )
            .on_press(|s: &mut AppState| {
                s.menu = None;
                s.logs_open = !s.logs_open;
                if s.logs_open {
                    if let Some(b) = s.backend.clone() {
                        b.read_log_page(
                            s.log_selected_day.clone(),
                            String::new(),
                            s.log_filter.text.clone(),
                            s.log_crash_tab,
                        );
                    } else {
                        s.refresh_logs_from_disk();
                    }
                }
            }),
        )
        .child(if wide {
            header_toggle_button(
                t,
                "hdr-history",
                "Toggle History (Ctrl+H)",
                &icons::HISTORY,
                s.history_open,
            )
            .on_press(|s: &mut AppState| s.history_open = !s.history_open)
        } else {
            el()
        })
        .child(header_sep(t, "hdr-sep-2"))
        .child(
            icon_button(t, "hdr-theme", theme_tip, theme_icon, t.muted, 30.0).on_press(
                move |s: &mut AppState, tx: &mut Tx| {
                    let next_mode = match theme_mode_now.as_str() {
                        "system" => "dark",
                        "dark" => "light",
                        _ => "system",
                    };
                    s.settings.theme_mode = next_mode.to_string();
                    s.apply_theme_from_settings();
                    tx.color_motion(MOTION_CALM);
                    s.dispatch_patch_settings(UiAppSettingsPatch {
                        theme_mode: Some(next_mode.into()),
                        ..Default::default()
                    });
                },
            ),
        );

    let bar_h = chrome.height.max(44.0);
    row()
        .key("header-bar")
        .role("banner")
        .window_drag()
        .w_full()
        .h(bar_h)
        .pl(chrome.leading + 14.0)
        .pr(chrome.trailing + 12.0)
        .center_y()
        .justify_between()
        .fill(if t.dark {
            t.surface.mix(t.rail, 0.55)
        } else {
            t.rail
        })
        .child(
            el().key("hdr-bottom-rule")
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(t.hairline())
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
        .child(left)
        .child(if s.booting || s.boot_error.is_some() {
            el()
        } else {
            right
        })
}

fn nav_rail(s: &AppState, t: &Theme) -> El {
    let tile = |key: &'static str,
                name: &'static str,
                tip: &'static str,
                mark: &'static Icon,
                on: bool,
                height: f32,
                icon_size: f32,
                badge_dot: Option<Color>,
                on_press: fn(&mut AppState, &mut Tx)| {
        let fg = icons::tint(t, mark, if on { t.accent_soft } else { t.muted });
        let mut tile = col()
            .key(key)
            .role("button")
            .label(name)
            .help(tip)
            .checked(on)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w(84.0)
            .h(height)
            .center()
            .gap(5.0)
            .radius(12.0)
            .continuous_corners()
            .fill(if on { t.tint } else { Color::TRANSPARENT })
            .border(
                t.hairline(),
                if on {
                    t.accent.alpha(0.32)
                } else {
                    Color::TRANSPARENT
                },
            )
            .press_scale(0.96)
            .focus_ring(2.0, 1.5, t.focus_ring_color())
            .motion(MOTION_SNAP)
            .on_press(on_press)
            .child(icon(mark, icon_size).key("icon").color(fg).a11y_hidden())
            .child(
                text(name)
                    .key("label")
                    .font(font(11.0, if on { 620.0 } else { 470.0 }).lh(14.0))
                    .color(if on { t.text } else { t.muted })
                    .a11y_hidden(),
            );
        if on {
            tile = tile.hover_fill(t.tint.mix(t.accent, 0.08)).child(
                el().key("rail-bar")
                    .pin(Some(0.0), Some(13.0), None, Some(13.0))
                    .w(3.0)
                    .radius(2.0)
                    .fill(t.accent)
                    .motion(MORPH)
                    .a11y_hidden(),
            );
        } else {
            tile = tile.hover_fill(t.hover).press_fill(t.pressed_surface());
        }
        if let Some(dot) = badge_dot {
            tile = tile.child(
                el().key(format!("{key}-live-dot"))
                    .pin(None, Some(8.0), Some(12.0), None)
                    .size(10.0, 10.0)
                    .radius(5.0)
                    .fill(dot)
                    .border(2.0, t.rail)
                    .a11y_hidden(),
            );
        }
        tile
    };

    col()
        .key("nav-rail")
        .role("navigation")
        .label("Primary navigation")
        .w(100.0)
        .h_full()
        .fill(t.rail)
        .items_center()
        .py(12.0)
        .gap(6.0)
        .child(tile(
            "rail-quick",
            "Quick Record",
            "Quick dictation, profiles, and audio upload",
            &icons::MIC,
            s.page == Page::QuickRecord,
            64.0,
            20.0,
            if s.is_busy_dictating() {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::QuickRecord);
            },
        ))
        .child(tile(
            "rail-walkthrough",
            "Walkthrough",
            "Voice-narrated visual guides and annotated snaps",
            &icons::CAMERA,
            s.page == Page::Walkthrough,
            64.0,
            20.0,
            if s.walkthrough_recording {
                Some(t.green)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::Walkthrough);
            },
        ))
        .child(tile(
            "rail-meeting",
            "Meeting Mode",
            "Live meetings, diarized transcripts, and AI notes",
            &icons::USERS,
            s.page == Page::Meeting,
            64.0,
            20.0,
            if s.meeting_recording {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::Meeting);
            },
        ))
        .child(el().key("rail-spacer").grow(1.0))
        .child(
            el().key("rail-divider")
                .w(60.0)
                .h(t.hairline())
                .my(2.0)
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
        .child(tile(
            "rail-setup",
            "Setup Wizard",
            "Run guided microphone, model, and hotkey setup",
            &icons::WAND_SPARKLES,
            s.setup_wizard_open,
            50.0,
            17.0,
            None,
            |s, _| {
                s.setup_wizard_open = true;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_models_and_runtime();
                }
            },
        ))
        .child(tile(
            "rail-stats",
            "Stats",
            "Dictation velocity, word counts, and usage analytics",
            &icons::CHART_COLUMN,
            s.stats_open,
            50.0,
            17.0,
            None,
            |s, _| {
                s.stats_open = true;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_stats();
                    b.get_usage();
                }
            },
        ))
        .child(tile(
            "rail-settings",
            "Settings",
            "Speech models, hotkeys, cleanup AI, automation, and remote host",
            &icons::SLIDERS_HORIZONTAL,
            s.settings_open,
            50.0,
            17.0,
            None,
            |s, _| {
                s.settings_open = true;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_models_and_runtime();
                }
            },
        ))
        .child(
            el().key("rail-right-rule")
                .pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(t.hairline())
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
}

fn bottom_tabs(s: &AppState, t: &Theme) -> El {
    let tab = |key: &'static str,
               name: &'static str,
               mark: &'static Icon,
               on: bool,
               badge_dot: Option<Color>,
               on_press: fn(&mut AppState, &mut Tx)| {
        let mut item = col()
            .key(key)
            .role("button")
            .label(name)
            .help(name)
            .checked(on)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .grow(1.0)
            .h(46.0)
            .mx(3.0)
            .center()
            .gap(3.0)
            .radius(10.0)
            .continuous_corners()
            .fill(if on { t.tint } else { Color::TRANSPARENT })
            .hover_fill(if on { t.tint } else { t.hover })
            .press_scale(0.95)
            .focus_ring(2.0, -1.0, t.focus_ring_color())
            .motion(MOTION_SNAP)
            .on_press(on_press)
            .child(
                icon(mark, 18.0)
                    .key("icon")
                    .color(icons::tint(
                        t,
                        mark,
                        if on { t.accent_soft } else { t.muted },
                    ))
                    .a11y_hidden(),
            )
            .child(
                text(name)
                    .key("label")
                    .font(font(10.5, if on { 600.0 } else { 480.0 }).lh(13.0))
                    .color(if on { t.text } else { t.muted })
                    .a11y_hidden(),
            );
        if on {
            item = item.child(
                el().key("tab-active-bar")
                    .pin(None, Some(0.0), None, None)
                    .w(24.0)
                    .h(2.5)
                    .radius(1.5)
                    .fill(t.accent)
                    .a11y_hidden(),
            );
        }
        if let Some(dot) = badge_dot {
            item = item.child(
                el().key(format!("{key}-live-dot"))
                    .pin(None, Some(6.0), Some(14.0), None)
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(dot)
                    .border(1.5, t.rail)
                    .a11y_hidden(),
            );
        }
        item
    };

    row()
        .key("bottom-tabs")
        .role("navigation")
        .label("Primary navigation")
        .w_full()
        .h(58.0)
        .px(4.0)
        .center_y()
        .fill(t.rail)
        .child(
            el().key("bottom-tabs-rule")
                .pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(t.hairline())
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
        .child(tab(
            "tab-quick",
            "Quick",
            &icons::MIC,
            s.page == Page::QuickRecord,
            if s.is_busy_dictating() {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::QuickRecord);
            },
        ))
        .child(tab(
            "tab-walk",
            "Walkthrough",
            &icons::CAMERA,
            s.page == Page::Walkthrough,
            if s.walkthrough_recording {
                Some(t.green)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::Walkthrough);
            },
        ))
        .child(tab(
            "tab-meeting",
            "Meeting",
            &icons::USERS,
            s.page == Page::Meeting,
            if s.meeting_recording {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.navigate_to_page(Page::Meeting);
            },
        ))
        .child(tab(
            "tab-history",
            "History",
            &icons::SEARCH,
            s.history_open,
            None,
            |s, _| {
                s.history_open = !s.history_open;
                s.menu = None;
            },
        ))
        .child(tab(
            "tab-settings",
            "Settings",
            &icons::SLIDERS_HORIZONTAL,
            s.settings_open,
            None,
            |s, _| {
                s.settings_open = true;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_models_and_runtime();
                }
            },
        ))
}

fn dropdown_overlay(s: &AppState, t: &Theme, menu: DropdownMenu) -> El {
    let (title, title_icon) = match menu {
        DropdownMenu::Mic | DropdownMenu::MeetingMic => ("Select Microphone", &icons::MIC),
        DropdownMenu::Lang => ("Dictation Language", &icons::GLOBE),
        DropdownMenu::Look => ("Recording Overlay Look", &icons::PALETTE),
    };

    let mut items = col()
        .key("dropdown-items")
        .role("menu")
        .label(title)
        .focus_group()
        .w_full()
        .gap(3.0)
        .padding(6.0);

    match menu {
        DropdownMenu::Mic | DropdownMenu::MeetingMic => {
            let current = s.settings.audio_input_device_id.as_deref();
            let def_on = current.is_none();
            items = items.child(
                menu_row(t, "mic-default", "System Default", def_on).on_press(
                    |s: &mut AppState| {
                        s.menu = None;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            audio_input_device_id: Some(None),
                            ..Default::default()
                        });
                    },
                ),
            );
            for (idx, dev) in s.devices.iter().enumerate() {
                let id = dev.id.clone();
                let on = current == Some(id.as_str());
                items = items.child(
                    menu_row(t, format!("mic-dev-{idx}-{}", dev.id), &dev.name, on).on_press(
                        move |s: &mut AppState| {
                            s.menu = None;
                            s.dispatch_patch_settings(UiAppSettingsPatch {
                                audio_input_device_id: Some(Some(id.clone())),
                                ..Default::default()
                            });
                        },
                    ),
                );
            }
        }
        DropdownMenu::Lang => {
            let langs: Vec<String> = if s.settings.language_options.is_empty() {
                vec![
                    "auto".into(),
                    "en".into(),
                    "es".into(),
                    "de".into(),
                    "fr".into(),
                ]
            } else {
                s.settings.language_options.clone()
            };
            for code in langs {
                let label = ow_core::catalog::language_label(&code);
                let on = if s.settings.active_language.is_empty() {
                    s.settings.language == code
                } else {
                    s.settings.active_language == code
                };
                let code_clone = code.clone();
                items = items.child(menu_row(t, format!("lang-{code}"), &label, on).on_press(
                    move |s: &mut AppState| {
                        s.menu = None;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            active_language: Some(code_clone.clone()),
                            language: Some(code_clone.clone()),
                            ..Default::default()
                        });
                    },
                ));
            }
        }
        DropdownMenu::Look => {
            for (look, key, name) in crate::looks::ALL_LOOKS {
                let on = s.look == look;
                items = items.child(menu_row(t, format!("look-{key}"), name, on).on_press(
                    move |s: &mut AppState| {
                        s.look = look;
                        s.menu = None;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            overlay_look: Some(key.to_string()),
                            ..Default::default()
                        });
                    },
                ));
            }
        }
    }

    let sheet = col()
        .key("dropdown-sheet")
        .role("dialog")
        .label(title)
        .w(308.0)
        .max_h(380.0)
        .radius(14.0)
        .continuous_corners()
        .clip_rounded(14.0)
        .fill(t.surface)
        .border(t.hairline(), t.border_strong)
        .shadow(16.0, 44.0, t.shadow)
        .shadow(2.0, 8.0, t.card_shadow())
        .transition(Transition::scale(0.96).combined(Transition::opacity()))
        .transition_motion(MOTION_POP, MOTION_SNAP)
        .on_escape(|s: &mut AppState, _| s.menu = None)
        .child(
            row()
                .key("dropdown-header")
                .w_full()
                .h(40.0)
                .pl(12.0)
                .pr(8.0)
                .center_y()
                .justify_between()
                .fill(t.rail)
                .child(
                    row()
                        .key("dropdown-title-row")
                        .gap(7.0)
                        .center_y()
                        .child(
                            icon(title_icon, 14.0)
                                .color(icons::tint(t, title_icon, t.accent_soft))
                                .a11y_hidden(),
                        )
                        .child(text(title).font(font(12.5, 620.0).lh(16.0)).color(t.text)),
                )
                .child(
                    icon_button(t, "dropdown-close", "Close menu", &icons::X, t.muted, 24.0)
                        .help("Close (Esc)")
                        .on_press(|s: &mut AppState| s.menu = None),
                ),
        )
        .child(
            el().key("dropdown-header-rule")
                .w_full()
                .h(t.hairline())
                .fill(t.border_subtle())
                .a11y_hidden(),
        )
        .child(
            col()
                .key("dropdown-scroll")
                .w_full()
                .max_h(332.0)
                .scroll(ScrollSpec::default())
                .child(items),
        );

    let backdrop = el()
        .key("dropdown-backdrop")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .fill(Color::BLACK.alpha(if t.dark { 0.36 } else { 0.18 }))
        .transition(Transition::opacity())
        .transition_motion(MOTION_SNAP, MOTION_INSTANT)
        .on_press(|s: &mut AppState| s.menu = None)
        .a11y_hidden();

    col()
        .key("dropdown-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .child(backdrop)
        .child(sheet)
}

fn menu_row(t: &Theme, key: impl Into<String>, label: &str, selected: bool) -> El {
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
        .h(36.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .continuous_corners()
        .fill(if selected { t.tint } else { Color::TRANSPARENT })
        .border(
            t.hairline(),
            if selected {
                t.accent.alpha(0.32)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_fill(if selected {
            t.tint.mix(t.accent, 0.1)
        } else {
            t.hover
        })
        .press_fill(t.pressed_surface())
        .focus_fill(if selected { t.tint } else { t.hover })
        .focus_ring(1.5, -1.0, t.focus_ring_color())
        .motion(MOTION_INSTANT)
        .child(
            text(label.to_string())
                .key("label")
                .font(font(13.0, if selected { 600.0 } else { 450.0 }).lh(18.0))
                .color(if selected { t.text } else { t.body })
                .truncate()
                .a11y_hidden(),
        )
        .child(
            icon(&icons::CHECK, 14.0)
                .key("check")
                .color(t.accent_soft)
                .opacity(if selected { 1.0 } else { 0.0 })
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{OverlayPhase, ToastNotice};
    use crate::theme::theme;

    #[test]
    fn shell_window_builds_across_layouts_themes_and_overlays() {
        let mut s = AppState::new_with_backend(None, true);
        s.toast = Some(ToastNotice {
            message: "Saved settings".into(),
            tone: ToastTone::Success,
            remaining: 2.0,
        });
        s.overlay_phase = OverlayPhase::Recording;
        s.walkthrough_recording = true;
        s.meeting_recording = true;

        for dark in [true, false] {
            let t = theme(dark);
            for size in [[1280.0, 760.0], [720.0, 620.0]] {
                for menu in [
                    None,
                    Some(DropdownMenu::Mic),
                    Some(DropdownMenu::Lang),
                    Some(DropdownMenu::Look),
                ] {
                    s.menu = menu;
                    let _ = window(&s, &t, size, ChromeInsets::default());
                }
            }
        }
    }

    #[test]
    fn shell_chrome_controls_work_in_headless_runtime() {
        let mut s = AppState::new_with_backend(None, true);
        s.toast = Some(ToastNotice {
            message: "Ready".into(),
            tone: ToastTone::Info,
            remaining: 3.0,
        });
        s.menu = Some(DropdownMenu::Mic);

        let mut rt = rune::Runtime::new(
            s,
            |s: &AppState, cx: &mut rune::Cx<AppState>| {
                let t = theme(s.dark_override.unwrap_or(true));
                window(s, &t, cx.window_size().into(), cx.chrome_insets())
            },
            (1220.0, 760.0),
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);

        // Dismiss dropdown via close button.
        let (x, y) = rt.find("dropdown-close").expect("dropdown close button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert!(rt.state.menu.is_none());

        // Dismiss toast via close button.
        let (tx, ty) = rt.find("toast-dismiss").expect("toast dismiss button");
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(rt.state.toast.is_none());

        // Open Setup Wizard from nav rail.
        let (sx, sy) = rt.find("rail-setup").expect("rail setup wizard tile");
        rt.pointer_down(sx, sy);
        rt.pointer_up(sx, sy);
        rt.frame(0.0);
        assert!(rt.state.setup_wizard_open);

        // Close setup wizard and click header status pill to open Audio & Speech settings.
        rt.update(|s, _| s.setup_wizard_open = false);
        rt.frame(0.0);
        let (hx, hy) = rt.find("hdr-status-pill").expect("header status pill");
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(0.0);
        assert!(rt.state.settings_open);
        assert_eq!(rt.state.settings_group, SettingsGroup::AudioSpeech);
    }
}
