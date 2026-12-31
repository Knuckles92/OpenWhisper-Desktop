//! Productivity, usage, and host statistics modal with GPU-rendered Rune charts
//! (`StatsModal.tsx` + `StatsCharts.tsx` parity):
//! - Scope switcher (This computer / As a host / Paired host) & Span switcher (Week / Month / All time)
//! - GPU vertical BarChart (`canvas_with` + `Shape::rounded_rect` + `Shape::line`)
//! - 6-tile KPI grid (Time saved, Speaking pace, Dictations, Streak, Cleaned up, Next milestone)
//! - Across OpenWhisper features with GPU mini trend sparklines
//! - 7×24 GPU WeekGrid heatmap (When you dictate)
//! - App usage breakdown GPU horizontal share bars (Where you dictate)
//! - 53-week GPU YearMap contribution grid (The last year)
//! - Reset stats confirmation wired to `reset_usage` / `reset_host_stats`.

use crate::icons;
use crate::state::AppState;
use crate::state_settings::{StatsPeriod, StatsScope};
use crate::theme::{Theme, font};
use crate::widgets::{
    badge, card, danger_button, divider, empty_state, fmt_thousands, modal_shell, pill_button,
    scroll_area, section_label,
};
use chrono::{Datelike as _, Days, Local, NaiveDate};
use ow_db::host_stats::{HostPeriodStats, HostStatsSummary};
use ow_db::usage::{FeatureStats, PeriodStats, UsageSummary};
use rune::{Color, El, LineCap, Shape, canvas_with, col, el, row, text};

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let scope = s.set_deep.stats_scope;
    let span = s.set_deep.stats_period;
    let paired_name = s
        .remote_status
        .as_ref()
        .and_then(|r| r.paired_host_name.clone())
        .or_else(|| s.settings.remote_paired_host.clone())
        .filter(|n| !n.trim().is_empty());

    let subtitle = match scope {
        StatsScope::Local => {
            "What you do with RustyWhisper, counted and kept on this computer.".to_string()
        }
        StatsScope::Host => "What this computer did for the computers paired with it.".to_string(),
        StatsScope::Paired => format!(
            "What {} did for the computers paired with it.",
            paired_name.as_deref().unwrap_or("the paired host")
        ),
    };

    let mut scope_group = row()
        .padding(3.0)
        .gap(3.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(scope_tab(
            t,
            "stats-sc-local",
            "This computer",
            scope == StatsScope::Local,
            StatsScope::Local,
        ))
        .child(scope_tab(
            t,
            "stats-sc-host",
            "As a host",
            scope == StatsScope::Host,
            StatsScope::Host,
        ));
    if let Some(pname) = &paired_name {
        scope_group = scope_group.child(scope_tab(
            t,
            "stats-sc-paired",
            pname.clone(),
            scope == StatsScope::Paired,
            StatsScope::Paired,
        ));
    }

    let mut span_group = row()
        .padding(3.0)
        .gap(3.0)
        .radius(9.0)
        .fill(t.field)
        .border(1.0, t.border);
    for p in [StatsPeriod::Week, StatsPeriod::Month, StatsPeriod::All] {
        let on = span == p;
        span_group = span_group.child(
            row()
                .key(format!("stats-span-{}", p.key()))
                .role("radio")
                .label(p.label())
                .checked(on)
                .focusable(true)
                .h(28.0)
                .px(11.0)
                .center()
                .radius(7.0)
                .fill(if on {
                    if t.dark { t.off } else { t.surface }
                } else {
                    Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState| s.set_deep.stats_period = p)
                .child(
                    text(p.label())
                        .font(font(12.0, if on { 620.0 } else { 460.0 }))
                        .color(if on { t.text } else { t.muted }),
                ),
        );
    }

    let controls = row()
        .w_full()
        .center_y()
        .justify_between()
        .gap(10.0)
        .child(scope_group)
        .child(
            row().gap(8.0).center_y().child(span_group).child(
                pill_button(
                    t,
                    "stats-refresh",
                    if s.set_deep.stats_loading {
                        "Loading…"
                    } else {
                        "Refresh"
                    },
                    Some(&icons::REFRESH),
                    false,
                )
                .on_press(|s: &mut AppState| {
                    s.set_deep.stats_loading = true;
                    if let Some(b) = s.backend.clone() {
                        b.refresh_stats();
                        match s.set_deep.stats_scope {
                            StatsScope::Local => b.get_usage(),
                            StatsScope::Host => b.get_host_stats(),
                            StatsScope::Paired => b.get_paired_host_stats(),
                        }
                    } else {
                        s.set_deep.stats_loading = false;
                    }
                }),
            ),
        );

    let mut content = col()
        .w_full()
        .padding(20.0)
        .gap(14.0)
        .child(text(subtitle).font(font(12.5, 430.0)).color(t.muted))
        .child(controls);

    if let Some(err) = &s.set_deep.stats_error {
        content = content.child(
            row()
                .w_full()
                .padding(12.0)
                .radius(10.0)
                .fill(t.red_wash)
                .border(1.0, t.red.alpha(0.45))
                .child(
                    text(err.clone())
                        .font(font(12.5, 500.0))
                        .color(t.red_text)
                        .wrap()
                        .w_full(),
                ),
        );
    }

    match scope {
        StatsScope::Local => {
            let synth;
            let usage = if let Some(u) = &s.set_deep.usage {
                u
            } else {
                synth = synthesize_fallback_usage(s);
                &synth
            };
            content = content.child(local_stats_view(s, t, usage, span));
        }
        StatsScope::Host => {
            if let Some(host) = s
                .rem_deep
                .host_stats
                .as_ref()
                .map(|h| &h.summary)
                .or(s.set_deep.host_stats.as_ref())
            {
                content = content.child(host_stats_view(t, host, span));
            } else {
                content = content.child(empty_state(
                    t,
                    &icons::SERVER,
                    "No host statistics yet",
                    "Counting starts when a paired computer sends its first transcription or AI request.",
                ));
            }
        }
        StatsScope::Paired => {
            if let Some(paired) = s
                .rem_deep
                .paired_host_stats
                .as_ref()
                .or(s.set_deep.paired_host_stats.as_ref())
            {
                content = content.child(host_stats_view(t, paired, span));
            } else {
                content = content.child(empty_state(
                    t,
                    &icons::WIFI,
                    "Paired host stats unavailable",
                    "Click Refresh while connected to your paired host to view its work summary.",
                ));
            }
        }
    }

    let footer = stats_footer(s, t, scope);

    let full_body = col()
        .w_full()
        .h_full()
        .child(scroll_area("stats-scroll", content))
        .child(divider(t))
        .child(footer);

    modal_shell(
        t,
        "stats-modal",
        "Dictation & Usage Statistics",
        ((w - 48.0).min(880.0), (h - 48.0).min(660.0)),
        |s, _| {
            s.stats_open = false;
            s.set_deep.stats_confirm_reset = false;
        },
        full_body,
    )
}

fn scope_tab(
    t: &Theme,
    key: &'static str,
    label: impl Into<String>,
    on: bool,
    target: StatsScope,
) -> El {
    let label_str = label.into();
    row()
        .key(key)
        .role("radio")
        .label(label_str.clone())
        .checked(on)
        .focusable(true)
        .h(28.0)
        .px(11.0)
        .center()
        .radius(7.0)
        .fill(if on {
            if t.dark { t.off } else { t.surface }
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState| {
            s.set_deep.stats_scope = target;
            s.set_deep.stats_confirm_reset = false;
            s.set_deep.stats_error = None;
            if let Some(b) = s.backend.clone() {
                s.set_deep.stats_loading = true;
                match target {
                    StatsScope::Local => b.get_usage(),
                    StatsScope::Host => b.get_host_stats(),
                    StatsScope::Paired => b.get_paired_host_stats(),
                }
            }
        })
        .child(
            text(label_str)
                .font(font(12.0, if on { 620.0 } else { 460.0 }))
                .color(if on { t.text } else { t.muted }),
        )
}

fn stats_footer(s: &AppState, t: &Theme, scope: StatsScope) -> El {
    let left = if scope == StatsScope::Paired {
        el()
    } else if s.set_deep.stats_confirm_reset {
        row()
            .gap(8.0)
            .center_y()
            .child(
                text("Set these counts back to zero? History and recordings stay.")
                    .font(font(12.0, 480.0))
                    .color(t.muted),
            )
            .child(
                danger_button(t, "stats-reset-confirm", "Reset", Some(&icons::TRASH)).on_press(
                    move |s: &mut AppState, tx: &mut rune::Tx| {
                        if let Some(b) = s.backend.clone() {
                            match scope {
                                StatsScope::Local => b.reset_usage(),
                                StatsScope::Host => b.reset_host_stats(),
                                StatsScope::Paired => {}
                            }
                        } else {
                            s.set_deep.stats_confirm_reset = false;
                            s.set_deep.usage = Some(UsageSummary::default());
                            s.stats.total_words = 0;
                            s.stats.today_words = 0;
                            s.stats.total_dictations = 0;
                            s.app_breakdown.clear();
                            s.toast(
                                "Stats reset. History and recordings were kept.",
                                crate::state::ToastTone::Info,
                                tx,
                            );
                        }
                    },
                ),
            )
            .child(
                pill_button(t, "stats-reset-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.set_deep.stats_confirm_reset = false),
            )
    } else {
        pill_button(
            t,
            "stats-reset-open",
            "Reset stats…",
            Some(&icons::TRASH),
            false,
        )
        .on_press(|s: &mut AppState| s.set_deep.stats_confirm_reset = true)
    };

    row()
        .w_full()
        .px(20.0)
        .py(12.0)
        .center_y()
        .justify_between()
        .fill(t.rail)
        .child(left)
        .child(
            pill_button(t, "stats-close-btn", "Close", Some(&icons::CHECK), true).on_press(
                |s: &mut AppState| {
                    s.stats_open = false;
                    s.set_deep.stats_confirm_reset = false;
                },
            ),
        )
}

fn local_stats_view(s: &AppState, t: &Theme, usage: &UsageSummary, span: StatsPeriod) -> El {
    let default_period = PeriodStats::default();
    let period = usage
        .periods
        .iter()
        .find(|p| p.key == span.key())
        .or_else(|| usage.periods.first())
        .unwrap_or(&default_period);

    let change = change_text(period.words, period.previous_words);
    let pace = period.average_wpm.round() as i64;
    let remaining_milestone = (usage.next_milestone - usage.words_all_time as i64).max(0);

    let mut hero = card(t).gap(12.0).child(
        col()
            .gap(4.0)
            .child(
                text(format!("DICTATED · {}", span.span_caption().to_uppercase()))
                    .font(font(11.0, 650.0))
                    .color(t.muted),
            )
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(10.0)
                    .child(
                        text(count_noun(period.words, "word", "words"))
                            .font(font(26.0, 720.0))
                            .color(t.text),
                    )
                    .child(if let Some(ch) = change {
                        let up = ch.contains("more");
                        badge(
                            ch,
                            if up { t.green_text } else { t.accent_soft },
                            if up { t.green_wash } else { t.tint },
                        )
                    } else {
                        el()
                    }),
            ),
    );

    hero = hero
        .child(gpu_bar_chart(
            t,
            &period.bars,
            span,
            t.accent,
            t.accent_soft,
        ))
        .child(divider(t))
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(kpi_tile(
                            t,
                            "Time saved",
                            hours_text(period.minutes_saved * 60.0),
                            "vs typing at 40 WPM".into(),
                            t.purple_text,
                        ))
                        .child(kpi_tile(
                            t,
                            "Speaking pace",
                            if pace > 0 {
                                format!("{pace} WPM")
                            } else {
                                "—".into()
                            },
                            if pace > 40 {
                                format!("{:.1}× typing speed", pace as f64 / 40.0)
                            } else {
                                "Dictate to measure".into()
                            },
                            t.green_text,
                        ))
                        .child(kpi_tile(
                            t,
                            "Dictations",
                            fmt_thousands(period.dictations as i64),
                            if period.dictations > 0 {
                                format!("{} words avg", period.words / period.dictations.max(1))
                            } else {
                                "None yet".into()
                            },
                            t.accent_soft,
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .child(kpi_tile(
                            t,
                            "Day streak",
                            count_noun(usage.day_streak, "day", "days"),
                            format!(
                                "Longest {}",
                                count_noun(usage.longest_streak, "day", "days")
                            ),
                            t.amber_text,
                        ))
                        .child(kpi_tile(
                            t,
                            "Cleaned up",
                            count_noun(period.words_cleaned_up, "word", "words"),
                            "edited by AI & rules".into(),
                            t.accent_soft,
                        ))
                        .child(kpi_tile(
                            t,
                            "Next milestone",
                            count_noun(usage.next_milestone.max(0) as u64, "word", "words"),
                            format!("{} to go", fmt_thousands(remaining_milestone)),
                            t.green_text,
                        )),
                ),
        );

    let mut out = col().w_full().gap(14.0).child(hero);

    // Features breakdown + mini sparklines
    let active_features: Vec<&FeatureStats> =
        period.features.iter().filter(|f| f.count > 0).collect();
    if !active_features.is_empty() {
        let mut fcard = card(t)
            .gap(10.0)
            .child(section_label(t, "Across RustyWhisper"));
        for feat in active_features {
            let (one, many) = match feat.key.as_str() {
                "meetings" => ("meeting", "meetings"),
                "files" => ("audio file", "audio files"),
                "walkthroughs" => ("walkthrough", "walkthroughs"),
                "commands" => ("voice command", "voice commands"),
                _ => ("item", "items"),
            };
            let mut details = Vec::new();
            if feat.seconds > 0.0 {
                details.push(format!("{} of audio", hours_text(feat.seconds)));
            }
            if feat.words > 0 {
                details.push(count_noun(feat.words, "word", "words"));
            }
            if feat.shots > 0 {
                details.push(count_noun(feat.shots, "screenshot", "screenshots"));
            }
            fcard = fcard.child(
                row()
                    .key(format!("feat-{}", feat.key))
                    .w_full()
                    .padding(10.0)
                    .radius(10.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .gap(12.0)
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(count_noun(feat.count, one, many))
                                    .font(font(13.0, 600.0))
                                    .color(t.text),
                            )
                            .child(
                                text(details.join(" · "))
                                    .font(font(11.5, 420.0))
                                    .color(t.muted),
                            ),
                    )
                    .child(gpu_trend_sparkline(t, &feat.trend, t.accent)),
            );
        }
        out = out.child(fcard);
    }

    // When you dictate: 7x24 GPU heatmap
    if period.words > 0 && !period.grid.is_empty() {
        out = out.child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "WHEN YOU DICTATE (DAY × HOUR)"))
                .child(gpu_week_grid(t, &period.grid, t.accent)),
        );
    }

    // Where you dictate: App usage breakdown bars
    let app_rows: Vec<(String, u64, String)> = if !period.top_apps.is_empty() {
        let total: u64 = period.top_apps.iter().map(|(_, w)| *w).sum::<u64>().max(1);
        period
            .top_apps
            .iter()
            .map(|(name, words)| {
                let pct = (*words as f64 / total as f64) * 100.0;
                (
                    name.clone(),
                    *words,
                    format!("{} ({:.0}%)", count_noun(*words, "word", "words"), pct),
                )
            })
            .collect()
    } else {
        s.app_breakdown
            .iter()
            .map(|a| {
                (
                    a.app_name.clone(),
                    a.words.max(0) as u64,
                    format!(
                        "{} words · {} dictations ({:.0}%)",
                        fmt_thousands(a.words),
                        a.dictations,
                        a.percentage
                    ),
                )
            })
            .collect()
    };

    let mut apps_card = card(t)
        .gap(10.0)
        .child(section_label(t, "Where you dictate (top apps)"));
    if app_rows.is_empty() {
        apps_card = apps_card.child(empty_state(
            t,
            &icons::CHART_COLUMN,
            "No app breakdown yet",
            "Dictate into your favorite apps and RustyWhisper will track words per app locally.",
        ));
    } else {
        apps_card = apps_card.child(gpu_share_rows(t, "local-app", &app_rows));
    }
    out = out.child(apps_card);

    // YearMap 53-week GPU activity contribution heatmap
    if !usage.activity.is_empty() && usage.words_all_time > 0 {
        out = out.child(
            card(t)
                .gap(10.0)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .child(section_label(t, "The last year (53-week activity)"))
                        .child(
                            text(format!(
                                "{} total",
                                count_noun(usage.words_all_time, "word", "words")
                            ))
                            .font(font(11.5, 500.0))
                            .color(t.muted),
                        ),
                )
                .child(gpu_year_map(t, &usage.activity, t.green)),
        );
    }

    out
}

