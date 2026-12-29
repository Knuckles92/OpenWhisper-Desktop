//! Crash-resilient recording journal and startup recovery of interrupted sessions.
//!
//! Writes chunked PCM segment files + an fsync'd `session.json` manifest under a
//! per-session recovery directory protected by an OS exclusive file lock (`active.lock`),
//! matching `services/audio/recording_journal.py` and `docs/port/differences.md`
//! (`a13-rule-dictation-no-journal`).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::dsp::{TARGET_SAMPLE_RATE_HZ, pcm_i16_to_le_bytes};
use crate::error::{AudioError, AudioResult};
use crate::wav::{WavOrigination, append_origination_to_file, probe_wav_header};

/// Default bounded writer queue depth (blocks), matching `recording_journal.py`.
pub const DEFAULT_QUEUE_BLOCKS: usize = 512;

/// Default maximum byte size per PCM segment before rolling to the next segment (1 MiB).
pub const DEFAULT_SEGMENT_MAX_BYTES: usize = 1024 * 1024;

/// Default periodic durability fsync interval.
pub const DEFAULT_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);

/// Default deadline for final drain + fsync on stop.
pub const DEFAULT_FINISH_TIMEOUT: Duration = Duration::from_secs(10);

const COPY_CHUNK_BYTES: usize = 1024 * 1024;
const MIN_RECOVERY_RATE: u32 = 8_000;
const MAX_RECOVERY_RATE: u32 = 384_000;

const LOCK_FILENAME: &str = "active.lock";
const MANIFEST_FILENAME: &str = "session.json";
const DISCARDED_FILENAME: &str = "discarded";
const LEGACY_PCM_FILENAME: &str = "audio.pcm";

/// Audio PCM format stored inside a recording journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_width: u16,
}

impl Default for JournalFormat {
    fn default() -> Self {
        Self {
            sample_rate: TARGET_SAMPLE_RATE_HZ,
            channels: 1,
            sample_width: 2,
        }
    }
}

impl JournalFormat {
    /// Bytes per multi-channel sample frame.
    #[must_use]
    pub fn frame_bytes(self) -> usize {
        usize::from(self.channels) * usize::from(self.sample_width)
    }

    /// Validate format bounds matching OpenWhisper's recovery safety rules (A05-52).
    pub fn validate(self) -> AudioResult<()> {
        let valid_rate = (MIN_RECOVERY_RATE..=MAX_RECOVERY_RATE).contains(&self.sample_rate);
        let valid_ch = matches!(self.channels, 1 | 2);
        let valid_width = matches!(self.sample_width, 1..=4);
        if !valid_rate || !valid_ch || !valid_width {
            return Err(AudioError::InvalidFormat(format!(
                "Invalid recovery audio format: rate={}, channels={}, sample_width={}",
                self.sample_rate, self.channels, self.sample_width
            )));
        }
        Ok(())
    }
}

/// Configuration for creating a [`RecordingJournal`].
#[derive(Debug, Clone)]
pub struct JournalConfig {
    /// Root directory under which per-session folders (`<uuid>/`) are created.
    pub recovery_root: PathBuf,
    pub format: JournalFormat,
    pub queue_blocks: usize,
    pub segment_max_bytes: usize,
    pub checkpoint_interval: Duration,
    pub finish_timeout: Duration,
}

impl JournalConfig {
    /// Construct a default journal config rooted at [`recovery_directory`] for `output_file`.
    #[must_use]
    pub fn for_output_file(output_file: &Path) -> Self {
        Self {
            recovery_root: recovery_directory(output_file),
            format: JournalFormat::default(),
            queue_blocks: DEFAULT_QUEUE_BLOCKS,
            segment_max_bytes: DEFAULT_SEGMENT_MAX_BYTES,
            checkpoint_interval: DEFAULT_CHECKPOINT_INTERVAL,
            finish_timeout: DEFAULT_FINISH_TIMEOUT,
        }
    }
}

/// Compute the hidden sibling recovery directory for a target recording WAV path
/// (`<parent>/.<stem>-recovery`), matching `recording_journal.recovery_directory`.
#[must_use]
pub fn recovery_directory(output_file: &Path) -> PathBuf {
    let parent = output_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = output_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("recorded_audio");
    parent.join(format!(".{stem}-recovery"))
}

/// Manifest serialized to `session.json` inside each journal directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalManifest {
    pub version: u32,
    pub rate: u32,
    pub channels: u16,
    pub sample_width: u16,
    pub created: String,
    #[serde(default)]
    pub segments: Vec<String>,
}

/// Summary of a recovered recording returned by [`recover_incomplete_sessions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveredSession {
    pub journal_id: String,
    pub wav_path: PathBuf,
    pub format: JournalFormat,
    pub num_frames: u64,
}

/// OS-level exclusive non-blocking file lease; automatically released by the OS on crash.
struct SessionLease {
    file: File,
}

impl SessionLease {
    fn acquire(lock_path: &Path) -> Result<Self, LeaseError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(LeaseError::Io)?;

        // Ensure at least 1 byte exists for consistent locking across platforms.
        if file.metadata().map_err(LeaseError::Io)?.len() == 0 {
            file.write_all(b"0").map_err(LeaseError::Io)?;
            file.flush().map_err(LeaseError::Io)?;
        }

        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(LeaseError::Locked),
            Err(TryLockError::Error(err)) => Err(LeaseError::Io(err)),
        }
    }

    fn release(self) {
        let _ = self.file.unlock();
        drop(self.file);
    }
}

