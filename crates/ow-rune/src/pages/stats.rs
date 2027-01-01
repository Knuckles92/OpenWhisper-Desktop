//! The Stats window: a rail that picks whose numbers to show and jumps to a section, and the
//! report itself. This computer's counts, a paired host's and this computer's hosting all fill
//! the same [`Report`], so they draw the same way.

use crate::icons;
use crate::state::AppState;
use crate::state_settings::{StatsPeriod, StatsScope};
use crate::theme::{Theme, font};
use crate::widgets::{
    danger_button, empty_state, fmt_thousands, pill_button, scroll_area, segment, window_dialog,
};
use chrono::{Datelike as _, Days, Local, NaiveDate};
use ow_db::host_stats::{HostPeriodStats, HostServiceStats, HostStatsSummary};
use ow_db::usage::{FeatureStats, PeriodStats, UsageSummary};
use rune::{Color, El, Icon, Shape, Tx, canvas_with, col, el, icon, row, text};

/// Below this width the rail goes and the report's sections stack.
const WIDE: f32 = 810.0;

/// How strongly a cell of the hour and activity maps is colored, from least to most.
const LEVELS: [f32; 4] = [0.30, 0.52, 0.76, 1.0];

/// What the window shows for one source and one span.
struct Report {
    caption: String,
    value: String,
    /// Against the span before; `true` when it went up.
    trend: Option<(String, Option<bool>)>,
    milestone: (String, String, f32),
    cards: [(&'static Icon, &'static str, String, String); 4],
    chart_title: String,
    bars: Vec<(String, u64)>,
    average: String,
    best: String,
    features_title: &'static str,
    features: Vec<Feature>,
    apps_title: &'static str,
    apps_empty: &'static str,
    /// Name, amount and percent of the span.
    apps: Vec<(String, u64, u64)>,
    clients: Vec<(String, String)>,
    rhythm_title: &'static str,
    rhythm: String,
    grid: Vec<Vec<u64>>,
    breakdown_title: &'static str,
    breakdown_note: String,
    breakdown: Vec<(&'static str, Vec<(String, u64)>)>,
    activity_title: &'static str,
    activity: Vec<(NaiveDate, u64)>,
}

struct Feature {
    mark: &'static Icon,
    name: &'static str,
    detail: String,
    trend: Vec<u64>,
}

pub(crate) fn close(s: &mut AppState, _: &mut Tx) {
    s.stats_open = false;
    s.set_deep.stats_confirm_reset = false;
}

#[must_use]
pub fn modal(s: &AppState, t: &Theme, [w, h]: [f32; 2]) -> El {
    let size = ((w - 24.0).min(1020.0), (h - 24.0).min(830.0));
    let wide = size.0 >= WIDE;
    let scope = s.set_deep.stats_scope;
    let span = s.set_deep.stats_period;
    let report = match scope {
        StatsScope::Local => Some(match &s.set_deep.usage {
            Some(usage) => local_report(usage, span),
            None => local_report(&synthesize_fallback_usage(s), span),
        }),
        StatsScope::Host => s
            .rem_deep
            .host_stats
            .as_ref()
            .map(|h| &h.summary)
            .or(s.set_deep.host_stats.as_ref())
            .filter(|h| h.requests_all_time > 0)
            .map(|h| host_report(h, span, "Served as host")),
        StatsScope::Paired => s
            .rem_deep
            .paired_host_stats
            .as_ref()
            .or(s.set_deep.paired_host_stats.as_ref())
            .filter(|h| h.requests_all_time > 0)
            .map(|h| host_report(h, span, "Served by host")),
    };

    let mut periods = segments(t).w(292.0);
    for p in [StatsPeriod::Week, StatsPeriod::Month, StatsPeriod::All] {
        periods = periods.child(
            segment(t, format!("stats-span-{}", p.key()), p.label(), span == p)
                .h(26.0)
                .on_press(move |s: &mut AppState| s.set_deep.stats_period = p),
        );
    }
    let mut body = col().w_full().px(18.0).pt(4.0).pb(16.0).gap(14.0);
    if let Some(err) = &s.set_deep.stats_error {
        body = body.child(
            text(err.clone())
                .font(font(12.5, 500.0))
                .color(t.red_text)
                .wrap()
                .w_full()
                .padding(12.0)
                .radius(10.0)
                .fill(t.red_wash),
        );
    }
    body = match &report {
        Some(report) => body.children(sections(t, report, wide, scope)),
        None => body.child(nothing_yet(t, scope)),
    };
    let page = col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(
            row()
                .w_full()
                .px(18.0)
                .pt(12.0)
                .pb(10.0)
                .center_y()
                .child(
                    text("Stats")
                        .font(font(24.0, 700.0).lh(30.0))
                        .color(t.text)
                        .grow(1.0),
                )
                .child(periods),
        )
        .children((!wide).then(|| row().w_full().px(18.0).pb(8.0).child(sources(s, t, false))))
        .child(scroll_area("stats-scroll", body));

    window_dialog(
        t,
        "stats-modal",
        "Stats",
        size,
        close,
        col()
            .w_full()
            .h_full()
            .child(
                row()
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .children(wide.then(|| rail(s, t, report.as_ref())))
                    .child(page),
            )
            .child(footer(s, t, scope)),
    )
}

/// The frame around a row or column of [`segment`]s.
fn segments(t: &Theme) -> El {
    row()
        .padding(2.0)
        .gap(2.0)
        .radius(10.0)
        .border(1.0, t.border)
        .fill(t.bg)
}

fn sources(s: &AppState, t: &Theme, stacked: bool) -> El {
    let mut list = if stacked { col() } else { row() };
    list = list
        .w_full()
        .padding(2.0)
        .gap(2.0)
        .radius(10.0)
        .border(1.0, t.border)
        .fill(t.bg);
    for (key, words, scope) in [
        ("stats-sc-local", "This computer", StatsScope::Local),
        ("stats-sc-paired", "Connected host", StatsScope::Paired),
        ("stats-sc-host", "Hosting", StatsScope::Host),
    ] {
        if scope == StatsScope::Paired && s.settings.remote_paired_host.is_none() && !s.demo_mode {
            continue;
        }
        list = list.child(
            segment(t, key, words, s.set_deep.stats_scope == scope)
                .h(if stacked { 28.0 } else { 26.0 })
                .on_press(move |s: &mut AppState| load(s, scope)),
        );
    }
    list
}

pub(crate) fn load(s: &mut AppState, scope: StatsScope) {
    s.set_deep.stats_scope = scope;
    s.set_deep.stats_confirm_reset = false;
    s.set_deep.stats_error = None;
    if let Some(b) = s.backend.clone() {
        s.set_deep.stats_loading = true;
        match scope {
            StatsScope::Local => {
                b.refresh_stats();
                b.get_usage();
            }
            StatsScope::Host => b.get_host_stats(),
            StatsScope::Paired => b.get_paired_host_stats(),
        }
    }
}

fn rail(s: &AppState, t: &Theme, report: Option<&Report>) -> El {
    let mut nav = col().w_full().gap(5.0);
    let places: [(&str, &str, &'static Icon, bool); 7] = [
        ("overview", "Overview", &icons::CHART_COLUMN, true),
        (
            "apps",
            if s.set_deep.stats_scope == StatsScope::Local {
                "Top apps"
            } else {
                "Computers"
            },
            &icons::LAYOUT_GRID,
            true,
        ),
        (
            "features",
            "Features",
            &icons::STACK,
            report.is_some_and(|r| !r.features.is_empty()),
        ),
        (
            "clients",
            "Performance",
            &icons::CPU,
            report.is_some_and(|r| !r.clients.is_empty()),
        ),
        ("rhythm", "By hour", &icons::CLOCK, true),
        (
            "breakdown",
            "Breakdown",
            &icons::SLIDERS_HORIZONTAL,
            report.is_some_and(|r| !r.breakdown.is_empty()),
        ),
        ("activity", "Activity", &icons::NOTEBOOK, true),
    ];
    for (key, words, mark, shown) in places {
        if report.is_none() || !shown {
            continue;
        }
        let first = key == "overview";
        nav = nav.child(
            row()
                .key(format!("stats-nav-{key}"))
                .role("button")
                .label(words)
                .focusable(true)
                .w_full()
                .h(36.0)
                .px(12.0)
                .gap(6.0)
                .center_y()
                .radius(8.0)
                .fill(if first {
                    t.accent.alpha(0.14)
                } else {
                    Color::TRANSPARENT
                })
                .hover_fill(t.hover)
                .focus_ring(1.5, -1.0, t.focus_ring_color())
                .on_press(move |_: &mut AppState, tx: &mut Tx| {
                    tx.focus_and_reveal(format!("stats-{key}"), false);
                })
                .child(icon(mark, 14.0).color(icons::tint(t, mark, t.muted)))
                .child(
                    text(words)
                        .font(font(13.0, 600.0).lh(17.0))
                        .color(if first { t.accent_soft } else { t.body })
                        .a11y_hidden(),
                ),
        );
    }
    col()
        .w(172.0)
        .h_full()
        .px(12.0)
        .pt(14.0)
        .pb(8.0)
        .gap(12.0)
        .fill(t.surface)
        .child(sources(s, t, true))
        .child(nav)
}

fn nothing_yet(t: &Theme, scope: StatsScope) -> El {
    match scope {
        StatsScope::Local => empty_state(
            t,
            &icons::MIC,
            "Nothing to count yet",
            "Dictate something, record a meeting or transcribe a file, and it shows up here.",
        ),
        StatsScope::Host => empty_state(
            t,
            &icons::SERVER,
            "No host activity counted yet",
            "Hosting counts requests this computer handles for paired devices. Choose Connected host to see work handled by your remote host.",
        ),
        StatsScope::Paired => empty_state(
            t,
            &icons::SERVER,
            "No requests yet",
            "Requests from all paired computers will appear here.",
        ),
    }
}

fn footer(s: &AppState, t: &Theme, scope: StatsScope) -> El {
    let left = if scope == StatsScope::Paired {
        pill_button(
            t,
            "stats-refresh",
            if s.set_deep.stats_loading {
                "Loading…"
            } else {
                "Refresh"
            },
            None,
            false,
        )
        .on_press(|s: &mut AppState| load(s, StatsScope::Paired))
    } else if s.set_deep.stats_confirm_reset {
        row()
            .gap(8.0)
            .center_y()
            .child(
                text(if scope == StatsScope::Host {
                    "Every host count starts over. Your own stats, history and stored client records stay."
                } else {
                    "Every count here starts over. History and your meetings stay."
                })
                .font(font(12.0, 480.0))
                .color(t.muted),
            )
            .child(
                danger_button(t, "stats-reset-confirm", "Reset", None)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| reset(s, scope, tx)),
            )
            .child(
                pill_button(t, "stats-reset-cancel", "Cancel", None, false)
                    .on_press(|s: &mut AppState| s.set_deep.stats_confirm_reset = false),
            )
    } else {
        pill_button(
            t,
            "stats-reset-open",
            if scope == StatsScope::Host {
                "Reset host stats…"
            } else {
                "Reset stats…"
            },
            None,
            false,
        )
        .on_press(|s: &mut AppState| s.set_deep.stats_confirm_reset = true)
    };
    row()
        .w_full()
        .px(24.0)
        .pt(10.0)
        .pb(16.0)
        .center_y()
        .justify_between()
        .child(left)
        .child(pill_button(t, "stats-close-btn", "Close", None, true).on_press(close))
}

fn reset(s: &mut AppState, scope: StatsScope, tx: &mut Tx) {
    if let Some(b) = s.backend.clone() {
        match scope {
            StatsScope::Local => b.reset_usage(),
            StatsScope::Host => b.reset_host_stats(),
            StatsScope::Paired => {}
        }
        return;
    }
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

// ---------------------------------------------------------------------------
// What each source reports
// ---------------------------------------------------------------------------

fn local_report(usage: &UsageSummary, span: StatsPeriod) -> Report {
    let nothing = PeriodStats::default();
    let period = usage
        .periods
        .iter()
        .find(|p| p.key == span.key())
        .unwrap_or(&nothing);
    let ever = usage.periods.iter().find(|p| p.key == "all");
    let used =
        |key: &str| ever.is_none_or(|all| all.features.iter().any(|f| f.key == key && f.count > 0));
    let later = "Shows after a longer dictation".to_owned();
    let faster = period.average_wpm / 40.0;
    let share: u64 = period.words.max(1);
    let (chart_title, average, best) =
        chart_words("Words", &period.bars, span, "words", "No words yet");
    Report {
        caption: format!("Dictated · {}", span.span_caption()),
        value: count_noun(period.words, "word", "words"),
        trend: trend(period.words, period.previous_words, span, usage.first_day),
        milestone: milestone(
            "Next milestone",
            usage.words_all_time,
            usage.next_milestone.max(0) as u64,
            "words",
        ),
        cards: [
            (
                &icons::ZAP,
                "Time saved",
                if period.minutes_saved > 0.0 {
                    hours_text(period.minutes_saved * 60.0)
                } else {
                    "—".into()
                },
                if period.minutes_saved > 0.0 {
                    "vs typing at 40 wpm".into()
                } else {
                    later.clone()
                },
            ),
            (
                &icons::MIC,
                "Speaking pace",
                if period.average_wpm > 0.0 {
                    format!("{:.0} wpm", period.average_wpm)
                } else {
                    "—".into()
                },
                if faster >= 1.1 {
                    format!("{faster:.1}× faster than typing")
                } else if period.average_wpm > 0.0 {
                    "Your speaking pace".into()
                } else {
                    later
                },
            ),
            (
                &icons::STACK,
                "Dictations",
                fmt_thousands(period.dictations as i64),
                match period.dictations {
                    0 => "None in this span".into(),
                    n => format!("{} words each", (period.words + n / 2) / n),
                },
            ),
            (
                &icons::CHART_COLUMN,
                "Day streak",
                count_noun(usage.day_streak, "day", "days"),
                streak_words(
                    usage.day_streak,
                    usage.longest_streak,
                    if usage.dictated_today && usage.day_streak == 1 {
                        "You dictated today"
                    } else if usage.dictated_today {
                        "Keep it going"
                    } else if usage.day_streak > 0 {
                        "Dictate today to keep it"
                    } else {
                        "Dictate today to start one"
                    },
                ),
            ),
        ],
        chart_title,
        bars: chart_bars(&period.bars, span),
        average,
        best,
        features_title: "Across RustyWhisper",
        features: period
            .features
            .iter()
            .filter(|f| used(&f.key))
            .map(feature)
            .collect(),
        apps_title: "Top apps",
        apps_empty: "Apps show up here as you dictate into them.",
        apps: period
            .top_apps
            .iter()
            .map(|(name, words)| (name.clone(), *words, (words * 100 + share / 2) / share))
            .collect(),
        clients: Vec::new(),
        rhythm_title: "When you dictate",
        rhythm: rhythm_words(&period.grid, "Most", "Nothing dictated in this span yet"),
        grid: period.grid.clone(),
        breakdown_title: "How your words break down",
        breakdown_note: match period.words_cleaned_up {
            0 => String::new(),
            n => format!("AI cleanup changed {}", count_noun(n, "word", "words")),
        },
        breakdown: [
            ("Kind of app", shares(&period.categories, 1, category_name)),
            ("AI cleanup", shares(&period.cleanup_levels, 1, level_name)),
            ("Language", shares(&period.languages, 2, language_name)),
        ]
        .into_iter()
        .filter(|(_, parts)| !parts.is_empty())
        .collect(),
        activity_title: "Activity",
        activity: usage.activity.clone(),
    }
}

fn host_report(host: &HostStatsSummary, span: StatsPeriod, served: &str) -> Report {
    let nothing = HostPeriodStats::default();
    let period = host
        .periods
        .iter()
        .find(|p| p.key == span.key())
        .unwrap_or(&nothing);
    let ever = host.periods.iter().find(|p| p.key == "all");
    let used =
        |key: &str| ever.is_none_or(|all| all.services.iter().any(|f| f.key == key && f.count > 0));
    let in_words = period.bars_unit == "words";
    let amount = |n: u64| {
        if in_words {
            count_noun(n, "word", "words")
        } else {
            count_noun(n, "request", "requests")
        }
    };
    let (now, before) = if in_words {
        (period.words, period.previous_words)
    } else {
        (period.requests, period.previous_requests)
    };
    let (goal_total, goal_unit) = if host.words_all_time > 0 {
        (host.words_all_time, "words")
    } else {
        (host.requests_all_time, "requests")
    };
    let mut handled = Vec::new();
    if period.transcriptions > 0 && period.ai_requests > 0 {
        handled.push(format!(
            "{} speech · {} AI",
            fmt_thousands(period.transcriptions as i64),
            fmt_thousands(period.ai_requests as i64)
        ));
    } else if period.requests == 0 {
        handled.push("None in this span".to_owned());
    } else if period.failed_requests == 0 {
        handled.push("served cleanly".to_owned());
    }
    if period.failed_requests > 0 {
        handled.push(format!("{} failed", period.failed_requests));
    }
    let speed = ratio(period.decode_audio_seconds, period.decode_host_seconds);
    let by_words = period.words > 0;
    let total = if by_words {
        period.words
    } else {
        period.requests
    }
    .max(1);
    let (chart_title, average, best) = chart_words(
        if in_words {
            "Words served"
        } else {
            "Requests served"
        },
        &period.bars,
        span,
        if in_words { "words" } else { "requests" },
        if in_words {
            "No words served yet"
        } else {
            "No requests yet"
        },
    );
    Report {
        caption: format!("{served} · {}", span.span_caption()),
        value: amount(now),
        trend: trend(now, before, span, host.first_day),
        milestone: milestone(
            "Next host milestone",
            goal_total,
            next_goal(goal_total),
            goal_unit,
        ),
        cards: [
            (
                &icons::ZAP,
                "Requests served",
                fmt_thousands(period.requests as i64),
                handled.join(" · "),
            ),
            (
                &icons::MIC,
                "Audio processed",
                if period.audio_seconds > 0.0 {
                    hours_text(period.audio_seconds)
                } else {
                    "—".into()
                },
                if period.audio_seconds > 0.0 {
                    format!("{} of host compute", hours_text(period.host_seconds))
                } else {
                    "Shows after audio is served".into()
                },
            ),
            (
                &icons::STACK,
                "Decode speed",
                if speed > 0.0 {
                    format!("{speed:.1}×")
                } else {
                    "—".into()
                },
                if speed > 0.0 {
                    format!(
                        "{} per transcription",
                        quick_seconds(period.decode_host_seconds, period.decode_count)
                    )
                } else {
                    "Shows after a transcription".into()
                },
            ),
            (
                &icons::CHART_COLUMN,
                "Host streak",
                count_noun(host.day_streak, "day", "days"),
                streak_words(
                    host.day_streak,
                    host.longest_streak,
                    if host.served_today && host.day_streak == 1 {
                        "Served today"
                    } else if host.served_today {
                        "Keep it going"
                    } else if host.day_streak > 0 {
                        "Active yesterday"
                    } else {
                        "No requests today"
                    },
                ),
            ),
        ],
        chart_title,
        bars: chart_bars(&period.bars, span),
        average,
        best,
        features_title: "Services provided",
        features: period
            .services
            .iter()
            .filter(|f| used(&f.key))
            .map(service)
            .collect(),
        apps_title: "Paired computers",
        apps_empty: "Paired computers show up here as they use this host.",
        apps: period
            .top_clients
            .iter()
            .map(|c| {
                let n = if by_words { c.words } else { c.requests };
                (c.name.clone(), n, (n * 100 + total / 2) / total)
            })
            .collect(),
        clients: period
            .top_clients
            .iter()
            .map(|c| {
                let speed = ratio(c.decode_audio_seconds, c.decode_host_seconds);
                let mut parts = vec![count_noun(c.requests, "request", "requests")];
                if speed > 0.0 {
                    parts.push(format!(
                        "{speed:.1}× decode ({} avg)",
                        quick_seconds(c.decode_host_seconds, c.decode_count)
                    ));
                }
                if c.audio_seconds >= 0.5 {
                    parts.push(format!("{} audio", hours_text(c.audio_seconds)));
                }
                if c.failed_requests > 0 {
                    parts.push(format!("{} failed", c.failed_requests));
                }
                (c.name.clone(), parts.join(" · "))
            })
            .collect(),
        rhythm_title: "When clients use this host",
        rhythm: rhythm_words(&period.grid, "Busiest", "Nothing served in this span yet"),
        grid: period.grid.clone(),
        breakdown_title: "How host work breaks down",
        breakdown_note: if period.host_seconds >= 0.5 {
            format!("{} total host compute", hours_text(period.host_seconds))
        } else {
            String::new()
        },
        breakdown: [
            (
                "Services",
                shares(&period.service_shares, 2, |key| {
                    service_name(key).to_owned()
                }),
            ),
            (
                "Speech engine",
                shares(&period.engine_shares, 1, |key| {
                    if key.is_empty() {
                        "Unknown engine".to_owned()
                    } else {
                        key.to_owned()
                    }
                }),
            ),
            (
                "Language",
                shares(&period.language_shares, 2, language_name),
            ),
        ]
        .into_iter()
        .filter(|(_, parts)| !parts.is_empty())
        .collect(),
        activity_title: "Host activity",
        activity: host.activity.clone(),
    }
}

fn ratio(audio: f64, compute: f64) -> f64 {
    if compute > 0.0 { audio / compute } else { 0.0 }
}

fn quick_seconds(total: f64, count: u64) -> String {
    let each = total / count.max(1) as f64;
    if each < 1.0 {
        format!("{:.0} ms", each * 1000.0)
    } else {
        format!("{each:.1} s")
    }
}

/// The next round number past `total`, as the word count's own milestones step.
fn next_goal(total: u64) -> u64 {
    let mut goal = 1000;
    for step in [5, 2].into_iter().cycle() {
        if goal > total {
            break;
        }
        goal *= step;
    }
    goal
}

fn milestone(name: &str, total: u64, goal: u64, unit: &str) -> (String, String, f32) {
    (
        format!("{name}: {} {unit}", fmt_thousands(goal as i64)),
        format!("{} to go", fmt_thousands(goal.saturating_sub(total) as i64)),
        (total as f64 / goal.max(1) as f64).clamp(0.0, 1.0) as f32,
    )
}

/// This span against the one before it, and whether it went up.
fn trend(
    now: u64,
    before: Option<u64>,
    span: StatsPeriod,
    first_day: Option<NaiveDate>,
) -> Option<(String, Option<bool>)> {
    let earlier = match span {
        StatsPeriod::Week => "the 7 days before",
        StatsPeriod::Month => "the 30 days before",
        StatsPeriod::All => {
            return first_day.map(|day| (format!("Since {}", day.format("%b %-d, %Y")), None));
        }
    };
    let before = before.filter(|&n| n > 0)?;
    let change = ((now as f64 - before as f64) * 100.0 / before as f64).round() as i64;
    Some(match change {
        0 => (format!("Same as {earlier}"), None),
        up if up > 0 => (format!("↑ {up}% vs {earlier}"), Some(true)),
        down => (format!("↓ {}% vs {earlier}", -down), Some(false)),
    })
}

fn streak_words(now: u64, best: u64, words: &str) -> String {
    if best > now {
        format!("{words} · best {best}")
    } else {
        words.to_owned()
    }
}

/// Every bar with the label under it; most of a month's have none.
fn chart_bars(bars: &[(NaiveDate, u64)], span: StatsPeriod) -> Vec<(String, u64)> {
    let last = bars.len().saturating_sub(1);
    bars.iter()
        .enumerate()
        .map(|(i, (day, n))| {
            let label = match span {
                StatsPeriod::All => day.format("%b").to_string(),
                _ if i == last => "Today".to_owned(),
                StatsPeriod::Week => day.format("%a").to_string(),
                StatsPeriod::Month if (last - i).is_multiple_of(7) => {
                    day.format("%b %-d").to_string()
                }
                StatsPeriod::Month => String::new(),
            };
            (label, *n)
        })
        .collect()
}

/// The chart's title, its average, and its best day or month.
fn chart_words(
    what: &str,
    bars: &[(NaiveDate, u64)],
    span: StatsPeriod,
    noun: &str,
    none: &str,
) -> (String, String, String) {
    let unit = if span == StatsPeriod::All {
        "month"
    } else {
        "day"
    };
    let sum: u64 = bars.iter().map(|(_, n)| n).sum();
    let average = sum as f64 / bars.len().max(1) as f64;
    let best = bars
        .iter()
        .max_by_key(|(_, n)| *n)
        .filter(|(_, n)| *n > 0)
        .map_or_else(
            || none.to_owned(),
            |(day, n)| {
                let when = if unit == "month" {
                    day.format("%B %Y")
                } else {
                    day.format("%a, %b %-d")
                };
                format!("Best {unit}: {when} · {} {noun}", fmt_thousands(*n as i64))
            },
        );
    (
        format!("{what} per {unit}"),
        if sum > 0 {
            format!("· avg {}", fmt_thousands(average.round() as i64))
        } else {
            String::new()
        },
        best,
    )
}

fn rhythm_words(grid: &[Vec<u64>], most: &str, none: &str) -> String {
    let peak = grid
        .iter()
        .enumerate()
        .flat_map(|(day, hours)| {
            hours
                .iter()
                .enumerate()
                .map(move |(hour, n)| (*n, day, hour))
        })
        .max_by_key(|(n, day, hour)| (*n, std::cmp::Reverse((*day, *hour))))
        .filter(|(n, _, _)| *n > 0);
    let Some((_, day, hour)) = peak else {
        return none.to_owned();
    };
    let days = [
        "Mondays",
        "Tuesdays",
        "Wednesdays",
        "Thursdays",
        "Fridays",
        "Saturdays",
        "Sundays",
    ];
    let hour = match hour {
        0 => "12 AM".to_owned(),
        12 => "12 PM".to_owned(),
        h if h < 12 => format!("{h} AM"),
        h => format!("{} PM", h - 12),
    };
    format!("{most} on {} around {hour}", days[day.min(6)])
}

fn shares(
    parts: &[(String, u64)],
    least: usize,
    name: impl Fn(&str) -> String,
) -> Vec<(String, u64)> {
    let total: u64 = parts.iter().map(|(_, n)| n).sum();
    if total == 0 || parts.len() < least {
        return Vec::new();
    }
    parts.iter().map(|(key, n)| (name(key), *n)).collect()
}

fn category_name(key: &str) -> String {
    match key {
        "email" => "Email",
        "work" => "Work",
        "personal" => "Personal",
        "other" => "Other apps",
        _ => "Unrecognized apps",
    }
    .to_owned()
}

fn level_name(key: &str) -> String {
    match key {
        "" => "Off".to_owned(),
        key => key[..1].to_uppercase() + &key[1..],
    }
}

fn language_name(key: &str) -> String {
    ow_core::catalog::language_label(key)
}

fn joined(parts: [String; 3]) -> String {
    parts
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn feature(f: &FeatureStats) -> Feature {
    let words = |n: u64| {
        if n > 0 {
            count_noun(n, "word", "words")
        } else {
            String::new()
        }
    };
    let audio = |tail: &str| {
        if f.seconds >= 1.0 {
            format!("{} {tail}", hours_text(f.seconds))
        } else {
            String::new()
        }
    };
    let none = String::new();
    let (mark, name, detail): (&'static Icon, _, _) = match f.key.as_str() {
        "meetings" => (
            &icons::USERS,
            "Meetings",
            joined([
                count_noun(f.count, "meeting", "meetings"),
                audio("captured"),
                if f.count > 1 && f.seconds >= 1.0 {
                    format!("avg {}", hours_text(f.seconds / f.count as f64))
                } else {
                    none
                },
            ]),
        ),
        "files" => (
            &icons::AUDIO_LINES,
            "Audio files",
            joined([
                count_noun(f.count, "file", "files"),
                audio("of audio"),
                words(f.words),
            ]),
        ),
        "walkthroughs" => (
            &icons::CAMERA,
            "Walkthroughs",
            joined([
                count_noun(f.count, "walkthrough", "walkthroughs"),
                if f.shots > 0 {
                    count_noun(f.shots, "screenshot", "screenshots")
                } else {
                    none
                },
                String::new(),
            ]),
        ),
        "actions" => {
            let mut parts = vec![format!("{} sent", f.count)];
            parts.extend(f.top.iter().map(|(name, n)| format!("{name} {n}")));
            (&icons::SEND, "Actions", parts.join(" · "))
        }
        "commands" => (
            &icons::TERMINAL,
            "Commands",
            joined([
                format!("{} run", f.count),
                if f.words > 0 {
                    format!("{} rewritten", words(f.words))
                } else {
                    none
                },
                String::new(),
            ]),
        ),
        "snippets" => (
            &icons::TEXT_PLUS,
            "Snippets",
            joined([
                format!("{} used", f.count),
                if f.words > 0 {
                    format!("wrote {} for you", words(f.words))
                } else {
                    none
                },
                String::new(),
            ]),
        ),
        _ => (
            &icons::BOOK,
            "Dictionary",
            format!(
                "{} applied",
                count_noun(f.count, "correction", "corrections")
            ),
        ),
    };
    Feature {
        mark,
        name,
        detail: if f.count == 0 {
            "None in this span".into()
        } else {
            detail
        },
        trend: f.trend.clone(),
    }
}

fn service(f: &HostServiceStats) -> Feature {
    let (mark, one, many): (&'static Icon, _, _) = match f.key.as_str() {
        "transcribe" => (&icons::MIC, "transcription", "transcriptions"),
        "text_cleanup" => (&icons::WAND_SPARKLES, "rewrite", "rewrites"),
        "fast_judge" => (&icons::ZAP, "judgment", "judgments"),
        "file_decode" => (&icons::UPLOAD, "file", "files"),
        "meeting" => (&icons::NOTEBOOK, "meeting", "meetings"),
        "walkthrough" => (&icons::CAMERA, "write-up", "write-ups"),
        "agent_ask" => (&icons::SEND, "question", "questions"),
        "record_stored" => (&icons::STACK, "record", "records"),
        _ => (&icons::USERS, "request", "requests"),
    };
    let third = if f.words > 0 {
        count_noun(f.words, "word", "words")
    } else if f.host_seconds > 0.0 && f.count > 0 {
        format!("avg {}", quick_seconds(f.host_seconds, f.count))
    } else {
        String::new()
    };
    Feature {
        mark,
        name: service_name(&f.key),
        detail: if f.count == 0 {
            "None in this span".into()
        } else {
            joined([
                count_noun(f.count, one, many),
                if f.audio_seconds >= 0.5 {
                    format!("{} of audio", hours_text(f.audio_seconds))
                } else {
                    String::new()
                },
                third,
            ])
        },
        trend: f.trend.clone(),
    }
}

fn service_name(key: &str) -> &'static str {
    match key {
        "transcribe" => "Speech transcriptions",
        "text_cleanup" => "AI cleanup & rewrites",
        "fast_judge" => "Fast judgments",
        "file_decode" => "Uploaded audio files",
        "meeting_ai" => "Meeting AI & speaker ID",
        "meeting" => "Stored client meetings",
        "walkthrough" => "Walkthrough write-ups",
        "agent_ask" => "Agent questions",
        "record_stored" => "Records stored",
        _ => "Other work",
    }
}

// ---------------------------------------------------------------------------
// Drawing a report
// ---------------------------------------------------------------------------

fn words(t: &Theme, words: impl Into<String>, size: f32, weight: f32) -> El {
    text(words.into())
        .font(font(size, weight).lh((size * 1.3).round()))
        .color(t.text)
}

fn quiet(t: &Theme, line: impl Into<String>) -> El {
    words(t, line, 12.0, 440.0).color(t.muted)
}

/// A section the rail can jump to.
fn section(t: &Theme, key: &str, title: &str, note: String) -> El {
    col()
        .key(format!("stats-{key}"))
        .focusable(true)
        .no_focus_ring()
        .label(title)
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.surface)
        .border(1.0, t.border)
        .child(
            row()
                .flex_wrap()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(words(t, title, 15.0, 700.0).grow(1.0).min_w(165.0))
                .children((!note.is_empty()).then(|| quiet(t, note))),
        )
}

fn sections(t: &Theme, r: &Report, wide: bool, scope: StatsScope) -> Vec<El> {
    let apps = apps_section(t, r);
    let features = features_section(t, r);
    let rhythm = section(t, "rhythm", r.rhythm_title, String::new())
        .child(words(t, r.rhythm.clone(), 12.0, 600.0))
        .child(week_grid(t, &r.grid));
    let mut out = vec![headline(t, r, wide), cards(t, r, wide)];
    if wide && scope == StatsScope::Local && features.is_some() {
        let half = || col().flex_basis(0.0).grow(1.0).min_w(0.0).gap(14.0);
        out.push(
            row()
                .w_full()
                .gap(14.0)
                .child(half().children(features.map(|f| f.grow(1.0))))
                .child(half().child(apps).child(rhythm)),
        );
    } else {
        out.push(apps);
        out.extend(features);
        if !r.clients.is_empty() {
            out.push(
                section(t, "clients", "Client performance", String::new()).children(
                    r.clients.iter().map(|(name, detail)| {
                        col()
                            .w_full()
                            .gap(2.0)
                            .child(words(t, name.clone(), 13.0, 600.0))
                            .child(quiet(t, detail.clone()).wrap().w_full())
                    }),
                ),
            );
        }
        out.push(rhythm);
    }
    if !r.breakdown.is_empty() || !r.breakdown_note.is_empty() {
        out.push(
            section(t, "breakdown", r.breakdown_title, r.breakdown_note.clone()).children(
                r.breakdown
                    .iter()
                    .map(|(name, parts)| split(t, name, parts)),
            ),
        );
    }
    let active = r.activity.iter().filter(|(_, n)| *n > 0).count();
    out.push(
        section(
            t,
            "activity",
            r.activity_title,
            format!(
                "{active} active {} this past year",
                if active == 1 { "day" } else { "days" }
            ),
        )
        .child(year_map(t, &r.activity)),
    );
    out
}

fn headline(t: &Theme, r: &Report, wide: bool) -> El {
    let tone = match &r.trend {
        Some((_, Some(true))) => t.green_text,
        Some((_, Some(false))) => t.amber_text,
        _ => t.muted,
    };
    let total = col()
        .gap(4.0)
        .justify_center()
        .child(words(t, r.caption.clone(), 13.0, 600.0))
        .child(words(t, r.value.clone(), 36.0, 700.0).color(t.accent_soft))
        .children(r.trend.as_ref().map(|(line, _)| {
            row().child(
                words(t, line.clone(), 11.0, 600.0)
                    .color(tone)
                    .px(8.0)
                    .py(2.0)
                    .radius(8.0)
                    .fill(tone.alpha(0.12)),
            )
        }));
    let chart = col().gap(6.0).child(bar_chart(t, &r.bars)).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(words(t, r.chart_title.clone(), 12.0, 600.0))
            .child(quiet(t, r.average.clone()))
            .child(el().grow(1.0))
            .child(quiet(t, r.best.clone()).truncate()),
    );
    let top = if wide {
        row()
            .w_full()
            .gap(16.0)
            .child(total.flex_basis(0.0).grow(2.0).min_w(0.0))
            .child(chart.flex_basis(0.0).grow(3.0).min_w(0.0))
    } else {
        col()
            .w_full()
            .gap(16.0)
            .child(total.w_full())
            .child(chart.w_full())
    };
    let (goal, left, done) = &r.milestone;
    col()
        .key("stats-overview")
        .focusable(true)
        .no_focus_ring()
        .label(format!("{}: {}", r.caption, r.value))
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .radius(12.0)
        .fill(t.accent.alpha(if t.dark { 0.12 } else { 0.08 }))
        .border(1.0, t.accent.alpha(0.28))
        .child(top)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(words(t, goal.clone(), 12.0, 480.0))
                .child(words(t, left.clone(), 12.0, 480.0)),
        )
        .child(share_bar(t, *done))
}

