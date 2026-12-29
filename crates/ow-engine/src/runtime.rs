//! Dynamic speech runtime discovery, build probing, and safe `NeMo-Speech.cpp` C ABI bindings.
//!
//! Speech inference runtimes (`NeMo-Speech.cpp`, `transcribe.cpp`, `onnxruntime`) are loaded
//! dynamically by filesystem path via [`libloading`] rather than linked at compile time.
//!
//! # Intentional Process-Lifetime Library Retention
//! With `NeMo-Speech.cpp` 0.1.0 on Windows, calling `FreeLibrary` on the loaded runtime library
//! crashes with an access violation even after all recognizer handles have been destroyed.
//! Therefore, [`NemoApi::load_or_get`] intentionally leaks every loaded [`libloading::Library`]
//! handle for the lifetime of the process via [`std::mem::forget`], matching `AGENTS.md` Rule 4
//! and `D:\coding\fiorivoce_cpp\src\engine\nemo_api.cpp`.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::{
    ActiveDevice, DevicePreference, EngineError, Transcript, WordTimestamp, segments_from_words,
};

/// Device index passed to `nemo_speech_asr_backend_config.gpu` for CPU execution.
pub const NEMO_CPU_DEVICE: i32 = -1;

/// Subdirectories probed inside a `NeMo-Speech.cpp` runtime directory, in priority order.
const NEMO_SEARCH_FOLDERS: &[&str] = &["bin", "lib", "nemo-speech/lib", "nemo-speech/bin", ""];

/// Subdirectories probed inside a `transcribe.cpp` runtime directory.
const TRANSCRIBE_SEARCH_FOLDERS: &[&str] = &["transcribe-native", ""];

/// Subdirectories probed inside an ONNX Runtime directory.
const ONNX_SEARCH_FOLDERS: &[&str] = &["lib", "bin", ""];

/// GPU backend library filename prefixes produced by `ggml` inside a `NeMo-Speech.cpp` release.
const GPU_BACKEND_PREFIXES: &[(&str, GpuBackendKind)] = &[
    ("ggml-cuda", GpuBackendKind::Cuda),
    ("libggml-cuda", GpuBackendKind::Cuda),
    ("ggml-vulkan", GpuBackendKind::Vulkan),
    ("libggml-vulkan", GpuBackendKind::Vulkan),
    ("libggml-metal", GpuBackendKind::Metal),
    ("ggml-metal", GpuBackendKind::Metal),
];

/// Platform shared-library file name for `NeMo-Speech.cpp` ASR C ABI.
#[must_use]
pub const fn runtime_library_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "nemo_speech_asr_c.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libnemo_speech_asr_c.dylib"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "libnemo_speech_asr_c.so"
    }
}

/// Platform shared-library file name for `transcribe.cpp`.
#[must_use]
pub const fn transcribe_library_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "transcribe.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libtranscribe.dylib"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "libtranscribe.so"
    }
}

/// Platform shared-library file name for ONNX Runtime.
#[must_use]
pub const fn onnxruntime_library_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "onnxruntime.dll"
    }
    #[cfg(target_os = "macos")]
    {
        "libonnxruntime.dylib"
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        "libonnxruntime.so"
    }
}

/// GPU acceleration backend detected alongside a `NeMo-Speech.cpp` runtime library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackendKind {
    Cuda,
    Vulkan,
    Metal,
}

/// Inspection summary of an unpacked `NeMo-Speech.cpp` runtime folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbe {
    pub runtime_dir: PathBuf,
    pub library_path: PathBuf,
    pub gpu_backends: Vec<GpuBackendKind>,
}

impl RuntimeProbe {
    /// Returns `true` when at least one GPU backend (`CUDA`, `Vulkan`, or `Metal`) was detected.
    #[must_use]
    pub fn has_gpu_backend(&self) -> bool {
        !self.gpu_backends.is_empty()
    }

    #[must_use]
    pub fn supports_gpu(&self, kind: GpuBackendKind) -> bool {
        self.gpu_backends.contains(&kind)
    }

    /// Preferred GPU backend when `DevicePreference::Auto` runs on a GPU build.
    #[must_use]
    pub fn preferred_gpu_backend(&self) -> Option<GpuBackendKind> {
        if self.supports_gpu(GpuBackendKind::Cuda) {
            Some(GpuBackendKind::Cuda)
        } else if self.supports_gpu(GpuBackendKind::Vulkan) {
            Some(GpuBackendKind::Vulkan)
        } else if self.supports_gpu(GpuBackendKind::Metal) {
            Some(GpuBackendKind::Metal)
        } else {
            None
        }
    }
}

/// Result of validating a runtime directory against a user's [`DevicePreference`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRuntime {
    pub probe: RuntimeProbe,
    pub effective_device: ActiveDevice,
}

/// Searches `runtime_dir` across `folders` for `lib_name` (exact match preferred, falling back to
/// versioned `.so.<ver>` on Linux or `<stem>.<ver>.dylib` on macOS when present).
fn find_shared_library_in_folders(
    runtime_dir: &Path,
    folders: &[&str],
    lib_name: &str,
) -> Option<PathBuf> {
    for folder in folders {
        let dir = if folder.is_empty() {
            runtime_dir.to_path_buf()
        } else {
            runtime_dir.join(folder)
        };
        let exact = dir.join(lib_name);
        if exact.is_file() {
            return Some(exact);
        }
        if let Some(versioned) = find_versioned_shared_library(&dir, lib_name) {
            return Some(versioned);
        }
    }
    None
}

/// Finds a deterministically chosen versioned shared library in `dir` matching `lib_name`
/// (e.g. `libnemo_speech_asr_c.so.0.1.0` for `libnemo_speech_asr_c.so`, or
/// `libnemo_speech_asr_c.0.dylib` for `libnemo_speech_asr_c.dylib`).
fn find_versioned_shared_library(dir: &Path, lib_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if is_versioned_match(name, lib_name) {
            matches.push(path);
        }
    }
    matches.sort();
    matches.into_iter().next()
}

