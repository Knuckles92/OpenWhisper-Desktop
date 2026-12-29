//! Reconcile compositor-owned shortcuts with the current saved bindings.
//! All commands run on a worker with bounded timeouts, never on a GUI thread.
use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;

use super::{Vocabulary, format_hyprland_bind, hyprland_modmask, normalize_hotkey, parse_hotkey};
use crate::command::{CommandOptions, CommandRunner};

pub(super) use super::{
    LINUX_DBUS_CONTROL_INTERFACE as INTERFACE, LINUX_DBUS_CONTROL_PATH as OBJECT,
    LINUX_DBUS_CONTROL_SERVICE as SERVICE,
};

#[derive(Debug, Deserialize)]
struct Bind {
    modmask: u32,
    key: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    release: bool,
}

#[derive(Default)]
pub(super) struct Bindings {
    owned: BTreeMap<String, Bind>,
}

fn run(runner: &dyn CommandRunner, args: &[&str]) -> Result<String, String> {
    let output = runner
        .run_with_options(
            "hyprctl",
            args,
            None,
            CommandOptions::with_timeout(Duration::from_secs(2)),
        )
        .map_err(|e| e.to_string())?;
    if !output.success() {
        return Err(format!(
            "Hyprland shortcut error: {}",
            output.stderr_lossy().trim()
        ));
    }
    Ok(output.stdout_lossy().trim().to_owned())
}

fn evaluate(runner: &dyn CommandRunner, lua: &str) -> Result<(), String> {
    let reply = run(runner, &["eval", lua])?;
    if reply == "ok" {
        Ok(())
    } else {
        Err(format!("Hyprland did not accept the shortcut: {reply}"))
    }
}

fn quoted(value: &str) -> String {
    serde_json::to_string(value).expect("serialize a string")
}

impl Bind {
    fn shortcut(action: &str, hotkey: &str) -> Result<Self, String> {
        if action.trim().is_empty() || action.chars().any(char::is_control) {
            return Err("Invalid desktop shortcut action".into());
        }
        let (_, key) = format_hyprland_bind(hotkey).map_err(|e| e.to_string())?;
        let parsed = parse_hotkey(
            &normalize_hotkey(hotkey, Vocabulary::Pynput),
            Vocabulary::Pynput,
        );
        Ok(Self {
            modmask: hyprland_modmask(&parsed.modifiers),
            key,
            description: format!("OpenWhisper: {action}"),
            release: false,
        })
    }

    fn sequence(&self) -> String {
        let mut parts = Vec::new();
        for (flag, name) in [(1, "SHIFT"), (4, "CTRL"), (8, "ALT"), (64, "SUPER")] {
            if self.modmask & flag != 0 {
                parts.push(name);
            }
        }
        parts.push(&self.key);
        quoted(&parts.join(" + "))
    }

    fn matches(&self, other: &Self) -> bool {
        self.modmask == other.modmask && self.key.eq_ignore_ascii_case(&other.key)
    }

    fn unbind(&self, runner: &dyn CommandRunner) -> Result<(), String> {
        evaluate(runner, &format!("hl.unbind({})", self.sequence()))
    }

    fn claim(
        &self,
        runner: &dyn CommandRunner,
        action: &str,
        active: &mut Vec<Self>,
    ) -> Result<(), String> {
        let mut press = 0;
        let mut release = 0;
        for existing in active.iter().filter(|existing| self.matches(existing)) {
            if existing.description != self.description {
                return Err("is already used by Hyprland".into());
            }
            if existing.release {
                release += 1;
            } else {
                press += 1;
            }
        }
        if (press, release) == (1, 1) {
            return Ok(());
        }
        if press + release > 0 {
            self.unbind(runner)?;
            active.retain(|b| !self.matches(b));
        }
        // exec_cmd invokes a shell. Quote the whole GVariant argument separately
        // from the Lua string so imported profile IDs always stay data.
        let variant = format!("'{}'", action.replace('\\', "\\\\").replace('\'', "\\'"));
        let arg = format!("'{}'", variant.replace('\'', "'\\''"));
        for released in [false, true] {
            let command = format!(
                "gdbus call --session --dest {SERVICE} --object-path {OBJECT} --method {INTERFACE}.Trigger {arg} {released}"
            );
            let lua = format!(
                "hl.bind({}, hl.dsp.exec_cmd({}), {{description={},release={released}}})",
                self.sequence(),
                quoted(&command),
                quoted(&self.description)
            );
            if let Err(error) = evaluate(runner, &lua) {
                if released {
                    // The press succeeded. Do not leave a key with no matching release.
                    self.unbind(runner)?;
                    active.retain(|b| !self.matches(b));
                }
                return Err(error);
            }
            active.push(Self {
                key: self.key.clone(),
                modmask: self.modmask,
                description: self.description.clone(),
                release: released,
            });
        }
        Ok(())
    }
}

