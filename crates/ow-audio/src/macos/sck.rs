//! macOS 13+ ScreenCaptureKit bridge. Load the system framework lazily so a
//! missing framework does not prevent launch on older versions of macOS.
#![allow(unsafe_code)]

use super::{AudioStreamBasicDescription, Packet, RATE};
use block2::RcBlock;
use objc2::{
    AnyThread, DefinedClass, define_class,
    encode::{Encode, Encoding, RefEncode},
    extern_protocol, msg_send,
    rc::{Allocated, Retained, Weak, autoreleasepool},
    runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol},
};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
use std::{
    ffi::{CStr, c_void},
    ptr,
    sync::mpsc::{self, SyncSender},
    time::{Duration, Instant},
};

const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);
const AUDIO: isize = 1; // SCStreamOutputTypeAudio (NSInteger)

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: Apple's CMTime is a C struct of these four integer fields in this order.
unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

#[repr(C)]
struct SampleBuffer {
    _opaque: [u8; 0],
}

// SAFETY: CMSampleBufferRef is only passed by its opaque CoreMedia pointer.
unsafe impl RefEncode for SampleBuffer {
    const ENCODING_REF: Encoding =
        Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetFormatDescription(sample: *const SampleBuffer) -> *const c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(
        format: *const c_void,
    ) -> *const AudioStreamBasicDescription;
    fn CMSampleBufferGetDataBuffer(sample: *const SampleBuffer) -> *const c_void;
    fn CMBlockBufferGetDataLength(data: *const c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(
        data: *const c_void,
        offset: usize,
        len: usize,
        output: *mut c_void,
    ) -> i32;
    fn CMSampleBufferGetPresentationTimeStamp(sample: *const SampleBuffer) -> CMTime;
    fn CMClockGetHostTimeClock() -> *const c_void;
    fn CMClockGetTime(clock: *const c_void) -> CMTime;
    fn CMTimeGetSeconds(time: CMTime) -> f64;
}

unsafe fn packet(sample: *const SampleBuffer) -> Option<Packet> {
    if sample.is_null() {
        return None;
    }
    // SAFETY: SCStream owns the sample and its borrowed format and data buffer
    // until the output callback returns. Copy the bytes into aligned Rust storage.
    unsafe {
        let format = CMSampleBufferGetFormatDescription(sample);
        if format.is_null() {
            return None;
        }
        let desc = CMAudioFormatDescriptionGetStreamBasicDescription(format).as_ref()?;
        if desc.float_rate() != Some(RATE) {
            return None;
        }
        let data = CMSampleBufferGetDataBuffer(sample);
        if data.is_null() {
            return None;
        }
        let bytes = CMBlockBufferGetDataLength(data);
        if bytes == 0
            || bytes > 2 * RATE as usize * size_of::<f32>()
            || !bytes.is_multiple_of(size_of::<f32>())
        {
            return None;
        }
        let mut samples = vec![0f32; bytes / size_of::<f32>()];
        if CMBlockBufferCopyDataBytes(data, 0, bytes, samples.as_mut_ptr().cast()) != 0 {
            return None;
        }
        Some(Packet {
            samples,
            channels: desc.channels,
            planar: desc.planar(),
            pts: CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sample)),
            host_seconds: CMTimeGetSeconds(CMClockGetTime(CMClockGetHostTimeClock())),
            received: Instant::now(),
        })
    }
}

extern_protocol!(
    /// # Safety
    /// Implementors must follow SCStreamOutput's Objective-C callback signature
    /// and finish using the borrowed CMSampleBuffer before returning.
    #[allow(clippy::missing_safety_doc)] // objc2 rewrites doc attributes on expansion.
    unsafe trait SCStreamOutput: NSObjectProtocol {}
);

define_class!(
    // SAFETY: NSObject allows subclasses. The ivar is a thread-safe bounded sender.
    #[unsafe(super(NSObject))]
    #[name = "OpenWhisperSystemAudioOutput"]
    #[ivars = SyncSender<Packet>]
    struct Output;

    // SAFETY: NSObject provides all inherited methods.
    unsafe impl NSObjectProtocol for Output {}
    // SAFETY: callback follows SCStreamOutput's CMSampleBufferRef and NSInteger ABI.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn deliver(&self, _stream: &AnyObject, sample: *const SampleBuffer, kind: isize) {
            if kind == AUDIO {
                // SAFETY: this selector supplies a live audio sample for the callback duration.
                if let Some(block) = unsafe { packet(sample) } {
                    let _ = self.ivars().try_send(block);
                }
            }
        }
    }
);

fn class(name: &CStr) -> Result<&'static AnyClass, String> {
    AnyClass::get(name).ok_or_else(|| format!("ScreenCaptureKit class {name:?} is unavailable."))
}

fn error_message(err: *mut NSError) -> Option<String> {
    // SAFETY: the framework owns the optional NSError throughout the completion block.
    unsafe { err.as_ref().map(|e| e.localizedDescription().to_string()) }
}

// SCDisplay is an immutable description. Retain it while moving it from the
// framework's completion queue to the single thread configuring the stream.
struct Display(Retained<AnyObject>);
// SAFETY: the wrapper is only constructed from SCShareableContent.displays.
unsafe impl Send for Display {}

