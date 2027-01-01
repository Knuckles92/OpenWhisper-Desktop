//! The Settings window: search on top, the pages by chapter at the left, and the open page.

use crate::icons;
use crate::pages::extra_modals::edit_profile_state;
use crate::pages::settings_kit::Kit;
use crate::pages::{settings_editors, settings_meeting, settings_pages};
use crate::state::{AppState, SettingsPage};
use crate::theme::{Theme, blend, font};
use crate::widgets::{badge, pill_button, rule, scroll_area};
use rune::{
    Color, Cursor, El, Icon, ScrollSpec, TextEdit, Tx, col, el, icon, row, text, text_input,
};

const RAIL_WIDTH: f32 = 258.0;
/// Narrower than this, the pages move from the rail to a strip across the top.
const RAIL_BREAKPOINT: f32 = 780.0;

struct Chapter {
    name: &'static str,
    mark: &'static Icon,
    pages: &'static [SettingsPage],
}

const CHAPTERS: [Chapter; 6] = [
    Chapter {
        name: "Dictation",
        mark: &icons::MIC,
        pages: &[
            SettingsPage::Recording,
            SettingsPage::VoiceModel,
            SettingsPage::Cleanup,
            SettingsPage::RemoteEngine,
            SettingsPage::Walkthroughs,
        ],
    },
    Chapter {
        name: "Personalize",
        mark: &icons::WAND_SPARKLES,
        pages: &[
            SettingsPage::Dictionary,
            SettingsPage::Snippets,
            SettingsPage::Styles,
            SettingsPage::Rules,
            SettingsPage::Profiles,
            SettingsPage::Commands,
        ],
    },
    Chapter {
        name: "Automate",
        mark: &icons::ZAP,
        pages: &[
            SettingsPage::Actions,
            SettingsPage::Hooks,
            SettingsPage::Plugins,
            SettingsPage::Mcp,
        ],
    },
    Chapter {
        name: "Meeting Mode",
        mark: &icons::USERS,
        pages: &[
            SettingsPage::MeetingVoice,
            SettingsPage::MeetingCalls,
            SettingsPage::MeetingInsights,
            SettingsPage::MeetingJudge,
            SettingsPage::MeetingAfter,
            SettingsPage::MeetingDashboard,
        ],
    },
    Chapter {
        name: "Models & storage",
        mark: &icons::DOWNLOAD,
        pages: &[
            SettingsPage::Models,
            SettingsPage::Folders,
            SettingsPage::HostMode,
            SettingsPage::Backup,
        ],
    },
    Chapter {
        name: "App",
        mark: &icons::SLIDERS_HORIZONTAL,
        pages: &[
            SettingsPage::General,
            SettingsPage::Appearance,
            SettingsPage::Hotkeys,
            SettingsPage::ApiKeys,
            SettingsPage::About,
            SettingsPage::Developer,
        ],
    },
];

