//! Productivity & usage statistics modal wired directly to `AppController::get_stats_summary`
//! and `get_app_breakdown_stats`, with native Rune GPU bar charts.

use crate::icons;
use crate::state::AppState;
use crate::theme::{Theme, font};
use crate::widgets::{
    card, empty_state, fmt_thousands, modal_shell, pill_button, scroll_area, section_label,
    stat_card,
};
use rune::{El, Shape, canvas_with, col, row, text};

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let st = &s.stats;
    let time_saved = if st.time_saved_minutes >= 60 {
        format!(
            "{}h {}m",
            st.time_saved_minutes / 60,
            st.time_saved_minutes % 60
        )
    } else {
        format!("{} min", st.time_saved_minutes)
    };

    let grid_top = row()
        .w_full()
        .gap(12.0)
        .child(
            stat_card(
                t,
                "Total Words",
                fmt_thousands(st.total_words),
                format!("{} today", fmt_thousands(st.today_words)),
                t.accent_soft,
            )
            .grow(1.0)
            .min_w(0.0),
        )
        .child(
            stat_card(
                t,
                "Speaking Speed",
                format!("{:.0} WPM", st.average_wpm),
                format!("{} recordings", fmt_thousands(st.total_dictations)),
                t.green_text,
            )
            .grow(1.0)
            .min_w(0.0),
        )
        .child(
            stat_card(
                t,
                "Time Saved",
                time_saved,
                format!("{} day streak", st.streak_days),
                t.purple_text,
            )
            .grow(1.0)
            .min_w(0.0),
        );

    let mut breakdown_card = card(t).gap(12.0).child(
        row()
            .w_full()
            .center_y()
            .justify_between()
            .child(section_label(t, "TOP APPS BY DICTATED WORDS"))
            .child(
                pill_button(t, "stats-refresh", "Refresh", Some(&icons::REFRESH), false).on_press(
                    |s: &mut AppState| {
                        if let Some(b) = s.backend.clone() {
                            b.refresh_stats();
                        }
                    },
                ),
            ),
    );

    if s.app_breakdown.is_empty() {
        breakdown_card = breakdown_card.child(empty_state(
            t,
            &icons::CHART_COLUMN,
            "No app breakdown yet",
            "Dictate into your favorite apps and OpenWhisper will track words per app locally.",
        ));
    } else {
        let max_words = s
            .app_breakdown
            .iter()
            .map(|a| a.words)
            .max()
            .unwrap_or(1)
            .max(1);
        for (i, item) in s.app_breakdown.iter().enumerate() {
            let frac = (item.words as f32 / max_words as f32).clamp(0.04, 1.0);
            let tone = match i % 4 {
                0 => t.accent,
                1 => t.green,
                2 => t.purple,
                _ => t.amber,
            };
            let track = t.field;
            breakdown_card = breakdown_card.child(
                col()
                    .key(format!("app-stat-{}", item.app_name))
                    .w_full()
                    .gap(5.0)
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .child(
                                text(item.app_name.clone())
                                    .font(font(13.0, 560.0))
                                    .color(t.text),
                            )
                            .child(
                                text(format!(
                                    "{} words · {} dictations ({:.0}%)",
                                    fmt_thousands(item.words),
                                    item.dictations,
                                    item.percentage
                                ))
                                .font(font(12.0, 440.0))
                                .color(t.muted),
                            ),
                    )
                    .child(
                        canvas_with(move |[cw, ch], _| {
                            Shape::new()
                                .rounded_rect([0.0, 0.0, cw, ch], ch * 0.5, track)
                                .rounded_rect([0.0, 0.0, cw * frac, ch], ch * 0.5, tone)
                        })
                        .w_full()
                        .h(9.0)
                        .a11y_hidden(),
                    ),
            );
        }
    }

    let body = col()
        .w_full()
        .padding(22.0)
        .gap(16.0)
        .child(grid_top)
        .child(breakdown_card);

    modal_shell(
        t,
        "stats-modal",
        "Dictation Statistics",
        ((w - 56.0).min(800.0), (h - 56.0).min(580.0)),
        |s, _| s.stats_open = false,
        scroll_area("stats-scroll", body),
    )
}
