//! Local, best-effort detection for copies of retained logs. All offsets in
//! this module are byte offsets into the original record, including its header.
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum Kind {
    Secret,
    User,
    File,
    Computer,
    Device,
    Address,
    Custom,
}

use Kind::*;

impl Kind {
    pub const ALL: [Self; 7] = [Secret, User, File, Computer, Device, Address, Custom];

    pub fn replacement(self) -> &'static str {
        match self {
            Secret => "[key]",
            User => "[user]",
            File => "[file]",
            Computer => "[computer]",
            Device => "[device]",
            Address => "[address]",
            Custom => "[hidden]",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Span {
    pub start: usize,
    pub end: usize,
    pub kind: Kind,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("fixed privacy pattern")
}

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d,\d{3} - [A-Z]+ - (.*?) - "));
static HOME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r#"(?i)(?:\b[a-z]:[\\/]+Users|/(?:Users|home))[\\/]+([^\\/:*?"'<>|\r\n]+)"#)
});
static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^.*?(?:[a-z]:[\\/]+Users|/(?:Users|home))[\\/]+[^\\/]+[\\/]+(?:(?:AppData[\\/]+Local|Library[\\/]+Application Support|\.local[\\/]+share)[\\/]+RustyWhisper(?:-Rust)?[\\/]+(?:recordings[\\/]+)?)?",
    )
});
static CODE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)\.(?:py[cdw]?|rs|so[.\d]*|dll|exe|dylib|qss|svg)$"));
static FILES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        pattern(
            r"(?:Processing uploaded audio file|Uploaded audio file not found|Re-transcribing audio file|Audio file not found for re-transcription|Saved recording|Removed old recording|Deleted saved recording|Saved recording already absent): ([^\r\n]+)",
        ),
        pattern(r"Could not create recordings folder ([^\r\n]+)"),
        pattern(r"Audio saved to ([^\r\n]+?) at \d{4}-\d\d-\d\d "),
        pattern(r"Failed to (?:save audio to|(?:remove|delete saved) recording) ([^\r\n]+?): "),
        pattern(r"Audio preview: ([^\r\n]+?), \d+\.\d+ MB"),
        pattern(r"Batch file ([^\r\n]+?) failed: "),
        pattern(r"Could not read ([^\r\n]+?) as audio: "),
        pattern(r"'((?:[A-Za-z]:[\\/]|\\\\|/)[^'\r\n]+)'"),
        pattern(r#""((?:[A-Za-z]:[\\/]|\\\\|/)[^"\r\n]+)""#),
        pattern(
            r#"(?i)([^\\/\s:*?"'<>|,()\[\]]+\.(?:wav|mp3|m4a|mp4|aac|ogg|oga|opus|flac|webm|wma|aiff?|mov|mkv|avi|mpe?g|txt|md|docx?|pdf|json|srt|vtt|png|jpe?g|zip))\b"#,
        ),
    ]
});

static SECRETS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        pattern(
            r"\b((?:[spr]k-|(?:hf|gh[pousr]|xox[abprs])[_-])[A-Za-z0-9_-]{12,}|AIza[A-Za-z0-9_-]{20,})",
        ),
        pattern(r"(?i)\bBearer\s+([a-z0-9._~+/=-]{8,})"),
        pattern(
            r#"(?i)\b(?:api[_-]?key|access[_-]?token|token|secret|password)["']?\s*[=:]\s*["']?([a-z0-9._~+/=-]{8,})"#,
        ),
    ]
});

static EMAIL: LazyLock<Regex> = LazyLock::new(|| pattern(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+"));
static HOST: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)[\w-]+(?:\.[\w-]+)*\.(?:ts\.net|local|lan)\b"));
static IPV4: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}"));
static IPV6: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)(?:[a-f0-9]{1,4}:){1,6}(?::[a-f0-9]{1,4}){1,6}|(?:[a-f0-9]{1,4}:){4,7}[a-f0-9]{1,4}",
    )
});
static MAC: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:[a-f0-9]{2}[:-]){5}[a-f0-9]{2}"));

static COMPUTERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        pattern(r"Remote engine client ([^\r\n]+?) (?:disconnected: |dropped after an error)"),
        pattern(r" for paired computer ([^\r\n]+)"),
        pattern(r"Paired computer ([^\r\n]+?) switched this computer to "),
        pattern(
            r#"(?:Pairing request from|Paired remote engine device) "([^\r\n]+?)" (?:at|from) "#,
        ),
        pattern(r"(?:Pairing request from|Paired remote engine device) '([^\r\n]+?)' (?:at|from) "),
        pattern(r"Paired with remote engine host ([^\r\n]+?) at "),
        pattern(r"The paired host ([^\r\n]+?) moved from "),
        pattern(r"Renamed the paired host to ([^\r\n]+)"),
        pattern(
            r"(?:(?:Model|MCP|Record) request \S+|Remote \S+ request|Runtime change|Model switch) from ([^\r\n]+?) failed",
        ),
        pattern(r"^([^\r\n]+?) changed this computer's MCP settings"),
    ]
});
static DEVICES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    vec![
        pattern(r"^([^\r\n]+?) stopped delivering audio; recording continues on ([^\r\n]+)"),
        pattern(r"^Couldn't (?:open|switch to) ([^\r\n]+?): "),
        pattern(r"^Microphone device: ([^\r\n]+?) \(index \d"),
        pattern(r"^Loopback device matches default render device: ([^\r\n]+)"),
        pattern(r"^No loopback device matches default render device '([^\r\n]+?)'; "),
    ]
});
static GENERIC: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"(?i)^(?:the default input|input device \d+|None)$"));
const ORDINARY_USERS: &[&str] = &[
    "admin",
    "administrator",
    "app",
    "audio",
    "default",
    "error",
    "guest",
    "home",
    "host",
    "info",
    "local",
    "model",
    "owner",
    "public",
    "root",
    "system",
    "test",
    "user",
    "users",
    "warning",
    "windows",
];