fn cards(t: &Theme, r: &Report, wide: bool) -> El {
    let card = |(mark, name, value, detail): &(&'static Icon, &str, String, String)| {
        col()
            .flex_basis(0.0)
            .grow(1.0)
            .min_w(0.0)
            .gap(1.0)
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .child(glyph(t, mark, 20.0))
                    .child(words(t, *name, 13.0, 600.0).truncate()),
            )
            .child(words(t, value.clone(), 22.0, 700.0).truncate())
            .child(quiet(t, detail.clone()).truncate())
    };
    let line = |cards: &[_]| {
        row()
            .w_full()
            .gap(16.0)
            .children(cards.iter().map(card).collect::<Vec<_>>())
    };
    if wide {
        line(&r.cards).px(12.0)
    } else {
        col()
            .w_full()
            .px(12.0)
            .gap(14.0)
            .child(line(&r.cards[..2]))
            .child(line(&r.cards[2..]))
    }
}

/// An icon on a round of its own color.
fn glyph(t: &Theme, mark: &'static Icon, size: f32) -> El {
    let ink = icons::tint(t, mark, t.accent_soft);
    row()
        .size(size, size)
        .shrink_by(0.0)
        .center()
        .radius(size * 0.3)
        .fill(t.accent.alpha(0.14))
        .child(icon(mark, size * 0.62).color(ink))
}

