//! Dynamic ONNX Runtime C ABI loader and WeSpeaker speaker-embedding runtime.
//!
//! # Critical Runtime Invariants
//! 1. **Dynamic loading only:** ONNX Runtime is never statically linked. The shared library
//!    (`onnxruntime.dll` / `libonnxruntime.so` / `libonnxruntime.dylib`) is loaded dynamically
//!    by explicit path via `libloading`.
//! 2. **Process-lifetime runtime residency:** Loaded ONNX Runtime handles and their `OrtEnv`
//!    are cached per canonical path and intentionally never unloaded (`std::mem::forget`) so
//!    ORT background thread pools never race with `FreeLibrary` / `dlclose` at shutdown.
//! 3. **No fake fallback:** If the ONNX Runtime library or `.onnx` session fails to load or
//!    execute, [`OnnxWeSpeakerRuntime`] returns an actionable [`EngineError`] instead of
//!    fabricating placeholder embeddings.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::EngineError;

/// Minimum ONNX Runtime C API version required (`onnxruntime_c_api.h` v1.17+).
pub const MIN_ORT_API_VERSION: u32 = 17;

/// Number of Kaldi Mel filterbank bins expected per frame by WeSpeaker models (`[1, T, 80]`).
pub const WESPEAKER_FBANK_BINS: usize = 80;

/// Safe trait for producing L2-normalized speaker embeddings from `[T, 80]` fbank features.
pub trait OnnxEmbeddingBackend: Send + Sync {
    /// Run speaker-embedding inference on row-major `[num_frames, 80]` fbank features and return
    /// an L2-normalized embedding vector (or `Ok(None)` if the output norm is degenerate).
    fn embed_fbank(
        &self,
        fbank: &[f32],
        num_frames: usize,
    ) -> Result<Option<Vec<f32>>, EngineError>;

    /// Returns `true` when the underlying runtime and model session are ready.
    fn is_available(&self) -> bool;

    /// Returns the loaded ONNX Runtime version string (e.g. `"1.20.1"`).
    fn runtime_version(&self) -> &str;
}

/// Strictly isolated ONNX Runtime C ABI bindings (`onnxruntime_c_api.h` slots `0..=100`).
#[allow(unsafe_code)]
mod ort_ffi {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    use libloading::{Library, Symbol};

    use super::{MIN_ORT_API_VERSION, WESPEAKER_FBANK_BINS};
    use crate::EngineError;

    /// Opaque C handle types matching `onnxruntime_c_api.h`.
    #[repr(C)]
    pub struct OrtEnv {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtStatus {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtMemoryInfo {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtSession {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtValue {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtSessionOptions {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtRunOptions {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtAllocator {
        _private: [u8; 0],
    }
    #[repr(C)]
    pub struct OrtTensorTypeAndShapeInfo {
        _private: [u8; 0],
    }

    /// Platform `ORTCHAR_T` used by `OrtApi::CreateSession` (`wchar_t` on Windows, `char` on Unix).
    #[cfg(windows)]
    pub type OrtChar = u16;
    #[cfg(not(windows))]
    pub type OrtChar = c_char;

    /// `ORT_LOGGING_LEVEL_WARNING` from `enum OrtLoggingLevel`.
    pub const ORT_LOGGING_LEVEL_WARNING: c_int = 2;
    /// `OrtArenaAllocator` from `enum OrtAllocatorType`.
    pub const ORT_ARENA_ALLOCATOR: c_int = 1;
    /// `OrtMemTypeDefault` from `enum OrtMemType`.
    pub const ORT_MEM_TYPE_DEFAULT: c_int = 0;

    /// `enum ONNXTensorElementDataType` discriminants used by WeSpeaker I/O.
    pub const ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED: c_int = 0;
    pub const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: c_int = 1;
    pub const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;
    pub const ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE: c_int = 11;

    /// `OrtApiBase` entry-point vtable returned by `OrtGetApiBase()`.
    #[repr(C)]
    pub struct OrtApiBase {
        pub get_api: unsafe extern "system" fn(version: u32) -> *const OrtApiTable,
        pub get_version_string: unsafe extern "system" fn() -> *const c_char,
    }

    // Exact `OrtApi` C ABI function-pointer signatures (`ORT_API_CALL` = `extern "system"`).
    pub type FnGetErrorMessage =
        unsafe extern "system" fn(status: *const OrtStatus) -> *const c_char;
    pub type FnCreateEnv = unsafe extern "system" fn(
        log_severity_level: c_int,
        logid: *const c_char,
        out: *mut *mut OrtEnv,
    ) -> *mut OrtStatus;
    pub type FnCreateSession = unsafe extern "system" fn(
        env: *const OrtEnv,
        model_path: *const OrtChar,
        options: *const OrtSessionOptions,
        out: *mut *mut OrtSession,
    ) -> *mut OrtStatus;
    pub type FnRun = unsafe extern "system" fn(
        session: *mut OrtSession,
        run_options: *const OrtRunOptions,
        input_names: *const *const c_char,
        inputs: *const *const OrtValue,
        input_len: usize,
        output_names: *const *const c_char,
        output_names_len: usize,
        outputs: *mut *mut OrtValue,
    ) -> *mut OrtStatus;
    pub type FnCreateSessionOptions =
        unsafe extern "system" fn(options: *mut *mut OrtSessionOptions) -> *mut OrtStatus;
    pub type FnSetNumThreads = unsafe extern "system" fn(
        options: *mut OrtSessionOptions,
        num_threads: c_int,
    ) -> *mut OrtStatus;
    pub type FnSessionGetCount =
        unsafe extern "system" fn(session: *const OrtSession, out: *mut usize) -> *mut OrtStatus;
    pub type FnSessionGetName = unsafe extern "system" fn(
        session: *const OrtSession,
        index: usize,
        allocator: *mut OrtAllocator,
        value: *mut *mut c_char,
    ) -> *mut OrtStatus;
    pub type FnCreateTensorWithDataAsOrtValue = unsafe extern "system" fn(
        info: *const OrtMemoryInfo,
        p_data: *mut c_void,
        p_data_len: usize,
        shape: *const i64,
        shape_len: usize,
        data_type: c_int,
        out: *mut *mut OrtValue,
    ) -> *mut OrtStatus;
    pub type FnGetTensorMutableData =
        unsafe extern "system" fn(value: *mut OrtValue, out: *mut *mut c_void) -> *mut OrtStatus;
    pub type FnGetTensorElementType = unsafe extern "system" fn(
        info: *const OrtTensorTypeAndShapeInfo,
        out: *mut c_int,
    ) -> *mut OrtStatus;
    pub type FnGetTensorShapeElementCount = unsafe extern "system" fn(
        info: *const OrtTensorTypeAndShapeInfo,
        out: *mut usize,
    ) -> *mut OrtStatus;
    pub type FnGetTensorTypeAndShape = unsafe extern "system" fn(
        value: *const OrtValue,
        out: *mut *mut OrtTensorTypeAndShapeInfo,
    ) -> *mut OrtStatus;
    pub type FnCreateCpuMemoryInfo = unsafe extern "system" fn(
        alloc_type: c_int,
        mem_type: c_int,
        out: *mut *mut OrtMemoryInfo,
    ) -> *mut OrtStatus;
    pub type FnAllocatorFree =
        unsafe extern "system" fn(allocator: *mut OrtAllocator, p: *mut c_void) -> *mut OrtStatus;
    pub type FnGetAllocatorWithDefaultOptions =
        unsafe extern "system" fn(out: *mut *mut OrtAllocator) -> *mut OrtStatus;
    pub type FnReleaseEnv = unsafe extern "system" fn(input: *mut OrtEnv);
    pub type FnReleaseStatus = unsafe extern "system" fn(input: *mut OrtStatus);
    pub type FnReleaseMemoryInfo = unsafe extern "system" fn(input: *mut OrtMemoryInfo);
    pub type FnReleaseSession = unsafe extern "system" fn(input: *mut OrtSession);
    pub type FnReleaseValue = unsafe extern "system" fn(input: *mut OrtValue);
    pub type FnReleaseTensorTypeAndShapeInfo =
        unsafe extern "system" fn(input: *mut OrtTensorTypeAndShapeInfo);
    pub type FnReleaseSessionOptions = unsafe extern "system" fn(input: *mut OrtSessionOptions);

