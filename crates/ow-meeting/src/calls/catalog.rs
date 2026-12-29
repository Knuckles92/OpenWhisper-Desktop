//! Known call apps, browsers and call sites, and matching a microphone user to a call.
//!
//! The tables are OpenWhisper's (`meeting/call_detection/catalog.py`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Lowercase executable, bundle or package name to the app's canonical ID.
const ALIASES: &[(&str, &str)] = &[
    ("us.zoom.xos", "us.zoom.xos"),
    ("us.zoom.videomeetings", "us.zoom.xos"),
    ("zoom", "us.zoom.xos"),
    ("zoom.exe", "us.zoom.xos"),
    ("zoom.us", "us.zoom.xos"),
    ("cpthost.exe", "us.zoom.xos"),
    ("com.microsoft.teams2", "com.microsoft.teams2"),
    ("com.microsoft.teams", "com.microsoft.teams2"),
    ("ms-teams", "com.microsoft.teams2"),
    ("ms-teams.exe", "com.microsoft.teams2"),
    ("teams", "com.microsoft.teams2"),
    ("teams.exe", "com.microsoft.teams2"),
    ("teams-for-linux", "com.microsoft.teams2"),
    ("com.tinyspeck.slackmacgap", "com.tinyspeck.slackmacgap"),
    ("slack", "com.tinyspeck.slackmacgap"),
    ("slack.exe", "com.tinyspeck.slackmacgap"),
    ("com.hnc.discord", "com.hnc.Discord"),
    ("discord", "com.hnc.Discord"),
    ("discord.exe", "com.hnc.Discord"),
    ("discordptb", "com.hnc.Discord"),
    ("discordptb.exe", "com.hnc.Discord"),
    ("discordcanary", "com.hnc.Discord"),
    ("discordcanary.exe", "com.hnc.Discord"),
    ("vesktop", "com.hnc.Discord"),
    ("vesktop.exe", "com.hnc.Discord"),
    ("com.apple.facetime", "com.apple.FaceTime"),
    ("com.apple.avconferenced", "com.apple.FaceTime"),
    ("net.whatsapp.whatsapp", "net.whatsapp.WhatsApp"),
    ("whatsapp", "net.whatsapp.WhatsApp"),
    ("whatsapp.exe", "net.whatsapp.WhatsApp"),
    ("whatsapp.root.exe", "net.whatsapp.WhatsApp"),
    ("com.cisco.webexmeetingsapp", "com.cisco.webexmeetingsapp"),
    ("com.cisco.webex.meetings", "com.cisco.webexmeetingsapp"),
    ("cisco-webex-meetings", "com.cisco.webexmeetingsapp"),
    ("ciscocollabhost.exe", "com.cisco.webexmeetingsapp"),
    ("webex", "com.cisco.webexmeetingsapp"),
    ("webex.exe", "com.cisco.webexmeetingsapp"),
    ("atmgr.exe", "com.cisco.webexmeetingsapp"),
    ("com.gather.gatherv2", "com.gather.GatherV2"),
    ("com.gather.gather", "com.gather.GatherV2"),
    ("gather", "com.gather.GatherV2"),
    ("gather.exe", "com.gather.GatherV2"),
    (
        "org.whispersystems.signal-desktop",
        "org.whispersystems.signal-desktop",
    ),
    ("signal", "org.whispersystems.signal-desktop"),
    ("signal.exe", "org.whispersystems.signal-desktop"),
    ("signal-desktop", "org.whispersystems.signal-desktop"),
    ("ru.keepcoder.telegram", "ru.keepcoder.Telegram"),
    ("org.telegram.desktop", "ru.keepcoder.Telegram"),
    ("telegram", "ru.keepcoder.Telegram"),
    ("telegram.exe", "ru.keepcoder.Telegram"),
    ("telegram-desktop", "ru.keepcoder.Telegram"),
    ("com.tencent.xinwechat", "com.tencent.xinWeChat"),
    ("wechat", "com.tencent.xinWeChat"),
    ("wechat.exe", "com.tencent.xinWeChat"),
    ("jp.naver.line.mac", "jp.naver.line.mac"),
    ("line", "jp.naver.line.mac"),
    ("line.exe", "jp.naver.line.mac"),
    ("im.riot.app", "im.riot.app"),
    ("element", "im.riot.app"),
    ("element.exe", "im.riot.app"),
    ("element-desktop", "im.riot.app"),
    ("com.google.chrome", "com.google.Chrome"),
    ("com.google.chrome.canary", "com.google.Chrome"),
    ("com.google.chrome.beta", "com.google.Chrome"),
    ("org.chromium.chromium", "com.google.Chrome"),
    ("chrome", "com.google.Chrome"),
    ("chrome.exe", "com.google.Chrome"),
    ("google-chrome", "com.google.Chrome"),
    ("google-chrome-stable", "com.google.Chrome"),
    ("chromium", "com.google.Chrome"),
    ("chromium-browser", "com.google.Chrome"),
    ("com.apple.safari", "com.apple.Safari"),
    ("com.apple.safaritechnologypreview", "com.apple.Safari"),
    ("com.microsoft.edgemac", "com.microsoft.edgemac"),
    ("com.microsoft.edgemac.beta", "com.microsoft.edgemac"),
    ("msedge", "com.microsoft.edgemac"),
    ("msedge.exe", "com.microsoft.edgemac"),
    ("microsoft-edge", "com.microsoft.edgemac"),
    ("microsoft-edge-stable", "com.microsoft.edgemac"),
    ("com.brave.browser", "com.brave.Browser"),
    ("brave", "com.brave.Browser"),
    ("brave.exe", "com.brave.Browser"),
    ("brave-browser", "com.brave.Browser"),
    ("org.mozilla.firefox", "org.mozilla.firefox"),
    ("org.mozilla.firefoxdeveloperedition", "org.mozilla.firefox"),
    ("org.mozilla.nightly", "org.mozilla.firefox"),
    ("firefox", "org.mozilla.firefox"),
    ("firefox.exe", "org.mozilla.firefox"),
    ("firefox-bin", "org.mozilla.firefox"),
    ("firefox-esr", "org.mozilla.firefox"),
    ("company.thebrowser.browser", "company.thebrowser.Browser"),
    ("arc", "company.thebrowser.Browser"),
    ("arc.exe", "company.thebrowser.Browser"),
    ("com.vivaldi.vivaldi", "com.vivaldi.Vivaldi"),
    ("vivaldi", "com.vivaldi.Vivaldi"),
    ("vivaldi.exe", "com.vivaldi.Vivaldi"),
    ("vivaldi-bin", "com.vivaldi.Vivaldi"),
    ("app.zen-browser.zen", "app.zen-browser.zen"),
    ("zen", "app.zen-browser.zen"),
    ("zen-bin", "app.zen-browser.zen"),
    ("zen.exe", "app.zen-browser.zen"),
];

