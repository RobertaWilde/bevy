use super::*;
use alloc::vec;
use bevy_platform::sync::PoisonError;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

fn recording_callback(
    events: Arc<Mutex<Vec<TriggerEvent<u64>>>>,
    enters: Arc<AtomicU64>,
    leaves: Arc<AtomicU64>,
) -> TriggerCallback<u64> {
    Arc::new(move |event| {
        match event.phase {
            TriggerPhase::Enter => enters.fetch_add(1, Ordering::Relaxed),
            TriggerPhase::Leave => leaves.fetch_add(1, Ordering::Relaxed),
        };
        events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(*event);
    })
}

fn recorded(events: &Arc<Mutex<Vec<TriggerEvent<u64>>>>) -> Vec<TriggerEvent<u64>> {
    events
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

#[test]
fn single_enter_dispatches_exactly_once() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    assert!(dispatcher.register_source(1));

    let events = Arc::new(Mutex::new(Vec::new()));
    let enters = Arc::new(AtomicU64::new(0));
    let leaves = Arc::new(AtomicU64::new(0));
    let id = dispatcher
        .register(recording_callback(
            Arc::clone(&events),
            Arc::clone(&enters),
            Arc::clone(&leaves),
        ))
        .unwrap();

    let outcome = dispatcher.dispatch_enter(1, 10);
    let event = outcome.event().copied().expect("enter should dispatch");
    assert_eq!(event.sequence, 1);
    assert_eq!(event.frame, 10);
    assert_eq!(
        outcome,
        DispatchOutcome::Dispatched {
            event,
            subscribers: 1
        }
    );

    assert_eq!(enters.load(Ordering::Relaxed), 1);
    assert_eq!(leaves.load(Ordering::Relaxed), 0);
    let recorded = recorded(&events);
    assert_eq!(recorded, vec![event]);

    let stats = dispatcher.stats();
    assert_eq!(stats.accepted_events, 1);
    assert_eq!(stats.entered, 1);
    assert_eq!(stats.left, 0);
    assert_eq!(stats.deliveries, 1);
    assert_eq!(stats.active_subscribers, 1);

    assert!(dispatcher.unsubscribe(id));
    assert_eq!(dispatcher.subscriber_count(), 0);
    assert!(!dispatcher.unsubscribe(id));
}

#[test]
fn same_frame_and_while_inside_repeated_enters_are_coalesced() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(7);
    let enters = Arc::new(AtomicU64::new(0));
    let _id = dispatcher.register({
        let enters = Arc::clone(&enters);
        Arc::new(move |event| {
            if event.is_enter() {
                enters.fetch_add(1, Ordering::Relaxed);
            }
        })
    });

    let first = dispatcher.dispatch(TriggerSignal::enter(7, 42));
    assert!(first.is_dispatched());
    for _ in 0..99 {
        assert!(dispatcher
            .dispatch(TriggerSignal::enter(7, 42))
            .is_duplicate());
    }
    assert!(dispatcher
        .dispatch(TriggerSignal::enter(7, 43))
        .is_duplicate());

    assert_eq!(enters.load(Ordering::Relaxed), 1);
    assert_eq!(dispatcher.stats().duplicate_enters, 100);

    assert!(dispatcher.dispatch_leave(7, 43).is_dispatched());
    for _ in 0..50 {
        assert!(dispatcher.dispatch_leave(7, 44).is_duplicate());
    }
    assert_eq!(dispatcher.stats().duplicate_leaves, 50);

    assert!(dispatcher.dispatch_enter(7, 44).is_dispatched());
    assert_eq!(enters.load(Ordering::Relaxed), 2);
    assert_eq!(dispatcher.stats().accepted_events, 3);
    assert_eq!(dispatcher.stats().left, 1);
}

