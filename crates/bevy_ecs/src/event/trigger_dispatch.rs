//! Deduplicating event dispatch for trigger-zone enter/leave signals.
//!
//! Several physics, collision, or animation systems can report the same
//! trigger edge in one frame. [`TriggerDispatcher`] coalesces repeated reports
//! for one logical edge before any gameplay subscriber runs. It validates
//! registered sources, enforces a hard subscriber-table limit, and serializes
//! edge transitions and fanout through one short-lived lock. Concurrent calls
//! are therefore race-free and cannot deliver the same rising edge twice.
//!
//! The component is engine-agnostic. In Bevy code, [`Entity`](crate::entity::Entity)
//! is a convenient source key because its generation distinguishes a destroyed
//! entity from a later entity with the same index.
//!
//! ```
//! use bevy_ecs::event::{TriggerDispatcher, TriggerSignal};
//! use std::sync::Arc;
//! use std::sync::atomic::{AtomicU64, Ordering};
//!
//! let dispatcher = Arc::new(TriggerDispatcher::<u64>::default());
//! dispatcher.register_source(10);
//!
//! let kills = Arc::new(AtomicU64::new(0));
//! let counter = Arc::clone(&kills);
//! dispatcher.register(Arc::new(move |event| {
//!     if event.is_enter() {
//!         counter.fetch_add(1, Ordering::Relaxed);
//!     }
//! }));
//!
//! dispatcher.dispatch(TriggerSignal::enter(10, 1));
//! dispatcher.dispatch(TriggerSignal::enter(10, 1));
//! assert_eq!(kills.load(Ordering::Relaxed), 1);
//!
//! dispatcher.dispatch(TriggerSignal::leave(10, 2));
//! dispatcher.dispatch(TriggerSignal::enter(10, 2));
//! assert_eq!(kills.load(Ordering::Relaxed), 2);
//! ```

use alloc::{sync::Arc, vec::Vec};
use core::{fmt, hash::Hash};

use bevy_ecs_macros::Resource;
use bevy_platform::collections::HashMap;
use bevy_platform::sync::{Mutex, MutexGuard, PoisonError};

use crate::entity::Entity;

/// Default hard limit for active subscribers.
pub const DEFAULT_MAX_SUBSCRIBERS: usize = 256;

/// Smallest accepted subscriber limit. A zero configuration is treated as one.
pub const MIN_MAX_SUBSCRIBERS: usize = 1;

const SOURCE_OUTSIDE: u8 = 0;
const SOURCE_INSIDE: u8 = 1;
const SOURCE_DISABLED: u8 = 2;

/// The kind of a trigger-zone edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TriggerPhase {
    /// The source entered the trigger zone.
    Enter,
    /// The source left the trigger zone.
    Leave,
}

impl TriggerPhase {
    /// Returns a stable textual name for diagnostics and metrics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enter => "enter",
            Self::Leave => "leave",
        }
    }

    /// Returns `true` for an enter edge.
    #[must_use]
    pub const fn is_enter(self) -> bool {
        matches!(self, Self::Enter)
    }

    /// Returns `true` for a leave edge.
    #[must_use]
    pub const fn is_leave(self) -> bool {
        matches!(self, Self::Leave)
    }
}

/// A raw trigger signal supplied by the logic/physics layer.
///
/// `frame` is diagnostic metadata. Deduplication is based on the source's
/// current edge state, so repeated reports in one frame and repeated reports
/// while the source remains inside are both coalesced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerSignal<S> {
    /// Registered trigger source, often a Bevy [`Entity`](crate::entity::Entity).
    pub source: S,
    /// Requested edge phase.
    pub phase: TriggerPhase,
    /// Engine frame or monotonic tick associated with the report.
    pub frame: u64,
}

impl<S> TriggerSignal<S> {
    /// Creates an enter signal.
    #[must_use]
    pub const fn enter(source: S, frame: u64) -> Self {
        Self {
            source,
            phase: TriggerPhase::Enter,
            frame,
        }
    }

    /// Creates a leave signal.
    #[must_use]
    pub const fn leave(source: S, frame: u64) -> Self {
        Self {
            source,
            phase: TriggerPhase::Leave,
            frame,
        }
    }
}