#[derive(Default)]
pub struct KnownNames {
    pub users: Vec<String>,
    pub computers: Vec<String>,
    pub devices: Vec<String>,
}

impl KnownNames {
    pub fn from_settings(settings: &ow_core::settings::AppSettings, computer: String) -> Self {
        let mut names = Self::default();
        for key in ["USERNAME", "USER", "LOGNAME"] {
            if let Ok(name) = std::env::var(key) {
                names.users.push(name);
            }
        }
        if let Some(home) = std::env::home_dir()
            && let Some(user) = home.file_name().and_then(|n| n.to_str())
        {
            names.users.push(user.into());
        }
        names.computers.push(computer);
        if let Some(client) = &settings.remote.remote_engine_client {
            for key in ["host_name", "paired_name"] {
                if let Some(name) = client.get(key).and_then(|v| v.as_str()) {
                    names.computers.push(name.into());
                }
            }
        }
        for peer in &settings.remote.remote_host_devices {
            if let Some(name) = peer["name"].as_str() {
                names.computers.push(name.into());
            }
        }
        for mic in &settings.audio.audio_input_priority {
            if let Some(name) = mic["name"].as_str().or_else(|| mic.as_str()) {
                names.devices.push(name.into());
            }
        }
        names
    }

    fn learn(&mut self, area: &str, body: &str) {
        let collect = |patterns: &[Regex], target: &mut Vec<String>| {
            for re in patterns {
                if let Some(hit) = re.captures(body) {
                    for name in hit.iter().skip(1).flatten() {
                        let name = name.as_str().trim();
                        if !GENERIC.is_match(name) {
                            target.push(name.to_owned());
                        }
                    }
                }
            }
        };
        if [
            "emote engine ",
            "aired computer ",
            "aired host ",
            "Pairing request ",
            " request ",
            " change from ",
            " switch from ",
            " MCP settings",
        ]
        .iter()
        .any(|p| body.contains(p))
        {
            collect(&COMPUTERS, &mut self.computers);
        }
        if [
            "services.audio.",
            "meeting.capture.",
            "ow_audio",
            "ow_meeting::capture",
        ]
        .iter()
        .any(|p| area.starts_with(p))
        {
            collect(&DEVICES, &mut self.devices);
        }
    }
}

/// Longest literal wins. A failed compilation must stop review, never silently skip names.
fn literals(names: &[String], custom: bool) -> Result<Option<Regex>, String> {
    let mut values: Vec<_> = names
        .iter()
        .map(|s| s.trim())
        .filter(|v| !v.is_empty() && (custom || v.chars().count() >= 3))
        .collect();
    values.sort_unstable();
    values.dedup();
    values.sort_by_key(|v| std::cmp::Reverse(v.len()));
    if values.is_empty() {
        return Ok(None);
    }
    let pattern = values
        .into_iter()
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join("|");
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .map(Some)
        .map_err(|_| {
            "Too many names to check. Select fewer log entries or remove a custom word.".into()
        })
}

fn word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn addresses(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut find = |pattern: &Regex, valid: fn(&str, &str, &str) -> bool| {
        for m in pattern.find_iter(text) {
            if valid(&text[..m.start()], m.as_str(), &text[m.end()..]) {
                spans.push(Span {
                    start: m.start(),
                    end: m.end(),
                    kind: Address,
                });
            }
        }
    };
    if text.contains('@') {
        find(&EMAIL, |_, _, _| true);
    }
    if text.contains('.') {
        find(&HOST, |before, _, _| !before.ends_with('.'));
        find(&IPV4, |before, ip, after| {
            !ip.starts_with("127.")
                && !matches!(ip, "0.0.0.0" | "255.255.255.255")
                && !before.ends_with(word)
                && !before.ends_with('.')
                && !after
                    .chars()
                    .take_while(|c| word(*c) || *c == '.')
                    .any(|c| c.is_ascii_digit())
        });
    }
    if text.contains(':') {
        find(&IPV6, |before, _, after| {
            !before.ends_with(word)
                && !before.ends_with([':', '.'])
                && !after.starts_with(word)
                && !after.starts_with(':')
        });
    }
    if text.contains([':', '-']) {
        find(&MAC, |before, _, after| {
            !before.ends_with(word)
                && !before.ends_with('-')
                && !after.starts_with(word)
                && !after.starts_with('-')
        });
    }
    spans
}

