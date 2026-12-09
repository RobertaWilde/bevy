//! The thread-safe entry point used by the startup flow.
//!
//! [`DeviceCapabilityDetector`] combines:
//! - concurrent, deadline-bounded execution of pluggable [`ProbeSource`]s
//!   (timeouts and panics are contained per source),
//! - the pure deterministic evaluator,
//! - a hard-capped LRU cache with per-key single-flight coalescing so concurrent
//!   callers never run duplicate probes or observe divergent conclusions,
//! - structured events and atomic stats for observable degradation.

use alloc::sync::Arc;
use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::cache::BoundedLruCache;
use crate::evaluate::{evaluate, DeviceProfile};
use crate::observability::{
    lock_recover, timeout_ms, EventLog, FanoutSink, ProbeEvent, ProbeEventSink, ProbeStats,
    StatsSnapshot,
};
use crate::signals::{DeviceSignals, ProbeSource, SignalFragment, SourceError};
use crate::tier::DeviceTier;

/// Default per-source deadline. Slow platform queries (e.g. `getprop`) respond
/// in single-digit milliseconds on real devices; this only bounds pathology.
pub const DEFAULT_SOURCE_TIMEOUT: Duration = Duration::from_millis(100);

/// Default overall deadline for one probe pass across all sources.
pub const DEFAULT_OVERALL_TIMEOUT: Duration = Duration::from_millis(250);

/// Cache key used by the one-device startup entry point.
pub const DEFAULT_KEY: &str = "local-device";

/// Configuration for [`DeviceCapabilityDetector`].
pub struct DetectorConfig {
    /// Observation sources run concurrently on every cold probe.
    pub sources: Vec<Arc<dyn ProbeSource>>,
    /// Maximum cached conclusions (clamped to the crate hard ceiling).
    pub cache_capacity: usize,
    /// Deadline for each individual source.
    pub source_timeout: Duration,
    /// Overall deadline for the whole source phase.
    pub overall_timeout: Duration,
    /// Additional event sinks receiving every event (the internal ring always
    /// records events as well).
    pub event_sinks: Vec<Arc<dyn ProbeEventSink>>,
}

impl Default for DetectorConfig {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            cache_capacity: crate::cache::DEFAULT_CACHE_CAPACITY,
            source_timeout: DEFAULT_SOURCE_TIMEOUT,
            overall_timeout: DEFAULT_OVERALL_TIMEOUT,
            event_sinks: Vec::new(),
        }
    }
}

impl DetectorConfig {
    /// Adds a source.
    pub fn with_source(mut self, source: Arc<dyn ProbeSource>) -> Self {
        self.sources.push(source);
        self
    }

    /// Replaces the cache capacity (clamped to the hard ceiling).
    pub fn with_cache_capacity(mut self, capacity: usize) -> Self {
        self.cache_capacity = capacity;
        self
    }

    /// Sets the per-source timeout.
    pub fn with_source_timeout(mut self, timeout: Duration) -> Self {
        self.source_timeout = timeout;
        self
    }

    /// Sets the overall probe deadline.
    pub fn with_overall_timeout(mut self, timeout: Duration) -> Self {
        self.overall_timeout = timeout;
        self
    }

    /// Adds an event sink.
    pub fn with_event_sink(mut self, sink: Arc<dyn ProbeEventSink>) -> Self {
        self.event_sinks.push(sink);
        self
    }
}

/// Result of running one source under the bounded executor.
enum SourceAttempt {
    Ok {
        fragment: Box<SignalFragment>,
        elapsed_us: u64,
    },
    Failed {
        error: SourceError,
    },
    Timeout,
    Panicked,
}

/// Thread-safe device capability detector.
///
/// Construct with [`DeviceCapabilityDetector::new`] (or
/// [`DeviceCapabilityDetector::with_platform_sources`] for real platform
/// collection), then call [`DeviceCapabilityDetector::detect`] from the startup
/// flow. The handle is `Arc`-shareable across threads.
pub struct DeviceCapabilityDetector {
    config: DetectorConfig,
    cache: Mutex<BoundedLruCache<String, Arc<DeviceProfile>>>,
    inflight: Mutex<HashMap<String, Arc<OnceLock<Arc<DeviceProfile>>>>>,
    stats: Arc<ProbeStats>,
    events: Arc<EventLog>,
    sink: Arc<dyn ProbeEventSink>,
}