/// The deduplicated event delivered to subscribers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TriggerEvent<S> {
    /// Registered trigger source.
    pub source: S,
    /// The accepted edge phase.
    pub phase: TriggerPhase,
    /// Frame supplied by the winning raw signal.
    pub frame: u64,
    /// Dispatcher-local monotonically increasing event sequence.
    pub sequence: u64,
}

impl<S> TriggerEvent<S> {
    /// Returns `true` when this is an accepted enter event.
    #[must_use]
    pub const fn is_enter(&self) -> bool {
        self.phase.is_enter()
    }

    /// Returns `true` when this is an accepted leave event.
    #[must_use]
    pub const fn is_leave(&self) -> bool {
        self.phase.is_leave()
    }
}

/// Reason why a raw signal was not accepted as a new edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// The source was never registered or was already unregistered.
    UnknownSource,
    /// The trigger source is currently disabled.
    SourceDisabled,
}

impl RejectReason {
    /// Returns a stable textual reason for logs and metrics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnknownSource => "unknown_source",
            Self::SourceDisabled => "source_disabled",
        }
    }
}

impl fmt::Display for RejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of dispatching one raw signal.
///
/// Every variant is observable through the returned value and
/// [`DispatcherStats`]. Invalid input never causes a panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchOutcome<S> {
    /// A new edge was accepted and delivered to the active subscriber table.
    Dispatched {
        /// The deduplicated event.
        event: TriggerEvent<S>,
        /// Number of subscribers invoked for this event.
        subscribers: usize,
    },
    /// The signal repeated the current edge and was intentionally coalesced.
    Duplicate {
        /// The repeated raw signal.
        signal: TriggerSignal<S>,
    },
    /// The signal was rejected because the source is unknown or disabled.
    Rejected {
        /// Observable rejection reason.
        reason: RejectReason,
        /// The rejected raw signal.
        signal: TriggerSignal<S>,
    },
}

impl<S> DispatchOutcome<S> {
    /// Returns the accepted event, if the outcome dispatched one.
    #[must_use]
    pub const fn event(&self) -> Option<&TriggerEvent<S>> {
        match self {
            Self::Dispatched { event, .. } => Some(event),
            _ => None,
        }
    }

    /// Returns `true` if a new edge was dispatched.
    #[must_use]
    pub const fn is_dispatched(&self) -> bool {
        matches!(self, Self::Dispatched { .. })
    }

    /// Returns `true` if the signal was coalesced as a duplicate.
    #[must_use]
    pub const fn is_duplicate(&self) -> bool {
        matches!(self, Self::Duplicate { .. })
    }

    /// Returns the rejection reason, if the signal was rejected.
    #[must_use]
    pub const fn reject_reason(&self) -> Option<RejectReason> {
        match self {
            Self::Rejected { reason, .. } => Some(*reason),
            _ => None,
        }
    }
}

/// Configuration for a [`TriggerDispatcher`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatcherConfig {
    /// Maximum number of simultaneously active subscribers.
    pub max_subscribers: usize,
}

impl Default for DispatcherConfig {
    fn default() -> Self {
        Self {
            max_subscribers: DEFAULT_MAX_SUBSCRIBERS,
        }
    }
}

impl DispatcherConfig {
    /// Creates a configuration with an explicit subscriber hard limit.
    ///
    /// A limit of zero is normalized to [`MIN_MAX_SUBSCRIBERS`].
    #[must_use]
    pub const fn with_max_subscribers(max_subscribers: usize) -> Self {
        Self {
            max_subscribers: if max_subscribers < MIN_MAX_SUBSCRIBERS {
                MIN_MAX_SUBSCRIBERS
            } else {
                max_subscribers
            },
        }
    }
}

/// Opaque identifier for a registered subscriber.
///
/// Identifiers are never reused after unsubscribe. A stale or forged
/// identifier is safely rejected by [`TriggerDispatcher::unsubscribe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SubscriberId(u64);

impl SubscriberId {
    /// Creates an identifier from a raw value.
    ///
    /// This is primarily useful for tests and adapters that persist IDs.
    #[must_use]
    pub const fn from_raw(id: u64) -> Self {
        Self(id)
    }

