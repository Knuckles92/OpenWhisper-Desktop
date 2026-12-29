//! A screenshot is a single clipboard item with multiple representations.

use std::path::Path;

use crate::error::{PlatformError, PlatformResult};

pub(super) fn path_text(path: &Path) -> PlatformResult<&str> {
    path.to_str()
        .filter(|text| path.is_absolute() && !text.contains('\0'))
        .ok_or_else(|| PlatformError::Clipboard("Invalid clipboard file path".into()))
}

fn decode(bytes: &[u8]) -> PlatformResult<(png::OutputInfo, Vec<u8>)> {
    let invalid = |err| PlatformError::Clipboard(format!("Invalid screenshot PNG: {err}"));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(invalid)?;
    let info = reader.info();
    // Bound both decoded pixels and the expanded Windows bitmap before allocating.
    const MAX_PIXELS: u64 = 64 * 1024 * 1024;
    let size = reader
        .output_buffer_size()
        .filter(|_| u64::from(info.width) * u64::from(info.height) <= MAX_PIXELS)
        .ok_or_else(|| PlatformError::Clipboard("Screenshot is too large".into()))?;
    let mut pixels = vec![0; size];
    let frame = reader.next_frame(&mut pixels).map_err(invalid)?;
    reader.finish().map_err(invalid)?;
    pixels.truncate(frame.buffer_size());
    Ok((frame, pixels))
}

pub(super) fn validate<'a>(path: &'a Path, bytes: &[u8]) -> PlatformResult<&'a str> {
    let text = path_text(path)?;
    decode(bytes)?;
    Ok(text)
}

/// BI_RGB fallback for editors that do not understand the registered PNG format.
/// A clipboard DIB starts at BITMAPINFOHEADER, with no BMP file header.
#[cfg(any(windows, test))]
pub(super) fn dib(bytes: &[u8]) -> PlatformResult<Vec<u8>> {
    let (frame, pixels) = decode(bytes)?;
    let stride = (frame.width as usize * 3).next_multiple_of(4);
    let image_size = stride * frame.height as usize;
    let mut out = vec![0u8; 40 + image_size];
    out[..4].copy_from_slice(&40u32.to_le_bytes());
    out[4..8].copy_from_slice(&frame.width.to_le_bytes());
    out[8..12].copy_from_slice(&frame.height.to_le_bytes());
    out[12..14].copy_from_slice(&1u16.to_le_bytes());
    out[14..16].copy_from_slice(&24u16.to_le_bytes());
    out[20..24].copy_from_slice(&(image_size as u32).to_le_bytes());
    let rows = pixels.chunks_exact(frame.line_size).rev();
    for (row, dest) in rows.zip(out[40..].chunks_exact_mut(stride)) {
        let colors = row.chunks_exact(frame.color_type.samples());
        for (pixel, bgr) in colors.zip(dest.as_chunks_mut::<3>().0.iter_mut()) {
            let (r, g, b, a) = match *pixel {
                [r, g, b, a] => (r, g, b, a),
                [r, g, b] => (r, g, b, 255),
                [v, a] => (v, v, v, a),
                [v] => (v, v, v, 255),
                _ => unreachable!("PNG color samples"),
            };
            // Preserve alpha in PNG. Flatten onto white for legacy 24-bit DIB.
            *bgr = [b, g, r].map(|c| 255 - (u16::from(255 - c) * u16::from(a) / 255) as u8);
        }
    }
    Ok(out)
}

