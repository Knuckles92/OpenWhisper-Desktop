//! Offline and streaming transcribe.cpp v0.6.0 (include/transcribe.h). All calls and session
//! destruction run on the speech worker, just like the NeMo decoder.
use super::{
    find_transcribe_library,
    nemo_ffi::{bind_symbol, open_native_library},
};
use crate::{
    ActiveDevice, EngineError, Transcript, TranscriptSegment, WordTimestamp,
    backend::{DecoderLaunchParams, LocalDecoder},
    native_preview::StreamUpdate,
    segments_from_words,
};
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, OnceLock},
};

#[repr(C)]
#[derive(Default)]
struct ModelParams {
    size: u64,
    backend: c_int,
    device: *mut c_void,
    no_mmap: bool,
    metadata_only: bool,
}

#[repr(C)]
#[derive(Default)]
struct Word {
    size: u64,
    start: i64,
    end: i64,
    segment: c_int,
    first_token: c_int,
    tokens: c_int,
    text: *const c_char,
}

#[repr(C)]
#[derive(Default)]
struct Segment {
    size: u64,
    start: i64,
    end: i64,
    first_word: c_int,
    words: c_int,
    first_token: c_int,
    tokens: c_int,
    text: *const c_char,
    speaker: i32,
}

#[repr(C)]
#[derive(Default)]
struct RunParams {
    size: u64,
    task: c_int,
    timestamps: c_int,
    punctuation: c_int,
    numbers: c_int,
    diarize: c_int,
    language: *const c_char,
    target_language: *const c_char,
    keep_special_tags: bool,
    family: *const c_void,
    drafts: i32,
    vocabulary: *const *const c_char,
    vocabulary_len: i32,
    prompt: *const c_char,
    prefix: *const c_char,
    transcript_style: c_int,
}

#[repr(C)]
#[derive(Default)]
struct Capabilities {
    size: u64,
    sample_rate: i32,
    language_count: c_int,
    languages: *const *const c_char,
    max_timestamps: c_int,
    detects_language: bool,
    translates: bool,
    streams: bool,
    speculative: bool,
    max_audio_ms: i64,
    target_count: c_int,
    targets: *const *const c_char,
}

#[repr(C)]
#[derive(Default)]
struct DeviceInfo {
    size: u64,
    name: *const c_char,
    description: *const c_char,
    kind: *const c_char,
    id: *const c_char,
    memory_total: u64,
    memory_free: u64,
    device_type: c_int,
    uuid: *const c_char,
}

// https://github.com/handy-computer/transcribe.cpp/blob/v0.6.0/include/transcribe.h
#[repr(C)]
#[derive(Default)]
struct StreamParams {
    size: u64,
    family: *const Extension,
    commit_policy: c_int,
    agreement: u32,
}

#[repr(C)]
#[derive(Default)]
struct Extension {
    size: u64,
    kind: u32,
}

// include/transcribe/parakeet.h, transcribe_parakeet_buffered_stream_ext
#[repr(C)]
#[derive(Default)]
struct BufferedParakeet {
    ext: Extension,
    left_ms: i32,
    chunk_ms: i32,
    right_ms: i32,
}

#[repr(C)]
#[derive(Default)]
struct NativeUpdate {
    size: u64,
    changed: bool,
    is_final: bool,
    revision: i32,
    received_ms: i64,
    committed_ms: i64,
    buffered_ms: i64,
    committed_changed: bool,
    tentative_changed: bool,
}

#[repr(C)]
#[derive(Default)]
struct StreamText {
    size: u64,
    full: *const c_char,
    full_bytes: u64,
    committed: *const c_char,
    committed_bytes: u64,
    tentative: *const c_char,
    tentative_bytes: u64,
    tentative_start: u64,
}

const INPUT_TOO_LONG: c_int = 17;
const OUTPUT_TRUNCATED: c_int = 18;
const OUTPUT_REPETITION: c_int = 19;
const INPUT_TOO_SHORT: c_int = 21;
/// `TRANSCRIBE_FEATURE_TRANSCRIPT_STYLE`, and the two styles it takes.
const TRANSCRIPT_STYLE: c_int = 11;
const STYLE_VERBATIM: c_int = 1;
const STYLE_CLEAN: c_int = 2;
const DEVICE_GPU: c_int = 1;
const DEVICE_IGPU: c_int = 2;