    /// Returns the raw identifier value.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Stable logical key used for idempotent subscriber registration.
///
/// Use the owner entity or another stable gameplay-system identifier. Repeated
/// registration with the same key updates the callback instead of creating a
/// second subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RegistrationKey(u64);

impl RegistrationKey {
    /// Creates a registration key from a stable numeric owner identifier.
    #[must_use]
    pub const fn new(owner: u64) -> Self {
        Self(owner)
    }

    /// Creates a key from a Bevy entity's stable bits.
    #[must_use]
    pub fn from_entity(entity: Entity) -> Self {
        Self(entity.to_bits())
    }

    /// Returns the raw key value.
    #[must_use]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Error returned when subscriber registration cannot complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegistrationError {
    /// The active subscriber table already reached its configured hard limit.
    CapacityExceeded {
        /// Configured hard limit.
        limit: usize,
    },
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CapacityExceeded { limit } => {
                write!(f, "subscriber table capacity exceeded (limit {limit})")
            }
        }
    }
}

impl core::error::Error for RegistrationError {}

/// Callback invoked for each accepted deduplicated trigger event.
pub type TriggerCallback<S> = Arc<dyn Fn(&TriggerEvent<S>) + Send + Sync + 'static>;

#[derive(Clone)]
struct SubscriberEntry<S> {
    id: SubscriberId,
    key: Option<RegistrationKey>,
    callback: TriggerCallback<S>,
}

/// Observable counters for a dispatcher.
///
/// Counters are copied under the dispatcher lock when
/// [`TriggerDispatcher::stats`] is called. The hot dispatch path updates plain
/// integers rather than separate atomic operations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DispatcherStats {
    /// Number of signals that produced a new edge.
    pub accepted_events: u64,
    /// Number of accepted enter edges.
    pub entered: u64,
    /// Number of accepted leave edges.
    pub left: u64,
    /// Number of repeated enter signals coalesced while inside.
    pub duplicate_enters: u64,
    /// Number of repeated leave signals coalesced while outside.
    pub duplicate_leaves: u64,
    /// Number of signals rejected while the source was disabled.
    pub disabled_signals: u64,
    /// Number of signals for unregistered or destroyed sources.
    pub unknown_sources: u64,
    /// Number of repeated source registrations.
    pub duplicate_source_registrations: u64,
    /// Number of repeated logical subscriber registrations.
    pub duplicate_subscriber_registrations: u64,
    /// Number of subscriber registrations rejected by the hard cap.
    pub rejected_subscriber_registrations: u64,
    /// Number of successful unsubscribe calls.
    pub unsubscriptions: u64,
    /// Number of callback invocations performed.
    pub deliveries: u64,
    /// Current number of active subscribers.
    pub active_subscribers: usize,
}

/// Snapshot alias for [`DispatcherStats`].
pub type DispatcherStatsSnapshot = DispatcherStats;

#[derive(Clone, Copy, Debug)]
struct SourceState {
    enabled: bool,
    inside: bool,
    last_frame: u64,
}

impl SourceState {
    const fn new() -> Self {
        Self {
            enabled: true,
            inside: false,
            last_frame: 0,
        }
    }

    const fn state_code(&self) -> u8 {
        if !self.enabled {
            SOURCE_DISABLED
        } else if self.inside {
            SOURCE_INSIDE
        } else {
            SOURCE_OUTSIDE
        }
    }
}

struct DispatcherInner<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    sources: HashMap<S, SourceState>,
    subscribers: Vec<SubscriberEntry<S>>,
    next_subscriber_id: u64,
    next_event_sequence: u64,
    stats: DispatcherStats,
}

/// A thread-safe, bounded, deduplicating trigger-event dispatcher.
///
/// All methods take `&self`. Share one instance with `Arc<TriggerDispatcher<S>>`
/// across systems or worker threads. The internal lock serializes edge
/// transitions and fanout, which gives a linearizable count and prevents
/// duplicate delivery under concurrent producers.
///
/// Callbacks run while the dispatcher lock is held. They should not call back
/// into the same dispatcher or drop a [`Subscription`] guard for that same
/// dispatcher; perform registration lifecycle work outside a callback or
/// defer it to the next frame.
pub struct TriggerDispatcher<S = u64>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    config: DispatcherConfig,
    inner: Mutex<DispatcherInner<S>>,
}