    /// Prefix of `struct OrtApi` covering ABI-frozen slots `0..=100` from `onnxruntime_c_api.h`.
    ///
    /// Every slot index is verified against the official ONNX Runtime C API header:
    /// - `2`: `GetErrorMessage`
    /// - `3`: `CreateEnv`
    /// - `7`: `CreateSession`
    /// - `9`: `Run`
    /// - `10`: `CreateSessionOptions`
    /// - `24`: `SetIntraOpNumThreads`
    /// - `25`: `SetInterOpNumThreads`
    /// - `30`: `SessionGetInputCount`
    /// - `31`: `SessionGetOutputCount`
    /// - `36`: `SessionGetInputName`
    /// - `37`: `SessionGetOutputName`
    /// - `49`: `CreateTensorWithDataAsOrtValue`
    /// - `51`: `GetTensorMutableData`
    /// - `60`: `GetTensorElementType`
    /// - `64`: `GetTensorShapeElementCount`
    /// - `65`: `GetTensorTypeAndShape`
    /// - `69`: `CreateCpuMemoryInfo`
    /// - `76`: `AllocatorFree`
    /// - `78`: `GetAllocatorWithDefaultOptions`
    /// - `92`: `ReleaseEnv`
    /// - `93`: `ReleaseStatus`
    /// - `94`: `ReleaseMemoryInfo`
    /// - `95`: `ReleaseSession`
    /// - `96`: `ReleaseValue`
    /// - `99`: `ReleaseTensorTypeAndShapeInfo`
    /// - `100`: `ReleaseSessionOptions`
    #[repr(C)]
    pub struct OrtApiTable {
        pub _slot_0_1: [*const c_void; 2],
        pub get_error_message: FnGetErrorMessage, // 2
        pub create_env: FnCreateEnv,              // 3
        pub _slot_4_6: [*const c_void; 3],        // 4..=6
        pub create_session: FnCreateSession,      // 7
        pub _slot_8: *const c_void,               // 8
        pub run: FnRun,                           // 9
        pub create_session_options: FnCreateSessionOptions, // 10
        pub _slot_11_23: [*const c_void; 13],     // 11..=23
        pub set_intra_op_num_threads: FnSetNumThreads, // 24
        pub set_inter_op_num_threads: FnSetNumThreads, // 25
        pub _slot_26_29: [*const c_void; 4],      // 26..=29
        pub session_get_input_count: FnSessionGetCount, // 30
        pub session_get_output_count: FnSessionGetCount, // 31
        pub _slot_32_35: [*const c_void; 4],      // 32..=35
        pub session_get_input_name: FnSessionGetName, // 36
        pub session_get_output_name: FnSessionGetName, // 37
        pub _slot_38_48: [*const c_void; 11],     // 38..=48
        pub create_tensor_with_data_as_ort_value: FnCreateTensorWithDataAsOrtValue, // 49
        pub _slot_50: *const c_void,              // 50
        pub get_tensor_mutable_data: FnGetTensorMutableData, // 51
        pub _slot_52_59: [*const c_void; 8],      // 52..=59
        pub get_tensor_element_type: FnGetTensorElementType, // 60
        pub _slot_61_63: [*const c_void; 3],      // 61..=63
        pub get_tensor_shape_element_count: FnGetTensorShapeElementCount, // 64
        pub get_tensor_type_and_shape: FnGetTensorTypeAndShape, // 65
        pub _slot_66_68: [*const c_void; 3],      // 66..=68
        pub create_cpu_memory_info: FnCreateCpuMemoryInfo, // 69
        pub _slot_70_75: [*const c_void; 6],      // 70..=75
        pub allocator_free: FnAllocatorFree,      // 76
        pub _slot_77: *const c_void,              // 77
        pub get_allocator_with_default_options: FnGetAllocatorWithDefaultOptions, // 78
        pub _slot_79_91: [*const c_void; 13],     // 79..=91
        pub release_env: FnReleaseEnv,            // 92
        pub release_status: FnReleaseStatus,      // 93
        pub release_memory_info: FnReleaseMemoryInfo, // 94
        pub release_session: FnReleaseSession,    // 95
        pub release_value: FnReleaseValue,        // 96
        pub _slot_97_98: [*const c_void; 2],      // 97..=98
        pub release_tensor_type_and_shape_info: FnReleaseTensorTypeAndShapeInfo, // 99
        pub release_session_options: FnReleaseSessionOptions, // 100
    }

    /// Process-lifetime handle to a loaded ONNX Runtime library and its `OrtEnv`.
    pub struct DynamicOrtRuntime {
        pub api: *const OrtApiTable,
        pub env: *mut OrtEnv,
        pub version: String,
    }

    // SAFETY: `OrtApiTable` is an immutable static function table from a dynamically loaded
    // library that is never unloaded before process exit, and `OrtEnv` is thread-safe per the
    // ONNX Runtime C API specification.
    unsafe impl Send for DynamicOrtRuntime {}
    // SAFETY: All functions in `OrtApiTable` and `OrtEnv` are safe to share across threads.
    unsafe impl Sync for DynamicOrtRuntime {}

    /// Convert an `OrtStatus*` returned by an ORT C API call into `Result<(), EngineError>`,
    /// releasing the non-null `OrtStatus` before returning.
    ///
    /// # Safety
    /// `api` must point to a valid `OrtApiTable`, and `status` must either be null or a valid
    /// `OrtStatus*` freshly returned by that same `api`.
    // SAFETY: Caller guarantees `api` is valid and `status` is null or freshly returned by `api`.
    unsafe fn check_status(
        api: &OrtApiTable,
        status: *mut OrtStatus,
        prefix: &str,
    ) -> Result<(), EngineError> {
        if status.is_null() {
            return Ok(());
        }
        // SAFETY: `status` is non-null and owned by this call until `release_status` below.
        let msg_ptr = unsafe { (api.get_error_message)(status) };
        let message = if msg_ptr.is_null() {
            "unknown ONNX Runtime error".to_owned()
        } else {
            // SAFETY: `GetErrorMessage` returns a valid NUL-terminated string valid until `ReleaseStatus`.
            unsafe { CStr::from_ptr(msg_ptr) }
                .to_string_lossy()
                .into_owned()
        };
        // SAFETY: `status` is non-null and released exactly once here.
        unsafe { (api.release_status)(status) };
        Err(EngineError::Inference(format!("{prefix}{message}")))
    }

    fn normalize_cache_key(path: &Path) -> PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    /// Load and cache an ONNX Runtime shared library and its process-wide `OrtEnv`.
    pub fn load_ort_runtime(dll_path: &Path) -> Result<&'static DynamicOrtRuntime, EngineError> {
        static CACHE: OnceLock<Mutex<HashMap<PathBuf, &'static DynamicOrtRuntime>>> =
            OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        let key = normalize_cache_key(dll_path);

        let mut guard = cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(&existing) = guard.get(&key) {
            return Ok(existing);
        }