#[derive(Debug)]
enum LeaseError {
    Locked,
    Io(std::io::Error),
}

enum WriterCommand {
    Write(Vec<u8>),
    Finish,
    Discard,
}

/// Callback invoked when the asynchronous journal writer encounters a storage failure.
pub type JournalErrorCallback = Arc<dyn Fn(String) + Send + Sync>;

struct JournalShared {
    written_bytes: AtomicU64,
    dropped_frames: AtomicU64,
    stopped: AtomicBool,
    discarded: AtomicBool,
    error: Mutex<Option<String>>,
    done_lock: Mutex<bool>,
    done_cv: Condvar,
    segments: Mutex<Vec<PathBuf>>,
    on_error: Mutex<Option<JournalErrorCallback>>,
}

impl JournalShared {
    fn set_error(&self, message: String) {
        let mut guard = self.error.lock().expect("error mutex poisoned");
        if guard.is_none() {
            *guard = Some(message);
        }
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn error(&self) -> Option<String> {
        self.error.lock().expect("error mutex poisoned").clone()
    }

    fn mark_done(&self) {
        let mut done = self.done_lock.lock().expect("done mutex poisoned");
        *done = true;
        self.done_cv.notify_all();
    }

    fn wait_done(&self, timeout: Duration) -> bool {
        let guard = self.done_lock.lock().expect("done mutex poisoned");
        if *guard {
            return true;
        }
        let (guard, _) = self
            .done_cv
            .wait_timeout_while(guard, timeout, |done| !*done)
            .expect("done condvar poisoned");
        *guard
    }
}

/// Bounded asynchronous PCM recording journal backed by chunked segment files.
pub struct RecordingJournal {
    id: String,
    directory: PathBuf,
    format: JournalFormat,
    finish_timeout: Duration,
    shared: Arc<JournalShared>,
    tx: Option<mpsc::SyncSender<WriterCommand>>,
    writer: Option<JoinHandle<()>>,
    lease: Option<SessionLease>,
    released: bool,
}

impl RecordingJournal {
    /// Start a new crash-resilient journal session.
    pub fn start(
        config: JournalConfig,
        on_error: Option<JournalErrorCallback>,
    ) -> AudioResult<Self> {
        config.format.validate()?;
        fs::create_dir_all(&config.recovery_root)?;

        let id = uuid::Uuid::new_v4().simple().to_string();
        let directory = config.recovery_root.join(&id);
        fs::create_dir(&directory)?;

        let lease = match SessionLease::acquire(&directory.join(LOCK_FILENAME)) {
            Ok(lease) => lease,
            Err(LeaseError::Locked) => {
                let _ = remove_session_dir(&directory);
                return Err(AudioError::Journal(
                    "Recording journal lock unexpectedly busy".to_owned(),
                ));
            }
            Err(LeaseError::Io(err)) => {
                let _ = remove_session_dir(&directory);
                return Err(AudioError::Io(err));
            }
        };

        let first_segment_name = segment_filename(0);
        let first_segment_path = directory.join(&first_segment_name);

        let manifest = JournalManifest {
            version: 1,
            rate: config.format.sample_rate,
            channels: config.format.channels,
            sample_width: config.format.sample_width,
            created: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            segments: vec![first_segment_name],
        };

        let init_result = (|| -> AudioResult<File> {
            write_manifest_atomic(&directory, &manifest)?;
            let seg_file = OpenOptions::new()
                .create_new(true)
                .read(true)
                .write(true)
                .open(&first_segment_path)?;
            Ok(seg_file)
        })();

        let first_file = match init_result {
            Ok(file) => file,
            Err(err) => {
                lease.release();
                let _ = remove_session_dir(&directory);
                return Err(err);
            }
        };

        let shared = Arc::new(JournalShared {
            written_bytes: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            discarded: AtomicBool::new(false),
            error: Mutex::new(None),
            done_lock: Mutex::new(false),
            done_cv: Condvar::new(),
            segments: Mutex::new(vec![first_segment_path]),
            on_error: Mutex::new(on_error),
        });

        let queue_cap = config.queue_blocks.max(1);
        let (tx, rx) = mpsc::sync_channel::<WriterCommand>(queue_cap);

        let writer_shared = Arc::clone(&shared);
        let writer_dir = directory.clone();
        let seg_max = config.segment_max_bytes.max(config.format.frame_bytes());
        let checkpoint_interval = config.checkpoint_interval;
        let frame_bytes = config.format.frame_bytes();

        let writer = thread::Builder::new()
            .name("ow-journal-writer".to_owned())
            .spawn(move || {
                writer_loop(
                    rx,
                    writer_shared,
                    writer_dir,
                    manifest,
                    first_file,
                    seg_max,
                    frame_bytes,
                    checkpoint_interval,
                );
            })
            .map_err(|e| AudioError::Journal(format!("failed to spawn journal writer: {e}")))?;

        Ok(Self {
            id,
            directory,
            format: config.format,
            finish_timeout: config.finish_timeout,
            shared,
            tx: Some(tx),
            writer: Some(writer),
            lease: Some(lease),
            released: false,
        })
    }