/// Prefixes of macOS helper process IDs.
const HELPER_PREFIXES: &[(&str, &str)] = &[
    ("us.zoom.xos.", "us.zoom.xos"),
    ("com.microsoft.teams2.", "com.microsoft.teams2"),
    ("com.microsoft.teams.", "com.microsoft.teams2"),
    ("com.tinyspeck.slackmacgap.", "com.tinyspeck.slackmacgap"),
    ("com.hnc.discord.", "com.hnc.Discord"),
    ("net.whatsapp.whatsapp.", "net.whatsapp.WhatsApp"),
    ("com.cisco.webexmeetingsapp.", "com.cisco.webexmeetingsapp"),
    ("com.gather.gatherv2.", "com.gather.GatherV2"),
    (
        "org.whispersystems.signal-desktop.",
        "org.whispersystems.signal-desktop",
    ),
    ("ru.keepcoder.telegram.", "ru.keepcoder.Telegram"),
    ("com.google.chrome.", "com.google.Chrome"),
    ("org.chromium.chromium.", "com.google.Chrome"),
    ("com.microsoft.edgemac.", "com.microsoft.edgemac"),
    ("com.brave.browser.", "com.brave.Browser"),
    ("org.mozilla.firefox.", "org.mozilla.firefox"),
    ("company.thebrowser.browser.", "company.thebrowser.Browser"),
    ("com.vivaldi.vivaldi.", "com.vivaldi.Vivaldi"),
    ("app.zen-browser.zen.", "app.zen-browser.zen"),
];