impl std::fmt::Debug for DeviceCapabilityDetector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCapabilityDetector")
            .field("sources", &self.config.sources.len())
            .field("cache_len", &self.cache_len())
            .field("cache_capacity", &self.cache_capacity())
            .field("source_timeout", &self.config.source_timeout)
            .field("overall_timeout", &self.config.overall_timeout)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl DeviceCapabilityDetector {
    /// Creates a detector from configuration.
    pub fn new(config: DetectorConfig) -> Arc<Self> {
        let events = EventLog::new();
        let mut sinks: Vec<Arc<dyn ProbeEventSink>> =
            Vec::with_capacity(config.event_sinks.len() + 1);
        sinks.push(events.clone());
        sinks.extend(config.event_sinks.iter().cloned());
        let sink = FanoutSink::new(sinks);
        Arc::new(Self {
            cache: Mutex::new(BoundedLruCache::new(config.cache_capacity)),
            inflight: Mutex::new(HashMap::new()),
            stats: Arc::new(ProbeStats::default()),
            events,
            sink,
            config,
        })
    }

    /// Creates a detector wired to the real platform collectors available on
    /// the current OS (CPU/memory/identity; GPU is supplied by the graphics
    /// backend via [`GpuReportSource`] or
    /// [`Self::resolve_signals`]).
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn with_platform_sources() -> Arc<Self> {
        use crate::platform::{CpuSource, IdentitySource, MemorySource};
        Self::new(
            DetectorConfig::default()
                .with_source(Arc::new(IdentitySource::new()))
                .with_source(Arc::new(CpuSource::new()))
                .with_source(Arc::new(MemorySource::new())),
        )
    }

    /// The configured hard-clamped cache capacity.
    pub fn cache_capacity(&self) -> usize {
        lock_recover(&self.cache).capacity()
    }

    /// Current number of cached conclusions (always `<= capacity`).
    pub fn cache_len(&self) -> usize {
        lock_recover(&self.cache).len()
    }

    /// Atomic counters snapshot.
    pub fn stats(&self) -> StatsSnapshot {
        self.stats.snapshot()
    }

    /// The internal bounded event ring (also available as a sink).
    pub fn event_log(&self) -> Arc<EventLog> {
        self.events.clone()
    }

    /// Recent structured events (oldest first).
    pub fn recent_events(&self) -> Vec<ProbeEvent> {
        self.events.recent()
    }

    /// Clears the conclusion cache. Concurrent in-flight probes keep their
    /// single-flight slots; new probes repopulate the cache.
    pub fn clear_cache(&self) {
        lock_recover(&self.cache).clear();
    }

    /// Runs the full startup probe for the local device and returns the shared
    /// conclusion. Concurrent calls with no cached result are coalesced per
    /// fingerprint; all callers receive the same [`DeviceProfile`].
    pub fn detect(&self) -> Arc<DeviceProfile> {
        self.detect_with_key(DEFAULT_KEY)
    }

    /// Like [`Self::detect`], but caches under an explicit key.
    ///
    /// The default startup path uses [`Self::detect`]; this entry point is
    /// useful when the host already owns a stable device identifier.
    pub fn detect_with_key(&self, key: &str) -> Arc<DeviceProfile> {
        self.resolve(key, || self.collect_and_evaluate(key))
    }

    /// Evaluates already-collected signals through the cache/single-flight
    /// layer. This is the primary integration entry for a startup flow that
    /// obtains a GPU adapter report from its graphics backend:
    ///
    /// ```ignore
    /// let signals = DeviceSignals { gpu: Some(GpuInfo::from(&adapter_info)), .. };
    /// let profile = detector.resolve_signals(&signals.fingerprint(), signals);
    /// ```
    pub fn resolve_signals(&self, key: &str, signals: DeviceSignals) -> Arc<DeviceProfile> {
        self.resolve(key, || {
            let mut profile = evaluate(&signals);
            profile.key = key.to_owned();
            profile
        })
    }

    /// Runs the pure evaluator without caching or source execution.
    pub fn evaluate(&self, signals: &DeviceSignals) -> DeviceProfile {
        evaluate(signals)
    }

    /// Shared cache + per-key single-flight implementation.
    fn resolve<F>(&self, key: &str, produce: F) -> Arc<DeviceProfile>
    where
        F: FnOnce() -> DeviceProfile + Send,
    {
        if let Some(cached) = lock_recover(&self.cache).get(&key.to_owned()) {
            self.stats
                .cache_hits
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.emit(ProbeEvent::CacheHit {
                key: key.to_owned(),
            });
            return cached;
        }

        let slot = {
            let mut inflight = lock_recover(&self.inflight);
            if let Some(slot) = inflight.get(key) {
                slot.clone()
            } else {
                let slot = Arc::new(OnceLock::<Arc<DeviceProfile>>::new());
                inflight.insert(key.to_owned(), slot.clone());
                slot
            }
        };

        let profile: Arc<DeviceProfile> = slot
            .get_or_init(|| {
                let produced = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(produce))
                {
                    Ok(profile) => profile,
                    Err(_) => {
                        self.stats
                            .source_panics
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        DeviceProfile::safe_fallback(key, "probe evaluation panicked")
                    }
                };
                let profile = Arc::new(produced);
                let evicted = lock_recover(&self.cache).insert(key.to_owned(), profile.clone());
                if let Some((evicted_key, _)) = evicted {
                    self.emit(ProbeEvent::CacheEvicted { key: evicted_key });
                }
                self.stats
                    .probes
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.stats
                    .cache_misses
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.stats.count_decision(profile.tier);
                profile
            })
            .clone();

        let mut inflight = lock_recover(&self.inflight);
        if let Some(current) = inflight.get(key)
            && Arc::ptr_eq(current, &slot)
        {
            inflight.remove(key);
        }

        profile
    }

    /// Collects all sources concurrently under the overall deadline, merges
    /// the fragments and evaluates the result.
    fn collect_and_evaluate(&self, key: &str) -> DeviceProfile {
        let started = Instant::now();
        let deadline = started + self.config.overall_timeout;
        let mut merged = DeviceSignals::empty();
        let mut timeouts = 0u32;
        let mut failures = 0u32;

        // Spawn one bounded attempt per source; all attempts run concurrently.
        let mut receivers = Vec::with_capacity(self.config.sources.len());
        for source in &self.config.sources {
            let name = source.name().to_owned();
            self.emit(ProbeEvent::SourceStarted {
                source: name.clone(),
            });
            let (tx, rx) = mpsc::channel();
            let source = source.clone();
            let spawned = thread::Builder::new()
                .name(format!("dcap-probe-{name}"))
                .spawn(move || {
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| source.collect()));
                    let message = match result {
                        Ok(Ok(fragment)) => WorkerMessage::Collected(Box::new(Ok(fragment))),
                        Ok(Err(error)) => WorkerMessage::Collected(Box::new(Err(error))),
                        Err(_) => WorkerMessage::Panicked,
                    };
                    let _ = tx.send(message);
                });
            match spawned {
                Ok(_) => receivers.push((name, rx, Instant::now())),
                Err(_) => {
                    failures += 1;
                    self.stats
                        .source_failures
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::SourceFailed {
                        source: name,
                        detail: "failed to spawn probe thread".into(),
                    });
                }
            }
        }

        for (name, rx, attempt_started) in receivers {
            let overall_remaining = deadline.saturating_duration_since(Instant::now());
            let wait = self.config.source_timeout.min(overall_remaining);
            let attempt = match rx.recv_timeout(wait) {
                Ok(WorkerMessage::Collected(payload)) => match *payload {
                    Ok(fragment) => SourceAttempt::Ok {
                        fragment: Box::new(fragment),
                        elapsed_us: attempt_started.elapsed().as_micros() as u64,
                    },
                    Err(error) => SourceAttempt::Failed { error },
                },
                Ok(WorkerMessage::Panicked) => SourceAttempt::Panicked,
                Err(mpsc::RecvTimeoutError::Timeout) => SourceAttempt::Timeout,
                Err(mpsc::RecvTimeoutError::Disconnected) => SourceAttempt::Failed {
                    error: SourceError::Unavailable("probe worker disconnected".into()),
                },
            };

            match attempt {
                SourceAttempt::Ok {
                    fragment,
                    elapsed_us,
                } => {
                    self.emit(ProbeEvent::SourceSucceeded {
                        source: name.clone(),
                        elapsed_us,
                    });
                    merge_fragment(&mut merged, *fragment);
                }
                SourceAttempt::Failed { error, .. } => {
                    failures += 1;
                    self.stats
                        .source_failures
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::SourceFailed {
                        source: name,
                        detail: error.to_string(),
                    });
                }
                SourceAttempt::Timeout => {
                    timeouts += 1;
                    self.stats
                        .source_timeouts
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::SourceTimeout {
                        source: name,
                        timeout_ms: timeout_ms(self.config.source_timeout),
                    });
                }
                SourceAttempt::Panicked => {
                    failures += 1;
                    self.stats
                        .source_panics
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::SourcePanicked { source: name });
                }
            }
        }

        // If the caller used the default key but sources produced an identity,
        // prefer the derived fingerprint as the cache identity. The `key`
        // argument stays as the explicit fallback namespace.
        let fingerprint = merged.fingerprint();
        let cache_key = if key == DEFAULT_KEY && fingerprint != "unknown-device" {
            fingerprint
        } else {
            key.to_owned()
        };

        let mut profile = evaluate(&merged);
        profile.key = cache_key.clone();

        // Surface collection degradation on the profile itself.
        if timeouts > 0 || failures > 0 {
            use crate::evaluate::ProfileFlags;
            use crate::evaluate::ProfileReason;
            profile.flags.insert(ProfileFlags::DEGRADED_SOURCES);
            if profile.reasons.len() < 32 {
                profile
                    .reasons
                    .push(ProfileReason::DegradedSources { timeouts, failures });
            }
        }

        // Derive observability counters/events from the pure decision.
        for reason in &profile.reasons {
            match reason {
                crate::evaluate::ProfileReason::ValueRejected {
                    field: field_name,
                    detail,
                } => {
                    self.stats
                        .rejected_signals
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::SignalRejected {
                        field: (*field_name).to_owned(),
                        detail: detail.clone(),
                    });
                }
                crate::evaluate::ProfileReason::ForgerySuspected { detail } => {
                    self.stats
                        .forgery_detections
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::ForgeryDetected {
                        detail: detail.clone(),
                    });
                }
                crate::evaluate::ProfileReason::ReportTampered { source, detail } => {
                    self.stats
                        .tampered_reports
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    self.emit(ProbeEvent::TamperedReport {
                        source: source.clone(),
                        detail: detail.clone(),
                    });
                }
                _ => {}
            }
        }

        let elapsed_us = started.elapsed().as_micros() as u64;
        if profile.tier == DeviceTier::Unknown {
            self.emit(ProbeEvent::FallbackUnknown {
                key: cache_key.clone(),
                reason: "no trustworthy evidence".into(),
            });
        }
        self.emit(ProbeEvent::DecisionMade {
            key: cache_key,
            tier: profile.tier,
            score: profile.score,
            confidence: profile.confidence,
            elapsed_us,
        });

        profile
    }

    fn emit(&self, event: ProbeEvent) {
        self.sink.record(event);
    }
}