/// A page's name in the rail, what its heading says about it, and more words that find it.
const fn words(page: SettingsPage) -> [&'static str; 3] {
    match page {
        SettingsPage::Home => [
            "Home",
            "Your everyday settings, and where your words go. Everything else is in the sidebar.",
            "overview privacy where my words go",
        ],
        SettingsPage::Recording => [
            "Recording",
            "Microphone, recording sounds, live preview, and saved audio retention.",
            "preferred microphone backup unplugged test level real-time transcription preview streaming cancel system audio echo noise silence vad sounds beep keep recordings retention count folder size delete history",
        ],
        SettingsPage::VoiceModel => [
            "Voice model",
            "The transcription engine used by Quick Record, hotkey dictation, and uploaded files.",
            "speech recognition engine parakeet whisper cohere qwen nemotron remote device gpu cuda vulkan cpu language transcript style verbatim filler",
        ],
        SettingsPage::Cleanup => [
            "AI cleanup",
            "Rewrite a finished dictation with a language model, together with your learned rules.",
            "llm level light medium high custom prompt thinking reasoning provider model agent claude code codex opencode openai anthropic gemini ollama endpoint local server",
        ],
        SettingsPage::RemoteEngine => [
            "Remote engine",
            "Let a faster computer do the work, or share this one with computers you pair.",
            "host pair code invite lan tailscale jobs share clients",
        ],
        SettingsPage::Walkthroughs => [
            "Walkthroughs",
            "Talk while you take screenshots, then paste one document into your agent: its shortcuts, how the document looks, and the optional AI write-up.",
            "screenshot capture snap delay copy format pdf word markdown agent title paper size letter a4 captions details about write-up instructions notes redact edges tray",
        ],
        SettingsPage::Dictionary => [
            "Dictionary",
            "Names, jargon, and spellings RustyWhisper should get right every time.",
            "vocabulary words sounds like star steer learn corrections",
        ],
        SettingsPage::Snippets => [
            "Snippets",
            "Say a short phrase to insert saved text or fill in variables.",
            "trigger expand template text",
        ],
        SettingsPage::Styles => [
            "Apps & styles",
            "Know which app you're dictating into, and write in a tone that fits it.",
            "tone formal casual very casual email work personal cursor text exclude never read password",
        ],
        SettingsPage::Rules => [
            "Learned rules",
            "Teach RustyWhisper your preferred spellings, terminology, and formatting. Applied whenever AI cleanup runs.",
            "cleanup rule teach instruction",
        ],
        SettingsPage::Profiles => [
            "Profiles",
            "Turn a recording into a support ticket, email, or your own format.",
            "cleanup profile format shortcut",
        ],
        SettingsPage::Commands => [
            "Commands",
            "Rewrite selected text by voice, and keep the rewrites you use often.",
            "command mode transform rewrite polish concise grammar selection",
        ],
        SettingsPage::Actions => [
            "Actions",
            "Send what you say somewhere other than the cursor: a chat, your agent, or your own tools.",
            "agent hotkey route by voice webhook program url",
        ],
        SettingsPage::Hooks => [
            "Hooks",
            "Tell your own tools when you dictate, and let them change the words before they're pasted.",
            "webhook program text filter event secret",
        ],
        SettingsPage::Plugins => [
            "Plugins (beta)",
            "Let plugins edit dictation or respond to events like a meeting ending.",
            "python github file extension",
        ],
        SettingsPage::Mcp => [
            "API & MCP",
            "Let agents and your own programs read history, follow live events and run actions.",
            "server claude cursor chatgpt token permissions live api events",
        ],
        SettingsPage::MeetingVoice => [
            "Voice & speakers",
            "The speech engine for live captions and the optional end-of-meeting re-transcription: dictation's, or one of its own. Applies to your next meeting.",
            "meeting speech engine spoken language speaker identification diarization wespeaker quick record private shared mute",
        ],
        SettingsPage::MeetingCalls => [
            "Call detection",
            "Choose how to start recording detected calls, whether to stop automatically after calls, and when to show reminders for long meetings.",
            "zoom teams meet slack discord webex auto stop check-in reminder",
        ],
        SettingsPage::MeetingInsights => [
            "Intelligence",
            "The notes agent for Meeting Mode, and what it may search. Nothing is sent until you turn on AI insights for a meeting.",
            "notes agent insights model claude code codex mcp backup reasoning effort past transcripts knowledge folder obsidian vault",
        ],
        SettingsPage::MeetingJudge => [
            "Fast judgments",
            "Optional checks by Jev, OpenAI Decisions, or your own text model. Each feature describes the text it shares.",
            "typesafe live checks topic changes spoken instructions citation semantic history search open questions radar highlight pulses judge",
        ],
        SettingsPage::MeetingAfter => [
            "After the meeting",
            "Steps that run after End, once live captions have finished.",
            "re-transcribe clean up transcript final report ribbon brief signal review uncertain insights delete meeting",
        ],
        SettingsPage::MeetingDashboard => [
            "Dashboard",
            "Who can open the live meeting dashboard, and on which port.",
            "browser sharing local network lan localhost port guest link",
        ],
        SettingsPage::Models => [
            "Models & engines",
            "Speech models, inference engines, and hardware preferences.",
            "download install custom model component runtime offline missing model hugging face",
        ],
        SettingsPage::Folders => [
            "Save folders",
            "Choose where local recordings, meetings, and walkthroughs are saved.",
            "storage location disk move",
        ],
        SettingsPage::HostMode => [
            "Host Mode",
            "Clients, stored folders, disk fullness, and storage limits when sharing this computer.",
            "host paired clients limits records names",
        ],
        SettingsPage::Backup => [
            "Backup & restore",
            "Save a local copy of your data or inspect a backup before restoring it.",
            "schedule daily weekly import openwhisper data",
        ],
        SettingsPage::General => [
            "General",
            "How finished transcriptions leave the app and how the window behaves when you close it.",
            "paste clipboard copy restore tray minimize launch at login updates beta restart",
        ],
        SettingsPage::Appearance => [
            "Appearance",
            "Theme, text size, and how the overlay near your pointer looks while you dictate.",
            "dark light accent color font size overlay look bars ribbon wave aurora pulse dots fish fizz classic hide preview layout",
        ],
        SettingsPage::Hotkeys => [
            "Hotkeys",
            "Every global shortcut in one place, including the ones you give your profiles, transforms and actions.",
            "shortcut key push and hold toggle hands-free cancel scratchpad language paste original",
        ],
        SettingsPage::ApiKeys => [
            "API keys",
            "Credentials for cloud providers and custom endpoints. Saved keys live in your operating system's credential manager, never in the settings file.",
            "openai openrouter anthropic gemini groq typesafe secret credential verify",
        ],
        SettingsPage::About => [
            "About & diagnostics",
            "This version, where its files are, and its logs.",
            "version paths logs export reset settings details system",
        ],
        SettingsPage::Developer => [
            "Developer options",
            "Meeting re-transcription and developer tools.",
            "developer mode demo capture own windows",
        ],
    }
}

