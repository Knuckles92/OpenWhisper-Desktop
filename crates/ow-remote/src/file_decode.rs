//! Paired host media RPCs. Files belong to a paired device, never to a client-supplied path.
//! The desktop supplies the media decoder to keep audio backends out of the wire crate.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ow_engine::backend::{RecognitionSupport, SpeechBackend, TranscribeOptions};
use ow_engine::{CancellationSource, CancellationToken};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::wire::{
    RECORD_CHUNK_BYTES, SAMPLE_RATE, encode_audio, header_phrases, hex_encode_lower,
};
use crate::{RemoteError, client::RemoteConnection};

const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_SESSIONS: usize = 4;
const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
const PAGE_SIZE: u64 = 3;
const EXTENSIONS: &[&str] = &[
    "wav", "mp3", "m4a", "mp4", "ogg", "opus", "flac", "aac", "wma", "webm", "mkv", "mov", "m4v",
    "amr", "aiff", "aif", "caf", "mp2", "m4b",
];

pub type WindowSink<'a> = dyn FnMut(f64, &[f32]) -> Result<(), String> + 'a;

pub trait MediaDecoder: Send + Sync {
    fn probe(&self, path: &Path) -> Result<(f64, u32, u16), String>;
    fn decode(
        &self,
        path: &Path,
        cancel: &CancellationToken,
        window: &mut WindowSink<'_>,
    ) -> Result<f64, String>;
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Windows,
    Transcribe,
    Probe,
}

struct Upload {
    file: tempfile::NamedTempFile,
    size: u64,
    expected: String,
    received: u64,
    hash: Sha256,
    mode: Mode,
    language: Option<String>,
    phrases: Vec<String>,
    pages: Option<DecodedWindows>,
}

struct Session {
    owner: String,
    updated: Instant,
    cancel: CancellationSource,
    upload: Arc<Mutex<Upload>>,
}

/// PCM is spooled to an anonymous file. The reply holds at most three windows.
struct DecodedWindows {
    pcm: File,
    index: Vec<(f64, u64, usize)>,
    bytes: u64,
}

impl DecodedWindows {
    fn push(&mut self, offset: f64, samples: &[f32]) -> Result<(), String> {
        let pcm = encode_audio(samples);
        if self.bytes + pcm.len() as u64 > 2 * 1024 * 1024 * 1024 {
            return Err("Decoded recording is too large.".into());
        }
        self.pcm
            .write_all(&pcm)
            .map_err(|_| "Unable to stage audio.")?;
        self.index.push((offset, self.bytes, pcm.len()));
        self.bytes += pcm.len() as u64;
        Ok(())
    }

    fn page(&mut self, header: &Value) -> Result<Value, String> {
        let start = match header.get("window_offset") {
            None => 0,
            Some(v) => v.as_u64().ok_or("Invalid window offset.")?,
        };
        if start > self.index.len() as u64 {
            return Err("Invalid window offset.".into());
        }
        let count = header["max_windows"]
            .as_i64()
            .unwrap_or(PAGE_SIZE as i64)
            .clamp(1, PAGE_SIZE as i64);
        let end = (start as usize + count as usize).min(self.index.len());
        let mut windows = Vec::new();
        for &(offset, pos, len) in &self.index[start as usize..end] {
            let mut pcm = vec![0u8; len];
            self.pcm
                .seek(SeekFrom::Start(pos))
                .and_then(|_| self.pcm.read_exact(&mut pcm))
                .map_err(|_| "Unable to read staged audio.")?;
            windows.push(json!({"offset_s":offset,"pcm_b64":STANDARD.encode(pcm)}));
        }
        Ok(
            json!({"sample_rate":SAMPLE_RATE,"total_windows":self.index.len(),"windows":windows,
            "next_index":end, "eof":end==self.index.len()}),
        )
    }
}

pub struct FileDecodeService {
    decoder: Arc<dyn MediaDecoder>,
    sessions: Mutex<HashMap<String, Session>>,
}

