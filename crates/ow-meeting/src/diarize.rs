//! Speaker diarization: Kaldi-style 80-bin Mel fbank extractor, dynamic ONNX Runtime
//! (`libloading`) WeSpeaker embedder, online cosine clustering + agglomerative re-clustering,
//! turn assignment, and explicit desktop-only OpenAI speaker pass planner.
//!
//! # Safety & Privacy Invariants
//! 1. **Dynamic loading only:** ONNX Runtime is NEVER linked statically. [`OnnxWeSpeakerEmbedder`]
//!    uses the shared, process-lifetime ONNX Runtime loader in `ow_engine`.
//!    Only the feature extraction and meeting-specific error mapping live here.
//! 2. **Desktop-only OpenAI speaker pass (`a25-openai-speakers-desktop-only`):** OpenAI speaker
//!    upload runs ONLY via [`run_explicit_openai_speaker_pass`] with a fresh
//!    [`OpenAiSpeakerPassGrant`], sends ONLY the system-audio track (`session_loopback.wav`),
//!    and never leaks raw provider error bodies.

use ow_engine::onnx::{OnnxEmbeddingBackend, OnnxWeSpeakerRuntime};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ow_engine::TARGET_SAMPLE_RATE;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capture::{AudioChannel, SessionWav, resample_to_16k};
use crate::consent::{
    ConsentDecision, MeetingConsentGate, OpenAiSpeakerPassGrant, SpeakerPassConsentRequest,
};
use crate::error::{MeetingError, MeetingResult};
use crate::state::{ActorType, MeetingStateStore, StoredSegment};

/// Cosine similarity threshold at or above which a segment joins an existing speaker cluster.
pub const ASSIGN_THRESHOLD: f64 = 0.62;
/// Exponential moving average weight of a newly assigned embedding in its cluster centroid.
pub const EMA_ALPHA: f64 = 0.15;
/// Maximum number of online speaker clusters (`Speaker 1..10`).
pub const MAX_CLUSTERS: usize = 10;
/// Periodic agglomerative re-cluster cadence (number of new embeddings).
pub const RECLUSTER_EVERY_N: usize = 25;
/// Average-linkage cosine distance stop threshold (`1.0 - 0.62 = 0.38`).
pub const MERGE_DISTANCE: f64 = 0.38;
/// Vote weight for a human-pinned segment during cluster-to-participant alignment.
pub const PIN_WEIGHT: usize = 100;
/// Maximum gap (seconds) over which a too-short segment inherits an adjacent speaker label.
pub const INHERIT_WINDOW_S: f64 = 10.0;
/// Minimum speech duration (samples at 16 kHz = 0.8 s) required to compute a speaker embedding.
pub const MIN_EMBED_SAMPLES: usize = 12_800;
/// Number of Kaldi Mel filterbank bins expected by WeSpeaker ResNet/ECAPA models.
pub const FBANK_NUM_BINS: usize = 80;
/// Minimum ONNX Runtime C API version accepted by the dynamic loader.
pub use ow_engine::onnx::MIN_ORT_API_VERSION;

/// Fixed safe error sentence for OpenAI speaker pass failures (`a25-openai-speakers-desktop-only`).
pub const OPENAI_SPEAKER_FAILURE_MSG: &str = "OpenAI speaker identification could not finish.";

// ============================================================================
// Kaldi-style 80-bin Mel filterbank front-end
// ============================================================================

/// Extract Kaldi-compatible 80-bin log Mel filterbank features (`[num_frames][80]`) from
/// 16 kHz mono PCM audio, applying pre-emphasis (`0.97`), 25 ms Povey window, 10 ms hop,
/// 512-point power spectrum, 80 Mel filters (20..8000 Hz), and utterance-level CMN.
#[must_use]
pub fn compute_fbank_80(pcm_16k: &[f32]) -> Vec<[f32; FBANK_NUM_BINS]> {
    const FRAME_LEN: usize = 400; // 25 ms @ 16 kHz
    const FRAME_SHIFT: usize = 160; // 10 ms @ 16 kHz
    const FFT_SIZE: usize = 512;
    const NUM_BINS_FFT: usize = FFT_SIZE / 2 + 1;
    const PREEMPH: f64 = 0.97;

    if pcm_16k.len() < FRAME_LEN {
        return Vec::new();
    }

    let num_frames = (pcm_16k.len() - FRAME_LEN) / FRAME_SHIFT + 1;
    // Match the Python/Kaldi convention: int16-range energy, f32 window
    // and triangular weights, f64 accumulation and f32 log features.
    static WINDOW: LazyLock<[f64; FRAME_LEN]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let a = 2.0 * PI * i as f64 / (FRAME_LEN - 1) as f64;
            f64::from((0.5 - 0.5 * a.cos()).powf(0.85) as f32)
        })
    });
    static FILTERS: LazyLock<Vec<Vec<(usize, f64)>>> = LazyLock::new(build_mel_filterbank);

    let mut features = Vec::with_capacity(num_frames);
    let mut padded = [0.0f64; FFT_SIZE];
    let mut power = [0.0f64; NUM_BINS_FFT];

    for f_idx in 0..num_frames {
        let offset = f_idx * FRAME_SHIFT;
        let slice = &pcm_16k[offset..offset + FRAME_LEN];
        let mean = slice.iter().map(|&v| f64::from(v)).sum::<f64>() / FRAME_LEN as f64;

        let mut prev = f64::from(slice[0]) - mean;
        for i in 0..FRAME_LEN {
            let cur = f64::from(slice[i]) - mean;
            padded[i] = (cur - PREEMPH * prev) * WINDOW[i] * 32768.0;
            prev = cur;
        }

        radix2_fft_power_spectrum(&padded, &mut power);

        let mut mel_frame = [0.0f32; FBANK_NUM_BINS];
        for (m, filter) in FILTERS.iter().enumerate() {
            let mut energy = 0.0f64;
            for &(bin, weight) in filter {
                energy += power[bin] * weight;
            }
            mel_frame[m] = energy.max(1e-10).ln() as f32;
        }
        features.push(mel_frame);
    }

    // Utterance-level cepstral mean normalization (CMN) as used by WeSpeaker.
    if !features.is_empty() {
        let mut means = [0.0f32; FBANK_NUM_BINS];
        for frame in &features {
            for (m, &val) in frame.iter().enumerate() {
                means[m] += val;
            }
        }
        let inv_n = 1.0 / features.len() as f32;
        for mean in &mut means {
            *mean *= inv_n;
        }
        for frame in &mut features {
            for (m, val) in frame.iter_mut().enumerate() {
                *val -= means[m];
            }
        }
    }

    features
}

