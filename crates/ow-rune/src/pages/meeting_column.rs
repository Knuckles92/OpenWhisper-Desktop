//! The column of controls beside the Meeting Mode stage.

use crate::icons;
use crate::pages::meeting::{finishing_from, start_meeting};
use crate::pages::meeting_setup::{
    agent_ready, build_reader_txt, copy_agent_prompt, recovery_banner, toggle_agent_writes,
};
use crate::pages::settings::open_page;
use crate::state::{AppState, DropdownMenu, SettingsPage, ToastTone};
use crate::state_meeting::{MeetingSetupMode, MeetingSetupPhase, NoteTakerChoice};
use crate::theme::{Theme, blend, font};
use crate::widgets::{big_button, card, icon_button, link_button, single_line_input};
use ow_app::controller::{UiAppSettingsPatch, UiMeetingSummary};
use rune::{Color, Cursor, El, Icon, ScrollSpec, Tx, col, el, icon, row, text, text_input};

/// A meeting is being recorded, and is not yet saving.
pub fn is_live(s: &AppState) -> bool {
    s.meeting_recording && s.mtg_deep.finishing.is_none()
}

/// The last meeting is still saving and nothing can move it to the background.
fn saving_blocks_start(s: &AppState) -> bool {
    s.mtg_deep
        .finishing
        .as_ref()
        .is_some_and(|f| !f.background_available)
}

fn sharing(s: &AppState) -> bool {
    s.server_statuses
        .as_ref()
        .is_some_and(|st| st.meeting_dashboard.running)
}

#[must_use]
pub fn controls(s: &AppState, t: &Theme) -> El {
    let live = is_live(s);
    let mut c = col()
        .key("mtg-controls-card")
        .w_full()
        .child(
            row()
                .gap(8.0)
                .center_y()
                .pb(12.0)
                .child(
                    text("Meeting Mode")
                        .font(font(15.0, 600.0).lh(20.0))
                        .color(t.text),
                )
                .child(
                    el().px(6.0)
                        .radius(6.0)
                        .border(1.0, t.amber.alpha(0.45))
                        .child(
                            text("Beta")
                                .font(font(11.0, 500.0).lh(14.0))
                                .color(t.amber_text),
                        ),
                ),
        )
        .children(notices(s, t).into_iter().map(|each| each.mb(10.0)))
        .child(if live {
            live_buttons(s, t)
        } else {
            start_button(s, t)
        })
        .child(audience(s, t).mt(8.0))
        .child(tiles(s, t).mt(12.0))
        .child(
            text(if live || s.selected_meeting.is_none() {
                "Who takes notes?"
            } else {
                "Who takes notes next time?"
            })
            .font(font(13.0, 600.0).lh(18.0))
            .color(t.text)
            .pl(4.0)
            .pt(12.0)
            .pb(4.0),
        )
        .child(note_takers(s, t));
    if !live {
        c = c.child(brief(s, t).mt(8.0));
        if let Some(link) = background_link(s, t) {
            c = c.child(link.mt(8.0));
        }
    }
    c
}

/// What has to be read before starting: the first-run tip, a lost engine, an unfinished meeting.
fn notices(s: &AppState, t: &Theme) -> Vec<El> {
    let mut notices = Vec::new();
    if !s.settings.meeting_mode_intro_seen && !s.mtg_deep.welcome_dismissed {
        notices.push(
            notice(
                t,
                "mtg-welcome-banner",
                t.accent,
                "Records your mic and system audio on this computer, with live captions, speaker labels and screenshots.",
            )
            .child(
                icon_button(t, "mtg-welcome-dismiss", "Dismiss this tip", &icons::X, t.muted, 22.0)
                    .on_press(|s: &mut AppState| {
                        s.mtg_deep.welcome_dismissed = true;
                        s.dispatch_patch_settings(UiAppSettingsPatch {
                            meeting_mode_intro_seen: Some(true),
                            ..Default::default()
                        });
                    }),
            ),
        );
    }
    if s.settings.selected_backend == "remote" && !s.settings.remote_connected {
        notices.push(notice(
            t,
            "mtg-remote-notice",
            t.amber,
            "The paired computer is offline. Connect it, or choose a speech model on this computer.",
        ));
    }
    notices.extend(recovery_banner(s, t));
    notices
}