#[test]
fn enter_leave_cycle_preserves_actual_transition_count() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(2);
    let events = Arc::new(Mutex::new(Vec::new()));
    let enters = Arc::new(AtomicU64::new(0));
    let leaves = Arc::new(AtomicU64::new(0));
    dispatcher
        .register(recording_callback(
            Arc::clone(&events),
            Arc::clone(&enters),
            Arc::clone(&leaves),
        ))
        .unwrap();

    for frame in 0..100u64 {
        assert!(dispatcher.dispatch_enter(2, frame).is_dispatched());
        assert!(dispatcher.dispatch_leave(2, frame).is_dispatched());
        assert!(dispatcher.dispatch_enter(2, frame).is_dispatched());
        assert!(dispatcher.dispatch_leave(2, frame).is_dispatched());
    }

    assert_eq!(enters.load(Ordering::Relaxed), 200);
    assert_eq!(leaves.load(Ordering::Relaxed), 200);
    let recorded = recorded(&events);
    assert_eq!(recorded.len(), 400);
    assert!(recorded
        .windows(2)
        .all(|pair| pair[0].sequence < pair[1].sequence));
    assert_eq!(dispatcher.stats().accepted_events, 400);
    assert_eq!(dispatcher.source_state_code(2), Some(SOURCE_OUTSIDE));
}