        if !key.is_file() {
            return Err(EngineError::RuntimeMissing(format!(
                "ONNX Runtime library was not found at {}.",
                key.display()
            )));
        }

        // SAFETY: `key` is an explicit file path chosen by the app's component store. On Windows,
        // `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32` resolves sibling DLLs
        // beside `onnxruntime.dll` without letting `System32\onnxruntime.dll` shadow it. The loaded
        // handle is leaked on success so ORT worker threads never race with DLL unload at exit.
        let lib = unsafe {
            #[cfg(windows)]
            {
                use libloading::os::windows::{
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
                    Library as WinLibrary,
                };
                WinLibrary::load_with_flags(
                    &key,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
                .map(Library::from)
            }
            #[cfg(not(windows))]
            Library::new(&key)
        }
        .map_err(|e| EngineError::LibraryLoad {
            path: key.clone(),
            reason: format!("Could not load ONNX Runtime from {}: {e}", key.display()),
        })?;

        // SAFETY: `OrtGetApiBase` is the standard C ABI entry point of ONNX Runtime.
        let get_base: Symbol<'_, unsafe extern "system" fn() -> *const OrtApiBase> =
            unsafe { lib.get(b"OrtGetApiBase\0") }.map_err(|e| EngineError::MissingSymbol {
                path: key.clone(),
                symbol: format!("OrtGetApiBase ({e})"),
            })?;

        // SAFETY: Calling `OrtGetApiBase()` returns a static pointer to `OrtApiBase`.
        let base_ptr = unsafe { get_base() };
        if base_ptr.is_null() {
            return Err(EngineError::LibraryLoad {
                path: key,
                reason: "OrtGetApiBase returned a null pointer.".to_owned(),
            });
        }
        // SAFETY: `base_ptr` was checked non-null and points to ONNX Runtime's static `OrtApiBase`.
        let base = unsafe { &*base_ptr };
        // SAFETY: `get_version_string` returns a static NUL-terminated ASCII version string.
        let version_c = unsafe { (base.get_version_string)() };
        let version = if version_c.is_null() {
            "unknown".to_owned()
        } else {
            // SAFETY: `version_c` is non-null and NUL-terminated.
            unsafe { CStr::from_ptr(version_c) }
                .to_string_lossy()
                .into_owned()
        };

        // SAFETY: `get_api(MIN_ORT_API_VERSION)` returns null if the runtime is older than v17,
        // or a static pointer to an `OrtApi` table whose first 101 slots match `OrtApiTable`.
        let api_ptr = unsafe { (base.get_api)(MIN_ORT_API_VERSION) };
        if api_ptr.is_null() {
            return Err(EngineError::LibraryLoad {
                path: key,
                reason: format!(
                    "ONNX Runtime {version} is too old (requires C API version >= {MIN_ORT_API_VERSION})."
                ),
            });
        }

        let log_id = CString::new("openwhisper-speaker-id").expect("static log id has no NUL");
        let mut env: *mut OrtEnv = ptr::null_mut();
        // SAFETY: `api_ptr` is non-null and `log_id` is NUL-terminated.
        let env_status = unsafe {
            ((*api_ptr).create_env)(ORT_LOGGING_LEVEL_WARNING, log_id.as_ptr(), &mut env)
        };
        // SAFETY: `api_ptr` is valid and `env_status` was returned by `create_env`.
        unsafe { check_status(&*api_ptr, env_status, "ONNX Runtime could not start: ") }?;
        if env.is_null() {
            return Err(EngineError::Inference(
                "ONNX Runtime CreateEnv returned a null environment handle.".to_owned(),
            ));
        }

        // Intentionally retain the dynamic library for process lifetime.
        std::mem::forget(lib);

        let leaked: &'static DynamicOrtRuntime = Box::leak(Box::new(DynamicOrtRuntime {
            api: api_ptr,
            env,
            version,
        }));
        guard.insert(key, leaked);
        Ok(leaked)
    }

    #[cfg(windows)]
    fn encode_model_path(path: &Path) -> Result<Vec<OrtChar>, EngineError> {
        use std::os::windows::ffi::OsStrExt;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(EngineError::InvalidInput(
                "ONNX model path contains an interior NUL character.".to_owned(),
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    #[cfg(not(windows))]
    fn encode_model_path(path: &Path) -> Result<Vec<OrtChar>, EngineError> {
        use std::os::unix::ffi::OsStrExt;
        let cstr = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
            EngineError::InvalidInput(
                "ONNX model path contains an interior NUL character.".to_owned(),
            )
        })?;
        Ok(cstr
            .into_bytes_with_nul()
            .into_iter()
            .map(|b| b as c_char)
            .collect())
    }

    struct SessionOptionsGuard<'a> {
        api: &'a OrtApiTable,
        raw: *mut OrtSessionOptions,
    }

    impl Drop for SessionOptionsGuard<'_> {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                // SAFETY: `self.raw` was created by `create_session_options` and is released once.
                unsafe { (self.api.release_session_options)(self.raw) };
            }
        }
    }

    struct ValueListGuard<'a> {
        api: &'a OrtApiTable,
        values: Vec<*mut OrtValue>,
    }

