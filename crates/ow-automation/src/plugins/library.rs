//! Reading plugin files, and the copies the user installed.

use std::collections::BTreeMap;

use ow_core::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::error::{AutomationError, AutomationResult};
use crate::hooks::event_bus::is_public_event_type;
use crate::hooks::models::FilterStage;

pub const MAX_PLUGIN_BYTES: usize = 32 * 1024;
pub const MAX_PLUGINS: usize = 16;
const MAX_OPTIONS: usize = 12;
const MAX_OPTION_NUMBER: i64 = 1_000_000;
const LOCAL_FILE: &str = "Local file";
const FIELDS: [&str; 8] = [
    "api",
    "id",
    "name",
    "version",
    "description",
    "triggers",
    "options",
    "ranges",
];

/// A setting a plugin offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum PluginOption {
    Switch(bool),
    Number(i64),
    Text(String),
}

impl PluginOption {
    fn valid(&self) -> bool {
        match self {
            Self::Switch(_) => true,
            Self::Number(n) => n.abs() <= MAX_OPTION_NUMBER,
            Self::Text(text) => text.chars().count() <= 1000 && one_line(text),
        }
    }

    fn same_kind(&self, other: &Self) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }
}

/// An installed copy of a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Filter stages and event names that run it.
    pub triggers: Vec<String>,
    pub options: BTreeMap<String, PluginOption>,
    /// Smallest and largest value of a number option.
    pub ranges: BTreeMap<String, (i64, i64)>,
    pub source: String,
    /// Where it came from: a GitHub link, or "Local file".
    pub origin: String,
    /// SHA-256 of `source`, which the user's approval is tied to.
    pub digest: String,
    pub enabled: bool,
}

fn refuse(message: impl Into<String>) -> AutomationError {
    AutomationError::validation(message)
}

