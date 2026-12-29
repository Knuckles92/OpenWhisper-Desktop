//! Resolve the optional media tools without asking a shell or searching the input directory.
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaTools {
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

#[derive(Default)]
struct Locations {
    windows: bool,
    path: Vec<PathBuf>,
    programs: Vec<PathBuf>,
    winget: Vec<PathBuf>,
    app_dir: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
}

fn local_absolute(path: &Path) -> bool {
    if !path.is_absolute() || path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        // Exclude UNC, device namespaces and drive-relative names.
        matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    true
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|value| !value.as_encoded_bytes().trim_ascii().is_empty())
        .map(PathBuf::from)
}

/// Look up FFmpeg and FFprobe together so an explicit FFmpeg install can provide both.
/// Never fall back to another copy when an explicit override is broken.
#[must_use]
pub fn media_tools() -> MediaTools {
    let mut locations = Locations {
        windows: cfg!(windows),
        path: std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .filter(|p| local_absolute(p))
            .collect(),
        ffmpeg: env_path("OPENWHISPER_FFMPEG"),
        ffprobe: env_path("OPENWHISPER_FFPROBE"),
        ..Default::default()
    };
    if locations.windows {
        locations.app_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned));
        for base in [
            env_path("LOCALAPPDATA"),
            std::env::home_dir().map(|d| d.join("AppData/Local")),
        ]
        .into_iter()
        .flatten()
        .filter(|d| local_absolute(d))
        {
            if !locations.programs.contains(&base.join("Programs")) {
                locations.programs.push(base.join("Programs"));
                locations.winget.push(base.join("Microsoft/WinGet"));
            }
        }
        for base in [env_path("ProgramFiles"), env_path("ProgramFiles(x86)")]
            .into_iter()
            .flatten()
            .filter(|d| local_absolute(d))
        {
            locations.winget.push(base.join("WinGet"));
            locations.programs.push(base);
        }
    } else {
        // macOS graphical launches in particular may omit Homebrew from PATH.
        if cfg!(target_os = "macos") {
            locations.path.push("/opt/homebrew/bin".into());
        }
        locations
            .path
            .extend([PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")]);
    }
    locations.resolve()
}

impl Locations {
    fn executable(&self, path: &Path) -> bool {
        if !local_absolute(path) || !path.is_file() {
            return false;
        }
        if self.windows {
            return path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata()
                .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        true
    }

    fn find(
        &self,
        name: &str,
        override_path: Option<&Path>,
        sibling: Option<&Path>,
    ) -> Option<PathBuf> {
        let filename = if self.windows {
            format!("{name}.exe")
        } else {
            name.into()
        };
        if let Some(path) = override_path {
            if path.is_absolute() {
                return self.executable(path).then(|| path.to_owned());
            }
            // Retain explicitly named PATH commands without resolving relative paths against cwd.
            if path.file_name() != Some(path.as_os_str()) {
                return None;
            }
            let mut program = path.to_owned();
            if self.windows && program.extension().is_none() {
                program.set_extension("exe");
            }
            return self
                .path
                .iter()
                .map(|d| d.join(&program))
                .find(|p| self.executable(p));
        }
        if let Some(path) = sibling
            .and_then(Path::parent)
            .map(|dir| dir.join(&filename))
            && self.executable(&path)
        {
            return Some(path);
        }
        if let Some(path) = self
            .path
            .iter()
            .map(|d| d.join(&filename))
            .find(|p| self.executable(p))
        {
            return Some(path);
        }
        if !self.windows {
            return None;
        }
        if let Some(app) = &self.app_dir
            && self
                .programs
                .iter()
                .any(|base| app.starts_with(base) && app != base)
        {
            for dir in [app.to_owned(), app.join("ffmpeg/bin")] {
                let file = dir.join(&filename);
                if self.executable(&file) {
                    return Some(file);
                }
            }
        }
        for base in &self.programs {
            let path = base.join("FFmpeg/bin").join(&filename);
            if self.executable(&path) {
                return Some(path);
            }
        }
        for base in &self.winget {
            let link = base.join("Links").join(&filename);
            if self.executable(&link) {
                return Some(link);
            }
            // WinGet may install the archive without adding aliases. Check only
            // known package IDs and their version folder, never unrelated packages.
            for id in [
                "Gyan.FFmpeg",
                "Gyan.FFmpeg.Essentials",
                "Gyan.FFmpeg.Shared",
            ] {
                let root = base
                    .join("Packages")
                    .join(format!("{id}_Microsoft.Winget.Source_8wekyb3d8bbwe"));
                if !local_absolute(&root) || !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                let Ok(entries) = root.read_dir() else {
                    continue;
                };
                let mut versions: Vec<_> = entries
                    .flatten()
                    .filter(|entry| {
                        entry.file_type().is_ok_and(|t| t.is_dir())
                            && entry.file_name().as_encoded_bytes().starts_with(b"ffmpeg-")
                    })
                    .map(|entry| entry.path())
                    .collect();
                versions.sort();
                for version in versions.into_iter().rev().chain(std::iter::once(root)) {
                    let dir = version.join("bin");
                    let file = dir.join(&filename);
                    if dir.symlink_metadata().is_ok_and(|m| m.is_dir())
                        && file.symlink_metadata().is_ok_and(|m| m.is_file())
                        && self.executable(&file)
                    {
                        return Some(file);
                    }
                }
            }
        }
        None
    }

    fn resolve(&self) -> MediaTools {
        let ffmpeg = self.find(
            "ffmpeg",
            self.ffmpeg.as_deref(),
            self.ffprobe.as_deref().filter(|p| self.executable(p)),
        );
        let ffprobe = self.find("ffprobe", self.ffprobe.as_deref(), ffmpeg.as_deref());
        MediaTools { ffmpeg, ffprobe }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(parent: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(parent).unwrap();
        let path = parent.join(name);
        std::fs::write(&path, b"inert test fixture").unwrap();
        path
    }

    #[test]
    fn winget_package_without_links_and_unrelated_directories() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("Microsoft/WinGet");
        let locations = Locations {
            windows: true,
            winget: vec![base.clone()],
            ..Default::default()
        };
        fixture(
            &base.join("Packages/Other.FFmpeg/ffmpeg-1/bin"),
            "ffmpeg.exe",
        );
        let pkg = base.join("Packages/Gyan.FFmpeg_Microsoft.Winget.Source_8wekyb3d8bbwe");
        fixture(&pkg.join("downloads/bin"), "ffmpeg.exe");
        assert_eq!(locations.resolve(), MediaTools::default());
        let bin = pkg.join("ffmpeg-9.0-full_build/bin");
        let decoder = fixture(&bin, "ffmpeg.exe");
        let probe = fixture(&bin, "ffprobe.exe");
        assert_eq!(
            locations.resolve(),
            MediaTools {
                ffmpeg: Some(decoder),
                ffprobe: Some(probe)
            }
        );
        let linked = fixture(&base.join("Links"), "ffmpeg.exe");
        assert_eq!(locations.resolve().ffmpeg, Some(linked));
    }

    #[test]
    fn overrides_and_matching_siblings_take_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("one/bin");
        let default = fixture(&bin, "ffmpeg.exe");
        let probe = fixture(&dir.path().join("two"), "ffprobe.exe");
        let mut locations = Locations {
            windows: true,
            path: vec![bin.clone(), dir.path().join("two")],
            ..Default::default()
        };
        assert_eq!(
            locations.resolve(),
            MediaTools {
                ffmpeg: Some(default),
                ffprobe: Some(probe.clone())
            }
        );
        let custom = dir.path().join("My Tools");
        locations.ffmpeg = Some(fixture(&custom, "my-decoder.exe"));
        let sibling = fixture(&custom, "ffprobe.exe");
        assert_eq!(
            locations.resolve(),
            MediaTools {
                ffmpeg: locations.ffmpeg.clone(),
                ffprobe: Some(sibling)
            }
        );
        locations.ffprobe = Some(probe.clone());
        assert_eq!(locations.resolve().ffprobe, Some(probe));
        locations.ffmpeg = Some(dir.path().join("missing.exe"));
        assert!(locations.resolve().ffmpeg.is_none());
        locations.ffmpeg = Some("ffmpeg".into());
        assert_eq!(locations.resolve().ffmpeg, Some(bin.join("ffmpeg.exe")));
    }

    #[test]
    fn only_absolute_executables_and_trusted_side_by_side_installs_are_eligible() {
        let dir = tempfile::tempdir().unwrap();
        let programs = dir.path().join("Program Files");
        let app = programs.join("OpenWhisper");
        let unsafe_dir = dir.path().join("Downloads");
        fixture(&unsafe_dir, "ffmpeg.exe");
        fixture(&app, "ffmpeg.cmd");
        fixture(&app, "ffmpeg.bat");
        let mut locations = Locations {
            windows: true,
            app_dir: Some(unsafe_dir),
            path: vec![".".into(), "relative".into(), PathBuf::new()],
            programs: vec![programs.clone()],
            ..Default::default()
        };
        assert_eq!(locations.resolve(), MediaTools::default());
        locations.app_dir = Some(app.clone());
        assert_eq!(locations.resolve(), MediaTools::default());
        let probe = fixture(&programs.join("FFmpeg/bin"), "ffprobe.exe");
        let decoder = fixture(&app.join("ffmpeg/bin"), "ffmpeg.exe");
        assert_eq!(
            locations.resolve(),
            MediaTools {
                ffmpeg: Some(decoder),
                ffprobe: Some(probe)
            }
        );
        locations.ffmpeg = Some(app.join("ffmpeg.cmd"));
        locations.ffprobe = Some("../ffprobe.exe".into());
        assert_eq!(locations.resolve(), MediaTools::default());
    }
}