/// Worker message. The large `Result` payload is boxed so the enum variants
/// have a small, uniform size (clippy `large_enum_variant`).
enum WorkerMessage {
    Collected(Box<Result<SignalFragment, SourceError>>),
    Panicked,
}

impl DeviceProfile {
    /// Total safe fallback used if even evaluation panics.
    pub(crate) fn safe_fallback(key: &str, _reason: &str) -> Self {
        use crate::evaluate::ProfileFlags;
        use crate::tier::QualityLevel;
        Self {
            key: key.to_owned(),
            tier: DeviceTier::Unknown,
            quality: QualityLevel::Low,
            score: 0,
            confidence: 0,
            flags: ProfileFlags::DEGRADED_SOURCES,
            reasons: Vec::new(),
        }
    }
}

/// Merges a source fragment into the accumulated signals.
///
/// Scalar fields use first-non-empty-wins; claims are appended under the global
/// cap. This is public so custom startup collectors can reuse the same merge
/// semantics.
pub fn merge_fragment(target: &mut DeviceSignals, fragment: SignalFragment) {
    if let Some(identity) = fragment.identity {
        let current = &mut target.identity;
        if current.model.is_none() {
            current.model = identity.model;
        }
        if current.manufacturer.is_none() {
            current.manufacturer = identity.manufacturer;
        }
        if current.brand.is_none() {
            current.brand = identity.brand;
        }
        if current.board.is_none() {
            current.board = identity.board;
        }
        if current.hardware.is_none() {
            current.hardware = identity.hardware;
        }
        if current.soc.is_none() {
            current.soc = identity.soc;
        }
        if current.abi.is_none() {
            current.abi = identity.abi;
        }
        if current.os.is_none() {
            current.os = identity.os;
        }
        if current.os_version.is_none() {
            current.os_version = identity.os_version;
        }
    }
    if let Some(cpu) = fragment.cpu {
        if target.cpu.logical_cores.is_none() {
            target.cpu.logical_cores = cpu.logical_cores;
        }
        if target.cpu.max_freq_mhz.is_none() {
            target.cpu.max_freq_mhz = cpu.max_freq_mhz;
        }
        if target.cpu.part.is_none() {
            target.cpu.part = cpu.part;
        }
    }
    if let Some(memory) = fragment.memory {
        if target.memory.total_bytes.is_none() {
            target.memory.total_bytes = memory.total_bytes;
        }
        if target.memory.available_bytes.is_none() {
            target.memory.available_bytes = memory.available_bytes;
        }
    }
    if target.gpu.is_none() {
        target.gpu = fragment.gpu;
    }
    if let Some(display) = fragment.display {
        if target.display.width_px.is_none() {
            target.display.width_px = display.width_px;
        }
        if target.display.height_px.is_none() {
            target.display.height_px = display.height_px;
        }
        if target.display.refresh_rate_hz.is_none() {
            target.display.refresh_rate_hz = display.refresh_rate_hz;
        }
        if target.display.density_dpi.is_none() {
            target.display.density_dpi = display.density_dpi;
        }
    }
    for claim in fragment.claims {
        target.push_claim(claim);
    }
}