fn is_versioned_match(candidate_name: &str, lib_name: &str) -> bool {
    if let Some(rest) = candidate_name.strip_prefix(lib_name)
        && lib_name.ends_with(".so")
        && let Some(ver) = rest.strip_prefix('.')
    {
        return !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    }
    if let Some(stem) = lib_name.strip_suffix(".dylib")
        && let Some(middle) = candidate_name
            .strip_prefix(stem)
            .and_then(|s| s.strip_suffix(".dylib"))
        && let Some(ver) = middle.strip_prefix('.')
    {
        return !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    }
    false
}

/// Returns `true` when `lower_name` looks like a platform shared library file name
/// (`.dll`, `.dylib`, `.so`, or versioned `.so.<ver>`).
fn is_shared_library_filename(lower_name: &str) -> bool {
    lower_name.ends_with(".dll")
        || lower_name.ends_with(".dylib")
        || lower_name.ends_with(".so")
        || lower_name.split_once(".so.").is_some_and(|(_, ver)| {
            !ver.is_empty() && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        })
}

/// Locates the `NeMo-Speech.cpp` shared library inside `runtime_dir`.
///
/// Searches `bin/`, `lib/`, `nemo-speech/lib/`, `nemo-speech/bin/`, and the folder root.
/// Returns [`EngineError::RuntimeMissing`] with the exact validation message specified in
/// `docs/port/differences.md` (`a14-runtime-folder-checked`) when missing.
pub fn find_runtime_library(runtime_dir: &Path) -> Result<PathBuf, EngineError> {
    let lib_name = runtime_library_name();
    if let Some(found) = find_shared_library_in_folders(runtime_dir, NEMO_SEARCH_FOLDERS, lib_name)
    {
        return Ok(found);
    }
    Err(EngineError::RuntimeMissing(format!(
        "No speech runtime in {}: {} was not found.",
        runtime_dir.display(),
        lib_name
    )))
}

/// Locates the `transcribe.cpp` shared library inside `runtime_dir`.
pub fn find_transcribe_library(runtime_dir: &Path) -> Result<PathBuf, EngineError> {
    let lib_name = transcribe_library_name();
    if let Some(found) =
        find_shared_library_in_folders(runtime_dir, TRANSCRIBE_SEARCH_FOLDERS, lib_name)
    {
        return Ok(found);
    }
    Err(EngineError::RuntimeMissing(format!(
        "No transcribe.cpp runtime in {}: {} was not found.",
        runtime_dir.display(),
        lib_name
    )))
}

/// Locates the ONNX Runtime shared library inside `runtime_dir`.
pub fn find_onnxruntime_library(runtime_dir: &Path) -> Result<PathBuf, EngineError> {
    let lib_name = onnxruntime_library_name();
    if let Some(found) = find_shared_library_in_folders(runtime_dir, ONNX_SEARCH_FOLDERS, lib_name)
    {
        return Ok(found);
    }
    Err(EngineError::RuntimeMissing(format!(
        "No ONNX Runtime in {}: {} was not found.",
        runtime_dir.display(),
        lib_name
    )))
}

/// Maps low-level OS dynamic-loader error messages into actionable user-facing strings
/// (matching `a14-models-components-services.md` `A14-39`).
#[must_use]
pub fn describe_runtime_load_error(raw_error: &str) -> String {
    let lower = raw_error.to_ascii_lowercase();
    if lower.contains("libcuda.so") {
        return "The GPU speech runtime needs the NVIDIA driver (libcuda.so.1 was not found). Install the NVIDIA driver, or choose CPU.".to_owned();
    }
    if lower.contains("libvulkan.so") {
        return "The Vulkan speech runtime needs the Vulkan loader (libvulkan.so.1 was not found). Install it and the NVIDIA driver, or choose CPU.".to_owned();
    }
    raw_error.to_owned()
}

/// Inspects `runtime_dir` for the `NeMo-Speech.cpp` library and any sibling `ggml` GPU backend
/// shared libraries (`ggml-cuda`, `ggml-vulkan`, `libggml-metal`).
pub fn probe_runtime_dir(runtime_dir: &Path) -> Result<RuntimeProbe, EngineError> {
    let library_path = find_runtime_library(runtime_dir)?;
    let mut has_cuda = false;
    let mut has_vulkan = false;
    let mut has_metal = false;
    if let Some(parent) = library_path.parent()
        && let Ok(entries) = std::fs::read_dir(parent)
    {
        for entry in entries.flatten() {
            if !entry.path().is_file() {
                continue;
            }
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if !is_shared_library_filename(&lower) {
                continue;
            }
            for &(prefix, kind) in GPU_BACKEND_PREFIXES {
                if lower.starts_with(prefix) {
                    match kind {
                        GpuBackendKind::Cuda => has_cuda = true,
                        GpuBackendKind::Vulkan => has_vulkan = true,
                        GpuBackendKind::Metal => has_metal = true,
                    }
                }
            }
        }
    }
    let mut gpu_backends = Vec::new();
    if has_cuda {
        gpu_backends.push(GpuBackendKind::Cuda);
    }
    if has_vulkan {
        gpu_backends.push(GpuBackendKind::Vulkan);
    }
    if has_metal {
        gpu_backends.push(GpuBackendKind::Metal);
    }
    Ok(RuntimeProbe {
        runtime_dir: runtime_dir.to_path_buf(),
        library_path,
        gpu_backends,
    })
}

/// Returns `true` if `runtime_dir` contains a `NeMo-Speech.cpp` library alongside a GPU backend.
/// Returns `false` if the directory is missing or holds a CPU-only build.
#[must_use]
pub fn runtime_has_gpu_backend(runtime_dir: &Path) -> bool {
    probe_runtime_dir(runtime_dir).is_ok_and(|probe| probe.has_gpu_backend())
}

