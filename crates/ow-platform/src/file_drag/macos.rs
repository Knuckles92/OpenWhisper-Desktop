//! AppKit publishes the saved URL directly without changing the clipboard.
#![allow(unsafe_code)]

use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource,
    NSEvent, NSEventType, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::{PlatformError, PlatformResult};

define_class!(
    // SAFETY: NSObject has no subclassing requirements. AppKit calls the
    // NSDraggingSource methods on the main thread.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "OWWalkthroughDragSource"]
    struct CopySource;

    // SAFETY: all NSObjectProtocol methods are inherited.
    unsafe impl NSObjectProtocol for CopySource {}

    // SAFETY: the only required method has the signature declared by AppKit.
    unsafe impl NSDraggingSource for CopySource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }
);

// AppKit may call the source after the IPC request has returned. Keep a single
// stateless delegate for the main thread, never a path or a window reference.
thread_local! {
    static SOURCE: std::cell::OnceCell<Retained<CopySource>> = const { std::cell::OnceCell::new() };
}

/// Begin a copy drag from the actual mouse gesture on the ready card.
pub fn drag_file(path: &Path, owner: &impl HasWindowHandle) -> PlatformResult<()> {
    super::validate_file(path)?;
    let unavailable =
        || PlatformError::Unavailable("Cannot start a file drag. Use Show in folder.".into());
    let mtm = MainThreadMarker::new().ok_or_else(unavailable)?;
    if NSEvent::pressedMouseButtons() & 1 == 0 {
        return Ok(());
    }
    let handle = owner.window_handle().map_err(|_| unavailable())?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return Err(unavailable());
    };
    // SAFETY: HasWindowHandle guarantees a live NSView for the borrow of owner.
    // Its methods are used synchronously after checking the main thread.
    let view = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let window = view.window().ok_or_else(unavailable)?;
    let event = window
        .currentEvent()
        .filter(|event| {
            matches!(
                event.r#type(),
                NSEventType::LeftMouseDragged | NSEventType::LeftMouseDown
            ) && event.windowNumber() == window.windowNumber()
        })
        .ok_or_else(unavailable)?;
    let url = NSURL::from_file_path(path).ok_or_else(unavailable)?;
    let item = NSDraggingItem::initWithPasteboardWriter(
        NSDraggingItem::alloc(),
        ProtocolObject::from_ref(&*url),
    );
    let file_name = url.path().ok_or_else(unavailable)?;
    let icon = NSWorkspace::sharedWorkspace().iconForFile(&file_name);
    let point = view.convertPoint_fromView(event.locationInWindow(), None);
    let frame = NSRect::new(
        NSPoint::new(point.x - 16., point.y - 16.),
        NSSize::new(32., 32.),
    );
    // SAFETY: AppKit accepts an NSImage as the dragging frame contents.
    unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
    let items = NSArray::from_slice(&[&*item]);
    SOURCE.with(|cell| {
        // SAFETY: plain NSObject initialization on the main thread, no ivars.
        let source = cell.get_or_init(|| unsafe { msg_send![CopySource::alloc(mtm), init] });
        view.beginDraggingSessionWithItems_event_source(
            &items,
            &event,
            ProtocolObject::from_ref(&**source),
        );
    });
    Ok(())
}