type Session = *mut c_void;
struct Api {
    stream_params_init: unsafe extern "C" fn(*mut StreamParams),
    buffered_init: unsafe extern "C" fn(*mut BufferedParakeet),
    update_init: unsafe extern "C" fn(*mut NativeUpdate),
    text_init: unsafe extern "C" fn(*mut StreamText),
    begin: unsafe extern "C" fn(Session, *const RunParams, *const StreamParams) -> c_int,
    feed: unsafe extern "C" fn(Session, *const f32, c_int, *mut NativeUpdate) -> c_int,
    finalize: unsafe extern "C" fn(Session, *mut NativeUpdate) -> c_int,
    get_text: unsafe extern "C" fn(Session, *mut StreamText) -> c_int,
    reset: unsafe extern "C" fn(Session),
    model: unsafe extern "C" fn(Session) -> *const c_void,
    caps_init: unsafe extern "C" fn(*mut Capabilities),
    caps: unsafe extern "C" fn(*const c_void, *mut Capabilities) -> c_int,
    supports: unsafe extern "C" fn(*const c_void, c_int) -> bool,
    run_params_init: unsafe extern "C" fn(*mut RunParams),
    segment_count: unsafe extern "C" fn(Session) -> c_int,
    segment_init: unsafe extern "C" fn(*mut Segment),
    segment: unsafe extern "C" fn(Session, c_int, *mut Segment) -> c_int,
    device_count: unsafe extern "C" fn() -> c_int,
    device: unsafe extern "C" fn(c_int) -> *mut c_void,
    device_info_init: unsafe extern "C" fn(*mut DeviceInfo),
    device_info: unsafe extern "C" fn(*mut c_void, *mut DeviceInfo) -> c_int,
    status: unsafe extern "C" fn(c_int) -> *const c_char,
    params_init: unsafe extern "C" fn(*mut ModelParams),
    available: unsafe extern "C" fn(c_int) -> bool,
    open: unsafe extern "C" fn(
        *const c_char,
        *const ModelParams,
        *const c_void,
        *mut Session,
    ) -> c_int,
    free: unsafe extern "C" fn(Session),
    run: unsafe extern "C" fn(Session, *const f32, c_int, *const RunParams) -> c_int,
    text: unsafe extern "C" fn(Session) -> *const c_char,
    count: unsafe extern "C" fn(Session) -> c_int,
    word_init: unsafe extern "C" fn(*mut Word),
    word: unsafe extern "C" fn(Session, c_int, *mut Word) -> c_int,
}

fn path_str(path: &Path) -> Result<CString, EngineError> {
    path.to_str()
        .and_then(|s| CString::new(s).ok())
        .ok_or_else(|| EngineError::InvalidInput("Invalid speech runtime or model path".into()))
}