fn features_section(t: &Theme, r: &Report) -> Option<El> {
    if r.features.is_empty() {
        return None;
    }
    Some(
        section(t, "features", r.features_title, String::new()).children(r.features.iter().map(
            |f| {
                row()
                    .w_full()
                    .py(5.0)
                    .gap(9.0)
                    .center_y()
                    .child(glyph(t, f.mark, 26.0))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .gap(1.0)
                            .child(words(t, f.name, 13.0, 600.0))
                            .child(quiet(t, f.detail.clone()).wrap().w_full()),
                    )
                    .child(trend_bars(t, &f.trend))
            },
        )),
    )
}

fn apps_section(t: &Theme, r: &Report) -> El {
    let most = r.apps.iter().map(|(_, n, _)| *n).max().unwrap_or(0).max(1);
    let list = section(t, "apps", r.apps_title, String::new());
    if r.apps.is_empty() {
        return list.child(quiet(t, r.apps_empty).wrap().w_full());
    }
    list.children(r.apps.iter().map(|(name, n, share)| {
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(words(t, name.clone(), 13.0, 600.0).truncate().w(90.0))
            .child(share_bar(t, *n as f32 / most as f32).grow(1.0).min_w(0.0))
            .child(words(t, fmt_thousands(*n as i64), 12.0, 600.0))
            .child(
                row()
                    .w(34.0)
                    .justify_end()
                    .child(quiet(t, format!("{share}%"))),
            )
    }))
}

