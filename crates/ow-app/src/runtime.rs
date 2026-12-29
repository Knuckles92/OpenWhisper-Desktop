//! UI-framework-agnostic async task spawning hooks for `ow-app`.
//!
//! Callers inside a Tokio runtime use `Handle::try_current()` directly. Outside a Tokio
//! context (for example, OS hotkey threads or GUI callbacks), tasks run on whichever host
//! spawner was registered via [`install_spawner`], falling back to a shared multi-thread
//! Tokio runtime so headless tests and alternate UI shells work out of the box.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

pub type BoxFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
pub type BoxBlocking = Box<dyn FnOnce() + Send + 'static>;

/// Host-supplied async task spawner (implemented by Tauri, Rune, or tests).
pub trait AsyncSpawner: Send + Sync + 'static {
    fn spawn(&self, fut: BoxFuture);
    fn spawn_blocking(&self, f: BoxBlocking);
}

/// [`AsyncSpawner`] backed by a Tokio runtime handle.
#[derive(Clone, Debug)]
pub struct TokioSpawner {
    handle: tokio::runtime::Handle,
}

impl TokioSpawner {
    #[must_use]
    pub fn new(handle: tokio::runtime::Handle) -> Self {
        Self { handle }
    }
}

impl AsyncSpawner for TokioSpawner {
    fn spawn(&self, fut: BoxFuture) {
        self.handle.spawn(fut);
    }

    fn spawn_blocking(&self, f: BoxBlocking) {
        self.handle.spawn_blocking(f);
    }
}

static HOST_SPAWNER: OnceLock<Arc<dyn AsyncSpawner>> = OnceLock::new();
static FALLBACK_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// Install the host async spawner once at application startup.
pub fn install_spawner(spawner: Arc<dyn AsyncSpawner>) {
    let _ = HOST_SPAWNER.set(spawner);
}

fn fallback_handle() -> &'static tokio::runtime::Handle {
    FALLBACK_RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("ow-app-bg")
                .build()
                .expect("failed to build fallback Tokio runtime for ow-app")
        })
        .handle()
}

/// Spawn an async task onto the current Tokio runtime, the installed host spawner, or the
/// fallback background runtime.
pub fn spawn<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
    } else if let Some(spawner) = HOST_SPAWNER.get() {
        spawner.spawn(Box::pin(fut));
    } else {
        fallback_handle().spawn(fut);
    }
}

/// Spawn a blocking closure onto the current Tokio runtime, the installed host spawner, or
/// the fallback background runtime.
pub fn spawn_blocking<F>(f: F)
where
    F: FnOnce() + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn_blocking(f);
    } else if let Some(spawner) = HOST_SPAWNER.get() {
        spawner.spawn_blocking(Box::new(f));
    } else {
        fallback_handle().spawn_blocking(f);
    }
}