/// What a page is set to now, for the line under its name.
fn value(s: &AppState, page: SettingsPage) -> String {
    let st = &s.settings;
    let count = |n: usize, none: &str, one: &str, many: &str| match n {
        0 => none.to_owned(),
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    let on = |on: bool| if on { "On" } else { "Off" }.to_owned();
    match page {
        SettingsPage::Recording => settings_pages::microphone_name(s),
        SettingsPage::VoiceModel | SettingsPage::MeetingVoice => {
            let model = s
                .models
                .iter()
                .find(|m| m.id == st.selected_model_id)
                .map_or(st.selected_model_id.as_str(), |m| m.name.as_str());
            if page == SettingsPage::MeetingVoice && s.set_deep.core_on("meeting_speech_separate") {
                "Its own engine".into()
            } else if page == SettingsPage::MeetingVoice {
                "Same as dictation".into()
            } else if st.selected_backend == "remote" {
                st.remote_paired_host
                    .clone()
                    .unwrap_or_else(|| "Remote computer".into())
            } else {
                model.to_owned()
            }
        }
        SettingsPage::Cleanup => {
            if st.cleanup_enabled {
                settings_pages::level_name(st).to_owned()
            } else {
                "Off".into()
            }
        }
        SettingsPage::RemoteEngine => st.remote_paired_host.clone().unwrap_or_default(),
        SettingsPage::Walkthroughs => if st.walkthrough_ai_writeup {
            "AI write-up"
        } else {
            "As spoken"
        }
        .into(),
        SettingsPage::Dictionary => count(s.dictionary.len(), "No words yet", "word", "words"),
        SettingsPage::Snippets => count(s.snippets.len(), "None yet", "snippet", "snippets"),
        SettingsPage::Styles => {
            if st.cleanup_enabled {
                on(s.set_deep.core_on("app_styles_enabled"))
            } else {
                "Needs AI cleanup".into()
            }
        }
        SettingsPage::Rules => count(s.cleanup_rules.len(), "No rules", "rule", "rules"),
        SettingsPage::Profiles => count(s.profiles.len(), "None yet", "profile", "profiles"),
        SettingsPage::Commands => format!(
            "{} · {}",
            if st.command_mode_hotkey.is_empty() {
                "No shortcut"
            } else {
                &st.command_mode_hotkey
            },
            count(
                s.set_deep.transforms.len(),
                "no transforms",
                "transform",
                "transforms"
            )
        ),
        SettingsPage::Actions => count(s.automation_actions.len(), "None yet", "action", "actions"),
        SettingsPage::Hooks => count(
            s.hooks_state
                .as_ref()
                .map_or(0, |h| h.webhooks.len() + h.programs.len() + h.filters.len()),
            "None yet",
            "hook",
            "hooks",
        ),
        SettingsPage::Plugins => count(
            s.plugins_state.as_ref().map_or(0, |p| p.plugins.len()),
            "None yet",
            "plugin",
            "plugins",
        ),
        SettingsPage::Mcp => on(s
            .server_statuses
            .as_ref()
            .is_some_and(|all| all.mcp_server.running)),
        SettingsPage::MeetingCalls => match s.set_deep.core_str("meeting_call_detection_policy") {
            "always_record" => "Record automatically",
            "dont_offer" => "Don't offer",
            _ => "Ask each time",
        }
        .into(),
        SettingsPage::MeetingInsights => settings_meeting::note_taker_name(s),
        SettingsPage::MeetingJudge => on(s.set_deep.core_on("typesafe_enabled")),
        SettingsPage::MeetingAfter => {
            if s.set_deep.core_on("meeting_end_report") {
                "Final report".into()
            } else {
                "No report".into()
            }
        }
        SettingsPage::MeetingDashboard => {
            if st.meeting_dashboard_bind == "lan" {
                "Local network".into()
            } else {
                "This computer".into()
            }
        }
        SettingsPage::Models => format!(
            "{} of {} on this computer",
            s.models.iter().filter(|m| m.installed).count(),
            s.models.len()
        ),
        SettingsPage::Backup => match s.backup_status.as_ref().map(|b| b.frequency) {
            Some(ow_db::BackupFrequency::Daily) => "Daily",
            Some(ow_db::BackupFrequency::Weekly) => "Weekly",
            _ => "Automatic backups off",
        }
        .into(),
        SettingsPage::HostMode => on(s
            .remote_status
            .as_ref()
            .is_some_and(|remote| remote.host_mode_enabled)),
        SettingsPage::General => if st.auto_paste {
            "Pastes for you"
        } else {
            "Copies only"
        }
        .into(),
        SettingsPage::Appearance => format!(
            "{} · {}",
            settings_pages::theme_name(st),
            crate::looks::look_label(s.look)
        ),
        SettingsPage::Hotkeys => {
            if !st.global_hotkeys_enabled {
                "Off".into()
            } else if st.record_toggle_hotkey.is_empty() {
                "No record hotkey".into()
            } else {
                st.record_toggle_hotkey.clone()
            }
        }
        SettingsPage::ApiKeys => count(
            s.api_keys.iter().filter(|k| k.configured).count(),
            "None saved",
            "saved",
            "saved",
        ),
        SettingsPage::About => format!("Version {}", env!("CARGO_PKG_VERSION")),
        SettingsPage::Developer => on(st.developer_mode),
        SettingsPage::Home | SettingsPage::Folders => String::new(),
    }
}

fn chapter_of(page: SettingsPage) -> Option<&'static Chapter> {
    CHAPTERS
        .iter()
        .find(|chapter| chapter.pages.contains(&page))
}

