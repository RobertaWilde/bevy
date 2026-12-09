//! Observable degradation: every probe decision and every failure mode emits
//! structured [`ProbeEvent`]s and updates lock-free [`ProbeStats`].

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::tier::DeviceTier;

/// Hard upper bound on the in-memory event ring. Events beyond it are dropped
/// (and counted) so a misbehaving source cannot grow memory without limit.
pub const DEFAULT_EVENT_RING_CAPACITY: usize = 256;

/// Structured events emitted while probing and deciding.
#[derive(Debug, Clone, PartialEq)]
pub enum ProbeEvent {
    /// A source started collecting.
    SourceStarted {
        /// Name of the source.
        source: String,
    },
    /// A source returned a fragment.
    SourceSucceeded {
        /// Name of the source.
        source: String,
        /// Wall time spent collecting, in microseconds.
        elapsed_us: u64,
    },
    /// A source did not respond within its deadline.
    SourceTimeout {
        /// Name of the source that timed out.
        source: String,
        /// Configured deadline in milliseconds.
        timeout_ms: u64,
    },
    /// A source returned an error or its worker vanished.
    SourceFailed {
        /// Name of the source.
        source: String,
        /// Error description.
        detail: String,
    },
    /// A source worker panicked; the panic was caught.
    SourcePanicked {
        /// Name of the panicking source.
        source: String,
    },
    /// A text/numeric field was sanitized or rejected as implausible.
    SignalRejected {
        /// Dotted field name that was rejected.
        field: String,
        /// Rejection reason.
        detail: String,
    },
    /// Forged/inconsistent device identity detected across channels.
    ForgeryDetected {
        /// Description of the contradictory evidence.
        detail: String,
    },
    /// A self-reported capability claim conflicted with physical evidence.
    TamperedReport {
        /// Reporting channel or claim source.
        source: String,
        /// Description of the conflict.
        detail: String,
    },
    /// The final decision was made.
    DecisionMade {
        /// Cache/identity key.
        key: String,
        /// Final tier.
        tier: DeviceTier,
        /// Fused score.
        score: u16,
        /// Confidence in `0..=100`.
        confidence: u8,
        /// Probe elapsed time in microseconds.
        elapsed_us: u64,
    },
    /// A cached conclusion was reused.
    CacheHit {
        /// Cache key that hit.
        key: String,
    },
    /// A cache entry was evicted under the hard capacity bound.
    CacheEvicted {
        /// Key of the evicted entry.
        key: String,
    },
    /// No usable evidence existed; the conservative unknown tier was returned.
    FallbackUnknown {
        /// Cache/identity key.
        key: String,
        /// Why no evidence was available.
        reason: String,
    },
}

/// Sink for probe events. The Bevy integration forwards events to `tracing`;
/// tests and embedders can supply their own sink.
pub trait ProbeEventSink: Send + Sync {
    /// Records one event. Implementations must be non-blocking and must not
    /// panic (the detector fans events out from its probe path).
    fn record(&self, event: ProbeEvent);
}

/// A bounded ring buffer of recent events plus a drop counter.
#[derive(Debug)]
pub struct EventLog {
    capacity: usize,
    events: Mutex<VecDeque<ProbeEvent>>,
    dropped: AtomicU64,
}

impl EventLog {
    /// Creates a ring with the default capacity.
    pub fn new() -> Arc<Self> {
        Self::with_capacity(DEFAULT_EVENT_RING_CAPACITY)
    }

    /// Creates a ring with an explicit capacity (clamped to at least 1).
    pub fn with_capacity(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            capacity: capacity.max(1),
            events: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            dropped: AtomicU64::new(0),
        })
    }

    /// Returns a snapshot of the retained events (oldest first).
    pub fn recent(&self) -> Vec<ProbeEvent> {
        let guard = lock_recover(&self.events);
        guard.iter().cloned().collect()
    }

    /// Number of events dropped because the ring was full.
    pub fn dropped_count(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Removes all retained events.
    pub fn clear(&self) {
        lock_recover(&self.events).clear();
    }

    fn push(&self, event: ProbeEvent) {
        let mut guard = lock_recover(&self.events);
        if guard.len() >= self.capacity {
            guard.pop_front();
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        guard.push_back(event);
    }
}

impl Default for EventLog {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_EVENT_RING_CAPACITY,
            events: Mutex::new(VecDeque::new()),
            dropped: AtomicU64::new(0),
        }
    }
}