    impl Drop for ValueListGuard<'_> {
        fn drop(&mut self) {
            for value in self.values.drain(..) {
                if !value.is_null() {
                    // SAFETY: Each non-null `OrtValue*` in `self.values` is owned by this guard.
                    unsafe { (self.api.release_value)(value) };
                }
            }
        }
    }

    struct TensorInfoGuard<'a> {
        api: &'a OrtApiTable,
        raw: *mut OrtTensorTypeAndShapeInfo,
    }

    impl Drop for TensorInfoGuard<'_> {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                // SAFETY: `self.raw` was created by `get_tensor_type_and_shape` and is released once.
                unsafe { (self.api.release_tensor_type_and_shape_info)(self.raw) };
            }
        }
    }

    /// Live ONNX Runtime session configured for WeSpeaker `[1, T, 80]` embedding extraction.
    pub struct OrtWeSpeakerSession {
        api: *const OrtApiTable,
        session: *mut OrtSession,
        memory: *mut OrtMemoryInfo,
        version: String,
        input_name: CString,
        length_name: Option<CString>,
        output_name: CString,
    }

    // SAFETY: `OrtApiTable` is process-static, and `OrtSession` / `OrtMemoryInfo` are safe for
    // concurrent `Run()` calls per ONNX Runtime C API guarantees (and we serialize mutation/drop).
    unsafe impl Send for OrtWeSpeakerSession {}
    // SAFETY: `OrtSession::Run` with separate input/output `OrtValue`s is thread-safe in ORT.
    unsafe impl Sync for OrtWeSpeakerSession {}

    impl Drop for OrtWeSpeakerSession {
        fn drop(&mut self) {
            // SAFETY: `self.api` remains valid for process lifetime (or test table lifetime).
            let api = unsafe { &*self.api };
            if !self.memory.is_null() {
                // SAFETY: `self.memory` was created by `create_cpu_memory_info` and is released once.
                unsafe { (api.release_memory_info)(self.memory) };
                self.memory = ptr::null_mut();
            }
            if !self.session.is_null() {
                // SAFETY: `self.session` was created by `create_session` and is released once.
                unsafe { (api.release_session)(self.session) };
                self.session = ptr::null_mut();
            }
        }
    }

    impl OrtWeSpeakerSession {
        /// Build a session against a live `OrtApiTable` and `OrtEnv`.
        ///
        /// # Safety
        /// `api` must remain valid for the entire lifetime of the returned session, and `env`
        /// must be a valid `OrtEnv*` created by `api`.
        // SAFETY: Caller guarantees `api_ptr` outlives the session and `env` is valid.
        pub unsafe fn create(
            api_ptr: *const OrtApiTable,
            env: *mut OrtEnv,
            version: String,
            model_path: &Path,
        ) -> Result<Self, EngineError> {
            let prefix = format!(
                "Failed to load speaker embedding model '{}': ",
                model_path.display()
            );
            // SAFETY: Caller guarantees `api_ptr` is non-null and valid.
            let api = unsafe { &*api_ptr };

            let mut options: *mut OrtSessionOptions = ptr::null_mut();
            // SAFETY: `options` out-pointer is valid and non-null.
            let st = unsafe { (api.create_session_options)(&mut options) };
            // SAFETY: `st` was returned by `create_session_options`.
            unsafe { check_status(api, st, &prefix) }?;
            let opts_guard = SessionOptionsGuard { api, raw: options };

            // SAFETY: `opts_guard.raw` is a valid `OrtSessionOptions*`.
            let st = unsafe { (api.set_inter_op_num_threads)(opts_guard.raw, 1) };
            // SAFETY: `st` was returned by `set_inter_op_num_threads`.
            unsafe { check_status(api, st, &prefix) }?;

            // SAFETY: `opts_guard.raw` is a valid `OrtSessionOptions*`.
            let st = unsafe { (api.set_intra_op_num_threads)(opts_guard.raw, 1) };
            // SAFETY: `st` was returned by `set_intra_op_num_threads`.
            unsafe { check_status(api, st, &prefix) }?;

            let encoded_path = encode_model_path(model_path)?;
            let mut session: *mut OrtSession = ptr::null_mut();
            // SAFETY: `env`, `encoded_path` (NUL-terminated `ORTCHAR_T`), and `opts_guard.raw`
            // are valid pointers for the duration of `CreateSession`.
            let st = unsafe {
                (api.create_session)(env, encoded_path.as_ptr(), opts_guard.raw, &mut session)
            };
            // SAFETY: `st` was returned by `create_session`.
            unsafe { check_status(api, st, &prefix) }?;
            if session.is_null() {
                return Err(EngineError::Inference(format!(
                    "{prefix}ONNX Runtime returned a null session handle."
                )));
            }

            // Wrap session immediately so any subsequent error releases it cleanly.
            let mut owned = Self {
                api: api_ptr,
                session,
                memory: ptr::null_mut(),
                version,
                input_name: CString::new("").expect("empty CString"),
                length_name: None,
                output_name: CString::new("").expect("empty CString"),
            };

            // SAFETY: `owned.memory` out-pointer is valid.
            let st = unsafe {
                (api.create_cpu_memory_info)(
                    ORT_ARENA_ALLOCATOR,
                    ORT_MEM_TYPE_DEFAULT,
                    &mut owned.memory,
                )
            };
            // SAFETY: `st` was returned by `create_cpu_memory_info`.
            unsafe { check_status(api, st, &prefix) }?;

            let mut allocator: *mut OrtAllocator = ptr::null_mut();
            // SAFETY: `allocator` out-pointer is valid.
            let st = unsafe { (api.get_allocator_with_default_options)(&mut allocator) };
            // SAFETY: `st` was returned by `get_allocator_with_default_options`.
            unsafe { check_status(api, st, &prefix) }?;

            let mut input_count = 0usize;
            let mut output_count = 0usize;
            // SAFETY: `owned.session` and count pointers are valid.
            let st = unsafe { (api.session_get_input_count)(owned.session, &mut input_count) };
            // SAFETY: `st` was returned by `session_get_input_count`.
            unsafe { check_status(api, st, &prefix) }?;
            // SAFETY: `owned.session` and count pointers are valid.
            let st = unsafe { (api.session_get_output_count)(owned.session, &mut output_count) };
            // SAFETY: `st` was returned by `session_get_output_count`.
            unsafe { check_status(api, st, &prefix) }?;

            if input_count == 0 || output_count == 0 {
                return Err(EngineError::Inference(format!(
                    "{prefix}the model has no inputs or no outputs."
                )));
            }

            // SAFETY: `owned.session` and `allocator` are valid.
            let first_input = unsafe { owned.name_at(allocator, 0, true, &prefix) }?;
            owned.input_name = CString::new(first_input).map_err(|_| {
                EngineError::Inference(format!("{prefix}model input name contains NUL."))
            })?;

            for i in 1..input_count {
                // SAFETY: `i < input_count` and `allocator` is valid.
                let name = unsafe { owned.name_at(allocator, i, true, &prefix) }?;
                if name.to_ascii_lowercase().contains("len") {
                    owned.length_name = Some(CString::new(name).map_err(|_| {
                        EngineError::Inference(format!("{prefix}length input name contains NUL."))
                    })?);
                    break;
                }
            }

            // Prefer output named `"embs"` if present, otherwise fall back to output 0.
            // SAFETY: `0 < output_count` and `allocator` is valid.
            let mut chosen_output = unsafe { owned.name_at(allocator, 0, false, &prefix) }?;
            for i in 0..output_count {
                // SAFETY: `i < output_count` and `allocator` is valid.
                let name = unsafe { owned.name_at(allocator, i, false, &prefix) }?;
                if name == "embs" {
                    chosen_output = name;
                    break;
                }
            }
            owned.output_name = CString::new(chosen_output).map_err(|_| {
                EngineError::Inference(format!("{prefix}model output name contains NUL."))
            })?;

            Ok(owned)
        }

        /// Query one session input or output name and free the allocator buffer.
        ///
        /// # Safety
        /// `allocator` must be a valid `OrtAllocator*` from the same `OrtApiTable`, and `index`
        /// must be in bounds for inputs/outputs.
        // SAFETY: Caller guarantees `allocator` is valid and `index` is within bounds.
        unsafe fn name_at(
            &self,
            allocator: *mut OrtAllocator,
            index: usize,
            is_input: bool,
            prefix: &str,
        ) -> Result<String, EngineError> {
            // SAFETY: `self.api` is valid for the lifetime of `self`.
            let api = unsafe { &*self.api };
            let mut raw: *mut c_char = ptr::null_mut();
            // SAFETY: `self.session` and `allocator` are valid; ORT writes an allocated C string.
            let st = unsafe {
                if is_input {
                    (api.session_get_input_name)(self.session, index, allocator, &mut raw)
                } else {
                    (api.session_get_output_name)(self.session, index, allocator, &mut raw)
                }
            };
            // SAFETY: `st` was returned by `session_get_{input,output}_name`.
            unsafe { check_status(api, st, prefix) }?;
            let name = if raw.is_null() {
                String::new()
            } else {
                // SAFETY: `raw` is a NUL-terminated string allocated by `allocator`.
                let s = unsafe { CStr::from_ptr(raw) }
                    .to_string_lossy()
                    .into_owned();
                // SAFETY: `raw` was allocated by `allocator` and is freed once here.
                let free_st = unsafe { (api.allocator_free)(allocator, raw.cast::<c_void>()) };
                // SAFETY: `free_st` was returned by `allocator_free`.
                unsafe { check_status(api, free_st, prefix) }?;
                s
            };
            Ok(name)
        }

        pub fn version(&self) -> &str {
            &self.version
        }

        pub fn input_name(&self) -> &str {
            self.input_name.to_str().unwrap_or("")
        }

        pub fn length_name(&self) -> Option<&str> {
            self.length_name.as_ref().and_then(|s| s.to_str().ok())
        }

        pub fn output_name(&self) -> &str {
            self.output_name.to_str().unwrap_or("")
        }

        /// Execute WeSpeaker inference over row-major `[1, num_frames, 80]` f32 features and
        /// return an L2-normalized embedding vector (or `Ok(None)` if degenerate).
        pub fn run_fbank(
            &self,
            fbank: &[f32],
            num_frames: usize,
        ) -> Result<Option<Vec<f32>>, EngineError> {
            const PREFIX: &str = "Speaker embedding inference failed: ";
            let expected = num_frames.saturating_mul(WESPEAKER_FBANK_BINS);
            if num_frames == 0 || fbank.len() != expected {
                return Err(EngineError::InvalidInput(format!(
                    "{PREFIX}expected {expected} fbank floats for {num_frames}x{WESPEAKER_FBANK_BINS}, got {}.",
                    fbank.len()
                )));
            }

            // SAFETY: `self.api` is valid for the lifetime of `self`.
            let api = unsafe { &*self.api };
            let mut input_guard = ValueListGuard {
                api,
                values: Vec::with_capacity(2),
            };

            let shape: [i64; 3] = [1, num_frames as i64, WESPEAKER_FBANK_BINS as i64];
            let mut features_val: *mut OrtValue = ptr::null_mut();
            // SAFETY: `fbank` remains live and immutable throughout `Run`; ORT's C API takes a
            // `*mut c_void` for read-only input tensors without writing to the buffer.
            let st = unsafe {
                (api.create_tensor_with_data_as_ort_value)(
                    self.memory,
                    fbank.as_ptr().cast_mut().cast::<c_void>(),
                    std::mem::size_of_val(fbank),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut features_val,
                )
            };
            // SAFETY: `st` was returned by `create_tensor_with_data_as_ort_value`.
            unsafe { check_status(api, st, PREFIX) }?;
            input_guard.values.push(features_val);

            let mut input_names: Vec<*const c_char> = vec![self.input_name.as_ptr()];
            let mut length_buf: [i64; 1] = [num_frames as i64];
            let length_shape: [i64; 1] = [1];
            if let Some(ref len_name) = self.length_name {
                let mut len_val: *mut OrtValue = ptr::null_mut();
                // SAFETY: `length_buf` lives past `Run()` and has shape `[1]` of `i64`.
                let st = unsafe {
                    (api.create_tensor_with_data_as_ort_value)(
                        self.memory,
                        length_buf.as_mut_ptr().cast::<c_void>(),
                        std::mem::size_of_val(&length_buf),
                        length_shape.as_ptr(),
                        length_shape.len(),
                        ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                        &mut len_val,
                    )
                };
                // SAFETY: `st` was returned by `create_tensor_with_data_as_ort_value`.
                unsafe { check_status(api, st, PREFIX) }?;
                input_guard.values.push(len_val);
                input_names.push(len_name.as_ptr());
            }

            let input_ptrs: Vec<*const OrtValue> =
                input_guard.values.iter().map(|&p| p.cast_const()).collect();
            let output_name_ptr = self.output_name.as_ptr();
            let mut output_guard = ValueListGuard {
                api,
                values: vec![ptr::null_mut()],
            };

            // SAFETY: All input/output name and value slices have matching lengths and remain
            // valid for the duration of `Run`.
            let st = unsafe {
                (api.run)(
                    self.session,
                    ptr::null(),
                    input_names.as_ptr(),
                    input_ptrs.as_ptr(),
                    input_ptrs.len(),
                    &output_name_ptr,
                    1,
                    output_guard.values.as_mut_ptr(),
                )
            };
            // SAFETY: `st` was returned by `run`.
            unsafe { check_status(api, st, PREFIX) }?;

            let out_val = output_guard.values[0];
            if out_val.is_null() {
                return Err(EngineError::Inference(format!(
                    "{PREFIX}ONNX Runtime returned a null output tensor."
                )));
            }

            let mut info_ptr: *mut OrtTensorTypeAndShapeInfo = ptr::null_mut();
            // SAFETY: `out_val` is a valid non-null output `OrtValue*`.
            let st =
                unsafe { (api.get_tensor_type_and_shape)(out_val.cast_const(), &mut info_ptr) };
            // SAFETY: `st` was returned by `get_tensor_type_and_shape`.
            unsafe { check_status(api, st, PREFIX) }?;
            let info_guard = TensorInfoGuard { api, raw: info_ptr };

            let mut elem_type: c_int = ONNX_TENSOR_ELEMENT_DATA_TYPE_UNDEFINED;
            // SAFETY: `info_guard.raw` is a valid `OrtTensorTypeAndShapeInfo*`.
            let st = unsafe { (api.get_tensor_element_type)(info_guard.raw, &mut elem_type) };
            // SAFETY: `st` was returned by `get_tensor_element_type`.
            unsafe { check_status(api, st, PREFIX) }?;

            let mut count = 0usize;
            // SAFETY: `info_guard.raw` is a valid `OrtTensorTypeAndShapeInfo*`.
            let st = unsafe { (api.get_tensor_shape_element_count)(info_guard.raw, &mut count) };
            // SAFETY: `st` was returned by `get_tensor_shape_element_count`.
            unsafe { check_status(api, st, PREFIX) }?;

            if count == 0 {
                return Ok(None);
            }

            let mut data_ptr: *mut c_void = ptr::null_mut();
            // SAFETY: `out_val` is a valid tensor `OrtValue*`.
            let st = unsafe { (api.get_tensor_mutable_data)(out_val, &mut data_ptr) };
            // SAFETY: `st` was returned by `get_tensor_mutable_data`.
            unsafe { check_status(api, st, PREFIX) }?;
            if data_ptr.is_null() {
                return Err(EngineError::Inference(format!(
                    "{PREFIX}output tensor buffer pointer was null."
                )));
            }

            let mut embedding = Vec::with_capacity(count);
            match elem_type {
                ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT => {
                    // SAFETY: ORT verified `count` `f32` elements reside at `data_ptr` while `out_val` is alive.
                    let slice =
                        unsafe { std::slice::from_raw_parts(data_ptr.cast::<f32>(), count) };
                    embedding.extend_from_slice(slice);
                }
                ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE => {
                    // SAFETY: ORT verified `count` `f64` elements reside at `data_ptr` while `out_val` is alive.
                    let slice =
                        unsafe { std::slice::from_raw_parts(data_ptr.cast::<f64>(), count) };
                    embedding.extend(slice.iter().map(|&v| v as f32));
                }
                other => {
                    return Err(EngineError::Inference(format!(
                        "{PREFIX}the model's output tensor type ({other}) is not floating point."
                    )));
                }
            }

            let sum_sq: f64 = embedding.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
            let norm = sum_sq.sqrt() as f32;
            if !norm.is_finite() || f64::from(norm) < 1e-8 {
                return Ok(None);
            }
            for v in &mut embedding {
                *v /= norm;
            }
            Ok(Some(embedding))
        }
    }
}