impl<S> Default for TriggerDispatcher<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    fn default() -> Self {
        Self::with_config(DispatcherConfig::default())
    }
}

impl<S> fmt::Debug for TriggerDispatcher<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock_inner();
        f.debug_struct("TriggerDispatcher")
            .field("config", &self.config)
            .field("subscribers", &inner.subscribers.len())
            .field("stats", &inner.stats)
            .finish_non_exhaustive()
    }
}

impl<S> TriggerDispatcher<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    /// Creates a dispatcher with the default subscriber hard limit.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a dispatcher with an explicit configuration.
    #[must_use]
    pub fn with_config(config: DispatcherConfig) -> Self {
        let config = DispatcherConfig::with_max_subscribers(config.max_subscribers);
        Self {
            config,
            inner: Mutex::new(DispatcherInner {
                sources: HashMap::new(),
                subscribers: Vec::new(),
                next_subscriber_id: 1,
                next_event_sequence: 0,
                stats: DispatcherStats::default(),
            }),
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, DispatcherInner<S>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the configured subscriber hard limit.
    #[must_use]
    pub const fn max_subscribers(&self) -> usize {
        self.config.max_subscribers
    }

    /// Returns an observable statistics snapshot.
    #[must_use]
    pub fn stats(&self) -> DispatcherStats {
        self.lock_inner().stats
    }

    /// Clears all counters without removing sources or subscribers.
    pub fn reset_stats(&self) {
        self.lock_inner().stats = DispatcherStats::default();
    }

    /// Returns the current active subscriber count.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.lock_inner().subscribers.len()
    }

    /// Returns the number of registered trigger sources.
    #[must_use]
    pub fn source_count(&self) -> usize {
        self.lock_inner().sources.len()
    }

    /// Registers a trigger source.
    ///
    /// Re-registering the same source is idempotent and increments
    /// [`DispatcherStats::duplicate_source_registrations`]. Returns `true` when
    /// this call inserted a new source.
    pub fn register_source(&self, source: S) -> bool {
        let mut inner = self.lock_inner();
        if inner.sources.contains_key(&source) {
            inner.stats.duplicate_source_registrations =
                inner.stats.duplicate_source_registrations.saturating_add(1);
            false
        } else {
            inner.sources.insert(source, SourceState::new());
            true
        }
    }

    /// Unregisters and destroys a trigger source's edge state.
    ///
    /// Late signals using the same key are rejected as unknown unless the
    /// source is registered again with a fresh generation-bearing key.
    pub fn unregister_source(&self, source: S) -> bool {
        self.lock_inner().sources.remove(&source).is_some()
    }

    /// Returns whether a source is currently registered.
    #[must_use]
    pub fn is_source_registered(&self, source: S) -> bool {
        self.lock_inner().sources.contains_key(&source)
    }

    /// Enables or disables a registered trigger source.
    ///
    /// Disabling clears the active edge guard so re-enabling starts from
    /// [`TriggerPhase::Enter`]. No synthetic leave event is emitted; callers
    /// that need a leave accounting edge should dispatch one before disabling.
    ///
    /// Returns `Ok(true)` when the enabled state changed, or
    /// `Err(RejectReason::UnknownSource)` for a forged/destroyed source.
    pub fn set_source_enabled(&self, source: S, enabled: bool) -> Result<bool, RejectReason> {
        let mut inner = self.lock_inner();
        let Some(state) = inner.sources.get_mut(&source) else {
            return Err(RejectReason::UnknownSource);
        };
        let changed = state.enabled != enabled;
        state.enabled = enabled;
        if !enabled {
            state.inside = false;
        }
        Ok(changed)
    }

    /// Returns the internal state code for a source, primarily for diagnostics.
    #[must_use]
    pub fn source_state_code(&self, source: S) -> Option<u8> {
        self.lock_inner()
            .sources
            .get(&source)
            .map(SourceState::state_code)
    }

    /// Registers an anonymous subscriber.
    ///
    /// Anonymous subscriptions are distinct even when the same callback value
    /// is supplied twice. Use [`Self::register_unique`] for idempotent logical
    /// owner registration.
    pub fn register(
        &self,
        callback: TriggerCallback<S>,
    ) -> Result<SubscriberId, RegistrationError> {
        self.register_entry(None, callback)
    }

    /// Registers a subscriber under a stable logical key.
    ///
    /// If the key already has an active subscriber, the callback is replaced
    /// and the existing [`SubscriberId`] is returned. Repeated registration
    /// cannot create duplicate deliveries for the same logical owner.
    pub fn register_unique(
        &self,
        key: RegistrationKey,
        callback: TriggerCallback<S>,
    ) -> Result<SubscriberId, RegistrationError> {
        self.register_entry(Some(key), callback)
    }

    fn register_entry(
        &self,
        key: Option<RegistrationKey>,
        callback: TriggerCallback<S>,
    ) -> Result<SubscriberId, RegistrationError> {
        let mut inner = self.lock_inner();

        if let Some(key) = key
            && let Some(position) = inner
                .subscribers
                .iter()
                .position(|entry| entry.key == Some(key))
        {
            let id = inner.subscribers[position].id;
            inner.subscribers[position].callback = callback;
            inner.stats.duplicate_subscriber_registrations = inner
                .stats
                .duplicate_subscriber_registrations
                .saturating_add(1);
            return Ok(id);
        }

        if inner.subscribers.len() >= self.config.max_subscribers {
            inner.stats.rejected_subscriber_registrations = inner
                .stats
                .rejected_subscriber_registrations
                .saturating_add(1);
            return Err(RegistrationError::CapacityExceeded {
                limit: self.config.max_subscribers,
            });
        }

        let id = SubscriberId::from_raw(inner.next_subscriber_id);
        inner.next_subscriber_id = inner.next_subscriber_id.wrapping_add(1);
        inner
            .subscribers
            .push(SubscriberEntry { id, key, callback });
        inner.stats.active_subscribers = inner.subscribers.len();
        Ok(id)
    }

    /// Removes a subscriber by its identifier.
    ///
    /// Returns `false` for unknown, stale, or forged identifiers.
    pub fn unsubscribe(&self, id: SubscriberId) -> bool {
        let mut inner = self.lock_inner();
        let Some(position) = inner.subscribers.iter().position(|entry| entry.id == id) else {
            return false;
        };
        inner.subscribers.remove(position);
        inner.stats.active_subscribers = inner.subscribers.len();
        inner.stats.unsubscriptions = inner.stats.unsubscriptions.saturating_add(1);
        true
    }

    /// Registers a callback and returns an [`Subscription`] guard.
    ///
    /// The subscription is automatically removed when the guard is dropped.
    /// Call this on an `Arc<TriggerDispatcher<S>>` so the guard can keep the
    /// dispatcher alive.
    pub fn subscribe_arc(
        self: &Arc<Self>,
        callback: TriggerCallback<S>,
    ) -> Result<Subscription<S>, RegistrationError> {
        let id = self.register(callback)?;
        Ok(Subscription {
            dispatcher: self.clone(),
            id: Some(id),
        })
    }

    /// Registers a keyed callback and returns an [`Subscription`] guard.
    pub fn subscribe_unique_arc(
        self: &Arc<Self>,
        key: RegistrationKey,
        callback: TriggerCallback<S>,
    ) -> Result<Subscription<S>, RegistrationError> {
        let id = self.register_unique(key, callback)?;
        Ok(Subscription {
            dispatcher: self.clone(),
            id: Some(id),
        })
    }

    /// Dispatches one raw trigger signal through edge deduplication and fanout.
    #[inline]
    pub fn dispatch(&self, signal: TriggerSignal<S>) -> DispatchOutcome<S> {
        {
            let mut inner = self.lock_inner();
            let Some(source) = inner.sources.get_mut(&signal.source) else {
                inner.stats.unknown_sources = inner.stats.unknown_sources.saturating_add(1);
                return DispatchOutcome::Rejected {
                    reason: RejectReason::UnknownSource,
                    signal,
                };
            };

            if !source.enabled {
                inner.stats.disabled_signals = inner.stats.disabled_signals.saturating_add(1);
                return DispatchOutcome::Rejected {
                    reason: RejectReason::SourceDisabled,
                    signal,
                };
            }

            let event = match signal.phase {
                TriggerPhase::Enter if !source.inside => {
                    source.inside = true;
                    source.last_frame = signal.frame;
                    inner.next_event_sequence = inner.next_event_sequence.wrapping_add(1);
                    TriggerEvent {
                        source: signal.source,
                        phase: signal.phase,
                        frame: signal.frame,
                        sequence: inner.next_event_sequence,
                    }
                }
                TriggerPhase::Leave if source.inside => {
                    source.inside = false;
                    source.last_frame = signal.frame;
                    inner.next_event_sequence = inner.next_event_sequence.wrapping_add(1);
                    TriggerEvent {
                        source: signal.source,
                        phase: signal.phase,
                        frame: signal.frame,
                        sequence: inner.next_event_sequence,
                    }
                }
                TriggerPhase::Enter => {
                    inner.stats.duplicate_enters = inner.stats.duplicate_enters.saturating_add(1);
                    return DispatchOutcome::Duplicate { signal };
                }
                TriggerPhase::Leave => {
                    inner.stats.duplicate_leaves = inner.stats.duplicate_leaves.saturating_add(1);
                    return DispatchOutcome::Duplicate { signal };
                }
            };

            inner.stats.accepted_events = inner.stats.accepted_events.saturating_add(1);
            match event.phase {
                TriggerPhase::Enter => {
                    inner.stats.entered = inner.stats.entered.saturating_add(1);
                }
                TriggerPhase::Leave => {
                    inner.stats.left = inner.stats.left.saturating_add(1);
                }
            }

            let mut notified = 0usize;
            for subscriber in &inner.subscribers {
                (subscriber.callback)(&event);
                notified += 1;
            }
            inner.stats.deliveries = inner.stats.deliveries.saturating_add(notified as u64);

            DispatchOutcome::Dispatched {
                event,
                subscribers: notified,
            }
        }
    }

    /// Convenience for [`Self::dispatch`] with an enter signal.
    #[inline]
    pub fn dispatch_enter(&self, source: S, frame: u64) -> DispatchOutcome<S> {
        self.dispatch(TriggerSignal::enter(source, frame))
    }

    /// Convenience for [`Self::dispatch`] with a leave signal.
    #[inline]
    pub fn dispatch_leave(&self, source: S, frame: u64) -> DispatchOutcome<S> {
        self.dispatch(TriggerSignal::leave(source, frame))
    }
}

