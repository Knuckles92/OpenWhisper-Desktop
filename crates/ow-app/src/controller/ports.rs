//! Injectable clipboard, keyboard and event ports.

use super::*;

/// Receives UI-facing events from [`AppController`].
pub trait EventEmitter: Send + Sync {
    fn emit(&self, event_name: &str, payload: Value);
    fn tray_meeting_starting(&self, _starting: bool) {}
    fn insert_into_scratchpad(&self, _text: &str) -> bool {
        false
    }
    fn walkthrough_click(&self, _id: &str, _point: ow_walkthrough::snap::Point) -> bool {
        false
    }
    fn finish_drawing(&self, _id: &str) {}
    fn finish_open_snap(&self, _id: &str) -> bool {
        false
    }
}

/// No-op emitter used in headless tests.
#[derive(Debug, Default)]
pub struct NoopEventEmitter;

impl EventEmitter for NoopEventEmitter {
    fn emit(&self, _event_name: &str, _payload: Value) {}
}

/// Recording emitter useful in unit and integration tests.
#[derive(Debug, Default)]
pub struct RecordingEventEmitter {
    events: Mutex<Vec<(String, Value)>>,
}

impl RecordingEventEmitter {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn events(&self) -> Vec<(String, Value)> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl EventEmitter for RecordingEventEmitter {
    fn emit(&self, event_name: &str, payload: Value) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((event_name.to_owned(), payload));
    }
}

#[derive(Clone)]
pub struct DynClipboard(pub Arc<dyn ClipboardPort>);

impl ClipboardPort for DynClipboard {
    fn read_text(&self) -> ow_platform::PlatformResult<Option<String>> {
        self.0.read_text()
    }

    fn write_files(&self, files: &[PathBuf], text: &str) -> ow_platform::PlatformResult<()> {
        self.0.write_files(files, text)
    }

    fn write_image_file(
        &self,
        path: &std::path::Path,
        png: &[u8],
    ) -> ow_platform::PlatformResult<()> {
        self.0.write_image_file(path, png)
    }

    fn write_rich_text(
        &self,
        text: &str,
        html: Option<&str>,
        marker: Option<&[u8]>,
    ) -> ow_platform::PlatformResult<()> {
        self.0.write_rich_text(text, html, marker)
    }

    fn snapshot(&self) -> ow_platform::PlatformResult<ClipboardSnapshot> {
        self.0.snapshot()
    }

    fn restore_snapshot(&self, snapshot: &ClipboardSnapshot) -> ow_platform::PlatformResult<()> {
        self.0.restore_snapshot(snapshot)
    }

    fn read_marker(&self) -> ow_platform::PlatformResult<Option<Vec<u8>>> {
        self.0.read_marker()
    }

    fn sequence_number(&self) -> Option<u64> {
        self.0.sequence_number()
    }
}

#[derive(Clone)]
pub struct DynSyntheticKeys(pub Arc<dyn SyntheticKeysPort>);

impl SyntheticKeysPort for DynSyntheticKeys {
    fn send_paste(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_paste()
    }

    fn send_copy(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_copy()
    }

    fn send_ctrl_shift_v(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_ctrl_shift_v()
    }

    fn send_shift_insert(&self) -> ow_platform::PlatformResult<()> {
        self.0.send_shift_insert()
    }

    fn type_text(&self, text: &str) -> ow_platform::PlatformResult<()> {
        self.0.type_text(text)
    }

    fn modifiers_held(&self) -> bool {
        self.0.modifiers_held()
    }
}