/// Safe dynamic ONNX Runtime WeSpeaker runtime loaded by explicit path via `libloading`.
pub struct OnnxWeSpeakerRuntime {
    session: ort_ffi::OrtWeSpeakerSession,
    model_path: PathBuf,
    available: AtomicBool,
}

impl OnnxWeSpeakerRuntime {
    /// Dynamically load ONNX Runtime from `onnxruntime_lib`, initialize a CPU `OrtSession` for
    /// `model_path`, and inspect its input/output tensor names.
    pub fn load(onnxruntime_lib: &Path, model_path: &Path) -> Result<Self, EngineError> {
        if !model_path.is_file() {
            return Err(EngineError::ModelMissing(format!(
                "WeSpeaker speaker model was not found at {}.",
                model_path.display()
            )));
        }
        let runtime = ort_ffi::load_ort_runtime(onnxruntime_lib)?;
        // SAFETY: `runtime` is `'static` (process-lifetime cached) and holds valid `api` & `env`.
        #[allow(unsafe_code)]
        let session = unsafe {
            ort_ffi::OrtWeSpeakerSession::create(
                runtime.api,
                runtime.env,
                runtime.version.clone(),
                model_path,
            )
        }?;
        Ok(Self {
            session,
            model_path: model_path.to_path_buf(),
            available: AtomicBool::new(true),
        })
    }

