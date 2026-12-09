#![allow(
    missing_docs,
    clippy::std_instead_of_alloc,
    reason = "Integration tests are executable specifications and use the standard library directly."
)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use bevy_ecs::event::{
    DispatchOutcome, DispatcherConfig, RegistrationError, RegistrationKey, RejectReason,
    SubscriberId, TriggerDispatcher, TriggerPhase, TriggerSignal,
};
use bevy_ecs::prelude::{TriggerDispatcherResource, World};

#[test]
fn required_trigger_scenarios_keep_counts_consistent() {
    let dispatcher = TriggerDispatcher::<u64>::default();
    dispatcher.register_source(1);

    let enters = Arc::new(AtomicU64::new(0));
    let phases = Arc::new(Mutex::new(Vec::new()));
    dispatcher
        .register({
            let enters = Arc::clone(&enters);
            let phases = Arc::clone(&phases);
            Arc::new(move |event| {
                if event.is_enter() {
                    enters.fetch_add(1, Ordering::Relaxed);
                }
                phases.lock().unwrap().push(event.phase);
            })
        })
        .unwrap();

    let first = dispatcher.dispatch(TriggerSignal::enter(1, 1));
    assert!(first.is_dispatched());
    assert_eq!(first.event().unwrap().sequence, 1);

    for _ in 0..31 {
        assert!(dispatcher
            .dispatch(TriggerSignal::enter(1, 1))
            .is_duplicate());
    }
    assert_eq!(enters.load(Ordering::Relaxed), 1);
    assert_eq!(dispatcher.stats().duplicate_enters, 31);

    assert!(dispatcher
        .dispatch(TriggerSignal::leave(1, 2))
        .is_dispatched());
    assert!(dispatcher
        .dispatch(TriggerSignal::enter(1, 2))
        .is_dispatched());
    assert!(dispatcher
        .dispatch(TriggerSignal::leave(1, 2))
        .is_dispatched());
    for _ in 0..10 {
        assert!(dispatcher
            .dispatch(TriggerSignal::leave(1, 3))
            .is_duplicate());
    }

    assert_eq!(enters.load(Ordering::Relaxed), 2);
    let recorded_phases = phases.lock().unwrap().clone();
    assert_eq!(
        recorded_phases,
        vec![
            TriggerPhase::Enter,
            TriggerPhase::Leave,
            TriggerPhase::Enter,
            TriggerPhase::Leave,
        ]
    );
    assert_eq!(dispatcher.stats().accepted_events, 4);
    assert_eq!(dispatcher.stats().left, 2);
    assert_eq!(dispatcher.stats().duplicate_leaves, 10);

    dispatcher.register_source(2);
    assert_eq!(dispatcher.set_source_enabled(2, false), Ok(true));
    for frame in 0..10 {
        assert_eq!(
            dispatcher.dispatch_enter(2, frame).reject_reason(),
            Some(RejectReason::SourceDisabled)
        );
        assert_eq!(
            dispatcher.dispatch_leave(2, frame).reject_reason(),
            Some(RejectReason::SourceDisabled)
        );
    }
    assert_eq!(dispatcher.stats().disabled_signals, 20);

    assert_eq!(dispatcher.set_source_enabled(2, true), Ok(true));
    assert!(dispatcher.dispatch_enter(2, 100).is_dispatched());
    for _ in 0..5 {
        assert!(dispatcher.dispatch_enter(2, 100).is_duplicate());
    }
}