    /// Unique 32-character hex session identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// On-disk session directory path.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Audio format recorded in this journal.
    #[must_use]
    pub fn format(&self) -> JournalFormat {
        self.format
    }

    /// Total PCM bytes durably written to disk so far.
    #[must_use]
    pub fn written_bytes(&self) -> u64 {
        self.shared.written_bytes.load(Ordering::Acquire)
    }

    /// Number of audio frames dropped due to queue backpressure.
    #[must_use]
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped_frames.load(Ordering::Acquire)
    }

    /// Last writer error, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.shared.error()
    }

    /// Non-blocking enqueue of raw PCM bytes from the audio capture pipeline.
    pub fn append_pcm_bytes(&self, payload: Vec<u8>) -> bool {
        if payload.is_empty() {
            return true;
        }
        if self.shared.stopped.load(Ordering::Acquire) || self.shared.error().is_some() {
            return false;
        }
        let Some(tx) = self.tx.as_ref() else {
            return false;
        };
        let frames = (payload.len() / self.format.frame_bytes().max(1)) as u64;
        match tx.try_send(WriterCommand::Write(payload)) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                self.shared
                    .dropped_frames
                    .fetch_add(frames, Ordering::AcqRel);
                self.shared
                    .set_error("Recording storage cannot keep up; recording stopped.".to_owned());
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    }

    /// Non-blocking enqueue of `i16` PCM samples.
    pub fn append_i16(&self, samples: &[i16]) -> bool {
        self.append_pcm_bytes(pcm_i16_to_le_bytes(samples))
    }

    /// Incrementally read committed PCM bytes starting at `byte_offset` across segments
    /// (A05-20), returning `Ok(None)` if `byte_offset` exceeds committed bytes.
    pub fn read_from(&self, byte_offset: u64) -> AudioResult<Option<Vec<u8>>> {
        let committed = self.written_bytes();
        if byte_offset > committed {
            return Ok(None);
        }
        if byte_offset == committed {
            return Ok(Some(Vec::new()));
        }
        let segments = self
            .shared
            .segments
            .lock()
            .expect("segments mutex poisoned")
            .clone();
        let bytes = read_segments_slice(&segments, byte_offset, committed - byte_offset)?;
        Ok(Some(bytes))
    }

    /// Drain and fsync all queued blocks up to `timeout`.
    pub fn finish(&mut self, timeout: Option<Duration>) -> bool {
        self.shared.stopped.store(true, Ordering::SeqCst);
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(WriterCommand::Finish);
            drop(tx);
        }
        let deadline = timeout.unwrap_or(self.finish_timeout);
        let finished = self.shared.wait_done(deadline);
        if finished && let Some(handle) = self.writer.take() {
            let _ = handle.join();
        }
        finished
    }

    /// Drain the journal and atomically write all recorded PCM (+ optional trailing silence)
    /// into a WAV file stamped with OpenWhisper origination metadata.
    pub fn export_wav(
        &mut self,
        dest: &Path,
        trailing_silence_ms: u32,
        origination: Option<&WavOrigination>,
    ) -> AudioResult<u64> {
        if !self.finish(None) {
            return Err(AudioError::Timeout(
                "Recording storage did not finish; audio kept for recovery.".to_owned(),
            ));
        }
        if let Some(err) = self.last_error() {
            return Err(AudioError::Journal(err));
        }
        let frame_bytes = self.format.frame_bytes() as u64;
        let total_bytes = (self.written_bytes() / frame_bytes) * frame_bytes;
        if total_bytes == 0 {
            return Err(AudioError::Journal("No audio data to save".to_owned()));
        }
        let segments = self
            .shared
            .segments
            .lock()
            .expect("segments mutex poisoned")
            .clone();
        write_segments_to_wav_atomic(
            &segments,
            total_bytes,
            self.format,
            dest,
            trailing_silence_ms,
            origination,
        )?;
        Ok(total_bytes / frame_bytes)
    }

    /// Explicitly discard this journal session and delete its directory from disk.
    ///
    /// Writes a durable `discarded` marker before draining so even a crash mid-cancel
    /// prevents startup recovery from resurrecting discarded audio (e.g. canceled
    /// recordings and cleanup-rule dictations per `differences.md` `a13-rule-dictation-no-journal`).
    pub fn discard(mut self) -> AudioResult<()> {
        self.discard_in_place()
    }

    pub(crate) fn discard_in_place(&mut self) -> AudioResult<()> {
        if self.released {
            return Ok(());
        }
        self.shared.discarded.store(true, Ordering::SeqCst);
        self.shared.stopped.store(true, Ordering::SeqCst);

        // Persist the cancellation marker immediately so crash recovery honors it.
        if let Ok(marker) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.directory.join(DISCARDED_FILENAME))
        {
            let _ = marker.sync_all();
        }

        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(WriterCommand::Discard);
            drop(tx);
        }

        if !self.shared.wait_done(self.finish_timeout) {
            // Keep the lease alive while the background writer still owns a file handle.
            return Err(AudioError::Timeout(
                "Recording journal did not finish discarding in time".to_owned(),
            ));
        }
        if let Some(handle) = self.writer.take() {
            let _ = handle.join();
        }
        if let Some(lease) = self.lease.take() {
            lease.release();
        }
        self.released = true;
        remove_session_dir(&self.directory)?;
        Ok(())
    }

    /// Flush, close file handles, and release the session lock while preserving
    /// non-empty recorded PCM on disk for recovery on next launch.
    pub fn close_preserve(mut self) -> AudioResult<PathBuf> {
        let dir = self.directory.clone();
        self.close_preserve_in_place()?;
        Ok(dir)
    }

    pub(crate) fn close_preserve_in_place(&mut self) -> AudioResult<()> {
        if self.released {
            return Ok(());
        }
        if !self.finish(None) {
            return Err(AudioError::Timeout(
                "Recording storage did not finish; audio kept for recovery.".to_owned(),
            ));
        }
        let empty = self.written_bytes() == 0;
        if let Some(lease) = self.lease.take() {
            lease.release();
        }
        self.released = true;
        if empty {
            let _ = remove_session_dir(&self.directory);
        }
        Ok(())
    }
}

