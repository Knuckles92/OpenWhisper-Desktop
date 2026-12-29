use ow_core::settings::HfAccessPolicy;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use super::{Job, Model, problem};
use crate::RemoteError;

#[derive(Clone, Copy)]
pub enum JobKind {
    Download,
    Runtime,
}

impl JobKind {
    pub fn reply(self, job: Job) -> Value {
        match self {
            Self::Download => json!({"download": job}),
            Self::Runtime => json!({"installation": job}),
        }
    }
}

#[derive(Default)]
struct State {
    claimed: HashSet<String>,
    revision: u64,
    shutting_down: bool,
    download: Job,
    installation: Job,
}

impl State {
    fn job(&mut self, kind: JobKind) -> &mut Job {
        match kind {
            JobKind::Download => &mut self.download,
            JobKind::Runtime => &mut self.installation,
        }
    }
}

/// A host keeps one progress record for each type of remote work, independent
/// of a client's connection. Local and remote writes share component claims.
#[derive(Default)]
pub struct ModelJobs(Mutex<State>);

impl ModelJobs {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn snapshot(&self) -> (Job, Job) {
        let state = self.lock();
        (state.download.clone(), state.installation.clone())
    }

    /// Identify current component work without exposing model or device names.
    pub fn active_revision(&self) -> Option<u64> {
        let state = self.lock();
        (!state.claimed.is_empty()).then_some(state.revision)
    }

    /// Stop admitting local and peer transfers only if no new work would be interrupted.
    pub fn reserve_shutdown(&self, approved: Option<u64>) -> bool {
        let mut state = self.lock();
        if !state.claimed.is_empty() && Some(state.revision) != approved {
            return false;
        }
        state.shutting_down = true;
        true
    }

    pub fn local(self: &Arc<Self>, component: &str) -> Option<Transfer> {
        let mut state = self.lock();
        if state.shutting_down || !state.claimed.insert(component.to_owned()) {
            return None;
        }
        state.revision = state.revision.wrapping_add(1);
        Some(Transfer {
            jobs: self.clone(),
            component: component.into(),
            kind: None,
            finished: AtomicBool::new(false),
        })
    }

    pub fn begin(
        self: &Arc<Self>,
        model: &Model,
        device: Option<&str>,
        policy: HfAccessPolicy,
        offline: bool,
    ) -> Result<(Value, Option<Transfer>), RemoteError> {
        let (kind, component, label, complete, busy) = if let Some(device) = device {
            let dep = model.dependency(device)?;
            if !dep.installable && !dep.ready {
                return Err(problem(if dep.reason.is_empty() {
                    "This runtime is unavailable on the host."
                } else {
                    &dep.reason
                }));
            }
            (
                JobKind::Runtime,
                &dep.component,
                &dep.label,
                !dep.installable,
                "installing",
            )
        } else {
            (
                JobKind::Download,
                &model.model,
                &model.label,
                model.cached,
                "downloading",
            )
        };
        let mut state = self.lock();
        if state.shutting_down {
            return Err(problem("The host is shutting down."));
        }
        let active = state.job(kind);
        if active.state == busy {
            if active.family == model.family
                && active.model == model.model
                && active.device == device.unwrap_or_default()
            {
                return Ok((kind.reply(active.clone()), None));
            }
            return Err(problem(
                "Another remote transfer of this kind is in progress. Wait for it to finish.",
            ));
        }
        if state.claimed.contains(component) {
            return Err(problem("This item is already being managed on the host."));
        }
        if device.is_none() && !complete {
            if offline || policy == HfAccessPolicy::Never {
                return Err(problem("Model downloads are disabled on the host."));
            }
            if policy != HfAccessPolicy::Always {
                return Err(problem(
                    "The host requires download consent. Choose ‘Always allow downloads’ in Settings → Models & engines on the host, or download this model there first.",
                ));
            }
        }
        let job = Job {
            family: model.family.clone(),
            model: model.model.clone(),
            label: label.clone(),
            device: device.unwrap_or_default().into(),
            state: if complete { "complete" } else { busy }.into(),
            ..Default::default()
        };
        *state.job(kind) = job.clone();
        let transfer = (!complete).then(|| {
            state.claimed.insert(component.clone());
            state.revision = state.revision.wrapping_add(1);
            Transfer {
                jobs: self.clone(),
                component: component.clone(),
                kind: Some(kind),
                finished: AtomicBool::new(false),
            }
        });
        Ok((kind.reply(job), transfer))
    }
}

/// Owned by the download worker's event sink. A failed launch or panic also
/// releases the claim without forwarding host paths or driver errors.
pub struct Transfer {
    jobs: Arc<ModelJobs>,
    pub component: String,
    kind: Option<JobKind>,
    finished: AtomicBool,
}

impl Transfer {
    pub fn progress(&self, status: &str, done: u64, total: u64) {
        if let Some(kind) = self.kind {
            let mut state = self.jobs.lock();
            // A worker can survive its last event. After the final event the
            // next transfer may already own this progress slot.
            if self.finished.load(Ordering::Relaxed) {
                return;
            }
            let job = state.job(kind);
            job.done = done;
            job.total = total;
            match status {
                "installed" => job.state = "complete".into(),
                "staged" => job.state = "restart_required".into(),
                "error" => failed(job),
                _ => return,
            }
            self.finished.store(true, Ordering::Relaxed);
        }
    }
}

fn failed(job: &mut Job) {
    job.state = "failed".into();
    job.error =
        "Download failed on the host. Check its connection, free disk space and logs, then retry."
            .into();
}

impl Drop for Transfer {
    fn drop(&mut self) {
        let mut state = self.jobs.lock();
        state.claimed.remove(&self.component);
        if let Some(kind) = self.kind
            && !self.finished.load(Ordering::Relaxed)
        {
            let job = state.job(kind);
            if matches!(job.state.as_str(), "downloading" | "installing") {
                failed(job);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quit_reservation_rejects_racing_local_and_paired_install_claims() {
        let jobs = Arc::new(ModelJobs::default());
        let model = Model {
            model: "model".into(),
            ..Model::default()
        };
        let policy = HfAccessPolicy::Always;
        assert_eq!(jobs.active_revision(), None);
        let local = jobs.local("runtime").unwrap();
        let before = jobs.active_revision();
        assert!(before.is_some());
        assert!(!jobs.reserve_shutdown(None));
        let peer = jobs.begin(&model, None, policy, false).unwrap().1.unwrap();
        assert!(!jobs.reserve_shutdown(before));
        drop((local, peer));
        assert_eq!(jobs.active_revision(), None);
        let replacement = jobs.local("runtime").unwrap();
        assert!(!jobs.reserve_shutdown(before));
        assert!(jobs.reserve_shutdown(jobs.active_revision()));
        drop(replacement);
        assert!(jobs.local("another").is_none());
        assert!(jobs.begin(&model, None, policy, false).is_err());
    }
}
