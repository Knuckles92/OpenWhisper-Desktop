//! Non-activating floating Call Detection Card (`400x164`), mirroring
//! `ui/src/components/CallCardWindow.tsx` across all four states (`Offer`, `Started`, `Ending`,
//! and `CheckIn`) wired directly to `AppController::answer_call_card`.

use crate::icons;
use crate::state::{AppState, ToastTone};
use crate::theme::{Theme, font};
use crate::widgets::{badge, danger_button, icon_button, pill_button};
use ow_app::call_watch::CallCard;
use rune::{Cx, El, SharedWindowSpec, Tx, WindowOptions, col, el, icon, row, text};

const CALL_CARD_SIZE: (f32, f32) = (412.0, 168.0);

pub fn open(s: &mut AppState, tx: &mut Tx) {
    if rune::is_headless() {
        return;
    }
    if s.call_card_window.as_ref().is_some_and(|w| !w.is_closed()) {
        return;
    }
    s.call_card_window = None;
    let mut options = WindowOptions::default()
        .transparent(true)
        .borderless(true)
        .always_on_top(true)
        .resizable(false)
        .linux(|l| l.skip_taskbar(true))
        .windows(|w| {
            w.tool_window(true)
                .skip_taskbar(true)
                .no_activate(true)
                .undecorated_shadow(false)
        });

    let displays = rune::displays();
    if let Some(d) = displays.iter().find(|d| d.primary).or(displays.first()) {
        let (work_origin, work_size) = d.work_area();
        let w = (f64::from(CALL_CARD_SIZE.0) * d.scale).round() as i32;
        let margin = (18.0 * d.scale).round() as i32;
        let x = work_origin.0 + work_size.0 as i32 - w - margin;
        let y = work_origin.1 + margin;
        options = options.position((x, y));
    }

    let handle = tx.open_shared_window(
        SharedWindowSpec::new(
            "call-card",
            "RustyWhisper Call",
            CALL_CARD_SIZE,
            window_view,
        )
        .options(options)
        .poll(crate::poll)
        .on_close(|s, _| {
            s.call_card_window = None;
        })
        .open_inactive(),
    );
    s.call_card_window = Some(handle);
}

pub fn close(s: &mut AppState) {
    if let Some(w) = s.call_card_window.take() {
        w.close();
    }
}

fn window_view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let t = crate::theme::theme_for_state(s, cx.system_dark());
    col()
        .key("call-card-win-root")
        .w_full()
        .h_full()
        .padding(8.0)
        .child(card_view(s, &t).w_full().h_full())
}

fn answer(s: &mut AppState, tx: &mut Tx, action: &'static str, msg: &'static str) {
    if let Some(b) = s.backend.clone() {
        b.answer_call_card(action.to_string());
    } else {
        s.call_card = None;
        close(s);
        if !msg.is_empty() {
            s.toast(msg, ToastTone::Info, tx);
        }
    }
}

/// Reusable Call Detection Card view (used in the floating native window and headless scenes).
#[must_use]
pub fn card_view(s: &AppState, t: &Theme) -> El {
    let Some(cc) = &s.call_card else {
        return el().key("call-card-empty");
    };
    let secs = cc.seconds_left.ceil().max(0.0) as u32;

    let (title, detail, can_close) = match &cc.card {
        CallCard::Offer {
            headline, meeting, ..
        } => (
            headline.clone(),
            meeting
                .clone()
                .unwrap_or_else(|| "Start Meeting Mode to record and transcribe?".into()),
            true,
        ),
        CallCard::Started { app } => (
            "Recording this call".into(),
            format!("Meeting Mode started automatically for {app}."),
            true,
        ),
        CallCard::Ending { app, .. } => (
            format!("{app} call ended"),
            format!("Meeting Mode stops automatically in {secs}s."),
            false,
        ),
        CallCard::CheckIn { minutes } => {
            let h = minutes / 60;
            let m = minutes % 60;
            let dur = match (h, m) {
                (0, m) => format!("{m} min"),
                (h, 0) => format!("{h} h"),
                (h, m) => format!("{h} h {m} min"),
            };
            (
                "Still recording".into(),
                format!("This meeting has been recording for {dur}."),
                true,
            )
        }
    };

    let actions = match &cc.card {
        CallCard::Offer {
            app,
            can_always_record,
            ..
        } => {
            let mut r = row().w_full().gap(6.0).center_y().child(
                pill_button(
                    t,
                    "call-start",
                    "Start Meeting Mode",
                    Some(&icons::USERS),
                    true,
                )
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    answer(s, tx, "start", "Starting Meeting Mode…");
                }),
            );
            if *can_always_record {
                r = r.child(
                    pill_button(t, "call-always", format!("Always {app}"), None, false).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            answer(s, tx, "always_record", "Saved always-record rule");
                        },
                    ),
                );
            }
            r.child(pill_button(t, "call-never", "Never", None, false).on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    answer(s, tx, "dont_offer", "Disabled call prompts for this app");
                },
            ))
        }
        CallCard::Started { .. } => row().w_full().gap(6.0).child(
            danger_button(t, "call-stop", "Stop Recording", Some(&icons::SQUARE)).on_press(
                |s: &mut AppState, tx: &mut Tx| {
                    answer(s, tx, "stop", "Stopped call recording");
                },
            ),
        ),
        CallCard::Ending { .. } => row()
            .w_full()
            .gap(6.0)
            .child(
                pill_button(t, "call-keep", "Keep Recording", None, true).on_press(
                    |s: &mut AppState, tx: &mut Tx| {
                        answer(s, tx, "keep", "Continuing meeting recording");
                    },
                ),
            )
            .child(
                danger_button(t, "call-stop-now", "Stop Now", Some(&icons::SQUARE)).on_press(
                    |s: &mut AppState, tx: &mut Tx| {
                        answer(s, tx, "stop", "Stopped meeting recording");
                    },
                ),
            ),
        CallCard::CheckIn { .. } => row()
            .w_full()
            .gap(6.0)
            .child(
                pill_button(t, "call-checkin-keep", "Keep Recording", None, true).on_press(
                    |s: &mut AppState, tx: &mut Tx| {
                        answer(s, tx, "close", "");
                    },
                ),
            )
            .child(
                danger_button(t, "call-checkin-stop", "Stop", Some(&icons::SQUARE)).on_press(
                    |s: &mut AppState, tx: &mut Tx| {
                        answer(s, tx, "stop", "Stopped meeting recording");
                    },
                ),
            ),
    };

    col()
        .key("call-card-body")
        .padding(14.0)
        .gap(10.0)
        .radius(16.0)
        .continuous_corners()
        .fill(t.surface)
        .border(1.0, t.border_strong)
        .shadow(14.0, 34.0, t.shadow)
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(icon(&icons::PHONE, 15.0).color(t.green))
                        .child(text(title).font(font(14.0, 650.0)).color(t.text))
                        .child(badge(format!("{secs}s"), t.muted, t.field)),
                )
                .child(if can_close {
                    icon_button(t, "call-close", "Dismiss", &icons::X, t.muted, 26.0).on_press(
                        |s: &mut AppState, tx: &mut Tx| {
                            answer(s, tx, "close", "");
                        },
                    )
                } else {
                    el()
                }),
        )
        .child(
            text(detail)
                .font(font(12.5, 430.0).lh(17.5))
                .color(t.muted)
                .wrap()
                .w_full(),
        )
        .child(el().grow(1.0))
        .child(actions)
}