/// Validates a user-selected or component `NeMo-Speech.cpp` runtime folder against a requested
/// device preference, matching `docs/port/differences.md` (`a14-runtime-folder-checked`):
///
/// - Missing library -> `EngineError::RuntimeMissing("No speech runtime in <dir>: <lib> was not found.")`
/// - CPU-only build with `DevicePreference::Auto` -> resolves to `ActiveDevice::Cpu`
/// - CPU-only build with explicit GPU (`Cuda`/`Vulkan`/`Metal`) ->
///   `EngineError::RuntimeMissing("<dir> holds a CPU build of NeMo-Speech.cpp, so <engine> can't use the GPU with it.")`
/// - GPU build with `DevicePreference::Auto` -> resolves to the preferred detected GPU backend
/// - GPU build with mismatched explicit GPU (e.g. Vulkan requested on CUDA-only build) -> explicit error
pub fn validate_runtime_dir(
    runtime_dir: &Path,
    engine_name: &str,
    requested_device: DevicePreference,
    gpu_index: i32,
) -> Result<ValidatedRuntime, EngineError> {
    let probe = probe_runtime_dir(runtime_dir)?;
    let clamped_gpu_index = gpu_index.max(0);
    let effective_device = match requested_device {
        DevicePreference::Cpu => ActiveDevice::Cpu,
        DevicePreference::Auto => match probe.preferred_gpu_backend() {
            Some(GpuBackendKind::Cuda) => ActiveDevice::Cuda {
                index: clamped_gpu_index,
            },
            Some(GpuBackendKind::Vulkan) => ActiveDevice::Vulkan {
                index: clamped_gpu_index,
            },
            Some(GpuBackendKind::Metal) => ActiveDevice::Metal,
            None => ActiveDevice::Cpu,
        },
        DevicePreference::Cuda => {
            if !probe.has_gpu_backend() {
                return Err(cpu_build_gpu_refusal(runtime_dir, engine_name));
            }
            if !probe.supports_gpu(GpuBackendKind::Cuda) {
                return Err(EngineError::RuntimeMissing(format!(
                    "{} does not include a CUDA backend for NeMo-Speech.cpp, so {} can't use CUDA with it.",
                    runtime_dir.display(),
                    engine_name
                )));
            }
            ActiveDevice::Cuda {
                index: clamped_gpu_index,
            }
        }
        DevicePreference::Vulkan => {
            if !probe.has_gpu_backend() {
                return Err(cpu_build_gpu_refusal(runtime_dir, engine_name));
            }
            if !probe.supports_gpu(GpuBackendKind::Vulkan) {
                return Err(EngineError::RuntimeMissing(format!(
                    "{} does not include a Vulkan backend for NeMo-Speech.cpp, so {} can't use Vulkan with it.",
                    runtime_dir.display(),
                    engine_name
                )));
            }
            ActiveDevice::Vulkan {
                index: clamped_gpu_index,
            }
        }
        DevicePreference::Metal => {
            if !probe.has_gpu_backend() {
                return Err(cpu_build_gpu_refusal(runtime_dir, engine_name));
            }
            if !probe.supports_gpu(GpuBackendKind::Metal) {
                return Err(EngineError::RuntimeMissing(format!(
                    "{} does not include a Metal backend for NeMo-Speech.cpp, so {} can't use Metal with it.",
                    runtime_dir.display(),
                    engine_name
                )));
            }
            ActiveDevice::Metal
        }
    };

    Ok(ValidatedRuntime {
        probe,
        effective_device,
    })
}

fn cpu_build_gpu_refusal(runtime_dir: &Path, engine_name: &str) -> EngineError {
    EngineError::RuntimeMissing(format!(
        "{} holds a CPU build of NeMo-Speech.cpp, so {} can't use the GPU with it.",
        runtime_dir.display(),
        engine_name
    ))
}

/// Strictly isolated `unsafe` C ABI bindings for `NeMo-Speech.cpp` (`nemo_speech/asr.h`)
/// and Windows DLL search directory registration.
#[allow(unsafe_code)]
mod nemo_ffi {
    use super::*;

    use crate::native_preview::{NemoTranscript, StreamUpdate, StreamUtterance};

    pub const NEMO_SPEECH_ASR_OK: c_int = 0;

    #[repr(C)]
    pub struct NemoAsrStream {
        _private: [u8; 0],
    }

    /// Opaque C handle: `struct nemo_speech_asr_recognizer`.
    #[repr(C)]
    pub struct NemoAsrRecognizer {
        _private: [u8; 0],
    }

    /// Opaque C handle: `struct nemo_speech_asr_result`.
    #[repr(C)]
    pub struct NemoAsrResult {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct NemoAsrBackendConfig {
        pub size: usize,
        pub gpu: i32,
    }

    #[repr(C)]
    pub struct NemoAsrModelConfig {
        pub size: usize,
        pub path: *const c_char,
        pub name: *const c_char,
    }

    #[repr(C)]
    pub struct NemoAsrRecognizerConfig {
        pub size: usize,
        pub backend: *const NemoAsrBackendConfig,
        pub model: *const NemoAsrModelConfig,
        pub streaming: *const c_void,
        pub decoder: *const c_void,
        pub vad: *const c_void,
        pub endpointing: *const c_void,
        pub postproc: *const c_void,
        pub diar: *const c_void,
        pub batching: *const c_void,
    }

