//! Shared on-disk and paired recording format. No filesystem paths reach the UI.
use serde::{Deserialize, Serialize};

pub const MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_SECONDS: u64 = 999_999_999;
pub const HEADER_BYTES: usize = 24;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct MeetingScreenshot {
    pub id: String,
    pub seconds: u64,
}

impl MeetingScreenshot {
    pub fn parse(name: &str) -> Option<Self> {
        let (time, id) = name
            .strip_prefix("snap-")?
            .strip_suffix(".png")?
            .split_once('-')?;
        if time.len() != 9
            || !time.bytes().all(|b| b.is_ascii_digit())
            || id.len() != 32
            || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return None;
        }
        Some(Self {
            id: id.to_owned(),
            seconds: time.parse().ok()?,
        })
    }

    pub fn from_member(member: &str) -> Option<Self> {
        Self::parse(member.strip_prefix("audio/")?)
    }
}

/// Cheap screening for file-backed transfers. The viewer also decodes the
/// complete frame before passing the bytes to a webview or clipboard.
pub fn valid_header(bytes: &[u8; HEADER_BYTES], len: u64) -> bool {
    if !(45..=MAX_BYTES).contains(&len) || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return false;
    }
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    (1..=16_384).contains(&width)
        && (1..=16_384).contains(&height)
        && u64::from(width) * u64::from(height) <= 36_000_000
}
