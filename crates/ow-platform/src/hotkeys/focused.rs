//! Main window and Scratchpad fallback on Linux when no global listener is running.
use super::{LinuxHotkeyState, RawInputEvent};
use gtk::{
    gdk::{EventKey, ModifierType},
    glib::Propagation,
    prelude::WidgetExt,
};
use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Instant,
};

fn key_name(symbol: &str, character: Option<char>) -> Option<String> {
    let name = match symbol {
        "KP_Multiply" => "kp *",
        "KP_Subtract" => "kp -",
        "KP_Add" => "kp +",
        "KP_Divide" => "kp /",
        "KP_Decimal" | "KP_Delete" => "kp .",
        "KP_Enter" => "kp enter",
        "KP_Insert" => "kp 0",
        "KP_End" => "kp 1",
        "KP_Down" => "kp 2",
        "KP_Page_Down" | "KP_Next" => "kp 3",
        "KP_Left" => "kp 4",
        "KP_Begin" => "kp 5",
        "KP_Right" => "kp 6",
        "KP_Home" => "kp 7",
        "KP_Up" => "kp 8",
        "KP_Page_Up" | "KP_Prior" => "kp 9",
        "Escape" => "esc",
        "Return" => "enter",
        "Tab" | "ISO_Left_Tab" => "tab",
        "BackSpace" => "backspace",
        "space" => "space",
        "Prior" => "page_up",
        "Next" => "page_down",
        "Print" => "print_screen",
        "Insert" | "Home" | "End" | "Page_Up" | "Page_Down" | "Delete" | "Left" | "Right"
        | "Up" | "Down" | "Caps_Lock" | "Num_Lock" | "Scroll_Lock" | "Pause" | "Menu" => {
            return Some(symbol.to_ascii_lowercase());
        }
        _ => {
            if let Some(n) = symbol.strip_prefix("KP_")
                && n.len() == 1
                && n.as_bytes()[0].is_ascii_digit()
            {
                return Some(format!("kp {n}"));
            }
            if let Some(n) = symbol.strip_prefix('F')
                && matches!(n.parse::<u8>(), Ok(1..=24))
            {
                return Some(symbol.to_ascii_lowercase());
            }
            return character
                .filter(|v| !v.is_control())
                .map(|v| v.to_ascii_lowercase().to_string());
        }
    };
    Some(name.to_owned())
}

struct Focused {
    inner: Arc<Mutex<LinuxHotkeyState>>,
    down: RefCell<HashMap<u16, String>>,
    clock: Instant,
}

