//! Main desktop window chrome: title bar with its menus, left mode rail, History edge tab &
//! slide-over column, modals, and toasts.

use crate::app_models::WindowMode;
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::menus;
use crate::overlay;
use crate::pages;
use crate::state::{AppState, Page, ToastTone};
use crate::theme::{MOTION_GLIDE, MOTION_POP, MOTION_SNAP, Theme, blend, font};
use crate::widgets::{fmt_clock, icon_button};
use crate::windows;
use rune::{
    ChromeInsets, Color, Cursor, El, Icon, SurfaceFit, Transition, Tx, col, el, icon, row, text,
};

/// Height of the bar with the File, View and Help menus.
pub const TITLEBAR_HEIGHT: f32 = 33.0;
/// The rail with its names shown, and with only its icons.
const RAIL_WIDTH: f32 = 101.0;
const COMPACT_RAIL_WIDTH: f32 = 65.0;
pub const WIDE_BREAKPOINT: f32 = 900.0;
pub const HISTORY_WIDTH: f32 = 380.0;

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
    if s.about_open {
        root = root.child(menus::about_modal(t));
    }
    if let Some(menu) = s.menu {
        root = root.child(menus::overlay(s, t, menu));
    }
    if s.file_drag_hover {
        root = root.child(
            col()
                .key("file-drop-overlay")
                .pin(Some(12.0), Some(44.0), Some(12.0), Some(12.0))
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
                                .wrap().w_full()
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

/// The pop-ups that can open over a page or over Settings, in the order they stack.
fn attach_modals(mut root: El, s: &AppState, t: &Theme, size: [f32; 2]) -> El {
    if let Some(entry) = &s.viewing_entry {
        root = root.child(pages::history::viewer_modal(s, t, entry, size));
    }
    if s.history_calendar.is_some() {
        root = root.child(pages::calendar::modal(s, t, size));
    }
    if s.history_export.is_some() {
        root = root.child(pages::extra_modals::history_export_modal(s, t, size));
    }
    if s.stats_open {
        root = root.child(pages::stats::modal(s, t, size));
    }
    if s.profile_editor.is_some() {
        root = root.child(pages::extra_modals::profile_editor_modal(s, t, size));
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
    if s.hotkey_capture.is_some() {
        root = root.child(pages::extra_modals::hotkey_capture_modal(s, t, size));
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
            "ink-bar" => return windows::ink::bar_preview(s, t, size),
            "walkthrough-desktop" => {
                let demo_bg = make_demo_screenshot(0, 1280, 800);
                let mut stage = el()
                    .key("headless-wt-desktop-stage")
                    .w_full()
                    .h_full()
                    .child(
                        el().key("headless-wt-desktop-bg")
                            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                            .pixels_fit(&demo_bg.pixels, SurfaceFit::Stretch),
                    );
                if let Some(ink) = &s.ink_session {
                    let bar_w = (size[0] - 370.0).max(520.0);
                    stage = stage.child(
                        row()
                            .key("headless-wt-desktop-bar")
                            .pin(Some(16.0), Some(18.0), Some(356.0), None)
                            .justify_center()
                            .child(windows::ink_bar::bar_window(ink, t, bar_w)),
                    );
                }
                stage = stage.child(
                    el().key("headless-wt-desktop-col")
                        .pin(None, Some(52.0), Some(18.0), Some(18.0))
                        .w(328.0)
                        .child(
                            windows::walkthrough_column::column_card(s, t)
                                .w_full()
                                .h_full(),
                        ),
                );
                return attach_global_overlays(stage, s, t, size);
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

    if s.settings_open {
        let root = col()
            .key("settings-shell")
            .w_full()
            .h_full()
            .fill(t.bg)
            .accepts_extensions(DROP_EXTENSIONS)
            .on_drop_hover(|s: &mut AppState, over, _| s.file_drag_hover = over)
            .on_drop_files(|s: &mut AppState, files, tx| s.handle_dropped_files(files, tx))
            .child(header_bar(s, t, size[0], chrome))
            .child(
                pages::settings_window::view(s, t, size)
                    .grow(1.0)
                    .min_h(0.0)
                    .w_full(),
            );
        let root = attach_modals(root, s, t, size);
        return attach_global_overlays(root, s, t, size);
    }

    if s.window_mode == WindowMode::Compact {
        let root = col()
            .key("compact-mode-shell")
            .w_full()
            .h_full()
            .fill(t.bg)
            .child(header_bar(s, t, size[0], chrome))
            .child(
                pages::compact::view(s, t, size[1])
                    .grow(1.0)
                    .min_h(0.0)
                    .w_full(),
            );
        return attach_global_overlays(attach_modals(root, s, t, size), s, t, size);
    }
    if s.window_mode == WindowMode::Host {
        let root = col()
            .key("host-mode-shell")
            .w_full()
            .h_full()
            .fill(t.bg)
            .child(header_bar(s, t, size[0], chrome))
            .child(
                row()
                    .key("host-body")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(nav_rail(s, t, true))
                    .child(
                        pages::host::view(s, t, [size[0] - COMPACT_RAIL_WIDTH, size[1]])
                            .grow(1.0)
                            .min_w(0.0)
                            .h_full(),
                    ),
            );
        return attach_global_overlays(attach_modals(root, s, t, size), s, t, size);
    }

    let [w, h] = size;
    let wide = w >= WIDE_BREAKPOINT;
    let rail_w = if wide { RAIL_WIDTH } else { COMPACT_RAIL_WIDTH };
    let content_w = (w - rail_w).max(320.0);

    let columns = content_w >= 760.0;
    let main_page = match s.page {
        Page::QuickRecord => pages::quick_record::view(s, t, columns, content_w),
        Page::Walkthrough => pages::walkthrough::view(
            s,
            t,
            columns,
            content_w,
            h - chrome.height.max(TITLEBAR_HEIGHT),
        ),
        Page::Meeting => pages::meeting::view(s, t, columns, content_w),
    };

    let page_row = row()
        .key("page-row")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(nav_rail(s, t, !wide))
        .child(
            col()
                .key("main-stage")
                .role("main")
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .child(main_page.grow(1.0).min_w(0.0).h_full()),
        );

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

    let beside = if s.history_open { HISTORY_WIDTH } else { 0.0 };
    root = root.child(
        el().key("workspace")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(page_row.w_full().h_full())
            .child(
                history_drawer(s, t)
                    .pin(None, Some(0.0), Some(0.0), Some(0.0))
                    .shadow(
                        0.0,
                        30.0,
                        if s.history_open {
                            t.shadow
                        } else {
                            Color::TRANSPARENT
                        },
                    ),
            )
            .child(pages::history_panel::edge_tab(s, t, beside).motion(MOTION_GLIDE)),
    );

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

    let root = attach_modals(root, s, t, size);
    attach_global_overlays(root, s, t, size)
}

/// The side panel's place at the right. Its width opens and closes as an overlay drawer while
/// the panel inside keeps its full width, so nothing in the drawer or on the main page shifts.
fn history_drawer(s: &AppState, t: &Theme) -> El {
    // An offset enters solid, where a plain transition fades in over the page.
    let arrive = Transition::offset(0.5, 0.0).fade_last(0.05);
    el().key("history-drawer")
        .w(if s.history_open { HISTORY_WIDTH } else { 0.0 })
        .shrink_by(0.0)
        .clip_x()
        .motion(MOTION_GLIDE)
        .children(s.history_open.then(|| {
            el().key("history-drawer-inner")
                .pin(Some(0.0), Some(0.0), None, Some(0.0))
                .w(HISTORY_WIDTH)
                .transition(arrive)
                .transition_motion(MOTION_GLIDE, MOTION_GLIDE)
                .child(pages::history_panel::sidebar(s, t))
        }))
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

/// The title bar: menus on the left, the app's name in the middle, Host Mode on the right.
fn header_bar(s: &AppState, t: &Theme, w: f32, chrome: ChromeInsets) -> El {
    let ready = !s.booting && s.boot_error.is_none();
    let compact = s.window_mode == WindowMode::Compact;
    let hosting = s.window_mode == WindowMode::Host;
    let room = w - chrome.leading - chrome.trailing;

    let mut bar = row()
        .key("header-bar")
        .role("banner")
        .window_drag()
        .w_full()
        .h(chrome.height.max(TITLEBAR_HEIGHT))
        .pl(chrome.leading + 8.0)
        .pr(chrome.trailing + 8.0)
        .center_y()
        .justify_between()
        .fill(t.surface)
        .child(
            el().key("hdr-bottom-rule")
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(t.border)
                .a11y_hidden(),
        );
    if !compact && room >= 420.0 {
        let name = match (hosting, s.client_only) {
            (true, _) => "RustyWhisper Host",
            (_, true) => "RustyWhisper Client",
            _ => "RustyWhisper",
        };
        bar = bar.child(
            row()
                .key("hdr-title")
                .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                .center()
                .child(text(name).font(font(13.0, 700.0).lh(17.0)).color(t.text)),
        );
    }
    if !ready {
        return bar;
    }

    let mut right = row().key("hdr-right").gap(8.0).center_y();
    if let Some(update) = s.update_outcome.as_ref().filter(|u| u.update_available)
        && room >= 380.0
    {
        right = right.child(
            header_pill(
                t,
                "hdr-update-pill",
                if room >= 620.0 {
                    format!("Update {}", update.latest_version)
                } else {
                    "Update".to_owned()
                },
                true,
            )
            .label(format!("Update {} available", update.latest_version))
            .help("Open Software Updates")
            .on_press(|s: &mut AppState| s.update_modal.open = true),
        );
    }
    if !s.client_only && !compact {
        right = right.child(
            header_pill(t, "hdr-host", "Host Mode".to_owned(), hosting)
                .checked(hosting)
                .help("Show what this computer serves to paired computers (Ctrl+Shift+H)")
                .on_press(|s: &mut AppState| s.toggle_host_view()),
        );
    }
    bar.child(menus::title_menus(s, t)).child(right)
}

fn header_pill(t: &Theme, key: &'static str, label: String, on: bool) -> El {
    el().key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .h(22.0)
        .px(11.0)
        .center()
        .radius(11.0)
        .fill(if on { t.green_wash } else { t.hover })
        .border(
            1.0,
            if on {
                t.green.alpha(0.45)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover_brightness(if t.dark { 1.12 } else { 0.96 })
        .focus_ring(1.5, 1.0, t.focus_ring_color())
        .child(
            text(label)
                .font(font(11.0, 700.0).lh(14.0))
                .color(if on { t.green_text } else { t.muted })
                .a11y_hidden(),
        )
}

/// What a rail button shows for a mode that is recording.
struct Live {
    dot: Color,
    caption: String,
}

struct RailButton {
    key: &'static str,
    name: &'static str,
    tip: &'static str,
    mark: &'static Icon,
    /// The open mode's icon and fill; `None` for the app's own buttons.
    tint: Option<(Color, Color)>,
    on: bool,
    live: Option<Live>,
}

impl RailButton {
    fn view(self, t: &Theme, compact: bool, press: fn(&mut AppState, &mut Tx)) -> El {
        let mode = self.tint.is_some();
        let (fill, ink) = match self.tint {
            Some((color, ink)) if self.on => (blend(t.bg, color, 0.24), ink),
            _ => (Color::TRANSPARENT, t.muted),
        };
        let mut button = col()
            .key(self.key)
            .role("button")
            .label(self.name)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .center()
            .gap(4.0)
            .radius(12.0)
            .fill(fill)
            .focus_ring(2.0, -1.0, t.focus_ring_color())
            .motion(MOTION_SNAP)
            .on_press(press)
            .help(if compact { self.name } else { self.tip })
            .child(
                icon(self.mark, if mode { 24.0 } else { 20.0 })
                    .key("icon")
                    .color(ink)
                    .a11y_hidden(),
            );
        if mode {
            button = button.checked(self.on);
        }
        if !self.on {
            button = button.hover_fill(t.surface);
        }
        if let Some(live) = &self.live {
            button = button.child(
                el().key("live-dot")
                    .pin(
                        None,
                        Some(9.0),
                        Some(if compact { 9.0 } else { 26.0 }),
                        None,
                    )
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(live.dot)
                    .a11y_hidden(),
            );
        }
        if compact {
            return button.size(48.0, 48.0);
        }
        button = button.w(84.0).h(if mode { 70.0 } else { 52.0 }).child(
            text(self.name)
                .key("label")
                .font(font(11.3, 600.0).lh(14.0))
                .color(if self.on { t.text } else { t.muted })
                .a11y_hidden(),
        );
        if let Some(live) = self.live {
            button = button.child(
                text(live.caption)
                    .key("caption")
                    .font(font(11.3, 600.0).lh(14.0))
                    .color(if self.on { t.text } else { live.dot })
                    .a11y_hidden(),
            );
        }
        button
    }
}

/// The three modes down the window's left edge, then Stats, Settings and To tray at the foot.
fn nav_rail(s: &AppState, t: &Theme, compact: bool) -> El {
    let page = (s.window_mode == WindowMode::Normal).then_some(s.page);
    let quick = RailButton {
        key: "rail-quick",
        name: "Quick Record",
        tip: "Dictate, or turn audio files into text",
        mark: &icons::MIC,
        tint: Some((t.accent, t.accent_soft)),
        on: page == Some(Page::QuickRecord),
        live: s.is_busy_dictating().then(|| Live {
            dot: t.red,
            caption: fmt_clock(s.recording_secs),
        }),
    };
    let walkthrough = RailButton {
        key: "rail-walkthrough",
        name: "Walkthrough",
        tip: "Talk through your screen and take pictures as you go",
        mark: &icons::CAMERA,
        tint: Some((t.purple, t.purple_text)),
        on: page == Some(Page::Walkthrough),
        live: s.walkthrough_recording.then(|| Live {
            dot: t.red,
            caption: "Recording".into(),
        }),
    };
    let meeting = RailButton {
        key: "rail-meeting",
        name: "Meeting Mode",
        tip: "Live transcript and notes for a meeting",
        mark: &icons::USERS,
        tint: Some((t.amber, t.amber_text)),
        on: page == Some(Page::Meeting),
        live: s.meeting_recording.then(|| Live {
            dot: t.red,
            caption: fmt_clock(s.meeting_elapsed_secs),
        }),
    };
    let app_button = |key, name, tip, mark| RailButton {
        key,
        name,
        tip,
        mark,
        tint: None,
        on: false,
        live: None,
    };

    let mut rail = col()
        .key("nav-rail")
        .role("navigation")
        .label("Primary navigation")
        .w(if compact {
            COMPACT_RAIL_WIDTH
        } else {
            RAIL_WIDTH
        })
        .h_full()
        .items_center()
        .pt(14.0)
        .pb(12.0)
        .gap(6.0)
        .child(quick.view(t, compact, |s, _| open_page(s, Page::QuickRecord)))
        .child(walkthrough.view(t, compact, |s, _| open_page(s, Page::Walkthrough)))
        .child(meeting.view(t, compact, |s, _| open_page(s, Page::Meeting)))
        .child(el().key("rail-spacer").grow(1.0))
        .child(
            app_button(
                "rail-stats",
                "Stats",
                "Words, time saved and usage",
                &icons::CHART_COLUMN,
            )
            .view(t, compact, |s, _| s.open_stats()),
        )
        .child(
            app_button(
                "rail-settings",
                "Settings",
                "Open Settings (Ctrl+,)",
                &icons::SLIDERS_HORIZONTAL,
            )
            .view(t, compact, |s, _| menus::open_settings(s)),
        );
    if s.tray_available || s.demo_mode {
        rail = rail.child(
            app_button(
                "rail-tray",
                "To tray",
                "Hide the window; the tray icon brings it back",
                &icons::TO_TRAY,
            )
            .view(t, compact, |s, _| s.minimize_to_tray()),
        );
    }
    rail.child(
        el().key("rail-right-rule")
            .pin(None, Some(0.0), Some(0.0), Some(0.0))
            .w(1.0)
            .fill(t.border_subtle())
            .a11y_hidden(),
    )
}

fn open_page(s: &mut AppState, page: Page) {
    s.switch_window_mode(WindowMode::Normal);
    s.navigate_to_page(page);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{DropdownMenu, OverlayPhase, SettingsPage, ToastNotice};
    use crate::theme::theme;

    fn press(rt: &mut rune::Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.25);
    }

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
                    Some(DropdownMenu::Model),
                    Some(DropdownMenu::File),
                    Some(DropdownMenu::View),
                    Some(DropdownMenu::Help),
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

        // A click beside an open list closes it.
        assert!(rt.find("dropdown-sheet").is_some());
        rt.pointer_down(700.0, 700.0);
        rt.pointer_up(700.0, 700.0);
        rt.frame(0.0);
        assert!(rt.state.menu.is_none());

        // Dismiss toast via close button.
        let (tx, ty) = rt.find("toast-dismiss").expect("toast dismiss button");
        rt.pointer_down(tx, ty);
        rt.pointer_up(tx, ty);
        rt.frame(0.0);
        assert!(rt.state.toast.is_none());

        // File > Guided setup…
        press(&mut rt, "menu-file");
        press(&mut rt, "file-setup");
        assert!(rt.state.menu.is_none());
        assert!(rt.state.setup_wizard_open);
        rt.update(|s, _| s.setup_wizard_open = false);
        rt.frame(0.0);

        press(&mut rt, "menu-view");
        assert_eq!(rt.state.menu, Some(DropdownMenu::View));
        rt.update(|s, _| s.menu = None);
        rt.frame(0.0);

        // The model card's Change lists models, with the rest of them in Settings.
        press(&mut rt, "qr-model-change");
        press(&mut rt, "model-more");
        assert!(rt.state.settings_open);
        assert_eq!(rt.state.settings_page, SettingsPage::VoiceModel);
    }

    fn panel_runtime(size: (f32, f32), page: Page) -> rune::Runtime<AppState> {
        let mut s = AppState::new_with_backend(None, true);
        s.page = page;
        let mut rt = rune::Runtime::new(
            s,
            |s: &AppState, cx: &mut rune::Cx<AppState>| {
                let t = theme(s.dark_override.unwrap_or(true));
                window(s, &t, cx.window_size().into(), cx.chrome_insets())
            },
            size,
            rune::Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt
    }

    fn rect(rt: &rune::Runtime<AppState>, key: &str) -> Option<[f32; 4]> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .map(|e| e.rect)
    }

    #[test]
    fn side_panel_slides_over_the_page_without_moving_it_or_overshooting() {
        for page in [Page::QuickRecord, Page::Walkthrough, Page::Meeting] {
            for width in [1400.0_f32, 1167.0, 700.0] {
                let mut rt = panel_runtime((width, 760.0), page);
                assert!(rect(&rt, "history-sidebar").is_none());
                let stage_before = rect(&rt, "main-stage").expect("main-stage");
                let page_row_before = rect(&rt, "page-row").expect("page-row");
                for open in [true, false] {
                    let (x, y) = rt.find("history-edge-open").expect("edge tab");
                    rt.pointer_down(x, y);
                    rt.pointer_up(x, y);
                    rt.frame(0.0);
                    let mut last = if open { 0.0 } else { HISTORY_WIDTH };
                    let mut between = 0;
                    for _ in 0..240 {
                        let moving = rt.frame(1.0 / 120.0);
                        let drawer = rect(&rt, "history-drawer").expect("drawer");
                        let tab = rect(&rt, "history-edge-wrap").expect("tab");
                        assert_eq!(
                            rect(&rt, "main-stage").expect("main-stage"),
                            stage_before,
                            "{page:?} at {width}: main-stage shifted while toggling History"
                        );
                        assert_eq!(
                            rect(&rt, "page-row").expect("page-row"),
                            page_row_before,
                            "{page:?} at {width}: page-row shifted while toggling History"
                        );
                        assert!(
                            (tab[0] + tab[2] - (width - drawer[2])).abs() <= 1.5,
                            "{page:?} at {width}: tab {tab:?} left the drawer {drawer:?}"
                        );
                        let step = drawer[2] - last;
                        assert!(
                            if open { step >= -0.25 } else { step <= 0.25 }
                                && (-0.25..=HISTORY_WIDTH + 0.5).contains(&drawer[2]),
                            "{page:?} at {width}: {last} then {}",
                            drawer[2]
                        );
                        between +=
                            usize::from(drawer[2] > 40.0 && drawer[2] < HISTORY_WIDTH - 40.0);
                        last = drawer[2];
                        if !moving {
                            break;
                        }
                    }
                    assert!(between > 3, "{page:?} at {width}: the panel jumped");
                    assert!((last - if open { HISTORY_WIDTH } else { 0.0 }).abs() < 0.5);
                    assert_eq!(rect(&rt, "history-sidebar").is_some(), open);
                }
            }
        }
    }

    #[test]
    fn side_panel_lands_at_once_with_reduced_motion() {
        let mut rt = panel_runtime((1400.0, 760.0), Page::QuickRecord);
        rt.set_system_reduced_motion(true);
        rt.frame(0.0);
        rt.update(|s, _| s.history_open = true);
        rt.frame(0.0);
        rt.frame(1.0 / 120.0);
        let drawer = rect(&rt, "history-drawer").expect("drawer");
        assert!((drawer[2] - HISTORY_WIDTH).abs() < 0.5, "{drawer:?}");
    }

    #[test]
    fn side_panel_builds_only_the_cards_near_the_view() {
        let mut rt = panel_runtime((1400.0, 760.0), Page::QuickRecord);
        rt.update(|s, _| {
            let sample = s.history[0].clone();
            s.history = (0..400)
                .map(|i| {
                    let mut entry = sample.clone();
                    entry.id = format!("many-{i}");
                    entry
                })
                .collect();
            s.history_open = true;
        });
        for _ in 0..240 {
            rt.frame(1.0 / 120.0);
        }
        let cards = rt
            .elements()
            .into_iter()
            .filter(|e| {
                e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("hist-row-many-"))
            })
            .count();
        assert!((3..80).contains(&cards), "{cards} cards built");
    }
}