impl Drop for RecordingJournal {
    fn drop(&mut self) {
        if self.released {
            return;
        }
        if self.shared.discarded.load(Ordering::Acquire) {
            let _ = self.discard_in_place();
        } else {
            let _ = self.close_preserve_in_place();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn writer_loop(
    rx: mpsc::Receiver<WriterCommand>,
    shared: Arc<JournalShared>,
    directory: PathBuf,
    mut manifest: JournalManifest,
    mut active_file: File,
    segment_max_bytes: usize,
    frame_bytes: usize,
    checkpoint_interval: Duration,
) {
    let mut current_seg_index: usize = 0;
    let mut current_seg_bytes: usize = 0;
    let mut last_checkpoint = Instant::now();

    let run_result: AudioResult<()> = (|| {
        while !shared.discarded.load(Ordering::Acquire) {
            let cmd = match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if shared.stopped.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };

            match cmd {
                WriterCommand::Write(payload) => {
                    if shared.discarded.load(Ordering::Acquire) {
                        break;
                    }
                    let mut slice = payload.as_slice();
                    while !slice.is_empty() {
                        if current_seg_bytes >= segment_max_bytes {
                            active_file.sync_all()?;
                            current_seg_index += 1;
                            let next_name = segment_filename(current_seg_index);
                            let next_path = directory.join(&next_name);
                            active_file = OpenOptions::new()
                                .create_new(true)
                                .read(true)
                                .write(true)
                                .open(&next_path)?;
                            manifest.segments.push(next_name);
                            write_manifest_atomic(&directory, &manifest)?;
                            shared
                                .segments
                                .lock()
                                .expect("segments mutex poisoned")
                                .push(next_path);
                            current_seg_bytes = 0;
                            last_checkpoint = Instant::now();
                        }

                        // Keep segment cuts aligned to whole PCM frames when splitting large writes.
                        let room = segment_max_bytes - current_seg_bytes;
                        let aligned_room = if room >= frame_bytes {
                            (room / frame_bytes) * frame_bytes
                        } else {
                            frame_bytes.max(1)
                        };
                        let take = slice.len().min(aligned_room);
                        active_file.write_all(&slice[..take])?;
                        current_seg_bytes += take;
                        shared
                            .written_bytes
                            .fetch_add(take as u64, Ordering::Release);
                        slice = &slice[take..];
                    }

                    if last_checkpoint.elapsed() >= checkpoint_interval {
                        active_file.sync_all()?;
                        last_checkpoint = Instant::now();
                    }
                }
                WriterCommand::Finish => {
                    // Drain any blocks queued before Finish.
                    while let Ok(pending) = rx.try_recv() {
                        if let WriterCommand::Write(payload) = pending {
                            if shared.discarded.load(Ordering::Acquire) {
                                break;
                            }
                            active_file.write_all(&payload)?;
                            current_seg_bytes += payload.len();
                            shared
                                .written_bytes
                                .fetch_add(payload.len() as u64, Ordering::Release);
                        } else if matches!(pending, WriterCommand::Discard) {
                            shared.discarded.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                    break;
                }
                WriterCommand::Discard => {
                    shared.discarded.store(true, Ordering::SeqCst);
                    break;
                }
            }
        }

        if !shared.discarded.load(Ordering::Acquire) {
            active_file.sync_all()?;
        }
        Ok(())
    })();

    // Ensure the active segment file handle is closed before signalling done.
    drop(active_file);

    if let Err(err) = run_result
        && !shared.discarded.load(Ordering::Acquire)
    {
        let message = format!("Recording could not be saved: {err}");
        tracing::warn!("{message}");
        shared.set_error(message);
    }

    if !shared.discarded.load(Ordering::Acquire)
        && let Some(err_msg) = shared.error()
        && let Some(cb) = shared
            .on_error
            .lock()
            .expect("on_error mutex poisoned")
            .clone()
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(err_msg)));
    }

    shared.mark_done();
}

// ---------------------------------------------------------------------------
// Startup recovery of interrupted sessions
// ---------------------------------------------------------------------------

/// Recover all abandoned, non-discarded recording sessions under `recovery_root`,
/// writing ordinary WAV files into `output_dir` and cleaning up recovered journals.
///
/// Active sessions (held by an OS lock) are skipped untouched. Corrupt or invalid
/// sessions are left on disk so no surviving audio is ever destroyed.
pub fn recover_incomplete_sessions(
    recovery_root: &Path,
    output_dir: &Path,
) -> AudioResult<Vec<RecoveredSession>> {
    recover_sessions_filtered(recovery_root, output_dir, None)
}

/// Recover sessions for a given `output_file` (deriving [`recovery_directory`]) into
/// `recordings_folder`, optionally targeting a single 32-hex `journal_id`.
pub fn recover_recordings(
    output_file: &Path,
    recordings_folder: &Path,
    journal_id: Option<&str>,
) -> AudioResult<Vec<RecoveredSession>> {
    let root = recovery_directory(output_file);
    recover_sessions_filtered(&root, recordings_folder, journal_id)
}

fn recover_sessions_filtered(
    recovery_root: &Path,
    output_dir: &Path,
    journal_id: Option<&str>,
) -> AudioResult<Vec<RecoveredSession>> {
    let Ok(root_meta) = fs::symlink_metadata(recovery_root) else {
        return Ok(Vec::new());
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Ok(Vec::new());
    }

    let dirs: Vec<PathBuf> = if let Some(id) = journal_id {
        if !is_valid_journal_id(id) {
            return Err(AudioError::Journal(
                "Invalid recording journal ID".to_owned(),
            ));
        }
        vec![recovery_root.join(id)]
    } else {
        let mut entries = Vec::new();
        for entry in fs::read_dir(recovery_root)? {
            let entry = entry?;
            entries.push(entry.path());
        }
        entries.sort();
        entries
    };

    let mut recovered = Vec::new();
    for dir in dirs {
        let Ok(meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        recover_one_session(&dir, output_dir, &mut recovered);
    }

    Ok(recovered)
}

fn recover_one_session(directory: &Path, output_dir: &Path, recovered: &mut Vec<RecoveredSession>) {
    let lock_path = directory.join(LOCK_FILENAME);
    let lease = match SessionLease::acquire(&lock_path) {
        Ok(lease) => lease,
        Err(LeaseError::Locked) => return, // Active session in this or another process.
        Err(LeaseError::Io(err)) => {
            tracing::warn!("Could not lock journal {}: {err}", directory.display());
            return;
        }
    };

    // Discard marker always wins.
    if directory.join(DISCARDED_FILENAME).exists() {
        lease.release();
        let _ = remove_session_dir(directory);
        return;
    }

    let manifest_path = directory.join(MANIFEST_FILENAME);
    if !manifest_path.exists() {
        let has_pcm = !discover_pcm_segments(directory, &[]).is_empty();
        lease.release();
        if !has_pcm {
            let _ = remove_session_dir(directory);
        }
        return;
    }

    let recover_res = (|| -> AudioResult<Option<RecoveredSession>> {
        let raw_manifest = fs::read_to_string(&manifest_path)?;
        let manifest: JournalManifest = serde_json::from_str(&raw_manifest)?;
        let format = JournalFormat {
            sample_rate: manifest.rate,
            channels: manifest.channels,
            sample_width: manifest.sample_width,
        };
        format.validate()?;

        let segments = discover_pcm_segments(directory, &manifest.segments);
        let mut raw_bytes = 0_u64;
        for seg in &segments {
            raw_bytes += fs::metadata(seg)?.len();
        }
        let frame_bytes = format.frame_bytes() as u64;
        let usable_bytes = (raw_bytes / frame_bytes) * frame_bytes;
        if usable_bytes == 0 {
            return Ok(None);
        }

        let journal_id = directory
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_owned();
        let target = recovered_wav_path(&manifest, output_dir, &journal_id)?;
        let expected_frames = usable_bytes / frame_bytes;

        if !recovered_wav_complete(&target, expected_frames, format) {
            let orig = origination_from_created(&manifest.created);
            write_segments_to_wav_atomic(
                &segments,
                usable_bytes,
                format,
                &target,
                0,
                orig.as_ref(),
            )?;
        }

        Ok(Some(RecoveredSession {
            journal_id,
            wav_path: target,
            format,
            num_frames: expected_frames,
        }))
    })();

    match recover_res {
        Ok(maybe_session) => {
            if let Some(session) = maybe_session {
                recovered.push(session);
            }
            lease.release();
            if let Err(err) = remove_session_dir(directory) {
                tracing::debug!("Could not remove recovered journal dir: {err}");
            }
        }
        Err(err) => {
            tracing::warn!(
                "Could not recover interrupted dictation in {}: {err}",
                directory.display()
            );
            lease.release();
        }
    }
}

// ---------------------------------------------------------------------------
// Internal file helpers
// ---------------------------------------------------------------------------

fn segment_filename(index: usize) -> String {
    format!("segment_{index:06}.pcm")
}

fn is_valid_journal_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn write_manifest_atomic(directory: &Path, manifest: &JournalManifest) -> AudioResult<()> {
    let dest = directory.join(MANIFEST_FILENAME);
    let tmp = directory.join(format!("{MANIFEST_FILENAME}.tmp"));
    let data = serde_json::to_vec_pretty(manifest)?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &dest)?;
    Ok(())
}

fn discover_pcm_segments(directory: &Path, manifest_segments: &[String]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for name in manifest_segments {
        let p = directory.join(name);
        if p.is_file() && !found.contains(&p) {
            found.push(p);
        }
    }
    // Also scan for any segment_*.pcm written right before a crash or legacy audio.pcm.
    if let Ok(entries) = fs::read_dir(directory) {
        let mut extras: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                        name == LEGACY_PCM_FILENAME
                            || (name.starts_with("segment_") && name.ends_with(".pcm"))
                    })
            })
            .collect();
        extras.sort();
        for p in extras {
            if !found.contains(&p) {
                found.push(p);
            }
        }
    }
    found
}