fn build_mel_filterbank() -> Vec<Vec<(usize, f64)>> {
    let mel = |hz: f64| 1127.0 * (1.0 + hz / 700.0).ln();
    let low = mel(20.0);
    let step = (mel(8000.0) - low) / (FBANK_NUM_BINS + 1) as f64;
    (0..FBANK_NUM_BINS)
        .map(|m| {
            let center = low + (m + 1) as f64 * step;
            (0..=256)
                .filter_map(|bin| {
                    let frequency = bin as f64 * f64::from(TARGET_SAMPLE_RATE) / 512.0;
                    let weight = 1.0 - (mel(frequency) - center).abs() / step;
                    (weight > 0.0).then_some((bin, f64::from(weight as f32)))
                })
                .collect()
        })
        .collect()
}

fn radix2_fft_power_spectrum(input: &[f64; 512], out_power: &mut [f64; 257]) {
    const N: usize = 512;
    let mut re = [0.0f64; N];
    let mut im = [0.0f64; N];

    // Bit-reversal permutation.
    for (i, &sample) in input.iter().enumerate() {
        let j = (i.reverse_bits()) >> (usize::BITS - 9);
        re[j] = sample;
    }

    let mut size = 2;
    while size <= N {
        let half = size / 2;
        let angle = -2.0 * PI / size as f64;
        let w_step_re = angle.cos();
        let w_step_im = angle.sin();

        let mut start = 0;
        while start < N {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let even = start + k;
                let odd = even + half;
                let t_re = w_re * re[odd] - w_im * im[odd];
                let t_im = w_re * im[odd] + w_im * re[odd];
                re[odd] = re[even] - t_re;
                im[odd] = im[even] - t_im;
                re[even] += t_re;
                im[even] += t_im;

                let next_w_re = w_re * w_step_re - w_im * w_step_im;
                let next_w_im = w_re * w_step_im + w_im * w_step_re;
                w_re = next_w_re;
                w_im = next_w_im;
            }
            start += size;
        }
        size <<= 1;
    }

    for k in 0..257 {
        out_power[k] = re[k] * re[k] + im[k] * im[k];
    }
}

// ============================================================================
// SpeakerEmbedder trait + FakeSpeakerEmbedder + Dynamic ONNX Runtime embedder
// ============================================================================

/// Produces L2-normalized speaker embeddings from 16 kHz mono speech audio.
pub trait SpeakerEmbedder: Send + Sync {
    /// Compute an L2-normalized speaker embedding vector, or `Ok(None)` if too short.
    fn embed(&self, pcm_16k: &[f32]) -> MeetingResult<Option<Vec<f32>>>;

    /// Returns `true` when the underlying model and runtime are ready.
    fn is_available(&self) -> bool;
}

/// Deterministic [`SpeakerEmbedder`] for unit and integration tests.
///
/// Maps audio segments deterministically to unit vectors using either scripted responses
/// or spectral-centroid / peak-frequency hashing so synthetic tones for different speakers
/// cluster cleanly into distinct `"Speaker 1..N"` groups.
pub struct FakeSpeakerEmbedder {
    available: AtomicBool,
    fail_next: AtomicBool,
    scripted: Mutex<Vec<Vec<f32>>>,
}

impl FakeSpeakerEmbedder {
    #[must_use]
    pub fn new() -> Self {
        Self {
            available: AtomicBool::new(true),
            fail_next: AtomicBool::new(false),
            scripted: Mutex::new(Vec::new()),
        }
    }

    /// Push a fixed embedding vector to return on the next `embed()` call (FIFO).
    pub fn push_embedding(&self, emb: Vec<f32>) {
        if let Ok(mut guard) = self.scripted.lock() {
            guard.push(l2_normalize(&emb));
        }
    }

    /// Cause the next `embed()` call to return an error (for testing single-latch degradation).
    pub fn fail_next_call(&self) {
        self.fail_next.store(true, Ordering::Release);
    }

    pub fn set_available(&self, avail: bool) {
        self.available.store(avail, Ordering::Release);
    }
}

impl Default for FakeSpeakerEmbedder {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeakerEmbedder for FakeSpeakerEmbedder {
    fn embed(&self, pcm_16k: &[f32]) -> MeetingResult<Option<Vec<f32>>> {
        if !self.available.load(Ordering::Acquire) {
            return Ok(None);
        }
        if self.fail_next.swap(false, Ordering::AcqRel) {
            return Err(MeetingError::Diarize(
                "simulated embedder failure".to_owned(),
            ));
        }
        if pcm_16k.len() < MIN_EMBED_SAMPLES {
            return Ok(None);
        }
        if let Ok(mut guard) = self.scripted.lock()
            && !guard.is_empty()
        {
            return Ok(Some(guard.remove(0)));
        }
        // Compute a stable 16-d embedding directly from the 80-bin fbank band averages.
        let frames = compute_fbank_80(pcm_16k);
        if frames.is_empty() {
            return Ok(None);
        }
        let mut vec = vec![0.0f32; 16];
        for frame in &frames {
            for (i, bucket) in vec.iter_mut().enumerate() {
                let start = i * 5;
                let avg: f32 = frame[start..start + 5].iter().sum::<f32>() / 5.0;
                *bucket += avg;
            }
        }
        let inv = 1.0 / frames.len() as f32;
        for v in &mut vec {
            *v *= inv;
        }
        Ok(Some(l2_normalize(&vec)))
    }

    fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }
}

/// Load the CPU session only when a local meeting or paired client needs it.
/// Model weights are shared. Participant identities belong to a single meeting.
pub struct LocalSpeakerModel {
    locate: Box<dyn Fn(bool) -> Option<(PathBuf, PathBuf)> + Send + Sync>,
    loaded: Mutex<Option<Arc<OnnxWeSpeakerEmbedder>>>,
}

