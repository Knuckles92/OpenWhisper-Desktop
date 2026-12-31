//! The asynchronous libpulse API is driven from one owner thread. No native
//! callback, pointer or borrowed buffer crosses a Rust thread boundary.
#![allow(unsafe_code)]

use super::{Fragment, RATE, Reader, Request};
use libloading::Library;
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    ptr, slice,
    sync::OnceLock,
};

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}
#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

type Handle = *mut c_void;

// Function names and signatures follow pulse/mainloop.h, context.h and stream.h.
// Keep the library loaded while any of these copied function pointers exist.
macro_rules! pulse_api {
    ($($name:ident($($arg:ty),*) $(-> $result:ty)?;)+) => {
        struct Api{
            _library:Library,
            $($name:unsafe extern "C" fn($($arg),*) $(-> $result)?,)+
        }
        impl Api {
            fn load()->Result<Self,libloading::Error>{
                // SAFETY: load the PulseAudio client ABI by its stable system
                // soname. The declarations below are the corresponding C ABI.
                unsafe {
                    let library=Library::new("libpulse.so.0")?;
                    Ok(Self{
                        $($name:*library.get(concat!(stringify!($name),"\0").as_bytes())?,)+
                        _library:library,
                    })
                }
            }
        }
    };
}

pulse_api! {
    pa_mainloop_new()->Handle;
    pa_mainloop_get_api(Handle)->Handle;
    pa_mainloop_iterate(Handle,c_int,*mut c_int)->c_int;
    pa_mainloop_free(Handle);
    pa_context_new(Handle,*const c_char)->Handle;
    pa_context_connect(Handle,*const c_char,u32,*const c_void)->c_int;
    pa_context_get_state(Handle)->c_int;
    pa_context_get_server_protocol_version(Handle)->u32;
    pa_context_disconnect(Handle);
    pa_context_unref(Handle);
    pa_stream_new(Handle,*const c_char,*const SampleSpec,*const super::ChannelMap)->Handle;
    pa_stream_connect_record(Handle,*const c_char,*const BufferAttr,u32)->c_int;
    pa_stream_get_state(Handle)->c_int;
    pa_stream_get_device_name(Handle)->*const c_char;
    pa_stream_peek(Handle,*mut *const c_void,*mut usize)->c_int;
    pa_stream_drop(Handle)->c_int;
    pa_stream_disconnect(Handle)->c_int;
    pa_stream_unref(Handle);
}

fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Api> = OnceLock::new();
    if let Some(api) = API.get() {
        return Ok(api);
    }
    let loaded = Api::load().map_err(|err| format!("Cannot load libpulse.so.0: {err}"))?;
    Ok(API.get_or_init(|| loaded))
}

pub(super) fn available() -> bool {
    api().is_ok()
}

pub(super) struct Connection {
    api: &'static Api,
    mainloop: Handle,
    context: Handle,
    stream: Handle,
    request: Request,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // SAFETY: non-null handles are owned in creation order by this
        // thread. Tear down dependants first, even on a partial open.
        unsafe {
            if !self.stream.is_null() {
                (self.api.pa_stream_disconnect)(self.stream);
                (self.api.pa_stream_unref)(self.stream);
            }
            if !self.context.is_null() {
                (self.api.pa_context_disconnect)(self.context);
                (self.api.pa_context_unref)(self.context);
            }
            if !self.mainloop.is_null() {
                (self.api.pa_mainloop_free)(self.mainloop);
            }
        }
    }
}

impl Connection {
    pub(super) fn connect(request: &Request) -> Result<Self, String> {
        let api = api()?;
        let mut connection = Self {
            api,
            mainloop: ptr::null_mut(),
            context: ptr::null_mut(),
            stream: ptr::null_mut(),
            request: request.clone(),
        };
        // SAFETY: all pointers are checked before use. The context is
        // disconnected before destroying the API's parent main loop.
        unsafe {
            connection.mainloop = (api.pa_mainloop_new)();
            if connection.mainloop.is_null() {
                return Err("Could not initialize PulseAudio.".into());
            }
            let event_api = (api.pa_mainloop_get_api)(connection.mainloop);
            if event_api.is_null() {
                return Err("No PulseAudio event API.".into());
            }
            connection.context = (api.pa_context_new)(event_api, c"RustyWhisper".as_ptr());
            const NO_AUTOSPAWN: u32 = 1;
            if connection.context.is_null()
                || (api.pa_context_connect)(
                    connection.context,
                    ptr::null(),
                    NO_AUTOSPAWN,
                    ptr::null(),
                ) < 0
            {
                return Err("Could not connect to the audio server.".into());
            }
        }
        Ok(connection)
    }