impl Focused {
    fn key(&self, event: &EventKey, pressed: bool) -> Propagation {
        let code = event.hardware_keycode();
        let swallow = if pressed {
            let val = event.keyval();
            let Some(name) = key_name(val.name().as_deref().unwrap_or(""), val.to_unicode()) else {
                return Propagation::Proceed;
            };
            self.press(code, name, event.state())
        } else {
            self.release(code)
        };
        if swallow {
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    }

    fn press(&self, code: u16, name: String, mods: ModifierType) -> bool {
        // Remember the physical key so early Shift/Num Lock changes cannot strand a hold.
        let mut down = self.down.borrow_mut();
        if down.contains_key(&code) {
            return true;
        }
        if self.send(&name, true, mods) {
            down.insert(code, name);
            true
        } else {
            false
        }
    }

    fn release(&self, code: u16) -> bool {
        if let Some(name) = self.down.borrow_mut().remove(&code) {
            self.send(&name, false, ModifierType::empty());
            return true;
        }
        false
    }

    fn blur(&self) {
        for (_, name) in self.down.borrow_mut().drain() {
            self.send(&name, false, ModifierType::empty());
        }
    }

    fn send(&self, name: &str, pressed: bool, mods: ModifierType) -> bool {
        let (decision, callback) = {
            let mut state = self.inner.lock().expect("lock linux hotkey state");
            if state.callback.is_none() || (pressed && (state.installed || state.capturing)) {
                return false;
            }
            let matcher = &mut state.matcher;
            matcher.pressed_modifiers.clear();
            if pressed {
                for (flag, label) in [
                    (ModifierType::SHIFT_MASK, "shift"),
                    (ModifierType::CONTROL_MASK, "ctrl"),
                    (ModifierType::MOD1_MASK, "alt"),
                    (
                        ModifierType::SUPER_MASK
                            | ModifierType::META_MASK
                            | ModifierType::MOD4_MASK,
                        "cmd",
                    ),
                ] {
                    if mods.intersects(flag) {
                        matcher.pressed_modifiers.insert(label.into());
                    }
                }
            }
            let decision = matcher.process(RawInputEvent::Key {
                key: name.to_owned(),
                pressed,
                injected: false,
                extra_info: 0,
                timestamp_secs: self.clock.elapsed().as_secs_f64(),
            });
            // Ordinary typing belongs to the webview. Don't keep it in the matcher.
            if pressed && !decision.swallow {
                matcher.pressed_keys.remove(name);
            }
            (decision, state.callback.clone())
        };
        if let Some(callback) = callback {
            for ev in decision.events {
                callback(ev);
            }
        }
        decision.swallow
    }
}

pub(super) fn listen(window: &gtk::ApplicationWindow, inner: &Arc<Mutex<LinuxHotkeyState>>) {
    inner
        .lock()
        .expect("lock linux hotkey state")
        .focused_fallback = true;
    let keys = Rc::new(Focused {
        inner: inner.clone(),
        down: RefCell::default(),
        clock: Instant::now(),
    });
    let press = keys.clone();
    let release = keys.clone();
    window.connect_key_press_event(move |_, event| press.key(event, true));
    window.connect_key_release_event(move |_, event| release.key(event, false));
    window.connect_focus_out_event(move |_, _| {
        keys.blur();
        Propagation::Proceed
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::MockCommandRunner;
    use crate::hotkeys::{
        HotkeyBackend, HotkeyEventKind, HotkeyRegistration, LinuxHotkeyBackend, TriggerMode,
    };

    #[test]
    fn focused_wayland_keeps_keypad_distinct_and_releases_on_focus_loss() {
        let backend =
            LinuxHotkeyBackend::new(MockCommandRunner::new().with_env("WAYLAND_DISPLAY", "test"));
        let keys = Focused {
            inner: backend.inner.clone(),
            down: RefCell::default(),
            clock: Instant::now(),
        };
        keys.inner.lock().unwrap().focused_fallback = true;
        let (tx, rx) = std::sync::mpsc::channel();
        backend
            .register_binding(HotkeyRegistration {
                id: "toggle".into(),
                action: "record_toggle".into(),
                hotkey: "ctrl+kp -".into(),
                trigger_mode: TriggerMode::Hold,
                suppress: true,
            })
            .unwrap();
        assert!(
            backend
                .install(Arc::new(move |ev| tx.send(ev.kind).unwrap()))
                .is_err()
        );
        assert!(backend.has_focused_fallback());
        let ctrl = ModifierType::CONTROL_MASK;
        let sub = key_name("KP_Subtract", Some('-')).unwrap();
        assert_eq!(key_name("KP_Multiply", Some('*')).unwrap(), "kp *");
        assert_eq!(key_name("KP_1", Some('1')), key_name("KP_End", None));
        assert!(!keys.press(1, key_name("minus", Some('-')).unwrap(), ctrl));
        assert!(!keys.press(2, sub.clone(), ModifierType::empty()));
        assert!(keys.press(2, sub.clone(), ctrl));
        assert!(keys.press(2, sub.clone(), ctrl));
        assert_eq!(rx.try_recv().unwrap(), HotkeyEventKind::Pressed);
        backend.set_capturing(true);
        keys.blur();
        assert_eq!(rx.try_recv().unwrap(), HotkeyEventKind::Released);
        assert!(!keys.release(2));
        assert!(!keys.press(2, sub.clone(), ctrl));
        backend.set_capturing(false);
        keys.inner.lock().unwrap().installed = true;
        assert!(!keys.press(2, sub, ctrl));
        assert!(rx.try_recv().is_err());
    }
}