    #[must_use]
    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    #[must_use]
    pub fn input_name(&self) -> &str {
        self.session.input_name()
    }

    #[must_use]
    pub fn length_name(&self) -> Option<&str> {
        self.session.length_name()
    }

    #[must_use]
    pub fn output_name(&self) -> &str {
        self.session.output_name()
    }
}

impl OnnxEmbeddingBackend for OnnxWeSpeakerRuntime {
    fn embed_fbank(
        &self,
        fbank: &[f32],
        num_frames: usize,
    ) -> Result<Option<Vec<f32>>, EngineError> {
        if !self.available.load(Ordering::Acquire) {
            return Ok(None);
        }
        self.session.run_fbank(fbank, num_frames)
    }

    fn is_available(&self) -> bool {
        self.available.load(Ordering::Acquire)
    }

    fn runtime_version(&self) -> &str {
        self.session.version()
    }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::mem::{offset_of, size_of};
    use std::ptr;
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    use super::ort_ffi::*;
    use super::*;

    #[test]
    fn ort_api_table_slot_offsets_match_onnxruntime_c_api_header() {
        let ptr_sz = size_of::<*const c_void>();
        assert_eq!(offset_of!(OrtApiTable, get_error_message), 2 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, create_env), 3 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, create_session), 7 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, run), 9 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, create_session_options), 10 * ptr_sz);
        assert_eq!(
            offset_of!(OrtApiTable, set_intra_op_num_threads),
            24 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, set_inter_op_num_threads),
            25 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, session_get_input_count),
            30 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, session_get_output_count),
            31 * ptr_sz
        );
        assert_eq!(offset_of!(OrtApiTable, session_get_input_name), 36 * ptr_sz);
        assert_eq!(
            offset_of!(OrtApiTable, session_get_output_name),
            37 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, create_tensor_with_data_as_ort_value),
            49 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, get_tensor_mutable_data),
            51 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, get_tensor_element_type),
            60 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, get_tensor_shape_element_count),
            64 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, get_tensor_type_and_shape),
            65 * ptr_sz
        );
        assert_eq!(offset_of!(OrtApiTable, create_cpu_memory_info), 69 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, allocator_free), 76 * ptr_sz);
        assert_eq!(
            offset_of!(OrtApiTable, get_allocator_with_default_options),
            78 * ptr_sz
        );
        assert_eq!(offset_of!(OrtApiTable, release_env), 92 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, release_status), 93 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, release_memory_info), 94 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, release_session), 95 * ptr_sz);
        assert_eq!(offset_of!(OrtApiTable, release_value), 96 * ptr_sz);
        assert_eq!(
            offset_of!(OrtApiTable, release_tensor_type_and_shape_info),
            99 * ptr_sz
        );
        assert_eq!(
            offset_of!(OrtApiTable, release_session_options),
            100 * ptr_sz
        );
        assert_eq!(size_of::<OrtApiTable>(), 101 * ptr_sz);
    }

    // ---- In-process fake OrtApi C ABI harness ----

    struct FakeStatus {
        msg: CString,
    }

    struct FakeValue {
        elem_type: c_int,
        shape: Vec<i64>,
        f32_data: Vec<f32>,
        f64_data: Vec<f64>,
        i64_data: Vec<i64>,
    }

    struct FakeTensorInfo {
        elem_type: c_int,
        count: usize,
    }

    static LIVE_OPTIONS: AtomicUsize = AtomicUsize::new(0);
    static LIVE_SESSIONS: AtomicUsize = AtomicUsize::new(0);
    static LIVE_MEMINFO: AtomicUsize = AtomicUsize::new(0);
    static LIVE_VALUES: AtomicUsize = AtomicUsize::new(0);
    static LIVE_INFOS: AtomicUsize = AtomicUsize::new(0);
    static LIVE_STATUSES: AtomicUsize = AtomicUsize::new(0);
    static LAST_RUN_INPUTS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_OUTPUT_MODE: AtomicI32 = AtomicI32::new(0); // 0=f32(256), 1=f64(256), 2=run_err, 3=int64_err

    // SAFETY: Fake ORT C ABI callbacks below are invoked solely by our in-process unit test
    // through `OrtApiTable` with pointers allocated by these matching callbacks.
    unsafe extern "system" fn fake_get_error_message(status: *const OrtStatus) -> *const c_char {
        // SAFETY: `status` was boxed as `FakeStatus`.
        unsafe { (*(status.cast::<FakeStatus>())).msg.as_ptr() }
    }

    unsafe extern "system" fn fake_create_env(
        _level: c_int,
        _logid: *const c_char,
        out: *mut *mut OrtEnv,
    ) -> *mut OrtStatus {
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = std::ptr::dangling_mut::<OrtEnv>() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_create_session(
        _env: *const OrtEnv,
        _path: *const OrtChar,
        _opts: *const OrtSessionOptions,
        out: *mut *mut OrtSession,
    ) -> *mut OrtStatus {
        LIVE_SESSIONS.fetch_add(1, Ordering::SeqCst);
        let boxed = Box::into_raw(Box::new(1u8)).cast::<OrtSession>();
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = boxed };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_create_session_options(
        out: *mut *mut OrtSessionOptions,
    ) -> *mut OrtStatus {
        LIVE_OPTIONS.fetch_add(1, Ordering::SeqCst);
        let boxed = Box::into_raw(Box::new(1u8)).cast::<OrtSessionOptions>();
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = boxed };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_set_threads(
        _opts: *mut OrtSessionOptions,
        _n: c_int,
    ) -> *mut OrtStatus {
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_input_count(
        _session: *const OrtSession,
        out: *mut usize,
    ) -> *mut OrtStatus {
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = 2 };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_output_count(
        _session: *const OrtSession,
        out: *mut usize,
    ) -> *mut OrtStatus {
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = 2 };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_input_name(
        _session: *const OrtSession,
        index: usize,
        _alloc: *mut OrtAllocator,
        out: *mut *mut c_char,
    ) -> *mut OrtStatus {
        let name = if index == 0 { "feats" } else { "feats_len" };
        // SAFETY: `CString::into_raw` is freed by `fake_allocator_free`.
        unsafe { *out = CString::new(name).unwrap().into_raw() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_output_name(
        _session: *const OrtSession,
        index: usize,
        _alloc: *mut OrtAllocator,
        out: *mut *mut c_char,
    ) -> *mut OrtStatus {
        let name = if index == 0 { "logits" } else { "embs" };
        // SAFETY: `CString::into_raw` is freed by `fake_allocator_free`.
        unsafe { *out = CString::new(name).unwrap().into_raw() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_allocator_free(
        _alloc: *mut OrtAllocator,
        p: *mut c_void,
    ) -> *mut OrtStatus {
        if !p.is_null() {
            // SAFETY: `p` came from `CString::into_raw` in `fake_{input,output}_name`.
            unsafe { drop(CString::from_raw(p.cast::<c_char>())) };
        }
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_get_default_allocator(
        out: *mut *mut OrtAllocator,
    ) -> *mut OrtStatus {
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = std::ptr::dangling_mut::<OrtAllocator>() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_create_cpu_meminfo(
        _alloc_type: c_int,
        _mem_type: c_int,
        out: *mut *mut OrtMemoryInfo,
    ) -> *mut OrtStatus {
        LIVE_MEMINFO.fetch_add(1, Ordering::SeqCst);
        let boxed = Box::into_raw(Box::new(1u8)).cast::<OrtMemoryInfo>();
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = boxed };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_create_tensor(
        _info: *const OrtMemoryInfo,
        p_data: *mut c_void,
        p_data_len: usize,
        shape: *const i64,
        shape_len: usize,
        data_type: c_int,
        out: *mut *mut OrtValue,
    ) -> *mut OrtStatus {
        LIVE_VALUES.fetch_add(1, Ordering::SeqCst);
        // SAFETY: Caller passes valid `shape` of `shape_len` elements.
        let shape_vec = unsafe { std::slice::from_raw_parts(shape, shape_len) }.to_vec();
        let (f32_data, i64_data) = if data_type == ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT {
            let n = p_data_len / size_of::<f32>();
            // SAFETY: Caller passes valid `f32` buffer of `p_data_len` bytes.
            (
                unsafe { std::slice::from_raw_parts(p_data.cast::<f32>(), n) }.to_vec(),
                Vec::new(),
            )
        } else {
            let n = p_data_len / size_of::<i64>();
            // SAFETY: Caller passes valid `i64` buffer of `p_data_len` bytes.
            (
                Vec::new(),
                unsafe { std::slice::from_raw_parts(p_data.cast::<i64>(), n) }.to_vec(),
            )
        };
        let val = Box::new(FakeValue {
            elem_type: data_type,
            shape: shape_vec,
            f32_data,
            f64_data: Vec::new(),
            i64_data,
        });
        // SAFETY: Test passes a valid out-pointer.
        unsafe { *out = Box::into_raw(val).cast::<OrtValue>() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_run(
        _session: *mut OrtSession,
        _run_opts: *const OrtRunOptions,
        _input_names: *const *const c_char,
        inputs: *const *const OrtValue,
        input_len: usize,
        _output_names: *const *const c_char,
        _output_names_len: usize,
        outputs: *mut *mut OrtValue,
    ) -> *mut OrtStatus {
        LAST_RUN_INPUTS.store(input_len, Ordering::SeqCst);
        // Validate input tensor shape `[1, T, 80]` and optional length tensor `[1]`.
        // SAFETY: Caller passes `input_len` valid `OrtValue` pointers.
        let in0 = unsafe { &*((*inputs).cast::<FakeValue>()) };
        assert_eq!(in0.shape.len(), 3);
        assert_eq!(in0.shape[0], 1);
        assert_eq!(in0.shape[2], 80);
        if input_len == 2 {
            // SAFETY: `input_len == 2` guarantees `inputs.add(1)` is in bounds.
            let in1 = unsafe { &*((*inputs.add(1)).cast::<FakeValue>()) };
            assert_eq!(in1.shape, vec![1]);
            assert_eq!(in1.i64_data, vec![in0.shape[1]]);
        }

        let mode = FAKE_OUTPUT_MODE.load(Ordering::SeqCst);
        if mode == 2 {
            LIVE_STATUSES.fetch_add(1, Ordering::SeqCst);
            let st = Box::new(FakeStatus {
                msg: CString::new("simulated ORT run error").unwrap(),
            });
            return Box::into_raw(st).cast::<OrtStatus>();
        }

        LIVE_VALUES.fetch_add(1, Ordering::SeqCst);
        let out_val = match mode {
            0 => {
                let mut v = vec![0.0f32; 256];
                for (idx, slot) in v.iter_mut().enumerate() {
                    *slot = (idx as f32 + 1.0) * 0.5 + in0.f32_data[idx % in0.f32_data.len()];
                }
                FakeValue {
                    elem_type: ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    shape: vec![1, 256],
                    f32_data: v,
                    f64_data: Vec::new(),
                    i64_data: Vec::new(),
                }
            }
            1 => {
                let v: Vec<f64> = (0..256).map(|i| (i as f64 + 1.0) * 2.0).collect();
                FakeValue {
                    elem_type: ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE,
                    shape: vec![1, 256],
                    f32_data: Vec::new(),
                    f64_data: v,
                    i64_data: Vec::new(),
                }
            }
            _ => FakeValue {
                elem_type: ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                shape: vec![1, 4],
                f32_data: Vec::new(),
                f64_data: Vec::new(),
                i64_data: vec![1, 2, 3, 4],
            },
        };
        // SAFETY: Caller passes a valid 1-element `outputs` buffer.
        unsafe { *outputs = Box::into_raw(Box::new(out_val)).cast::<OrtValue>() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_get_type_and_shape(
        val: *const OrtValue,
        out: *mut *mut OrtTensorTypeAndShapeInfo,
    ) -> *mut OrtStatus {
        LIVE_INFOS.fetch_add(1, Ordering::SeqCst);
        // SAFETY: `val` is a boxed `FakeValue`.
        let fv = unsafe { &*(val.cast::<FakeValue>()) };
        let count = fv
            .f32_data
            .len()
            .max(fv.f64_data.len())
            .max(fv.i64_data.len());
        let info = Box::new(FakeTensorInfo {
            elem_type: fv.elem_type,
            count,
        });
        // SAFETY: Caller passes a valid out-pointer.
        unsafe { *out = Box::into_raw(info).cast::<OrtTensorTypeAndShapeInfo>() };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_get_elem_type(
        info: *const OrtTensorTypeAndShapeInfo,
        out: *mut c_int,
    ) -> *mut OrtStatus {
        // SAFETY: `info` is a boxed `FakeTensorInfo`.
        let fi = unsafe { &*(info.cast::<FakeTensorInfo>()) };
        // SAFETY: Caller passes a valid out-pointer.
        unsafe { *out = fi.elem_type };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_get_shape_count(
        info: *const OrtTensorTypeAndShapeInfo,
        out: *mut usize,
    ) -> *mut OrtStatus {
        // SAFETY: `info` is a boxed `FakeTensorInfo`.
        let fi = unsafe { &*(info.cast::<FakeTensorInfo>()) };
        // SAFETY: Caller passes a valid out-pointer.
        unsafe { *out = fi.count };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_get_mutable_data(
        val: *mut OrtValue,
        out: *mut *mut c_void,
    ) -> *mut OrtStatus {
        // SAFETY: `val` is a boxed `FakeValue`.
        let fv = unsafe { &mut *(val.cast::<FakeValue>()) };
        let ptr = match fv.elem_type {
            ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT => fv.f32_data.as_mut_ptr().cast::<c_void>(),
            ONNX_TENSOR_ELEMENT_DATA_TYPE_DOUBLE => fv.f64_data.as_mut_ptr().cast::<c_void>(),
            _ => fv.i64_data.as_mut_ptr().cast::<c_void>(),
        };
        // SAFETY: Caller passes a valid out-pointer.
        unsafe { *out = ptr };
        ptr::null_mut()
    }

    unsafe extern "system" fn fake_release_env(_env: *mut OrtEnv) {}

    unsafe extern "system" fn fake_release_status(st: *mut OrtStatus) {
        LIVE_STATUSES.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `st` was created by `Box::into_raw` of `FakeStatus`.
        unsafe { drop(Box::from_raw(st.cast::<FakeStatus>())) };
    }

    unsafe extern "system" fn fake_release_meminfo(m: *mut OrtMemoryInfo) {
        LIVE_MEMINFO.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `m` was created by `Box::into_raw` of `u8`.
        unsafe { drop(Box::from_raw(m.cast::<u8>())) };
    }

    unsafe extern "system" fn fake_release_session(s: *mut OrtSession) {
        LIVE_SESSIONS.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `s` was created by `Box::into_raw` of `u8`.
        unsafe { drop(Box::from_raw(s.cast::<u8>())) };
    }

    unsafe extern "system" fn fake_release_value(v: *mut OrtValue) {
        LIVE_VALUES.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `v` was created by `Box::into_raw` of `FakeValue`.
        unsafe { drop(Box::from_raw(v.cast::<FakeValue>())) };
    }

    unsafe extern "system" fn fake_release_info(i: *mut OrtTensorTypeAndShapeInfo) {
        LIVE_INFOS.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `i` was created by `Box::into_raw` of `FakeTensorInfo`.
        unsafe { drop(Box::from_raw(i.cast::<FakeTensorInfo>())) };
    }

    unsafe extern "system" fn fake_release_options(o: *mut OrtSessionOptions) {
        LIVE_OPTIONS.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: `o` was created by `Box::into_raw` of `u8`.
        unsafe { drop(Box::from_raw(o.cast::<u8>())) };
    }

    fn build_fake_api() -> OrtApiTable {
        OrtApiTable {
            _slot_0_1: [ptr::null(); 2],
            get_error_message: fake_get_error_message,
            create_env: fake_create_env,
            _slot_4_6: [ptr::null(); 3],
            create_session: fake_create_session,
            _slot_8: ptr::null(),
            run: fake_run,
            create_session_options: fake_create_session_options,
            _slot_11_23: [ptr::null(); 13],
            set_intra_op_num_threads: fake_set_threads,
            set_inter_op_num_threads: fake_set_threads,
            _slot_26_29: [ptr::null(); 4],
            session_get_input_count: fake_input_count,
            session_get_output_count: fake_output_count,
            _slot_32_35: [ptr::null(); 4],
            session_get_input_name: fake_input_name,
            session_get_output_name: fake_output_name,
            _slot_38_48: [ptr::null(); 11],
            create_tensor_with_data_as_ort_value: fake_create_tensor,
            _slot_50: ptr::null(),
            get_tensor_mutable_data: fake_get_mutable_data,
            _slot_52_59: [ptr::null(); 8],
            get_tensor_element_type: fake_get_elem_type,
            _slot_61_63: [ptr::null(); 3],
            get_tensor_shape_element_count: fake_get_shape_count,
            get_tensor_type_and_shape: fake_get_type_and_shape,
            _slot_66_68: [ptr::null(); 3],
            create_cpu_memory_info: fake_create_cpu_meminfo,
            _slot_70_75: [ptr::null(); 6],
            allocator_free: fake_allocator_free,
            _slot_77: ptr::null(),
            get_allocator_with_default_options: fake_get_default_allocator,
            _slot_79_91: [ptr::null(); 13],
            release_env: fake_release_env,
            release_status: fake_release_status,
            release_memory_info: fake_release_meminfo,
            release_session: fake_release_session,
            release_value: fake_release_value,
            _slot_97_98: [ptr::null(); 2],
            release_tensor_type_and_shape_info: fake_release_info,
            release_session_options: fake_release_options,
        }
    }

    #[test]
    fn ort_wespeaker_session_runs_inference_normalizes_and_releases_all_handles() {
        let api = Box::new(build_fake_api());
        let env = std::ptr::dangling_mut::<OrtEnv>();

        // SAFETY: `api` outlives `session` within this test scope.
        let session = unsafe {
            OrtWeSpeakerSession::create(
                &*api,
                env,
                "1.29.0-fake".to_owned(),
                Path::new("wespeaker.onnx"),
            )
        }
        .expect("create fake ORT session");

        assert_eq!(session.input_name(), "feats");
        assert_eq!(session.length_name(), Some("feats_len"));
        assert_eq!(session.output_name(), "embs");
        assert_eq!(session.version(), "1.29.0-fake");
        assert_eq!(LIVE_OPTIONS.load(Ordering::SeqCst), 0);

        let fbank = vec![0.25f32; 12 * WESPEAKER_FBANK_BINS];

        // 1. Float32 256-dim embedding output -> L2 normalized.
        FAKE_OUTPUT_MODE.store(0, Ordering::SeqCst);
        let emb_f32 = session
            .run_fbank(&fbank, 12)
            .expect("f32 run")
            .expect("non-empty f32 embedding");
        assert_eq!(emb_f32.len(), 256);
        assert_eq!(LAST_RUN_INPUTS.load(Ordering::SeqCst), 2);
        let norm: f32 = emb_f32.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "expected unit norm, got {norm}");

        // 2. Float64 256-dim output converted to L2-normalized f32.
        FAKE_OUTPUT_MODE.store(1, Ordering::SeqCst);
        let emb_f64 = session
            .run_fbank(&fbank, 12)
            .expect("f64 run")
            .expect("non-empty f64 embedding");
        assert_eq!(emb_f64.len(), 256);
        let norm64: f32 = emb_f64.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!((norm64 - 1.0).abs() < 1e-5);

        // 3. ORT error status propagates cleanly and releases OrtStatus.
        FAKE_OUTPUT_MODE.store(2, Ordering::SeqCst);
        let err = session
            .run_fbank(&fbank, 12)
            .expect_err("ORT error must fail");
        assert!(err.to_string().contains("simulated ORT run error"));

        // 4. Non-floating-point output tensor is rejected cleanly.
        FAKE_OUTPUT_MODE.store(3, Ordering::SeqCst);
        let err = session
            .run_fbank(&fbank, 12)
            .expect_err("non-float output must fail");
        assert!(err.to_string().contains("not floating point"));

        // 5. Bad feature shape is rejected before touching ORT.
        let bad = session
            .run_fbank(&[0.0; 10], 1)
            .expect_err("wrong bin count must fail");
        assert!(bad.to_string().contains("expected 80"));

        drop(session);
        assert_eq!(LIVE_SESSIONS.load(Ordering::SeqCst), 0);
        assert_eq!(LIVE_MEMINFO.load(Ordering::SeqCst), 0);
        assert_eq!(LIVE_VALUES.load(Ordering::SeqCst), 0);
        assert_eq!(LIVE_INFOS.load(Ordering::SeqCst), 0);
        assert_eq!(LIVE_STATUSES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn load_rejects_missing_model_and_missing_library() {
        let missing_model = OnnxWeSpeakerRuntime::load(
            Path::new("/nonexistent/onnxruntime.dll"),
            Path::new("/nonexistent/wespeaker.onnx"),
        );
        assert!(missing_model.is_err());

        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_model = tmp.path().join("wespeaker.onnx");
        std::fs::write(&fake_model, b"stub-model").expect("write model");
        let missing_lib =
            OnnxWeSpeakerRuntime::load(Path::new("/nonexistent/onnxruntime.dll"), &fake_model);
        assert!(missing_lib.is_err());
    }

    #[test]
    #[ignore = "requires ONNX Runtime and WeSpeaker model"]
    fn live_onnx_wespeaker_smoke() {
        // This fixture supplies synthetic filter-bank frames without opening
        // a device. A missing model should never be counted as a passing run.
        let lib =
            std::env::var_os("OPENWHISPER_TEST_ORT_LIB").expect("set OPENWHISPER_TEST_ORT_LIB");
        let model = std::env::var_os("OPENWHISPER_TEST_WESPEAKER_ONNX")
            .expect("set OPENWHISPER_TEST_WESPEAKER_ONNX");
        let rt = OnnxWeSpeakerRuntime::load(Path::new(&lib), Path::new(&model))
            .expect("load live ONNX Runtime + WeSpeaker");
        let fbank = vec![0.1f32; 100 * WESPEAKER_FBANK_BINS];
        let emb = rt
            .embed_fbank(&fbank, 100)
            .expect("live embed")
            .expect("non-empty embedding");
        assert!(!emb.is_empty());
    }
}