/// Shows Settings at `page`, coming back from the compact window first.
pub fn open_page(s: &mut AppState, page: SettingsPage) {
    if s.window_mode != crate::app_models::WindowMode::Normal {
        s.switch_window_mode(crate::app_models::WindowMode::Normal);
    }
    s.settings_query = TextEdit::new("");
    s.settings_open = true;
    s.settings_page = page;
    s.menu = None;
    s.set_deep.review_consent_open = false;
    // Shows the page in the list again, even if its chapter was folded while it was open.
    s.set_deep.revealed_page = None;
    s.set_deep.walkthrough_title_input = TextEdit::new(s.set_deep.core_str("walkthrough_title"));
    s.set_deep.walkthrough_instructions_input =
        TextEdit::new(s.set_deep.core_str("walkthrough_write_up_instructions"));
    super::settings_meeting::load_models(s);
    match page {
        SettingsPage::Snippets => {
            let first = s.snippets.first().cloned();
            settings_editors::open_snippet(s, first.as_ref());
        }
        SettingsPage::Commands => {
            let first = s.set_deep.transforms.first().cloned();
            settings_editors::open_transform(s, first.as_ref());
        }
        _ => {}
    }
    refresh(s, page);
}

/// Asks for whatever `page` shows that may have changed since it was last open.
fn refresh(s: &mut AppState, page: SettingsPage) {
    let Some(b) = s.backend.clone() else {
        return;
    };
    b.refresh_core_settings();
    match page {
        SettingsPage::Home => b.refresh_settings_deep_all(s.set_deep.mcp_format.setup_kind()),
        SettingsPage::Recording
        | SettingsPage::VoiceModel
        | SettingsPage::MeetingVoice
        | SettingsPage::Models => {
            b.refresh_models_and_runtime();
            b.list_custom_speech_models();
            b.refresh_download_profiles();
            b.refresh_components();
            b.get_speaker_setup();
        }
        SettingsPage::Cleanup | SettingsPage::MeetingJudge => {
            s.set_deep
                .sync_runner_from_settings(&s.settings.cleanup_provider, &s.settings.cleanup_model);
            b.list_text_endpoints();
            b.refresh_fast_judge();
        }
        SettingsPage::Commands => b.list_transforms(),
        SettingsPage::Hotkeys => {
            b.list_transforms();
            b.action_library();
        }
        SettingsPage::Actions => {
            b.action_library();
            b.refresh_voice_routing_status();
        }
        SettingsPage::Hooks => b.get_hooks(),
        SettingsPage::Plugins => b.get_plugins(),
        SettingsPage::Mcp => {
            b.preview_mcp_setup(s.set_deep.mcp_format.setup_kind());
            b.refresh_mcp_connections();
        }
        SettingsPage::RemoteEngine | SettingsPage::HostMode => {
            b.refresh_remote_settings_bundle(s.settings.remote_paired_host.is_some());
        }
        SettingsPage::Folders => b.refresh_save_folders(),
        SettingsPage::Backup => b.refresh_backup_deep(),
        SettingsPage::About => b.get_app_info(),
        _ => {}
    }
}