impl LocalSpeakerModel {
    pub fn new(
        locate: impl Fn(bool) -> Option<(PathBuf, PathBuf)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            locate: Box::new(locate),
            loaded: Mutex::default(),
        }
    }

    pub fn prepare(&self) -> MeetingResult<Option<Arc<OnnxWeSpeakerEmbedder>>> {
        let mut guard = self
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none()
            && let Some((ort, model)) = (self.locate)(true)
        {
            *guard = Some(Arc::new(OnnxWeSpeakerEmbedder::load(&ort, &model)?));
        }
        Ok(guard.clone())
    }
}

impl SpeakerEmbedder for LocalSpeakerModel {
    fn is_available(&self) -> bool {
        self.loaded.lock().is_ok_and(|g| g.is_some()) || (self.locate)(false).is_some()
    }
    fn embed(&self, pcm: &[f32]) -> MeetingResult<Option<Vec<f32>>> {
        if pcm.len() < MIN_EMBED_SAMPLES {
            return Ok(None);
        }
        match self.prepare()? {
            Some(session) => session.embed(pcm),
            None => Ok(None),
        }
    }
}

/// Local speaker features are passed to the same CPU runtime as the speech engine.
pub struct OnnxWeSpeakerEmbedder {
    runtime: OnnxWeSpeakerRuntime,
}

impl OnnxWeSpeakerEmbedder {
    pub fn load(onnxruntime_lib: &Path, model_path: &Path) -> MeetingResult<Self> {
        let runtime = OnnxWeSpeakerRuntime::load(onnxruntime_lib, model_path)?;
        Ok(Self { runtime })
    }

    #[must_use]
    pub fn runtime_version(&self) -> &str {
        self.runtime.runtime_version()
    }

    #[must_use]
    pub fn model_path(&self) -> &Path {
        self.runtime.model_path()
    }
}

impl SpeakerEmbedder for OnnxWeSpeakerEmbedder {
    fn embed(&self, pcm_16k: &[f32]) -> MeetingResult<Option<Vec<f32>>> {
        if !self.is_available() || pcm_16k.len() < MIN_EMBED_SAMPLES {
            return Ok(None);
        }
        let frames = compute_fbank_80(pcm_16k);
        Ok(self
            .runtime
            .embed_fbank(frames.as_flattened(), frames.len())?)
    }

    fn is_available(&self) -> bool {
        self.runtime.is_available()
    }
}

// ============================================================================
// Online cosine clustering + periodic agglomerative re-clustering
// ============================================================================

/// Segment label update produced when periodic re-clustering reassigns earlier turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelabelOp {
    pub segment_id: String,
    pub participant_id: String,
}

/// Result of assigning a speaker to a loopback segment via [`OnlineDiarizer::assign`].
#[derive(Debug, Clone, PartialEq)]
pub struct DiarizeAssignment {
    pub participant_id: String,
    pub display_name: String,
    pub newly_created_participant: bool,
    pub relabels: Vec<RelabelOp>,
    pub embedding: Option<Vec<f32>>,
}

#[derive(Debug, Clone)]
struct SpeakerCluster {
    participant_id: String,
    display_name: String,
    centroid: Vec<f32>,
    count: usize,
    pinned: bool,
}

#[derive(Debug, Clone)]
struct TrackedSegment {
    id: String,
    start_s: f64,
    end_s: f64,
    embedding: Option<Vec<f32>>,
    participant_id: String,
    pinned: bool,
}

struct DiarizerInner {
    clusters: Vec<SpeakerCluster>,
    segments: Vec<TrackedSegment>,
    indices: HashMap<String, usize>,
    last_recluster: std::time::Instant,
    pinned_map: HashMap<String, String>,
    next_speaker_num: usize,
    embeddings_since_recluster: usize,
}

/// Online speaker diarizer for the loopback (`Others`) channel.
///
/// Mirrors `fv::diarize::OnlineDiarizer`:
/// - Assigns segments via cosine similarity (`>= 0.62`), updating centroids via EMA (`alpha = 0.15`).
/// - Caps online clusters at `MAX_CLUSTERS = 10`.
/// - Segments too short to embed inherit the nearest labeled segment within `10.0` seconds.
/// - Periodically runs agglomerative average-linkage re-clustering (`RECLUSTER_EVERY_N = 25`,
///   `MERGE_DISTANCE = 0.38`) while respecting human pins (`PIN_WEIGHT = 100`).
/// - Degrades cleanly on embedder failure (single-latch `degraded`).
pub struct OnlineDiarizer {
    embedder: Arc<dyn SpeakerEmbedder>,
    inner: Mutex<DiarizerInner>,
    degraded: AtomicBool,
}

impl OnlineDiarizer {
    #[must_use]
    pub fn new(embedder: Arc<dyn SpeakerEmbedder>) -> Self {
        Self {
            embedder,
            inner: Mutex::new(DiarizerInner {
                clusters: Vec::new(),
                segments: Vec::new(),
                indices: HashMap::new(),
                last_recluster: std::time::Instant::now(),
                pinned_map: HashMap::new(),
                next_speaker_num: 1,
                embeddings_since_recluster: 0,
            }),
            degraded: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn is_available(&self) -> bool {
        !self.degraded.load(Ordering::Acquire) && self.embedder.is_available()
    }

    pub(crate) fn fresh(&self) -> Self {
        Self::new(Arc::clone(&self.embedder))
    }

    /// Record a human pin on `segment_id` -> `participant_id`. Pinned segments are never
    /// relabeled by future re-clusters and dominate cluster-to-participant voting.
    pub fn pin(&self, segment_id: &str, participant_id: &str) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .pinned_map
            .insert(segment_id.to_owned(), participant_id.to_owned());
        if let Some(&index) = guard.indices.get(segment_id) {
            let seg = &mut guard.segments[index];
            seg.pinned = true;
            seg.participant_id = participant_id.to_owned();
            rebuild_clusters(&mut guard);
        }
    }

    /// Undo can restore both a label and its pin flag. Keep the embedding
    /// history, but rebuild voice anchors from the restored transcript.
    pub(crate) fn restore_labels(&self, lines: &[StoredSegment]) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.pinned_map.clear();
        for line in lines {
            let Some(pid) = &line.speaker_participant_id else {
                // A host can restore the channel label. The row stays protected
                // in the store without voting for the old speaker in the cluster.
                if let Some(&idx) = guard.indices.get(&line.id) {
                    guard.segments[idx].pinned = false;
                }
                continue;
            };
            if line.speaker_pinned {
                guard.pinned_map.insert(line.id.clone(), pid.clone());
            }
            if let Some(&idx) = guard.indices.get(&line.id) {
                let seg = &mut guard.segments[idx];
                seg.participant_id.clone_from(pid);
                seg.pinned = line.speaker_pinned;
            }
        }
        rebuild_clusters(&mut guard);
    }