/// Shares of one whole as a line of percentages over a divided bar.
fn split(t: &Theme, name: &str, parts: &[(String, u64)]) -> El {
    let total = parts.iter().map(|(_, n)| n).sum::<u64>().max(1);
    let legend = parts
        .iter()
        .map(|(name, n)| format!("{name} {}%", (n * 100 + total / 2) / total))
        .collect::<Vec<_>>()
        .join(" · ");
    let fractions: Vec<f32> = parts
        .iter()
        .map(|(_, n)| *n as f32 / total as f32)
        .collect();
    let ink = t.accent;
    col()
        .w_full()
        .gap(4.0)
        .child(words(t, name, 12.0, 600.0))
        .child(quiet(t, legend).wrap().w_full())
        .child(
            canvas_with(move |[w, h], _| {
                let mut shape = Shape::new();
                let mut x = 0.0;
                for (i, part) in fractions.iter().enumerate() {
                    let wide = (part * w - 2.0).max(2.0);
                    let strong = [1.0, 0.7, 0.48, 0.3][i.min(3)];
                    shape = shape.rounded_rect([x, 0.0, wide, h], 3.0, ink.alpha(strong));
                    x += part * w;
                }
                shape
            })
            .w_full()
            .h(10.0)
            .a11y_hidden(),
        )
}