#[test]
fn disabled_zone_rejects_signals_and_rearms_after_enable() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(9);
    let calls = Arc::new(AtomicU64::new(0));
    dispatcher
        .register({
            let calls = Arc::clone(&calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();

    assert_eq!(dispatcher.set_source_enabled(9, false), Ok(true));
    assert_eq!(dispatcher.set_source_enabled(9, false), Ok(false));
    for frame in 0..20 {
        let outcome = dispatcher.dispatch_enter(9, frame);
        assert_eq!(outcome.reject_reason(), Some(RejectReason::SourceDisabled));
        let outcome = dispatcher.dispatch_leave(9, frame);
        assert_eq!(outcome.reject_reason(), Some(RejectReason::SourceDisabled));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(dispatcher.stats().disabled_signals, 40);

    assert_eq!(dispatcher.set_source_enabled(9, true), Ok(true));
    assert!(dispatcher.dispatch_enter(9, 100).is_dispatched());
    for _ in 0..10 {
        assert!(dispatcher.dispatch_enter(9, 100).is_duplicate());
    }
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn disabling_inside_resets_edge_guard_without_synthetic_leave() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(3);
    let enters = Arc::new(AtomicU64::new(0));
    let leaves = Arc::new(AtomicU64::new(0));
    dispatcher
        .register(recording_callback(
            Arc::new(Mutex::new(Vec::new())),
            Arc::clone(&enters),
            Arc::clone(&leaves),
        ))
        .unwrap();

    assert!(dispatcher.dispatch_enter(3, 1).is_dispatched());
    assert_eq!(dispatcher.set_source_enabled(3, false), Ok(true));
    assert!(dispatcher.dispatch_enter(3, 2).reject_reason().is_some());
    assert_eq!(dispatcher.set_source_enabled(3, true), Ok(true));
    assert!(dispatcher.dispatch_enter(3, 3).is_dispatched());

    assert_eq!(enters.load(Ordering::Relaxed), 2);
    assert_eq!(leaves.load(Ordering::Relaxed), 0);
}

#[test]
fn duplicate_registration_is_keyed_and_table_has_hard_cap() {
    let dispatcher =
        TriggerDispatcher::<u64>::with_config(DispatcherConfig::with_max_subscribers(2));
    dispatcher.register_source(0);
    let first_calls = Arc::new(AtomicU64::new(0));
    let second_calls = Arc::new(AtomicU64::new(0));

    let first_id = dispatcher
        .register_unique(RegistrationKey::new(42), {
            let calls = Arc::clone(&first_calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    let repeated_id = dispatcher
        .register_unique(RegistrationKey::new(42), {
            let calls = Arc::clone(&second_calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    assert_eq!(first_id, repeated_id);
    assert_eq!(dispatcher.subscriber_count(), 1);
    assert_eq!(dispatcher.stats().duplicate_subscriber_registrations, 1);

    dispatcher.dispatch_enter(0, 1);
    assert_eq!(first_calls.load(Ordering::Relaxed), 0);
    assert_eq!(second_calls.load(Ordering::Relaxed), 1);

    dispatcher.register(Arc::new(|_| {})).unwrap();
    assert_eq!(dispatcher.subscriber_count(), 2);
    let error = dispatcher.register(Arc::new(|_| {})).unwrap_err();
    assert_eq!(error, RegistrationError::CapacityExceeded { limit: 2 });
    assert_eq!(dispatcher.stats().rejected_subscriber_registrations, 1);

    assert!(dispatcher.unsubscribe(first_id));
    assert_eq!(dispatcher.subscriber_count(), 1);
    dispatcher.register(Arc::new(|_| {})).unwrap();
    assert_eq!(dispatcher.subscriber_count(), 2);
    assert!(dispatcher.register(Arc::new(|_| {})).is_err());
}

#[test]
fn subscription_guard_unregisters_immediately_and_forged_ids_are_rejected() {
    let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
    let calls = Arc::new(AtomicU64::new(0));
    let subscription = dispatcher
        .subscribe_arc({
            let calls = Arc::clone(&calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    let id = subscription.id();
    assert_eq!(dispatcher.subscriber_count(), 1);
    drop(subscription);
    assert_eq!(dispatcher.subscriber_count(), 0);
    assert!(!dispatcher.unsubscribe(id));
    assert!(!dispatcher.unsubscribe(SubscriberId::from_raw(u64::MAX)));

    dispatcher.register_source(123);
    assert!(dispatcher.unregister_source(123));
    assert!(!dispatcher.unregister_source(123));
    let outcome = dispatcher.dispatch_enter(123, 1);
    assert_eq!(outcome.reject_reason(), Some(RejectReason::UnknownSource));
    assert_eq!(dispatcher.stats().unknown_sources, 1);
    assert_eq!(dispatcher.source_count(), 0);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn forged_source_values_never_create_state_or_crash() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    for source in [0, 1, u64::MAX, u64::MAX - 1] {
        for frame in 0..100 {
            assert_eq!(
                dispatcher.dispatch_enter(source, frame).reject_reason(),
                Some(RejectReason::UnknownSource)
            );
            assert_eq!(
                dispatcher.dispatch_leave(source, frame).reject_reason(),
                Some(RejectReason::UnknownSource)
            );
        }
        assert_eq!(
            dispatcher.set_source_enabled(source, true),
            Err(RejectReason::UnknownSource)
        );
    }
    assert_eq!(dispatcher.source_count(), 0);
    assert_eq!(dispatcher.stats().unknown_sources, 800);
}

#[test]
fn concurrent_burst_has_exactly_one_enter_and_leave_per_round() {
    const THREADS: usize = 16;
    const ROUNDS: usize = 300;

    let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
    dispatcher.register_source(55);
    let enters = Arc::new(AtomicU64::new(0));
    let leaves = Arc::new(AtomicU64::new(0));
    let sequences = Arc::new(Mutex::new(Vec::new()));
    dispatcher
        .register(recording_callback(
            Arc::clone(&sequences),
            Arc::clone(&enters),
            Arc::clone(&leaves),
        ))
        .unwrap();

    let barrier = Arc::new(std::sync::Barrier::new(THREADS));
    let dispatched_enters = Arc::new(AtomicU64::new(0));
    let duplicate_enters = Arc::new(AtomicU64::new(0));
    let dispatched_leaves = Arc::new(AtomicU64::new(0));
    let duplicate_leaves = Arc::new(AtomicU64::new(0));
    let rejected = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::new();
    for _ in 0..THREADS {
        let dispatcher = Arc::clone(&dispatcher);
        let barrier = Arc::clone(&barrier);
        let dispatched_enters = Arc::clone(&dispatched_enters);
        let duplicate_enters = Arc::clone(&duplicate_enters);
        let dispatched_leaves = Arc::clone(&dispatched_leaves);
        let duplicate_leaves = Arc::clone(&duplicate_leaves);
        let rejected = Arc::clone(&rejected);
        handles.push(std::thread::spawn(move || {
            for round in 0..ROUNDS {
                barrier.wait();
                match dispatcher.dispatch_enter(55, round as u64) {
                    DispatchOutcome::Dispatched { .. } => {
                        dispatched_enters.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Duplicate { .. } => {
                        duplicate_enters.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Rejected { .. } => {
                        rejected.fetch_add(1, Ordering::Relaxed);
                    }
                }

                barrier.wait();
                match dispatcher.dispatch_leave(55, round as u64) {
                    DispatchOutcome::Dispatched { .. } => {
                        dispatched_leaves.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Duplicate { .. } => {
                        duplicate_leaves.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Rejected { .. } => {
                        rejected.fetch_add(1, Ordering::Relaxed);
                    }
                }
                barrier.wait();
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    assert_eq!(dispatched_enters.load(Ordering::Relaxed), ROUNDS as u64);
    assert_eq!(dispatched_leaves.load(Ordering::Relaxed), ROUNDS as u64);
    assert_eq!(
        duplicate_enters.load(Ordering::Relaxed),
        (ROUNDS * (THREADS - 1)) as u64
    );
    assert_eq!(
        duplicate_leaves.load(Ordering::Relaxed),
        (ROUNDS * (THREADS - 1)) as u64
    );
    assert_eq!(rejected.load(Ordering::Relaxed), 0);
    assert_eq!(enters.load(Ordering::Relaxed), ROUNDS as u64);
    assert_eq!(leaves.load(Ordering::Relaxed), ROUNDS as u64);

    let sequences = recorded(&sequences);
    assert_eq!(sequences.len(), 2 * ROUNDS);
    let mut sequence_values: Vec<u64> = sequences.iter().map(|event| event.sequence).collect();
    sequence_values.sort_unstable();
    sequence_values.dedup();
    assert_eq!(sequence_values.len(), 2 * ROUNDS);
}

#[test]
fn concurrent_dispatch_and_registration_churn_has_no_duplicate_delivery() {
    const THREADS: usize = 8;
    const OPS_PER_THREAD: usize = 5_000;

    let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
    dispatcher.register_source(1);
    let stable_calls = Arc::new(AtomicU64::new(0));
    let delivered_sequences = Arc::new(Mutex::new(Vec::new()));
    dispatcher
        .register({
            let calls = Arc::clone(&stable_calls);
            let sequences = Arc::clone(&delivered_sequences);
            Arc::new(move |event| {
                calls.fetch_add(1, Ordering::Relaxed);
                sequences
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(event.sequence);
            })
        })
        .unwrap();

    let stop = Arc::new(AtomicBool::new(false));
    let other_calls = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for thread in 0..THREADS {
        let dispatcher = Arc::clone(&dispatcher);
        let stop = Arc::clone(&stop);
        let other_calls = Arc::clone(&other_calls);
        handles.push(std::thread::spawn(move || {
            for index in 0..OPS_PER_THREAD {
                if index % 2 == 0 {
                    dispatcher.dispatch_enter(1, index as u64);
                } else {
                    dispatcher.dispatch_leave(1, index as u64);
                }

                if index % 37 == 0 {
                    let key = RegistrationKey::new((thread as u64 + 1) * 100_000 + index as u64);
                    let callback_calls = Arc::clone(&other_calls);
                    let _ = dispatcher.register_unique(
                        key,
                        Arc::new(move |_| {
                            callback_calls.fetch_add(1, Ordering::Relaxed);
                        }),
                    );
                }
                if index % 53 == 0 {
                    let id = SubscriberId::from_raw((thread as u64 + 1) * 1_000_000 + index as u64);
                    let _ = dispatcher.unsubscribe(id);
                }
            }
            stop.store(true, Ordering::Release);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    let sequences = delivered_sequences
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let unique_count = {
        let mut sorted = sequences.clone();
        sorted.sort_unstable();
        sorted.dedup();
        sorted.len()
    };
    assert_eq!(sequences.len(), unique_count);
    assert_eq!(
        stable_calls.load(Ordering::Relaxed) as usize,
        sequences.len()
    );
    assert_eq!(
        dispatcher.stats().deliveries,
        stable_calls.load(Ordering::Relaxed) + other_calls.load(Ordering::Relaxed)
    );
}

#[test]
fn kill_quest_progress_counts_five_real_entries_not_duplicates() {
    const TARGET: u64 = 5;
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(/* kill zone */ 42);

    let progress = Arc::new(AtomicU64::new(0));
    let quest_progress = Arc::clone(&progress);
    dispatcher
        .register(Arc::new(move |event| {
            if event.is_enter() {
                quest_progress.fetch_add(1, Ordering::Relaxed);
            }
        }))
        .unwrap();

    for real_entry in 0..TARGET {
        let frame = real_entry * 10;
        assert!(dispatcher.dispatch_enter(42, frame).is_dispatched());
        for duplicate in 0..8 {
            assert!(dispatcher
                .dispatch_enter(42, frame + duplicate)
                .is_duplicate());
        }
        assert!(dispatcher.dispatch_leave(42, frame + 1).is_dispatched());
    }

    assert_eq!(progress.load(Ordering::Relaxed), TARGET);
    assert_eq!(dispatcher.stats().entered, TARGET);
    assert_eq!(dispatcher.stats().left, TARGET);
    assert_eq!(dispatcher.stats().duplicate_enters, TARGET * 8);
}