    /// Return the current participant label recorded for `segment_id`, if any.
    #[must_use]
    pub fn current_label(&self, segment_id: &str) -> Option<String> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(pinned) = guard.pinned_map.get(segment_id) {
            return Some(pinned.clone());
        }
        guard
            .indices
            .get(segment_id)
            .map(|&idx| guard.segments[idx].participant_id.clone())
    }

    /// Assign a speaker cluster to a loopback segment using its mono audio.
    pub fn assign(
        &self,
        segment_id: &str,
        start_s: f64,
        end_s: f64,
        audio: &[f32],
        sample_rate: u32,
    ) -> Option<DiarizeAssignment> {
        if !self.is_available() {
            return None;
        }
        let pcm_16k = resample_to_16k(audio, sample_rate);
        let embedding_opt = match self.embedder.embed(&pcm_16k) {
            Ok(emb) => emb,
            Err(_) => {
                self.degraded.store(true, Ordering::Release);
                return None;
            }
        };

        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // If the segment has no embedding (too short), inherit nearest labeled segment within 10s.
        let Some(emb) = embedding_opt else {
            let inherited = guard
                .segments
                .iter()
                .filter_map(|s| {
                    let gap = if start_s >= s.end_s {
                        start_s - s.end_s
                    } else if s.start_s >= end_s {
                        s.start_s - end_s
                    } else {
                        0.0
                    };
                    (gap <= INHERIT_WINDOW_S).then_some((gap, s.participant_id.clone()))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, pid)| pid)?;

            let display_name = guard
                .clusters
                .iter()
                .find(|c| c.participant_id == inherited)
                .map(|c| c.display_name.clone())
                .unwrap_or_else(|| "Others".to_owned());

            let idx = guard.segments.len();
            guard.indices.insert(segment_id.to_owned(), idx);
            guard.segments.push(TrackedSegment {
                id: segment_id.to_owned(),
                start_s,
                end_s,
                embedding: None,
                participant_id: inherited.clone(),
                pinned: false,
            });
            return Some(DiarizeAssignment {
                participant_id: inherited,
                display_name,
                newly_created_participant: false,
                relabels: Vec::new(),
                embedding: None,
            });
        };

        // Find nearest cluster centroid by cosine similarity (first index wins ties, matching numpy argmax).
        let mut best: Option<(usize, f64)> = None;
        for (idx, c) in guard.clusters.iter().enumerate() {
            let sim = cosine_similarity(&emb, &c.centroid);
            if best.is_none_or(|(_, best_sim)| sim > best_sim) {
                best = Some((idx, sim));
            }
        }

        let (participant_id, display_name, newly_created) = match best {
            Some((idx, sim)) if sim >= ASSIGN_THRESHOLD || guard.clusters.len() >= MAX_CLUSTERS => {
                let cluster = &mut guard.clusters[idx];
                if !cluster.pinned {
                    update_centroid_ema(&mut cluster.centroid, &emb, EMA_ALPHA);
                }
                cluster.count += 1;
                (
                    cluster.participant_id.clone(),
                    cluster.display_name.clone(),
                    false,
                )
            }
            _ => {
                let num = guard.next_speaker_num;
                guard.next_speaker_num += 1;
                let pid = format!("spk_{num}");
                let name = format!("Speaker {num}");
                guard.clusters.push(SpeakerCluster {
                    participant_id: pid.clone(),
                    display_name: name.clone(),
                    centroid: emb.clone(),
                    count: 1,
                    pinned: false,
                });
                (pid, name, true)
            }
        };

        // Respect a pre-existing pin recorded before this segment was assigned (`meeting.diarize.clustering.py`).
        let pre_pinned = guard.pinned_map.get(segment_id).cloned();
        let is_pinned = pre_pinned.is_some();
        let assigned_pid = pre_pinned.unwrap_or(participant_id);
        let idx = guard.segments.len();
        guard.indices.insert(segment_id.to_owned(), idx);
        guard.segments.push(TrackedSegment {
            id: segment_id.to_owned(),
            start_s,
            end_s,
            embedding: Some(emb.clone()),
            participant_id: assigned_pid.clone(),
            pinned: is_pinned,
        });
        if is_pinned {
            // A saved pin may refer to a manually created participant. Anchor
            // the next turn to that participant, not the tentative cluster.
            rebuild_clusters(&mut guard);
        }
        guard.embeddings_since_recluster += 1;

        let mut relabels = Vec::new();
        if guard.embeddings_since_recluster >= RECLUSTER_EVERY_N
            || guard.last_recluster.elapsed().as_secs() >= 60
        {
            guard.last_recluster = std::time::Instant::now();
            guard.embeddings_since_recluster = 0;
            relabels = run_agglomerative_recluster(&mut guard);
        }

        // Reflect any re-cluster change on this segment itself.
        let final_pid = guard.segments[idx].participant_id.clone();
        let final_name = guard
            .clusters
            .iter()
            .find(|c| c.participant_id == final_pid)
            .map(|c| c.display_name.clone())
            .unwrap_or(display_name);

        Some(DiarizeAssignment {
            participant_id: final_pid,
            display_name: final_name,
            newly_created_participant: newly_created,
            relabels,
            embedding: Some(emb),
        })
    }
}

