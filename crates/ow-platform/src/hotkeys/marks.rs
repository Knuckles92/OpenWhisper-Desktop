//! Temporary walkthrough shortcuts. Never replace a permanent registration,
//! including profile, transform or action shortcuts chosen during a session.
use super::{
    HotkeyBackend, HotkeyEvent, HotkeyRegistration, TriggerMode, Vocabulary, normalize_hotkey,
};

const SHORTCUTS: [(&str, &str); 2] = [
    ("walkthrough_marks:keep_marks", "f8"),
    ("walkthrough_marks:clear", "f9"),
];

#[derive(Default)]
pub struct MarkBindings {
    owner: Option<String>,
    allowed: [bool; 2],
    registered: [bool; 2],
}

impl MarkBindings {
    /// Called after the regular keyboard registrations have been rebuilt.
    pub fn rebind<'a>(&mut self, backend: &dyn HotkeyBackend, used: impl Iterator<Item = &'a str>) {
        self.registered = [false; 2];
        self.allowed = [backend.is_enabled(); 2];
        for hotkey in used {
            let normalized = normalize_hotkey(hotkey, Vocabulary::platform_default());
            for (index, (_, key)) in SHORTCUTS.iter().enumerate() {
                if normalized.eq_ignore_ascii_case(key) {
                    self.allowed[index] = false;
                }
            }
        }
        self.register(backend);
    }

    fn register(&mut self, backend: &dyn HotkeyBackend) {
        let Some(owner) = &self.owner else {
            return;
        };
        for (i, (action, key)) in SHORTCUTS.into_iter().enumerate() {
            if self.allowed[i] {
                self.registered[i] = backend
                    .register_binding(HotkeyRegistration {
                        id: format!("{owner}{action}"),
                        action: action.to_owned(),
                        hotkey: key.into(),
                        trigger_mode: TriggerMode::Toggle,
                        suppress: true,
                    })
                    .is_ok();
            }
        }
    }

    /// Release just the temporary keys when paused, in the picker or closed.
    pub fn activate(&mut self, backend: &dyn HotkeyBackend, owner: Option<&str>) -> [bool; 2] {
        if owner != self.owner.as_deref() {
            if let Some(old) = self.owner.take() {
                for (i, (action, _)) in SHORTCUTS.into_iter().enumerate() {
                    if self.registered[i] {
                        let _ = backend.unregister_binding(&format!("{old}{action}"));
                        self.registered[i] = false;
                    }
                }
            }
            self.owner = owner.map(str::to_owned);
            self.register(backend);
        }
        self.registered
    }

    /// Reject events queued under another session or an old shortcut map.
    pub fn resolve(&self, event: &HotkeyEvent) -> Option<(&str, &'static str)> {
        let owner = self.owner.as_deref()?;
        let (i, (action, _)) = SHORTCUTS
            .iter()
            .enumerate()
            .find(|(_, (id, _))| *id == event.action)?;
        if self.registered[i] && event.binding_id.strip_prefix(owner) == Some(action) {
            Some((owner, action.strip_prefix("walkthrough_marks:")?))
        } else {
            None
        }
    }
}
