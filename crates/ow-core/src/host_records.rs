//! The host owns the files. The desktop indexes only committed records.
//! Neither a client-supplied path nor a claimed owner is a storage key.
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub enum HostedKind {
    Dictation,
    Meeting,
}

impl HostedKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::Meeting => "meeting",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostedKey {
    pub kind: HostedKind,
    pub owner: String,
    pub record: String,
}

#[derive(Debug)]
pub struct HostedFile {
    pub key: HostedKey,
    pub manifest: PathBuf,
}

#[derive(Debug)]
pub enum HostIndexChange {
    /// After launch or restore. Missing records no longer belong in the index.
    Snapshot(Vec<HostedFile>),
    Stored(HostedFile),
    Removed(HostedKey),
}

/// Shared by the record wire protocol and conversion of staged Python backups.
pub fn is_ordinary_segment(part: &str) -> bool {
    if part.is_empty() || part.len() > 120 {
        return false;
    }
    let bytes = part.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() || bytes[bytes.len() - 1] == b'.' {
        return false;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return false;
    }
    let stem = part.split('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(stem.as_str(), "con" | "prn" | "aux" | "nul") {
        return false;
    }
    if stem.len() == 4
        && (stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.as_bytes()[3].is_ascii_digit()
    {
        return false;
    }
    true
}

pub fn valid_record_id(id: &str) -> bool {
    id.len() <= 64 && !id.contains('.') && is_ordinary_segment(id)
}
