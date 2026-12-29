//! Ephemeral meeting signals. A preview can be dropped or superseded at any
//! time. It must never become part of the saved transcript or the notes.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use chrono::Utc;
use ow_engine::{CancellationSource, CancellationToken, TARGET_SAMPLE_RATE};
use serde::Serialize;
use tokio::sync::{broadcast, watch};

use crate::agent::charter::ActivityTick;
use crate::asr::MeetingAsrWorker;
use crate::capture::{AudioChannel, AudioFrame};

const SECOND: usize = TARGET_SAMPLE_RATE as usize;
const WINDOW: usize = SECOND * 8;
const CHANNELS: [AudioChannel; 2] = [AudioChannel::Me, AudioChannel::Others];

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Caption {
    pub channel: &'static str,
    pub text: String,
    pub start_s: f64,
    pub end_s: f64,
    #[serde(rename = "final")]
    pub committed: bool,
}

pub type Captions = [Option<Caption>; 2];

fn index(channel: AudioChannel) -> usize {
    usize::from(channel == AudioChannel::Others)
}

#[derive(Default)]
struct Gate {
    generation: u64,
    paused: bool,
    dictating: bool,
    outstanding: usize,
    current: Option<CancellationSource>,
    through: [f64; 2],
}

impl Gate {
    fn cancel(&mut self) {
        if let Some(task) = self.current.take() {
            task.cancel();
        }
    }
}

/// Only the latest partial per input is worth rendering. A slow browser
/// never queues a backlog of obsolete previews.
pub(crate) struct CaptionFeed {
    gate: Mutex<Gate>,
    tx: watch::Sender<Captions>,
    voice: broadcast::Sender<crate::intel::voice::VoiceFeedback>,
}

impl Default for CaptionFeed {
    fn default() -> Self {
        Self {
            gate: Mutex::default(),
            tx: watch::channel([None, None]).0,
            voice: broadcast::channel(16).0,
        }
    }
}

impl CaptionFeed {
    pub fn subscribe_voice(&self) -> broadcast::Receiver<crate::intel::voice::VoiceFeedback> {
        self.voice.subscribe()
    }

    pub fn voice_hint(&self, phase: &str, message: &str, command: &str) {
        let _ = self.voice.send(crate::intel::voice::VoiceFeedback {
            phase: phase.into(),
            message: message.into(),
            command: command.into(),
        });
    }

    pub fn backlog(&self) -> usize {
        self.gate.lock().map(|g| g.outstanding).unwrap_or_default()
    }

    pub fn subscribe(&self) -> watch::Receiver<Captions> {
        self.tx.subscribe()
    }

    pub fn set_paused(&self, paused: bool) {
        self.reset(|g| g.paused = paused);
    }

    pub fn set_dictating(&self, busy: bool) {
        self.reset(|g| g.dictating = busy);
    }

    fn reset(&self, change: impl FnOnce(&mut Gate)) {
        let mut gate = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let prior = (gate.paused, gate.dictating);
        change(&mut gate);
        if prior != (gate.paused, gate.dictating) {
            gate.cancel();
            gate.generation += 1;
            self.tx.send_if_modified(|slots| {
                let mut changed = false;
                for caption in slots.iter_mut().flatten() {
                    if !caption.committed {
                        caption.text.clear();
                        caption.committed = true;
                        changed = true;
                    }
                }
                changed
            });
        }
    }

    /// Reserve the recognizer before handing a committed chunk to the decoder.
    pub fn queued(&self) {
        let mut g = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.outstanding += 1;
        g.cancel();
    }

    pub fn decoded(&self) {
        let mut g = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.outstanding = g.outstanding.saturating_sub(1);
    }

    pub fn committed(&self, frame: &AudioFrame) {
        let i = index(frame.channel);
        let mut g = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.through[i] = g.through[i].max(frame.end_s);
        self.tx.send_if_modified(|slots| {
            if slots[i].as_ref().is_some_and(|p| p.end_s > frame.end_s) {
                return false;
            }
            slots[i] = Some(Caption {
                channel: frame.channel.wire_name(),
                text: String::new(),
                start_s: frame.start_s,
                end_s: frame.end_s,
                committed: true,
            });
            true
        });
    }

    fn begin(
        &self,
        generation: u64,
        channel: AudioChannel,
        end_s: f64,
    ) -> Option<CancellationToken> {
        let mut g = self.gate.lock().ok()?;
        if g.outstanding != 0
            || g.paused
            || g.dictating
            || generation != g.generation
            || end_s <= g.through[index(channel)]
        {
            return None;
        }
        let source = CancellationSource::new();
        let token = source.token();
        g.current = Some(source);
        Some(token)
    }