    #[repr(C)]
    pub struct NemoAsrSpeechContext {
        pub size: usize,
        pub phrases: *const *const c_char,
        pub phrase_count: usize,
        pub boost: f32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct NemoAsrRecognitionOptions {
        pub size: usize,
        pub request_id: *const c_char,
        pub language_code: *const c_char,
        pub interim_results: bool,
        pub enable_word_time_offsets: bool,
        pub enable_automatic_punctuation: bool,
        pub verbatim_transcripts: bool,
        pub profanity_filter: bool,
        pub stop_history_eou_ms: i32,
        pub speech_contexts: *const NemoAsrSpeechContext,
        pub speech_context_count: usize,
        pub max_alternatives: i32,
        pub enable_speaker_diarization: bool,
        pub max_speaker_count: i32,
    }

    pub type FnVersion = unsafe extern "C" fn() -> *const c_char;
    pub type FnLastError = unsafe extern "C" fn() -> *const c_char;
    pub type FnCreate = unsafe extern "C" fn(
        cfg: *const NemoAsrRecognizerConfig,
        out: *mut *mut NemoAsrRecognizer,
    ) -> c_int;
    pub type FnDestroy = unsafe extern "C" fn(recognizer: *mut NemoAsrRecognizer);
    pub type FnRecognitionOptionsDefault = unsafe extern "C" fn() -> NemoAsrRecognitionOptions;
    pub type FnRecognizeF32 = unsafe extern "C" fn(
        recognizer: *mut NemoAsrRecognizer,
        options: *const NemoAsrRecognitionOptions,
        samples: *const f32,
        n_samples: usize,
        sample_rate: i32,
        out: *mut *mut NemoAsrResult,
    ) -> c_int;
    type FnOpenStream = unsafe extern "C" fn(
        *mut NemoAsrRecognizer,
        *const NemoAsrRecognitionOptions,
        *mut *mut NemoAsrStream,
    ) -> c_int;
    type FnPushStream = unsafe extern "C" fn(*mut NemoAsrStream, *const f32, usize, i32) -> c_int;
    type FnFinishStream = unsafe extern "C" fn(*mut NemoAsrStream) -> c_int;
    type FnNextStream = unsafe extern "C" fn(*mut NemoAsrStream, *mut *mut NemoAsrResult) -> c_int;
    type FnCloseStream = unsafe extern "C" fn(*mut NemoAsrStream);
    type FnResultIsFinal = unsafe extern "C" fn(*const NemoAsrResult) -> bool;
    pub type FnResultAudioProcessed = unsafe extern "C" fn(result: *const NemoAsrResult) -> f32;
    pub type FnResultTranscript =
        unsafe extern "C" fn(result: *const NemoAsrResult, alt: usize) -> *const c_char;
    pub type FnResultWordCount =
        unsafe extern "C" fn(result: *const NemoAsrResult, alt: usize) -> usize;
    pub type FnResultWordText =
        unsafe extern "C" fn(result: *const NemoAsrResult, alt: usize, idx: usize) -> *const c_char;
    pub type FnResultWordTime =
        unsafe extern "C" fn(result: *const NemoAsrResult, alt: usize, idx: usize) -> i32;
    pub type FnResultDestroy = unsafe extern "C" fn(result: *mut NemoAsrResult);

    /// Dynamically bound `NeMo-Speech.cpp` C ABI function table.
    ///
    /// Once loaded, the backing [`libloading::Library`] is intentionally leaked for the process
    /// lifetime so `FreeLibrary` is never called on `NeMo-Speech.cpp` 0.1.0.
    pub struct NemoApi {
        pub version: FnVersion,
        pub last_error: FnLastError,
        pub create: FnCreate,
        pub destroy: FnDestroy,
        pub recognition_options_default: FnRecognitionOptionsDefault,
        pub recognize_f32: FnRecognizeF32,
        open_stream: FnOpenStream,
        push_stream: FnPushStream,
        finish_stream: FnFinishStream,
        next_stream: FnNextStream,
        close_stream: FnCloseStream,
        result_is_final: FnResultIsFinal,
        pub result_audio_processed: FnResultAudioProcessed,
        pub result_transcript: FnResultTranscript,
        pub result_word_count: FnResultWordCount,
        pub result_word_text: FnResultWordText,
        pub result_word_start_time: FnResultWordTime,
        pub result_word_end_time: FnResultWordTime,
        pub result_destroy: FnResultDestroy,
    }

    // SAFETY: `NemoApi` stores immutable C function pointers from a library that is never
    // unloaded before process exit. Per-call thread-safety is enforced by the dedicated speech
    // worker thread in `ParakeetBackend`.
    unsafe impl Send for NemoApi {}
    unsafe impl Sync for NemoApi {}

