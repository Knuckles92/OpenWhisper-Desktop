//! System Audio Recording Only via Core Audio Process Taps on macOS 14.2+.
//! Only the two new tap symbols are optional. Earlier macOS releases can
//! still start the app and fall back to the ScreenCaptureKit bridge.
#![allow(unsafe_code)]

use super::{AudioStreamBasicDescription, Packet, RATE, buffers};
use block2::RcBlock;
use objc2::{
    msg_send,
    rc::{Allocated, Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
};
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};
use std::{ffi::c_void, ptr, sync::mpsc::SyncSender};

type Create = unsafe extern "C" fn(*const AnyObject, *mut u32) -> i32;
type Destroy = unsafe extern "C" fn(u32) -> i32;

struct Api {
    class: &'static AnyClass,
    create: Create,
    destroy: Destroy,
}

fn api() -> Option<Api> {
    // SAFETY: CoreAudio is already linked by this module. Resolve only the
    // macOS 14.2 entry points, with their AudioHardware.h C signatures.
    unsafe {
        let create = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"AudioHardwareCreateProcessTap".as_ptr(),
        );
        let destroy = libc::dlsym(
            libc::RTLD_DEFAULT,
            c"AudioHardwareDestroyProcessTap".as_ptr(),
        );
        if create.is_null() || destroy.is_null() {
            return None;
        }
        Some(Api {
            class: AnyClass::get(c"CATapDescription")?,
            create: std::mem::transmute::<*mut c_void, Create>(create),
            destroy: std::mem::transmute::<*mut c_void, Destroy>(destroy),
        })
    }
}

pub(super) fn available() -> bool {
    api().is_some()
}

#[repr(C)]
struct Property {
    selector: u32,
    scope: u32,
    element: u32,
}

type IoProc = *mut c_void;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyData(
        object: u32,
        property: *const Property,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioHardwareCreateAggregateDevice(description: *const c_void, device: *mut u32) -> i32;
    fn AudioHardwareDestroyAggregateDevice(device: u32) -> i32;
    fn AudioDeviceCreateIOProcIDWithBlock(
        io: *mut IoProc,
        device: u32,
        queue: *const c_void,
        callback: *const c_void,
    ) -> i32;
    fn AudioDeviceStart(device: u32, io: IoProc) -> i32;
    fn AudioDeviceStop(device: u32, io: IoProc) -> i32;
    fn AudioDeviceDestroyIOProcID(device: u32, io: IoProc) -> i32;
    fn AudioGetCurrentHostTime() -> u64;
    fn AudioConvertHostTimeToNanos(host: u64) -> u64;
}

fn process_object() -> Option<u32> {
    let pid = std::process::id();
    let property = Property {
        selector: u32::from_be_bytes(*b"id2p"),
        scope: u32::from_be_bytes(*b"glob"),
        element: 0,
    };
    let mut result = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: system object 1 translates a pid_t qualifier to an AudioObjectID.
    let status = unsafe {
        AudioObjectGetPropertyData(
            1,
            &property,
            size,
            ptr::from_ref(&pid).cast(),
            &mut size,
            ptr::from_mut(&mut result).cast(),
        )
    };
    (status == 0 && size == 4 && result != 0).then_some(result)
}

fn format(id: u32, selector: [u8; 4], scope: [u8; 4]) -> Option<AudioStreamBasicDescription> {
    let property = Property {
        selector: u32::from_be_bytes(selector),
        scope: u32::from_be_bytes(scope),
        element: 0,
    };
    let mut value = AudioStreamBasicDescription::default();
    let mut size = size_of::<AudioStreamBasicDescription>() as u32;
    // SAFETY: tfmt (tap) and sfmt (device input) are ASBD-valued properties.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            &property,
            0,
            ptr::null(),
            &mut size,
            ptr::from_mut(&mut value).cast(),
        )
    };
    (status == 0
        && size as usize == size_of::<AudioStreamBasicDescription>()
        && value.sample_rate > 0.)
        .then_some(value)
}

type Dictionary = NSDictionary<NSString, AnyObject>;

fn aggregate(name: &NSString, tap_uid: &NSString) -> Retained<Dictionary> {
    let yes = NSNumber::new_bool(true);
    let no = NSNumber::new_bool(false);
    let key = NSString::from_str;
    let tap = Dictionary::from_slices(&[&*key("uid"), &*key("drift")], &[tap_uid, &yes]);
    let taps = NSArray::from_retained_slice(&[tap]);
    let uid = key(&format!(
        "tech.fiorilabs.openwhisper.tap.{}",
        uuid::Uuid::new_v4()
    ));
    Dictionary::from_slices(
        &[
            &*key("name"),
            &*key("uid"),
            &*key("private"),
            &*key("stacked"),
            &*key("tapautostart"),
            &*key("taps"),
        ],
        &[name, &uid, &yes, &no, &yes, &taps],
    )
}