// Insert higher-priority matches first, slicing lower-priority matches
// around them. Never expose the tail of a file containing a known name.
fn resolve(groups: impl IntoIterator<Item = Vec<Span>>) -> Vec<Span> {
    let mut kept: BTreeMap<usize, Span> = BTreeMap::new();
    for mut group in groups {
        group.sort_by_key(|s| (std::cmp::Reverse(s.end - s.start), s.start));
        for span in group {
            let mut start = span.start;
            if let Some((_, prev)) = kept.range(..=start).next_back() {
                start = start.max(prev.end);
            }
            while start < span.end {
                let next = kept.range(start..span.end).next().map(|(_, s)| *s);
                let end = next.map_or(span.end, |s| s.start);
                if end > start {
                    kept.insert(start, Span { start, end, ..span });
                }
                let Some(next) = next else { break };
                start = next.end;
            }
        }
    }
    kept.into_values().collect()
}

fn scan_body(text: &str, names: &[(Kind, Regex)]) -> Vec<Span> {
    let mut secrets = vec![];
    for re in SECRETS.iter() {
        for cap in re.captures_iter(text) {
            let m = cap.get(1).unwrap();
            secrets.push(Span {
                start: m.start(),
                end: m.end(),
                kind: Secret,
            });
        }
    }
    let mut users = vec![];
    for cap in HOME.captures_iter(text) {
        let m = cap.get(1).unwrap();
        let before = &text[..cap.get(0).unwrap().start()];
        if cap[0].starts_with('/') && (before.ends_with(word) || before.ends_with('.')) {
            continue;
        }
        users.push(Span {
            start: m.start(),
            end: m.end(),
            kind: User,
        });
    }
    let mut known = vec![];
    for (kind, re) in names {
        for m in re.find_iter(text) {
            if !text[..m.start()].ends_with(word) && !text[m.end()..].starts_with(word) {
                known.push(Span {
                    start: m.start(),
                    end: m.end(),
                    kind: *kind,
                });
            }
        }
    }
    let mut files = vec![];
    if text.contains(['.', '/', '\\']) {
        for re in FILES.iter() {
            for cap in re.captures_iter(text) {
                let m = cap.get(1).unwrap();
                if !CODE.is_match(m.as_str()) {
                    let start = m.start() + PREFIX.find(m.as_str()).map_or(0, |p| p.end());
                    files.push(Span {
                        start,
                        end: m.end(),
                        kind: File,
                    });
                }
            }
        }
    }
    resolve([secrets, users, known, files, addresses(text)])
}

/// Keep byte offsets stable even in a traceback with invalid UTF-8. Only the
/// matcher uses the substitute bytes. A revealed file saves the original bytes.
pub(super) fn searchable(raw: &[u8]) -> std::borrow::Cow<'_, str> {
    if let Ok(text) = std::str::from_utf8(raw) {
        return text.into();
    }
    let mut text = String::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        text.push_str(chunk.valid());
        for _ in chunk.invalid() {
            text.push('\u{1a}');
        }
    }
    text.into()
}

pub(super) fn scan(records: &[Vec<u8>], mut names: KnownNames) -> Result<Vec<Vec<Span>>, String> {
    let mut offsets = Vec::with_capacity(records.len());
    for raw in records {
        let text = searchable(raw);
        let mut start = 0;
        if let Some(head) = HEADER.captures(&text) {
            start = head.get(0).unwrap().end();
            names.learn(&head[1], &text[start..]);
        }
        offsets.push(start);
    }
    names
        .users
        .retain(|u| !ORDINARY_USERS.contains(&u.trim().to_lowercase().as_str()));
    let mut patterns = vec![];
    for (kind, values) in [
        (User, names.users),
        (Computer, names.computers),
        (Device, names.devices),
    ] {
        if let Some(re) = literals(&values, false)? {
            patterns.push((kind, re));
        }
    }
    // Repeated messages differ only in the timestamp. Borrow their bytes as cache keys.
    let mut cache = HashMap::new();
    let mut all = Vec::with_capacity(records.len());
    for (raw, start) in records.iter().zip(offsets) {
        let body = &raw[start..];
        let spans = cache
            .entry(body)
            .or_insert_with(|| scan_body(&searchable(body), &patterns));
        all.push(
            spans
                .iter()
                .map(|s| Span {
                    start: start + s.start,
                    end: start + s.end,
                    kind: s.kind,
                })
                .collect(),
        );
    }
    Ok(all)
}

pub(super) fn with_words(
    records: &[Vec<u8>],
    found: &[Vec<Span>],
    words: &[String],
) -> Result<Vec<Vec<Span>>, String> {
    let Some(re) = literals(words, true)? else {
        return Ok(found.to_vec());
    };
    Ok(records
        .iter()
        .zip(found)
        .map(|(raw, found)| {
            let text = searchable(raw);
            let custom = re
                .find_iter(&text)
                .map(|m| Span {
                    kind: Custom,
                    start: m.start(),
                    end: m.end(),
                })
                .collect();
            resolve([custom, found.clone()])
        })
        .collect())
}
