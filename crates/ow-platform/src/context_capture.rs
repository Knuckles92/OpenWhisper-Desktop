//! Opt-in focused text capture. A slow accessibility provider must never block recording.
use crate::focus::{FocusContextPort, FocusSnapshot, is_terminal, same_target};
use ow_core::settings::PasteFocusSettings;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_millis(400);
const WEDGED: Duration = Duration::from_secs(2);
const MAX_REPLACEMENTS: usize = 3;
const MAX_MISSES: usize = 3;

fn key(value: &str) -> String {
    let lower = value.trim().to_lowercase();
    lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".app"))
        .or_else(|| lower.strip_suffix(".bin"))
        .unwrap_or(&lower)
        .to_owned()
}

/// Exact matching avoids excluding unrelated apps with similar titles.
pub fn excluded(target: &FocusSnapshot, prefs: &PasteFocusSettings) -> bool {
    if prefs.app_context_excluded_apps.is_empty() {
        return false;
    }
    let names = [
        &*target.app_id,
        &target.app_name,
        &target.process_name,
        target.site_hint.as_deref().unwrap_or(""),
    ]
    .map(key);
    prefs.app_context_excluded_apps.iter().any(|value| {
        let value = key(value);
        !value.is_empty() && names.contains(&value)
    })
}

pub fn allows_nearby_text(target: &FocusSnapshot, prefs: &PasteFocusSettings) -> bool {
    prefs.app_context_enabled && prefs.app_context_read_text && eligible(target, prefs)
}

fn eligible(target: &FocusSnapshot, prefs: &PasteFocusSettings) -> bool {
    !target.is_self
        && !target.app_id.trim().is_empty()
        && !is_terminal(target)
        && !excluded(target, prefs)
        && !target
            .caret_context
            .as_ref()
            .is_some_and(|c| c.is_password_field)
}

/// Discard any text returned along with an identity when the caller lacks permission.
pub fn identity_only(mut target: FocusSnapshot) -> FocusSnapshot {
    target.selected_text = None;
    if let Some(caret) = target.caret_context.as_mut() {
        caret.before_caret = None;
        caret.after_caret = None;
        if !caret.is_password_field {
            target.caret_context = None;
        }
    }
    target
}

#[derive(Default)]
struct State {
    running: Option<(Instant, String)>,
    replacements: usize,
    misses: HashMap<String, usize>,
}

/// Shared across recording, Command Mode, and delayed learning. Never queues reads.
#[derive(Clone, Default)]
pub struct ContextCapture(Arc<Mutex<State>>, crate::diagnostics::Diagnostics);

pub struct PendingRead {
    started: Instant,
    result: mpsc::Receiver<(Duration, Option<FocusSnapshot>)>,
    diagnostics: crate::diagnostics::Diagnostics,
}

impl PendingRead {
    /// Only spend what remains of the deadline after speech processing.
    pub fn finish(self) -> Option<FocusSnapshot> {
        let (elapsed, value) = match self
            .result
            .recv_timeout(DEADLINE.saturating_sub(self.started.elapsed()))
        {
            Ok(pair) => pair,
            Err(mpsc::RecvTimeoutError::Timeout) => (DEADLINE, None),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        };
        let timed_out = elapsed >= DEADLINE;
        self.diagnostics.record(&[
            (
                "context_capture_ms",
                (elapsed.min(DEADLINE).as_secs_f64() * 10_000.).round() / 10.,
            ),
            ("context_capture_timeouts", f64::from(timed_out)),
        ]);
        if timed_out { None } else { value }
    }
}

impl ContextCapture {
    pub fn with_diagnostics(mut self, diagnostics: crate::diagnostics::Diagnostics) -> Self {
        self.1 = diagnostics;
        self
    }

