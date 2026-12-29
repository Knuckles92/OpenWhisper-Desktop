//! Probe only registered action protocols. A failed lookup does not mean an app is missing.
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(60);
type HandlerCache = Mutex<HashMap<String, (Instant, Option<bool>)>>;

/// True for a known handler, false for a known absence, None for an inconclusive lookup.
/// This is called only for custom action protocols. Web links use the default browser.
#[must_use]
pub fn handler_available(scheme: &str) -> Option<bool> {
    static CACHE: LazyLock<HandlerCache> = LazyLock::new(HandlerCache::default);
    let scheme = scheme.trim().trim_end_matches(':').to_ascii_lowercase();
    if !matches!(scheme.as_str(), "claude" | "claude-cli" | "codex") {
        return Some(false);
    }
    cached(&CACHE, &scheme, Instant::now, lookup)
}

fn cached(
    cache: &HandlerCache,
    scheme: &str,
    now: impl Fn() -> Instant,
    lookup: impl FnOnce(&str) -> Option<bool>,
) -> Option<bool> {
    if let Some(&(checked, result)) = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(scheme)
        && now().saturating_duration_since(checked) < CACHE_TTL
    {
        return result;
    }
    // Do not hold the cache lock while waiting on an external service.
    let result = lookup(scheme);
    cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(scheme.to_owned(), (now(), result));
    result
}

#[cfg(windows)]
use super::windows_links::lookup;

#[cfg(target_os = "macos")]
fn lookup(scheme: &str) -> Option<bool> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    let url = NSURL::URLWithString(&NSString::from_str(&format!("{scheme}://")))?;
    Some(
        NSWorkspace::sharedWorkspace()
            .URLForApplicationToOpenURL(&url)
            .is_some(),
    )
}

#[cfg(not(any(windows, target_os = "macos")))]
fn lookup(scheme: &str) -> Option<bool> {
    xdg_handler(&crate::process::OsProcessLauncher::new(), scheme)
}

#[cfg(any(test, not(any(windows, target_os = "macos"))))]
fn xdg_handler(launcher: &dyn crate::process::ProcessLauncher, scheme: &str) -> Option<bool> {
    use crate::process::{CancelToken, ProcessSpec, RunOnceOutcome};
    let spec = ProcessSpec::new("xdg-mime").args([
        "query",
        "default",
        &format!("x-scheme-handler/{scheme}"),
    ]);
    match launcher
        .run_once(&spec, Duration::from_secs(5), &CancelToken::new())
        .ok()?
    {
        RunOnceOutcome::Completed(output) if output.exit_code == 0 => {
            Some(!output.stdout_lossy().trim().is_empty())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{FakeProcessBehavior, FakeProcessLauncher, ProcessOutput};

    #[test]
    fn caches_even_inconclusive_results_for_one_minute_per_protocol() {
        let cache = HandlerCache::default();
        let start = Instant::now();
        assert_eq!(cached(&cache, "claude", || start, |_| None), None);
        assert_eq!(
            cached(&cache, "codex", || start, |_| Some(true)),
            Some(true)
        );
        assert_eq!(
            cached(
                &cache,
                "claude",
                || start + Duration::from_secs(59),
                |_| panic!("cached")
            ),
            None
        );
        assert_eq!(
            cached(&cache, "claude", || start + CACHE_TTL, |_| Some(false)),
            Some(false)
        );
    }

    #[test]
    fn xdg_mime_probe_never_receives_a_prompt_or_turns_a_failure_into_absence() {
        let launcher = FakeProcessLauncher::new();
        for (exit_code, stdout, expected) in [
            (0, "agent.desktop", Some(true)),
            (0, " \n", Some(false)),
            (1, "", None),
        ] {
            launcher.push_behavior(FakeProcessBehavior::Exit {
                output: ProcessOutput {
                    exit_code,
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: vec![],
                },
                delay: Duration::ZERO,
            });
            assert_eq!(xdg_handler(&launcher, "codex"), expected);
        }
        launcher.push_behavior(FakeProcessBehavior::SpawnError("not installed".into()));
        assert_eq!(xdg_handler(&launcher, "codex"), None);
        for record in launcher.records() {
            assert_eq!(record.spec.program, std::path::Path::new("xdg-mime"));
            assert_eq!(
                record.spec.args,
                ["query", "default", "x-scheme-handler/codex"]
            );
        }
    }
}