fn close(s: &mut AppState) {
    s.settings_open = false;
    s.settings_query = TextEdit::new("");
    if let Some(b) = s.backend.clone() {
        b.set_hotkey_capture(false);
    }
}

/// Unfolds the open page's chapter and brings the page into view in the list of pages, once for
/// each page opened, so that a page reached from search or a link shows where it is. Closing
/// Settings folds every chapter again.
pub fn reveal_open_page(s: &mut AppState, tx: &mut Tx) {
    if !s.settings_open {
        s.set_deep.revealed_page = None;
        s.set_deep.expanded_chapters.clear();
        return;
    }
    if s.set_deep.revealed_page == Some(s.settings_page) {
        return;
    }
    s.set_deep.revealed_page = Some(s.settings_page);
    if let Some(chapter) = chapter_of(s.settings_page) {
        s.set_deep.expanded_chapters.insert(chapter.name);
    }
    let name = match s.settings_page {
        SettingsPage::Home => "home",
        page => words(page)[0],
    };
    // Only one of the two lists is on screen, whichever fits the window.
    tx.scroll_into_view(format!("set-nav-{name}"));
    tx.scroll_into_view(format!("cnav-{name}"));
}

/// Settings, filling everything under the title bar.
#[must_use]
pub fn view(s: &AppState, t: &Theme, [w, _]: [f32; 2]) -> El {
    let railed = w >= RAIL_BREAKPOINT;
    let kit = Kit {
        s,
        t,
        wide: w >= 940.0,
    };
    let query = s.settings_query.text.trim().to_lowercase();
    let searching = !query.is_empty();
    let page = s.settings_page;
    let (chapter, title, about) = if searching {
        (
            "Settings",
            "Search",
            "Settings, models, profiles and actions that match.",
        )
    } else {
        let [name, about, _] = words(page);
        (chapter_of(page).map_or("Settings", |c| c.name), name, about)
    };
    let shown = if searching {
        results(&kit, &query)
    } else {
        settings_pages::page(&kit, page)
    };
    let side = if railed { 34.0 } else { 18.0 };
    let stage = col()
        .key("settings-stage")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(
            col()
                .w_full()
                .px(side)
                .pt(16.0)
                .child(
                    text(chapter.to_uppercase())
                        .label(chapter)
                        .font(font(10.5, 700.0).lh(14.0))
                        .color(t.faint),
                )
                .child(
                    text(title)
                        .key("settings-title")
                        .font(font(20.0, 700.0).lh(28.0))
                        .color(t.text),
                )
                .child(
                    text(about)
                        .font(font(13.0, 440.0).lh(18.0))
                        .color(t.muted)
                        .wrap()
                        .w_full(),
                )
                .child(rule(t).mt(8.0)),
        )
        .child(
            scroll_area(
                format!("settings-body-{title}"),
                shown
                    .w_full()
                    .gap(12.0)
                    .pt(14.0)
                    .pb(18.0)
                    .pl(side)
                    .pr(side + 6.0),
            )
            .grow(1.0)
            .min_h(0.0)
            .w_full(),
        )
        .child(
            row()
                .w_full()
                .h(68.0)
                .shrink_by(0.0)
                .px(side)
                .center_y()
                .justify_between()
                .child(
                    text(match s.settings_page {
                        SettingsPage::Snippets
                        | SettingsPage::Profiles
                        | SettingsPage::Commands
                        | SettingsPage::Actions
                        | SettingsPage::Hooks => "Use Save on this page to keep edits",
                        _ => "Changes save automatically",
                    })
                    .font(font(11.5, 440.0).lh(16.0))
                    .color(t.faint),
                )
                .child(
                    pill_button(t, "settings-done", "Done", None, false)
                        .size(110.0, 38.0)
                        .on_press(close),
                ),
        );

    let body = if railed {
        row()
            .child(rail(s, t))
            .child(el().w(1.0).h_full().fill(t.border))
    } else {
        col().child(strip(s, t)).child(rule(t))
    };
    col()
        .key("settings-dialog")
        .role("main")
        .label("Settings")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .fill(t.bg)
        .child(top_bar(s, t, railed))
        .child(rule(t))
        .child(body.w_full().grow(1.0).min_h(0.0).child(stage))
}