fn notice(t: &Theme, key: &'static str, tone: Color, words: &'static str) -> El {
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .radius(10.0)
        .fill(blend(t.surface, tone, 0.10))
        .border(1.0, tone.alpha(0.40))
        .child(
            text(words)
                .font(font(12.0, 420.0).lh(16.0))
                .color(t.body)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

fn start_button(s: &AppState, t: &Theme) -> El {
    let blocked = s.meeting_busy || saving_blocks_start(s);
    let label = if s.meeting_busy {
        "Starting…"
    } else {
        "Start Meeting"
    };
    big_button(t, "meeting-start-btn", label, t.green)
        .w_full()
        .h(48.0)
        .opacity(if blocked { 0.55 } else { 1.0 })
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            if !s.meeting_busy && !saving_blocks_start(s) {
                start_meeting(s, tx);
            }
        })
}

/// Python keeps these where Start was: the transcript, or the dashboard once it is shared.
fn live_buttons(s: &AppState, t: &Theme) -> El {
    let id = s.active_meeting_id.clone().unwrap_or_default();
    if !sharing(s) {
        return quiet_button(t, "mtg-copy-live", "Copy transcript", Some(&icons::COPY)).on_press(
            |s: &mut AppState, tx: &mut Tx| match s.selected_meeting.as_ref().map(build_reader_txt)
            {
                Some(words) => {
                    s.copy_text("mtg-copy-live", words, tx);
                    s.toast("Copied the transcript so far", ToastTone::Success, tx);
                }
                None => s.toast("Nothing has been said yet", ToastTone::Info, tx),
            },
        );
    }
    let guest_id = id.clone();
    row()
        .w_full()
        .gap(8.0)
        .child(
            quiet_button(t, "meeting-open-dash-live", "Open dashboard", None).on_press(
                move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.open_meeting_dashboard(id.clone());
                    }
                },
            ),
        )
        .child(
            quiet_button(t, "meeting-copy-guest-live", "Copy guest link", None).on_press(
                move |s: &mut AppState| {
                    if let Some(b) = s.backend.clone() {
                        b.copy_meeting_guest_link(guest_id.clone());
                    }
                },
            ),
        )
}

fn quiet_button(
    t: &Theme,
    key: &'static str,
    label: &'static str,
    mark: Option<&'static Icon>,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_h(40.0)
        .gap(6.0)
        .center()
        .radius(10.0)
        .fill(t.text.alpha(0.06))
        .border(1.0, t.border)
        .hover_fill(t.text.alpha(0.10))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .children(mark.map(|m| icon(m, 14.0).color(t.muted)))
        .child(
            text(label)
                .font(font(12.0, 600.0).lh(16.0))
                .color(t.text)
                .a11y_hidden(),
        )
}

