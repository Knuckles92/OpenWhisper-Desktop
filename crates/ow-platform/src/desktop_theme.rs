//! Desktop appearance is a session default. Probing it never writes preferences.
use ow_core::settings::{AppearanceSettings, UiTheme};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const PALETTE: &str = "omarchy/current/theme/colors.toml";
const MAX_BYTES: u64 = 64 * 1024;

fn paths() -> Vec<PathBuf> {
    let home = std::env::home_dir();
    [
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CONFIG_HOME", ".config"),
    ]
    .into_iter()
    .filter_map(|(key, suffix)| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| home.as_ref().map(|base| base.join(suffix)))
            .map(|dir| dir.join(PALETTE))
    })
    .collect()
}

fn detect(
    override_ui: &str,
    linux: bool,
    installed: bool,
    files: &[PathBuf],
    release: &Path,
) -> bool {
    match override_ui.trim().to_ascii_lowercase().as_str() {
        "classic" => false,
        "omarchy" => true,
        _ => {
            linux
                && (installed
                    || files.iter().any(|path| path.is_file())
                    || std::fs::read_to_string(release).is_ok_and(|text| {
                        text.lines()
                            .any(|line| matches!(line.trim(), "ID=omarchy" | "ID=\"omarchy\""))
                    }))
        }
    }
}

fn desktop() -> bool {
    static DESKTOP: OnceLock<bool> = OnceLock::new();
    *DESKTOP.get_or_init(|| {
        detect(
            &std::env::var("OPENWHISPER_UI").unwrap_or_default(),
            cfg!(target_os = "linux"),
            std::env::var_os("OMARCHY_PATH").is_some_and(|v| !v.is_empty()),
            &paths(),
            Path::new("/etc/os-release"),
        )
    })
}

fn resolve(settings: &AppearanceSettings, omarchy: bool) -> UiTheme {
    if settings.ui_theme_inherited && omarchy && settings.ui_theme == UiTheme::Dark {
        UiTheme::Omarchy
    } else {
        settings.ui_theme
    }
}

/// Project the session default for the UI and MCP without persisting it.
pub fn effective(settings: &AppearanceSettings) -> UiTheme {
    resolve(settings, desktop())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct DesktopPalette {
    pub desktop: bool,
    pub mode: Option<UiTheme>,
    pub colors: BTreeMap<String, String>,
}

fn read(path: &Path) -> Option<(UiTheme, BTreeMap<String, String>)> {
    if !path.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() as u64 > MAX_BYTES {
        return None;
    }
    let raw = text.parse::<toml::Table>().ok()?;
    let mut colors = BTreeMap::new();
    for (key, aliases) in [
        ("background", &["background"][..]),
        ("foreground", &["foreground"]),
        ("surface", &["lighter_background", "lighter_bg"]),
        ("bright", &["bright_foreground", "bright_fg"]),
        ("accent", &["accent", "blue", "color4"]),
        ("cyan", &["cyan", "color6"]),
        ("success", &["green", "color2"]),
        ("danger", &["red", "color1"]),
        ("warning", &["yellow", "color3"]),
        ("purple", &["magenta", "color5"]),
    ] {
        if let Some(color) = aliases.iter().find_map(|name| {
            raw.get(*name)?.as_str().filter(|s| {
                s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
            })
        }) {
            colors.insert(key.to_owned(), color.to_ascii_lowercase());
        }
    }
    let bg = colors.get("background")?;
    colors.get("foreground")?;
    let mode = match raw.get("mode").and_then(toml::Value::as_str) {
        Some("light") => UiTheme::Light,
        Some("dark") => UiTheme::Dark,
        _ => {
            let rgb = [1, 3, 5].map(|i| u8::from_str_radix(&bg[i..i + 2], 16).unwrap_or(0));
            let lightness = u16::from(*rgb.iter().min()?) + u16::from(*rgb.iter().max()?);
            if lightness < 255 {
                UiTheme::Dark
            } else {
                UiTheme::Light
            }
        }
    };
    Some((mode, colors))
}

fn load(preference: UiTheme, desktop: bool, files: &[PathBuf]) -> DesktopPalette {
    let mut palette = DesktopPalette {
        desktop,
        ..Default::default()
    };
    if (preference == UiTheme::Omarchy || (desktop && preference == UiTheme::System))
        && let Some((mode, colors)) = files.iter().find_map(|path| read(path))
    {
        palette.mode = Some(mode);
        palette.colors = colors;
    }
    palette
}

/// Reopen the named files on every poll. Omarchy atomically swaps the theme
/// directory, so retaining a file handle or watching its inode misses updates.
pub fn palette(preference: UiTheme) -> DesktopPalette {
    load(preference, desktop(), &paths())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_default_preserves_explicit_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path().join("os-release");
        std::fs::write(&release, "ID=\"omarchy\"\n").unwrap();
        assert!(detect("auto", true, false, &[], &release));
        assert!(!detect("auto", false, true, &[], &release));
        assert!(!detect("CLASSIC", true, true, &[], &release));
        assert!(detect("Omarchy", false, false, &[], &release));
        let mut settings = AppearanceSettings::default();
        assert_eq!(resolve(&settings, true), UiTheme::Omarchy);
        assert_eq!(resolve(&settings, false), UiTheme::Dark);
        settings.ui_theme_inherited = false;
        for explicit in [
            UiTheme::Dark,
            UiTheme::Light,
            UiTheme::System,
            UiTheme::Omarchy,
        ] {
            settings.ui_theme = explicit;
            assert_eq!(resolve(&settings, true), explicit);
            assert_eq!(resolve(&settings, false), explicit);
        }
    }

    #[test]
    fn desktop_palette_follows_replacement_and_skips_bad_files_and_values() {
        let root = tempfile::tempdir().unwrap();
        let paths = ["state", "config"].map(|name| root.path().join(name).join(PALETTE));
        for path in &paths {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        std::fs::write(&paths[0], "background='red; }'\nforeground='#FFFFFF'").unwrap();
        std::fs::write(&paths[1], "background='#111111'\nforeground='#EEEEEE'\naccent='url(x)'\ncolor4='#77aaFF'\nunknown='#ff0000'").unwrap();
        assert!(detect(
            "",
            true,
            false,
            &paths,
            &root.path().join("missing")
        ));
        let first = load(UiTheme::System, true, &paths);
        assert_eq!(first.mode, Some(UiTheme::Dark));
        assert_eq!(first.colors["accent"], "#77aaff");
        assert_eq!(first.colors.len(), 3);
        let next = root.path().join("replacement");
        std::fs::write(&next, "background='#eeeeee'\nforeground='#222222'").unwrap();
        std::fs::rename(next, &paths[0]).unwrap();
        assert_eq!(
            load(UiTheme::Omarchy, false, &paths).mode,
            Some(UiTheme::Light)
        );
        for (theme, active) in [
            (UiTheme::Dark, true),
            (UiTheme::Light, true),
            (UiTheme::System, false),
        ] {
            assert!(load(theme, active, &paths).colors.is_empty());
        }
        std::fs::write(&paths[0], "not toml").unwrap();
        std::fs::write(&paths[1], "foreground='#eeeeee'").unwrap();
        assert_eq!(load(UiTheme::Omarchy, true, &paths).mode, None);
    }
}
