//! Timeline shared by local, hosted and downloaded meeting recordings.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct MeetingChunk {
    pub id: i64,
    pub name: String,
    pub start_s: f64,
    pub duration_s: f64,
}

impl MeetingChunk {
    pub fn valid(&self) -> bool {
        crate::host_records::is_ordinary_segment(&self.name)
            && self.name.to_ascii_lowercase().ends_with(".wav")
            && !self.name.eq_ignore_ascii_case("playback.wav")
            && self.start_s >= 0.0
            && self.duration_s > 0.0
            && (self.start_s + self.duration_s) * 16_000.0 <= ((u32::MAX - 44) / 2) as f64
    }
}

/// Only an explicit mix or a complete channel may stand in for a recording.
/// A chunk list is relative to a caller-validated audio folder.
#[derive(Debug)]
pub enum MeetingAudio {
    Track(PathBuf),
    Chunks {
        dir: PathBuf,
        /// Only a local meeting may own a cache. Its mix belongs beside
        /// the spool manifest, outside the directory searched for lost chunks.
        cache_dir: Option<PathBuf>,
        parts: Vec<MeetingChunk>,
    },
}

impl MeetingAudio {
    pub fn folder(&self) -> Option<&Path> {
        match self {
            Self::Track(path) => path.parent(),
            Self::Chunks { dir, cache_dir, .. } => Some(cache_dir.as_deref().unwrap_or(dir)),
        }
    }
}

/// The shell wires the meeting renderer into the remote transfer service.
pub type MixMeeting = fn(&Path, &[MeetingChunk], &Path) -> Result<(), String>;