fn extension(name: &str) -> Result<String, String> {
    if name.chars().count() > 200
        || name.contains(['/', '\\', ':'])
        || name.contains("..")
        || name.chars().any(char::is_control)
    {
        return Err("Invalid media filename.".into());
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !EXTENSIONS.contains(&ext.as_str()) {
        return Err("Unsupported media file type.".into());
    }
    Ok(format!(".{ext}"))
}

impl FileDecodeService {
    pub fn new(decoder: Arc<dyn MediaDecoder>) -> Self {
        Self {
            decoder,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    fn begin(&self, owner: &str, header: &Value) -> Result<Value, String> {
        let ext = extension(header["filename"].as_str().unwrap_or_default())?;
        let size = header["size"]
            .as_u64()
            .filter(|s| (1..=MAX_FILE_BYTES).contains(s))
            .ok_or("Invalid media file size.")?;
        let expected = header["sha256"]
            .as_str()
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            })
            .ok_or("Invalid file SHA-256.")?;
        let mode = match header
            .get("mode")
            .map(|v| v.as_str().unwrap_or_default())
            .unwrap_or("windows")
        {
            "probe" => Mode::Probe,
            "transcribe" => Mode::Transcribe,
            "windows" => Mode::Windows,
            _ => return Err("Invalid file decode mode.".into()),
        };
        if !header["language"].is_null() && !header["language"].is_string() {
            return Err("Invalid language.".into());
        }
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if sessions.len() >= 16
            || sessions.values().filter(|s| s.owner == owner).count() >= MAX_SESSIONS
        {
            return Err("Too many active file uploads.".into());
        }
        let id = Uuid::new_v4().simple().to_string();
        let file = tempfile::Builder::new()
            .prefix("ow-media-")
            .suffix(&ext)
            .tempfile()
            .map_err(|_| "Cannot stage this recording on the host.")?;
        let upload = Upload {
            file,
            size,
            expected: expected.to_owned(),
            mode,
            received: 0,
            hash: Sha256::new(),
            language: header["language"].as_str().map(str::to_owned),
            phrases: header_phrases(header),
            pages: None,
        };
        sessions.insert(
            id.clone(),
            Session {
                owner: owner.into(),
                updated: Instant::now(),
                cancel: CancellationSource::new(),
                upload: Arc::new(Mutex::new(upload)),
            },
        );
        Ok(json!({"upload_id":id,"chunk_bytes":RECORD_CHUNK_BYTES}))
    }

    pub fn prune(&self) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, session| {
                session.updated.elapsed() < SESSION_TTL || Arc::strong_count(&session.upload) > 1
            });
    }

    pub fn handle(
        &self,
        owner: &str,
        header: &Value,
        payload: &[u8],
        backend: &dyn SpeechBackend,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        self.prune();
        let op = header["op"].as_str().unwrap_or("");
        if op != "file_decode_put" && !payload.is_empty() {
            return Err("Unexpected file data.".into());
        }
        if op == "file_decode_begin" {
            return self.begin(owner, header);
        }
        let id = header["upload_id"].as_str().unwrap_or("");
        let (upload, cancel) = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let session = sessions.get_mut(id).filter(|s| s.owner == owner);
            if op == "file_decode_abort" {
                if let Some(session) = session {
                    session.cancel.cancel();
                    sessions.remove(id);
                    return Ok(json!({"aborted":true}));
                }
                return Ok(json!({"aborted":false}));
            }
            let session = session.ok_or("Unknown file upload.")?;
            session.updated = Instant::now();
            (Arc::clone(&session.upload), cancel.linked(&session.cancel))
        };
        let mut upload = upload.try_lock().map_err(|_| "File upload is busy.")?;
        match op {
            "file_decode_put" => upload.put(id, header, payload),
            "file_decode_finish" => {
                if upload.received != upload.size {
                    return Err("File upload is incomplete.".into());
                }
                let result = upload.finish(header, self.decoder.as_ref(), backend, &cancel);
                if !matches!(&result, Ok(reply) if reply["eof"]==false) {
                    self.sessions
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(id);
                }
                result
            }
            _ => Err("Unknown file decode operation.".into()),
        }
    }
}

