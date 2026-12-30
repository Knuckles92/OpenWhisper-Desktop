//! Per-meeting AI routing. Audio capture and decoding never wait for backup approval.
use super::*;
use std::sync::MutexGuard;

#[derive(Default)]
struct Route {
    destination: Option<ConsentDestination>,
    scheduler: Option<Arc<CheckpointScheduler>>,
    backup_attempted: bool,
    private_through_s: Option<f64>,
    message: Option<String>,
    closed: bool,
}

pub(super) struct LiveNotes {
    store: Arc<MeetingStateStore>,
    repo: Arc<MeetingsRepository>,
    gate: Arc<dyn MeetingConsentGate>,
    factory: Option<AgentCoreFactory>,
    sources: Arc<dyn ReadSourceProvider>,
    judge: Option<Arc<dyn FastJudge>>,
    config: SchedulerConfig,
    capture: Mutex<CaptureClock>,
    route: Mutex<Route>,
    // Changing the route cancels any outstanding approval for the old one.
    revision: watch::Sender<u64>,
}

pub(super) struct FinalRoute {
    pub destination: Option<ConsentDestination>,
    pub online: bool,
    pub private_through_s: Option<f64>,
    pub error: Option<String>,
    pub scheduler: Option<Arc<CheckpointScheduler>>,
}

impl LiveNotes {
    /// A spoken recap uses this meeting's existing note destination. The reply
    /// runs independently from ASR and contains no provider error text.
    pub(super) fn voice_recap(
        self: &Arc<Self>,
        external: Option<Arc<ExternalNotes>>,
        events: Option<crate::state::MeetingEventListener>,
        activity: Arc<dyn Fn(ActivityTick) + Send + Sync>,
    ) -> Arc<dyn Fn(String) -> bool + Send + Sync> {
        let notes = Arc::downgrade(self);
        Arc::new(move |request| {
            let Some(live) = notes.upgrade() else {
                return false;
            };
            let state = live.store.snapshot();
            if state.status != "active" {
                return false;
            }
            let text = format!(
                "Add a concise live note headed Recap covering the requested scope. Cite the supporting transcript segments, distinguish proposals from agreements and preserve unrelated notes. The spoken request was {request}"
            );
            let queued = if state.cloud_enabled {
                let Some(scheduler) = live.scheduler().filter(|s| s.health().online) else {
                    return false;
                };
                QueuedNote::Builtin {
                    scheduler,
                    text,
                    activity: activity.clone(),
                }
            } else if let Some(external) = &external {
                let Ok((request_id, done)) = external.ask(&text) else {
                    return false;
                };
                if let Some(publish) = &events {
                    publish(ow_core::AppEvent::MeetingNoteAdjustmentRequested {
                        meeting_id: state.meeting_id,
                        request_id,
                        text,
                    });
                }
                QueuedNote::External(done)
            } else {
                return false;
            };
            let store = Arc::downgrade(&live.store);
            tokio::spawn(async move {
                let result = queued.finish().await;
                let Some(store) = store.upgrade() else {
                    return;
                };
                if store.snapshot().status != "active" {
                    return;
                }
                let (phase, message) = match result {
                    Ok(reply) if reply.ok && reply.applied > 0 => {
                        ("saved", "Recap added to the live notes.")
                    }
                    Ok(_) => (
                        "error",
                        "The recap produced no saved notes. Try the notes request box.",
                    ),
                    Err(_) => (
                        "error",
                        "The recap could not finish. Try the notes request box.",
                    ),
                };
                store.apply(ActorType::System, Some("voice_command"), &[json!({
                    "op":"voice_feedback","feedback":{"command":"recap","phase":phase,"message":message}
                })]);
            });
            true
        })
    }

    pub fn new(
        store: Arc<MeetingStateStore>,
        deps: &MeetingEngineDeps,
        options: &MeetingStartOptions,
        clock: MeetingClock,
    ) -> Self {
        Self {
            store,
            repo: deps.repo.clone(),
            gate: deps.consent_gate.clone(),
            factory: deps.core_factory.clone(),
            sources: deps
                .read_sources
                .clone()
                .unwrap_or_else(|| Arc::new(DisabledReadSources)),
            judge: deps
                .fast_judge
                .clone()
                .filter(|_| options.topic_shift_enabled),
            config: SchedulerConfig {
                report_views: options.report_views.clone(),
                ..Default::default()
            },
            capture: Mutex::new(CaptureClock {
                clock,
                captured_end_s: 0.0,
            }),
            route: Mutex::default(),
            revision: watch::channel(0).0,
        }
    }