fn share_bar(t: &Theme, done: f32) -> El {
    let (track, ink) = (faint_cell(t), t.accent);
    let done = done.clamp(0.0, 1.0);
    canvas_with(move |[w, h], _| {
        let shape = Shape::new().rounded_rect([0.0, 0.0, w, h], h / 2.0, track);
        if done > 0.0 {
            shape.rounded_rect([0.0, 0.0, (w * done).max(h), h], h / 2.0, ink)
        } else {
            shape
        }
    })
    .w_full()
    .h(6.0)
    .a11y_hidden()
}

fn faint_cell(t: &Theme) -> Color {
    if t.dark {
        Color::WHITE.alpha(0.10)
    } else {
        Color::BLACK.alpha(0.08)
    }
}

/// The words of each day or month, the last one bright, with its label under it.
fn bar_chart(t: &Theme, bars: &[(String, u64)]) -> El {
    let values: Vec<u64> = bars.iter().map(|(_, n)| *n).collect();
    let most = values.iter().copied().max().unwrap_or(0).max(1);
    let (ink, stub) = (t.accent, faint_cell(t));
    let count = values.len().max(1);
    let gap = if count > 14 { 3.0 } else { 28.0 };
    let last = values.len().saturating_sub(1);
    let chart = canvas_with(move |[w, h], _| {
        let wide = ((w - gap * (count - 1) as f32) / count as f32).max(2.0);
        let mut shape = Shape::new();
        for (i, &n) in values.iter().enumerate() {
            let x = i as f32 * (wide + gap);
            if n == 0 {
                shape = shape.rounded_rect([x, h - 4.0, wide, 4.0], 2.0, stub);
            } else {
                let tall = (h * n as f32 / most as f32).max(6.0);
                let strong = if i == last { 1.0 } else { 0.48 };
                shape = shape.rounded_rect([x, h - tall, wide, tall], 4.0, ink.alpha(strong));
            }
        }
        shape
    })
    .w_full()
    .h(66.0)
    .a11y_hidden();
    let mut labels = row().w_full().gap(if count > 14 { 0.0 } else { 8.0 });
    // A month's labels are wider than its bars, so only those that have one take room.
    let shown = bars.iter().filter(|(label, _)| !label.is_empty());
    for (label, _) in shown {
        labels = labels.child(
            row().flex_basis(0.0).grow(1.0).center().child(
                text(label.clone())
                    .font(font(10.0, 600.0).lh(13.0))
                    .color(t.muted)
                    .nowrap(),
            ),
        );
    }
    col().w_full().gap(4.0).child(chart).child(labels)
}