/// Size-weighted average-linkage agglomerative clustering over a symmetric distance matrix
/// (`meeting.diarize.clustering.py` `_average_linkage`):
/// - Ties pick the first minimum in row-major `(i, j)` order (`i < j`).
/// - Merges pairs with distance `<= threshold` (finite only; `inf` never merges).
#[must_use]
pub fn average_linkage(dist_matrix: &[Vec<f64>], threshold: f64) -> Vec<Vec<usize>> {
    average_linkage_owned(dist_matrix.to_vec(), threshold)
}

fn average_linkage_owned(mut distances: Vec<Vec<f64>>, threshold: f64) -> Vec<Vec<usize>> {
    let n = distances.len();
    let mut groups: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    let mut active: Vec<_> = (0..n).collect();
    // Retain stable row numbers for deterministic ties. Updating a merged
    // row with size-weighted means avoids revisiting every pair of members.
    while active.len() > 1 {
        let mut best = threshold;
        let mut pair = None;
        for (i, &a) in active.iter().enumerate() {
            for (j, &b) in active.iter().enumerate().skip(i + 1) {
                let d = distances[a][b];
                if d.is_finite() && (d < best || (pair.is_none() && d == best)) {
                    best = d;
                    pair = Some((a, j));
                }
            }
        }
        let Some((a, j)) = pair else { break };
        let b = active.remove(j);
        let (na, nb) = (groups[a].len() as f64, groups[b].len() as f64);
        for &k in &active {
            if k == a {
                continue;
            }
            let merged = (distances[a][k] * na + distances[b][k] * nb) / (na + nb);
            distances[a][k] = merged;
            distances[k][a] = merged;
        }
        let right = std::mem::take(&mut groups[b]);
        groups[a].extend(right);
    }
    groups.into_iter().filter(|g| !g.is_empty()).collect()
}

mod recluster;
use recluster::{rebuild_clusters, run_agglomerative_recluster};

/// L2-normalize a vector in float32.
#[must_use]
pub fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let norm = v
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt() as f32;
    if norm <= 1e-12 {
        return v.to_vec();
    }
    v.iter().map(|&x| x / norm).collect()
}

/// Cosine similarity in `[-1.0, 1.0]` between two embeddings.
#[must_use]
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let fx = f64::from(x);
        let fy = f64::from(y);
        dot += fx * fy;
        na += fx * fx;
        nb += fy * fy;
    }
    let denom = (na * nb).sqrt();
    if denom <= 1e-12 { 0.0 } else { dot / denom }
}

fn update_centroid_ema(centroid: &mut Vec<f32>, sample: &[f32], alpha: f64) {
    if centroid.len() != sample.len() {
        return;
    }
    let a = alpha as f32;
    for (c, &s) in centroid.iter_mut().zip(sample.iter()) {
        *c = (1.0 - a) * *c + a * s;
    }
    *centroid = l2_normalize(centroid);
}

/// Register new voices outside the diarizer lock and refresh the entire batch.
/// A later reassignment can affect lines not yet appended to the database.
fn label_lines(diarizer: &OnlineDiarizer, lines: &mut [StoredSegment]) {
    for line in lines {
        if !line.speaker_pinned
            && let Some(pid) = diarizer.current_label(&line.id)
        {
            line.speaker_participant_id = Some(pid);
            line.speaker_source = "diarizer".into();
        }
    }
}

/// Register new live speakers and any changes to earlier lines.
fn register_labels(
    store: &MeetingStateStore,
    lines: &mut [StoredSegment],
    earlier: Vec<RelabelOp>,
) -> MeetingResult<()> {
    if earlier.is_empty() && !lines.iter().any(|l| l.speaker_source == "diarizer") {
        return Ok(());
    }
    let mut names = store.participant_names();
    let mut ops = Vec::new();
    let mut register = |pid: &str| {
        if let Some(n) = pid
            .strip_prefix("spk_")
            .and_then(|s| s.parse::<usize>().ok())
            && !names.contains_key(pid)
        {
            let name = format!("Speaker {n}");
            names.insert(pid.to_owned(), name.clone());
            ops.push(
                json!({"op":"upsert_participant", "id":pid, "display_name":name,
                "kind":"others_cluster", "is_provisional":true}),
            );
        }
    };
    for line in lines.iter() {
        if line.speaker_source == "diarizer"
            && let Some(pid) = &line.speaker_participant_id
        {
            register(pid);
        }
    }
    for change in &earlier {
        register(&change.participant_id);
    }
    for line in lines.iter_mut().filter(|l| l.speaker_source == "diarizer") {
        if let Some(name) = line
            .speaker_participant_id
            .as_ref()
            .and_then(|id| names.get(id))
        {
            line.speaker_label = Some(name.clone());
        }
    }
    for change in earlier {
        if !lines.iter().any(|l| l.id == change.segment_id) {
            ops.push(json!({"op":"reassign_segment_speaker","segment_id":change.segment_id,"participant_id":change.participant_id}));
        }
    }
    if !ops.is_empty()
        && let Some(failed) = store
            .apply(ActorType::System, Some("diarizer"), &ops)
            .into_iter()
            .find(|r| !r.ok)
    {
        return Err(MeetingError::InvalidState(
            failed
                .reason
                .unwrap_or_else(|| "Failed to save speaker labels.".into()),
        ));
    }
    Ok(())
}

/// Assign live system audio and register any newly created speakers.
pub fn assign_segment_speakers(
    diarizer: &OnlineDiarizer,
    store: &MeetingStateStore,
    segments: &mut [StoredSegment],
    audio_chunks: &HashMap<String, Vec<f32>>,
    sample_rate: u32,
) {
    if !diarizer.is_available() {
        return;
    }
    let mut relabels = Vec::new();
    for seg in segments.iter() {
        if seg.channel != AudioChannel::Others.wire_name() || seg.speaker_pinned {
            continue;
        }
        if let Some(audio) = audio_chunks.get(&seg.id).filter(|a| !a.is_empty())
            && let Some(assignment) =
                diarizer.assign(&seg.id, seg.start_s, seg.end_s, audio, sample_rate)
        {
            relabels.extend(assignment.relabels);
        }
    }
    label_lines(diarizer, segments);
    // A label failure must never stop live transcription.
    let _ = register_labels(store, segments, relabels);
}