fn read_segments_slice(
    segments: &[PathBuf],
    mut offset: u64,
    mut remaining: u64,
) -> AudioResult<Vec<u8>> {
    let mut out = Vec::with_capacity(remaining as usize);
    for seg in segments {
        if remaining == 0 {
            break;
        }
        let meta = fs::metadata(seg)?;
        let len = meta.len();
        if offset >= len {
            offset -= len;
            continue;
        }
        let mut file = File::open(seg)?;
        file.seek(SeekFrom::Start(offset))?;
        let to_read = (len - offset).min(remaining) as usize;
        let start_len = out.len();
        out.resize(start_len + to_read, 0);
        file.read_exact(&mut out[start_len..])?;
        remaining -= to_read as u64;
        offset = 0;
    }
    Ok(out)
}

fn write_segments_to_wav_atomic(
    segments: &[PathBuf],
    usable_bytes: u64,
    format: JournalFormat,
    dest: &Path,
    trailing_silence_ms: u32,
    origination: Option<&WavOrigination>,
) -> AudioResult<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;

    let temp_path = dest.with_extension("wav.tmp");

    let write_res = (|| -> AudioResult<()> {
        let spec = hound::WavSpec {
            channels: format.channels,
            sample_rate: format.sample_rate,
            bits_per_sample: format.sample_width * 8,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&temp_path, spec)
            .map_err(|e| AudioError::Wav(e.to_string()))?;

        let mut remaining = usable_bytes;
        let mut buf = vec![0_u8; COPY_CHUNK_BYTES];

        for seg in segments {
            if remaining == 0 {
                break;
            }
            let mut src = File::open(seg)?;
            while remaining > 0 {
                let want = (remaining as usize).min(buf.len());
                let read = src.read(&mut buf[..want])?;
                if read == 0 {
                    break;
                }
                write_raw_pcm_to_hound(&mut writer, &buf[..read], format.sample_width)?;
                remaining -= read as u64;
            }
        }

        if remaining != 0 {
            return Err(AudioError::Journal("Incomplete recovery audio".to_owned()));
        }

        if trailing_silence_ms > 0 {
            let pad_frames =
                (u64::from(format.sample_rate) * u64::from(trailing_silence_ms)) / 1000;
            let pad_samples = (pad_frames as usize) * usize::from(format.channels);
            for _ in 0..pad_samples {
                write_zero_sample(&mut writer, format.sample_width)?;
            }
        }

        writer
            .finalize()
            .map_err(|e| AudioError::Wav(e.to_string()))?;

        let default_orig = WavOrigination::now();
        let orig = origination.unwrap_or(&default_orig);
        let mut f = OpenOptions::new().read(true).write(true).open(&temp_path)?;
        if let Err(err) = append_origination_to_file(&mut f, orig) {
            tracing::warn!("Failed to stamp WAV origination metadata: {err}");
        }
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_path, dest) {
        let _ = fs::remove_file(&temp_path);
        return Err(AudioError::Io(err));
    }

    Ok(())
}