/// A feature's own small chart over the span.
fn trend_bars(t: &Theme, values: &[u64]) -> El {
    let bucket = values.len().div_ceil(12).max(1);
    let shown: Vec<u64> = values
        .rchunks(bucket)
        .rev()
        .map(|c| c.iter().sum())
        .collect();
    let most = shown.iter().copied().max().unwrap_or(0).max(1);
    let (ink, stub) = (t.accent, faint_cell(t));
    canvas_with(move |[w, h], _| {
        let count = shown.len().max(1);
        let wide = ((w - 2.0 * (count - 1) as f32) / count as f32).max(2.0);
        let mut shape = Shape::new();
        for (i, &n) in shown.iter().enumerate() {
            let x = i as f32 * (wide + 2.0);
            let (tall, color) = if n == 0 {
                (3.0, stub)
            } else {
                ((h * n as f32 / most as f32).max(4.0), ink.alpha(0.8))
            };
            shape = shape.rounded_rect([x, h - tall, wide, tall], 1.5, color);
        }
        shape
    })
    .size(58.0, 22.0)
    .shrink_by(0.0)
    .a11y_hidden()
}

fn cell_color(n: u64, most: u64, ink: Color, empty: Color) -> Color {
    if n == 0 || most == 0 {
        return empty;
    }
    let level = ((n as f32 / most as f32) * 4.0).ceil() as usize;
    ink.alpha(LEVELS[level.clamp(1, 4) - 1])
}