/// Read one speech interval at a time. In particular, never hold a two-hour
/// recording in memory or pass saved audio through the live host router.
pub(crate) fn label_saved_track(
    model: Arc<LocalSpeakerModel>,
    path: &Path,
    lines: &mut [StoredSegment],
    previous: &[StoredSegment],
    cancel: &ow_engine::CancellationToken,
    progress: &mut impl FnMut(String),
) -> MeetingResult<()> {
    use crate::capture::pcm16_le_to_f32;
    let channel = AudioChannel::Others;
    let total = lines
        .iter()
        .filter(|s| s.channel == channel.wire_name())
        .count();
    if total == 0 {
        return Ok(());
    }
    let mut wav = SessionWav::open(path)?;
    let origin = crate::asr::offline::origin(path, channel);
    let (rate, len) = (wav.rate, wav.samples);
    let sample = |t: f64| (((t - origin) * f64::from(rate)).round_ties_even() as usize).min(len);
    let diarizer = OnlineDiarizer::new(model);
    let available = diarizer.is_available();
    let mut identified = false;
    // Only human corrections seed the model. Reuse the same one-to-one
    // mapping as the final write so a split line never creates two pins.
    if available && previous.iter().any(|s| s.speaker_pinned) {
        for (oi, ni) in crate::state::redecode::align(previous, lines).pairs {
            let old = &previous[oi];
            if old.speaker_pinned
                && old.channel == channel.wire_name()
                && let Some(pid) = &old.speaker_participant_id
            {
                diarizer.pin(&lines[ni].id, pid);
            }
        }
    }
    for (i, seg) in lines
        .iter_mut()
        .filter(|s| s.channel == channel.wire_name())
        .enumerate()
    {
        cancel.check()?;
        let start = sample(seg.start_s);
        let end = sample(seg.end_s);
        if end <= start {
            continue;
        }
        if !available || diarizer.degraded.load(Ordering::Acquire) {
            continue;
        }
        if i % 10 == 0 {
            progress(format!("Identifying speakers locally ({}/{total})…", i + 1));
        }
        let audio = pcm16_le_to_f32(&wav.read(start..end)?);
        identified |= diarizer
            .assign(&seg.id, seg.start_s, seg.end_s, &audio, wav.rate)
            .is_some();
    }
    cancel.check()?;
    if identified {
        label_lines(&diarizer, lines);
    }
    Ok(())
}

// ============================================================================
// Explicit desktop-only OpenAI speaker pass (`a25-openai-speakers-desktop-only`)
// ============================================================================

mod cloud;

/// One speaker turn returned by the optional desktop OpenAI speaker pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudSpeakerTurn {
    pub speaker: String,
    pub start_s: f64,
    pub end_s: f64,
}

/// Injectable uploader for the explicit desktop-only OpenAI speaker pass.
///
/// Receives ONLY the path to the system-audio track (`session_loopback.wav`) — never the
/// microphone recording, transcript, or participant names.
#[async_trait]
pub trait OpenAiSpeakerUploader: Send + Sync {
    async fn identify_speakers(
        &self,
        system_audio_path: &Path,
    ) -> Result<Vec<CloudSpeakerTurn>, String>;

    /// Clip spans are relative to this one file. No names or transcript text
    /// are passed to the uploader. Simpler adapters can ignore references.
    async fn identify_with_references(
        &self,
        system_audio_path: &Path,
        _ranges: &[(f64, f64)],
    ) -> Result<Vec<CloudSpeakerTurn>, String> {
        self.identify_speakers(system_audio_path).await
    }
}

/// Outcome of an explicit desktop-only OpenAI speaker pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenAiSpeakerPassOutcome {
    pub updated_segments: usize,
    pub uploaded_path: PathBuf,
    pub message: String,
}

/// Request fresh per-meeting desktop confirmation and obtain an ephemeral
/// [`OpenAiSpeakerPassGrant`]. Never persists consent across meetings.
pub async fn confirm_desktop_openai_speaker_pass(
    gate: &dyn MeetingConsentGate,
    meeting_id: &str,
    meeting_title: &str,
    system_audio_path: &Path,
) -> MeetingResult<OpenAiSpeakerPassGrant> {
    if !crate::playback::is_system_track(system_audio_path) {
        return Err(MeetingError::Validation(
            "No system audio recording is available for speaker identification.".to_owned(),
        ));
    }
    let duration_s = SessionWav::open(system_audio_path)
        .map(|wav| wav.samples as u64 / u64::from(wav.rate))
        .unwrap_or(0);
    let req = SpeakerPassConsentRequest::new(meeting_id, meeting_title, duration_s);
    match gate.request_openai_speaker_pass_consent(&req).await {
        ConsentDecision::Approved => Ok(OpenAiSpeakerPassGrant {
            meeting_id: meeting_id.to_owned(),
            confirmed_desktop_action: true,
        }),
        ConsentDecision::Declined { reason } => Err(MeetingError::ConsentDeclined(reason)),
    }
}

