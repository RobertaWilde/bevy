//! Compares the component's accepted-dispatch path with a direct legacy bus.
//!
//! Run with:
//! `RUSTUP_HOME=/home/dev/.rustup CARGO_HOME=/home/dev/.cargo cargo run -p bevy_ecs --example trigger_dispatch_perf --release --offline`

#![expect(
    clippy::print_stdout,
    reason = "Benchmark examples are allowed to print."
)]
#![allow(
    clippy::std_instead_of_alloc,
    reason = "Benchmark examples are standalone standard-library programs and use the conventional std Arc."
)]

use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use bevy_ecs::event::{DispatcherConfig, TriggerDispatcher, TriggerEvent, TriggerPhase};

const ITERATIONS: u64 = 2_000_000;
const WARMUP_ITERATIONS: u64 = 20_000;
const SAMPLE_ROUNDS: usize = 7;
const SOURCE: u64 = 7;
const SUBSCRIBER_COUNTS: [usize; 4] = [1, 8, 64, 256];

struct LegacyTriggerBus {
    handlers: Vec<Box<dyn Fn(&TriggerEvent<u64>) + Send + Sync>>,
    inside: bool,
    sequence: u64,
}

impl LegacyTriggerBus {
    fn new(subscriber_count: usize, deliveries: &Arc<AtomicU64>) -> Self {
        let mut handlers = Vec::with_capacity(subscriber_count);
        for _ in 0..subscriber_count {
            let deliveries = Arc::clone(deliveries);
            let handler: Box<dyn Fn(&TriggerEvent<u64>) + Send + Sync> =
                Box::new(move |event: &TriggerEvent<u64>| {
                    deliveries.fetch_add(1, Ordering::Relaxed);
                    black_box(event.sequence);
                });
            handlers.push(handler);
        }
        Self {
            handlers,
            inside: false,
            sequence: 0,
        }
    }

    #[inline]
    fn dispatch_cycle(&mut self, frame: u64) {
        let phase = if self.inside {
            TriggerPhase::Leave
        } else {
            TriggerPhase::Enter
        };
        self.inside = !self.inside;
        self.sequence += 1;
        let event = TriggerEvent {
            source: SOURCE,
            phase,
            frame,
            sequence: self.sequence,
        };
        for handler in &self.handlers {
            handler(&event);
        }
    }
}

struct LegacyLockedBus {
    inner: Mutex<LegacyTriggerBus>,
}

impl LegacyLockedBus {
    fn new(subscriber_count: usize, deliveries: &Arc<AtomicU64>) -> Self {
        Self {
            inner: Mutex::new(LegacyTriggerBus::new(subscriber_count, deliveries)),
        }
    }

    #[inline]
    fn dispatch_cycle(&self, frame: u64) {
        self.inner.lock().unwrap().dispatch_cycle(frame);
    }
}

fn measure<F: FnMut(u64)>(mut run: F) -> Duration {
    for index in 0..WARMUP_ITERATIONS {
        run(index);
    }
    let mut samples = Vec::with_capacity(SAMPLE_ROUNDS);
    for _ in 0..SAMPLE_ROUNDS {
        let start = Instant::now();
        for index in 0..ITERATIONS {
            run(index);
        }
        samples.push(start.elapsed());
    }
    samples.sort_unstable();
    samples[SAMPLE_ROUNDS / 2]
}

fn main() {
    println!("trigger dispatch overhead benchmark (release, {ITERATIONS} alternating edges)");

    for subscriber_count in SUBSCRIBER_COUNTS {
        let legacy_deliveries = Arc::new(AtomicU64::new(0));
        let mut legacy = LegacyTriggerBus::new(subscriber_count, &legacy_deliveries);
        let legacy_time = measure(|index| {
            legacy.dispatch_cycle(black_box(index));
        });

        let locked_deliveries = Arc::new(AtomicU64::new(0));
        let locked_legacy = LegacyLockedBus::new(subscriber_count, &locked_deliveries);
        let locked_time = measure(|index| {
            locked_legacy.dispatch_cycle(black_box(index));
        });

        let new_deliveries = Arc::new(AtomicU64::new(0));
        let dispatcher =
            TriggerDispatcher::<u64>::with_config(DispatcherConfig::with_max_subscribers(1_024));
        dispatcher.register_source(SOURCE);
        for _ in 0..subscriber_count {
            let deliveries = Arc::clone(&new_deliveries);
            dispatcher
                .register(Arc::new(move |event: &TriggerEvent<u64>| {
                    deliveries.fetch_add(1, Ordering::Relaxed);
                    black_box(event.sequence);
                }))
                .expect("benchmark subscriber count is below the limit");
        }

        let new_time = measure(|index| {
            let outcome = if index % 2 == 0 {
                dispatcher.dispatch_enter(SOURCE, index)
            } else {
                dispatcher.dispatch_leave(SOURCE, index)
            };
            black_box(outcome.event().map_or(0, |event| event.sequence));
        });

        let expected_deliveries =
            (WARMUP_ITERATIONS + SAMPLE_ROUNDS as u64 * ITERATIONS) * subscriber_count as u64;
        assert_eq!(
            legacy_deliveries.load(Ordering::Relaxed),
            expected_deliveries
        );
        assert_eq!(new_deliveries.load(Ordering::Relaxed), expected_deliveries);

        let legacy_ns = legacy_time.as_nanos() as f64 / ITERATIONS as f64;
        let new_ns = new_time.as_nanos() as f64 / ITERATIONS as f64;
        let ratio = new_time.as_secs_f64() / legacy_time.as_secs_f64();
        let locked_ns = locked_time.as_nanos() as f64 / ITERATIONS as f64;
        let locked_ratio = new_time.as_secs_f64() / locked_time.as_secs_f64();
        println!(
            "subscribers={subscriber_count:2}: direct={legacy_ns:8.2} ns, \
             locked_legacy={locked_ns:8.2} ns, component={new_ns:8.2} ns; \
             ratio/direct={ratio:.4}, ratio/locked={locked_ratio:.4}"
        );
        assert_eq!(
            locked_deliveries.load(Ordering::Relaxed),
            expected_deliveries
        );
    }
}
