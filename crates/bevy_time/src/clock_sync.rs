//! Monotonic clock synchronization for client/server applications.
//!
//! Two machines never run their clocks at exactly the same frequency. A fixed
//! offset correction therefore drifts over time, which is especially harmful
//! for short gameplay windows such as ability validation. [`ClockSync`] uses
//! NTP-style four-timestamp exchanges to estimate both:
//!
//! * the offset between the server and client clocks, and
//! * the relative frequency error ("skew") between the two clocks.
//!
//! The frequency estimate is what prevents a growing error during long
//! sessions. Offset-only correction can look correct after one exchange and
//! still be seconds off a day later.
//!
//! # Protocol
//!
//! The application owns message transport. For every exchange:
//!
//! 1. The client calls [`ClockSync::client_request`] with its monotonic clock
//!    reading.
//! 2. The server timestamps arrival and departure with its own monotonic clock
//!    and calls [`ClockSyncRequest::respond`].
//! 3. The client calls [`ClockSync::client_receive`] with its local arrival
//!    time.
//!
//! ```no_run
//! # use bevy_time::clock_sync::{ClockSync, ClockSyncConfig};
//! # use core::time::Duration;
//! # let client = ClockSync::new(ClockSyncConfig::default());
//! # let (client_send, server_receive, server_send, client_receive) =
//! #     (Duration::ZERO, Duration::ZERO, Duration::ZERO, Duration::ZERO);
//! let request = client.client_request(client_send);
//! let response = request.respond(server_receive, server_send);
//! client.client_receive(response, client_receive).unwrap();
//!
//! let server_time = client.server_time_at(client_send).unwrap();
//! ```
//!
//! All timestamps are [`Duration`]s measured from the same local monotonic
//! epoch used by each endpoint. The epochs do not need to match.
//!
//! # Frame cost and concurrency
//!
//! [`ClockSync::poll_request`] is intended to be called once per frame. It
//! performs one atomic compare-exchange and returns `None` until the configured
//! interval elapses, so the normal per-frame cost does not allocate or take a
//! lock. Published estimates are read from a seqlock made of atomics and are
//! also lock-free. Request bookkeeping and sample ingestion use a mutex, but
//! that work only happens when a synchronization response arrives.
//!
//! Multiple threads may issue requests, process responses, read synchronized
//! time, and reconnect through clones of the same [`ClockSync`]. Session and
//! sequence validation prevents a response from a previous connection from
//! updating the new estimate.

use alloc::{collections::VecDeque, vec::Vec};
use bevy_ecs::resource::Resource;
use bevy_platform::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    Arc, Mutex,
};
use core::{fmt, time::Duration};

const NANOS_PER_SEC: i128 = 1_000_000_000;

/// Configuration for [`ClockSync`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serialize", derive(serde::Deserialize, serde::Serialize))]
pub struct ClockSyncConfig {
    /// Maximum number of timestamp samples retained for the frequency fit.
    ///
    /// Keeping a long history is important: the samples span, not just their
    /// count, determines how accurately the relative clock frequency can be
    /// estimated.
    pub max_samples: usize,
    /// Maximum number of requests that may be in flight at once.
    pub max_in_flight: usize,
    /// Responses with a round-trip time above this limit are discarded.
    pub max_round_trip: Duration,
    /// Minimum interval between requests returned by
    /// [`ClockSync::poll_request`].
    pub sync_interval: Duration,
    /// Number of samples required before a non-zero skew is applied.
    pub min_samples_for_skew: usize,
    /// Minimum sample span required before a non-zero skew is applied.
    pub min_skew_span: Duration,
    /// Maximum accepted absolute frequency error, in parts per billion.
    pub max_frequency_error_ppb: i64,
}

impl Default for ClockSyncConfig {
    fn default() -> Self {
        Self {
            max_samples: 4096,
            max_in_flight: 8,
            max_round_trip: Duration::from_secs(1),
            sync_interval: Duration::from_secs(10),
            min_samples_for_skew: 8,
            min_skew_span: Duration::from_secs(30),
            max_frequency_error_ppb: 1_000_000,
        }
    }
}