impl Upload {
    fn put(&mut self, id: &str, header: &Value, payload: &[u8]) -> Result<Value, String> {
        let offset = header["offset"].as_u64().ok_or("Invalid chunk offset.")?;
        if self.pages.is_some() || payload.is_empty() || payload.len() > RECORD_CHUNK_BYTES {
            return Err("Invalid file chunk.".into());
        }
        let resume = offset != self.received;
        if !resume {
            if self.received + payload.len() as u64 > self.size {
                return Err("Uploaded data exceeds declared file size.".into());
            }
            self.file
                .seek(SeekFrom::Start(self.received))
                .and_then(|_| self.file.write_all(payload))
                .map_err(|_| "The host could not write the file chunk.")?;
            self.hash.update(payload);
            self.received += payload.len() as u64;
        }
        Ok(
            json!({"upload_id":id,"received":self.received,"complete":self.received==self.size,"resume":resume}),
        )
    }

    fn finish(
        &mut self,
        header: &Value,
        decoder: &dyn MediaDecoder,
        backend: &dyn SpeechBackend,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        if let Some(pages) = &mut self.pages {
            return pages.page(header);
        }
        if hex_encode_lower(&self.hash.clone().finalize()) != self.expected {
            return Err("Uploaded file hash mismatch.".into());
        }
        let path = self.file.path();
        match self.mode {
            Mode::Probe => {
                let (duration, rate, channels) = decoder
                    .probe(path)
                    .map_err(|_| "Unable to read the media header.")?;
                Ok(json!({"duration_seconds":duration,"sample_rate":rate,"channels":channels}))
            }
            Mode::Windows => {
                let mut pages = DecodedWindows {
                    pcm: tempfile::tempfile().map_err(|_| "Unable to stage decoded windows.")?,
                    index: Vec::new(),
                    bytes: 0,
                };
                decoder.decode(path, cancel, &mut |offset, samples| {
                    pages.push(offset, samples)
                })?;
                let page = pages.page(header)?;
                self.file
                    .as_file()
                    .set_len(0)
                    .map_err(|_| "Unable to release uploaded audio.")?;
                self.pages = Some(pages);
                Ok(page)
            }
            Mode::Transcribe => {
                let opts = TranscribeOptions {
                    language: self.language.clone(),
                    phrases: if backend.capabilities().recognition_support
                        == RecognitionSupport::Model
                    {
                        self.phrases.clone()
                    } else {
                        vec![]
                    },
                    cancel: cancel.clone(),
                };
                let mut texts = Vec::new();
                let mut segments = Vec::new();
                let mut count = 0;
                let duration = decoder.decode(path,cancel,&mut |offset,samples| {
                    cancel.check().map_err(|e| e.to_string())?;
                    let transcript = backend.transcribe(samples,&opts,None).map_err(|_| "Host transcription failed.")?;
                    count+=1;
                    if !transcript.text.trim().is_empty() { texts.push(transcript.text.trim().to_owned()); }
                    for seg in transcript.segments {
                        segments.push(json!({"text":seg.text,"start":offset+seg.start_s,"end":offset+seg.end_s}));
                    }
                    Ok(())
                })?;
                Ok(
                    json!({"text":texts.join(" "),"segments":segments,"window_count":count,"duration_seconds":duration}),
                )
            }
        }
    }
}