fn top_bar(s: &AppState, t: &Theme, railed: bool) -> El {
    let search = row()
        .key("settings-search-box")
        .w(420.0)
        .min_w(0.0)
        .h(36.0)
        .pl(12.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .clip_rounded(8.0)
        .fill(t.field)
        .border(1.0, t.border_strong)
        .focus_within_ring(2.0, -1.0, t.focus_ring_color())
        .child(icon(&icons::SEARCH, 15.0).color(t.muted).a11y_hidden())
        .child(
            text_input(&s.settings_query, font(13.0, 440.0).lh(20.0))
                .key("settings-search")
                .label("Search settings")
                .single_line()
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .color(t.text)
                .placeholder("Search every setting, model and help note", t.muted)
                .on_edit(|s: &mut AppState| &mut s.settings_query),
        )
        .child(
            row()
                .h_full()
                .px(8.0)
                .center()
                .fill(t.border)
                .a11y_hidden()
                .child(
                    text(if cfg!(target_os = "macos") {
                        "⌘K"
                    } else {
                        "Ctrl+K"
                    })
                    .font(font(10.5, 600.0).lh(14.0))
                    .color(t.muted),
                ),
        );
    let mut bar = row()
        .w_full()
        .h(64.0)
        .shrink_by(0.0)
        .px(20.0)
        .gap(24.0)
        .center_y()
        .justify_between()
        .fill(t.rail);
    if railed {
        bar = bar.child(
            row()
                .gap(10.0)
                .center_y()
                .shrink_by(0.0)
                .child(
                    el().size(32.0, 32.0)
                        .center()
                        .radius(8.0)
                        .gradient(Color::srgb(0x2f9bff), Color::srgb(0x5ab8ff))
                        .child(icon(&icons::MIC, 20.0).color(Color::WHITE).a11y_hidden()),
                )
                .child(
                    text("RustyWhisper")
                        .font(font(17.0, 700.0).lh(22.0))
                        .color(t.text),
                )
                .child(
                    text("Settings")
                        .ml(15.0)
                        .font(font(13.0, 500.0).lh(18.0))
                        .color(t.muted),
                ),
        );
    }
    bar.child(search)
}

/// The pages by chapter, each with what it is set to.
fn rail(s: &AppState, t: &Theme) -> El {
    let searching = !s.settings_query.text.trim().is_empty();
    let is_open = |page| !searching && s.settings_page == page;
    let lit = blend(t.rail, t.accent, 0.14);
    let head = |key: String, name: &str, mark: &'static Icon, on: bool| {
        row()
            .key(key)
            .label(name)
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .h(35.0)
            .px(9.0)
            .gap(11.0)
            .center_y()
            .radius(8.0)
            .fill(if on { lit } else { Color::TRANSPARENT })
            .border(1.0, if on { t.accent } else { Color::TRANSPARENT })
            .hover_fill(if on { lit } else { t.hover })
            .focus_ring(2.0, 0.0, t.focus_ring_color())
            .child(
                icon(mark, 16.0)
                    .color(icons::tint(t, mark, t.muted))
                    .a11y_hidden(),
            )
            .child(
                text(name)
                    .font(font(13.0, 600.0).lh(18.0))
                    .color(if on { t.text } else { t.body })
                    .grow(1.0)
                    .a11y_hidden(),
            )
    };
    let mut list = col()
        .key("settings-nav-scroll")
        .w(RAIL_WIDTH)
        .shrink_by(0.0)
        .h_full()
        .fill(t.rail)
        .px(11.0)
        .py(12.0)
        .scroll(ScrollSpec::default())
        .child(
            head(
                "set-nav-home".into(),
                "Home",
                &icons::HOUSE,
                is_open(SettingsPage::Home),
            )
            .role("tab")
            .a11y_selected(is_open(SettingsPage::Home))
            .on_press(|s: &mut AppState| open_page(s, SettingsPage::Home)),
        );
    for chapter in &CHAPTERS {
        let name = chapter.name;
        let folded = !s.set_deep.expanded_chapters.contains(name);
        let holds_open = !searching && chapter.pages.contains(&s.settings_page);
        list = list.child(
            head(format!("set-chap-{name}"), name, chapter.mark, holds_open)
                .role("button")
                .expanded(!folded)
                .on_press(move |s: &mut AppState| {
                    if !s.set_deep.expanded_chapters.remove(name) {
                        s.set_deep.expanded_chapters.insert(name);
                    }
                })
                .child(
                    icon(
                        if folded {
                            &icons::CHEVRON_RIGHT
                        } else {
                            &icons::CHEVRON_DOWN
                        },
                        12.0,
                    )
                    .color(t.faint)
                    .a11y_hidden(),
                ),
        );
        if folded {
            continue;
        }
        let mut pages = col().w_full().pl(18.0).pb(6.0);
        for &page in chapter.pages {
            let on = is_open(page);
            let name = words(page)[0];
            let now = value(s, page);
            pages = pages.child(
                row()
                    .key(format!("set-nav-{name}"))
                    .role("tab")
                    .label(name)
                    .a11y_selected(on)
                    .focusable(true)
                    .cursor(Cursor::Pointer)
                    .w_full()
                    .focus_ring(2.0, 0.0, t.focus_ring_color())
                    .on_press(move |s: &mut AppState| open_page(s, page))
                    .child(
                        el().w(2.0)
                            .h_full()
                            .fill(if on { t.accent } else { t.border }),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .ml(9.0)
                            .pl(8.0)
                            .py(6.0)
                            .radius(6.0)
                            .hover_fill(t.hover)
                            .child(
                                text(name)
                                    .font(font(13.0, 600.0).lh(17.0))
                                    .color(if on { t.accent_soft } else { t.text })
                                    .truncate(),
                            )
                            .children((!now.is_empty()).then(|| {
                                text(now)
                                    .font(font(11.0, 440.0).lh(16.0))
                                    .color(t.faint)
                                    .truncate()
                            })),
                    ),
            );
        }
        list = list.child(pages);
    }
    list
}