impl ClockSyncConfig {
    fn sanitized(mut self) -> Self {
        self.max_samples = self.max_samples.max(2);
        self.max_in_flight = self.max_in_flight.max(1);
        self.min_samples_for_skew = self.min_samples_for_skew.max(2).min(self.max_samples);
        self.max_frequency_error_ppb = self
            .max_frequency_error_ppb
            .unsigned_abs()
            .min(i64::MAX as u64) as i64;
        self
    }
}

/// A synchronization request sent from the client to the server.
///
/// The fields are public so applications can serialize the request with their
/// networking layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serialize", derive(serde::Deserialize, serde::Serialize))]
pub struct ClockSyncRequest {
    /// Client session that issued the request.
    pub session: u64,
    /// Monotonically increasing request id within the session.
    pub sequence: u64,
    /// Client monotonic clock at transmission time.
    pub client_send: Duration,
}

impl ClockSyncRequest {
    /// Creates the server's response using the server's receive and send
    /// monotonic timestamps.
    #[must_use]
    pub fn respond(self, server_receive: Duration, server_send: Duration) -> ClockSyncResponse {
        ClockSyncResponse {
            session: self.session,
            sequence: self.sequence,
            client_send: self.client_send,
            server_receive,
            server_send,
        }
    }
}

/// A synchronization response sent from the server back to the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serialize", derive(serde::Deserialize, serde::Serialize))]
pub struct ClockSyncResponse {
    /// Echoed client session.
    pub session: u64,
    /// Echoed request id.
    pub sequence: u64,
    /// Echoed client transmission timestamp.
    pub client_send: Duration,
    /// Server monotonic clock when the request arrived.
    pub server_receive: Duration,
    /// Server monotonic clock when the response left.
    pub server_send: Duration,
}

/// A successfully processed clock sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serialize", derive(serde::Deserialize, serde::Serialize))]
pub struct ClockSyncEstimate {
    /// Estimated server-minus-client offset at [`Self::anchor`], in nanoseconds.
    pub offset_nanos: i64,
    /// Estimated server-minus-client frequency error, in parts per billion.
    pub skew_ppb: i64,
    /// Round-trip time of the anchor sample.
    pub round_trip: Duration,
    /// Worst-case offset uncertainty caused by network asymmetry.
    pub uncertainty: Duration,
    /// Total number of retained samples.
    pub samples: usize,
    /// Client clock reading at which [`Self::offset_nanos`] applies.
    pub anchor: Duration,
}

impl ClockSyncEstimate {
    /// Converts a client monotonic timestamp to the server's monotonic domain.
    ///
    /// Returns `None` when the resulting time would be negative or cannot be
    /// represented by [`Duration`].
    #[must_use]
    pub fn server_time_at(&self, client_time: Duration) -> Option<Duration> {
        let anchor = duration_to_i128_nanos(self.anchor);
        let client = duration_to_i128_nanos(client_time);
        let delta = client - anchor;
        let skew = i128::from(self.skew_ppb);
        let correction = div_round(delta * skew, NANOS_PER_SEC);
        let server = client + i128::from(self.offset_nanos) + correction;

        duration_from_i128_nanos(server)
    }

    /// Converts a server monotonic timestamp to the client's monotonic domain.
    #[must_use]
    pub fn client_time_at(&self, server_time: Duration) -> Option<Duration> {
        let anchor = duration_to_i128_nanos(self.anchor);
        let anchor_server = anchor + i128::from(self.offset_nanos);
        let server = duration_to_i128_nanos(server_time);
        let denominator = NANOS_PER_SEC + i128::from(self.skew_ppb);
        if denominator <= 0 {
            return None;
        }
        let delta = div_round((server - anchor_server) * NANOS_PER_SEC, denominator);

        duration_from_i128_nanos(anchor + delta)
    }
}