fn write_raw_pcm_to_hound(
    writer: &mut hound::WavWriter<std::io::BufWriter<File>>,
    bytes: &[u8],
    sample_width: u16,
) -> AudioResult<()> {
    match sample_width {
        1 => {
            for &b in bytes {
                // Convert unsigned 8-bit WAV byte to signed i8 for hound.
                writer
                    .write_sample((i16::from(b) - 128) as i8)
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
            }
        }
        2 => {
            for &chunk in bytes.as_chunks::<2>().0 {
                let sample = i16::from_le_bytes(chunk);
                writer
                    .write_sample(sample)
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
            }
        }
        3 => {
            for &chunk in bytes.as_chunks::<3>().0 {
                let mut val =
                    i32::from(chunk[0]) | (i32::from(chunk[1]) << 8) | (i32::from(chunk[2]) << 16);
                if (val & 0x0080_0000) != 0 {
                    val |= !0x00FF_FFFF;
                }
                writer
                    .write_sample(val)
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
            }
        }
        4 => {
            for &chunk in bytes.as_chunks::<4>().0 {
                let sample = i32::from_le_bytes(chunk);
                writer
                    .write_sample(sample)
                    .map_err(|e| AudioError::Wav(e.to_string()))?;
            }
        }
        w => {
            return Err(AudioError::InvalidFormat(format!(
                "unsupported journal sample width: {w}"
            )));
        }
    }
    Ok(())
}

fn write_zero_sample(
    writer: &mut hound::WavWriter<std::io::BufWriter<File>>,
    sample_width: u16,
) -> AudioResult<()> {
    match sample_width {
        1 => writer
            .write_sample(0_i8)
            .map_err(|e| AudioError::Wav(e.to_string())),
        2 => writer
            .write_sample(0_i16)
            .map_err(|e| AudioError::Wav(e.to_string())),
        3 | 4 => writer
            .write_sample(0_i32)
            .map_err(|e| AudioError::Wav(e.to_string())),
        w => Err(AudioError::InvalidFormat(format!(
            "unsupported journal sample width: {w}"
        ))),
    }
}