fn first_display() -> Result<Display, String> {
    let (send, receive) = mpsc::channel();
    let done = RcBlock::new(move |content: *mut AnyObject, error: *mut NSError| {
        let result = if let Some(reason) = error_message(error) {
            Err(reason)
        } else if content.is_null() {
            Err("ScreenCaptureKit returned no shareable content.".into())
        } else {
            // SAFETY: a successful SCShareableContent query provides an NSArray of SCDisplay.
            let displays: Retained<NSArray<AnyObject>> = unsafe { msg_send![content, displays] };
            displays
                .firstObject()
                .map(Display)
                .ok_or_else(|| "No shareable display was found.".into())
        };
        let _ = send.send(result);
    });
    let shareable = class(c"SCShareableContent")?;
    // SAFETY: the completion block has the SCShareableContent*, NSError* signature.
    unsafe {
        let _: () = msg_send![shareable, getShareableContentWithCompletionHandler: &*done];
    }
    receive
        .recv_timeout(START_TIMEOUT)
        .map_err(|_| "ScreenCaptureKit content query timed out.".to_string())?
}

pub(super) struct Session {
    stream: Retained<AnyObject>,
    output: Retained<Output>,
}

impl Drop for Session {
    fn drop(&mut self) {
        autoreleasepool(|_| {
            let (send, receive) = mpsc::channel();
            let done = RcBlock::new(move |_: *mut NSError| {
                let _ = send.send(());
            });
            // SAFETY: both objects are retained. Detach the audio sink first and
            // let the system retain the completion block even if the wait expires.
            unsafe {
                let _: bool = msg_send![&*self.stream, removeStreamOutput: &*self.output,
                    type: AUDIO, error: ptr::null_mut::<*mut NSError>()];
                let _: () = msg_send![&*self.stream, stopCaptureWithCompletionHandler: &*done];
            }
            let _ = receive.recv_timeout(STOP_TIMEOUT);
        });
    }
}

pub(super) fn begin(
    sender: SyncSender<Packet>,
    include_app_audio: bool,
) -> Result<Session, String> {
    autoreleasepool(|_| {
        let path = NSString::from_str("/System/Library/Frameworks/ScreenCaptureKit.framework");
        let bundle = NSBundle::bundleWithPath(&path).ok_or("ScreenCaptureKit is unavailable.")?;
        // SAFETY: only Apple's system framework at the fixed path above is loaded.
        if !unsafe { bundle.load() } {
            return Err("Could not load ScreenCaptureKit.".into());
        }
        let display = first_display()?;
        let filter = class(c"SCContentFilter")?;
        let config = class(c"SCStreamConfiguration")?;
        let stream = class(c"SCStream")?;
        let empty = NSArray::<AnyObject>::new();
        let output = Output::alloc().set_ivars(sender);
        // SAFETY: all selectors below are macOS 13 ScreenCaptureKit APIs. Dimensions
        // use NSUInteger, audio parameters NSInteger and flags Objective-C BOOL.
        // A display filter is required, but we attach only the audio stream output.
        let session = unsafe {
            let output: Retained<Output> = msg_send![super(output), init];
            let filter: Allocated<AnyObject> = msg_send![filter, alloc];
            let filter: Retained<AnyObject> =
                msg_send![filter, initWithDisplay: &*display.0, excludingWindows: &*empty];
            let config: Retained<AnyObject> = msg_send![config, new];
            let _: () = msg_send![&*config, setWidth: 2usize];
            let _: () = msg_send![&*config, setHeight: 2usize];
            let interval = CMTime {
                value: 1,
                timescale: 1,
                flags: 1,
                epoch: 0,
            };
            let _: () = msg_send![&*config, setMinimumFrameInterval: interval];
            let _: () = msg_send![&*config, setCapturesAudio: true];
            let _: () = msg_send![&*config, setSampleRate: RATE as isize];
            let _: () = msg_send![&*config, setChannelCount: 2isize];
            let _: () = msg_send![&*config, setExcludesCurrentProcessAudio: !include_app_audio];
            let stream: Allocated<AnyObject> = msg_send![stream, alloc];
            let stream: Retained<AnyObject> = msg_send![stream, initWithFilter: &*filter,
                configuration: &*config, delegate: None::<&AnyObject>];
            let ok: bool = msg_send![&*stream, addStreamOutput: &*output, type: AUDIO,
                sampleHandlerQueue: None::<&AnyObject>, error: ptr::null_mut::<*mut NSError>()];
            if !ok {
                return Err("Could not attach the system audio output.".into());
            }
            Session { stream, output }
        };

        // Some launch failures call the completion block synchronously.
        let (send, receive) = mpsc::channel();
        let pending = Weak::from_retained(&session.stream);
        let started = RcBlock::new(move |error: *mut NSError| {
            let result = error_message(error).map_or(Ok(()), Err);
            if send.send(result).is_err()
                && error.is_null()
                && let Some(stream) = pending.load()
            {
                // SAFETY: a late successful start must be stopped even if the
                // initial timeout already requested stop during startup.
                let done = RcBlock::new(|_: *mut NSError| {});
                unsafe {
                    let _: () = msg_send![&*stream, stopCaptureWithCompletionHandler: &*done];
                }
            }
        });
        // SAFETY: SCStream retains the supplied NSError completion block.
        unsafe {
            let _: () = msg_send![&*session.stream, startCaptureWithCompletionHandler: &*started];
        }
        receive
            .recv_timeout(START_TIMEOUT)
            .map_err(|_| "ScreenCaptureKit start timed out.")??;
        Ok(session)
    })
}