/// Errors produced while processing a clock synchronization response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serialize", derive(serde::Deserialize, serde::Serialize))]
pub enum ClockSyncError {
    /// No matching request is currently in flight.
    UnknownRequest,
    /// The response belongs to an earlier connection session.
    StaleSession,
    /// The response timestamps are internally inconsistent.
    InvalidTimestamps,
    /// The measured round-trip time exceeds [`ClockSyncConfig::max_round_trip`].
    RoundTripTooLarge,
}

impl fmt::Display for ClockSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRequest => f.write_str("no matching clock synchronization request"),
            Self::StaleSession => {
                f.write_str("clock synchronization response is from a stale session")
            }
            Self::InvalidTimestamps => {
                f.write_str("clock synchronization timestamps are inconsistent")
            }
            Self::RoundTripTooLarge => f.write_str("clock synchronization round trip is too large"),
        }
    }
}

impl core::error::Error for ClockSyncError {}

/// Shared, concurrency-safe client clock synchronization state.
///
/// Cloning this value creates another handle to the same synchronization
/// state, suitable for network threads and the main ECS world.
#[derive(Resource, Clone)]
pub struct ClockSync {
    inner: Arc<Inner>,
}

impl fmt::Debug for ClockSync {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClockSync")
            .field("config", &self.inner.config)
            .field("estimate", &self.estimate())
            .finish()
    }
}

impl Default for ClockSync {
    fn default() -> Self {
        Self::new(ClockSyncConfig::default())
    }
}

impl ClockSync {
    /// Creates a new client clock using `config`.
    #[must_use]
    pub fn new(config: ClockSyncConfig) -> Self {
        let config = config.sanitized();
        Self {
            inner: Arc::new(Inner {
                config,
                state: Mutex::new(State {
                    session: 1,
                    next_sequence: 0,
                    pending: VecDeque::new(),
                    samples: VecDeque::new(),
                }),
                serial: AtomicU64::new(0),
                valid: AtomicBool::new(false),
                anchor_client_ns: AtomicU64::new(0),
                anchor_offset_ns: AtomicI64::new(0),
                skew_ppb: AtomicI64::new(0),
                round_trip_ns: AtomicU64::new(0),
                uncertainty_ns: AtomicU64::new(0),
                sample_count: AtomicU64::new(0),
                next_request_at_ns: AtomicU64::new(0),
            }),
        }
    }

    /// Returns the sanitized configuration in use.
    #[must_use]
    pub fn config(&self) -> ClockSyncConfig {
        self.inner.config
    }

    /// Returns the current session id.
    #[must_use]
    pub fn session(&self) -> u64 {
        self.lock_state().session
    }

    /// Starts a fresh synchronization session.
    ///
    /// This clears all samples and in-flight requests, then generates a new
    /// session id. Responses from the old session are rejected. Call this after
    /// reconnecting or whenever either endpoint's monotonic epoch changes.
    ///
    /// Returns the new session id.
    pub fn reconnect(&self) -> u64 {
        let mut state = self.lock_state();
        state.session = state.session.wrapping_add(1).max(1);
        state.next_sequence = 0;
        state.pending.clear();
        state.samples.clear();
        self.inner.clear_published();
        self.inner.next_request_at_ns.store(0, Ordering::Release);
        state.session
    }

    /// Creates a request without applying the `sync_interval` rate limit.
    ///
    /// Most applications should call [`Self::poll_request`] once per frame
    /// instead.
    #[must_use]
    pub fn client_request(&self, client_send: Duration) -> ClockSyncRequest {
        let mut state = self.lock_state();
        let sequence = state.next_sequence;
        state.next_sequence = state.next_sequence.wrapping_add(1);
        let request = ClockSyncRequest {
            session: state.session,
            sequence,
            client_send,
        };

        if state.pending.len() >= self.inner.config.max_in_flight {
            state.pending.pop_front();
        }
        state.pending.push_back(Pending { request });

        request
    }