/// The same pages in a strip, for a narrow window.
fn strip(s: &AppState, t: &Theme) -> El {
    let button = |key: String, page: SettingsPage| {
        pill_button(t, key, words(page)[0], None, s.settings_page == page)
            .shrink_by(0.0)
            .scroll_margin(12.0)
            .on_press(move |s: &mut AppState| open_page(s, page))
    };
    CHAPTERS.iter().flat_map(|chapter| chapter.pages).fold(
        row()
            .key("settings-tabs")
            .w_full()
            .shrink_by(0.0)
            .px(12.0)
            .py(8.0)
            .gap(6.0)
            .fill(t.rail)
            .scroll_x()
            .scroll_mouse_drag(true)
            .child(button("cnav-home".into(), SettingsPage::Home)),
        |strip, page| strip.child(button(format!("cnav-{}", words(*page)[0]), *page)),
    )
}

/// Everything that matches the search: pages, speech models, profiles and actions.
fn results(kit: &Kit, query: &str) -> El {
    let t = kit.t;
    let found = |key: String,
                 kind: &'static str,
                 name: String,
                 about: String,
                 open: Box<dyn Fn(&mut AppState)>| {
        row()
            .key(key)
            .role("button")
            .label(name.clone())
            .focusable(true)
            .cursor(Cursor::Pointer)
            .w_full()
            .px(15.0)
            .py(11.0)
            .gap(12.0)
            .center_y()
            .radius(12.0)
            .fill(t.surface)
            .border(1.0, t.border)
            .hover_fill(t.hover)
            .focus_ring(2.0, 0.0, t.focus_ring_color())
            .on_press(move |s: &mut AppState| open(s))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(1.0)
                    .child(text(name).font(font(13.0, 600.0).lh(17.0)).color(t.text))
                    .child(
                        text(about)
                            .font(font(12.0, 420.0).lh(16.0))
                            .color(t.muted)
                            .truncate(),
                    ),
            )
            .child(badge(kind, t.muted, t.field))
            .child(icon(&icons::CHEVRON_RIGHT, 14.0).color(t.muted))
    };
    let has = |words: &str| words.to_lowercase().contains(query);
    // A page matches when it holds every word of the search, wherever each one is.
    let page_has = |page: SettingsPage, chapter: &str| {
        let all = format!("{chapter} {}", words(page).join(" ")).to_lowercase();
        query.split_whitespace().all(|word| all.contains(word))
    };
    let mut hits = Vec::new();
    for chapter in &CHAPTERS {
        for &page in chapter.pages {
            if page_has(page, chapter.name) {
                let [name, about, _] = words(page);
                hits.push(found(
                    format!("sfind-{name}"),
                    chapter.name,
                    name.into(),
                    about.into(),
                    Box::new(move |s| open_page(s, page)),
                ));
            }
        }
    }
    for model in &kit.s.models {
        if has(&model.name) || has(&model.id) || has(&model.family) {
            hits.push(found(
                format!("sfind-mod-{}", model.id),
                "Model",
                model.name.clone(),
                model.description.clone(),
                Box::new(|s| open_page(s, SettingsPage::Models)),
            ));
        }
    }
    for profile in &kit.s.profiles {
        if has(&profile.name) || has(&profile.instructions) {
            let edited = profile.clone();
            hits.push(found(
                format!("sfind-prof-{}", profile.id),
                "Profile",
                profile.name.clone(),
                profile.instructions.clone(),
                Box::new(move |s| {
                    s.settings_query = TextEdit::new("");
                    s.profile_editor = Some(edit_profile_state(&edited));
                }),
            ));
        }
    }
    for action in &kit.s.automation_actions {
        if has(&action.name) || has(&action.voice_trigger) {
            hits.push(found(
                format!("sfind-act-{}", action.id),
                "Action",
                action.name.clone(),
                action.voice_trigger.clone(),
                Box::new(|s| open_page(s, SettingsPage::Actions)),
            ));
        }
    }
    if hits.is_empty() {
        return col().child(kit.note("Nothing matches. Try another word."));
    }
    col().children(hits)
}