/// Send an explicitly selected original recording over a dedicated paired connection.
/// A canceled finish closes that connection so the host can stop inference immediately.
pub async fn transcribe_file(
    connection: &RemoteConnection,
    path: &Path,
    options: &TranscribeOptions,
    progress: impl Fn(f32),
) -> Result<(String, f64), RemoteError> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if connection.ready()["capabilities"]["file_decode"] != true {
        return Err(RemoteError::Protocol(
            "The paired host does not offer file decoding.".into(),
        ));
    }
    let filename = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or_default();
    extension(filename).map_err(RemoteError::InvalidInput)?;
    let mut file = tokio::fs::File::open(path).await?;
    let meta = file.metadata().await?;
    let size = meta.len();
    if !meta.is_file() || !(1..=MAX_FILE_BYTES).contains(&size) {
        return Err(RemoteError::InvalidInput(
            "Choose a nonempty recording up to 512 MiB.".into(),
        ));
    }
    let mut sha = Sha256::new();
    let mut buf = vec![0; RECORD_CHUNK_BYTES];
    let mut remaining = size;
    while remaining > 0 {
        if options.cancel.is_canceled() {
            return Err(RemoteError::Canceled);
        }
        let len = buf.len().min(remaining as usize);
        file.read_exact(&mut buf[..len]).await?;
        sha.update(&buf[..len]);
        remaining -= len as u64;
    }
    let header = json!({"mode":"transcribe","filename":filename,"size":size,
        "sha256":hex_encode_lower(&sha.finalize()),"language":options.language,"phrases":options.phrases});
    let begin = connection
        .request(
            "file_decode_begin",
            header,
            &[],
            Some(Duration::from_secs(30)),
        )
        .await?;
    let id = begin["upload_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| RemoteError::Protocol("No file upload ID.".into()))?;
    let chunk = begin["chunk_bytes"]
        .as_u64()
        .unwrap_or(RECORD_CHUNK_BYTES as u64)
        .clamp(1024, RECORD_CHUNK_BYTES as u64) as usize;
    let upload = async {
        let mut offset = 0;
        file.rewind().await?;
        let mut resumes = 0;
        while offset < size {
            let len = chunk.min((size - offset) as usize);
            file.read_exact(&mut buf[..len]).await?;
            let reply = connection
                .request(
                    "file_decode_put",
                    json!({"upload_id":id,"offset":offset}),
                    &buf[..len],
                    Some(Duration::from_secs(60)),
                )
                .await?;
            let received = reply["received"]
                .as_u64()
                .filter(|n| *n <= size)
                .ok_or_else(|| RemoteError::Protocol("Invalid upload offset.".into()))?;
            if received != offset + len as u64 {
                resumes += 1;
                if resumes > 3 || reply["resume"] != true {
                    return Err(RemoteError::Protocol(
                        "The host could not resume this upload.".into(),
                    ));
                }
                file.seek(SeekFrom::Start(received)).await?;
            }
            offset = received;
            progress(offset as f32 / size as f32);
        }
        let result = connection
            .request(
                "file_decode_finish",
                json!({"upload_id":id}),
                &[],
                Some(Duration::from_secs(300)),
            )
            .await?;
        let text = result["text"]
            .as_str()
            .ok_or_else(|| RemoteError::Protocol("Missing file transcript.".into()))?;
        // Older Python hosts expose source time only in their shifted segments.
        let duration = result["duration_seconds"]
            .as_f64()
            .or_else(|| {
                result["segments"]
                    .as_array()?
                    .iter()
                    .rev()
                    .find_map(|s| s["end"].as_f64())
            })
            .unwrap_or_default();
        Ok((text.to_owned(), duration))
    };
    let result = tokio::select! {
        result = upload => result,
        () = async {
            while !options.cancel.is_canceled() { tokio::time::sleep(Duration::from_millis(50)).await; }
        } => Err(RemoteError::Canceled)
    };
    if result.is_err() {
        let _ = connection
            .request(
                "file_decode_abort",
                json!({"upload_id":id}),
                &[],
                Some(Duration::from_secs(1)),
            )
            .await;
        if options.cancel.is_canceled() {
            connection.close();
        }
    }
    result
}
