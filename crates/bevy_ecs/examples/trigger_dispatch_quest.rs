//! Minimal quest counter driven by the deduplicating trigger dispatcher.
//!
//! Run with:
//! `cargo run -p bevy_ecs --example trigger_dispatch_quest`

#![expect(clippy::print_stdout, reason = "Examples are allowed to print.")]
#![allow(
    clippy::std_instead_of_alloc,
    reason = "Examples are standalone standard-library programs and use the conventional std Arc."
)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use bevy_ecs::event::{TriggerDispatcher, TriggerSignal};

const QUEST_TARGET: u64 = 5;
const KILL_ZONE: u64 = 76661;

fn main() {
    let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
    dispatcher.register_source(KILL_ZONE);

    let kills = Arc::new(AtomicU64::new(0));
    let quest_kills = Arc::clone(&kills);
    let _subscription = dispatcher
        .subscribe_arc(Arc::new(move |event| {
            if event.is_enter() {
                let count = quest_kills.fetch_add(1, Ordering::Relaxed) + 1;
                println!("kill-zone enter accepted; quest progress {count}/{QUEST_TARGET}");
                if count == QUEST_TARGET {
                    println!("Quest complete: kill {QUEST_TARGET} targets");
                }
            }
        }))
        .expect("default subscriber limit is large enough for this example");

    for real_entry in 0..QUEST_TARGET {
        let frame = real_entry * 10;

        // Physics/collision systems can report the same entry several times.
        for duplicate_report in 0..8 {
            dispatcher.dispatch(TriggerSignal::enter(KILL_ZONE, frame + duplicate_report));
        }

        // The source leaves after the kill/contact resolution and can re-arm.
        dispatcher.dispatch(TriggerSignal::leave(KILL_ZONE, frame + 1));
    }

    let final_count = kills.load(Ordering::Relaxed);
    assert_eq!(final_count, QUEST_TARGET);
    println!("final quest count: {final_count}/{QUEST_TARGET} (duplicate reports coalesced)");
}