    fn route(&self) -> MutexGuard<'_, Route> {
        self.route
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn capture(&self) -> MutexGuard<'_, CaptureClock> {
        self.capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn observe_audio(&self, end_s: f64) {
        let mut capture = self.capture();
        capture.captured_end_s = capture.captured_end_s.max(end_s);
    }

    pub(super) fn captured_through(&self) -> f64 {
        let capture = self.capture();
        capture.captured_end_s.max(capture.clock.elapsed_s())
    }

    pub fn scheduler(&self) -> Option<Arc<CheckpointScheduler>> {
        self.route().scheduler.clone()
    }

    pub fn message(&self) -> Option<String> {
        self.route().message.clone()
    }

    fn request(
        &self,
        destination: ConsentDestination,
        purpose: ConsentPurpose,
        from_dashboard: bool,
    ) -> InsightsConsentRequest {
        let state = self.store.snapshot();
        InsightsConsentRequest {
            meeting_id: state.meeting_id,
            meeting_title: state.title,
            destination,
            purpose,
            from_dashboard,
        }
    }

    async fn prepare(&self, dest: &ConsentDestination) -> MeetingResult<Arc<CheckpointScheduler>> {
        let factory = self.factory.as_ref().ok_or_else(|| {
            MeetingError::Agent("No meeting intelligence provider configured.".into())
        })?;
        let core = factory(dest)?;
        if let Err(err) = core.initialize().await {
            core.shutdown();
            return Err(err);
        }
        Ok(Arc::new(
            CheckpointScheduler::new(
                self.store.clone(),
                core,
                self.sources.clone(),
                self.judge.clone(),
                self.config.clone(),
            )
            .with_installed_agent(dest.kind == "installed_agent"),
        ))
    }

    fn record_agent(&self, dest: &ConsentDestination) {
        let id = self.store.snapshot().meeting_id;
        if let Err(err) = self.repo.set_note_taker_endpoint(
            &id,
            &dest.provider_id,
            &dest.model,
            dest.text_endpoint
                .as_ref()
                .map(|snapshot| snapshot.to_json().to_string()),
        ) {
            tracing::warn!(%err, "Could not save the meeting note taker");
        }
    }

    /// At startup the user has already approved the primary route. An unavailable
    /// agent must leave recording operational while the heartbeat offers a backup.
    pub async fn start(&self, dest: ConsentDestination) {
        let scheduler = self.prepare(&dest).await;
        self.record_agent(&dest);
        let mut route = self.route();
        route.destination = Some(dest);
        match scheduler {
            Ok(s) => route.scheduler = Some(s),
            Err(_) => route.message = Some("AI notes could not start. Recording continues.".into()),
        }
    }