const CALL_APPS: &[(&str, CallSource, &str)] = &[
    ("us.zoom.xos", CallSource::Zoom, "Zoom"),
    ("com.microsoft.teams2", CallSource::Teams, "Microsoft Teams"),
    (
        "com.tinyspeck.slackmacgap",
        CallSource::SlackHuddle,
        "Slack",
    ),
    ("com.hnc.Discord", CallSource::Discord, "Discord"),
    ("com.apple.FaceTime", CallSource::FaceTime, "FaceTime"),
    ("net.whatsapp.WhatsApp", CallSource::WhatsApp, "WhatsApp"),
    ("com.cisco.webexmeetingsapp", CallSource::Webex, "Webex"),
    ("com.gather.GatherV2", CallSource::Gather, "Gather"),
    (
        "org.whispersystems.signal-desktop",
        CallSource::Signal,
        "Signal",
    ),
    ("ru.keepcoder.Telegram", CallSource::Telegram, "Telegram"),
    ("com.tencent.xinWeChat", CallSource::WeChat, "WeChat"),
    ("jp.naver.line.mac", CallSource::Line, "LINE"),
    ("im.riot.app", CallSource::Element, "Element"),
];

const BROWSERS: &[(&str, &str)] = &[
    ("com.google.Chrome", "Google Chrome"),
    ("com.apple.Safari", "Safari"),
    ("com.microsoft.edgemac", "Microsoft Edge"),
    ("com.brave.Browser", "Brave"),
    ("org.mozilla.firefox", "Firefox"),
    ("company.thebrowser.Browser", "Arc"),
    ("com.vivaldi.Vivaldi", "Vivaldi"),
    ("app.zen-browser.zen", "Zen"),
];

const SITE_LABELS: &[(&str, &str)] = &[
    ("meet.google.com", "Google Meet"),
    ("web.whatsapp.com", "WhatsApp Web"),
    ("app.gather.town", "Gather"),
    ("app.v2.gather.town", "Gather"),
    ("voice.google.com", "Google Voice"),
    ("messenger.com", "Messenger"),
    ("facetime.apple.com", "FaceTime (web)"),
    ("web.groupme.com", "GroupMe"),
    ("whereby.com", "Whereby"),
    ("meet.jit.si", "Jitsi Meet"),
];

/// Apps offered in Settings before any call has been seen.
pub const CONFIGURABLE_PROVIDERS: &[(&str, &str)] = &[
    ("us.zoom.xos", "Zoom"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("meet.google.com", "Google Meet"),
    ("com.tinyspeck.slackmacgap", "Slack"),
    ("com.hnc.Discord", "Discord"),
    ("com.apple.FaceTime", "FaceTime"),
    ("com.cisco.webexmeetingsapp", "Webex"),
    ("net.whatsapp.WhatsApp", "WhatsApp"),
];

impl CallSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::GoogleMeet => "Google Meet",
            Self::Zoom => "Zoom",
            Self::Teams => "Microsoft Teams",
            Self::SlackHuddle => "Slack huddle",
            Self::FaceTime => "FaceTime",
            Self::WhatsApp => "WhatsApp",
            Self::Gather => "Gather",
            Self::Discord => "Discord",
            Self::BrowserCall => "Browser call",
            Self::Signal => "Signal",
            Self::Telegram => "Telegram",
            Self::WeChat => "WeChat",
            Self::Line => "LINE",
            Self::Webex => "Webex",
            Self::Element => "Element",
            Self::GoogleVoice => "Google Voice",
            Self::Messenger => "Messenger",
            Self::GroupMe => "GroupMe",
            Self::Whereby => "Whereby",
            Self::Jitsi => "Jitsi Meet",
        }
    }

    const fn wire(self) -> &'static str {
        match self {
            Self::GoogleMeet => "google_meet",
            Self::Zoom => "zoom",
            Self::Teams => "teams",
            Self::SlackHuddle => "slack_huddle",
            Self::FaceTime => "facetime",
            Self::WhatsApp => "whatsapp",
            Self::Gather => "gather",
            Self::Discord => "discord",
            Self::BrowserCall => "browser_call",
            Self::Signal => "signal",
            Self::Telegram => "telegram",
            Self::WeChat => "wechat",
            Self::Line => "line",
            Self::Webex => "webex",
            Self::Element => "element",
            Self::GoogleVoice => "google_voice",
            Self::Messenger => "messenger",
            Self::GroupMe => "groupme",
            Self::Whereby => "whereby",
            Self::Jitsi => "jitsi",
        }
    }
}