fn axis(t: &Theme, label: impl Into<String>) -> El {
    text(label.into())
        .font(font(10.0, 500.0).lh(13.0))
        .color(t.muted)
}

/// Every hour of the week, Monday at the top.
fn week_grid(t: &Theme, grid: &[Vec<u64>]) -> El {
    let hours = grid.to_vec();
    let most = hours.iter().flatten().copied().max().unwrap_or(0);
    let (ink, empty) = (t.accent, faint_cell(t));
    let map = canvas_with(move |[w, h], _| {
        let (wide, tall) = ((w - 46.0) / 24.0, (h - 12.0) / 7.0);
        let mut shape = Shape::new();
        for day in 0..7 {
            for hour in 0..24 {
                let n = hours
                    .get(day)
                    .and_then(|d| d.get(hour))
                    .copied()
                    .unwrap_or(0);
                let at = [
                    hour as f32 * (wide + 2.0),
                    day as f32 * (tall + 2.0),
                    wide,
                    tall,
                ];
                shape = shape.rounded_rect(at, 2.0, cell_color(n, most, ink, empty));
            }
        }
        shape
    })
    .w_full()
    .h(93.0)
    .a11y_hidden();
    let days = col()
        .w(36.0)
        .h(93.0)
        .justify_between()
        .children(["Mon", "Wed", "Fri", "Sun"].map(|day| axis(t, day)));
    let clock = row().w_full().children(
        ["12 AM", "6 AM", "12 PM", "6 PM"].map(|hour| axis(t, hour).flex_basis(0.0).grow(1.0)),
    );
    row()
        .w_full()
        .child(days)
        .child(col().grow(1.0).min_w(0.0).gap(4.0).child(map).child(clock))
}