/// Who can follow the meeting: this app alone, or anyone with the browser link.
fn audience(s: &AppState, t: &Theme) -> El {
    let shared = sharing(s);
    let choice = |key: &'static str, label: &'static str, mark: &'static Icon, share: bool| {
        let on = shared == share;
        let (fill, edge, words) = match (on, share) {
            (false, _) => (Color::TRANSPARENT, Color::TRANSPARENT, t.muted),
            (true, false) => (t.surface, t.border_strong, t.text),
            (true, true) => (
                blend(t.bg, t.accent, 0.16),
                t.accent.alpha(0.38),
                t.accent_soft,
            ),
        };
        row()
            .key(key)
            .role("radio")
            .label(label)
            .checked(on)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .grow(1.0)
            .h(28.0)
            .gap(5.0)
            .center()
            .radius(7.0)
            .fill(fill)
            .border(1.0, edge)
            .focus_ring(1.5, 0.0, t.focus_ring_color())
            .on_press(move |s: &mut AppState| {
                if sharing(s) != share
                    && let Some(b) = s.backend.clone()
                {
                    b.set_server_enabled("meeting_dashboard".to_string(), share);
                }
            })
            .child(icon(mark, 13.0).color(if share { t.icon_blue } else { t.muted }))
            .child(
                text(label)
                    .font(font(12.0, 600.0).lh(16.0))
                    .color(words)
                    .a11y_hidden(),
            )
    };
    col()
        .w_full()
        .gap(5.0)
        .child(
            row()
                .role("radiogroup")
                .label("Who can follow this meeting")
                .w_full()
                .padding(3.0)
                .gap(3.0)
                .radius(10.0)
                .fill(t.bg)
                .border(1.0, t.border)
                .child(choice("mtg-acc-private", "Just me", &icons::USER, false))
                .child(choice(
                    "mtg-acc-browser",
                    "Share in browser",
                    &icons::USERS,
                    true,
                )),
        )
        .child(
            text(if !shared {
                "Private in this app — no browser tab or server."
            } else if s.settings.meeting_dashboard_bind == "lan" {
                "Opens a browser link — guests join with no install."
            } else {
                "Opens in the browser on this computer only."
            })
            .font(font(11.0, 420.0).lh(15.0))
            .color(t.muted)
            .wrap()
            .w_full()
            .px(6.0),
        )
}

fn tiles(s: &AppState, t: &Theme) -> El {
    let speech = if s.settings.selected_backend == "remote" {
        "On the paired computer"
    } else if s.settings.speech_service_local {
        "On this PC"
    } else {
        "Online service"
    };
    let judging = s.set_deep.core_bool("typesafe_enabled", false);
    row()
        .w_full()
        .gap(8.0)
        .child(
            tile(
                t,
                "mtg-tile-speech",
                (&icons::MIC, t.icon_blue),
                ("Speech", speech),
                true,
            )
            .on_press(|s: &mut AppState| open_setup(s)),
        )
        .child(
            tile(
                t,
                "mtg-tile-pulses",
                (&icons::ZAP, t.icon_green),
                ("Live Pulses", if judging { "On" } else { "Off" }),
                judging,
            )
            .on_press(|s: &mut AppState| open_page(s, SettingsPage::MeetingJudge)),
        )
}

