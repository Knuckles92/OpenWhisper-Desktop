//! Passive Walkthrough click observation. Only the interactive Auto Mode path
//! requests Screen Recording. Mouse events need no keyboard or Accessibility grant.
use super::{NO_CLICK_MONITOR, WalkthroughClick};
use crate::capture::MACOS_SCREEN_ACCESS;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

#[cfg(target_os = "macos")]
pub(super) use native::observe;

struct Clicks {
    active: Arc<AtomicBool>,
    callback: Weak<WalkthroughClick>,
    pressed: [Cell<bool>; 2],
}

impl Clicks {
    fn new(callback: Weak<WalkthroughClick>) -> Self {
        Self {
            active: Arc::new(AtomicBool::new(true)),
            callback,
            pressed: [Cell::new(false), Cell::new(false)],
        }
    }

    // NSEvent types 1–4 are left down/up and right down/up. Local events,
    // missing Quartz events and posted input all invalidate that button.
    fn event(&self, kind: usize, native: Option<(i64, f64, f64)>) {
        if !self.active.load(Ordering::Acquire) {
            return;
        }
        let pressed = match kind {
            1 | 2 => &self.pressed[0],
            3 | 4 => &self.pressed[1],
            _ => return,
        };
        let held = pressed.replace(false);
        let Some((0, x, y)) = native else {
            return;
        };
        if kind == 1 || kind == 3 {
            pressed.set(true);
        } else if held
            && x.is_finite()
            && y.is_finite()
            && let Some(callback) = self.callback.upgrade()
        {
            // Quartz coordinates are already top-left desktop points. Floor
            // rather than truncate a fractional point on a negative display.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(x.floor() as i32, y.floor() as i32);
            }));
            if result.is_err() {
                tracing::warn!("Walkthrough click callback failed");
            }
        }
    }
}

// The first token is dropped if the second monitor could not be installed.
fn install_pair<T>(
    permitted: bool,
    request: impl FnOnce(),
    local: impl FnOnce() -> Option<T>,
    global: impl FnOnce() -> Option<T>,
) -> Result<[T; 2], &'static str> {
    if !permitted {
        request();
        return Err(MACOS_SCREEN_ACCESS);
    }
    let local = local().ok_or(NO_CLICK_MONITOR)?;
    let global = global().ok_or(NO_CLICK_MONITOR)?;
    Ok([global, local])
}