/// A cell for every day of the past year, a week to a column, with today ringed.
fn year_map(t: &Theme, days: &[(NaiveDate, u64)]) -> El {
    let lead = days
        .first()
        .map_or(0, |(day, _)| day.weekday().num_days_from_monday() as usize);
    let weeks = (lead + days.len()).div_ceil(7).max(1);
    let most = days.iter().map(|(_, n)| *n).max().unwrap_or(0);
    let values: Vec<u64> = days.iter().map(|(_, n)| *n).collect();
    let (ink, empty, ring) = (t.accent, faint_cell(t), t.muted);
    let map = canvas_with(move |[w, h], _| {
        let gap = 3.0;
        let wide = (w - gap * (weeks - 1) as f32) / weeks as f32;
        let tall = (h - gap * 6.0) / 7.0;
        let mut shape = Shape::new();
        for (i, &n) in values.iter().enumerate() {
            let slot = lead + i;
            let x = (slot / 7) as f32 * (wide + gap);
            let y = (slot % 7) as f32 * (tall + gap);
            if i + 1 == values.len() {
                shape = shape.rounded_rect([x - 1.5, y - 1.5, wide + 3.0, tall + 3.0], 4.0, ring);
            }
            shape = shape.rounded_rect([x, y, wide, tall], 3.0, cell_color(n, most, ink, empty));
        }
        shape
    })
    .w_full()
    .h(95.0)
    .a11y_hidden();
    // A month is named over the week of its first Monday, when the last name is clear of it.
    let mut months = row().w_full().h(13.0);
    let mut named: Option<usize> = None;
    for (i, (day, _)) in days.iter().enumerate() {
        let slot = lead + i;
        let week = slot / 7;
        if slot.is_multiple_of(7) && day.day() <= 7 && named.is_none_or(|last| week >= last + 3) {
            let since = week - named.unwrap_or(0);
            if named.is_some() || week > 0 {
                months = months.child(el().flex_basis(0.0).grow(since as f32));
            }
            months = months.child(
                el().w(0.0)
                    .child(axis(t, day.format("%b").to_string()).nowrap()),
            );
            named = Some(week);
        }
    }
    let rest = weeks - named.unwrap_or(0);
    months = months.child(el().flex_basis(0.0).grow(rest as f32));
    let names = col()
        .w(40.0)
        .h(95.0)
        .children(["Mon", "Wed", "Fri"].map(|day| axis(t, day).h(28.0)));
    let legend = row()
        .w_full()
        .justify_end()
        .gap(3.0)
        .center_y()
        .child(axis(t, "Less").pr(3.0))
        .children((0..=4u64).map(|level| {
            el().size(11.0, 11.0)
                .radius(3.0)
                .fill(cell_color(level, 4, ink, empty))
        }))
        .child(axis(t, "More").pl(3.0));
    col()
        .w_full()
        .gap(6.0)
        .child(row().w_full().pl(40.0).child(months))
        .child(row().w_full().child(names).child(map.grow(1.0).min_w(0.0)))
        .child(legend)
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
        let week = |now, before| trend(now, before, StatsPeriod::Week, None).map(|(line, _)| line);
        assert_eq!(
            week(120, Some(100)).as_deref(),
            Some("↑ 20% vs the 7 days before")
        );
        assert_eq!(
            week(80, Some(100)).as_deref(),
            Some("↓ 20% vs the 7 days before")
        );
        assert_eq!(week(50, Some(0)), None);
        assert_eq!(week(50, None), None);
        assert_eq!(next_goal(0), 1000);
        assert_eq!(next_goal(1000), 5000);
        assert_eq!(next_goal(7000), 10_000);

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