fn tile(
    t: &Theme,
    key: &'static str,
    (mark, tone): (&'static Icon, Color),
    (name, value): (&'static str, &'static str),
    on: bool,
) -> El {
    col()
        .key(key)
        .role("button")
        .label(format!("{name}: {value}"))
        .focusable(true)
        .cursor(Cursor::Pointer)
        .grow(1.0)
        .min_w(0.0)
        .px(11.0)
        .py(10.0)
        .radius(11.0)
        .fill(t.text.alpha(0.03))
        .border(1.0, t.border)
        .hover_fill(t.text.alpha(0.07))
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .child(
            row()
                .w_full()
                .justify_between()
                .center_y()
                .pb(8.0)
                .child(
                    el().size(26.0, 26.0)
                        .center()
                        .radius(7.0)
                        .fill(blend(t.surface, t.icon_green, 0.16))
                        .child(icon(mark, 15.0).color(tone)),
                )
                .child(
                    el().size(7.0, 7.0)
                        .radius(3.5)
                        .fill(if on { t.green } else { t.faint }),
                ),
        )
        .child(
            text(name)
                .font(font(12.0, 600.0).lh(17.0))
                .color(t.text)
                .a11y_hidden(),
        )
        .child(
            text(value)
                .font(font(11.0, 420.0).lh(15.0))
                .color(if on { t.muted } else { t.faint })
                .truncate()
                .a11y_hidden(),
        )
}

/// The note taker now: what this meeting runs with while it records, else the next one's choice.
fn chosen_note_taker(s: &AppState) -> NoteTakerChoice {
    if !is_live(s) || s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent {
        s.mtg_deep.note_taker
    } else if s.mtg_deep.live_insights_on {
        NoteTakerChoice::BuiltIn
    } else {
        NoteTakerChoice::None
    }
}

fn choose_note_taker(s: &mut AppState, choice: NoteTakerChoice) {
    if is_live(s) {
        if s.mtg_deep.note_taker == NoteTakerChoice::OwnAgent || choice == NoteTakerChoice::OwnAgent
        {
            return;
        }
        let insights = choice == NoteTakerChoice::BuiltIn;
        match (s.backend.clone(), s.active_meeting_id.clone()) {
            (Some(b), Some(id)) => b.set_meeting_insights_enabled(id, insights),
            _ => s.mtg_deep.live_insights_on = insights,
        }
        return;
    }
    s.mtg_deep.note_taker = choice;
    if choice == NoteTakerChoice::OwnAgent
        && let Some(b) = s.backend.clone()
    {
        b.get_meeting_agent_access();
    }
}

fn note_takers(s: &AppState, t: &Theme) -> El {
    let chosen = chosen_note_taker(s);
    // An agent joins or leaves only between meetings; the other two can change at any time.
    let locked = |choice: NoteTakerChoice| {
        is_live(s) && (choice == NoteTakerChoice::OwnAgent) != (chosen == NoteTakerChoice::OwnAgent)
    };
    let option = |key: &'static str, choice: NoteTakerChoice, title: &'static str| Choice {
        key,
        choice,
        title,
        on: chosen == choice,
        locked: locked(choice),
    };
    let agent = &s.mtg_deep.agent;
    let writes = agent.access.as_ref().is_some_and(|a| a.writes);
    let mut list = col()
        .role("radiogroup")
        .label("Who takes notes")
        .w_full()
        .gap(5.0)
        .child(note_taker(
            t,
            &option("mtg-nt-none", NoteTakerChoice::None, "No one"),
            "Recording and transcript only.",
            None,
            None,
        ))
        .child(note_taker(
            t,
            &option("mtg-nt-builtin", NoteTakerChoice::BuiltIn, "RustyWhisper"),
            "Live notes and a final report.",
            Some(
                card_link(t, "mtg-nt-model", &format!("{} ›", notes_model(s)))
                    .on_press(|s: &mut AppState| open_page(s, SettingsPage::MeetingInsights)),
            ),
            None,
        ))
        .child(note_taker(
            t,
            &option("mtg-nt-agent", NoteTakerChoice::OwnAgent, "My own agent"),
            if agent_ready(s) {
                "Connected. It can post notes."
            } else {
                "Claude Code, Codex or any MCP agent."
            },
            Some(
                card_link(
                    t,
                    "mtg-agent-copy-prompt",
                    if agent.copied {
                        "Copied"
                    } else {
                        "Copy prompt"
                    },
                )
                .on_press(copy_agent_prompt),
            ),
            Some(
                card_link(
                    t,
                    "mtg-agent-toggle-writes",
                    if writes { "Writes on" } else { "Allow writes" },
                )
                .on_press(toggle_agent_writes),
            ),
        ));
    if let Some(error) = &agent.error {
        list = list.child(
            text(error.clone())
                .font(font(11.0, 420.0).lh(15.0))
                .color(t.red_text)
                .wrap()
                .w_full()
                .px(4.0),
        );
    }
    list
}

struct Choice {
    key: &'static str,
    choice: NoteTakerChoice,
    title: &'static str,
    on: bool,
    locked: bool,
}

fn note_taker(
    t: &Theme,
    option: &Choice,
    detail: &'static str,
    link: Option<El>,
    second_link: Option<El>,
) -> El {
    let choice = option.choice;
    let mark = el().size(16.0, 16.0).radius(8.0);
    let mark = if option.on {
        mark.fill(Color::WHITE).border(5.0, t.accent)
    } else {
        mark.border(2.0, t.border_strong)
    };
    let title = text(option.title)
        .font(font(12.0, 600.0).lh(17.0))
        .color(if option.locked { t.faint } else { t.text })
        .truncate()
        .grow(1.0)
        .min_w(0.0)
        .a11y_hidden();
    let words = text(detail)
        .font(font(11.0, 420.0).lh(15.0))
        .color(if option.locked { t.faint } else { t.muted })
        .truncate()
        .grow(1.0)
        .min_w(0.0)
        .a11y_hidden();
    row()
        .key(option.key)
        .role("radio")
        .label(format!("{}. {detail}", option.title))
        .checked(option.on)
        .focusable(!option.locked)
        .w_full()
        .px(11.0)
        .py(6.0)
        .gap(9.0)
        .radius(11.0)
        .fill(if option.on {
            blend(t.surface, t.accent, 0.10)
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if option.on {
                t.accent.alpha(0.5)
            } else {
                t.border
            },
        )
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .on_press(move |s: &mut AppState| choose_note_taker(s, choice))
        .child(mark)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(title)
                        .children(link),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.0)
                        .center_y()
                        .child(words)
                        .children(second_link),
                ),
        )
}

