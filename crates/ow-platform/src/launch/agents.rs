//! Installed coding-agent locations used by GUI sessions with a sparse PATH.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

struct Locations {
    path: Vec<PathBuf>,
    home: Option<PathBuf>,
    local: Option<PathBuf>,
    roaming: Option<PathBuf>,
    npm_prefix: Option<PathBuf>,
    root: PathBuf,
    windows: bool,
    macos: bool,
}

/// Path lookup only. Version and account checks belong to the agent discovery worker.
#[must_use]
pub fn installed_agent_candidates(agent: &str) -> Vec<PathBuf> {
    let absolute = |var| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    Locations {
        path: std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
        home: std::env::home_dir().filter(|p| p.is_absolute()),
        local: absolute("LOCALAPPDATA"),
        roaming: absolute("APPDATA"),
        npm_prefix: absolute("NPM_CONFIG_PREFIX"),
        root: PathBuf::from("/"),
        windows: cfg!(windows),
        macos: cfg!(target_os = "macos"),
    }
    .candidates(agent)
}

impl Locations {
    fn candidates(&self, agent: &str) -> Vec<PathBuf> {
        let command = match agent {
            "claude_code" => "claude",
            "codex" => "codex",
            "opencode_cli" => "opencode",
            _ => return Vec::new(),
        };
        let names = if self.windows {
            vec![format!("{command}.exe"), format!("{command}.cmd")]
        } else {
            vec![command.to_owned()]
        };
        let in_dir = |dir: &PathBuf| {
            let base = dir.clone();
            names.iter().map(move |name| base.join(name))
        };
        // Match shutil.which: only the first PATH match, never a shadowed
        // executable, plus the reference application's known install locations.
        let first = self
            .path
            .iter()
            .filter(|dir| dir.is_absolute())
            .flat_map(in_dir)
            .find(|p| self.executable(p));
        let mut dirs = Vec::new();
        let mut bundled = Vec::new();
        if let Some(home) = &self.home {
            dirs.push(home.join(".local/bin"));
            match agent {
                "claude_code" => dirs.push(home.join(".claude/local")),
                "opencode_cli" => {
                    dirs.push(home.join(".opencode/bin"));
                    if self.windows {
                        dirs.push(home.join("scoop/shims"));
                    }
                }
                _ => {}
            }
        }
        if self.windows {
            if let Some(local) = &self.local {
                if agent == "codex" {
                    let bin = local.join("OpenAI/Codex/bin");
                    if let Ok(entries) = std::fs::read_dir(&bin) {
                        bundled.extend(
                            entries
                                .flatten()
                                .filter(|entry| {
                                    !entry.file_name().as_encoded_bytes().starts_with(b".")
                                })
                                .map(|entry| entry.path().join("codex.exe")),
                        );
                        bundled.sort();
                    }
                    dirs.push(bin);
                    dirs.push(local.join("Programs/OpenAI/Codex/bin"));
                } else if agent == "opencode_cli" {
                    dirs.push(local.join("Microsoft/WinGet/Links"));
                }
            }
            if let Some(roaming) = &self.roaming {
                dirs.push(roaming.join("npm"));
            }
        } else {
            if self.macos && agent == "codex" {
                for root in std::iter::once(&self.root).chain(&self.home) {
                    dirs.push(root.join("Applications/Codex.app/Contents/Resources"));
                }
            }
            if let Some(prefix) = &self.npm_prefix {
                dirs.push(prefix.join("bin"));
            }
            if let Some(home) = &self.home {
                dirs.push(home.join(".npm-global/bin"));
                dirs.push(home.join(".bun/bin"));
            }
            dirs.push(self.root.join("opt/homebrew/bin"));
            dirs.push(self.root.join("usr/local/bin"));
        }

        let mut seen = HashSet::new();
        first
            .into_iter()
            .chain(dirs.iter().flat_map(in_dir))
            .chain(bundled)
            .filter(|p| self.executable(p))
            .filter(|p| {
                let Ok(mut real) = p.canonicalize() else {
                    return false;
                };
                if self.windows {
                    real.as_mut_os_string().make_ascii_lowercase();
                }
                seen.insert(real)
            })
            .collect()
    }

    fn executable(&self, path: &Path) -> bool {
        if !path.is_absolute() || !path.is_file() {
            return false;
        }
        #[cfg(unix)]
        if !self.windows {
            use std::os::unix::ffi::OsStrExt;
            let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
                return false;
            };
            // SAFETY: access only reads this live NUL-terminated filesystem path.
            #[allow(unsafe_code)]
            return unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 };
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locations(root: &Path) -> Locations {
        Locations {
            path: vec![root.join("empty")],
            home: Some(root.join("home")),
            local: Some(root.join("local")),
            roaming: Some(root.join("roaming")),
            npm_prefix: Some(root.join("prefix")),
            root: root.to_owned(),
            windows: false,
            macos: true,
        }
    }

    fn installed(root: &Path, path: &str) -> PathBuf {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, []).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        file
    }

    #[test]
    fn sparse_gui_path_uses_only_known_agent_installs_and_deduplicates_path() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut loc = locations(root);
        let local = installed(root, "home/.local/bin/claude");
        let brew = installed(root, "opt/homebrew/bin/claude");
        let bundle = installed(root, "Applications/Codex.app/Contents/Resources/codex");
        let npm = installed(root, "prefix/bin/opencode");
        installed(root, "home/.claude/local/codex");
        std::fs::create_dir_all(root.join("home/.bun/bin/claude")).unwrap();
        assert_eq!(loc.candidates("codex"), [bundle]);
        assert_eq!(loc.candidates("opencode_cli"), [npm]);
        assert_eq!(loc.candidates("claude_code"), [local.clone(), brew.clone()]);
        loc.path = vec![root.join("opt/homebrew/bin"), root.join("shadowed")];
        installed(root, "shadowed/claude");
        assert_eq!(loc.candidates("claude_code"), [brew, local]);
        assert!(loc.candidates("../unrelated").is_empty());
    }

    #[test]
    fn windows_installs_cover_only_known_names_and_immediate_codex_versions() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut loc = locations(root);
        loc.windows = true;
        loc.macos = false;
        let bundled = installed(root, "local/OpenAI/Codex/bin/abc/codex.exe");
        let shim = installed(root, "roaming/npm/codex.cmd");
        let winget = installed(root, "local/Microsoft/WinGet/Links/opencode.exe");
        installed(root, "local/OpenAI/Codex/bin/abc/subdir/codex.exe");
        installed(root, "home/.local/bin/claude.ps1");
        assert_eq!(loc.candidates("codex"), [shim, bundled]);
        assert_eq!(loc.candidates("opencode_cli"), [winget]);
        assert!(loc.candidates("claude_code").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn aliases_are_probed_once_and_non_executables_never_enter_the_list() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let loc = locations(root);
        let real = installed(root, "home/.local/bin/claude");
        let alias = root.join("home/.claude/local/claude");
        std::fs::create_dir_all(alias.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&real, alias).unwrap();
        std::fs::write(root.join("home/.local/bin/codex"), []).unwrap();
        assert_eq!(loc.candidates("claude_code"), [real]);
        assert!(loc.candidates("codex").is_empty());
    }
}