impl ProbeEventSink for EventLog {
    fn record(&self, event: ProbeEvent) {
        self.push(event);
    }
}

/// Fan-out sink that delivers each event to every downstream sink.
pub struct FanoutSink {
    sinks: Vec<Arc<dyn ProbeEventSink>>,
}

impl FanoutSink {
    /// Creates a fan-out over the given sinks.
    pub fn new(sinks: Vec<Arc<dyn ProbeEventSink>>) -> Arc<Self> {
        Arc::new(Self { sinks })
    }
}

impl ProbeEventSink for FanoutSink {
    fn record(&self, event: ProbeEvent) {
        for sink in &self.sinks {
            sink.record(event.clone());
        }
    }
}

/// Lock-free counters for the detector's lifetime.
#[derive(Debug, Default)]
pub struct ProbeStats {
    /// Number of full probe evaluations (cache misses that produced a decision).
    pub probes: AtomicU64,
    /// Cache hits.
    pub cache_hits: AtomicU64,
    /// Cache misses / newly produced conclusions.
    pub cache_misses: AtomicU64,
    /// Source deadlines exceeded.
    pub source_timeouts: AtomicU64,
    /// Source errors or vanished workers.
    pub source_failures: AtomicU64,
    /// Caught source panics.
    pub source_panics: AtomicU64,
    /// Sanitized/rejected signal fields.
    pub rejected_signals: AtomicU64,
    /// Tampered capability claims rejected.
    pub tampered_reports: AtomicU64,
    /// Forgery/conflict detections.
    pub forgery_detections: AtomicU64,
    /// Decisions per tier.
    pub low_decisions: AtomicU64,
    /// Number of `Mid` decisions.
    pub mid_decisions: AtomicU64,
    /// Number of `High` decisions.
    pub high_decisions: AtomicU64,
    /// Number of `Unknown` decisions.
    pub unknown_decisions: AtomicU64,
}

/// Plain-data snapshot of [`ProbeStats`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Total produced probes.
    pub probes: u64,
    /// Cache hits.
    pub cache_hits: u64,
    /// Cache misses / newly produced conclusions.
    pub cache_misses: u64,
    /// Source deadlines exceeded.
    pub source_timeouts: u64,
    /// Source errors or vanished workers.
    pub source_failures: u64,
    /// Caught source panics.
    pub source_panics: u64,
    /// Sanitized/rejected signal fields.
    pub rejected_signals: u64,
    /// Tampered claims rejected.
    pub tampered_reports: u64,
    /// Forgery detections.
    pub forgery_detections: u64,
    /// `Low` decision count.
    pub low_decisions: u64,
    /// `Mid` decision count.
    pub mid_decisions: u64,
    /// `High` decision count.
    pub high_decisions: u64,
    /// `Unknown` decision count.
    pub unknown_decisions: u64,
}

impl ProbeStats {
    /// Takes a consistent-ish snapshot (each counter is independently atomic).
    pub fn snapshot(&self) -> StatsSnapshot {
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        StatsSnapshot {
            probes: load(&self.probes),
            cache_hits: load(&self.cache_hits),
            cache_misses: load(&self.cache_misses),
            source_timeouts: load(&self.source_timeouts),
            source_failures: load(&self.source_failures),
            source_panics: load(&self.source_panics),
            rejected_signals: load(&self.rejected_signals),
            tampered_reports: load(&self.tampered_reports),
            forgery_detections: load(&self.forgery_detections),
            low_decisions: load(&self.low_decisions),
            mid_decisions: load(&self.mid_decisions),
            high_decisions: load(&self.high_decisions),
            unknown_decisions: load(&self.unknown_decisions),
        }
    }

    pub(crate) fn count_decision(&self, tier: DeviceTier) {
        match tier {
            DeviceTier::Low => self.low_decisions.fetch_add(1, Ordering::Relaxed),
            DeviceTier::Mid => self.mid_decisions.fetch_add(1, Ordering::Relaxed),
            DeviceTier::High => self.high_decisions.fetch_add(1, Ordering::Relaxed),
            DeviceTier::Unknown => self.unknown_decisions.fetch_add(1, Ordering::Relaxed),
        };
    }
}

/// Lock a mutex while recovering from a poisoned lock (a panicking critical
/// section must not take down the startup flow).
pub(crate) fn lock_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Formats a timeout for events.
pub(crate) fn timeout_ms(timeout: Duration) -> u64 {
    timeout.as_millis().min(u128::from(u64::MAX)) as u64
}