fn host_stats_view(t: &Theme, summary: &HostStatsSummary, span: StatsPeriod) -> El {
    if summary.requests_all_time == 0 {
        return empty_state(
            t,
            &icons::SERVER,
            "Nothing served yet",
            "Counting starts when a paired computer sends its first transcription or AI request.",
        );
    }
    let default_period = HostPeriodStats::default();
    let period = summary
        .periods
        .iter()
        .find(|p| p.key == span.key())
        .or_else(|| summary.periods.first())
        .unwrap_or(&default_period);

    let speech = period.bars_unit == "words";
    let change = if speech {
        change_text(period.words, period.previous_words)
    } else {
        change_text(period.requests, period.previous_requests)
    };
    let speed = if period.decode_host_seconds > 0.0 {
        period.decode_audio_seconds / period.decode_host_seconds
    } else {
        0.0
    };

    let hero = card(t)
        .gap(12.0)
        .child(
            col()
                .gap(4.0)
                .child(
                    text(format!(
                        "{} · {}",
                        if speech { "Transcribed" } else { "Answered" },
                        span.span_caption().to_uppercase()
                    ))
                    .font(font(11.0, 650.0))
                    .color(t.muted),
                )
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(10.0)
                        .child(
                            text(if speech {
                                count_noun(period.words, "word", "words")
                            } else {
                                count_noun(period.requests, "request", "requests")
                            })
                            .font(font(26.0, 720.0))
                            .color(t.text),
                        )
                        .child(if let Some(ch) = change {
                            badge(ch, t.accent_soft, t.tint)
                        } else {
                            el()
                        }),
                ),
        )
        .child(gpu_bar_chart(
            t,
            &period.bars,
            span,
            t.purple,
            t.purple_text,
        ))
        .child(divider(t))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .child(kpi_tile(
                    t,
                    "Requests",
                    fmt_thousands(period.requests as i64),
                    if period.failed_requests > 0 {
                        format!("{} failed", period.failed_requests)
                    } else {
                        "None failed".into()
                    },
                    t.accent_soft,
                ))
                .child(kpi_tile(
                    t,
                    "Audio transcribed",
                    hours_text(period.decode_audio_seconds),
                    count_noun(period.transcriptions, "transcription", "transcriptions"),
                    t.green_text,
                ))
                .child(kpi_tile(
                    t,
                    "Decode speed",
                    if speed > 0.0 {
                        format!("{speed:.1}× RT")
                    } else {
                        "—".into()
                    },
                    if period.decode_count > 0 {
                        format!(
                            "{:.1}s avg",
                            period.decode_host_seconds / period.decode_count as f64
                        )
                    } else {
                        "No audio in span".into()
                    },
                    t.purple_text,
                ))
                .child(kpi_tile(
                    t,
                    "AI requests",
                    fmt_thousands(period.ai_requests as i64),
                    count_noun(summary.client_count, "computer", "computers"),
                    t.amber_text,
                )),
        );

    let mut out = col().w_full().gap(14.0).child(hero);

    let active_services: Vec<_> = period
        .services
        .iter()
        .filter(|sv| sv.count + sv.failed > 0)
        .collect();
    if !active_services.is_empty() {
        let mut scard = card(t).gap(8.0).child(section_label(t, "By service"));
        for sv in active_services {
            let label = host_service_label(&sv.key);
            let mut sub = vec![count_noun(sv.count, "request", "requests")];
            if sv.audio_seconds > 0.0 {
                sub.push(format!("{} audio", hours_text(sv.audio_seconds)));
            }
            if sv.failed > 0 {
                sub.push(format!("{} failed", sv.failed));
            }
            scard = scard.child(
                row()
                    .key(format!("hsv-{}", sv.key))
                    .w_full()
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .center_y()
                    .justify_between()
                    .child(
                        col()
                            .gap(2.0)
                            .child(text(label).font(font(13.0, 600.0)).color(t.text))
                            .child(text(sub.join(" · ")).font(font(11.5, 420.0)).color(t.muted)),
                    )
                    .child(gpu_trend_sparkline(t, &sv.trend, t.purple)),
            );
        }
        out = out.child(scard);
    }

    if !period.top_clients.is_empty() {
        let client_rows: Vec<(String, u64, String)> = period
            .top_clients
            .iter()
            .map(|c| {
                let val = if period.words > 0 {
                    c.words
                } else {
                    c.requests
                };
                let mut detail = Vec::new();
                if c.words > 0 {
                    detail.push(count_noun(c.words, "word", "words"));
                }
                detail.push(count_noun(c.requests, "request", "requests"));
                (c.name.clone(), val, detail.join(" · "))
            })
            .collect();
        out = out.child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "By computer"))
                .child(gpu_share_rows(t, "host-client", &client_rows)),
        );
    }

    if !period.grid.is_empty() {
        out = out.child(
            card(t)
                .gap(10.0)
                .child(section_label(t, "When it was busy"))
                .child(gpu_week_grid(t, &period.grid, t.purple)),
        );
    }

    out
}