    pub fn request(
        &self,
        port: Arc<dyn FocusContextPort>,
        target: &FocusSnapshot,
        prefs: &PasteFocusSettings,
        selection: bool,
    ) -> Option<PendingRead> {
        let nearby = prefs.app_context_enabled && prefs.app_context_read_text;
        if !(nearby || selection) || !eligible(target, prefs) {
            return None;
        }
        let started = Instant::now();
        let mut state = self.0.lock().ok()?;
        if let Some((since, app)) = state.running.clone() {
            if since.elapsed() < WEDGED || state.replacements >= MAX_REPLACEMENTS {
                return None;
            }
            state.replacements += 1;
            state.misses.insert(app, MAX_MISSES);
            state.running = None;
        }
        let app = target.app_id.clone();
        if state.misses.get(&app).copied().unwrap_or(0) >= MAX_MISSES {
            return None;
        }
        state.running = Some((started, app.clone()));
        let (send, result) = mpsc::sync_channel(1);
        let shared = self.clone();
        let prefs = prefs.clone();
        let expected = identity_only(target.clone());
        let spawn = std::thread::Builder::new()
            .name("ow-cursor-text".into())
            .spawn(move || {
                let current = || {
                    let snapshot = port.capture_focus().ok()??;
                    (same_target(Some(&snapshot), Some(&expected))
                        && eligible(&snapshot, &prefs)
                        && started.elapsed() < DEADLINE)
                        .then_some(snapshot)
                };
                let value = current().and_then(|s| port.read_focused_text(&s, nearby, selection));
                let on_time = value.is_some() && current().is_some();
                let Ok(mut state) = shared.0.lock() else {
                    return;
                };
                if state.running.as_ref().is_none_or(|(t, _)| *t != started) {
                    return;
                }
                state.running = None;
                let elapsed = started.elapsed();
                if elapsed >= DEADLINE {
                    *state.misses.entry(app).or_default() += 1;
                } else {
                    state.misses.remove(&app);
                }
                let _ = send.send((elapsed, value.filter(|_| on_time)));
            });
        if spawn.is_err() {
            state.running = None;
            return None;
        }
        Some(PendingRead {
            started,
            result,
            diagnostics: self.1.clone(),
        })
    }
}