    #[cfg(target_os = "linux")]
    fn preload_linux_libstdcxx() {
        // `a14-models-components-services.md` A14-39: preload system `libstdc++.so.6` with
        // `RTLD_GLOBAL` before loading the speech runtime so a release-bundled older C++ runtime
        // cannot shadow the host system's `libstdc++`.
        // SAFETY: `RTLD_NOW | RTLD_GLOBAL` (`0x2 | 0x100`) are standard Linux `dlopen` flags;
        // any loaded handle is intentionally leaked for the process lifetime.
        const RTLD_NOW_GLOBAL: c_int = 0x0002 | 0x0100;
        if let Ok(lib) =
            unsafe { libloading::os::unix::Library::open(Some("libstdc++.so.6"), RTLD_NOW_GLOBAL) }
        {
            std::mem::forget(lib);
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn preload_linux_libstdcxx() {}

    fn normalize_cache_key(library_path: &Path) -> PathBuf {
        std::fs::canonicalize(library_path).unwrap_or_else(|_| library_path.to_path_buf())
    }

    /// Loads a raw symbol from `library` and copies out the function pointer.
    ///
    /// # Safety
    /// Caller must ensure `library` will remain loaded for `'static` (never unloaded before
    /// process exit) and `T` matches the exact C ABI signature of `symbol_name`.
    pub(super) unsafe fn bind_symbol<T: Copy>(
        library: &libloading::Library,
        library_path: &Path,
        symbol_name: &str,
    ) -> Result<T, EngineError> {
        let c_name = CString::new(symbol_name).map_err(|_| EngineError::MissingSymbol {
            path: library_path.to_path_buf(),
            symbol: symbol_name.to_owned(),
        })?;
        // SAFETY: Caller guarantees `T` matches the exported C function signature and `library`
        // is intentionally leaked for the process lifetime.
        let sym: libloading::Symbol<'_, T> = unsafe { library.get(c_name.as_bytes_with_nul()) }
            .map_err(|_| EngineError::MissingSymbol {
                path: library_path.to_path_buf(),
                symbol: symbol_name.to_owned(),
            })?;
        Ok(*sym)
    }

    pub(super) fn open_native_library(key: &Path) -> Result<libloading::Library, EngineError> {
        preload_linux_libstdcxx();
        // SAFETY: Load the selected native runtime by canonical path under the cache
        // lock. Its initializers run once and its handle is retained for process life.
        let library = unsafe {
            #[cfg(windows)]
            {
                use libloading::os::windows::{
                    LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
                };
                // Resolve bundled dependencies beside the DLL for this load only (A14-22).
                Library::load_with_flags(
                    key,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )
                .map(libloading::Library::from)
            }
            #[cfg(not(windows))]
            libloading::Library::new(key)
        }
        .map_err(|err| EngineError::LibraryLoad {
            path: key.to_owned(),
            reason: describe_runtime_load_error(&err.to_string()),
        })?;

        Ok(library)
    }

    impl NemoApi {
        /// Loads and caches the `NeMo-Speech.cpp` C ABI at `library_path` on first use.
        ///
        /// The underlying [`libloading::Library`] handle is intentionally leaked via
        /// [`std::mem::forget`] so `FreeLibrary` is never invoked before process exit.
        pub fn load_or_get(library_path: &Path) -> Result<&'static Self, EngineError> {
            static CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static NemoApi>>> = OnceLock::new();
            let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
            let key = normalize_cache_key(library_path);

            let mut guard = cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(&existing) = guard.get(&key) {
                return Ok(existing);
            }

            let library = open_native_library(&key)?;

            // Bind the offline and streaming `nemo_speech_asr_*` symbols before caching.
            // SAFETY: Each function pointer type matches `third_party/nemo_speech/include/nemo_speech/asr.h`,
            // and `library` is leaked below so every function pointer remains valid for `'static`.
            let bound = unsafe {
                (|| -> Result<NemoApi, EngineError> {
                    Ok(NemoApi {
                        version: bind_symbol(&library, &key, "nemo_speech_asr_version")?,
                        last_error: bind_symbol(&library, &key, "nemo_speech_asr_last_error")?,
                        create: bind_symbol(&library, &key, "nemo_speech_asr_create")?,
                        destroy: bind_symbol(&library, &key, "nemo_speech_asr_destroy")?,
                        recognition_options_default: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_recognition_options_default",
                        )?,
                        recognize_f32: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_recognize_f32",
                        )?,
                        open_stream: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_streaming_recognize",
                        )?,
                        push_stream: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_stream_push_f32",
                        )?,
                        finish_stream: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_stream_finish",
                        )?,
                        next_stream: bind_symbol(&library, &key, "nemo_speech_asr_stream_next")?,
                        close_stream: bind_symbol(&library, &key, "nemo_speech_asr_stream_close")?,
                        result_is_final: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_is_final",
                        )?,
                        result_audio_processed: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_audio_processed",
                        )?,
                        result_transcript: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_transcript",
                        )?,
                        result_word_count: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_word_count",
                        )?,
                        result_word_text: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_word_text",
                        )?,
                        result_word_start_time: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_word_start_time",
                        )?,
                        result_word_end_time: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_word_end_time",
                        )?,
                        result_destroy: bind_symbol(
                            &library,
                            &key,
                            "nemo_speech_asr_result_destroy",
                        )?,
                    })
                })()
            };

            // SAFETY (AGENTS.md Rule 4): Intentionally leak `libloading::Library` so `FreeLibrary`
            // is NEVER called on `NeMo-Speech.cpp` 0.1.0 before process exit (calling `FreeLibrary`
            // causes an access violation on Windows even after destroying all recognizers).
            std::mem::forget(library);

            let api = bound?;
            let leaked: &'static NemoApi = Box::leak(Box::new(api));
            guard.insert(key, leaked);
            Ok(leaked)
        }

        pub fn check_status(&self, status: c_int) -> Result<(), EngineError> {
            if status == NEMO_SPEECH_ASR_OK {
                return Ok(());
            }
            // SAFETY: `last_error` returns a thread-local NUL-terminated C string or NULL.
            let msg_ptr = unsafe { (self.last_error)() };
            if !msg_ptr.is_null() {
                // SAFETY: Non-null pointer returned by `nemo_speech_asr_last_error` is valid
                // NUL-terminated UTF-8/ASCII until the next `nemo_speech_asr_*` call on this thread.
                let msg = unsafe { CStr::from_ptr(msg_ptr) }
                    .to_string_lossy()
                    .into_owned();
                if !msg.is_empty() {
                    return Err(EngineError::Inference(msg));
                }
            }
            Err(EngineError::Inference(format!(
                "Speech runtime error {status}."
            )))
        }
    }

    fn cstr_to_string(ptr: *const c_char) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: Caller passes a valid NUL-terminated pointer returned by a `nemo_speech_asr_*`
        // result or version accessor.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    struct ResultGuard {
        api: &'static NemoApi,
        raw: *mut NemoAsrResult,
    }

    impl ResultGuard {
        fn words(&self) -> Vec<WordTimestamp> {
            if self.raw.is_null() {
                return vec![];
            }
            // SAFETY: `self.raw` is non-null and valid for the lifetime of `self`.
            let word_count = unsafe { (self.api.result_word_count)(self.raw, 0) };
            let mut words = Vec::with_capacity(word_count);
            for idx in 0..word_count {
                // SAFETY: `self.raw` is non-null and `idx < word_count` is in bounds for alt 0.
                let word_text =
                    cstr_to_string(unsafe { (self.api.result_word_text)(self.raw, 0, idx) });
                // SAFETY: `self.raw` is non-null and `idx < word_count` is in bounds for alt 0.
                let start_ms = unsafe { (self.api.result_word_start_time)(self.raw, 0, idx) };
                // SAFETY: `self.raw` is non-null and `idx < word_count` is in bounds for alt 0.
                let end_ms = unsafe { (self.api.result_word_end_time)(self.raw, 0, idx) };
                words.push(WordTimestamp {
                    text: word_text,
                    start_s: f64::from(start_ms) / 1000.0,
                    end_s: f64::from(end_ms) / 1000.0,
                });
            }
            words
        }
    }

    impl Drop for ResultGuard {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                // SAFETY: A result from recognize_f32 or stream_next is
                // destroyed exactly once here.
                unsafe { (self.api.result_destroy)(self.raw) };
            }
        }
    }

    /// Owned by one recognizer, always closed before the recognizer is destroyed.
    struct NemoStream {
        api: &'static NemoApi,
        handle: *mut NemoAsrStream,
        transcript: NemoTranscript,
        language: Option<CString>,
        peer: bool,
    }

    impl Drop for NemoStream {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: the unique stream handle is closed exactly once, on its worker.
                unsafe { (self.api.close_stream)(self.handle) };
            }
        }
    }

    impl NemoStream {
        fn feed(&mut self, samples: &[f32], finish: bool) -> Result<StreamUpdate, EngineError> {
            let api = self.api;
            if !samples.is_empty() {
                // SAFETY: the stream was opened on this thread. The synchronous
                // push reads exactly samples.len() mono floats from this slice.
                api.check_status(unsafe {
                    (api.push_stream)(
                        self.handle,
                        samples.as_ptr(),
                        samples.len(),
                        crate::TARGET_SAMPLE_RATE as i32,
                    )
                })?;
            }
            if finish {
                // SAFETY: the stream is still live, exclusively owned, and unfinished.
                api.check_status(unsafe { (api.finish_stream)(self.handle) })?;
            }
            let mut events = self.peer.then(Vec::new);
            loop {
                let mut result = ResultGuard {
                    api,
                    raw: ptr::null_mut(),
                };
                // SAFETY: next writes a new owned result, or null when drained.
                // The guard also releases a result returned alongside an error.
                api.check_status(unsafe { (api.next_stream)(self.handle, &mut result.raw) })?;
                if result.raw.is_null() {
                    break;
                }
                // SAFETY: the top alternative and its transcript are borrowed
                // only while this non-null result is owned by the guard.
                let (text, final_utterance, end) = unsafe {
                    (
                        cstr_to_string((api.result_transcript)(result.raw, 0)),
                        (api.result_is_final)(result.raw),
                        (api.result_audio_processed)(result.raw),
                    )
                };
                if let Some(events) = &mut events {
                    events.push(StreamUtterance {
                        text,
                        is_final: final_utterance,
                        words: result.words(),
                        end_s: f64::from(end),
                    });
                } else {
                    self.transcript.apply(&text, final_utterance, end);
                }
            }
            // The paired client assembles its own transcript. Do not keep
            // or copy the entire recording here on every partial revision.
            Ok(match events {
                Some(events) => StreamUpdate {
                    is_final: finish,
                    utterances: Some(events),
                    ..Default::default()
                },
                None => self.transcript.snapshot(finish),
            })
        }
    }

    /// Safe RAII wrapper around a `NeMo-Speech.cpp` recognizer handle.
    ///
    /// This type is `!Sync` and `!Send`: it must be constructed, used, and dropped exclusively on
    /// the dedicated serialized speech worker thread (`AGENTS.md` Rule 4).
    pub struct NemoRecognizer {
        api: &'static NemoApi,
        handle: *mut NemoAsrRecognizer,
        streams: HashMap<u64, NemoStream>,
        _not_send_sync: PhantomData<*mut ()>,
    }

    impl NemoRecognizer {
        /// Creates a recognizer for `model_path` using the runtime in `runtime_dir`.
        /// Pass `gpu = NEMO_CPU_DEVICE` (`-1`) for CPU execution or a non-negative GPU index.
        pub fn new(runtime_dir: &Path, model_path: &Path, gpu: i32) -> Result<Self, EngineError> {
            if !model_path.is_file() {
                return Err(EngineError::ModelMissing(format!(
                    "The model file {} does not exist.",
                    model_path.display()
                )));
            }
            let library_path = find_runtime_library(runtime_dir)?;
            let api = NemoApi::load_or_get(&library_path)?;

            let model_utf8 = model_path.to_str().ok_or_else(|| {
                EngineError::InvalidInput(format!(
                    "Model path {} is not valid UTF-8.",
                    model_path.display()
                ))
            })?;
            let c_model_path = CString::new(model_utf8).map_err(|_| {
                EngineError::InvalidInput("Model path contains an interior NUL byte.".to_owned())
            })?;

            let backend_cfg = NemoAsrBackendConfig {
                size: std::mem::size_of::<NemoAsrBackendConfig>(),
                gpu,
            };
            let model_cfg = NemoAsrModelConfig {
                size: std::mem::size_of::<NemoAsrModelConfig>(),
                path: c_model_path.as_ptr(),
                name: ptr::null(),
            };
            let rec_cfg = NemoAsrRecognizerConfig {
                size: std::mem::size_of::<NemoAsrRecognizerConfig>(),
                backend: &backend_cfg,
                model: &model_cfg,
                streaming: ptr::null(),
                decoder: ptr::null(),
                vad: ptr::null(),
                endpointing: ptr::null(),
                postproc: ptr::null(),
                diar: ptr::null(),
                batching: ptr::null(),
            };

            let mut handle: *mut NemoAsrRecognizer = ptr::null_mut();
            // SAFETY: All config pointers remain valid for the duration of `nemo_speech_asr_create`,
            // and `handle` is an initialized out-pointer.
            let status = unsafe { (api.create)(&rec_cfg, &mut handle) };
            api.check_status(status)?;
            if handle.is_null() {
                return Err(EngineError::Inference(
                    "The speech runtime created a null recognizer handle.".to_owned(),
                ));
            }

            Ok(Self {
                api,
                handle,
                streams: HashMap::new(),
                _not_send_sync: PhantomData,
            })
        }

        fn language(language: Option<&str>) -> Result<Option<CString>, EngineError> {
            Ok(match language.map(str::trim) {
                Some(code) if !code.is_empty() && !code.eq_ignore_ascii_case("auto") => {
                    Some(CString::new(code).map_err(|_| {
                        EngineError::InvalidInput(
                            "Language code contains an interior NUL byte.".to_owned(),
                        )
                    })?)
                }
                _ => None,
            })
        }

        fn options(&self) -> NemoAsrRecognitionOptions {
            // SAFETY: the library returns its POD options struct by value.
            let mut opts = unsafe { (self.api.recognition_options_default)() };
            opts.language_code = ptr::null();
            opts.enable_word_time_offsets = true;
            opts.enable_automatic_punctuation = true;
            opts.interim_results = true;
            opts
        }

        pub(crate) fn stream(
            &mut self,
            id: u64,
            peer_language: Option<&str>,
            samples: &[f32],
            begin: bool,
            finish: bool,
        ) -> Result<StreamUpdate, EngineError> {
            if begin {
                let mut opts = self.options();
                let mut stream = NemoStream {
                    api: self.api,
                    handle: ptr::null_mut(),
                    transcript: NemoTranscript::default(),
                    language: Self::language(peer_language)?,
                    peer: peer_language.is_some(),
                };
                opts.language_code = stream.language.as_ref().map_or(ptr::null(), |s| s.as_ptr());
                // SAFETY: the recognizer is exclusive, the stream owns the
                // optional language string through close, and the out-pointer is valid.
                self.api.check_status(unsafe {
                    (self.api.open_stream)(self.handle, &opts, &mut stream.handle)
                })?;
                if stream.handle.is_null() {
                    return Err(EngineError::Inference(
                        "NeMo did not open a speech stream.".into(),
                    ));
                }
                self.streams.insert(id, stream);
            }
            self.streams
                .get_mut(&id)
                .ok_or(EngineError::Canceled)?
                .feed(samples, finish)
        }

        pub(crate) fn reset_stream(&mut self, id: u64) {
            self.streams.remove(&id);
        }

        /// Decodes a mono float32 audio buffer at `sample_rate` Hz (8–96 kHz; `0` means model rate).
        pub fn transcribe(
            &mut self,
            samples: &[f32],
            sample_rate: i32,
            language: Option<&str>,
        ) -> Result<Transcript, EngineError> {
            if samples.is_empty() {
                return Ok(Transcript::default());
            }
            let mut native_opts = self.options();

            let c_lang = Self::language(language)?;
            native_opts.language_code = c_lang.as_ref().map_or(ptr::null(), |c| c.as_ptr());

            let mut raw_result: *mut NemoAsrResult = ptr::null_mut();
            // SAFETY: `self.handle` is a live recognizer handle owned exclusively by `&mut self`,
            // `native_opts` and `c_lang` live for the call duration, and `samples` is a valid slice.
            let status = unsafe {
                (self.api.recognize_f32)(
                    self.handle,
                    &native_opts,
                    samples.as_ptr(),
                    samples.len(),
                    sample_rate,
                    &mut raw_result,
                )
            };
            // Always wrap `raw_result` in `ResultGuard` before checking `status` so a non-null
            // result returned alongside an error status is still freed cleanly.
            let guard = ResultGuard {
                api: self.api,
                raw: raw_result,
            };
            self.api.check_status(status)?;
            if guard.raw.is_null() {
                return Err(EngineError::Inference(
                    "The speech runtime returned no result.".to_owned(),
                ));
            }

            // SAFETY: `guard.raw` is non-null and valid until `guard` drops at the end of scope.
            let text = cstr_to_string(unsafe { (self.api.result_transcript)(guard.raw, 0) });
            let words = guard.words();
            // SAFETY: `guard.raw` is non-null and valid until `guard` drops at the end of scope.
            let audio_processed_s =
                f64::from(unsafe { (self.api.result_audio_processed)(guard.raw) });

            let duration_s = if sample_rate > 0 {
                samples.len() as f64 / f64::from(sample_rate)
            } else {
                audio_processed_s
            };
            let segments = segments_from_words(&text, &words, duration_s);

            Ok(Transcript {
                text,
                words,
                segments,
                audio_processed_s,
            })
        }

        /// Returns the loaded runtime's version string (e.g. `"0.1.0"`).
        #[must_use]
        pub fn runtime_version(&self) -> String {
            // SAFETY: `version` returns a static NUL-terminated C string or NULL.
            cstr_to_string(unsafe { (self.api.version)() })
        }
    }

    impl Drop for NemoRecognizer {
        fn drop(&mut self) {
            self.streams.clear();
            if !self.handle.is_null() {
                // SAFETY: `self.handle` was created by `nemo_speech_asr_create` and is destroyed
                // once here. The backing dynamic library stays loaded for process lifetime.
                unsafe { (self.api.destroy)(self.handle) };
                self.handle = ptr::null_mut();
            }
        }
    }
}