/// Parse and strictly validate `session.json` text into a [`JournalFormat`]
/// (`services/recording_journal.py::_session_format`, A05-52).
///
/// Rejects malformed JSON, non-object roots, missing fields, booleans/strings for numeric fields,
/// and out-of-range values (`rate` outside `8000..=384000`, `channels` not in `{1, 2}`,
/// `sample_width` outside `1..=4`).
pub fn parse_session_format(text: &str) -> AudioResult<JournalFormat> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|e| AudioError::InvalidFormat(e.to_string()))?;
    let obj = val
        .as_object()
        .ok_or_else(|| AudioError::InvalidFormat("Invalid recovery audio format".to_owned()))?;

    let req_u64 = |key: &str| -> AudioResult<u64> {
        let Some(v) = obj.get(key) else {
            return Err(AudioError::InvalidFormat(
                "Invalid recovery audio format".to_owned(),
            ));
        };
        if v.is_boolean() {
            return Err(AudioError::InvalidFormat(
                "Invalid recovery audio format".to_owned(),
            ));
        }
        v.as_u64()
            .ok_or_else(|| AudioError::InvalidFormat("Invalid recovery audio format".to_owned()))
    };

    let rate = u32::try_from(req_u64("rate")?)
        .map_err(|_| AudioError::InvalidFormat("Invalid recovery audio format".to_owned()))?;
    let channels = u16::try_from(req_u64("channels")?)
        .map_err(|_| AudioError::InvalidFormat("Invalid recovery audio format".to_owned()))?;
    let sample_width = u16::try_from(req_u64("sample_width")?)
        .map_err(|_| AudioError::InvalidFormat("Invalid recovery audio format".to_owned()))?;

    let fmt = JournalFormat {
        sample_rate: rate,
        channels,
        sample_width,
    };
    fmt.validate()?;
    Ok(fmt)
}

/// Build the recovered WAV file name (`recording_<YYYYmmdd_HHMMSS>-recovered-<session_id>.wav`)
/// from an ISO-8601 `created` timestamp (`services/recording_journal.py::_recovered_wav_path`).
pub fn recovered_wav_filename(created: &str, session_id: &str) -> AudioResult<String> {
    let dt = parse_created_timestamp(created).ok_or_else(|| {
        AudioError::InvalidFormat(format!("Invalid recovery session timestamp: {created}"))
    })?;
    let stamp = dt.format("%Y%m%d_%H%M%S");
    Ok(format!("recording_{stamp}-recovered-{session_id}.wav"))
}

fn recovered_wav_path(
    manifest: &JournalManifest,
    output_dir: &Path,
    journal_id: &str,
) -> AudioResult<PathBuf> {
    fs::create_dir_all(output_dir)?;
    let filename = recovered_wav_filename(&manifest.created, journal_id).unwrap_or_else(|_| {
        let stamp = Local::now().format("%Y%m%d_%H%M%S");
        format!("recording_{stamp}-recovered-{journal_id}.wav")
    });
    Ok(output_dir.join(filename))
}

fn parse_created_timestamp(created: &str) -> Option<NaiveDateTime> {
    let trimmed = created.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.naive_local());
    }
    if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f"))
    {
        return Some(dt);
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0);
    }
    None
}

fn origination_from_created(created: &str) -> Option<WavOrigination> {
    let dt = parse_created_timestamp(created)?;
    Some(WavOrigination::with_date_time(
        dt.format("%Y-%m-%d").to_string(),
        dt.format("%H:%M:%S").to_string(),
    ))
}

fn recovered_wav_complete(path: &Path, expected_frames: u64, format: JournalFormat) -> bool {
    let Ok(info) = probe_wav_header(path) else {
        return false;
    };
    info.sample_rate == format.sample_rate
        && info.channels == format.channels
        && info.bits_per_sample == format.sample_width * 8
        && info.num_frames == expected_frames
}