/// Run the optional OpenAI speaker pass strictly for a single desktop-confirmed meeting.
///
/// Enforces `a04-meeting-speaker-pass-desktop-only` and `a25-openai-speakers-desktop-only`:
/// - Requires a valid [`OpenAiSpeakerPassGrant`] matching `meeting_id`.
/// - Sends ONLY `system_audio_path` (verifies it is not the microphone recording).
/// - On uploader error, always returns [`OPENAI_SPEAKER_FAILURE_MSG`] instead of raw provider text.
pub async fn run_explicit_openai_speaker_pass(
    grant: &OpenAiSpeakerPassGrant,
    store: &MeetingStateStore,
    system_audio_path: &Path,
    uploader: &dyn OpenAiSpeakerUploader,
) -> MeetingResult<OpenAiSpeakerPassOutcome> {
    let state = store.snapshot();
    if !grant.confirmed_desktop_action || grant.meeting_id != state.meeting_id {
        return Err(MeetingError::ConsentDeclined(
            "OpenAI speaker identification requires explicit desktop confirmation for this meeting."
                .to_owned(),
        ));
    }
    if !crate::playback::is_system_track(system_audio_path) {
        return Err(MeetingError::Validation(
            "OpenAI speaker identification may only upload the system-audio track.".to_owned(),
        ));
    }

    let origin = crate::asr::offline::origin(system_audio_path, AudioChannel::Others);
    let known = {
        let lines = store.segments();
        if !lines
            .iter()
            .any(|s| s.channel == AudioChannel::Others.wire_name())
        {
            return Err(MeetingError::Diarize(
                "No system-audio transcript segments to label.".into(),
            ));
        }
        cloud::references(&state.participants, &lines, origin)
    };
    let ranges = known.iter().map(|(_, range)| *range).collect::<Vec<_>>();
    let turns = uploader
        .identify_with_references(system_audio_path, &ranges)
        .await
        .map_err(|_| MeetingError::Diarize(OPENAI_SPEAKER_FAILURE_MSG.to_owned()))?;

    // Refresh the local assignments after a potentially long upload. A
    // manually pinned or reset line must keep its current speaker.
    let (ops, updated) = cloud::assignments(
        &store.snapshot().participants,
        &store.segments(),
        origin,
        &turns,
        &known,
    );
    if !ops.is_empty() {
        let results = store.apply(ActorType::System, Some("openai_speakers"), &ops);
        if results.iter().any(|result| !result.ok) {
            return Err(MeetingError::Diarize(
                "Could not save the speaker labels. Reopen the meeting and try again.".into(),
            ));
        }
    }

    crate::finalization::EndRun::record_retry(
        store,
        crate::finalization::FinalizationStepKey::SpeakerId,
        "done",
        format!("Updated {updated} speaker label(s)"),
    );
    Ok(OpenAiSpeakerPassOutcome {
        updated_segments: updated,
        uploaded_path: system_audio_path.to_path_buf(),
        message: format!("Updated {updated} speaker label(s)"),
    })
}

/// Default OpenAI speaker diarization model (`a25-openai-speakers-desktop-only`).
pub const DEFAULT_OPENAI_DIARIZE_MODEL: &str = "gpt-4o-transcribe-diarize";
/// Default OpenAI API base URL.
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";

/// Slice mono PCM samples for a segment `[seg_start_s, seg_end_s]` from a buffer starting at
/// `origin_s` at `sample_rate`, rounding sample bounds with IEEE 754 round-to-even
/// (`meeting.diarize.assign.py`).
#[must_use]
pub fn slice_audio_for_segment(
    samples: &[f32],
    sample_rate: u32,
    origin_s: f64,
    seg_start_s: f64,
    seg_end_s: f64,
) -> &[f32] {
    if samples.is_empty() || sample_rate == 0 || !seg_start_s.is_finite() || !seg_end_s.is_finite()
    {
        return &[];
    }
    let rate = f64::from(sample_rate);
    let raw_start = ((seg_start_s - origin_s) * rate).round_ties_even();
    let raw_end = ((seg_end_s - origin_s) * rate).round_ties_even();
    let max_len = samples.len() as isize;
    let start_idx = (raw_start as isize).clamp(0, max_len) as usize;
    let end_idx = (raw_end as isize).clamp(0, max_len) as usize;
    if end_idx <= start_idx {
        return &[];
    }
    &samples[start_idx..end_idx]
}

/// Parse an OpenAI `/v1/audio/transcriptions` `diarized_json` payload into [`CloudSpeakerTurn`]s.
#[must_use]
pub fn parse_openai_diarized_response(payload: &Value) -> Vec<CloudSpeakerTurn> {
    let list = payload
        .get("segments")
        .or_else(|| payload.get("turns"))
        .and_then(Value::as_array);
    let Some(items) = list else {
        return Vec::new();
    };
    let mut turns = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(speaker) = obj
            .get("speaker")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(start_s) = obj
            .get("start")
            .or_else(|| obj.get("start_s"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
        else {
            continue;
        };
        let Some(end_s) = obj
            .get("end")
            .or_else(|| obj.get("end_s"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v > start_s)
        else {
            continue;
        };
        turns.push(CloudSpeakerTurn {
            speaker: speaker.to_owned(),
            start_s,
            end_s,
        });
    }
    turns
}

fn build_multipart_audio_body(
    boundary: &str,
    model: &str,
    filename: &str,
    mime: &str,
    audio_bytes: &[u8],
    clips: &[(String, String)],
) -> Vec<u8> {
    let references: usize = clips.iter().map(|(_, uri)| uri.len() + 512).sum();
    let mut body = Vec::with_capacity(audio_bytes.len() + references + 1024);
    let fields = [
        ("model", model),
        ("response_format", "diarized_json"),
        ("chunking_strategy", "auto"),
    ];
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    }
    for (alias, clip) in clips {
        for (field, value) in [
            ("known_speaker_names[]", alias),
            ("known_speaker_references[]", clip),
        ] {
            body.extend_from_slice(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{field}\"\r\n\r\n")
                    .as_bytes(),
            );
            body.extend_from_slice(value.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
    }
    let safe_filename: String = filename
        .chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n'))
        .collect();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{safe_filename}\"\r\n\
             Content-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(audio_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// Production [`OpenAiSpeakerUploader`] uploading system audio via `reqwest::blocking::Client`
/// as `multipart/form-data` to `/v1/audio/transcriptions` with `diarized_json` parameters.
#[derive(Debug, Clone)]
pub struct ReqwestOpenAiSpeakerUploader {
    api_key: String,
    base_url: String,
    model: String,
    timeout: std::time::Duration,
}

impl ReqwestOpenAiSpeakerUploader {
    #[must_use]
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            base_url: DEFAULT_OPENAI_BASE_URL.to_owned(),
            model: DEFAULT_OPENAI_DIARIZE_MODEL.to_owned(),
            timeout: std::time::Duration::from_secs(120),
        }
    }

    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn endpoint_url(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/audio/transcriptions") {
            base.to_owned()
        } else if base.ends_with("/v1") {
            format!("{base}/audio/transcriptions")
        } else {
            format!("{base}/v1/audio/transcriptions")
        }
    }
}

#[async_trait]
impl OpenAiSpeakerUploader for ReqwestOpenAiSpeakerUploader {
    async fn identify_speakers(
        &self,
        system_audio_path: &Path,
    ) -> Result<Vec<CloudSpeakerTurn>, String> {
        self.identify_with_references(system_audio_path, &[]).await
    }

