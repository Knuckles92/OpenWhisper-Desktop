//! Tauri owns the GTK event loop. Keep the URI alive only for this drag.
use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use gtk::{ApplicationWindow, TargetEntry, TargetFlags, TargetList, gdk, prelude::*};

use crate::{PlatformError, PlatformResult};

fn file_uri(path: &Path) -> PlatformResult<String> {
    super::validate_file(path)?;
    url::Url::from_file_path(path)
        .map(Into::into)
        .map_err(|_| PlatformError::InvalidInput("Invalid document path.".into()))
}

/// Call on the GTK main thread after a primary-button drag gesture.
pub fn drag_file(path: &Path, source: &ApplicationWindow) -> PlatformResult<()> {
    let uri = file_uri(path)?;
    let unavailable =
        || PlatformError::Unavailable("Cannot start a file drag. Use Show in folder.".into());
    let window = source.window().ok_or_else(unavailable)?;
    let pointer = window
        .display()
        .default_seat()
        .and_then(|seat| seat.pointer())
        .ok_or_else(unavailable)?;
    let (_, x, y, mask) = window.device_position(&pointer);
    if !mask.contains(gdk::ModifierType::BUTTON1_MASK) {
        return Ok(());
    }
    let targets = TargetList::new(&[TargetEntry::new("text/uri-list", TargetFlags::empty(), 0)]);
    let session = source
        .drag_begin_with_coordinates(&targets, gdk::DragAction::COPY, 1, None, x, y)
        .ok_or_else(unavailable)?;
    session.drag_set_icon_name("text-x-generic", 0, 0);

    // A card can display many guides during one app session. Disconnect both
    // callbacks when the operation ends, including on a canceled drag.
    let current = session.clone();
    let data = Cell::new(Some(source.connect_drag_data_get(
        move |_, context, selection, _, _| {
            if *context == current {
                selection.set_uris(&[&uri]);
            }
        },
    )));
    let end = Rc::new(Cell::new(None));
    let finished = end.clone();
    end.set(Some(source.connect_drag_end(move |widget, context| {
        if *context == session {
            for id in [data.take(), finished.take()].into_iter().flatten() {
                widget.disconnect(id);
            }
        }
    })));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_drag_publishes_one_escaped_local_uri() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Résumé #3\nnotes.docx");
        std::fs::write(&path, []).unwrap();
        let uri = file_uri(&path).unwrap();
        assert!(uri.ends_with("/R%C3%A9sum%C3%A9%20%233%0Anotes.docx"));
        assert_eq!(url::Url::parse(&uri).unwrap().to_file_path().unwrap(), path);
    }
}