/// Convenience constructor for a static GPU source fed by the graphics backend.
pub struct GpuReportSource {
    gpu: Arc<crate::signals::GpuInfo>,
}

impl GpuReportSource {
    /// Wraps a GPU observation as a [`ProbeSource`].
    pub fn new(gpu: crate::signals::GpuInfo) -> Arc<Self> {
        Arc::new(Self { gpu: Arc::new(gpu) })
    }
}

impl ProbeSource for GpuReportSource {
    fn name(&self) -> &str {
        "gpu-adapter-report"
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        Ok(SignalFragment {
            gpu: Some((*self.gpu).clone()),
            ..SignalFragment::default()
        })
    }
}

/// Test/double source returning a fixed fragment or error/delay behavior.
#[derive(Clone)]
pub struct FakeSource {
    name: String,
    fragment: Option<SignalFragment>,
    error: Option<SourceError>,
    delay: Option<Duration>,
    panic: bool,
    calls: Arc<std::sync::atomic::AtomicU64>,
}

impl FakeSource {
    /// Creates a fake source returning `fragment`.
    pub fn ok(name: impl Into<String>, fragment: SignalFragment) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            fragment: Some(fragment),
            error: None,
            delay: None,
            panic: false,
            calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Creates a fake source returning an error.
    pub fn error(name: impl Into<String>, error: SourceError) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            fragment: None,
            error: Some(error),
            delay: None,
            panic: false,
            calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Creates a source that sleeps then returns the fragment.
    pub fn delayed(
        name: impl Into<String>,
        fragment: SignalFragment,
        delay: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            fragment: Some(fragment),
            error: None,
            delay: Some(delay),
            panic: false,
            calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Creates a source that always panics.
    pub fn panicking(name: impl Into<String>) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            fragment: None,
            error: None,
            delay: None,
            panic: true,
            calls: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }

    /// Number of times `collect` was invoked.
    pub fn call_count(&self) -> u64 {
        self.calls.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl ProbeSource for FakeSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn collect(&self) -> Result<SignalFragment, SourceError> {
        self.calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(delay) = self.delay {
            thread::sleep(delay);
        }
        if self.panic {
            panic!("FakeSource '{}' intentionally panicked", self.name);
        }
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(self.fragment.clone().unwrap_or_default())
    }
}

// Re-exported for convenience in integration tests.
pub use crate::signals::DeviceSignals as Signals;