    fn publish(&self, channel: AudioChannel, caption: Caption, token: &CancellationToken) {
        let i = index(channel);
        let mut g = self
            .gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if token.is_canceled() || caption.end_s <= g.through[i] {
            return;
        }
        g.current = None;
        self.tx.send_if_modified(|slots| {
            if slots[i].as_ref().is_some_and(|p| p.end_s >= caption.end_s) {
                return false;
            }
            slots[i] = Some(caption);
            true
        });
    }
}

struct Block {
    channel: AudioChannel,
    samples: Vec<f32>,
    start_s: f64,
    wall: Instant,
    generation: u64,
}

#[derive(Default)]
struct Window {
    samples: VecDeque<f32>,
    end_s: f64,
    wall: Option<Instant>,
    decoded: f64,
    fresh: usize,
}

impl Window {
    fn push(&mut self, block: Block) {
        let duration = block.samples.len() as f64 / SECOND as f64;
        let wall_gap = self.wall.is_some_and(|last| {
            (block.wall.saturating_duration_since(last).as_secs_f64() - duration).abs() > 0.25
        });
        if (block.start_s - self.end_s).abs() > 0.15 || wall_gap || self.samples.is_empty() {
            self.samples.clear();
            self.fresh = 0;
            self.decoded = block.start_s;
        }
        self.end_s = block.start_s + duration;
        self.wall = Some(block.wall);
        self.fresh += block.samples.len();
        let excess = (self.samples.len() + block.samples.len()).saturating_sub(WINDOW);
        self.samples.drain(..excess.min(self.samples.len()));
        let start = block.samples.len().saturating_sub(WINDOW);
        self.samples.extend(&block.samples[start..]);
    }
}

#[derive(Default)]
struct Windows {
    channels: [Window; 2],
    generation: u64,
}

impl Windows {
    fn push(&mut self, block: Block) {
        if block.generation != self.generation {
            self.channels = Default::default();
            self.generation = block.generation;
        }
        self.channels[index(block.channel)].push(block);
    }

    fn due(&mut self) -> Option<(AudioChannel, &mut Window)> {
        let [mic, system] = &mut self.channels;
        let mut order = [(CHANNELS[0], mic), (CHANNELS[1], system)];
        if order[1].1.decoded < order[0].1.decoded {
            order.swap(0, 1);
        }
        for (channel, w) in order {
            if w.fresh < SECOND {
                continue;
            }
            w.fresh = 0;
            w.decoded = w.end_s;
            if w.samples.iter().any(|s| s.abs() > 0.00025) {
                return Some((channel, w));
            }
        }
        None
    }
}

pub(crate) struct PreviewWorker {
    tx: mpsc::SyncSender<Block>,
    feed: Arc<CaptionFeed>,
}

