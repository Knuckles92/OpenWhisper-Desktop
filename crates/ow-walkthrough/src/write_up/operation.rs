//! A write-up has its own cancellation boundary, independent of recording and dictation.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct WalkthroughWriting {
    pub id: String,
    pub operation: String,
    pub automatic: bool,
    pub stopping: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<SectionProgress>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "bindings", derive(specta::Type))]
pub struct SectionProgress {
    pub index: usize,
    pub total: usize,
    pub cleaning: bool,
}

#[derive(Debug)]
pub struct WriteUpOperation {
    state: WalkthroughWriting,
    finishing: bool,
}

impl WriteUpOperation {
    pub fn new(id: String, operation: String, automatic: bool) -> Self {
        Self {
            state: WalkthroughWriting {
                id,
                operation,
                automatic,
                stopping: false,
                section: None,
            },
            finishing: false,
        }
    }

    pub fn state(&self) -> &WalkthroughWriting {
        &self.state
    }

    pub fn section(&mut self, index: usize, total: usize, cleaning: bool) -> bool {
        if self.state.stopping || self.finishing {
            return false;
        }
        self.state.section = Some(SectionProgress {
            index,
            total,
            cleaning,
        });
        true
    }

    /// Only the operation displayed by the caller can be stopped. A second
    /// request for the same operation is harmless.
    pub fn stop(&mut self, id: &str, operation: &str) -> bool {
        if self.finishing || self.state.id != id || self.state.operation != operation {
            return false;
        }
        self.state.stopping = true;
        true
    }

    /// Call under the same lock as stop, immediately before publishing a version
    /// or completing a failure. Once publishing begins a late stop cannot win.
    pub fn finish(&mut self) -> bool {
        self.finishing = true;
        !self.state.stopping
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_retry_cannot_cancel_a_different_write_up() {
        let mut job = WriteUpOperation::new("guide".into(), "new".into(), false);
        assert!(!job.stop("guide", "old"));
        assert!(!job.stop("other", "new"));
        assert!(!job.state().stopping);
        assert!(job.finish());
        assert!(!job.stop("guide", "new"));
        assert!(job.finish());
    }

    #[test]
    fn accepted_cancellation_always_prevents_publication() {
        let mut job = WriteUpOperation::new("guide".into(), "one".into(), true);
        assert!(job.stop("guide", "one"));
        assert!(job.stop("guide", "one"));
        assert!(job.state().stopping);
        assert!(!job.finish());
        assert!(!job.finish());
    }
}