impl Bindings {
    pub(super) fn sync(
        &mut self,
        runner: &dyn CommandRunner,
        desired: &BTreeMap<String, String>,
    ) -> Result<String, String> {
        // Never treat malformed or unavailable compositor state as an empty key map.
        let mut active: Vec<Bind> = serde_json::from_str(&run(runner, &["-j", "binds"])?)
            .map_err(|_| "Cannot read Hyprland shortcuts".to_owned())?;
        let mut issues = Vec::new();
        self.owned.retain(|action, previous| {
            if let Some(key) = desired.get(action)
                && let Ok(next) = Bind::shortcut(action, key)
                && previous.matches(&next)
            {
                return true;
            }
            let mut same = active.iter().filter(|b| previous.matches(b)).peekable();
            if same.peek().is_some() && same.all(|b| b.description == previous.description) {
                if let Err(error) = previous.unbind(runner) {
                    issues.push(error);
                    return true;
                }
                active.retain(|b| !previous.matches(b));
            }
            false
        });
        for (action, hotkey) in desired {
            let result = Bind::shortcut(action, hotkey).and_then(|bind| {
                bind.claim(runner, action, &mut active)?;
                self.owned.insert(action.clone(), bind);
                Ok(())
            });
            if let Err(error) = result {
                issues.push(format!("{hotkey} {error}"));
            }
        }
        Ok(if issues.is_empty() {
            "Desktop shortcuts active".into()
        } else {
            issues.join("; ")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::MockCommandRunner;

    const PRESS: &str =
        r#"[{"key":"KP_Multiply","modmask":12,"description":"OpenWhisper: record_toggle"}]"#;
    const BOTH: &str = r#"[{"key":"kp_multiply","modmask":12,"description":"OpenWhisper: record_toggle"},{"key":"KP_Multiply","modmask":12,"description":"OpenWhisper: record_toggle","release":true}]"#;
    const FOREIGN: &str = r#"[{"key":"KP_Multiply","modmask":12,"description":"Terminal"}]"#;

    #[test]
    fn reload_repair_conflict_and_release_touch_only_our_bindings() {
        let runner = MockCommandRunner::new();
        let mut state = Bindings::default();
        let desired = BTreeMap::from([("record_toggle".into(), "ctrl+alt+kp *".into())]);
        for (snapshot, wanted) in [(FOREIGN, 0), ("[]", 2), (BOTH, 0), (PRESS, 3), ("[]", 2)] {
            runner.clear_recorded();
            runner.push_ok(snapshot);
            for _ in 0..wanted {
                runner.push_ok("ok");
            }
            let status = state.sync(&runner, &desired).unwrap();
            let calls = runner.recorded();
            assert_eq!(calls.len(), wanted + 1);
            assert_eq!(status.contains("already used"), snapshot == FOREIGN);
            if wanted > 0 {
                let press = &calls[wanted - 1].args[1];
                assert!(press.contains("CTRL + ALT + KP_Multiply"));
                assert!(press.contains("org.openwhisper.Control.Trigger"));
                assert!(press.contains("release=false"));
                assert!(calls[wanted].args[1].contains("release=true"));
            }
        }
        runner.clear_recorded();
        runner.push_ok(BOTH);
        runner.push_ok("ok");
        state.sync(&runner, &BTreeMap::new()).unwrap();
        assert!(runner.recorded()[1].args[1].starts_with("hl.unbind"));
        runner.push_ok(BOTH);
        state.sync(&runner, &desired).unwrap();
        runner.clear_recorded();
        runner.push_ok(FOREIGN);
        state.sync(&runner, &BTreeMap::new()).unwrap();
        assert_eq!(runner.recorded().len(), 1);
    }

    #[test]
    fn a_failed_release_is_rolled_back_and_a_failed_query_claims_nothing() {
        let runner = MockCommandRunner::new();
        let mut state = Bindings::default();
        let desired = BTreeMap::from([("cleanup_profile:a'b".into(), "kp -".into())]);
        runner.push_ok("bad json");
        assert!(state.sync(&runner, &desired).is_err());
        assert_eq!(runner.recorded().len(), 1);
        runner.push_ok("[]");
        runner.push_ok("ok");
        runner.push_err(1, "release failed");
        runner.push_ok("ok");
        assert!(
            state
                .sync(&runner, &desired)
                .unwrap()
                .contains("release failed")
        );
        let calls = runner.recorded();
        assert!(calls[2].args[1].contains("KP_Subtract"));
        assert!(calls[4].args[1].starts_with("hl.unbind"));
        assert!(Bind::shortcut("action:\n", "ctrl+x").is_err());
        for (key, symbol) in [
            ("kp +", "KP_Add"),
            ("-", "minus"),
            ("*", "asterisk"),
            (",", "comma"),
            ("caps_lock", "Caps_Lock"),
        ] {
            assert_eq!(Bind::shortcut("record_toggle", key).unwrap().key, symbol);
        }
    }
}