/// What kind of call was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallSource {
    GoogleMeet,
    Zoom,
    Teams,
    SlackHuddle,
    FaceTime,
    WhatsApp,
    Gather,
    Discord,
    BrowserCall,
    Signal,
    Telegram,
    WeChat,
    Line,
    Webex,
    Element,
    GoogleVoice,
    Messenger,
    GroupMe,
    Whereby,
    Jitsi,
}

/// Voice notes and web dictation use the microphone briefly, so these must hold it longer.
const fn needs_long_hold(source: CallSource) -> bool {
    matches!(
        source,
        CallSource::WhatsApp
            | CallSource::Gather
            | CallSource::BrowserCall
            | CallSource::Signal
            | CallSource::Telegram
            | CallSource::WeChat
            | CallSource::Line
            | CallSource::Element
            | CallSource::Messenger
            | CallSource::GroupMe
    )
}

/// An app holding or playing an audio stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioApp {
    /// Executable, bundle or package name.
    pub id: String,
    pub name: String,
}

impl AudioApp {
    #[must_use]
    pub fn canonical(&self) -> Option<&'static str> {
        canonical_app_id(&self.id).or_else(|| canonical_app_id(&self.name))
    }
}

fn find(table: &[(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// The ID one app has on every platform, or `None` for an app that is not a call app or browser.
#[must_use]
pub fn canonical_app_id(raw: &str) -> Option<&'static str> {
    let raw = raw.trim().to_lowercase();
    find(ALIASES, &raw).or_else(|| {
        HELPER_PREFIXES
            .iter()
            .find(|(prefix, _)| raw.starts_with(prefix))
            .map(|(_, id)| *id)
    })
}

fn call_app(id: &str) -> Option<(CallSource, &'static str)> {
    CALL_APPS
        .iter()
        .find(|(k, _, _)| *k == id)
        .map(|(_, source, label)| (*source, *label))
}

#[must_use]
pub fn is_browser(id: &str) -> bool {
    find(BROWSERS, id).is_some()
}

fn is_host_or_below(host: &str, domain: &str) -> bool {
    host == domain
        || host
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Teams, Zoom and Webex share one policy between their app and their website.
fn provider_key_for_site(site: &str) -> &str {
    match site {
        "teams.microsoft.com" | "teams.cloud.microsoft" | "teams.live.com" => {
            "com.microsoft.teams2"
        }
        s if is_host_or_below(s, "zoom.us") => "us.zoom.xos",
        s if is_host_or_below(s, "webex.com") => "com.cisco.webexmeetingsapp",
        s => s,
    }
}

fn provider_label(key: &str) -> Option<&'static str> {
    call_app(key)
        .map(|(_, label)| label)
        .or_else(|| find(BROWSERS, key))
        .or_else(|| find(SITE_LABELS, key))
}

/// A call found from the microphone and, for a browser, its window title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallCandidate {
    pub key: String,
    pub title: String,
    pub source: CallSource,
    /// Canonical ID of the app holding the microphone.
    pub application: &'static str,
    pub application_name: &'static str,
    pub site: Option<&'static str>,
    /// Whether `title` is the meeting's own name.
    pub named: bool,
    /// Google Meet room code.
    pub call_code: Option<String>,
}

impl CallCandidate {
    /// How long the call must hold the microphone before anything is offered.
    #[must_use]
    pub fn required_hold_s(&self) -> f64 {
        if needs_long_hold(self.source) {
            20.0
        } else {
            2.0
        }
    }

    /// A browser using the microphone on a site we could not name.
    #[must_use]
    pub fn is_unresolved_browser(&self) -> bool {
        self.source == CallSource::BrowserCall && self.site.is_none()
    }

    #[must_use]
    pub fn app_label(&self) -> &'static str {
        if self.source == CallSource::BrowserCall {
            self.site.unwrap_or(self.application_name)
        } else {
            self.source.label()
        }
    }

    #[must_use]
    pub fn headline(&self) -> String {
        if self.source == CallSource::SlackHuddle {
            "Slack huddle detected".to_owned()
        } else {
            format!("{} call detected", self.app_label())
        }
    }

    /// Title for the meeting this call starts.
    #[must_use]
    pub fn meeting_title(&self) -> String {
        let label = self.app_label();
        if self.named {
            self.title.clone()
        } else if label.to_lowercase().ends_with("huddle") {
            label.to_owned()
        } else {
            format!("{label} call")
        }
    }

    /// Key and label of the app or site whose rule applies.
    #[must_use]
    pub fn provider(&self) -> (&'static str, &'static str) {
        let key = self.site.map_or(self.application, provider_key_for_site);
        (key, provider_label(key).unwrap_or(self.app_label()))
    }

    /// The rule for this call: its site, then the browser or app, then the default.
    #[must_use]
    pub fn policy(&self, rules: &CallRules) -> CallPolicy {
        let own = |key: &str| rules.apps.get(key).copied().flatten();
        // A rule saved for the site's address before it shared its app's key.
        self.site
            .and_then(own)
            .filter(|p| *p != CallPolicy::Ask)
            .or_else(|| own(self.provider().0))
            .or_else(|| own(self.application))
            .unwrap_or(rules.default)
    }
}