#[cfg(target_os = "macos")]
mod native {
    #![allow(unsafe_code)]
    use super::*;
    use crate::hotkeys::WalkthroughObservation;
    use block2::RcBlock;
    use dispatch2::{DispatchQueue, MainThreadBound};
    use objc2::{MainThreadMarker, rc::Retained, runtime::AnyObject};
    use objc2_app_kit::{NSEvent, NSEventMask};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess,
    };
    use std::ptr::NonNull;
    use std::rc::Rc;
    use std::time::Duration;

    struct Monitor(Retained<AnyObject>);

    impl Drop for Monitor {
        fn drop(&mut self) {
            // SAFETY: This is exactly the token returned by NSEvent below.
            // Installation and removal run on the main thread, once per token.
            unsafe { NSEvent::removeMonitor(&self.0) };
        }
    }

    fn install(
        mtm: MainThreadMarker,
        callback: Weak<WalkthroughClick>,
    ) -> Result<WalkthroughObservation, &'static str> {
        let clicks = Rc::new(Clicks::new(callback));
        let active = clicks.active.clone();
        let own = Rc::clone(&clicks);
        let mask = NSEventMask::LeftMouseDown
            | NSEventMask::LeftMouseUp
            | NSEventMask::RightMouseDown
            | NSEventMask::RightMouseUp;
        let monitors = install_pair(
            CGPreflightScreenCaptureAccess(),
            || {
                // Do not wait on a permission prompt while the session starts.
                DispatchQueue::main().exec_async(|| {
                    CGRequestScreenCaptureAccess();
                });
            },
            || {
                let block = RcBlock::new(move |event: NonNull<NSEvent>| {
                    // SAFETY: AppKit lends a live event for this callback.
                    own.event(unsafe { event.as_ref() }.r#type().0, None);
                    event.as_ptr()
                });
                // SAFETY: The local monitor always returns the original event
                // pointer. AppKit copies the block and retains its captures.
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) }
                    .map(Monitor)
            },
            || {
                let block = RcBlock::new(move |event: NonNull<NSEvent>| {
                    // SAFETY: AppKit lends a live NSEvent for this callback.
                    let event = unsafe { event.as_ref() };
                    let native = event.CGEvent().map(|cg| {
                        let pid = CGEvent::integer_value_field(
                            Some(&cg),
                            CGEventField::EventSourceUnixProcessID,
                        );
                        let point = CGEvent::location(Some(&cg));
                        (pid, point.x, point.y)
                    });
                    clicks.event(event.r#type().0, native);
                });
                NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block).map(Monitor)
            },
        )?;
        let monitors = MainThreadBound::new(monitors, mtm);
        Ok(WalkthroughObservation {
            stop: Some(Box::new(move || {
                // Invalidate callbacks immediately, even if the main queue is busy.
                active.store(false, Ordering::Release);
                if MainThreadMarker::new().is_some() {
                    drop(monitors);
                } else {
                    DispatchQueue::main().exec_async(move || drop(monitors));
                }
            })),
        })
    }

    pub(crate) fn observe(
        callback: Weak<WalkthroughClick>,
    ) -> Result<WalkthroughObservation, &'static str> {
        if let Some(mtm) = MainThreadMarker::new() {
            return install(mtm, callback);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        DispatchQueue::main().exec_async(move || {
            if callback.strong_count() > 0
                && let Some(mtm) = MainThreadMarker::new()
            {
                // A late reply drops both tokens here if the caller timed out.
                let _ = tx.send(install(mtm, callback));
            }
        });
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or(Err(NO_CLICK_MONITOR))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn observes_only_complete_external_physical_clicks_in_quartz_points() {
        let (tx, rx) = mpsc::channel();
        let callback: Arc<WalkthroughClick> = Arc::new(move |x, y| tx.send((x, y)).unwrap());
        let clicks = Clicks::new(Arc::downgrade(&callback));
        let physical = Some((0, -120.25, 42.75));
        let posted = Some((37, 1., 2.));

        clicks.event(2, physical);
        for ignored in [None, posted] {
            clicks.event(1, ignored);
            clicks.event(2, physical);
            clicks.event(1, physical);
            clicks.event(2, ignored);
            clicks.event(2, physical);
        }
        clicks.event(1, physical);
        clicks.event(4, physical);
        assert!(rx.try_recv().is_err());

        clicks.event(3, physical);
        clicks.event(2, Some((0, 1.99, -20.5)));
        clicks.event(4, physical);
        assert_eq!(rx.try_recv().unwrap(), (1, -21));
        assert_eq!(rx.try_recv().unwrap(), (-121, 42));
        clicks.event(1, physical);
        clicks.active.store(false, Ordering::Release);
        clicks.event(2, physical);
        let next = Clicks::new(Arc::downgrade(&callback));
        next.event(2, physical);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn missing_permission_requests_access_without_installing_monitors() {
        let requested = Cell::new(false);
        let result = install_pair::<()>(
            false,
            || requested.set(true),
            || panic!("local monitor"),
            || panic!("global monitor"),
        );
        assert_eq!(result, Err(MACOS_SCREEN_ACCESS));
        assert!(requested.get());
    }

    #[test]
    fn partial_and_complete_installs_release_every_monitor_once() {
        struct Token<'a>(&'a Cell<usize>);
        impl Drop for Token<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let removed = Cell::new(0);
        let grant: fn() = || panic!("already permitted");
        let token = || Some(Token(&removed));
        let partial = install_pair(true, grant, token, || None);
        assert!(matches!(partial, Err(NO_CLICK_MONITOR)));
        assert_eq!(removed.get(), 1);
        let complete = install_pair(true, grant, token, token).unwrap();
        assert_eq!(removed.get(), 1);
        drop(complete);
        assert_eq!(removed.get(), 3);
    }
}