impl PreviewWorker {
    pub fn start(asr: Arc<MeetingAsrWorker>, feed: Arc<CaptionFeed>) -> Option<Self> {
        if !asr.can_preview() {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(128);
        let output = feed.clone();
        std::thread::Builder::new()
            .name("meeting-preview".into())
            .spawn(move || {
                let mut windows = Windows::default();
                let mut next = Instant::now();
                while let Ok(block) = rx.recv() {
                    windows.push(block);
                    for more in rx.try_iter().take(128) {
                        windows.push(more);
                    }
                    if Instant::now() < next || output.backlog() != 0 {
                        continue;
                    }
                    let generation = windows.generation;
                    let Some((channel, w)) = windows.due() else {
                        continue;
                    };
                    let Some(cancel) = output.begin(generation, channel, w.end_s) else {
                        continue;
                    };
                    let samples = w.samples.make_contiguous();
                    let began = Instant::now();
                    let text = asr.preview_window(samples, &cancel);
                    next = Instant::now() + Duration::from_millis(100).max(began.elapsed() * 3);
                    if let Ok(text) = text {
                        output.publish(
                            channel,
                            Caption {
                                channel: channel.wire_name(),
                                text,
                                start_s: (w.end_s - samples.len() as f64 / SECOND as f64).max(0.),
                                end_s: w.end_s,
                                committed: false,
                            },
                            &cancel,
                        );
                    }
                }
            })
            .ok()?;
        Some(Self { tx, feed })
    }

    /// Call from the spool task, never from a device callback. Back pressure
    /// drops only this optional copy. The recording owns the original PCM.
    pub fn offer(&self, frame: &AudioFrame) {
        let Ok(g) = self.feed.gate.try_lock() else {
            return;
        };
        if g.paused || g.dictating || frame.samples_16k.is_empty() {
            return;
        }
        let generation = g.generation;
        drop(g);
        let _ = self.tx.try_send(Block {
            channel: frame.channel,
            samples: frame.samples_16k.clone(),
            start_s: frame.start_s,
            wall: Instant::now(),
            generation,
        });
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct AgentEvent {
    #[serde(flatten)]
    pub tick: ActivityTick,
    pub tool: String,
    pub pass_kind: &'static str,
    pub ts: String,
}

/// Each meeting owns its own log, even during background finalization.
pub(crate) struct ActivityLog {
    recent: Mutex<VecDeque<(Instant, AgentEvent)>>,
    updates: broadcast::Sender<AgentEvent>,
}

impl Default for ActivityLog {
    fn default() -> Self {
        Self {
            recent: Mutex::default(),
            updates: broadcast::channel(64).0,
        }
    }
}

impl ActivityLog {
    pub fn record(&self, tick: ActivityTick, pass: &'static str) {
        let mut events = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        if events
            .iter()
            .rev()
            .take_while(|(ts, _)| now.duration_since(*ts) < Duration::from_secs(1))
            .any(|(_, e)| {
                e.pass_kind == pass
                    && e.tick.kind == tick.kind
                    && e.tick.tool_name == tick.tool_name
            })
        {
            return;
        }
        let event = AgentEvent {
            tool: tick.tool_name.clone().unwrap_or_default(),
            tick,
            pass_kind: pass,
            ts: Utc::now().to_rfc3339(),
        };
        if events.len() == 50 {
            events.pop_front();
        }
        events.push_back((now, event.clone()));
        let _ = self.updates.send(event);
    }

    pub fn snapshot(&self) -> Vec<AgentEvent> {
        let events = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        events.iter().map(|(_, e)| e.clone()).collect()
    }

    pub fn subscribe(&self) -> (Vec<AgentEvent>, broadcast::Receiver<AgentEvent>) {
        let events = self
            .recent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            events.iter().map(|(_, e)| e.clone()).collect(),
            self.updates.subscribe(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AudioChannel::{Me, Others};

    #[tokio::test]
    async fn preview_acknowledges_once_but_only_committed_voice_writes_a_note() {
        use crate::intel::voice::{LiveVoice, VoiceCommandListener};
        use crate::state::{MeetingState, MeetingStateStore, StoredSegment};
        let store = Arc::new(MeetingStateStore::new(
            MeetingState::new("m", "Agenda"),
            None,
        ));
        let judge = Arc::new(ow_ai::judge::FakeJudge::new("test", true));
        for _ in 0..2 {
            judge.push_answer(Some(
                serde_json::json!({"q":{"choice":"note_this","confidence":0.9}}),
            ));
        }
        let listener = VoiceCommandListener::new(store.clone(), Some(judge.clone()), None);
        let feed = Arc::new(CaptionFeed::default());
        let mut received = feed.subscribe_voice();
        let voice = LiveVoice::start(listener, feed.clone());
        let text = "Assistant, note that we launch Tuesday.";
        let before = store.snapshot();
        for end_s in [1., 2.] {
            feed.publish(
                Me,
                Caption {
                    channel: "mic",
                    text: text.into(),
                    start_s: 0.,
                    end_s,
                    committed: false,
                },
                &CancellationToken::none(),
            );
        }
        for phase in ["heard", "recognized"] {
            let response = tokio::time::timeout(Duration::from_secs(2), received.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response.phase, phase);
        }
        assert_eq!(store.snapshot(), before);
        let row = StoredSegment {
            id: "sg_1".into(),
            seq: 1,
            channel: "mic".into(),
            text: text.into(),
            start_s: 0.,
            end_s: 2.,
            speaker_label: None,
            speaker_participant_id: None,
            speaker_pinned: false,
            speaker_source: String::new(),
        };
        store.append_segments(vec![row.clone()]).unwrap();
        assert!(voice.observe(&row, true).await);
        tokio::time::timeout(Duration::from_secs(2), async {
            while store.snapshot().cards["live_notes"].is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            store.snapshot().cards["live_notes"][0].text,
            "we launch Tuesday."
        );
        assert_eq!(judge.recorded_calls().len(), 2);
    }

    #[test]
    fn windows_limit_context_skip_silence_and_prioritize_the_oldest_input() {
        let mut windows = Windows::default();
        let now = Instant::now();
        let block = |channel, sec: u64, signal| Block {
            channel,
            start_s: sec as f64,
            wall: now + Duration::from_secs(sec),
            samples: vec![signal; SECOND],
            generation: 0,
        };
        windows.push(block(Me, 0, 0.00025));
        assert!(windows.due().is_none());
        windows.push(block(Me, 1, 0.1));
        windows.push(block(Others, 0, 0.2));
        assert_eq!(windows.due().unwrap().0, Others);
        assert_eq!(windows.due().unwrap().0, Me);
        assert!(windows.due().is_none());
        for sec in 2..10 {
            windows.push(block(Me, sec, 0.3));
        }
        let (_, w) = windows.due().unwrap();
        assert_eq!(w.samples.len(), WINDOW);
        assert_eq!(w.samples.front(), Some(&0.3));
        let mut late = block(Me, 10, 0.4);
        late.wall += Duration::from_millis(300);
        windows.push(late);
        assert_eq!(windows.due().unwrap().1.samples.len(), SECOND);
        let mut discontinuous = block(Me, 11, 0.4);
        discontinuous.start_s = 15.0;
        discontinuous.wall += Duration::from_millis(300);
        windows.push(discontinuous);
        assert_eq!(windows.due().unwrap().1.samples.len(), SECOND);
        let mut resumed = block(Others, 1, 0.5);
        resumed.generation = 2;
        windows.push(resumed);
        assert!(windows.channels[0].samples.is_empty());
        assert_eq!(windows.due().unwrap().1.samples.len(), SECOND);
    }

    #[test]
    fn commits_and_privacy_changes_supersede_inflight_previews() {
        let feed = CaptionFeed::default();
        let publish = |channel: AudioChannel, end_s, token: &CancellationToken| {
            feed.publish(
                channel,
                Caption {
                    channel: channel.wire_name(),
                    start_s: 0.0,
                    end_s,
                    text: "draft".into(),
                    committed: false,
                },
                token,
            );
        };
        for ch in [Me, Others] {
            publish(ch, 1.0, &feed.begin(0, ch, 1.0).unwrap());
        }
        let late = feed.begin(0, Me, 2.0).unwrap();
        feed.queued();
        assert!(late.is_canceled());
        assert!(feed.begin(0, Others, 3.0).is_none());
        feed.committed(&AudioFrame {
            channel: Me,
            start_s: 0.0,
            end_s: 3.0,
            samples_16k: vec![],
        });
        feed.decoded();
        assert!(feed.begin(0, Me, 3.0).is_none());
        publish(Me, 2.0, &late);
        let rx = feed.subscribe();
        assert!(rx.borrow()[0].as_ref().unwrap().committed);
        assert_eq!(rx.borrow()[1].as_ref().unwrap().text, "draft");
        let interrupted = feed.begin(0, Others, 4.0).unwrap();
        feed.set_dictating(true);
        assert!(interrupted.is_canceled());
        assert!(feed.begin(1, Me, 5.0).is_none());
        feed.set_paused(true);
        feed.set_dictating(false);
        assert!(feed.begin(3, Me, 5.0).is_none());
        feed.set_paused(false);
        assert!(feed.begin(0, Me, 5.0).is_none());
        publish(Others, 4.0, &interrupted);
        assert!(rx.borrow().iter().flatten().all(|p| p.text.is_empty()));
        publish(Me, 5.0, &feed.begin(4, Me, 5.0).unwrap());
        assert_eq!(rx.borrow()[0].as_ref().unwrap().text, "draft");
    }

    #[test]
    fn recent_activity_is_bounded_and_throttled_by_tool() {
        let log = ActivityLog::default();
        let (past, mut updates) = log.subscribe();
        assert!(past.is_empty());
        for _ in 0..3 {
            log.record(ActivityTick::thinking(), "live");
        }
        assert_eq!(updates.try_recv().unwrap().tick.kind, "thinking");
        assert!(updates.try_recv().is_err());
        for i in 0..52 {
            let mut tick = ActivityTick::thinking();
            tick.tool_name = Some(format!("tool_{i}"));
            log.record(tick, "live");
        }
        let (recent, _) = log.subscribe();
        assert_eq!(recent.len(), 50);
        assert_eq!(recent.first().unwrap().tool, "tool_2");
        assert_eq!(recent.last().unwrap().tool, "tool_51");
    }
}