    pub async fn enable(
        &self,
        dest: ConsentDestination,
        from_dashboard: bool,
    ) -> MeetingResult<i64> {
        let mut rev = {
            let route = self.route();
            if route.closed {
                return Err(MeetingError::InvalidState("Meeting ended.".into()));
            }
            self.revision.send_modify(|v| *v += 1);
            self.revision.subscribe()
        };
        let prepare = async {
            if dest.requires_external_approval() {
                let req = self.request(
                    dest.clone(),
                    ConsentPurpose::EnableLiveInsightsMidMeeting,
                    from_dashboard,
                );
                if let ConsentDecision::Declined { reason } =
                    self.gate.request_insights_consent(&req).await
                {
                    return Err(MeetingError::ConsentDeclined(reason));
                }
            }
            Ok(self.prepare(&dest).await)
        };
        let result = tokio::select! {
            biased;
            _ = rev.changed() => return Err(MeetingError::InvalidState("Meeting or note taker changed.".into())),
            result = prepare => result?,
        };
        let mut route = self.route();
        if route.closed || rev.has_changed().unwrap_or(true) {
            if let Ok(s) = result {
                s.shutdown();
            }
            return Err(MeetingError::InvalidState(
                "Meeting or note taker changed.".into(),
            ));
        }
        // Keep the same audio boundary for final re-transcription, which can
        // replace every segment ID and sequence number.
        let captured_s = self.captured_through();
        let (next, watermark, private_through_s, message) = match result {
            Ok(sched) => {
                let (watermark, end) = sched.seed_after_capture(captured_s);
                (Some(sched), watermark, end, None)
            }
            Err(_) if !route.backup_attempted && dest.backup.is_some() => (
                None,
                self.store.last_segments(1).last().map_or(0, |s| s.seq),
                captured_s,
                Some("AI notes could not start. Recording continues.".into()),
            ),
            Err(err) => return Err(err),
        };
        if let Some(s) = route.scheduler.take() {
            s.shutdown();
        }
        self.record_agent(&dest);
        route.destination = Some(dest);
        route.private_through_s = Some(private_through_s);
        route.message = message;
        route.scheduler = next;
        let _ = self.store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({"op":"set_cloud_enabled","enabled":true})],
        );
        Ok(watermark)
    }

    pub async fn check_backup(&self) {
        let (backup, mut rev) =
            {
                let mut route = self.route();
                if route.closed
                    || route.destination.is_none()
                    || route.scheduler.as_ref().is_some_and(|s| s.health().online)
                {
                    return;
                }
                if let Some(s) = route.scheduler.take() {
                    s.shutdown();
                    route.message =
                        Some("AI notes stopped. Recording and transcription continue.".into());
                }
                if route.backup_attempted {
                    return;
                }
                let Some(primary) = &route.destination else {
                    return;
                };
                let Some(agent) = primary.backup.as_deref().filter(|d| {
                    d.kind == "installed_agent" && d.provider_id != primary.provider_id
                }) else {
                    return;
                };
                let backup = agent.clone();
                route.backup_attempted = true;
                route.message = Some(format!(
                    "AI notes paused. Waiting for permission to use {}.",
                    backup.display_name
                ));
                (backup, self.revision.subscribe())
            };

        // No lock is held during a prompt or while probing an installed program.
        let attempt = async {
            let req = self.request(backup.clone(), ConsentPurpose::BackupAgentFailover, false);
            if !matches!(
                self.gate.request_insights_consent(&req).await,
                ConsentDecision::Approved
            ) {
                return Err(
                    "Backup declined. Recording and transcription continue without AI notes.",
                );
            }
            self.prepare(&backup).await.map_err(|_| "Backup agent unavailable. Recording and transcription continue without AI notes.")
        };
        let result = tokio::select! {
            biased;
            _ = rev.changed() => return,
            result = attempt => result,
        };
        let mut route = self.route();
        if route.closed || rev.has_changed().unwrap_or(true) {
            if let Ok(s) = result {
                s.shutdown();
            }
            return;
        }
        match result {
            Ok(s) => {
                // A meeting that started with insights can catch up. After an opt-in
                // during recording, skip everything through the time of this switch.
                if let Some(previous) = route.private_through_s {
                    let (_, end) = s.seed_after_capture(previous.max(self.captured_through()));
                    route.private_through_s = Some(end);
                }
                self.record_agent(&backup);
                route.message = Some(format!(
                    "{} took over AI notes for this meeting.",
                    backup.display_name
                ));
                route.destination = Some(backup);
                route.scheduler = Some(s);
            }
            Err(message) => route.message = Some(message.into()),
        }
    }

    pub fn disable(&self) {
        let mut route = self.route();
        if route.closed {
            return;
        }
        self.revision.send_modify(|v| *v += 1);
        route.destination = None;
        route.message = None;
        if let Some(s) = route.scheduler.take() {
            s.shutdown();
        }
        let _ = self.store.apply(
            ActorType::Host,
            Some("host"),
            &[json!({"op":"set_cloud_enabled","enabled":false})],
        );
    }

    pub fn finish(&self) -> FinalRoute {
        let mut route = self.route();
        route.closed = true;
        self.revision.send_modify(|v| *v += 1);
        let scheduler = route.scheduler.take();
        let health = scheduler.as_ref().map(|s| s.health());
        FinalRoute {
            destination: route.destination.take(),
            private_through_s: route.private_through_s,
            online: health.as_ref().is_some_and(|h| h.online),
            error: health
                .and_then(|h| h.last_error)
                .or_else(|| route.message.take()),
            scheduler,
        }
    }
}