fn kpi_tile(t: &Theme, label: &str, value: String, note: String, accent: Color) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(3.0)
        .radius(11.0)
        .fill(t.field)
        .border(1.0, t.border)
        .child(
            text(label.to_string())
                .font(font(11.0, 560.0))
                .color(t.muted),
        )
        .child(text(value).font(font(17.0, 700.0)).color(accent).truncate())
        .child(text(note).font(font(11.0, 420.0)).color(t.faint).truncate())
}

/// GPU-rendered vertical bar chart (`rune::canvas_with` + `rune::Shape`).
fn gpu_bar_chart(
    t: &Theme,
    bars: &[(NaiveDate, u64)],
    span: StatsPeriod,
    bar_color: Color,
    latest_color: Color,
) -> El {
    if bars.is_empty() {
        return el().h(120.0).w_full().center().child(
            text("No activity recorded in this span yet.")
                .font(font(12.0, 440.0))
                .color(t.faint),
        );
    }

    let values: Vec<u64> = bars.iter().map(|(_, v)| *v).collect();
    let max_val = values.iter().copied().max().unwrap_or(1).max(1);
    let guide_color = t.border.alpha(0.55);
    let zero_color = t.border_strong.alpha(0.7);
    let n = values.len();

    let chart_canvas = canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        let pad_top = 8.0_f32;
        let pad_bot = 6.0_f32;
        let usable_h = (ch - pad_top - pad_bot).max(10.0);

        // Subtle horizontal guide lines
        for step in 0..=3 {
            let y = pad_top + usable_h * (step as f32 / 3.0);
            sh = sh.line([0.0, y], [cw, y], 1.0, LineCap::Round, guide_color);
        }

        let gap = if n > 14 { 3.0 } else { 10.0 };
        let bar_w = ((cw - gap * (n.saturating_sub(1) as f32)) / n.max(1) as f32).max(2.0);
        let rad = (bar_w * 0.35).min(6.0);

        for (idx, &val) in values.iter().enumerate() {
            let x = idx as f32 * (bar_w + gap);
            let is_last = idx + 1 == n;
            if val == 0 {
                let y = pad_top + usable_h - 2.0;
                sh = sh.rounded_rect([x, y, bar_w, 2.5], 1.0, zero_color);
            } else {
                let frac = (val as f32 / max_val as f32).clamp(0.05, 1.0);
                let bh = (usable_h * frac).max(4.0);
                let y = pad_top + usable_h - bh;
                let fill = if is_last { latest_color } else { bar_color };
                sh = sh.rounded_rect([x, y, bar_w, bh], rad, fill);
            }
        }
        sh
    })
    .w_full()
    .h(128.0)
    .a11y_hidden();

    let every = if n > 12 { 6 } else { 1 };
    let mut labels_row = row().w_full().gap(if n > 14 { 3.0 } else { 10.0 });
    for (idx, (day, _)) in bars.iter().enumerate() {
        let show = (n - 1 - idx).is_multiple_of(every);
        let lbl = if show {
            bar_label(*day, span)
        } else {
            String::new()
        };
        labels_row = labels_row.child(
            el().key(format!("blbl-{idx}"))
                .grow(1.0)
                .min_w(0.0)
                .center()
                .child(
                    text(lbl)
                        .font(font(10.5, if idx + 1 == n { 620.0 } else { 440.0 }))
                        .color(if idx + 1 == n { t.text } else { t.faint })
                        .truncate(),
                ),
        );
    }

    col()
        .w_full()
        .gap(5.0)
        .child(chart_canvas)
        .child(labels_row)
}

