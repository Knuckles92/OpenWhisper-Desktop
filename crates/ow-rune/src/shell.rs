//! Main desktop window chrome: top status header bar, left navigation rail, responsive
//! bottom tab bar, History edge tab & slide-over column, dropdown menus, modals, and toasts.

use crate::app_models::WindowMode;
use crate::icons;
use crate::media::make_demo_screenshot;
use crate::overlay;
use crate::pages;
use crate::state::{AppState, DropdownMenu, Page, ToastTone};
use crate::theme::{MORPH, Theme, font};
use crate::widgets::{badge, icon_button};
use crate::windows;
use ow_app::controller::UiAppSettingsPatch;
use rune::tok::motion;
use rune::{Color, El, Icon, SurfaceFit, Transition, Tx, col, el, icon, row, text};

pub const WIDE_BREAKPOINT: f32 = 900.0;
pub const HISTORY_WIDTH: f32 = 340.0;

#[must_use]
pub fn window(s: &AppState, t: &Theme, size: [f32; 2]) -> El {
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
                        el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                            .pixels_fit(&demo_bg.pixels, SurfaceFit::Stretch),
                    )
                    .child(windows::ink::ink_surface(s, t, size));
            }
            _ => {}
        }
    }

    if s.window_mode == WindowMode::Compact {
        return pages::compact::view(s, t);
    }
    if s.window_mode == WindowMode::Host {
        return pages::host::view(s, t);
    }

    let [w, _h] = size;
    let wide = w >= WIDE_BREAKPOINT;
    let beside = if wide && s.history_open {
        HISTORY_WIDTH
    } else {
        0.0
    };
    let content_w = (w - beside - if wide { 100.0 } else { 0.0 }).max(320.0);

    let main_page = match s.page {
        Page::QuickRecord => pages::quick_record::view(s, t, wide, content_w),
        Page::Walkthrough => pages::walkthrough::view(s, t, wide, content_w),
        Page::Meeting => pages::meeting::view(s, t, wide, content_w),
    };

    let page_row = if wide {
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(nav_rail(s, t))
            .child(main_page.grow(1.0).min_w(0.0).h_full())
    } else {
        col()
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
        .child(header_bar(s, t, wide));

    let history_drawer = |shift: f32| {
        el().key("history-drawer")
            .h_full()
            .transition(Transition::offset(shift, 0.0))
            .transition_motion(MORPH, motion::SNAPPY)
            .child(pages::history::sidebar(s, t))
    };

    if wide {
        let mut workspace = row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(col().grow(1.0).min_w(0.0).h_full().child(page_row));
        if s.history_open {
            workspace = workspace.child(history_drawer(60.0));
        }
        root = root.child(workspace);
        if !s.history_open {
            root = root.child(pages::history::edge_tab(t));
        }
    } else {
        root = root.child(page_row).child(bottom_tabs(s, t));
        if s.history_open {
            root = root.child(
                history_drawer(HISTORY_WIDTH)
                    .pin(None, Some(44.0), Some(0.0), Some(0.0))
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
    if s.action_editor.is_some() {
        root = root.child(pages::extra_modals::action_editor_modal(s, t, size));
    }
    if s.hotkey_capture.is_some() {
        root = root.child(pages::extra_modals::hotkey_capture_modal(s, t, size));
    }
    if s.meeting_extra.setup_open {
        root = root.child(pages::extra_modals::meeting_setup_modal(s, t, size));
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
    if let Some(consent) = &s.consent_prompt {
        root = root.child(pages::modals::consent_modal(t, consent));
    }
    if let Some(quit) = &s.quit_confirm {
        root = root.child(pages::modals::quit_confirm_modal(t, quit));
    }
    if let Some(menu) = s.menu {
        root = root.child(dropdown_overlay(s, t, menu));
    }

    if let Some(toast) = &s.toast {
        let (dot_color, border_color) = match toast.tone {
            ToastTone::Success => (t.green, t.green.alpha(0.5)),
            ToastTone::Warning => (t.amber, t.amber.alpha(0.5)),
            ToastTone::Danger => (t.red, t.red.alpha(0.6)),
            ToastTone::Info => (t.accent, t.border_strong),
        };
        root = root.child(
            row()
                .key("toast-wrap")
                .pin(Some(0.0), Some(56.0), Some(0.0), None)
                .justify_center()
                .transition(Transition::offset(0.0, -14.0))
                .child(
                    row()
                        .key("toast")
                        .role("status")
                        .px(16.0)
                        .h(38.0)
                        .gap(9.0)
                        .center()
                        .radius(19.0)
                        .fill(t.surface)
                        .border(1.0, border_color)
                        .shadow(8.0, 24.0, t.shadow)
                        .child(el().size(8.0, 8.0).radius(4.0).fill(dot_color))
                        .child(
                            text(toast.message.clone())
                                .font(font(13.0, 500.0))
                                .color(t.text),
                        ),
                ),
        );
    }

    root
}

fn header_bar(s: &AppState, t: &Theme, wide: bool) -> El {
    let dark = t.dark;
    let model_label = s
        .runtime_status
        .loaded_model_name
        .as_deref()
        .unwrap_or(&s.settings.selected_model_id);
    let status_fg = if s.runtime_status.ready {
        t.green_text
    } else {
        t.amber_text
    };
    let status_bg = if s.runtime_status.ready {
        t.green_wash
    } else {
        t.amber_wash
    };

    let mut left = row()
        .gap(10.0)
        .center_y()
        .child(icon(&icons::AUDIO_LINES, 17.0).color(t.accent_soft))
        .child(text("OpenWhisper").font(font(14.0, 650.0)).color(t.text))
        .child(badge("Rune GPU", t.accent_soft, t.tint));

    if wide {
        if s.booting {
            left = left.child(badge("Starting OpenWhisper…", t.amber_text, t.amber_wash));
        } else if s.boot_error.is_some() {
            left = left.child(badge("Startup error", t.red_text, t.red_wash));
        } else {
            left = left.child(badge(
                format!("{model_label} · {}", s.runtime_status.device_active),
                status_fg,
                status_bg,
            ));
        }
        if s.settings.remote_connected {
            left = left.child(badge("Remote", t.purple_text, t.purple_wash));
        }
        if s.server_statuses
            .as_ref()
            .is_some_and(|st| st.mcp_server.running)
        {
            left = left.child(badge("MCP", t.green_text, t.green_wash));
        }
    }

    let right = row()
        .gap(4.0)
        .center_y()
        .child(
            icon_button(
                t,
                "hdr-compact",
                "Compact Mode",
                &icons::MINIMIZE,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| s.window_mode = WindowMode::Compact),
        )
        .child(
            icon_button(
                t,
                "hdr-host",
                "Host Dashboard",
                &icons::SERVER,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| s.window_mode = WindowMode::Host),
        )
        .child(
            icon_button(
                t,
                "hdr-scratchpad",
                "Scratchpad",
                &icons::NOTEBOOK,
                t.muted,
                30.0,
            )
            .on_press(|s: &mut AppState| s.scratchpad_open = !s.scratchpad_open),
        )
        .child(
            icon_button(t, "hdr-logs", "Logs", &icons::TERMINAL, t.muted, 30.0).on_press(
                |s: &mut AppState| {
                    s.refresh_logs_from_disk();
                    s.logs_open = !s.logs_open;
                },
            ),
        )
        .child(
            icon_button(
                t,
                "hdr-history",
                "Toggle History",
                &icons::HISTORY,
                if s.history_open {
                    t.accent_soft
                } else {
                    t.muted
                },
                30.0,
            )
            .on_press(|s: &mut AppState| s.history_open = !s.history_open),
        )
        .child(
            icon_button(
                t,
                "hdr-theme",
                if dark {
                    "Switch to light theme"
                } else {
                    "Switch to dark theme"
                },
                if dark { &icons::SUN } else { &icons::MOON },
                t.muted,
                30.0,
            )
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                let next_dark = !dark;
                s.dark_override = Some(next_dark);
                tx.color_motion(motion::CALM);
                s.dispatch_patch_settings(UiAppSettingsPatch {
                    theme_mode: Some(if next_dark { "dark" } else { "light" }.into()),
                    ..Default::default()
                });
            }),
        );

    row()
        .key("header-bar")
        .w_full()
        .h(44.0)
        .px(14.0)
        .center_y()
        .justify_between()
        .fill(if t.dark {
            t.surface.mix(t.bg, 0.25)
        } else {
            t.rail
        })
        .child(
            el().pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(1.0)
                .fill(t.border),
        )
        .child(left)
        .child(right)
}

fn nav_rail(s: &AppState, t: &Theme) -> El {
    let item = |key: &'static str,
                name: &'static str,
                mark: &'static Icon,
                on: bool,
                badge_dot: Option<Color>,
                on_press: fn(&mut AppState, &mut Tx)| {
        let fg = if on { t.accent_soft } else { t.muted };
        let mut tile = col()
            .key(key)
            .role("button")
            .label(name)
            .focusable(true)
            .w(84.0)
            .h(66.0)
            .center()
            .gap(6.0)
            .radius(12.0)
            .fill(if on { t.tint } else { t.rail })
            .press_scale(0.96)
            .on_press(on_press)
            .child(icon(mark, 21.0).color(fg))
            .child(
                text(name)
                    .font(font(11.0, if on { 600.0 } else { 460.0 }))
                    .color(if on { t.text } else { t.muted }),
            );
        if !on {
            tile = tile.hover_fill(t.hover);
        } else {
            tile = tile.child(
                el().key("rail-bar")
                    .pin(Some(0.0), Some(14.0), None, Some(14.0))
                    .w(3.0)
                    .radius(2.0)
                    .fill(t.accent)
                    .motion(MORPH),
            );
        }
        if let Some(dot) = badge_dot {
            tile = tile.child(
                el().pin(None, Some(10.0), Some(14.0), None)
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .fill(dot),
            );
        }
        tile
    };

    col()
        .key("nav-rail")
        .w(100.0)
        .h_full()
        .fill(t.rail)
        .items_center()
        .py(12.0)
        .gap(8.0)
        .child(item(
            "rail-quick",
            "Quick Record",
            &icons::MIC,
            s.page == Page::QuickRecord,
            if s.is_busy_dictating() {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.page = Page::QuickRecord;
                s.menu = None;
            },
        ))
        .child(item(
            "rail-walkthrough",
            "Walkthrough",
            &icons::CAMERA,
            s.page == Page::Walkthrough,
            if s.walkthrough_recording {
                Some(t.green)
            } else {
                None
            },
            |s, _| {
                s.page = Page::Walkthrough;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_walkthroughs();
                }
            },
        ))
        .child(item(
            "rail-meeting",
            "Meeting Mode",
            &icons::USERS,
            s.page == Page::Meeting,
            if s.meeting_recording {
                Some(t.red)
            } else {
                None
            },
            |s, _| {
                s.page = Page::Meeting;
                s.menu = None;
                if let Some(b) = s.backend.clone() {
                    b.refresh_meetings();
                }
            },
        ))
        .child(el().grow(1.0))
        .child(item(
            "rail-stats",
            "Stats",
            &icons::CHART_COLUMN,
            s.stats_open,
            None,
            |s, _| {
                s.stats_open = true;
                if let Some(b) = s.backend.clone() {
                    b.refresh_stats();
                }
            },
        ))
        .child(item(
            "rail-settings",
            "Settings",
            &icons::SLIDERS_HORIZONTAL,
            s.settings_open,
            None,
            |s, _| {
                s.settings_open = true;
                if let Some(b) = s.backend.clone() {
                    b.refresh_models_and_runtime();
                }
            },
        ))
        .child(
            el().pin(None, Some(0.0), Some(0.0), Some(0.0))
                .w(1.0)
                .fill(t.border),
        )
}

fn bottom_tabs(s: &AppState, t: &Theme) -> El {
    let tab = |key: &'static str,
               name: &'static str,
               mark: &'static Icon,
               on: bool,
               on_press: fn(&mut AppState, &mut Tx)| {
        col()
            .key(key)
            .role("button")
            .label(name)
            .focusable(true)
            .grow(1.0)
            .h_full()
            .center()
            .gap(4.0)
            .on_press(on_press)
            .child(icon(mark, 18.0).color(if on { t.accent_soft } else { t.muted }))
            .child(
                text(name)
                    .font(font(10.5, 500.0))
                    .color(if on { t.text } else { t.muted }),
            )
    };

    row()
        .key("bottom-tabs")
        .w_full()
        .h(56.0)
        .fill(t.rail)
        .child(
            el().pin(Some(0.0), Some(0.0), Some(0.0), None)
                .h(1.0)
                .fill(t.border),
        )
        .child(tab(
            "tab-quick",
            "Quick",
            &icons::MIC,
            s.page == Page::QuickRecord,
            |s, _| {
                s.page = Page::QuickRecord;
            },
        ))
        .child(tab(
            "tab-walk",
            "Walkthrough",
            &icons::CAMERA,
            s.page == Page::Walkthrough,
            |s, _| s.page = Page::Walkthrough,
        ))
        .child(tab(
            "tab-meeting",
            "Meeting",
            &icons::USERS,
            s.page == Page::Meeting,
            |s, _| s.page = Page::Meeting,
        ))
        .child(tab(
            "tab-history",
            "History",
            &icons::SEARCH,
            s.history_open,
            |s, _| {
                s.history_open = !s.history_open;
            },
        ))
        .child(tab(
            "tab-settings",
            "Settings",
            &icons::SLIDERS_HORIZONTAL,
            s.settings_open,
            |s, _| s.settings_open = true,
        ))
}

fn dropdown_overlay(s: &AppState, t: &Theme, menu: DropdownMenu) -> El {
    let mut sheet = col()
        .key("dropdown-sheet")
        .w(290.0)
        .max_h(360.0)
        .padding(8.0)
        .gap(4.0)
        .radius(14.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 40.0, t.shadow);

    match menu {
        DropdownMenu::Mic | DropdownMenu::MeetingMic => {
            sheet = sheet.child(
                text("Select Microphone")
                    .font(font(12.5, 600.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
            let current = s.settings.audio_input_device_id.as_deref();
            let def_on = current.is_none();
            sheet = sheet.child(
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
                sheet = sheet.child(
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
            sheet = sheet.child(
                text("Dictation Language")
                    .font(font(12.5, 600.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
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
                let on = s.settings.active_language == code || s.settings.language == code;
                let code_clone = code.clone();
                sheet = sheet.child(menu_row(t, format!("lang-{code}"), &label, on).on_press(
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
            sheet = sheet.child(
                text("Recording Overlay Look")
                    .font(font(12.5, 600.0))
                    .color(t.muted)
                    .px(10.0)
                    .py(6.0),
            );
            for (look, key, name) in crate::looks::ALL_LOOKS {
                let on = s.look == look;
                sheet = sheet.child(menu_row(t, format!("look-{key}"), name, on).on_press(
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

    col()
        .key("dropdown-scrim")
        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
        .center()
        .fill(Color::BLACK.alpha(0.25))
        .on_press(|s: &mut AppState| s.menu = None)
        .child(sheet)
}

fn menu_row(t: &Theme, key: impl Into<String>, label: &str, selected: bool) -> El {
    row()
        .key(key.into())
        .role("menuitemradio")
        .label(label.to_string())
        .checked(selected)
        .focusable(true)
        .w_full()
        .h(36.0)
        .px(10.0)
        .center_y()
        .justify_between()
        .radius(8.0)
        .fill(if selected { t.tint } else { t.surface })
        .hover_fill(if selected { t.tint } else { t.hover })
        .child(
            text(label.to_string())
                .font(font(13.0, if selected { 600.0 } else { 450.0 }))
                .color(t.text)
                .truncate(),
        )
        .child(
            icon(&icons::CHECK, 14.0)
                .color(t.accent_soft)
                .opacity(if selected { 1.0 } else { 0.0 }),
        )
}