/// # Safety
/// The pointer must be null or a valid NUL-terminated string for this call.
unsafe fn copy_text(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: the string is copied before the next library call.
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Api {
    fn check(&self, code: c_int) -> Result<(), EngineError> {
        if code == 0 {
            return Ok(());
        }
        // SAFETY: the library returns static status descriptions.
        let message = unsafe { copy_text((self.status)(code)) };
        Err(EngineError::Inference(format!(
            "transcribe.cpp: {message} ({code})"
        )))
    }

    fn load(dir: &Path) -> Result<&'static Self, EngineError> {
        // GGML backend registration is process-wide. Do not mix two versions
        // of the library or unload one beneath its registered modules.
        static CACHE: OnceLock<Mutex<Option<(PathBuf, &'static Api)>>> = OnceLock::new();
        let mut guard = CACHE
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = find_transcribe_library(dir)?
            .canonicalize()
            .map_err(|e| EngineError::RuntimeMissing(e.to_string()))?;
        if let Some((loaded, api)) = &*guard {
            if *loaded != path {
                return Err(EngineError::RuntimeMissing(
                    "Restart to switch transcribe.cpp installations.".into(),
                ));
            }
            return Ok(api);
        }
        let folder = path_str(
            path.parent()
                .ok_or_else(|| EngineError::RuntimeMissing("Missing library folder".into()))?,
        )?;
        let library = open_native_library(&path)?;
        // SAFETY: signatures match include/transcribe.h at v0.6.0. Verify
        // version and every non-opaque struct layout before any initializer.
        // Retain the library for the process lifetime before registering GGML.
        unsafe {
            let version: unsafe extern "C" fn() -> *const c_char =
                bind_symbol(&library, &path, "transcribe_version")?;
            let size: unsafe extern "C" fn(c_int) -> usize =
                bind_symbol(&library, &path, "transcribe_abi_struct_size")?;
            let align: unsafe extern "C" fn(c_int) -> usize =
                bind_symbol(&library, &path, "transcribe_abi_struct_align")?;
            let layouts = [
                (0, size_of::<ModelParams>(), align_of::<ModelParams>()),
                (2, size_of::<RunParams>(), align_of::<RunParams>()),
                (3, size_of::<StreamParams>(), align_of::<StreamParams>()),
                (9, size_of::<NativeUpdate>(), align_of::<NativeUpdate>()),
                (10, size_of::<StreamText>(), align_of::<StreamText>()),
                (12, size_of::<Extension>(), align_of::<Extension>()),
                (4, size_of::<Capabilities>(), align_of::<Capabilities>()),
                (6, size_of::<Segment>(), align_of::<Segment>()),
                (7, size_of::<Word>(), align_of::<Word>()),
                (13, size_of::<DeviceInfo>(), align_of::<DeviceInfo>()),
            ];
            if copy_text(version()) != "0.6.0"
                || layouts
                    .iter()
                    .any(|(id, bytes, alignment)| size(*id) != *bytes || align(*id) != *alignment)
            {
                return Err(EngineError::RuntimeMissing(
                    "Install the matching transcribe.cpp 0.6.0 runtime.".into(),
                ));
            }
            let init: unsafe extern "C" fn(*const c_char) -> c_int =
                bind_symbol(&library, &path, "transcribe_init_backends")?;
            let api = Api {
                stream_params_init: bind_symbol(&library, &path, "transcribe_stream_params_init")?,
                buffered_init: bind_symbol(
                    &library,
                    &path,
                    "transcribe_parakeet_buffered_stream_ext_init",
                )?,
                update_init: bind_symbol(&library, &path, "transcribe_stream_update_init")?,
                text_init: bind_symbol(&library, &path, "transcribe_stream_text_init")?,
                begin: bind_symbol(&library, &path, "transcribe_stream_begin")?,
                feed: bind_symbol(&library, &path, "transcribe_stream_feed")?,
                finalize: bind_symbol(&library, &path, "transcribe_stream_finalize")?,
                get_text: bind_symbol(&library, &path, "transcribe_stream_get_text")?,
                reset: bind_symbol(&library, &path, "transcribe_stream_reset")?,
                model: bind_symbol(&library, &path, "transcribe_get_model")?,
                caps_init: bind_symbol(&library, &path, "transcribe_capabilities_init")?,
                caps: bind_symbol(&library, &path, "transcribe_model_get_capabilities")?,
                supports: bind_symbol(&library, &path, "transcribe_model_supports")?,
                run_params_init: bind_symbol(&library, &path, "transcribe_run_params_init")?,
                segment_count: bind_symbol(&library, &path, "transcribe_n_segments")?,
                segment_init: bind_symbol(&library, &path, "transcribe_segment_init")?,
                segment: bind_symbol(&library, &path, "transcribe_get_segment")?,
                device_count: bind_symbol(&library, &path, "transcribe_device_count")?,
                device: bind_symbol(&library, &path, "transcribe_device_get")?,
                device_info_init: bind_symbol(&library, &path, "transcribe_device_info_init")?,
                device_info: bind_symbol(&library, &path, "transcribe_device_get_info")?,
                status: bind_symbol(&library, &path, "transcribe_status_string")?,
                params_init: bind_symbol(&library, &path, "transcribe_model_load_params_init")?,
                available: bind_symbol(&library, &path, "transcribe_backend_available")?,
                open: bind_symbol(&library, &path, "transcribe_open")?,
                free: bind_symbol(&library, &path, "transcribe_session_free")?,
                run: bind_symbol(&library, &path, "transcribe_run")?,
                text: bind_symbol(&library, &path, "transcribe_full_text")?,
                count: bind_symbol(&library, &path, "transcribe_n_words")?,
                word_init: bind_symbol(&library, &path, "transcribe_word_init")?,
                word: bind_symbol(&library, &path, "transcribe_get_word")?,
            };
            std::mem::forget(library);
            api.check(init(folder.as_ptr()))?;
            let api = Box::leak(Box::new(api));
            *guard = Some((path, api));
            Ok(api)
        }
    }
}

/// The Vulkan card with the most memory. Laptops often list the integrated GPU first; it is used
/// only when the user asked for a GPU and there is no other.
///
/// # Safety
/// `api` must come from a library that is still loaded.
unsafe fn choose_gpu(api: &Api, required: bool) -> Option<*mut c_void> {
    let mut best: Option<(bool, u64, *mut c_void)> = None;
    // SAFETY: device handles stay valid for the life of the library, `info` is a checked layout
    // filled by its own initializer, and its strings are copied before the next call.
    unsafe {
        for i in 0..(api.device_count)() {
            let device = (api.device)(i);
            let mut info = DeviceInfo::default();
            (api.device_info_init)(&mut info);
            if device.is_null()
                || (api.device_info)(device, &mut info) != 0
                || copy_text(info.kind) != "vulkan"
            {
                continue;
            }
            let dedicated = info.device_type == DEVICE_GPU;
            if !dedicated && !(required && info.device_type == DEVICE_IGPU) {
                continue;
            }
            let candidate = (dedicated, info.memory_total, device);
            if best.is_none_or(|b| (candidate.0, candidate.1) > (b.0, b.1)) {
                best = Some(candidate);
            }
        }
    }
    best.map(|(_, _, device)| device)
}

pub(crate) struct Decoder {
    api: &'static Api,
    session: Session,
    /// Codes the model takes.
    languages: Vec<String>,
    detects_language: bool,
    streams: bool,
    /// Zero when the model has no choice of style.
    style: c_int,
}

impl Decoder {
    pub(crate) fn new(params: &DecoderLaunchParams) -> Result<Self, EngineError> {
        let api = Api::load(&params.runtime_dir)?;
        if !params.model_path.is_file() {
            return Err(EngineError::ModelMissing(format!(
                "The model file {} does not exist.",
                params.model_path.display()
            )));
        }
        let model = path_str(&params.model_path)?;
        let mut cfg = ModelParams::default();
        let mut session = ptr::null_mut();
        // SAFETY: checked layout, live model path, writable session pointer
        // and NULL session options (native defaults). Open owns the model.
        unsafe {
            (api.params_init)(&mut cfg);
            cfg.backend = match params.device {
                ActiveDevice::Cpu => 1,
                ActiveDevice::Vulkan { .. } => 3,
                _ => return Err(EngineError::InvalidInput("Select CPU or Vulkan".into())),
            };
            if cfg.backend == 3 {
                cfg.device = choose_gpu(api, params.gpu_required).ok_or_else(|| {
                    EngineError::Inference(
                        "No Vulkan GPU was found. Update the graphics driver, or choose CPU."
                            .into(),
                    )
                })?;
            }
            if !(api.available)(cfg.backend) {
                return Err(EngineError::Inference(format!(
                    "{} is unavailable for transcribe.cpp",
                    params.device.label()
                )));
            }
            api.check((api.open)(model.as_ptr(), &cfg, ptr::null(), &mut session))?;
        }
        if session.is_null() {
            return Err(EngineError::NotLoaded(
                "Could not create a speech session".into(),
            ));
        }
        // Built first so that an error below still frees the session.
        let mut decoder = Self {
            api,
            session,
            languages: Vec::new(),
            detects_language: false,
            streams: false,
            style: 0,
        };
        // SAFETY: the session owns a live model, `caps` is a checked layout filled by its own
        // initializer, and its strings are copied here.
        unsafe {
            let model = (api.model)(session);
            let mut caps = Capabilities::default();
            (api.caps_init)(&mut caps);
            api.check((api.caps)(model, &mut caps))?;
            if !caps.languages.is_null() {
                for i in 0..usize::try_from(caps.language_count).unwrap_or(0) {
                    decoder.languages.push(copy_text(*caps.languages.add(i)));
                }
            }
            decoder.detects_language = caps.detects_language;
            decoder.streams = caps.streams;
            if (api.supports)(model, TRANSCRIPT_STYLE) {
                decoder.style = if params.clean_transcript {
                    STYLE_CLEAN
                } else {
                    STYLE_VERBATIM
                };
            }
        }
        Ok(decoder)
    }

    /// The code to pass, or `None` for the model's own choice. A model that detects languages is
    /// not told one it does not know, so that speech is still transcribed as whatever it hears.
    fn language(&self, asked: Option<&str>) -> Option<CString> {
        let asked = asked.map(str::trim).filter(|l| !l.is_empty())?;
        if asked.eq_ignore_ascii_case("auto") || self.languages.len() == 1 {
            return None;
        }
        let known = self.languages.is_empty() || self.languages.iter().any(|l| l == asked);
        if !known && self.detects_language {
            return None;
        }
        CString::new(asked).ok()
    }

    fn begin_buffered(&mut self) -> Result<(), EngineError> {
        if !self.streams {
            return Err(EngineError::Inference(
                "This speech model cannot stream".into(),
            ));
        }
        let api = self.api;
        let mut params = StreamParams::default();
        let mut family = BufferedParakeet::default();
        // SAFETY: these layouts match the pinned 0.6.0 ABI. The extension
        // is first in its family struct. begin copies both inputs before
        // returning. NULL run options match the Python stream's auto language.
        unsafe {
            (api.stream_params_init)(&mut params);
            (api.buffered_init)(&mut family);
            if family.ext.size != size_of::<BufferedParakeet>() as u64
                || family.ext.kind != 0x53424b50
            {
                return Err(EngineError::Inference(
                    "Incompatible Parakeet stream parameters".into(),
                ));
            }
            family.left_ms = 5600;
            family.chunk_ms = 1040;
            family.right_ms = 1040;
            params.family = &family.ext;
            api.check((api.begin)(self.session, ptr::null(), &params))
        }
    }

    /// One native decode. The status is returned as it is, for `decode` to act on.
    fn run(&mut self, pcm: &[f32], language: Option<&CString>) -> Result<Transcript, c_int> {
        let len = c_int::try_from(pcm.len()).map_err(|_| INPUT_TOO_LONG)?;
        let api = self.api;
        let duration = f64::from(len) / 16000.;
        // SAFETY: an exclusive live session, a valid 16 kHz mono buffer of
        // exactly len floats, checked layouts and a language string that
        // outlives the call. Result strings belong to the session and are
        // copied before the next run.
        unsafe {
            let mut params = RunParams::default();
            (api.run_params_init)(&mut params);
            params.language = language.map_or(ptr::null(), |l| l.as_ptr());
            if self.style != 0 {
                params.transcript_style = self.style;
            }
            let code = (api.run)(self.session, pcm.as_ptr(), len, &params);
            if code != 0 {
                return Err(code);
            }
            let text = copy_text((api.text)(self.session)).trim().to_owned();
            let mut words = Vec::new();
            for i in 0..(api.count)(self.session) {
                let mut word = Word::default();
                (api.word_init)(&mut word);
                let code = (api.word)(self.session, i, &mut word);
                if code != 0 {
                    return Err(code);
                }
                if word.start >= 0 && word.end >= word.start {
                    words.push(WordTimestamp {
                        text: copy_text(word.text).trim().into(),
                        start_s: word.start as f64 / 1000.,
                        end_s: word.end as f64 / 1000.,
                    });
                }
            }
            let mut segments = Vec::new();
            if words.is_empty() {
                // Models without word times still give a time for each phrase.
                for i in 0..(api.segment_count)(self.session) {
                    let mut segment = Segment::default();
                    (api.segment_init)(&mut segment);
                    let code = (api.segment)(self.session, i, &mut segment);
                    if code != 0 {
                        return Err(code);
                    }
                    let text = copy_text(segment.text).trim().to_owned();
                    if !text.is_empty() {
                        segments.push(TranscriptSegment {
                            text,
                            start_s: (segment.start.max(0) as f64 / 1000.).min(duration),
                            end_s: (segment.end.max(segment.start) as f64 / 1000.).min(duration),
                        });
                    }
                }
            }
            if segments.is_empty() {
                segments = segments_from_words(&text, &words, duration);
            }
            Ok(Transcript {
                text,
                words,
                segments,
                audio_processed_s: duration,
            })
        }
    }

    /// Decode, halving the audio when the model says it is too long or stopped early. The result
    /// is kept only if every piece succeeds, in at most four pieces.
    fn decode(
        &mut self,
        pcm: &[f32],
        language: Option<&CString>,
        depth: u32,
    ) -> Result<Transcript, c_int> {
        // A split can isolate silence, and some models invent speech for it.
        if depth > 0 && pcm.iter().all(|s| *s == 0.0) {
            return Ok(Transcript::default());
        }
        match self.run(pcm, language) {
            Err(INPUT_TOO_LONG | OUTPUT_TRUNCATED | OUTPUT_REPETITION)
                if depth < 2 && pcm.len() >= 2 * 16_000 => {}
            Err(INPUT_TOO_SHORT) if depth == 0 => return Ok(Transcript::default()),
            other => return other,
        }
        let cut = quiet_midpoint(pcm);
        let mut left = self.decode(&pcm[..cut], language, depth + 1)?;
        let right = self.decode(&pcm[cut..], language, depth + 1)?;
        let shift = cut as f64 / 16000.;
        left.text = crate::join_texts(&[left.text, right.text]);
        left.words.extend(right.words.into_iter().map(|mut w| {
            w.start_s += shift;
            w.end_s += shift;
            w
        }));
        left.segments
            .extend(right.segments.into_iter().map(|mut s| {
                s.start_s += shift;
                s.end_s += shift;
                s
            }));
        left.audio_processed_s = pcm.len() as f64 / 16000.;
        Ok(left)
    }
}

/// The quietest 50 ms near the middle, at least a second from each end.
fn quiet_midpoint(pcm: &[f32]) -> usize {
    const FRAME: usize = 16_000 / 20;
    let middle = pcm.len() / 2;
    let radius = middle
        .saturating_sub(16_000)
        .min(pcm.len() / 6)
        .min(16_000 / 2)
        / FRAME;
    let energy = |center: usize| -> f64 {
        pcm[center - FRAME / 2..center + FRAME / 2]
            .iter()
            .map(|s| f64::from(*s).powi(2))
            .sum()
    };
    (0..=2 * radius)
        .map(|i| middle + i * FRAME - radius * FRAME)
        .min_by(|a, b| {
            energy(*a)
                .total_cmp(&energy(*b))
                .then(a.abs_diff(middle).cmp(&b.abs_diff(middle)))
        })
        .unwrap_or(middle)
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: unique session returned by transcribe_open, freed exactly once.
        unsafe {
            (self.api.free)(self.session);
        }
    }
}