    fn record(&mut self) -> Result<(), String> {
        const FLOAT32LE: c_int = 5;
        let spec = SampleSpec {
            format: FLOAT32LE,
            rate: RATE,
            channels: self.request.channels as u8,
        };
        let attr = BufferAttr {
            maxlength: u32::MAX,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: self.request.fragment_bytes,
        };
        // SAFETY: the context has reported READY. libpulse copies the name,
        // sample spec and recording attributes during stream creation.
        unsafe {
            // The no-move bit was added in protocol 12 and adjusted latency in 13.
            let version = (self.api.pa_context_get_server_protocol_version)(self.context);
            if version < 13 || version == u32::MAX {
                return Err("The server cannot pin a monitor.".into());
            }
            self.stream = (self.api.pa_stream_new)(
                self.context,
                c"System audio".as_ptr(),
                &spec,
                &self.request.map,
            );
            if self.stream.is_null()
                || (self.api.pa_stream_connect_record)(
                    self.stream,
                    self.request.monitor.as_ptr(),
                    &attr,
                    self.request.flags,
                ) < 0
            {
                return Err("The audio server refused the pinned monitor.".into());
            }
        }
        Ok(())
    }
}

impl Reader for Connection {
    fn peek(&mut self) -> Result<Option<Fragment<'_>>, String> {
        const CONTEXT_READY: c_int = 4;
        const STREAM_READY: c_int = 2;
        let mut exit = 0;
        // SAFETY: the live mainloop, context and optional stream belong to
        // this thread. iterate(block=0) pumps events without blocking stop.
        unsafe {
            if (self.api.pa_mainloop_iterate)(self.mainloop, 0, &mut exit) < 0 {
                return Err("The PulseAudio event loop ended.".into());
            }
            match (self.api.pa_context_get_state)(self.context) {
                0..=3 => return Ok(None),
                CONTEXT_READY => {}
                _ => return Err("The audio server disconnected.".into()),
            }
            if self.stream.is_null() {
                self.record()?;
                return Ok(None);
            }
            match (self.api.pa_stream_get_state)(self.stream) {
                0 | 1 => return Ok(None),
                STREAM_READY => {}
                _ => return Err("The selected output monitor disconnected.".into()),
            }
            let name = (self.api.pa_stream_get_device_name)(self.stream);
            if name.is_null() {
                return Err("The audio server did not identify the monitor.".into());
            }
            let source = CStr::from_ptr(name);
            let mut data = ptr::null();
            let mut len = 0;
            if (self.api.pa_stream_peek)(self.stream, &mut data, &mut len) < 0 {
                return Err("Cannot read the selected output monitor.".into());
            }
            if len == 0 {
                return Ok(None);
            }
            // SAFETY: the name and fragment are borrowed from the live stream
            // until the next event or drop. The mutable borrow prevents both
            // while the slice is in use. Null data denotes a hole.
            let data = if data.is_null() {
                None
            } else {
                if len > isize::MAX as usize {
                    return Err("Invalid monitor buffer size.".into());
                }
                Some(slice::from_raw_parts(data.cast::<u8>(), len))
            };
            Ok(Some(Fragment { source, data, len }))
        }
    }

    fn discard(&mut self) -> Result<(), String> {
        // SAFETY: worker calls exactly once after a successful nonempty peek.
        if unsafe { (self.api.pa_stream_drop)(self.stream) } < 0 {
            return Err("Failed to release the audio monitor fragment.".into());
        }
        Ok(())
    }
}