pub(super) type LinuxTargets = Vec<(&'static str, Vec<u8>)>;

pub(super) fn linux_targets(path: &Path, png: &[u8]) -> PlatformResult<LinuxTargets> {
    let text = validate(path, png)?.as_bytes();
    let url = url::Url::from_file_path(path)
        .map_err(|()| PlatformError::Clipboard("Invalid clipboard file path".into()))?;
    Ok(vec![
        ("image/png", png.to_vec()),
        ("text/uri-list", format!("{url}\r\n").into_bytes()),
        ("text/plain;charset=utf-8", text.to_vec()),
        ("UTF8_STRING", text.to_vec()),
        ("text/plain", text.to_vec()),
    ])
}

// wl-copy and xclip expose just one target at a time. Tauri's GTK main loop
// can serve all formats together, on both Wayland and X11.
#[cfg(all(target_os = "linux", feature = "gtk-clipboard"))]
pub(super) fn write_gtk(targets: LinuxTargets) -> PlatformResult<()> {
    use crate::command::DEFAULT_COMMAND_TIMEOUT;

    fn publish(targets: LinuxTargets) -> PlatformResult<()> {
        let entries: Vec<_> = targets
            .iter()
            .enumerate()
            .map(|(id, (name, _))| {
                gtk::TargetEntry::new(name, gtk::TargetFlags::empty(), id as u32)
            })
            .collect();
        let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
        if !clipboard.set_with_data(&entries, move |_, selection, id| {
            if let Some((_, data)) = targets.get(id as usize) {
                selection.set(&selection.target(), 8, data);
            }
        }) {
            return Err(PlatformError::Clipboard("Cannot copy screenshot".into()));
        }
        Ok(())
    }

    if gtk::is_initialized_main_thread() {
        return publish(targets);
    }
    if !gtk::is_initialized() {
        return Err(PlatformError::Clipboard("GTK clipboard unavailable".into()));
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let deadline = std::time::Instant::now() + DEFAULT_COMMAND_TIMEOUT;
    gtk::glib::idle_add_once(move || {
        // A stalled UI must not overwrite a later copy after reporting timeout.
        if std::time::Instant::now() < deadline && gtk::is_initialized_main_thread() {
            let _ = tx.send(publish(targets));
        }
    });
    rx.recv_timeout(DEFAULT_COMMAND_TIMEOUT)
        .map_err(|_| PlatformError::Clipboard("GTK clipboard timed out".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{
        ClipboardPort, FakeClipboard, LinuxClipboard, MacOsClipboard, RestoreOutcome,
        TemporaryClipboard,
    };
    use crate::command::MockCommandRunner;

    fn sample_png() -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, 1, 2);
        encoder.set_color(png::ColorType::Rgba);
        let mut writer = encoder.write_header().unwrap();
        writer
            .write_image_data(&[1, 2, 3, 255, 4, 5, 6, 0])
            .unwrap();
        writer.finish().unwrap();
        bytes
    }

    #[test]
    fn windows_dib_is_bottom_up_padded_bgr_with_alpha_flattened() {
        let data = dib(&sample_png()).unwrap();
        assert_eq!(&data[..4], &40u32.to_le_bytes());
        assert_eq!(&data[4..8], &1u32.to_le_bytes());
        assert_eq!(&data[8..12], &2u32.to_le_bytes());
        assert_eq!(&data[12..16], &[1, 0, 24, 0]);
        assert_eq!(&data[20..24], &8u32.to_le_bytes());
        assert_eq!(&data[40..], &[255, 255, 255, 0, 3, 2, 1, 0]);
    }

    #[test]
    fn screenshot_replaces_pending_paste_once_and_clears_on_next_copy() {
        let path = std::env::temp_dir().join("shot #1.png");
        let png = sample_png();
        let mut temp = TemporaryClipboard::new(FakeClipboard::with_text("previous"));
        let lease = temp
            .stage_text("transcript", None, true)
            .unwrap()
            .lease
            .unwrap();
        let sequence = temp.port().sequence_number().unwrap();
        temp.port().write_image_file(&path, &png).unwrap();
        assert_eq!(temp.restore_now(&lease), RestoreOutcome::SkippedChanged);
        let clip = temp.port();
        assert_eq!(clip.sequence_number(), Some(sequence + 1));
        assert_eq!(clip.read_text().unwrap().as_deref(), path.to_str());
        assert_eq!(clip.files(), [path]);
        assert_eq!(clip.image_png(), Some(png));
        clip.write_text("new text").unwrap();
        assert!(clip.files().is_empty());
        assert!(clip.image_png().is_none());
    }

    #[test]
    fn invalid_screenshot_or_failed_write_leaves_clipboard_untouched() {
        let clip = FakeClipboard::with_text("previous");
        let old = clip.snapshot().unwrap();
        let path = std::env::temp_dir().join("shot.png");
        let png = sample_png();
        assert!(
            clip.write_image_file(Path::new("relative.png"), &png)
                .is_err()
        );
        assert!(clip.write_image_file(&path, &png[..png.len() / 2]).is_err());
        clip.fail_next_write("locked");
        assert!(clip.write_image_file(&path, &png).is_err());
        assert_eq!(clip.snapshot().unwrap(), old);
        assert!(clip.image_png().is_none());
        assert!(clip.files().is_empty());
    }

    #[test]
    fn linux_offers_png_file_uri_and_path_in_one_selection() {
        let mut clip = LinuxClipboard::new(MockCommandRunner::new());
        let path = std::env::temp_dir().join("shot #1.png");
        assert!(clip.write_image_file(&path, &sample_png()).is_err());
        clip.image_writer = Some(|targets| {
            let path = std::env::temp_dir().join("shot #1.png");
            let targets: std::collections::HashMap<_, _> = targets.into_iter().collect();
            assert_eq!(targets["image/png"], sample_png());
            let uri = std::str::from_utf8(&targets["text/uri-list"]).unwrap();
            assert!(uri.starts_with("file:///"));
            assert!(uri.ends_with("/shot%20%231.png\r\n"));
            for target in ["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"] {
                assert_eq!(targets[target], path.to_str().unwrap().as_bytes());
            }
            Ok(())
        });
        clip.write_image_file(&path, &sample_png()).unwrap();
        assert!(clip.runner().recorded().is_empty());
    }

    #[test]
    fn macos_stages_one_item_with_path_as_argument_and_png_on_stdin() {
        let mock = MockCommandRunner::new();
        mock.push_ok("");
        let clip = MacOsClipboard::new(mock);
        let path = std::env::temp_dir().join("user's shot #1.png");
        let png = sample_png();
        clip.write_image_file(&path, &png).unwrap();
        let calls = clip.runner().recorded();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.program, "osascript");
        assert_eq!(call.stdin.as_ref(), Some(&png));
        assert_eq!(call.args[4], "--");
        assert_eq!(call.args[5], path.to_str().unwrap());
        assert_eq!(call.args[6], png.len().to_string());
        let script = &call.args[3];
        assert!(!script.contains("user's shot"));
        for format in ["public.png", "public.file-url", "public.utf8-plain-text"] {
            assert!(script.contains(format));
        }
    }
}