pub use nemo_ffi::{NemoApi, NemoRecognizer};

#[allow(unsafe_code)]
#[path = "transcribe.rs"]
pub(crate) mod transcribe;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, b"stub").expect("write stub file");
    }

    #[test]
    fn find_runtime_library_missing_dir_reports_expected_message() {
        let dir = TempDir::new().expect("tempdir");
        let missing = dir.path().join("does-not-exist");
        let err = find_runtime_library(&missing).expect_err("missing dir must fail");
        match err {
            EngineError::RuntimeMissing(msg) => {
                assert!(msg.contains("No speech runtime in"), "got: {msg}");
                assert!(msg.contains(runtime_library_name()), "got: {msg}");
                assert!(msg.ends_with("was not found."), "got: {msg}");
            }
            other => panic!("unexpected error variant: {other:?}"),
        }
    }

    #[test]
    #[ignore = "requires an installed NeMo runtime in OPENWHISPER_RUNTIME_DIR, off PATH"]
    fn load_runtime_with_sibling_dlls() {
        let root =
            std::env::var_os("OPENWHISPER_RUNTIME_DIR").expect("set OPENWHISPER_RUNTIME_DIR");
        let dll = find_runtime_library(Path::new(&root)).expect("locate NeMo runtime");
        NemoApi::load_or_get(&dll).expect("resolve bundled DLLs and bind the NeMo API");
    }

    #[test]
    fn find_runtime_library_searches_standard_layout_folders() {
        for sub in ["bin", "lib", "nemo-speech/lib", "nemo-speech/bin", ""] {
            let dir = TempDir::new().expect("tempdir");
            let expected = if sub.is_empty() {
                dir.path().join(runtime_library_name())
            } else {
                dir.path().join(sub).join(runtime_library_name())
            };
            touch(&expected);

            let found = find_runtime_library(dir.path()).expect("should find library");
            assert_eq!(found, expected);
        }
    }

    #[test]
    fn cpu_only_build_keeps_auto_on_cpu_and_refuses_explicit_gpu() {
        let dir = TempDir::new().expect("tempdir");
        touch(&dir.path().join("bin").join(runtime_library_name()));
        touch(&dir.path().join("bin").join("ggml-cpu.dll"));

        assert!(!runtime_has_gpu_backend(dir.path()));

        let auto_ok = validate_runtime_dir(dir.path(), "Parakeet", DevicePreference::Auto, 0)
            .expect("Auto on CPU build must succeed on CPU");
        assert_eq!(auto_ok.effective_device, ActiveDevice::Cpu);
        assert!(!auto_ok.probe.has_gpu_backend());

        let cpu_ok = validate_runtime_dir(dir.path(), "Parakeet", DevicePreference::Cpu, 0)
            .expect("CPU request on CPU build must succeed");
        assert_eq!(cpu_ok.effective_device, ActiveDevice::Cpu);

        let gpu_err = validate_runtime_dir(dir.path(), "Parakeet", DevicePreference::Cuda, 0)
            .expect_err("Explicit CUDA on CPU build must fail");
        let msg = gpu_err.to_string();
        assert_eq!(
            msg,
            format!(
                "{} holds a CPU build of NeMo-Speech.cpp, so Parakeet can't use the GPU with it.",
                dir.path().display()
            )
        );
    }

    #[test]
    fn gpu_build_detects_cuda_and_vulkan_backends() {
        let cuda_dir = TempDir::new().expect("tempdir");
        touch(&cuda_dir.path().join("bin").join(runtime_library_name()));
        touch(&cuda_dir.path().join("bin").join("ggml-cuda.dll"));

        assert!(runtime_has_gpu_backend(cuda_dir.path()));
        let cuda_auto =
            validate_runtime_dir(cuda_dir.path(), "Parakeet", DevicePreference::Auto, 1)
                .expect("Auto on CUDA build resolves to CUDA");
        assert_eq!(cuda_auto.effective_device, ActiveDevice::Cuda { index: 1 });

        let vulkan_dir = TempDir::new().expect("tempdir");
        touch(&vulkan_dir.path().join("lib").join(runtime_library_name()));
        touch(&vulkan_dir.path().join("lib").join("libggml-vulkan.so"));

        let vulkan_auto =
            validate_runtime_dir(vulkan_dir.path(), "Parakeet", DevicePreference::Auto, 0)
                .expect("Auto on Vulkan build resolves to Vulkan");
        assert_eq!(
            vulkan_auto.effective_device,
            ActiveDevice::Vulkan { index: 0 }
        );

        let cuda_on_vulkan =
            validate_runtime_dir(vulkan_dir.path(), "Parakeet", DevicePreference::Cuda, 0)
                .expect_err("CUDA requested on Vulkan-only build must fail");
        assert!(cuda_on_vulkan.to_string().contains("CUDA"));
    }

    #[test]
    fn find_transcribe_and_onnx_libraries() {
        let dir = TempDir::new().expect("tempdir");
        assert!(find_transcribe_library(dir.path()).is_err());
        assert!(find_onnxruntime_library(dir.path()).is_err());

        let transcribe_path = dir
            .path()
            .join("transcribe-native")
            .join(transcribe_library_name());
        touch(&transcribe_path);
        assert_eq!(
            find_transcribe_library(dir.path()).expect("find transcribe"),
            transcribe_path
        );

        let onnx_path = dir.path().join("lib").join(onnxruntime_library_name());
        touch(&onnx_path);
        assert_eq!(
            find_onnxruntime_library(dir.path()).expect("find onnx"),
            onnx_path
        );
    }

    #[test]
    fn nemo_recognizer_rejects_missing_model_file() {
        let dir = TempDir::new().expect("tempdir");
        let missing_model = dir.path().join("missing.gguf");
        let err = match NemoRecognizer::new(dir.path(), &missing_model, NEMO_CPU_DEVICE) {
            Ok(_) => panic!("missing model must fail"),
            Err(err) => err,
        };
        assert!(matches!(err, EngineError::ModelMissing(_)));
        assert!(err.to_string().contains("does not exist"));
    }
}