/// RAII subscription handle returned by [`TriggerDispatcher::subscribe_arc`].
pub struct Subscription<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    dispatcher: Arc<TriggerDispatcher<S>>,
    id: Option<SubscriberId>,
}

impl<S> Subscription<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    /// Returns the subscriber identifier.
    #[must_use]
    pub const fn id(&self) -> SubscriberId {
        self.id.expect("subscription has already been consumed")
    }

    /// Unsubscribes immediately and consumes the guard.
    pub fn unsubscribe(mut self) -> bool {
        let id = self.id.take();
        id.is_some_and(|id| self.dispatcher.unsubscribe(id))
    }
}

impl<S> Drop for Subscription<S>
where
    S: Copy + Eq + Hash + Send + Sync + 'static,
{
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let _ = self.dispatcher.unsubscribe(id);
        }
    }
}

/// ECS [`Resource`](crate::resource::Resource) wrapper for a dispatcher keyed by
/// Bevy [`Entity`] trigger zones.
///
/// Insert it into a [`World`](crate::world::World) or [`App`](crate::app::App)
/// and access it with `Res<TriggerDispatcherResource>` from gameplay systems.
/// The inner dispatcher remains safe to share across parallel systems because
/// all state is protected by its internal lock.
#[derive(Resource, Default)]
pub struct TriggerDispatcherResource(pub TriggerDispatcher<Entity>);

impl TriggerDispatcherResource {
    /// Returns the underlying entity-keyed dispatcher.
    #[must_use]
    pub fn dispatcher(&self) -> &TriggerDispatcher<Entity> {
        &self.0
    }
}

#[cfg(test)]
#[path = "trigger_dispatch_tests.rs"]
mod tests;