/// GPU-rendered mini trend sparkline for feature & service rows.
fn gpu_trend_sparkline(t: &Theme, values: &[u64], color: Color) -> El {
    let bucket = values.len().div_ceil(12).max(1);
    let mut shown = Vec::new();
    let mut end = values.len();
    while end > 0 {
        let start = end.saturating_sub(bucket);
        let sum: u64 = values[start..end].iter().sum();
        shown.push(sum);
        end = start;
    }
    shown.reverse();
    let max_v = shown.iter().copied().max().unwrap_or(1).max(1);
    let base = t.border_strong.alpha(0.6);

    canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        let n = shown.len().max(1);
        let gap = 2.0_f32;
        let bw = ((cw - gap * (n.saturating_sub(1) as f32)) / n as f32).max(2.0);
        for (i, &v) in shown.iter().enumerate() {
            let x = i as f32 * (bw + gap);
            let h = if v == 0 {
                2.5
            } else {
                ((v as f32 / max_v as f32) * ch).clamp(3.0, ch)
            };
            let c = if v == 0 { base } else { color };
            sh = sh.rounded_rect([x, ch - h, bw, h], 1.5, c);
        }
        sh
    })
    .size(84.0, 28.0)
    .a11y_hidden()
}

/// GPU-rendered 7×24 Mon–Sun hour-of-day activity heatmap.
fn gpu_week_grid(t: &Theme, grid: &[Vec<u64>], base_color: Color) -> El {
    let rows_data: Vec<Vec<u64>> = grid.to_vec();
    let top = rows_data
        .iter()
        .flat_map(|r| r.iter())
        .copied()
        .max()
        .unwrap_or(0);
    let empty_cell = t.field;
    let border_cell = t.border.alpha(0.45);

    let mut day_labels = col().w(34.0).gap(4.0);
    for wd in WEEKDAYS {
        day_labels = day_labels.child(
            el().key(format!("wg-day-{wd}"))
                .h(14.0)
                .center_y()
                .child(text(wd).font(font(10.5, 520.0)).color(t.muted)),
        );
    }

    let heat_canvas = canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        let cols = 24usize;
        let rows = 7usize;
        let gap_x = 3.0_f32;
        let gap_y = 4.0_f32;
        let cell_w = ((cw - gap_x * (cols - 1) as f32) / cols as f32).max(2.0);
        let cell_h = ((ch - gap_y * (rows - 1) as f32) / rows as f32).max(2.0);
        let rad = (cell_h * 0.28).min(3.5);

        for (r, hours) in rows_data.iter().take(rows).enumerate() {
            let y = r as f32 * (cell_h + gap_y);
            for c in 0..cols {
                let x = c as f32 * (cell_w + gap_x);
                let val = hours.get(c).copied().unwrap_or(0);
                let fill = shade_color(val, top, base_color, empty_cell, border_cell);
                sh = sh.rounded_rect([x, y, cell_w, cell_h], rad, fill);
            }
        }
        sh
    })
    .grow(1.0)
    .min_w(0.0)
    .h(122.0)
    .a11y_hidden();

    let mut hour_ticks = row().w_full().pl(38.0);
    for label in ["0:00", "6:00", "12:00", "18:00"] {
        hour_ticks = hour_ticks.child(
            el().key(format!("wg-hr-{label}"))
                .grow(1.0)
                .child(text(label).font(font(10.0, 460.0)).color(t.faint)),
        );
    }

    col()
        .w_full()
        .gap(5.0)
        .child(row().w_full().gap(4.0).child(day_labels).child(heat_canvas))
        .child(hour_ticks)
}