/// The owner is confined to one worker. A failure at any stage unwinds the
/// resources already created in reverse order, including partial startup.
pub(super) struct Session {
    tap: u32,
    device: u32,
    io: IoProc,
    destroy: Destroy,
    description: Retained<AnyObject>,
    aggregate: Retained<Dictionary>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: every nonzero handle belongs exclusively to this session.
        // Core Audio retains the copied I/O block through deregistration.
        unsafe {
            if !self.io.is_null() {
                AudioDeviceStop(self.device, self.io);
                AudioDeviceDestroyIOProcID(self.device, self.io);
            }
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            if self.tap != 0 {
                (self.destroy)(self.tap);
            }
        }
    }
}

fn check(action: &str, status: i32, valid: bool) -> Result<(), String> {
    if status == 0 && valid {
        Ok(())
    } else {
        Err(format!(
            "Core Audio failed to {action} (OSStatus {status})."
        ))
    }
}

pub(super) fn begin(
    sender: SyncSender<Packet>,
    include_app_audio: bool,
) -> Result<(Session, u32), String> {
    autoreleasepool(|_| {
        let api = api().ok_or("Core Audio Process Taps are unavailable.")?;
        let excluded = if include_app_audio {
            None
        } else {
            process_object()
        };
        let numbers: Vec<_> = excluded.into_iter().map(NSNumber::new_u32).collect();
        let processes = NSArray::from_retained_slice(&numbers);
        let name = NSString::from_str("RustyWhisper System Audio");
        // SAFETY: CATapDescription receives an NSArray of AudioObjectID NSNumbers.
        // CATapUnmuted is NSInteger 0. Apple supplies its unique NSUUID.
        let (description, uuid) = unsafe {
            let desc: Allocated<AnyObject> = msg_send![api.class, alloc];
            let desc: Option<Retained<AnyObject>> =
                msg_send![desc,initMonoGlobalTapButExcludeProcesses:&*processes];
            let desc = desc.ok_or("Could not create a Core Audio tap description.")?;
            let _: () = msg_send![&*desc,setPrivate:true];
            let _: () = msg_send![&*desc,setMuteBehavior:0isize];
            let _: () = msg_send![&*desc,setName:&*name];
            let uuid: Retained<NSUUID> = msg_send![&*desc, UUID];
            (desc, uuid)
        };
        let mut session = Session {
            tap: 0,
            device: 0,
            io: ptr::null_mut(),
            destroy: api.destroy,
            description,
            aggregate: aggregate(&name, &uuid.UUIDString()),
        };
        // SAFETY: both retained descriptions live through session disposal.
        // The output handles are written to initialized, owned storage.
        unsafe {
            let status = (api.create)(&*session.description, &mut session.tap);
            check("create the process tap", status, session.tap != 0)?;
            let status = AudioHardwareCreateAggregateDevice(
                ptr::from_ref(&*session.aggregate).cast(),
                &mut session.device,
            );
            check(
                "create the private aggregate input",
                status,
                session.device != 0,
            )?;
        }
        let asbd = format(session.device, *b"sfmt", *b"inpt")
            .or_else(|| format(session.tap, *b"tfmt", *b"glob"))
            .unwrap_or_else(|| AudioStreamBasicDescription {
                sample_rate: f64::from(RATE),
                format: u32::from_be_bytes(*b"lpcm"),
                flags: 1,
                channels: 1,
                bits: 32,
                ..Default::default()
            });
        let rate = asbd
            .float_rate()
            .ok_or("Core Audio did not provide Float32 system audio.")?;
        let callback = RcBlock::new(
            move |_: *const c_void,
                  input: *const c_void,
                  time: *const c_void,
                  _: *mut c_void,
                  _: *const c_void| {
                // SAFETY: Core Audio supplies the AudioBufferList and input
                // timestamp until the synchronous block returns. No pointer escapes.
                let packet = unsafe {
                    buffers::copy(
                        input,
                        time,
                        &asbd,
                        || AudioGetCurrentHostTime(),
                        |t| AudioConvertHostTimeToNanos(t) as f64 / 1e9,
                    )
                };
                if let Some(block) = packet {
                    let _ = sender.try_send(block);
                }
            },
        );
        // SAFETY: the block has AudioDeviceIOBlock's five-pointer ABI.
        // With a null queue Core Audio copies and invokes it directly.
        unsafe {
            let status = AudioDeviceCreateIOProcIDWithBlock(
                &mut session.io,
                session.device,
                ptr::null(),
                ptr::from_ref(&*callback).cast(),
            );
            check("register the audio callback", status, !session.io.is_null())?;
            check(
                "start system audio",
                AudioDeviceStart(session.device, session.io),
                true,
            )?;
        }
        Ok((session, rate))
    })
}