    /// Creates a request when the configured synchronization interval has
    /// elapsed, otherwise returns `None`.
    ///
    /// This is the recommended per-frame entry point. The rate-limit check is
    /// lock-free.
    #[must_use]
    pub fn poll_request(&self, now: Duration) -> Option<ClockSyncRequest> {
        let now_ns = duration_to_u64_nanos(now);
        let interval_ns = duration_to_u64_nanos(self.inner.config.sync_interval).max(1);

        loop {
            let next = self.inner.next_request_at_ns.load(Ordering::Relaxed);
            if now_ns < next {
                return None;
            }
            let next_request = now_ns.saturating_add(interval_ns);
            if self
                .inner
                .next_request_at_ns
                .compare_exchange_weak(next, next_request, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                break;
            }
        }

        Some(self.client_request(now))
    }

    /// Processes a response and updates the synchronized clock estimate.
    ///
    /// Stale, duplicate, malformed, or excessively slow responses are ignored
    /// and reported as an error.
    pub fn client_receive(
        &self,
        response: ClockSyncResponse,
        client_receive: Duration,
    ) -> Result<ClockSyncEstimate, ClockSyncError> {
        let mut state = self.lock_state();
        if response.session != state.session {
            return Err(ClockSyncError::StaleSession);
        }

        let Some(index) = state.pending.iter().position(|pending| {
            pending.request.sequence == response.sequence
                && pending.request.session == response.session
                && pending.request.client_send == response.client_send
        }) else {
            return Err(ClockSyncError::UnknownRequest);
        };
        state.pending.remove(index);

        if client_receive < response.client_send || response.server_send < response.server_receive {
            return Err(ClockSyncError::InvalidTimestamps);
        }

        let total = client_receive - response.client_send;
        let server_processing = response.server_send - response.server_receive;
        let Some(round_trip) = total.checked_sub(server_processing) else {
            return Err(ClockSyncError::InvalidTimestamps);
        };
        if round_trip > self.inner.config.max_round_trip {
            return Err(ClockSyncError::RoundTripTooLarge);
        }

        let t0 = duration_to_i128_nanos(response.client_send);
        let t1 = duration_to_i128_nanos(response.server_receive);
        let t2 = duration_to_i128_nanos(response.server_send);
        let t3 = duration_to_i128_nanos(client_receive);
        let offset = (t1 + t2 - t0 - t3) / 2;
        let Ok(offset_nanos) = i64::try_from(offset) else {
            return Err(ClockSyncError::InvalidTimestamps);
        };
        let midpoint = response.client_send + total / 2;

        if state.samples.len() >= self.inner.config.max_samples {
            state.samples.pop_front();
        }
        state.samples.push_back(Sample {
            midpoint,
            offset_nanos,
            round_trip,
        });

        let estimate = fit_estimate(&state.samples, self.inner.config)
            .ok_or(ClockSyncError::InvalidTimestamps)?;
        self.inner.publish(&estimate);
        Ok(estimate)
    }

    /// Alias for [`Self::client_receive`].
    pub fn handle_response(
        &self,
        response: ClockSyncResponse,
        client_receive: Duration,
    ) -> Result<ClockSyncEstimate, ClockSyncError> {
        self.client_receive(response, client_receive)
    }

    /// Returns the latest synchronization estimate.
    ///
    /// This read path is lock-free.
    #[must_use]
    pub fn estimate(&self) -> Option<ClockSyncEstimate> {
        self.inner.load_estimate()
    }

    /// Returns `true` if at least one valid sample has been processed.
    #[must_use]
    pub fn is_synchronized(&self) -> bool {
        self.inner.valid.load(Ordering::Acquire)
    }

    /// Converts a client monotonic timestamp to the server's monotonic domain.
    ///
    /// This read path is lock-free and applies both offset and drift.
    #[must_use]
    pub fn server_time_at(&self, client_time: Duration) -> Option<Duration> {
        self.estimate()?.server_time_at(client_time)
    }