impl LocalDecoder for Decoder {
    fn set_clean_transcript(&mut self, clean: bool) -> Result<(), EngineError> {
        if self.style == 0 {
            return Err(EngineError::InvalidInput(
                "This model does not support transcript styles.".into(),
            ));
        }
        self.style = if clean { STYLE_CLEAN } else { STYLE_VERBATIM };
        Ok(())
    }

    fn stream(
        &mut self,
        _id: u64,
        _peer_language: Option<&str>,
        pcm: &[f32],
        begin: bool,
        finish: bool,
    ) -> Result<StreamUpdate, EngineError> {
        if begin {
            self.begin_buffered()?;
        }
        let len = c_int::try_from(pcm.len())
            .map_err(|_| EngineError::InvalidInput("Stream block too long".into()))?;
        let api = self.api;
        let mut update = NativeUpdate::default();
        let mut text = StreamText::default();
        // SAFETY: an exclusive live speech-worker session, 16 kHz samples
        // valid for feed, initialized output structs checked at load time.
        // Copy both session-owned strings before reset or the next feed.
        unsafe {
            (api.update_init)(&mut update);
            if len > 0 {
                api.check((api.feed)(self.session, pcm.as_ptr(), len, &mut update))?;
            }
            if finish {
                api.check((api.finalize)(self.session, &mut update))?;
            }
            (api.text_init)(&mut text);
            api.check((api.get_text)(self.session, &mut text))?;
            Ok(StreamUpdate {
                committed: copy_text(text.committed),
                tentative: copy_text(text.tentative),
                received_ms: update.received_ms,
                is_final: update.is_final,
                utterances: None,
            })
        }
    }