fn card_link(t: &Theme, key: &'static str, label: &str) -> El {
    el().key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .cursor(Cursor::Pointer)
        .shrink_by(0.0)
        .max_w(150.0)
        .radius(4.0)
        .hover_brightness(1.2)
        .focus_ring(1.5, 1.0, t.focus_ring_color())
        .child(
            text(label)
                .font(font(11.0, 600.0).lh(15.0))
                .color(t.accent_soft)
                .truncate()
                .a11y_hidden(),
        )
}

/// The model that writes meeting notes, without its maker: "free" for "openrouter/free".
fn notes_model(s: &AppState) -> String {
    let model = s.settings.meeting_llm_model.trim();
    match model.rsplit('/').next() {
        None | Some("") => "Choose a model".to_string(),
        Some(name) => name.to_string(),
    }
}

/// The optional title and brief. Only a note taker reads the brief, so it hides without one.
fn brief(s: &AppState, t: &Theme) -> El {
    if s.mtg_deep.note_taker == NoteTakerChoice::None {
        return el();
    }
    let open = s.mtg_deep.brief_open;
    let head = row()
        .key("mtg-brief-toggle")
        .role("button")
        .label("Meeting brief")
        .focusable(true)
        .w_full()
        .px(11.0)
        .py(8.0)
        .center_y()
        .justify_between()
        .radius(10.0)
        .hover_fill(t.hover)
        .focus_ring(1.5, 0.0, t.focus_ring_color())
        .on_press(|s: &mut AppState| s.mtg_deep.brief_open = !s.mtg_deep.brief_open)
        .child(
            text(if open {
                "–  Meeting brief"
            } else {
                "+  Add meeting brief"
            })
            .font(font(12.0, 600.0).lh(16.0))
            .color(t.text)
            .a11y_hidden(),
        )
        .child(
            text("Optional")
                .font(font(11.0, 420.0).lh(15.0))
                .color(t.muted)
                .a11y_hidden(),
        );
    let drawer = col()
        .w_full()
        .radius(10.0)
        .fill(t.bg)
        .border(1.0, t.border)
        .child(head);
    if !open {
        return drawer;
    }
    drawer.child(
        col()
            .w_full()
            .px(11.0)
            .pb(11.0)
            .gap(8.0)
            .child(single_line_input(
                t,
                "meeting-title-input",
                "Meeting title",
                &s.meeting_title_input,
                |s| &mut s.meeting_title_input,
            ))
            .child(
                col()
                    .key("meeting-brief-input-box")
                    .w_full()
                    .h(74.0)
                    .padding(10.0)
                    .radius(9.0)
                    .fill(t.field)
                    .border(1.0, t.border)
                    .clip_rounded(9.0)
                    .scroll(ScrollSpec::default())
                    .child(
                        text_input(&s.mtg_deep.meeting_brief_input, font(12.5, 420.0).lh(18.0))
                            .key("meeting-brief-input")
                            .label("Meeting brief")
                            .w_full()
                            .color(t.text)
                            .placeholder("Goals, agenda, names to get right…", t.faint)
                            .on_edit(|s: &mut AppState| &mut s.mtg_deep.meeting_brief_input),
                    ),
            ),
    )
}