/// GPU-rendered 53-week × 7-day YearMap contribution heatmap.
fn gpu_year_map(t: &Theme, days: &[(NaiveDate, u64)], base_color: Color) -> El {
    let lead = days
        .first()
        .map(|(d, _)| d.weekday().num_days_from_monday() as usize)
        .unwrap_or(0);
    let vals: Vec<u64> = days.iter().map(|(_, v)| *v).collect();
    let top = vals.iter().copied().max().unwrap_or(0);
    let empty_cell = t.field;
    let border_cell = t.border.alpha(0.45);
    let total_slots = lead + vals.len();
    let weeks = total_slots.div_ceil(7).max(1);

    canvas_with(move |[cw, ch], _| {
        let mut sh = Shape::new();
        let gap = 2.0_f32;
        let cell_w = ((cw - gap * (weeks.saturating_sub(1) as f32)) / weeks as f32).max(2.0);
        let cell_h = ((ch - gap * 6.0) / 7.0).max(2.0);
        let rad = (cell_w.min(cell_h) * 0.25).min(2.5);

        for (i, &v) in vals.iter().enumerate() {
            let slot = lead + i;
            let wk = slot / 7;
            let dow = slot % 7;
            let x = wk as f32 * (cell_w + gap);
            let y = dow as f32 * (cell_h + gap);
            let fill = shade_color(v, top, base_color, empty_cell, border_cell);
            sh = sh.rounded_rect([x, y, cell_w, cell_h], rad, fill);
        }
        sh
    })
    .w_full()
    .h(84.0)
    .a11y_hidden()
}