#[cfg(windows)]
#[allow(unsafe_code)] // UI Automation requires apartment-bound COM calls.
pub(crate) fn windows_text(
    target: &FocusSnapshot,
    nearby: bool,
    selection: bool,
) -> Option<FocusSnapshot> {
    use crate::focus::{CaretContext, MAX_SELECTION_CHARS};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationTextPattern, IUIAutomationTextPattern2,
        TextPatternRangeEndpoint_End as END, TextPatternRangeEndpoint_Start as START,
        TextUnit_Character, UIA_TextPattern2Id, UIA_TextPatternId,
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: This guard is created only after successful initialization on this thread.
            unsafe { CoUninitialize() };
        }
    }
    if target.pid == 0 || target.pid == std::process::id() {
        return None;
    }
    // SAFETY: All COM interfaces and ranges stay in this worker's initialized apartment.
    // The generated bindings own returned references and BSTRs. The caret out parameter
    // and range inputs are live for their calls. A failed check discards the entire read.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apartment = Apartment;
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let element = uia.GetFocusedElement().ok()?;
        if element.CurrentProcessId().ok()? as u32 != target.pid {
            return None;
        }
        let mut result = identity_only(target.clone());
        if element.CurrentIsPassword().ok()?.as_bool() {
            result.caret_context = Some(CaretContext {
                is_password_field: true,
                ..Default::default()
            });
            return Some(result);
        }
        let pattern = element
            .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
            .ok()?;
        let ranges = pattern.GetSelection().ok()?;
        let count = ranges.Length().ok()?;
        let anchor = match count {
            1 => ranges.GetElement(0).ok()?,
            0 if nearby => {
                let pattern2 = element
                    .GetCurrentPatternAs::<IUIAutomationTextPattern2>(UIA_TextPattern2Id)
                    .ok()?;
                let mut active = Default::default();
                let caret = pattern2.GetCaretRange(&mut active).ok()?;
                if !active.as_bool() {
                    return None;
                }
                caret
            }
            _ => return None,
        };
        if selection && count == 1 {
            let selected = anchor.GetText((MAX_SELECTION_CHARS + 1) as i32).ok()?;
            if selected.len() <= MAX_SELECTION_CHARS {
                result.selected_text = Some(selected.to_string());
            }
        }
        if nearby {
            const BEFORE: i32 = 1000;
            const AFTER: i32 = 200;
            let before = anchor.Clone().ok()?;
            before.MoveEndpointByRange(END, &anchor, START).ok()?;
            before
                .MoveEndpointByUnit(START, TextUnit_Character, -BEFORE)
                .ok()?;
            let after = anchor.Clone().ok()?;
            after.MoveEndpointByRange(START, &anchor, END).ok()?;
            after
                .MoveEndpointByUnit(END, TextUnit_Character, AFTER)
                .ok()?;
            result.caret_context = Some(CaretContext {
                before_caret: Some(before.GetText(BEFORE).ok()?.to_string()),
                after_caret: Some(after.GetText(AFTER).ok()?.to_string()),
                is_password_field: false,
            });
        }
        let last = uia.GetFocusedElement().ok()?;
        if !uia.CompareElements(&element, &last).ok()?.as_bool()
            || last.CurrentIsPassword().ok()?.as_bool()
        {
            return None;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::{AppSurface, CaretContext, FakeFocusContext};

    fn snapshot() -> FocusSnapshot {
        FocusSnapshot {
            app_id: "fox.exe".into(),
            app_name: "Firefox".into(),
            site_hint: Some("Gmail".into()),
            pid: 5454,
            window_handle: Some("10".into()),
            caret_context: Some(CaretContext {
                before_caret: Some("context".into()),
                ..Default::default()
            }),
            selected_text: Some("selection".into()),
            ..Default::default()
        }
    }

    #[test]
    fn explicit_selection_and_nearby_text_have_separate_permissions() {
        let s = snapshot();
        let port = Arc::new(FakeFocusContext::new(Some(s.clone())));
        let capture = ContextCapture::default();
        let mut prefs = PasteFocusSettings::default();
        assert!(capture.request(port.clone(), &s, &prefs, false).is_none());
        let result = capture
            .request(port.clone(), &s, &prefs, true)
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(result.selected_text, s.selected_text);
        assert!(result.caret_context.is_none());
        prefs.app_context_read_text = true;
        let result = capture
            .request(port.clone(), &s, &prefs, false)
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(result.caret_context, s.caret_context);
        assert!(result.selected_text.is_none());
        prefs.app_context_enabled = false;
        assert!(capture.request(port, &s, &prefs, false).is_none());
    }

    #[test]
    fn sensitive_fields_and_changes_of_target_are_discarded() {
        let s = snapshot();
        let port = Arc::new(FakeFocusContext::new(Some(s.clone())));
        let capture = ContextCapture::default();
        let mut prefs = PasteFocusSettings {
            app_context_read_text: true,
            ..Default::default()
        };
        for name in ["fox", " Fox.EXE ", "Firefox", "gmail"] {
            prefs.app_context_excluded_apps = vec![name.to_owned()];
            assert!(capture.request(port.clone(), &s, &prefs, true).is_none());
        }
        prefs.app_context_excluded_apps.clear();
        let mut password = s.clone();
        password.caret_context.as_mut().unwrap().is_password_field = true;
        for blocked in [
            password,
            FocusSnapshot {
                is_self: true,
                ..s.clone()
            },
            FocusSnapshot {
                surface: AppSurface::Terminal,
                ..s.clone()
            },
            FocusSnapshot {
                app_id: String::new(),
                ..s.clone()
            },
        ] {
            assert!(
                capture
                    .request(port.clone(), &blocked, &prefs, true)
                    .is_none()
            );
        }
        for change in [
            FocusSnapshot {
                pid: 7,
                ..s.clone()
            },
            FocusSnapshot {
                window_handle: None,
                ..s.clone()
            },
            FocusSnapshot {
                site_hint: Some("Work".into()),
                ..s.clone()
            },
        ] {
            port.push_scripted(Some(s.clone()));
            port.push_scripted(Some(change));
            assert!(
                capture
                    .request(port.clone(), &s, &prefs, false)
                    .unwrap()
                    .finish()
                    .is_none()
            );
        }
    }
}