fn one_line(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

/// Read a plugin file. Its code is not run.
pub fn parse(raw: &[u8], origin: &str) -> AutomationResult<Plugin> {
    if raw.len() > MAX_PLUGIN_BYTES {
        return Err(refuse("Choose a plugin no larger than 32 KB."));
    }
    let source = std::str::from_utf8(raw).map_err(|_| refuse("Save the plugin as UTF-8 text."))?;
    let lines: Vec<&str> = source.lines().collect();
    let end = lines.iter().position(|line| *line == "# ///");
    let (Some(end), true) = (
        end,
        lines.first() == Some(&"# /// openwhisper") && !source.contains('\0'),
    ) else {
        return Err(refuse("Choose a Python plugin with an OpenWhisper header."));
    };
    let mut header = String::new();
    for line in &lines[1..end] {
        let text = line
            .strip_prefix("# ")
            .ok_or_else(|| refuse("Each header line must start with # and a space."))?;
        header.push_str(text);
        header.push('\n');
    }
    let header: Value = serde_json::from_str(&header)
        .map_err(|_| refuse("The plugin header must contain valid JSON."))?;
    if header["api"].as_i64() != Some(1) {
        return Err(refuse(
            "This version of RustyWhisper supports plugin API 1.",
        ));
    }
    let known = |all: &serde_json::Map<_, _>| all.keys().all(|k: &String| FIELDS.contains(&&**k));
    if !header.as_object().is_some_and(known) {
        return Err(refuse("The plugin header has an unknown field."));
    }
    if !lines[end..]
        .iter()
        .any(|line| line.starts_with("def handle("))
    {
        return Err(refuse(
            "The plugin needs a handle(request, options) function.",
        ));
    }

    let text = |key: &str, most: usize| -> AutomationResult<String> {
        let value = header.get(key).map_or(Some(""), Value::as_str);
        value
            .filter(|v| v.chars().count() <= most && one_line(v))
            .map(|v| v.trim().to_owned())
            .ok_or_else(|| refuse(format!("Check the {key} in the plugin header.")))
    };
    let (id, version, name) = (text("id", 64)?, text("version", 32)?, text("name", 80)?);
    let id_letter =
        |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-');
    if !id.starts_with(|c: char| c.is_ascii_lowercase()) || !id.chars().all(id_letter) {
        return Err(refuse(
            "Use a lowercase plugin ID with letters, digits, dots, dashes or underscores.",
        ));
    }
    let version_letter = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-');
    if name.is_empty()
        || name.contains('<')
        || !version.starts_with(|c: char| c.is_ascii_digit())
        || !version.chars().all(version_letter)
    {
        return Err(refuse(
            "Give the plugin a name and a version starting with a number.",
        ));
    }
    let triggers: Vec<String> =
        serde_json::from_value(header["triggers"].clone()).unwrap_or_default();
    let supported = |t: &String| FilterStage::parse(t).is_ok() || is_public_event_type(t);
    let distinct = triggers
        .iter()
        .enumerate()
        .all(|(at, t)| !triggers[..at].contains(t));
    if triggers.is_empty() || !distinct || !triggers.iter().all(supported) {
        return Err(refuse("List one or more distinct, supported triggers."));
    }
    let options = read_options(&header)?;
    Ok(Plugin {
        description: text("description", 300)?,
        ranges: read_ranges(&header, &options)?,
        id,
        name,
        version,
        triggers,
        options,
        source: source.to_owned(),
        origin: origin.to_owned(),
        digest: hex(raw),
        enabled: false,
    })
}

fn hex(raw: &[u8]) -> String {
    Sha256::digest(raw)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn read_options(header: &Value) -> AutomationResult<BTreeMap<String, PluginOption>> {
    let bad = || refuse("Use up to 12 named options with text, integer or true/false defaults.");
    let options: BTreeMap<String, PluginOption> = match header.get("options") {
        None => BTreeMap::new(),
        Some(all) => serde_json::from_value(all.clone()).map_err(|_| bad())?,
    };
    let named = |key: &str| {
        key.len() <= 40
            && key.starts_with(|c: char| c.is_ascii_lowercase())
            && key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    if options.len() > MAX_OPTIONS || !options.iter().all(|(k, v)| named(k) && v.valid()) {
        return Err(bad());
    }
    Ok(options)
}

fn read_ranges(
    header: &Value,
    options: &BTreeMap<String, PluginOption>,
) -> AutomationResult<BTreeMap<String, (i64, i64)>> {
    let bad = || refuse("Each range needs an integer minimum and maximum covering the default.");
    let ranges: BTreeMap<String, (i64, i64)> = match header.get("ranges") {
        None => BTreeMap::new(),
        Some(all) => serde_json::from_value(all.clone()).map_err(|_| bad())?,
    };
    for (key, (low, high)) in &ranges {
        let inside = matches!(options.get(key), Some(PluginOption::Number(n))
            if (low..=high).contains(&n));
        if !inside || low.abs() > MAX_OPTION_NUMBER || high.abs() > MAX_OPTION_NUMBER {
            return Err(bad());
        }
    }
    Ok(ranges)
}

impl Plugin {
    /// This plugin with the options the user chose.
    pub fn with_options(
        mut self,
        options: BTreeMap<String, PluginOption>,
    ) -> AutomationResult<Self> {
        let same = options.len() == self.options.len()
            && self.options.iter().all(|(key, usual)| {
                options
                    .get(key)
                    .is_some_and(|chosen| chosen.same_kind(usual) && chosen.valid())
            });
        if !same {
            return Err(refuse("Check the plugin's options and try again."));
        }
        for (key, (low, high)) in &self.ranges {
            if let Some(PluginOption::Number(n)) = options.get(key)
                && !(low..=high).contains(&n)
            {
                return Err(refuse(format!("Set {key} between {low} and {high}.")));
            }
        }
        self.options = options;
        Ok(self)
    }

    /// How logs name it. Never its source, options or where it came from.
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}@{} [{}]", self.id, self.version, &self.digest[..12])
    }

    fn row(&self) -> Value {
        json!({
            "source": self.source,
            "origin": self.origin,
            "options": self.options,
            "approved_sha256": if self.enabled { &*self.digest } else { "" },
        })
    }
}

/// The plugins in the settings, in the order they run. A row that no longer reads is left out,
/// and one whose code changed since the user approved it is off.
#[must_use]
pub fn installed(settings: &AppSettings) -> Vec<Plugin> {
    let mut plugins: Vec<Plugin> = Vec::new();
    for row in settings
        .automation
        .automation_plugins
        .iter()
        .take(MAX_PLUGINS)
    {
        let (Some(source), Some(origin)) = (row["source"].as_str(), row["origin"].as_str()) else {
            continue;
        };
        if origin != LOCAL_FILE && github_file(origin).is_err() {
            continue;
        }
        let options = serde_json::from_value(row["options"].clone());
        let (Ok(plugin), Ok(options)) = (parse(source.as_bytes(), origin), options) else {
            continue;
        };
        let Ok(mut plugin) = plugin.with_options(options) else {
            continue;
        };
        plugin.enabled = row["approved_sha256"].as_str() == Some(&plugin.digest);
        if !plugins.iter().any(|p| p.id == plugin.id) {
            plugins.push(plugin);
        }
    }
    plugins
}

/// `plugins` as the settings keep them.
#[must_use]
pub fn saved(plugins: &[Plugin]) -> Vec<Value> {
    plugins.iter().map(Plugin::row).collect()
}

/// The raw file a GitHub link points to. Only plain repository and file links are accepted.
pub fn github_file(link: &str) -> AutomationResult<String> {
    let link = link.trim();
    let not_one = || refuse("Paste an HTTPS GitHub repository or .py file URL.");
    let (on_site, rest) = if let Some(rest) = link.strip_prefix("https://github.com/") {
        (true, rest)
    } else if let Some(rest) = link.strip_prefix("https://raw.githubusercontent.com/") {
        (false, rest)
    } else {
        return Err(not_one());
    };
    if link.len() > 500 {
        return Err(not_one());
    }
    let mut parts = rest.splitn(3, '/');
    let (owner, repo) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    let path = parts.next().unwrap_or_default();
    let owner_letter = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    if owner.is_empty() || !owner.bytes().all(owner_letter) || repo.is_empty() {
        return Err(not_one());
    }
    let (repo, path) = match (on_site, path) {
        (true, "") => (
            repo.strip_suffix(".git").unwrap_or(repo),
            "HEAD/openwhisper_plugin.py",
        ),
        (true, path) => (
            repo,
            path.strip_prefix("blob/")
                .ok_or_else(|| refuse("Open the plugin file on GitHub and copy its URL."))?,
        ),
        (false, path) => (repo, path),
    };
    let plain = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
    };
    if !plain(repo) || !path.contains('/') || !path.split('/').all(plain) || !path.ends_with(".py")
    {
        return Err(refuse(
            "Use a GitHub repository or a direct link to a .py file.",
        ));
    }
    Ok(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/{path}"
    ))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A plugin whose `handle` has `body`, with `extra` header fields over the usual ones.
    pub(crate) fn source(body: &str, extra: Value) -> String {
        let mut header = json!({
            "api": 1,
            "id": "example.test",
            "name": "Test",
            "version": "1.0.0",
            "triggers": ["after_cleanup"],
        });
        for (key, value) in extra.as_object().unwrap() {
            header[key] = value.clone();
        }
        format!("# /// openwhisper\n# {header}\n# ///\ndef handle(request, options):\n    {body}\n")
    }

    fn read(extra: Value) -> AutomationResult<Plugin> {
        parse(source("return {}", extra).as_bytes(), LOCAL_FILE)
    }

    #[test]
    fn the_example_plugin_is_read() {
        let raw = include_bytes!("../../../../examples/plugins/separate_dictations.py");
        let plugin = parse(raw, LOCAL_FILE).unwrap();
        assert_eq!(plugin.id, "openwhisper.separate-dictations");
        assert_eq!(plugin.triggers, ["after_cleanup"]);
        assert_eq!(plugin.options["line_breaks"], PluginOption::Number(2));
        assert_eq!(plugin.ranges["line_breaks"], (0, 2));
        assert!(!plugin.enabled);
        let mut more = plugin.options.clone();
        more.insert("line_breaks".into(), PluginOption::Number(3));
        let refused = plugin.clone().with_options(more.clone()).unwrap_err();
        assert!(refused.to_string().contains("between 0 and 2"));
        more.insert("line_breaks".into(), PluginOption::Text("2".into()));
        assert!(plugin.with_options(more).is_err());
    }

    #[test]
    fn headers_that_break_the_contract_are_refused() {
        assert!(read(json!({})).is_ok());
        assert!(read(json!({ "options": { "a": true, "b": 3, "c": "x" } })).is_ok());
        for bad in [
            json!({ "api": 2 }),
            json!({ "api": 1.5 }),
            json!({ "permissions": [] }),
            json!({ "id": "Upper" }),
            json!({ "id": "" }),
            json!({ "name": "" }),
            json!({ "name": "<b>" }),
            json!({ "name": "two\nlines" }),
            json!({ "version": "v1" }),
            json!({ "triggers": [] }),
            json!({ "triggers": ["events.gap"] }),
            json!({ "triggers": ["after_cleanup", "after_cleanup"] }),
            json!({ "options": { "Bad": 1 } }),
            json!({ "options": { "a": 1.5 } }),
            json!({ "options": { "a": 2_000_000 } }),
            json!({ "options": { "a": null } }),
            json!({ "options": { "a": 5 }, "ranges": { "a": [0, 2] } }),
            json!({ "options": { "a": "x" }, "ranges": { "a": [0, 2] } }),
        ] {
            assert!(read(bad.clone()).is_err(), "{bad} was accepted");
        }
        for raw in [
            "print('hi')",
            "# /// openwhisper\n{}\n# ///\ndef handle(a, b): pass",
            "# /// openwhisper\n# {}\ndef handle(a, b): pass",
        ] {
            assert!(parse(raw.as_bytes(), LOCAL_FILE).is_err());
        }
        assert!(parse(&vec![b' '; MAX_PLUGIN_BYTES + 1], LOCAL_FILE).is_err());
    }

    #[test]
    fn approval_covers_only_the_copy_the_user_saw() {
        let mut settings = AppSettings::default();
        let mut plugin = read(json!({})).unwrap();
        plugin.enabled = true;
        settings.automation.automation_plugins = saved(&[plugin]);
        assert!(installed(&settings)[0].enabled);
        let changed = source("return {'text': 'other'}", json!({}));
        settings.automation.automation_plugins[0]["source"] = json!(changed);
        assert!(!installed(&settings)[0].enabled);
        settings.automation.automation_plugins[0]["origin"] = json!("https://example.com/x.py");
        assert!(installed(&settings).is_empty());
    }

    #[test]
    fn github_links_become_one_raw_file() {
        let raw = |rest: &str| format!("https://raw.githubusercontent.com/me/tools/{rest}");
        for (link, file) in [
            ("https://github.com/me/tools", "HEAD/openwhisper_plugin.py"),
            (
                "https://github.com/me/tools.git/",
                "HEAD/openwhisper_plugin.py",
            ),
            (
                "https://github.com/me/tools/blob/main/a/b.py",
                "main/a/b.py",
            ),
            (
                "https://raw.githubusercontent.com/me/tools/abc/p.py",
                "abc/p.py",
            ),
        ] {
            assert_eq!(github_file(link).unwrap(), raw(file));
        }
        for bad in [
            "http://github.com/me/tools",
            "https://github.com.evil.com/me/tools",
            "https://github.com/me",
            "https://github.com/me/tools/tree/main",
            "https://github.com/me/tools/blob/main/../../x.py",
            "https://github.com/me/tools/blob/main/x.py?token=1",
            "https://github.com/me/tools/blob/main/x.sh",
            "https://github.com/me@evil/tools",
            "https://raw.githubusercontent.com/me/tools/x.py",
        ] {
            assert!(github_file(bad).is_err(), "{bad} was accepted");
        }
    }
}