    /// Converts a server monotonic timestamp to the client's monotonic domain.
    ///
    /// This read path is lock-free and applies both offset and drift.
    #[must_use]
    pub fn client_time_at(&self, server_time: Duration) -> Option<Duration> {
        self.estimate()?.client_time_at(server_time)
    }

    /// Returns the estimated server-minus-client offset at `client_time`, in
    /// nanoseconds.
    #[must_use]
    pub fn offset_at(&self, client_time: Duration) -> Option<i64> {
        let estimate = self.estimate()?;
        let server_time = estimate.server_time_at(client_time)?;
        let offset = duration_to_i128_nanos(server_time) - duration_to_i128_nanos(client_time);
        i64::try_from(offset).ok()
    }

    fn lock_state(&self) -> bevy_platform::sync::MutexGuard<'_, State> {
        match self.inner.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

struct Inner {
    config: ClockSyncConfig,
    state: Mutex<State>,
    serial: AtomicU64,
    valid: AtomicBool,
    anchor_client_ns: AtomicU64,
    anchor_offset_ns: AtomicI64,
    skew_ppb: AtomicI64,
    round_trip_ns: AtomicU64,
    uncertainty_ns: AtomicU64,
    sample_count: AtomicU64,
    next_request_at_ns: AtomicU64,
}

impl Inner {
    fn clear_published(&self) {
        self.serial.fetch_add(1, Ordering::AcqRel);
        self.valid.store(false, Ordering::Relaxed);
        self.serial.fetch_add(1, Ordering::Release);
    }

    fn publish(&self, estimate: &ClockSyncEstimate) {
        self.serial.fetch_add(1, Ordering::AcqRel);
        self.anchor_client_ns
            .store(duration_to_u64_nanos(estimate.anchor), Ordering::Relaxed);
        self.anchor_offset_ns
            .store(estimate.offset_nanos, Ordering::Relaxed);
        self.skew_ppb.store(estimate.skew_ppb, Ordering::Relaxed);
        self.round_trip_ns.store(
            duration_to_u64_nanos(estimate.round_trip),
            Ordering::Relaxed,
        );
        self.uncertainty_ns.store(
            duration_to_u64_nanos(estimate.uncertainty),
            Ordering::Relaxed,
        );
        self.sample_count
            .store(estimate.samples as u64, Ordering::Relaxed);
        self.valid.store(true, Ordering::Relaxed);
        self.serial.fetch_add(1, Ordering::Release);
    }