#[test]
fn registration_lifecycle_cap_and_forged_sources_are_safe_and_observable() {
    let dispatcher =
        TriggerDispatcher::<u64>::with_config(DispatcherConfig::with_max_subscribers(2));
    dispatcher.register_source(7);

    let first_calls = Arc::new(AtomicU64::new(0));
    let second_calls = Arc::new(AtomicU64::new(0));
    let first_id = dispatcher
        .register_unique(RegistrationKey::new(1), {
            let calls = Arc::clone(&first_calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    let repeated_id = dispatcher
        .register_unique(RegistrationKey::new(1), {
            let calls = Arc::clone(&second_calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    assert_eq!(first_id, repeated_id);
    assert_eq!(dispatcher.subscriber_count(), 1);

    dispatcher.dispatch_enter(7, 1);
    assert_eq!(first_calls.load(Ordering::Relaxed), 0);
    assert_eq!(second_calls.load(Ordering::Relaxed), 1);

    dispatcher.register(Arc::new(|_| {})).unwrap();
    let error = dispatcher.register(Arc::new(|_| {})).unwrap_err();
    assert_eq!(error, RegistrationError::CapacityExceeded { limit: 2 });
    assert_eq!(dispatcher.stats().rejected_subscriber_registrations, 1);

    let shared = Arc::new(TriggerDispatcher::<u64>::default());
    let calls = Arc::new(AtomicU64::new(0));
    let subscription = shared
        .subscribe_arc({
            let calls = Arc::clone(&calls);
            Arc::new(move |_| {
                calls.fetch_add(1, Ordering::Relaxed);
            })
        })
        .unwrap();
    let subscription_id = subscription.id();
    drop(subscription);
    assert_eq!(shared.subscriber_count(), 0);
    assert!(!shared.unsubscribe(subscription_id));
    assert!(!shared.unsubscribe(SubscriberId::from_raw(u64::MAX)));

    for forged in [0_u64, u64::MAX] {
        let outcome = shared.dispatch_enter(forged, 1);
        assert_eq!(outcome.reject_reason(), Some(RejectReason::UnknownSource));
    }
    assert_eq!(shared.stats().unknown_sources, 2);
}

#[test]
fn concurrent_bursts_deliver_each_edge_once() {
    const THREADS: usize = 8;
    const ROUNDS: usize = 100;

    let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
    dispatcher.register_source(99);
    let enters = Arc::new(AtomicU64::new(0));
    let leaves = Arc::new(AtomicU64::new(0));
    dispatcher
        .register({
            let enters = Arc::clone(&enters);
            let leaves = Arc::clone(&leaves);
            Arc::new(move |event| match event.phase {
                TriggerPhase::Enter => {
                    enters.fetch_add(1, Ordering::Relaxed);
                }
                TriggerPhase::Leave => {
                    leaves.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .unwrap();

    let barrier = Arc::new(Barrier::new(THREADS));
    let dispatched_enters = Arc::new(AtomicU64::new(0));
    let duplicate_enters = Arc::new(AtomicU64::new(0));
    let dispatched_leaves = Arc::new(AtomicU64::new(0));
    let duplicate_leaves = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::new();
    for _ in 0..THREADS {
        let dispatcher = Arc::clone(&dispatcher);
        let barrier = Arc::clone(&barrier);
        let dispatched_enters = Arc::clone(&dispatched_enters);
        let duplicate_enters = Arc::clone(&duplicate_enters);
        let dispatched_leaves = Arc::clone(&dispatched_leaves);
        let duplicate_leaves = Arc::clone(&duplicate_leaves);
        handles.push(std::thread::spawn(move || {
            for round in 0..ROUNDS {
                barrier.wait();
                match dispatcher.dispatch_enter(99, round as u64) {
                    DispatchOutcome::Dispatched { .. } => {
                        dispatched_enters.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Duplicate { .. } => {
                        duplicate_enters.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Rejected { .. } => unreachable!("source is registered"),
                }

                barrier.wait();
                match dispatcher.dispatch_leave(99, round as u64) {
                    DispatchOutcome::Dispatched { .. } => {
                        dispatched_leaves.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Duplicate { .. } => {
                        duplicate_leaves.fetch_add(1, Ordering::Relaxed);
                    }
                    DispatchOutcome::Rejected { .. } => unreachable!("source is registered"),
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
    assert_eq!(enters.load(Ordering::Relaxed), ROUNDS as u64);
    assert_eq!(leaves.load(Ordering::Relaxed), ROUNDS as u64);
}

#[test]
fn bevy_resource_wrapper_uses_entity_sources() {
    let mut world = World::new();
    world.insert_resource(TriggerDispatcherResource::default());
    let entity = world.spawn_empty().id();

    world
        .resource_mut::<TriggerDispatcherResource>()
        .dispatcher()
        .register_source(entity);

    let resource = world.resource::<TriggerDispatcherResource>();
    assert!(resource.dispatcher().is_source_registered(entity));
    let outcome = resource.dispatcher().dispatch_enter(entity, 1);
    assert!(outcome.is_dispatched());
    assert!(resource
        .dispatcher()
        .dispatch_enter(entity, 1)
        .is_duplicate());
}