/// Remove only known journal files and the empty session directory (never recursive delete).
fn remove_session_dir(directory: &Path) -> AudioResult<()> {
    if !directory.exists() {
        return Ok(());
    }
    for fixed in [
        LEGACY_PCM_FILENAME,
        MANIFEST_FILENAME,
        "session.json.tmp",
        LOCK_FILENAME,
        DISCARDED_FILENAME,
    ] {
        let p = directory.join(fixed);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }
    if let Ok(entries) = fs::read_dir(directory) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str())
                && name.starts_with("segment_")
                && name.ends_with(".pcm")
            {
                let _ = fs::remove_file(&p);
            }
        }
    }
    if let Err(err) = fs::remove_dir(directory)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(AudioError::Io(err));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav::{read_info_isft, read_wav_i16};

    #[test]
    fn journal_writes_chunked_segments_reads_incrementally_and_recovers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_file = tmp.path().join("recorded_audio.wav");
        let recordings_dir = tmp.path().join("recordings");

        let mut cfg = JournalConfig::for_output_file(&output_file);
        cfg.segment_max_bytes = 64; // Force multiple segment files!
        let journal = RecordingJournal::start(cfg, None).expect("start journal");
        let session_dir = journal.directory().to_path_buf();
        let journal_id = journal.id().to_owned();

        let samples: Vec<i16> = (0..120).map(|i| (i * 100) as i16).collect();
        for chunk in samples.chunks(20) {
            assert!(journal.append_i16(chunk));
        }

        // Wait until writer has committed bytes by closing in preserved (crash-simulated) mode.
        let preserved = journal.close_preserve().expect("close_preserve");
        assert_eq!(preserved, session_dir);
        assert!(session_dir.join("segment_000000.pcm").exists());
        assert!(session_dir.join("segment_000001.pcm").exists());

        // Recover abandoned session into recordings_dir.
        let recovered =
            recover_recordings(&output_file, &recordings_dir, None).expect("recover recordings");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].journal_id, journal_id);
        assert_eq!(recovered[0].num_frames, 120);
        assert!(
            !session_dir.exists(),
            "recovered session dir must be cleaned"
        );

        let wav = read_wav_i16(&recovered[0].wav_path).expect("read recovered wav");
        assert_eq!(wav.sample_rate, 16_000);
        assert_eq!(wav.channels, 1);
        assert_eq!(wav.samples, samples);
        assert_eq!(
            read_info_isft(&recovered[0].wav_path).unwrap(),
            Some("OpenWhisper".to_owned())
        );
    }

    #[test]
    fn journal_discard_removes_directory_and_prevents_recovery() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_file = tmp.path().join("recorded_audio.wav");
        let recordings_dir = tmp.path().join("recordings");

        let cfg = JournalConfig::for_output_file(&output_file);
        let journal = RecordingJournal::start(cfg, None).expect("start journal");
        let session_dir = journal.directory().to_path_buf();

        assert!(journal.append_i16(&[1234_i16; 320]));
        journal.discard().expect("discard");
        assert!(
            !session_dir.exists(),
            "discarded rule dictation journal must leave no folder behind"
        );

        let recovered = recover_recordings(&output_file, &recordings_dir, None).expect("recover");
        assert!(recovered.is_empty());
    }

    #[test]
    fn recovery_skips_active_locked_session_and_supports_incremental_reads() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let output_file = tmp.path().join("recorded_audio.wav");
        let recordings_dir = tmp.path().join("recordings");

        let cfg = JournalConfig::for_output_file(&output_file);
        let mut journal = RecordingJournal::start(cfg, None).expect("start journal");
        let payload: Vec<i16> = (0..200).collect();
        assert!(journal.append_i16(&payload));

        // While journal is open & locked, recovery must skip it.
        let recovered_live =
            recover_recordings(&output_file, &recordings_dir, None).expect("recover live");
        assert!(recovered_live.is_empty());

        // Drain and verify incremental read_from works across committed bytes.
        assert!(journal.finish(None));
        let raw = journal
            .read_from(0)
            .expect("read_from")
            .expect("within bounds");
        assert_eq!(raw.len(), 400);
        assert!(journal.read_from(10_000).expect("oob").is_none());

        // Export directly to WAV with trailing silence.
        let exported = tmp.path().join("final.wav");
        let frames = journal.export_wav(&exported, 50, None).expect("export wav");
        assert_eq!(frames, 200);
        let wav = read_wav_i16(&exported).expect("read exported");
        // 200 speech samples + 50 ms of 16 kHz silence (800 samples) = 1000 samples.
        assert_eq!(wav.samples.len(), 1_000);
        assert_eq!(&wav.samples[..200], payload.as_slice());
        assert!(wav.samples[200..].iter().all(|&s| s == 0));

        journal.discard().expect("acknowledge & discard");
    }

    #[test]
    fn recovery_leaves_invalid_format_sessions_intact_and_handles_legacy_audio_pcm() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let recovery_root = tmp.path().join(".recorded_audio-recovery");
        let recordings_dir = tmp.path().join("recordings");

        // 1. Invalid format session must not be deleted.
        let bad_dir = recovery_root.join("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
        fs::create_dir_all(&bad_dir).unwrap();
        fs::write(
            bad_dir.join("session.json"),
            r#"{"version":1,"rate":999999,"channels":1,"sample_width":2,"created":"2026-12-14T08:00:00"}"#,
        )
        .unwrap();
        fs::write(bad_dir.join("audio.pcm"), [1_u8, 2, 3, 4]).unwrap();

        // 2. Legacy upstream single-file audio.pcm session must recover cleanly.
        let legacy_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let legacy_dir = recovery_root.join(legacy_id);
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("session.json"),
            r#"{"version":1,"rate":16000,"channels":1,"sample_width":2,"created":"2026-12-14T08:05:00"}"#,
        )
        .unwrap();
        let legacy_samples = vec![500_i16, -500, 1000, -1000];
        fs::write(
            legacy_dir.join("audio.pcm"),
            pcm_i16_to_le_bytes(&legacy_samples),
        )
        .unwrap();

        let recovered =
            recover_incomplete_sessions(&recovery_root, &recordings_dir).expect("recover");
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].journal_id, legacy_id);
        assert!(bad_dir.exists(), "corrupt session must remain on disk");
        assert!(!legacy_dir.exists(), "recovered legacy session cleaned up");
        assert_eq!(
            read_wav_i16(&recovered[0].wav_path).unwrap().samples,
            legacy_samples
        );
    }
}
