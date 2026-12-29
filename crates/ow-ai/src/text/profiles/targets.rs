//! Match Windows executables, macOS bundle IDs and Linux window classes
//! the same way for automatic selection and duplicate assignments.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::text::vocabulary::fold_str;

// services/focus_context/catalog.py, _APPS. Only names that differ from
// the ordinary filename/bundle formatting below need an explicit mapping.
static APP_NAMES: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    let apps: &[(&str, &[&str])] = &[
        ("airmail", &["it.bloop.airmail2"]),
        (
            "android studio",
            &[
                "com.google.android.studio",
                "jetbrains-studio",
                "studio64.exe",
            ],
        ),
        ("arc", &["company.thebrowser.browser"]),
        ("black box", &["com.raggesilver.blackbox"]),
        ("brave", &["brave-browser", "com.brave.browser"]),
        ("chatgpt", &["com.openai.chat"]),
        ("chrome", &["google-chrome"]),
        ("chromium", &["chromium-browser"]),
        ("claude", &["com.anthropic.claudefordesktop"]),
        ("clion", &["clion64.exe", "jetbrains-clion"]),
        ("console", &["cmd.exe", "conhost.exe"]),
        ("cool-retro-term", &["cool-retro-term"]),
        ("cursor", &["com.todesktop.230313mzl4w4u92"]),
        ("datagrip", &["datagrip64.exe", "jetbrains-datagrip"]),
        (
            "edge",
            &["com.microsoft.edgemac", "microsoft-edge", "msedge.exe"],
        ),
        ("em client", &["mailclient.exe"]),
        ("foot", &["footclient"]),
        ("git bash", &["mintty.exe"]),
        ("goland", &["goland64.exe", "jetbrains-goland"]),
        (
            "intellij idea",
            &[
                "com.jetbrains.intellij",
                "com.jetbrains.intellij.ce",
                "idea.exe",
                "idea64.exe",
                "jetbrains-idea",
                "jetbrains-idea-ce",
            ],
        ),
        (
            "libreoffice",
            &["libreoffice-writer", "soffice.bin", "soffice.exe"],
        ),
        ("mail", &["hxoutlook.exe"]),
        ("mattermost", &["com.mattermost.desktop"]),
        ("messages", &["com.apple.mobilesms"]),
        ("messenger", &["com.facebook.archon"]),
        (
            "neovim",
            &[
                "com.neovide.neovide",
                "neovide",
                "neovide.exe",
                "nvim-qt",
                "nvim-qt.exe",
            ],
        ),
        ("notion", &["notion.id"]),
        ("onenote", &["com.microsoft.onenote.mac"]),
        ("outlook", &["olk.exe"]),
        ("phpstorm", &["jetbrains-phpstorm", "phpstorm64.exe"]),
        ("powerpoint", &["powerpnt.exe"]),
        ("powershell", &["pwsh.exe"]),
        (
            "pycharm",
            &[
                "com.jetbrains.pycharm.ce",
                "jetbrains-pycharm",
                "jetbrains-pycharm-ce",
                "pycharm64.exe",
            ],
        ),
        ("rider", &["jetbrains-rider", "rider64.exe"]),
        (
            "rocket.chat",
            &["chat.rocket", "rocket.chat", "rocket.chat.exe"],
        ),
        ("rubymine", &["jetbrains-rubymine", "rubymine64.exe"]),
        ("rustrover", &["jetbrains-rustrover", "rustrover64.exe"]),
        ("signal", &["org.whispersystems.signal-desktop"]),
        ("slack", &["com.tinyspeck.slackmacgap"]),
        (
            "spark",
            &[
                "com.readdle.smartemail-mac",
                "com.readdle.spark-desktop",
                "spark desktop.exe",
            ],
        ),
        ("st", &["st-256color"]),
        ("sublime text", &["com.sublimetext.3", "com.sublimetext.4"]),
        ("superhuman", &["com.superhuman.electron"]),
        (
            "teams",
            &["com.microsoft.teams2", "ms-teams.exe", "teams-for-linux"],
        ),
        (
            "telegram",
            &[
                "org.telegram.desktop",
                "telegram-desktop",
                "telegramdesktop",
            ],
        ),
        (
            "terminal",
            &[
                "gnome-terminal",
                "gnome-terminal-server",
                "kgx",
                "org.gnome.console",
                "urxvt",
                "xfce4-terminal",
                "xterm",
            ],
        ),
        ("viber", &["com.viber.osx"]),
        ("vim", &["gvim", "gvim.exe", "org.vim.macvim"]),
        ("visual studio", &["devenv.exe"]),
        ("vivaldi", &["vivaldi-stable"]),
        (
            "vs code",
            &["code", "code-oss", "code.exe", "com.microsoft.vscode"],
        ),
        ("warp", &["dev.warp.warp-stable"]),
        (
            "webex",
            &["ciscocollabhost.exe", "com.cisco.webexmeetingsapp"],
        ),
        ("webstorm", &["jetbrains-webstorm", "webstorm64.exe"]),
        ("wezterm", &["wezterm-gui", "wezterm-gui.exe"]),
        ("whatsapp", &["whatsapp.root.exe"]),
        (
            "windows terminal",
            &["openconsole.exe", "windowsterminal.exe"],
        ),
        ("word", &["winword.exe"]),
        ("zoom", &["us.zoom.xos"]),
        ("zulip", &["org.zulip.zulip-electron"]),
    ];
    apps.iter()
        .flat_map(|&(name, ids)| ids.iter().map(move |&id| (id, name)))
        .collect()
});

pub(super) fn key(text: &str) -> String {
    let text = text.trim();
    if text.is_ascii() {
        text.to_ascii_lowercase()
    } else {
        fold_str(text)
    }
}

fn app_keys(id: &str) -> [String; 3] {
    let stem = [".exe", ".app", ".bin"]
        .into_iter()
        .find_map(|suffix| id.strip_suffix(suffix))
        .unwrap_or(id);
    let name = match APP_NAMES.get(id) {
        Some(name) => (*name).to_owned(),
        None => {
            let last = if stem.contains(' ') {
                stem
            } else {
                stem.rsplit('.').next().unwrap_or(stem)
            };
            last.split(['_', '-'])
                .filter(|word| !word.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
                .trim()
                .to_owned()
        }
    };
    [id.to_owned(), stem.to_owned(), name]
}

pub(super) fn focused_app(id: &str, name: &str) -> HashSet<String> {
    let mut keys = HashSet::from(app_keys(&key(id)));
    keys.insert(key(name));
    keys.remove("");
    keys
}

/// Existing targets conflict only if a single window could match both.
/// Check custom IDs in both directions as well as the known application IDs.
pub(super) fn overlapping<'a>(
    targets: &[String],
    assigned: impl Iterator<Item = &'a String>,
) -> HashSet<String> {
    let requested: HashSet<_> = targets
        .iter()
        .map(|s| key(s))
        .filter(|s| !s.is_empty())
        .collect();
    if requested.is_empty() {
        return HashSet::new();
    }
    let existing: HashSet<_> = assigned.map(|s| key(s)).collect();
    if existing.is_empty() {
        return HashSet::new();
    }
    let mut conflicts = HashSet::new();
    let candidates = requested
        .iter()
        .chain(&existing)
        .map(String::as_str)
        .chain(APP_NAMES.keys().copied());
    for id in candidates {
        let keys = app_keys(id);
        if keys.iter().any(|k| requested.contains(k)) {
            conflicts.extend(keys.into_iter().filter(|k| existing.contains(k)));
        }
    }
    conflicts
}