/// Returns to the meetings still being worked on after they were left to finish by themselves.
fn background_link(s: &AppState, t: &Theme) -> Option<El> {
    let shown = s.mtg_deep.finishing.as_ref().map(|f| f.id.as_str());
    let waiting: Vec<&UiMeetingSummary> = s
        .meetings
        .iter()
        .filter(|m| m.status == "processing" && shown != Some(m.id.as_str()))
        .collect();
    let first = (*waiting.first()?).clone();
    let label = match waiting.len() {
        1 => "1 meeting is finishing in the background".to_string(),
        n => format!("{n} meetings are finishing in the background"),
    };
    Some(
        link_button(t, "mtg-view-bg-progress", label).on_press(move |s: &mut AppState| {
            s.mtg_deep.background_dismissed.remove(&first.id);
            s.mtg_deep.finishing = Some(finishing_from(&first));
            s.select_meeting(first.id.clone());
        }),
    )
}

pub fn open_setup(s: &mut AppState) {
    if is_live(s) || s.meeting_busy || saving_blocks_start(s) {
        return;
    }
    s.mtg_deep.setup.reset_for_open(MeetingSetupMode::Review);
    match s.backend.clone() {
        Some(b) => b.open_meeting_setup(MeetingSetupMode::Review),
        None => s.mtg_deep.setup.phase = MeetingSetupPhase::Idle,
    }
}

/// The links at the foot of the column.
#[must_use]
pub fn footer(s: &AppState, t: &Theme) -> El {
    let link = |key: &'static str, label: &'static str| {
        el().key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .radius(4.0)
            .hover_brightness(1.2)
            .focus_ring(1.5, 2.0, t.focus_ring_color())
            .child(
                text(label)
                    .font(font(12.0, 600.0).lh(16.0))
                    .color(t.muted)
                    .a11y_hidden(),
            )
    };
    let idle = !is_live(s) && !s.meeting_busy && !saving_blocks_start(s);
    row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(
            link("mtg-open-setup-wizard", "Meeting setup  →")
                .opacity(if idle { 1.0 } else { 0.5 })
                .on_press(|s: &mut AppState| open_setup(s)),
        )
        .child(el().grow(1.0))
        .children((s.settings.developer_mode && idle).then(|| {
            link("meeting-load-demo", "Demo").on_press(crate::pages::meeting::load_demo_meeting)
        }))
        .child(
            icon_button(
                t,
                "mtg-more",
                "More meeting options",
                &icons::DOTS,
                t.muted,
                24.0,
            )
            .on_press(|s: &mut AppState| s.open_menu(DropdownMenu::MeetingMore, "mtg-more")),
        )
}

/// The whole column as a card: controls that scroll, and the links pinned under them.
#[must_use]
pub fn column_card(s: &AppState, t: &Theme) -> El {
    card(t)
        .radius(14.0)
        .padding(0.0)
        .gap(0.0)
        .child(
            col()
                .key("meeting-left-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(rune::ScrollSpec::default())
                .child(col().w_full().px(16.0).pt(16.0).child(controls(s, t))),
        )
        .child(footer(s, t).px(16.0).pt(10.0).pb(12.0))
}
