//! Read the first NVIDIA card once per process, as in services/system/gpu_info.py.
//! No CUDA context, inference runtime, or helper process is needed.
use ow_core::NvidiaGpu;

pub fn nvidia_gpu() -> Option<&'static NvidiaGpu> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        static GPU: std::sync::OnceLock<Option<NvidiaGpu>> = std::sync::OnceLock::new();
        GPU.get_or_init(nvml::probe).as_ref()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

#[cfg(any(windows, target_os = "linux"))]
#[allow(unsafe_code)]
mod nvml {
    use super::NvidiaGpu;
    use libloading::Library;
    use std::ffi::{c_char, c_int, c_uint, c_void};

    type Device = *mut c_void;
    type Status = c_int;
    type Control = unsafe extern "C" fn() -> Status;
    type ByIndex = unsafe extern "C" fn(c_uint, *mut Device) -> Status;
    type Name = unsafe extern "C" fn(Device, *mut c_char, c_uint) -> Status;
    type MemoryInfo = unsafe extern "C" fn(Device, *mut Memory) -> Status;
    type Capability = unsafe extern "C" fn(Device, *mut c_int, *mut c_int) -> Status;

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        total: u64,
        free: u64,
        used: u64,
    }

    fn driver() -> Option<Library> {
        // SAFETY: Load only the driver from the system loader or NVIDIA's
        // installation directory. Never search the working directory on Windows.
        #[cfg(windows)]
        for (root, relative) in [
            ("SystemRoot", r"System32\nvml.dll"),
            ("ProgramFiles", r"NVIDIA Corporation\NVSMI\nvml.dll"),
        ] {
            if let Some(dir) = std::env::var_os(root) {
                let path = std::path::PathBuf::from(dir).join(relative);
                if path.is_absolute()
                    && let Ok(lib) = unsafe { Library::new(path) }
                {
                    return Some(lib);
                }
            }
        }
        #[cfg(target_os = "linux")]
        for name in ["libnvidia-ml.so.1", "libnvidia-ml.so"] {
            if let Ok(lib) = unsafe { Library::new(name) } {
                return Some(lib);
            }
        }
        None
    }

    pub(super) fn probe() -> Option<NvidiaGpu> {
        let lib = driver()?;
        // SAFETY: The NVML init/shutdown ABI takes no arguments. Resolve
        // shutdown before init and balance every successful initialization.
        unsafe {
            let init = lib
                .get::<Control>(b"nvmlInit_v2")
                .or_else(|_| lib.get(b"nvmlInit"))
                .ok()?;
            let shutdown = lib.get::<Control>(b"nvmlShutdown").ok()?;
            if init() != 0 {
                return None;
            }
            let result = first_device(&lib);
            shutdown();
            result
        }
    }

    fn first_device(lib: &Library) -> Option<NvidiaGpu> {
        // SAFETY: These signatures match nvml.h, including the original
        // nvmlMemory_t for the unversioned memory query. Buffers and the library
        // outlive all calls. A missing card or driver is a normal CPU-only host.
        unsafe {
            let by_index = lib
                .get::<ByIndex>(b"nvmlDeviceGetHandleByIndex_v2")
                .or_else(|_| lib.get(b"nvmlDeviceGetHandleByIndex"))
                .ok()?;
            let name = lib.get::<Name>(b"nvmlDeviceGetName").ok()?;
            let memory = lib.get::<MemoryInfo>(b"nvmlDeviceGetMemoryInfo").ok()?;
            let mut device = std::ptr::null_mut();
            let mut bytes = [0_u8; 96];
            let mut info = Memory::default();
            if by_index(0, &mut device) != 0
                || device.is_null()
                || name(device, bytes.as_mut_ptr().cast(), bytes.len() as u32) != 0
                || memory(device, &mut info) != 0
            {
                return None;
            }
            let (mut major, mut minor) = (0, 0);
            let capability = lib
                .get::<Capability>(b"nvmlDeviceGetCudaComputeCapability")
                .ok()
                .filter(|query| query(device, &mut major, &mut minor) == 0)
                .map(|_| (major as u32, minor as u32));
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            Some(NvidiaGpu::new(
                String::from_utf8_lossy(&bytes[..end]).trim(),
                info.total >> 20,
                capability,
            ))
        }
    }
}