    fn load_estimate(&self) -> Option<ClockSyncEstimate> {
        loop {
            let serial_before = self.serial.load(Ordering::Acquire);
            if serial_before & 1 != 0 {
                core::hint::spin_loop();
                continue;
            }

            let valid = self.valid.load(Ordering::Relaxed);
            let estimate = ClockSyncEstimate {
                anchor: duration_from_u64_nanos(self.anchor_client_ns.load(Ordering::Relaxed)),
                offset_nanos: self.anchor_offset_ns.load(Ordering::Relaxed),
                skew_ppb: self.skew_ppb.load(Ordering::Relaxed),
                round_trip: duration_from_u64_nanos(self.round_trip_ns.load(Ordering::Relaxed)),
                uncertainty: duration_from_u64_nanos(self.uncertainty_ns.load(Ordering::Relaxed)),
                samples: self.sample_count.load(Ordering::Relaxed) as usize,
            };

            let serial_after = self.serial.load(Ordering::Acquire);
            if serial_before == serial_after {
                return valid.then_some(estimate);
            }
        }
    }
}

struct State {
    session: u64,
    next_sequence: u64,
    pending: VecDeque<Pending>,
    samples: VecDeque<Sample>,
}

#[derive(Clone, Copy)]
struct Pending {
    request: ClockSyncRequest,
}

#[derive(Debug, Clone, Copy)]
struct Sample {
    midpoint: Duration,
    offset_nanos: i64,
    round_trip: Duration,
}

fn fit_estimate(samples: &VecDeque<Sample>, config: ClockSyncConfig) -> Option<ClockSyncEstimate> {
    let latest = samples.back()?;
    // Use a recent minimum so a permanently slower link does not cause every
    // new sample to be rejected forever. The fit itself still uses the full
    // retained history for a long frequency baseline.
    let recent = samples.len().min(64);
    let best_round_trip = samples
        .iter()
        .skip(samples.len() - recent)
        .map(|sample| sample.round_trip)
        .min()?;
    let margin = (best_round_trip / 2).max(Duration::from_millis(1));
    let threshold = best_round_trip.saturating_add(margin);
    let inliers: Vec<&Sample> = samples
        .iter()
        .filter(|sample| sample.round_trip <= threshold)
        .collect();

    let anchor = inliers
        .iter()
        .copied()
        .min_by_key(|sample| sample.round_trip)
        .unwrap_or(latest);

    let mut skew_ppb = 0;
    if inliers.len() >= config.min_samples_for_skew {
        let first = inliers.first()?;
        let last = inliers.last()?;
        if last.midpoint.saturating_sub(first.midpoint) >= config.min_skew_span {
            let origin_ns = duration_to_i128_nanos(first.midpoint) as f64 / NANOS_PER_SEC as f64;
            let mut sum_x = 0.0;
            let mut sum_y = 0.0;

            for sample in &inliers {
                let x = duration_to_i128_nanos(sample.midpoint) as f64 / NANOS_PER_SEC as f64
                    - origin_ns;
                let y = sample.offset_nanos as f64;
                sum_x += x;
                sum_y += y;
            }

            let count = inliers.len() as f64;
            let mean_x = sum_x / count;
            let mean_y = sum_y / count;
            let mut covariance = 0.0;
            let mut variance = 0.0;
            for sample in &inliers {
                let x = duration_to_i128_nanos(sample.midpoint) as f64 / NANOS_PER_SEC as f64
                    - origin_ns
                    - mean_x;
                let y = sample.offset_nanos as f64 - mean_y;
                covariance += x * y;
                variance += x * x;
            }

            if variance > f64::EPSILON {
                let slope = covariance / variance;
                if slope.is_finite() {
                    let max_skew = i128::from(config.max_frequency_error_ppb);
                    // `y` is in nanoseconds and `x` is in seconds, so the
                    // slope is already nanoseconds per second, i.e. ppb.
                    let estimate = round_to_i128(slope);
                    skew_ppb = i64::try_from(estimate.clamp(-max_skew, max_skew)).unwrap_or(0);
                }
            }
        }
    }

    Some(ClockSyncEstimate {
        offset_nanos: anchor.offset_nanos,
        skew_ppb,
        round_trip: anchor.round_trip,
        uncertainty: anchor.round_trip / 2,
        samples: samples.len(),
        anchor: anchor.midpoint,
    })
}

fn duration_to_i128_nanos(duration: Duration) -> i128 {
    i128::from(duration.as_secs()) * NANOS_PER_SEC + i128::from(duration.subsec_nanos())
}

fn duration_to_u64_nanos(duration: Duration) -> u64 {
    duration.as_nanos().min(u128::from(u64::MAX)) as u64
}

fn duration_from_u64_nanos(nanos: u64) -> Duration {
    Duration::new(nanos / 1_000_000_000, (nanos % 1_000_000_000) as u32)
}

fn duration_from_i128_nanos(nanos: i128) -> Option<Duration> {
    if nanos < 0 {
        return None;
    }
    let seconds = (nanos / NANOS_PER_SEC).try_into().ok()?;
    let subsec_nanos = (nanos % NANOS_PER_SEC) as u32;
    Some(Duration::new(seconds, subsec_nanos))
}

fn div_round(numerator: i128, denominator: i128) -> i128 {
    debug_assert!(denominator > 0);
    if numerator >= 0 {
        (numerator + denominator / 2) / denominator
    } else {
        -((-numerator + denominator / 2) / denominator)
    }
}

fn round_to_i128(value: f64) -> i128 {
    if value >= 0.0 {
        (value + 0.5) as i128
    } else {
        (value - 0.5) as i128
    }
}
