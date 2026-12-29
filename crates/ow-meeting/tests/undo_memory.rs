//! Undo history must not hold a full copy of a long meeting for every edit.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use ow_meeting::state::{ActorType, MeetingState, MeetingStateStore, apply_single_op};
use serde_json::json;

struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);

// SAFETY: every call goes to the system allocator unchanged. Only the byte count is added.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn a_hundred_edits_keep_only_what_they_changed() {
    let mut state = MeetingState::new("m", "Long meeting");
    let filler = "Detailed decision with supporting evidence from the meeting. ".repeat(16);
    for card in [
        "user_notes",
        "decisions",
        "action_items",
        "key_points",
        "risks",
    ] {
        for n in 0..110 {
            let op =
                json!({"op": "add_item", "card": card, "text": format!("{card} {n} {filler}")});
            assert!(apply_single_op(&mut state, &mut [], ActorType::Host, None, &op).ok);
        }
    }
    let ids: Vec<String> = state.cards["risks"]
        .iter()
        .map(|item| item.id.clone())
        .collect();
    let store = MeetingStateStore::new(state, None);
    let original = store.snapshot();
    let before = LIVE.load(Ordering::Relaxed);
    for id in ids.iter().take(100) {
        let op = json!({"op": "update_item", "id": id, "text": "Shorter"});
        assert!(store.apply(ActorType::Host, None, &[op])[0].ok);
    }
    let grown = LIVE.load(Ordering::Relaxed) - before;
    assert!(
        grown < 2 * 1024 * 1024,
        "100 edits hold {} KB",
        grown / 1024
    );

    // Shared items still restore the whole meeting.
    assert!(store.undo(1, None).ok);
    assert_eq!(store.snapshot().cards, original.cards);
}