/// What to do when a call is found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallPolicy {
    #[default]
    Ask,
    AlwaysRecord,
    DontOffer,
}

impl CallPolicy {
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "ask" => Some(Self::Ask),
            "always_record" => Some(Self::AlwaysRecord),
            "dont_offer" => Some(Self::DontOffer),
            _ => None,
        }
    }
}

/// The user's call detection settings.
#[derive(Debug, Clone, Default)]
pub struct CallRules {
    pub default: CallPolicy,
    /// `None` for an app that has been seen but follows the default.
    pub apps: BTreeMap<String, Option<CallPolicy>>,
    pub auto_stop: bool,
}

impl CallRules {
    /// Read `meeting_call_detection_*` settings. App rules are `{key: {label, policy}}`.
    #[must_use]
    pub fn from_settings(policy: &str, apps: &BTreeMap<String, Value>, auto_stop: bool) -> Self {
        Self {
            default: CallPolicy::parse(policy).unwrap_or_default(),
            apps: apps
                .iter()
                .map(|(key, entry)| {
                    let raw = entry.get("policy").unwrap_or(entry).as_str();
                    (key.clone(), raw.and_then(CallPolicy::parse))
                })
                .collect(),
            auto_stop,
        }
    }

    /// Whether any call could lead to something, so the microphone needs watching at all.
    #[must_use]
    pub fn is_watching(&self) -> bool {
        self.default != CallPolicy::DontOffer
            || self
                .apps
                .values()
                .flatten()
                .any(|p| *p != CallPolicy::DontOffer)
    }
}

/// Whether a window title may name a call, for choosing among a browser's windows.
#[must_use]
pub fn looks_like_call_title(title: &str) -> bool {
    let lower = title.to_lowercase();
    [
        "meet -",
        "meet –",
        "microsoft teams",
        "zoom",
        "webex",
        "jitsi",
    ]
    .iter()
    .any(|hint| lower.contains(hint))
}

fn regex(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("static pattern"))
}