/// GPU-rendered proportional horizontal share bars for top apps or paired computers.
fn gpu_share_rows(t: &Theme, key_prefix: &'static str, rows_in: &[(String, u64, String)]) -> El {
    let top = rows_in.iter().map(|(_, v, _)| *v).max().unwrap_or(1).max(1);
    let track = t.field;
    let mut list = col().w_full().gap(10.0);
    for (i, (name, val, detail)) in rows_in.iter().enumerate() {
        let frac = (*val as f32 / top as f32).clamp(0.03, 1.0);
        let tone = match i % 4 {
            0 => t.accent,
            1 => t.green,
            2 => t.purple,
            _ => t.amber,
        };
        list = list.child(
            col()
                .key(format!("{key_prefix}-{i}-{name}"))
                .w_full()
                .gap(4.0)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(text(name.clone()).font(font(13.0, 560.0)).color(t.text))
                        .child(text(detail.clone()).font(font(12.0, 440.0)).color(t.muted)),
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
    list
}

fn shade_color(val: u64, top: u64, base: Color, empty: Color, border: Color) -> Color {
    if val == 0 || top == 0 {
        return empty.mix(border, 0.35);
    }
    let ratio = val as f32 / top as f32;
    let alpha = if ratio <= 0.25 {
        0.30
    } else if ratio <= 0.50 {
        0.52
    } else if ratio <= 0.75 {
        0.76
    } else {
        1.0
    };
    base.alpha(alpha)
}

fn bar_label(day: NaiveDate, span: StatsPeriod) -> String {
    match span {
        StatsPeriod::Week => day.format("%a").to_string(),
        StatsPeriod::Month => day.format("%b %d").to_string(),
        StatsPeriod::All => day.format("%b").to_string(),
    }
}

fn change_text(now: u64, before: Option<u64>) -> Option<String> {
    let prev = before.filter(|&b| b > 0)?;
    let pct = (((now as f64 - prev as f64) / prev as f64) * 100.0).round() as i64;
    if pct == 0 {
        Some("Same as before".to_string())
    } else {
        Some(format!(
            "{}% {} than before",
            pct.abs(),
            if pct > 0 { "more" } else { "less" }
        ))
    }
}

fn hours_text(seconds: f64) -> String {
    let minutes = (seconds / 60.0).round() as i64;
    if seconds > 0.0 && minutes == 0 {
        return format!("{} s", seconds.round() as i64);
    }
    if minutes < 60 {
        return format!("{} min", minutes.max(0));
    }
    let hrs = minutes / 60;
    let rem = minutes % 60;
    if rem == 0 {
        format!("{hrs} h")
    } else {
        format!("{hrs} h {rem} min")
    }
}

fn count_noun(value: u64, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        fmt_thousands(value as i64),
        if value == 1 { one } else { many }
    )
}

fn host_service_label(key: &str) -> &str {
    match key {
        "transcribe" => "Transcription",
        "text_cleanup" => "Text cleanup",
        "fast_judge" => "Fast judgments",
        "file_decode" => "Audio files",
        "meeting_ai" => "Meeting notes",
        "meeting" => "Meetings",
        "walkthrough" => "Walkthrough write-ups",
        "agent_ask" => "Coding-agent answers",
        "record_stored" => "Records stored",
        other => other,
    }
}

/// Build an immediate fallback `UsageSummary` from `AppState::stats`, `app_breakdown`, and
/// `history` (or realistic demo data in `--demo`/`--snap` mode) before `get_usage` arrives.
fn synthesize_fallback_usage(s: &AppState) -> UsageSummary {
    let today = Local::now().date_naive();
    let total_words = s.stats.total_words.max(0) as u64;
    let today_words = s.stats.today_words.max(0) as u64;
    let dictations = s.stats.total_dictations.max(0) as u64;
    let wpm = if s.stats.average_wpm > 0.0 {
        s.stats.average_wpm
    } else {
        138.0
    };
    let mins_saved = s.stats.time_saved_minutes.max(0) as f64;
    let streak = s.stats.streak_days.max(0) as u64;

    let week_weights = [0.11_f64, 0.16, 0.09, 0.21, 0.18, 0.10, 0.15];
    let week_total = if total_words > 0 {
        total_words
    } else if s.demo_mode {
        4820
    } else {
        0
    };
    let week_bars: Vec<(NaiveDate, u64)> = (0..7)
        .map(|i| {
            let back = 6 - i;
            let d = today - Days::new(back as u64);
            let v = if back == 0 && today_words > 0 {
                today_words
            } else {
                (week_total as f64 * week_weights[i]).round() as u64
            };
            (d, v)
        })
        .collect();

    let month_bars: Vec<(NaiveDate, u64)> = (0..30)
        .map(|i| {
            let back = 29 - i;
            let d = today - Days::new(back as u64);
            let v = if week_total > 0 {
                ((week_total / 30).max(1) as f64 * (0.4 + ((i * 7) % 11) as f64 / 8.0)).round()
                    as u64
            } else {
                0
            };
            (d, v)
        })
        .collect();

    let mut grid = vec![vec![0_u64; 24]; 7];
    if week_total > 0 {
        for (d_idx, day_row) in grid.iter_mut().enumerate() {
            for h in [9usize, 10, 11, 14, 15, 16, 17] {
                day_row[h] = ((week_total / 42).max(10)) * (((d_idx + h) % 4 + 1) as u64);
            }
        }
    }

    let top_apps: Vec<(String, u64)> = if !s.app_breakdown.is_empty() {
        s.app_breakdown
            .iter()
            .map(|a| (a.app_name.clone(), a.words.max(0) as u64))
            .collect()
    } else if s.demo_mode {
        vec![
            ("VS Code".into(), 1940),
            ("Slack".into(), 1260),
            ("Linear".into(), 880),
            ("Arc Browser".into(), 740),
        ]
    } else {
        Vec::new()
    };

    let features = vec![
        FeatureStats {
            key: "meetings".into(),
            count: s.meetings.len() as u64,
            seconds: s
                .meetings
                .iter()
                .map(|m| m.duration_sec.max(0) as f64)
                .sum(),
            words: s.meetings.iter().map(|m| m.word_count.max(0) as u64).sum(),
            shots: 0,
            trend: vec![0, 1, 0, 1, 2, 0, 1],
            top: Vec::new(),
        },
        FeatureStats {
            key: "walkthroughs".into(),
            count: s.walkthroughs.len() as u64,
            seconds: s.walkthroughs.iter().map(|w| w.duration_sec as f64).sum(),
            words: 0,
            shots: s.walkthroughs.iter().map(|w| w.shot_count as u64).sum(),
            trend: vec![1, 0, 1, 0, 1, 0, 1],
            top: Vec::new(),
        },
    ];

    let make_period = |key: &str, days: Option<u64>, bars: Vec<(NaiveDate, u64)>| PeriodStats {
        key: key.to_string(),
        days,
        words: week_total,
        previous_words: days.map(|_| (week_total as f64 * 0.86).round() as u64),
        dictations: if dictations > 0 {
            dictations
        } else if s.demo_mode {
            42
        } else {
            0
        },
        rewrites: 0,
        categories: Vec::new(),
        cleanup_levels: Vec::new(),
        average_wpm: wpm,
        minutes_saved: if mins_saved > 0.0 {
            mins_saved
        } else if s.demo_mode {
            86.0
        } else {
            0.0
        },
        words_cleaned_up: (week_total as f64 * 0.14).round() as u64,
        top_apps: top_apps.clone(),
        bars,
        grid: grid.clone(),
        languages: vec![("en".into(), week_total)],
        features: features.clone(),
    };

    let activity: Vec<(NaiveDate, u64)> = (0..371)
        .map(|i| {
            let d = today - Days::new(370 - i);
            let v = if week_total > 0 && i > 280 && (i * 13 + 3) % 5 != 0 {
                ((i * 37) % 450) + 40
            } else {
                0
            };
            (d, v)
        })
        .collect();

    let next_milestone = if week_total < 1000 {
        1000
    } else if week_total < 10_000 {
        10_000
    } else {
        ((week_total / 10_000) + 1) * 10_000
    } as i64;

    UsageSummary {
        words_all_time: week_total,
        entries: dictations,
        day_streak: if streak > 0 {
            streak
        } else if s.demo_mode {
            6
        } else {
            0
        },
        longest_streak: streak.max(if s.demo_mode { 11 } else { 0 }),
        dictated_today: today_words > 0 || s.demo_mode,
        first_day: Some(today - Days::new(30)),
        next_milestone,
        activity,
        periods: vec![
            make_period("week", Some(7), week_bars.clone()),
            make_period("month", Some(30), month_bars),
            make_period("all", None, week_bars),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_and_hours_formatters_match_stats_charts() {
        assert_eq!(
            change_text(120, Some(100)).as_deref(),
            Some("20% more than before")
        );
        assert_eq!(
            change_text(80, Some(100)).as_deref(),
            Some("20% less than before")
        );
        assert_eq!(
            change_text(100, Some(100)).as_deref(),
            Some("Same as before")
        );
        assert_eq!(change_text(50, Some(0)), None);
        assert_eq!(change_text(50, None), None);

        assert_eq!(hours_text(25.0), "25 s");
        assert_eq!(hours_text(900.0), "15 min");
        assert_eq!(hours_text(5400.0), "1 h 30 min");
        assert_eq!(hours_text(7200.0), "2 h");
    }

    #[test]
    fn demo_fallback_usage_populates_three_periods_and_year_activity() {
        let state = AppState::new_with_backend(None, true);
        let usage = synthesize_fallback_usage(&state);
        assert_eq!(usage.periods.len(), 3);
        assert_eq!(usage.periods[0].bars.len(), 7);
        assert_eq!(usage.periods[1].bars.len(), 30);
        assert_eq!(usage.activity.len(), 371);
        assert!(!usage.periods[0].top_apps.is_empty());
    }
}
