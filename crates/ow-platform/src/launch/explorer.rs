//! One link at a time. A stalled Explorer may answer after the caller gives up.
use ow_core::error::LinkOpenError;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Gate {
    busy: Mutex<bool>,
    ready: Condvar,
}

struct Turn(Arc<Gate>);

impl Drop for Turn {
    fn drop(&mut self) {
        *self
            .0
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        self.0.ready.notify_one();
    }
}

fn no_answer() -> LinkOpenError {
    LinkOpenError::NoAnswer("Windows didn't answer. Try again.".into())
}

#[cfg(windows)]
pub(super) fn open(
    dispatch: impl FnOnce() -> Result<(), LinkOpenError> + Send + 'static,
) -> Result<(), LinkOpenError> {
    use std::sync::LazyLock;
    static SHELL: LazyLock<Arc<Gate>> = LazyLock::new(Arc::default);
    ask(&SHELL, Duration::from_secs(30), dispatch)
}

fn ask(
    gate: &Arc<Gate>,
    timeout: Duration,
    dispatch: impl FnOnce() -> Result<(), LinkOpenError> + Send + 'static,
) -> Result<(), LinkOpenError> {
    let deadline = Instant::now() + timeout;
    let busy = gate
        .busy
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut busy, _) = gate
        .ready
        .wait_timeout_while(busy, timeout, |busy| *busy)
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *busy || Instant::now() >= deadline {
        return Err(no_answer());
    }
    *busy = true;
    drop(busy);
    // The worker owns the turn even after a timeout, so later calls cannot
    // queue dispatches behind a hung shell and unexpectedly open them later.
    let turn = Turn(Arc::clone(gate));
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("explorer-open".into())
        .spawn(move || {
            let result = if Instant::now() < deadline {
                dispatch()
            } else {
                Err(no_answer())
            };
            drop(turn);
            let _ = tx.send(result);
        })
        .map_err(|_| LinkOpenError::Failed("Couldn't start the link opener.".into()))?;
    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .map_err(|_| no_answer())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_call_returns_no_answer_and_releases_its_turn_only_after_exit() {
        let gate = Arc::new(Gate::default());
        let (release, wait) = mpsc::channel::<()>();
        let result = ask(&gate, Duration::from_millis(20), move || {
            let _ = wait.recv();
            Ok(())
        });
        assert_eq!(result, Err(no_answer()));
        drop(release);
        ask(&gate, Duration::from_secs(1), || Ok(())).unwrap();
    }

    #[test]
    fn a_busy_shell_does_not_receive_a_late_request() {
        let gate = Arc::new(Gate::default());
        *gate.busy.lock().unwrap() = true;
        let first = Turn(Arc::clone(&gate));
        assert_eq!(
            ask(&gate, Duration::ZERO, || panic!("busy")),
            Err(no_answer())
        );
        drop(first);
        let failure = LinkOpenError::Failed("missing".into());
        let expected = failure.clone();
        assert_eq!(
            ask(&gate, Duration::from_secs(1), move || Err(failure)),
            Err(expected)
        );
        ask(&gate, Duration::from_secs(1), || Ok(())).unwrap();
    }
}