fn without_browser_name(title: &str) -> &str {
    static SUFFIX: OnceLock<Regex> = OnceLock::new();
    let suffix = regex(
        &SUFFIX,
        r"(?i)\s*[-–—]\s*(?:Google Chrome|Brave|Microsoft Edge|Safari|Mozilla Firefox|Firefox|Arc|Vivaldi|Zen Browser|Zen)\s*$",
    );
    let title = title.trim();
    suffix
        .find(title)
        .map_or(title, |m| title[..m.start()].trim())
}

/// `(source, site, meeting name, Meet room code)` read from a browser window title.
type TitleMatch = (CallSource, &'static str, Option<String>, Option<String>);

fn match_title(title: &str) -> Option<TitleMatch> {
    static MEET: OnceLock<Regex> = OnceLock::new();
    static CODE: OnceLock<Regex> = OnceLock::new();
    let title = without_browser_name(title);
    if let Some(found) = regex(&MEET, r"(?i)^Meet\s*[-–—]\s*(.+)$").captures(title) {
        let name = found[1].trim().to_owned();
        let is_code = regex(&CODE, r"(?i)^[a-z]{3}-[a-z]{4}-[a-z]{3}$").is_match(&name);
        let (name, code) = if is_code {
            (None, Some(name.to_lowercase()))
        } else {
            (Some(name), None)
        };
        return Some((CallSource::GoogleMeet, "meet.google.com", name, code));
    }
    let lower = title.to_lowercase();
    let has = |word: &str| lower.contains(word);
    if has("microsoft teams") || lower.ends_with("| teams") {
        Some((CallSource::Teams, "teams.microsoft.com", None, None))
    } else if has("zoom") && (has("meeting") || has("webinar")) {
        Some((CallSource::Zoom, "zoom.us", None, None))
    } else if has("webex") && (has("meeting") || has("call")) {
        Some((CallSource::Webex, "webex.com", None, None))
    } else if has("jitsi meet") {
        Some((CallSource::Jitsi, "meet.jit.si", None, None))
    } else {
        None
    }
}

/// The call behind an app that holds the microphone, or `None` for any other app.
#[must_use]
pub fn candidate(app: &AudioApp, browser_title: Option<&str>) -> Option<CallCandidate> {
    let id = app.canonical()?;
    if let Some((source, name)) = call_app(id) {
        return Some(CallCandidate {
            key: format!("{}:{id}", source.wire()),
            title: source.label().to_owned(),
            source,
            application: id,
            application_name: name,
            site: None,
            named: false,
            call_code: None,
        });
    }
    let browser = find(BROWSERS, id)?;
    let base = CallCandidate {
        key: format!("browser_call:{id}"),
        title: browser.to_owned(),
        source: CallSource::BrowserCall,
        application: id,
        application_name: browser,
        site: None,
        named: false,
        call_code: None,
    };
    let Some((source, site, name, call_code)) = browser_title.and_then(match_title) else {
        return Some(base);
    };
    let detail = call_code
        .clone()
        .or_else(|| name.as_ref().map(|n| n.to_lowercase()))
        .unwrap_or_else(|| "web".to_owned());
    Some(CallCandidate {
        key: format!("{}:{detail}", source.wire()),
        named: name.is_some(),
        title: name.unwrap_or_else(|| source.label().to_owned()),
        source,
        site: Some(site),
        call_code,
        ..base
    })
}

/// The call app that matters when several apps hold the microphone; native apps beat browsers.
#[must_use]
pub fn primary_app(apps: &[AudioApp]) -> Option<&AudioApp> {
    apps.iter()
        .filter_map(|app| app.canonical().map(|id| (is_browser(id), id, app)))
        .min_by_key(|(browser, id, _)| (*browser, *id))
        .map(|(_, _, app)| app)
}

/// The one native call app holding the microphone, for linking a meeting started by hand.
#[must_use]
pub fn only_call_app(apps: &[AudioApp]) -> Option<(&'static str, &'static str)> {
    let mut found = None;
    for id in apps.iter().filter_map(AudioApp::canonical) {
        let Some((source, _)) = call_app(id) else {
            continue;
        };
        if found.is_some_and(|(other, _)| other != id) {
            return None;
        }
        found = Some((id, source.label()));
    }
    found
}
