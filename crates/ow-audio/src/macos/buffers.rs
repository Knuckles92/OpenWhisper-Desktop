//! Borrow a Core Audio AudioBufferList only for the lifetime of its I/O block.
#![allow(unsafe_code)]

use super::{AudioStreamBasicDescription, Packet};
use std::{ffi::c_void, ptr, slice, time::Instant};

#[repr(C)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *const f32,
}

// C's trailing array extends to exactly `count` elements.
#[repr(C)]
struct BufferList {
    count: u32,
    buffers: [Buffer; 0],
}

#[repr(C)]
struct TimeStamp {
    sample: f64,
    host: u64,
    rate_scalar: f64,
    word_clock: u64,
    smpte: [u32; 6],
    flags: u32,
    reserved: u32,
}

/// # Safety
/// The pointers must be valid for the current I/O callback or null.
pub(super) unsafe fn copy(
    input: *const c_void,
    time: *const c_void,
    format: &AudioStreamBasicDescription,
    host_now: impl FnOnce() -> u64,
    seconds: impl Fn(u64) -> f64,
) -> Option<Packet> {
    let list = input.cast::<BufferList>();
    if list.is_null() {
        return None;
    }
    // SAFETY: Core Audio passes a variable-length list with count valid elements.
    // Only a mono tap or a stereo pair is supported.
    let buffers = unsafe {
        let count = (*list).count as usize;
        if !(1..=2).contains(&count) {
            return None;
        }
        slice::from_raw_parts(ptr::addr_of!((*list).buffers).cast::<Buffer>(), count)
    };
    let valid = |buf: &Buffer| {
        !buf.data.is_null()
            && buf.data.is_aligned()
            && buf.bytes > 0
            && buf.bytes.is_multiple_of(4)
            && buf.bytes <= 2 * 384_000 * 4
    };
    if !buffers.iter().all(valid) {
        return None;
    }
    let (channels, planar, n) = match buffers {
        [one] => (
            if one.channels == 0 {
                format.channels
            } else {
                one.channels
            },
            format.planar(),
            one.bytes / 4,
        ),
        [left, right] if left.channels <= 1 && right.channels <= 1 => {
            (2, true, left.bytes.min(right.bytes) / 4)
        }
        _ => return None,
    };
    if !(1..=2).contains(&channels) {
        return None;
    }
    let n = n as usize;
    let mut samples = Vec::with_capacity(buffers.len() * n);
    for buf in buffers {
        // SAFETY: the ASBD is native Float32. n is bounded by this buffer's
        // advertised byte count. Copy before returning the buffer to Core Audio.
        samples.extend_from_slice(unsafe { slice::from_raw_parts(buf.data, n) });
    }
    let received = Instant::now();
    // SAFETY: inInputTime is a borrowed AudioTimeStamp for this callback.
    let valid_time =
        unsafe { time.cast::<TimeStamp>().as_ref() }.filter(|t| t.flags & 2 != 0 && t.host > 0);
    let (pts, host_seconds) =
        valid_time.map_or((0., 0.), |t| (seconds(t.host), seconds(host_now())));
    Some(Packet {
        samples,
        channels,
        planar,
        received,
        pts,
        host_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[repr(C)]
    struct Pair {
        count: u32,
        buffers: [Buffer; 2],
    }
    fn buf(data: &[f32]) -> Buffer {
        Buffer {
            channels: 1,
            bytes: std::mem::size_of_val(data) as u32,
            data: data.as_ptr(),
        }
    }

    #[test]
    fn core_audio_copies_shorter_planar_input_and_preserves_valid_mach_time() {
        let format = AudioStreamBasicDescription {
            channels: 2,
            ..Default::default()
        };
        let mut pair = Pair {
            count: 2,
            buffers: [buf(&[0.25, 0.75, 1.]), buf(&[0.5, -0.25])],
        };
        let time = TimeStamp {
            host: 900,
            flags: 2,
            sample: 0.,
            word_clock: 0,
            rate_scalar: 0.,
            smpte: [0; 6],
            reserved: 0,
        };
        let read = |pair: &Pair, time: *const TimeStamp| {
            // SAFETY: Pair contains valid static sample arrays and at most two buffers.
            unsafe {
                copy(
                    ptr::from_ref(pair).cast(),
                    time.cast(),
                    &format,
                    || 1000,
                    |t| t as f64 / 1000.,
                )
            }
        };
        let block = read(&pair, &time).unwrap();
        assert_eq!(
            block.received.duration_since(block.timestamp()),
            Duration::from_millis(100)
        );
        let mut result = Vec::new();
        block.unpack(false, &mut result);
        assert_eq!(result, vec![0.375, 0.25]);
        pair.count = 1;
        pair.buffers[0] = buf(&[0.25, 0.5, 0.75, -0.25]);
        pair.buffers[0].channels = 2;
        let block = read(&pair, ptr::null()).unwrap();
        assert_eq!(block.timestamp(), block.received);
        block.unpack(false, &mut result);
        assert_eq!(result, vec![0.375, 0.25]);
        pair.buffers[0].data = ptr::null();
        assert!(read(&pair, &time).is_none());
        pair.count = 0;
        assert!(read(&pair, &time).is_none());
    }
}
