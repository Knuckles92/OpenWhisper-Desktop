//! Byte-exact WHATWG Server-Sent Events (SSE) parser.
//!
//! Mirrors `fv_llm::SseParser`: handles UTF-8 BOM stripping across split feeds,
//! CR / LF / CRLF line endings split at arbitrary byte boundaries, `: comment` lines
//! (such as OpenRouter's `: OPENROUTER PROCESSING`), multi-line `data:` fields, `id`,
//! `retry`, and flushing an unterminated trailing event on `finish()`.

/// One dispatched Server-Sent Event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: String,
    pub retry_ms: Option<i32>,
}

/// Incremental WHATWG SSE parser.
#[derive(Debug, Default)]
pub struct SseParser {
    started: bool,
    after_cr: bool,
    pending: Vec<u8>,
    event: String,
    data: String,
    last_id: String,
    retry: Option<i32>,
}

const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];

impl SseParser {
    /// Create a fresh SSE parser.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed an arbitrary byte chunk into the parser, invoking `on_event` for each complete event.
    pub fn feed<F>(&mut self, mut bytes: &[u8], mut on_event: F)
    where
        F: FnMut(SseEvent),
    {
        if !self.started {
            let mut taken = 0;
            while taken < bytes.len()
                && self.pending.len() < UTF8_BOM.len()
                && bytes[taken] == UTF8_BOM[self.pending.len()]
            {
                self.pending.push(bytes[taken]);
                taken += 1;
            }
            bytes = &bytes[taken..];
            if self.pending.len() == UTF8_BOM.len() {
                self.pending.clear();
                self.started = true;
            } else if !bytes.is_empty() {
                self.started = true;
            } else {
                return;
            }
        }

        while !bytes.is_empty() {
            if self.after_cr {
                self.after_cr = false;
                if bytes[0] == b'\n' {
                    bytes = &bytes[1..];
                    continue;
                }
            }

            if let Some(pos) = bytes.iter().position(|&b| b == b'\r' || b == b'\n') {
                self.pending.extend_from_slice(&bytes[..pos]);
                self.after_cr = bytes[pos] == b'\r';
                bytes = &bytes[pos + 1..];
                let line_bytes = std::mem::take(&mut self.pending);
                let line = String::from_utf8_lossy(&line_bytes);
                self.process_line(&line, &mut on_event);
            } else {
                self.pending.extend_from_slice(bytes);
                return;
            }
        }
    }

    /// Flush any pending line/event at end-of-stream and reset the parser state.
    pub fn finish<F>(&mut self, mut on_event: F)
    where
        F: FnMut(SseEvent),
    {
        if !self.pending.is_empty() {
            let line_bytes = std::mem::take(&mut self.pending);
            let line = String::from_utf8_lossy(&line_bytes);
            self.process_line(&line, &mut on_event);
        }
        self.dispatch(&mut on_event);
        *self = Self::new();
    }

    fn process_line<F>(&mut self, text: &str, on_event: &mut F)
    where
        F: FnMut(SseEvent),
    {
        if text.is_empty() {
            self.dispatch(on_event);
            return;
        }
        if text.starts_with(':') {
            // Comment line (e.g. `: OPENROUTER PROCESSING` or `: ping`).
            return;
        }
        let (field, value) = match text.find(':') {
            Some(colon) => {
                let f = &text[..colon];
                let mut v = &text[colon + 1..];
                if let Some(stripped) = v.strip_prefix(' ') {
                    v = stripped;
                }
                (f, v)
            }
            None => (text, ""),
        };
        match field {
            "event" => {
                self.event.clear();
                self.event.push_str(value);
            }
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" => {
                if !value.contains('\0') {
                    self.last_id.clear();
                    self.last_id.push_str(value);
                }
            }
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {
                let parsed = value
                    .parse::<i64>()
                    .map(|n| n.min(i64::from(i32::MAX)) as i32)
                    .unwrap_or(i32::MAX);
                self.retry = Some(parsed);
            }
            _ => {}
        }
    }

    fn dispatch<F>(&mut self, on_event: &mut F)
    where
        F: FnMut(SseEvent),
    {
        if self.data.is_empty() {
            self.event.clear();
            return;
        }
        // Remove the single trailing '\n' appended by `data:`.
        self.data.pop();
        let event_name = if self.event.is_empty() {
            "message".to_owned()
        } else {
            std::mem::take(&mut self.event)
        };
        let data = std::mem::take(&mut self.data);
        let retry_ms = self.retry.take();
        on_event(SseEvent {
            event: event_name,
            data,
            id: self.last_id.clone(),
            retry_ms,
        });
    }
}