    async fn identify_with_references(
        &self,
        system_audio_path: &Path,
        ranges: &[(f64, f64)],
    ) -> Result<Vec<CloudSpeakerTurn>, String> {
        if self.api_key.trim().is_empty() {
            return Err("OpenAI API key is missing.".to_owned());
        }
        let path = system_audio_path.to_path_buf();
        let ranges = ranges.to_vec();
        let url = self.endpoint_url();
        let api_key = self.api_key.clone();
        let model = self.model.clone();
        let timeout = self.timeout;

        tokio::task::spawn_blocking(move || {
            if !crate::playback::is_system_track(&path) {
                return Err("Expected a system audio track.".into());
            }
            let mut wav = SessionWav::open(&path).map_err(|e| e.to_string())?;
            let client = reqwest::blocking::Client::builder()
                .timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| format!("Could not construct HTTP client: {e}"))?;
            cloud::decode(&mut wav, &ranges, cloud::WINDOW_BYTES, |audio, clips| {
                let boundary = format!(
                    "----OpenWhisperSpeakerBoundary{}",
                    uuid::Uuid::new_v4().simple()
                );
                let body = build_multipart_audio_body(
                    &boundary,
                    &model,
                    "session_loopback.wav",
                    "audio/wav",
                    audio,
                    clips,
                );
                let resp = client
                    .post(&url)
                    .bearer_auth(&api_key)
                    .header(
                        "Content-Type",
                        format!("multipart/form-data; boundary={boundary}"),
                    )
                    .body(body)
                    .send()
                    .map_err(|e| format!("OpenAI speaker upload transport error: {e}"))?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let json_val: Value = resp
                    .json()
                    .map_err(|e| format!("Invalid OpenAI speaker response JSON: {e}"))?;
                Ok(parse_openai_diarized_response(&json_val))
            })
        })
        .await
        .map_err(|e| format!("Speaker upload task failed: {e}"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;

    use crate::capture::write_wav_pcm16;
    use crate::state::MeetingState;

    #[tokio::test]
    async fn reqwest_openai_speaker_uploader_multipart_loopback_and_error_sanitization() {
        let captured = Arc::new(Mutex::new((String::new(), String::new(), Vec::<u8>::new())));
        let captured_clone = Arc::clone(&captured);

        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(move |headers: HeaderMap, body: Bytes| {
                let cap = Arc::clone(&captured_clone);
                async move {
                    let auth = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    let ct = headers
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned();
                    if auth == "Bearer fail-key" {
                        return (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "RAW_SECRET_BODY_LEAK_SHOULD_NOT_SURFACE",
                        )
                            .into_response();
                    }
                    *cap.lock().unwrap() = (auth, ct, body.to_vec());
                    axum::Json(json!({
                        "text": "Hello from speaker A and B",
                        "segments": [
                            { "speaker": "Speaker A", "start": 0.0, "end": 2.0, "text": "Hello" },
                            { "speaker": "Speaker B", "start": 2.0, "end": 4.5, "text": "Hi there" }
                        ]
                    }))
                    .into_response()
                }
            }),
        );

        use axum::response::IntoResponse;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let tmp = tempfile::tempdir().expect("tempdir");
        let wav_path = tmp.path().join("session_loopback.wav");
        let samples = vec![0.1f32; 4 * 16_000];
        write_wav_pcm16(&wav_path, &samples, TARGET_SAMPLE_RATE).expect("write wav");

        let uploader = ReqwestOpenAiSpeakerUploader::new("sk-test-123")
            .with_base_url(format!("http://{addr}"));
        let turns = uploader
            .identify_with_references(&wav_path, &[(0.25, 3.5)])
            .await
            .expect("identify speakers");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].speaker, "Speaker A");
        assert_eq!(turns[1].speaker, "Speaker B");

        let (auth, ct, body) = captured.lock().unwrap().clone();
        assert_eq!(auth, "Bearer sk-test-123");
        assert!(ct.starts_with("multipart/form-data; boundary="));
        let body_lossy = String::from_utf8_lossy(&body);
        assert!(body_lossy.contains("gpt-4o-transcribe-diarize"));
        assert!(body_lossy.contains("diarized_json"));
        assert!(body_lossy.contains("chunking_strategy"));
        assert!(body_lossy.contains("known_speaker_names[]"));
        assert!(body_lossy.contains("known_speaker_references[]"));
        assert!(body_lossy.contains("voice_1"));
        assert!(body_lossy.contains("data:audio/wav;base64,UklGR"));
        assert!(body_lossy.contains("session_loopback.wav"));
        assert!(body.windows(4).any(|w| w == b"RIFF"));

        // Verify error sanitization via run_explicit_openai_speaker_pass
        let store = MeetingStateStore::new(MeetingState::new("m_oai", "Demo"), None);
        let grant = OpenAiSpeakerPassGrant {
            meeting_id: "m_oai".to_owned(),
            confirmed_desktop_action: true,
        };
        let failing =
            ReqwestOpenAiSpeakerUploader::new("fail-key").with_base_url(format!("http://{addr}"));
        let err = run_explicit_openai_speaker_pass(&grant, &store, &wav_path, &failing)
            .await
            .expect_err("skip uploads without loopback text");
        assert!(err.to_string().contains("No system-audio transcript"));
        store
            .append_segments(vec![StoredSegment {
                id: "sg_1".into(),
                seq: 1,
                start_s: 0.,
                end_s: 4.,
                channel: "loopback".into(),
                text: "Private recording".into(),
                speaker_participant_id: None,
                speaker_label: None,
                speaker_pinned: false,
                speaker_source: "channel".into(),
            }])
            .unwrap();
        let err = run_explicit_openai_speaker_pass(&grant, &store, &wav_path, &failing)
            .await
            .expect_err("must fail cleanly");
        assert_eq!(
            err.to_string(),
            format!("diarization error: {OPENAI_SPEAKER_FAILURE_MSG}")
        );
        assert!(!err.to_string().contains("RAW_SECRET_BODY"));

        server_task.abort();
    }
}