    fn reset_stream(&mut self, _id: u64) {
        // SAFETY: exclusive session, active or terminal, still owned by this decoder.
        unsafe { (self.api.reset)(self.session) };
    }

    fn runtime_version(&self) -> String {
        "0.6.0".into()
    }
    fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
    ) -> Result<Transcript, EngineError> {
        if pcm.is_empty() {
            return Ok(Transcript::default());
        }
        let language = self.language(language);
        self.decode(pcm, language.as_ref(), 0).map_err(|code| {
            self.api
                .check(code)
                .err()
                .unwrap_or_else(|| EngineError::Inference("Speech recognition failed".into()))
        })
    }
}

/// Sizes and offsets a C compiler gives for `transcribe.h` 0.6.0 on 64-bit Windows.
#[test]
#[cfg(target_pointer_width = "64")]
fn structs_match_the_published_header() {
    use std::mem::offset_of;
    assert_eq!(size_of::<StreamParams>(), 24);
    assert_eq!(size_of::<BufferedParakeet>(), 32);
    assert_eq!(offset_of!(BufferedParakeet, left_ms), 16);
    assert_eq!(size_of::<NativeUpdate>(), 48);
    assert_eq!(offset_of!(NativeUpdate, received_ms), 16);
    assert_eq!(size_of::<StreamText>(), 64);
    assert_eq!(offset_of!(StreamText, tentative), 40);
    assert_eq!(size_of::<ModelParams>(), 32);
    assert_eq!(size_of::<RunParams>(), 112);
    assert_eq!(offset_of!(RunParams, language), 32);
    assert_eq!(offset_of!(RunParams, vocabulary), 72);
    assert_eq!(offset_of!(RunParams, transcript_style), 104);
    assert_eq!(size_of::<Capabilities>(), 56);
    assert_eq!(offset_of!(Capabilities, languages), 16);
    assert_eq!(offset_of!(Capabilities, detects_language), 28);
    assert_eq!(size_of::<Segment>(), 56);
    assert_eq!(offset_of!(Segment, text), 40);
    assert_eq!(size_of::<Word>(), 48);
    assert_eq!(size_of::<DeviceInfo>(), 72);
    assert_eq!(offset_of!(DeviceInfo, kind), 24);
    assert_eq!(offset_of!(DeviceInfo, device_type), 56);
}

#[test]
fn long_audio_is_split_where_it_is_quietest() {
    let mut pcm = vec![0.3f32; 10 * 16_000];
    let quiet = 5 * 16_000 + 4 * 800;
    pcm[quiet - 400..quiet + 400].fill(0.0);
    assert_eq!(quiet_midpoint(&pcm), quiet);
    assert_eq!(quiet_midpoint(&vec![0.3; 2 * 16_000]), 16_000);
}

#[test]
#[ignore = "needs transcribe.cpp 0.6.0"]
fn load_unified_cpu_runtime() {
    use crate::{
        DevicePreference, EngineKind,
        backend::{ModelLoadConfig, ParakeetBackend, SpeechBackend},
    };
    let dir = PathBuf::from(std::env::var_os("OW_TRANSCRIBE_DIR").unwrap());
    let backend = ParakeetBackend::new();
    let err = backend
        .load_model(ModelLoadConfig {
            runtime_dir: dir,
            engine: EngineKind::TranscribeCpp,
            requested_device: DevicePreference::Cpu,
            model_path: PathBuf::from("deliberately-missing.gguf"),
            ..Default::default()
        })
        .unwrap_err();
    assert!(err.to_string().to_lowercase().contains("file"), "{err}");
}
