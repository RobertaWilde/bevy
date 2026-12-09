//! Central arbitration for pause requests.
//!
//! Gameplay is often paused for more than one reason at a time: a pause menu,
//! a cutscene, a photo mode, a network stall, and so on. Calling
//! [`Time::pause`](crate::Time::pause) and [`Time::unpause`](crate::Time::unpause)
//! independently from each subsystem means that the first subsystem to resume
//! can accidentally resume the game while another subsystem still needs it
//! paused.
//!
//! [`PauseState`] is a single resource that arbitrates all of those requests.
//! Subsystems register a [`PauseGuard`] while they need the game paused and
//! drop it when they no longer do. The game is paused while at least one guard
//! is alive (or while the manual pause bit is set). Queries use a single atomic
//! load, so they are cheap enough to put in hot game loops, and they are safe
//! to run from many systems in parallel.
//!
//! The registry has a fixed upper bound
//! ([`MAX_PAUSE_REQUESTS`]). Registrations reuse slots instead of growing the
//! registry, so repeated pause/resume cycles cannot cause unbounded memory
//! growth. When the registry is full, registration fails with
//! [`PauseError::RegistryFull`] instead of panicking or allocating.
//!
//! # Example
//!
//! ```
//! use bevy_time::PauseState;
//!
//! let pause = PauseState::default();
//! let menu_pause = pause.register().expect("pause registry is not full");
//! assert!(pause.is_paused());
//!
//! // Other subsystems keep registering while paused. The game stays paused
//! // until every guard is dropped.
//! let cutscene_pause = pause.register().expect("pause registry is not full");
//! drop(menu_pause);
//! assert!(pause.is_paused());
//! drop(cutscene_pause);
//! assert!(!pause.is_paused());
//! ```

use alloc::boxed::Box;
use bevy_ecs::{component::Component, resource::Resource};
use bevy_platform::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex, PoisonError,
};
use core::fmt;

/// The maximum number of simultaneous pause requests a [`PauseState`] can hold.
///
/// The registry allocates this many slots when it is created and never grows
/// beyond it. A default [`PauseState`] reserves this many slots.
pub const MAX_PAUSE_REQUESTS: usize = 256;

/// The bit in [`Inner::state`] that represents an explicit manual pause.
///
/// The remaining bits store the number of live [`PauseGuard`]s.
const MANUAL_PAUSE_BIT: usize = 1 << (usize::BITS - 1);
const ACTIVE_REQUEST_MASK: usize = MANUAL_PAUSE_BIT - 1;

static NEXT_REGISTRY_ID: AtomicUsize = AtomicUsize::new(1);

/// A stable identifier for one registered pause request.
///
/// Identifiers are created by [`PauseState::register_id`] and by
/// [`PauseGuard::id`]. They contain the registry, slot, and generation, so an
/// identifier from a released request (or from a different registry) cannot
/// accidentally release a live request. A forged identifier is rejected by
/// [`PauseState::release`] without changing any state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PauseId {
    /// The id of the [`PauseState`] that owns the slot.
    pub registry: usize,
    /// The slot index within the owning registry.
    pub slot: usize,
    /// The generation of the slot, used to tell reused slots apart.
    pub generation: u64,
}

/// An error returned when a pause request cannot be registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PauseError {
    /// All slots in the pause registry are in use.
    RegistryFull,
}

impl fmt::Display for PauseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegistryFull => f.write_str("the pause registry is full"),
        }
    }
}

impl core::error::Error for PauseError {}

/// A snapshot of pause arbitration state.
///
/// Snapshots are useful for diagnostics and tests. They are cheap to obtain
/// and do not take the registry lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PauseStateSnapshot {
    /// The id of the registry this snapshot came from.
    pub registry: usize,
    /// Whether the game is currently paused.
    pub paused: bool,
    /// Whether the manual pause bit is set.
    pub manually_paused: bool,
    /// The number of live [`PauseGuard`]s.
    pub active_requests: usize,
    /// The fixed number of slots in the registry.
    pub capacity: usize,
    /// The total number of successful registrations since creation.
    pub total_registrations: usize,
    /// The total number of registrations rejected because the registry was full.
    pub rejected_registrations: usize,
}

/// A request to keep the game paused.
///
/// The game remains paused for as long as this guard is alive. Dropping it
/// releases the request. Guards are intentionally not [`Clone`]: cloning a
/// pause request should be an explicit registration, not an accidental
/// duplicated hold.
#[derive(Debug)]
pub struct PauseGuard {
    inner: Arc<Inner>,
    id: Option<PauseId>,
}

impl PauseGuard {
    /// Returns the identifier for this request, or [`None`] if it has already
    /// been released.
    #[inline]
    pub fn id(&self) -> Option<PauseId> {
        self.id
    }

    /// Returns `true` if this guard still owns a live registry slot.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.id
            .map(|id| self.inner.is_registered(id))
            .unwrap_or(false)
    }

    /// Releases this request early.
    ///
    /// Returns `true` if the request was live and has been released. Dropping
    /// the guard afterwards is a no-op.
    pub fn release(&mut self) -> bool {
        let Some(id) = self.id.take() else {
            return false;
        };
        self.inner.release(id)
    }
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.inner.release(id);
        }
    }
}

/// A component that keeps the game paused while its entity is alive.
///
/// This is an ECS-friendly wrapper around [`PauseGuard`]. Spawning the entity
/// registers a pause request, and despawning it (or removing the component)
/// releases the request automatically. This makes pause lifetime follow entity
/// lifetime without requiring manual cleanup.
///
/// ```
/// use bevy_ecs::world::World;
/// use bevy_time::{PauseRequest, PauseState};
///
/// let pause = PauseState::default();
/// let mut world = World::new();
/// world.insert_resource(pause.clone());
///
/// let entity = world
///     .spawn(PauseRequest::new(&pause).expect("pause registry is not full"))
///     .id();
/// assert!(pause.is_paused());
///
/// world.despawn(entity);
/// assert!(!pause.is_paused());
/// ```
#[derive(Component, Debug)]
pub struct PauseRequest {
    guard: PauseGuard,
}

impl PauseRequest {
    /// Registers a pause request for the component, or returns [`None`] if the
    /// registry is full.
    pub fn new(pause: &PauseState) -> Option<Self> {
        Some(Self {
            guard: pause.register()?,
        })
    }

    /// Registers a pause request for the component, returning an error if the
    /// registry is full.
    pub fn try_new(pause: &PauseState) -> Result<Self, PauseError> {
        Ok(Self {
            guard: pause.try_register()?,
        })
    }

    /// Wraps an existing guard in a component.
    pub fn from_guard(guard: PauseGuard) -> Self {
        Self { guard }
    }

    /// Returns the identifier of the underlying request.
    #[inline]
    pub fn id(&self) -> Option<PauseId> {
        self.guard.id()
    }

    /// Returns `true` if the underlying guard still owns a live slot.
    #[inline]
    pub fn is_active(&self) -> bool {
        self.guard.is_active()
    }

    /// Releases the request early.
    pub fn release(&mut self) -> bool {
        self.guard.release()
    }
}

/// The shared state behind a [`PauseState`] and its guards.
#[derive(Debug)]
struct Inner {
    registry_id: usize,
    capacity: usize,
    slots: Mutex<Box<[Slot]>>,
    /// The manual pause bit plus the number of live guards.
    state: AtomicUsize,
    total_registrations: AtomicUsize,
    rejected_registrations: AtomicUsize,
}

#[derive(Clone, Copy, Debug, Default)]
struct Slot {
    generation: u64,
    active: bool,
}

impl Inner {
    #[inline]
    fn is_registered(&self, id: PauseId) -> bool {
        if id.registry != self.registry_id {
            return false;
        }

        let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        slots
            .get(id.slot)
            .is_some_and(|slot| slot.active && slot.generation == id.generation)
    }

    fn release(&self, id: PauseId) -> bool {
        if id.registry != self.registry_id {
            return false;
        }

        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(slot) = slots.get_mut(id.slot) else {
            return false;
        };
        if !slot.active || slot.generation != id.generation {
            return false;
        }

        slot.active = false;
        drop(slots);

        // The slot mutex serializes registration and release, so the count
        // cannot underflow. The `fetch_sub` is the linearization point for
        // observers of `is_paused`.
        self.state.fetch_sub(1, Ordering::AcqRel);
        true
    }
}

/// The shared pause arbitration state for an application.
///
/// A [`PauseState`] is inserted as a resource by
/// [`TimePlugin`](crate::TimePlugin) and automatically drives
/// [`Time<Virtual>`](crate::Time). Any subsystem can query it with
/// [`Res<PauseState>`](bevy_ecs::system::Res), or register a guard with
/// [`PauseState::register`].
///
/// Queries only perform one atomic load. Registration and release take a
/// short-lived lock that protects the fixed slot table. This makes parallel
/// queries safe and inexpensive while keeping registration bookkeeping
/// correct.
///
/// The resource can be cloned cheaply. Clones share the same registry, so
/// guards created from a clone still control the original resource.
#[derive(Clone, Debug, Resource)]
pub struct PauseState {
    inner: Arc<Inner>,
}

impl Default for PauseState {
    fn default() -> Self {
        Self::new()
    }
}

impl PauseState {
    /// Creates a pause registry with [`MAX_PAUSE_REQUESTS`] slots.
    pub fn new() -> Self {
        Self::with_capacity(MAX_PAUSE_REQUESTS)
    }

    /// Creates a pause registry with at most `capacity` slots.
    ///
    /// `capacity` is clamped to [`MAX_PAUSE_REQUESTS`]. The registry allocates
    /// all of its slots up front and never grows.
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.min(MAX_PAUSE_REQUESTS);
        let slots = (0..capacity).map(|_| Slot::default()).collect();
        let registry_id = NEXT_REGISTRY_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            inner: Arc::new(Inner {
                registry_id,
                capacity,
                slots: Mutex::new(slots),
                state: AtomicUsize::new(0),
                total_registrations: AtomicUsize::new(0),
                rejected_registrations: AtomicUsize::new(0),
            }),
        }
    }

    /// Creates a pause registry with `capacity` slots.
    ///
    /// This is an alias for [`Self::with_capacity`].
    pub fn new_with_capacity(capacity: usize) -> Self {
        Self::with_capacity(capacity)
    }

    /// Returns the unique id of this registry.
    #[inline]
    pub fn registry_id(&self) -> usize {
        self.inner.registry_id
    }

    /// Returns the fixed number of slots in this registry.
    #[inline]
    pub fn capacity(&self) -> usize {
        self.inner.capacity
    }

    /// Returns the number of live pause requests.
    ///
    /// This does not include the manual pause bit.
    #[inline]
    pub fn active_requests(&self) -> usize {
        self.inner.state.load(Ordering::Relaxed) & ACTIVE_REQUEST_MASK
    }

    /// Returns `true` if at least one subsystem has requested a pause.
    ///
    /// This is the hot-path query. It compiles to a single atomic load and a
    /// comparison, so it can be used by many systems in parallel.
    #[inline]
    pub fn is_paused(&self) -> bool {
        self.inner.state.load(Ordering::Relaxed) != 0
    }

    /// Returns `true` if no pause request is active.
    #[inline]
    pub fn is_running(&self) -> bool {
        !self.is_paused()
    }

    /// Returns `true` if the manual pause bit is set.
    #[inline]
    pub fn is_manually_paused(&self) -> bool {
        self.inner.state.load(Ordering::Relaxed) & MANUAL_PAUSE_BIT != 0
    }

    /// Pauses the game manually.
    ///
    /// This is idempotent and independent of registered guards. The game stays
    /// paused until [`Self::resume`] is called and every guard is dropped.
    #[inline]
    pub fn pause(&self) {
        self.inner
            .state
            .fetch_or(MANUAL_PAUSE_BIT, Ordering::AcqRel);
    }

    /// Clears the manual pause bit.
    ///
    /// Registered guards are unaffected. The game remains paused if any
    /// guard is still alive.
    #[inline]
    pub fn resume(&self) {
        self.inner
            .state
            .fetch_and(!MANUAL_PAUSE_BIT, Ordering::AcqRel);
    }

    /// Clears the manual pause bit.
    ///
    /// This is an alias for [`Self::resume`], matching the naming used by
    /// [`Time::unpause`](crate::Time::unpause).
    #[inline]
    pub fn unpause(&self) {
        self.resume();
    }

    /// Toggles the manual pause bit.
    ///
    /// Registered guards are unaffected.
    #[inline]
    pub fn toggle(&self) {
        self.inner
            .state
            .fetch_xor(MANUAL_PAUSE_BIT, Ordering::AcqRel);
    }

    /// Registers a pause request.
    ///
    /// Returns an error if all slots are in use. The registry does not grow.
    pub fn try_register(&self) -> Result<PauseGuard, PauseError> {
        let allocation = {
            let mut slots = self
                .inner
                .slots
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            slots.iter_mut().enumerate().find_map(|(index, slot)| {
                if slot.active {
                    return None;
                }

                let generation = next_generation(slot.generation);
                slot.generation = generation;
                slot.active = true;
                Some((index, generation))
            })
        };

        let Some((slot, generation)) = allocation else {
            self.inner
                .rejected_registrations
                .fetch_add(1, Ordering::Relaxed);
            return Err(PauseError::RegistryFull);
        };

        // Increment only after the slot is visible as active. Every successful
        // registration is eventually paired with one release from the guard.
        self.inner.state.fetch_add(1, Ordering::AcqRel);
        self.inner
            .total_registrations
            .fetch_add(1, Ordering::Relaxed);

        let id = PauseId {
            registry: self.inner.registry_id,
            slot,
            generation,
        };
        Ok(PauseGuard {
            inner: self.inner.clone(),
            id: Some(id),
        })
    }

    /// Registers a pause request, returning [`None`] if the registry is full.
    ///
    /// This is the infallible convenience wrapper around [`Self::try_register`].
    #[inline]
    pub fn register(&self) -> Option<PauseGuard> {
        self.try_register().ok()
    }

    /// Registers a pause request and returns only its identifier.
    ///
    /// The caller is responsible for passing the identifier to
    /// [`Self::release`]. Prefer [`Self::register`] when possible: the guard
    /// releases itself on drop, which prevents leaked requests.
    pub fn register_id(&self) -> Option<PauseId> {
        self.try_register()
            .ok()
            .map(|mut guard| guard.id.take().expect("a fresh guard always has an id"))
    }

    /// Releases a previously registered request.
    ///
    /// Returns `true` if the identifier referred to a live request in this
    /// registry. A forged, stale, or already released identifier returns
    /// `false` and leaves the state unchanged.
    pub fn release(&self, id: PauseId) -> bool {
        self.inner.release(id)
    }

    /// Returns `true` if `id` refers to a live request in this registry.
    #[inline]
    pub fn is_registered(&self, id: PauseId) -> bool {
        self.inner.is_registered(id)
    }

    /// Returns a consistent snapshot of the arbitration state.
    #[inline]
    pub fn snapshot(&self) -> PauseStateSnapshot {
        let state = self.inner.state.load(Ordering::Relaxed);
        PauseStateSnapshot {
            registry: self.inner.registry_id,
            paused: state != 0,
            manually_paused: state & MANUAL_PAUSE_BIT != 0,
            active_requests: state & ACTIVE_REQUEST_MASK,
            capacity: self.inner.capacity,
            total_registrations: self.inner.total_registrations.load(Ordering::Relaxed),
            rejected_registrations: self.inner.rejected_registrations.load(Ordering::Relaxed),
        }
    }
}

/// An alias for [`PauseState`], emphasizing that it owns a bounded registry of
/// pause requests.
pub type PauseRegistry = PauseState;

/// An alias for [`PauseGuard`].
pub type PauseHandle = PauseGuard;

/// An alias for [`PauseGuard`].
pub type PauseToken = PauseGuard;

#[inline]
fn next_generation(current: u64) -> u64 {
    let next = current.wrapping_add(1);
    if next == 0 {
        1
    } else {
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    #[cfg(feature = "std")]
    use std::sync::Barrier;

    #[test]
    fn register_and_release_controls_pause() {
        let pause = PauseState::new();
        assert!(!pause.is_paused());

        let guard = pause.register().expect("registry should have space");
        assert!(pause.is_paused());
        assert_eq!(pause.active_requests(), 1);

        drop(guard);
        assert!(!pause.is_paused());
        assert_eq!(pause.active_requests(), 0);
    }

    #[test]
    fn duplicate_registrations_are_independent() {
        let pause = PauseState::new();
        let first = pause.register().expect("registry should have space");
        let second = pause.register().expect("registry should have space");
        assert_eq!(pause.active_requests(), 2);

        drop(first);
        assert!(pause.is_paused());
        assert_eq!(pause.active_requests(), 1);

        drop(second);
        assert!(!pause.is_paused());
    }

    #[test]
    fn registration_released_immediately_does_not_stick() {
        let pause = PauseState::new();
        let guard = pause.register().expect("registry should have space");
        drop(guard);
        assert!(!pause.is_paused());
        assert_eq!(pause.snapshot().active_requests, 0);
    }

    #[test]
    fn registration_while_paused_keeps_pause_active() {
        let pause = PauseState::new();
        let first = pause.register().expect("registry should have space");
        let second = pause.register().expect("registry should have space");
        assert!(pause.is_paused());
        assert_eq!(pause.active_requests(), 2);
        drop(first);
        assert!(pause.is_paused());
        drop(second);
        assert!(!pause.is_paused());
    }

    #[test]
    fn forged_and_stale_ids_do_not_change_state() {
        let pause = PauseState::new();
        let guard = pause.register().expect("registry should have space");
        let id = guard.id().expect("live guard has an id");

        let forged_slot = PauseId {
            slot: pause.capacity() + 10,
            ..id
        };
        assert!(!pause.release(forged_slot));
        assert!(pause.is_paused());

        let forged_registry = PauseId {
            registry: pause.registry_id() + 100,
            ..id
        };
        assert!(!pause.release(forged_registry));
        assert!(pause.is_paused());

        let forged_generation = PauseId {
            generation: id.generation.wrapping_add(1),
            ..id
        };
        assert!(!pause.release(forged_generation));
        assert!(pause.is_paused());

        assert!(pause.release(id));
        assert!(!pause.is_paused());
        // Releasing twice is harmless.
        assert!(!pause.release(id));
        assert!(!pause.is_paused());

        // A reused slot gets a new generation, so an old id cannot release the
        // new request even though the slot index is the same.
        let old_id = pause.register_id().expect("registry should have space");
        assert!(pause.release(old_id));
        let new_guard = pause.register().expect("registry should have space");
        assert!(!pause.release(old_id));
        assert!(pause.is_paused());
        drop(new_guard);
        assert!(!pause.is_paused());
    }

    #[test]
    fn bounded_registry_reuses_slots_without_growing() {
        let pause = PauseState::with_capacity(3);
        assert_eq!(pause.capacity(), 3);

        let first = pause.register().expect("registry should have space");
        let second = pause.register().expect("registry should have space");
        let third = pause.register().expect("registry should have space");
        assert!(pause.register().is_none());
        assert_eq!(pause.capacity(), 3);
        assert_eq!(pause.snapshot().rejected_registrations, 1);

        drop(first);
        let replacement = pause
            .register()
            .expect("a released slot should be reusable");
        assert_eq!(pause.capacity(), 3);

        drop(second);
        drop(third);
        drop(replacement);
        assert!(!pause.is_paused());
        assert_eq!(pause.capacity(), 3);
    }

    #[test]
    fn repeated_pause_cycles_do_not_grow_the_registry() {
        let pause = PauseState::new();
        let capacity = pause.capacity();

        for _ in 0..1000 {
            let guard = pause.register().expect("registry should have space");
            assert!(pause.is_paused());
            drop(guard);
        }

        assert_eq!(pause.capacity(), capacity);
        assert!(!pause.is_paused());
        assert_eq!(pause.snapshot().active_requests, 0);
    }

    #[test]
    fn manual_pause_is_independent_of_guards() {
        let pause = PauseState::new();
        pause.pause();
        assert!(pause.is_paused());
        assert!(pause.is_manually_paused());

        let guard = pause.register().expect("registry should have space");
        pause.resume();
        assert!(pause.is_paused());
        assert!(!pause.is_manually_paused());

        drop(guard);
        assert!(!pause.is_paused());

        pause.pause();
        pause.pause();
        assert!(pause.is_paused());
        pause.resume();
        pause.resume();
        assert!(!pause.is_paused());
    }

    #[test]
    fn release_through_public_id_works() {
        let pause = PauseState::new();
        let id = pause.register_id().expect("registry should have space");
        assert!(pause.is_paused());
        assert!(pause.is_registered(id));

        assert!(pause.release(id));
        assert!(!pause.is_paused());
        assert!(!pause.is_registered(id));
    }

    #[test]
    fn cloned_state_shares_the_same_registry() {
        let pause = PauseState::with_capacity(2);
        let clone = pause.clone();
        let guard = clone.register().expect("registry should have space");
        assert!(pause.is_paused());
        assert_eq!(pause.capacity(), 2);
        drop(guard);
        assert!(!pause.is_paused());
    }

    #[test]
    fn pause_request_component_releases_when_entity_is_despawned() {
        use bevy_ecs::world::World;

        let pause = PauseState::new();
        let mut world = World::new();
        world.insert_resource(pause.clone());

        let entity = world
            .spawn(PauseRequest::new(&pause).expect("registry should have space"))
            .id();
        assert!(pause.is_paused());

        world.despawn(entity);
        assert!(!pause.is_paused());
        assert_eq!(pause.active_requests(), 0);
    }

    #[test]
    fn duplicate_pause_request_components_are_refcounted() {
        use bevy_ecs::world::World;

        let pause = PauseState::new();
        let mut world = World::new();
        world.insert_resource(pause.clone());

        let first = world
            .spawn(PauseRequest::new(&pause).expect("registry should have space"))
            .id();
        let second = world
            .spawn(PauseRequest::new(&pause).expect("registry should have space"))
            .id();
        assert_eq!(pause.active_requests(), 2);

        world.despawn(first);
        assert!(pause.is_paused());
        world.despawn(second);
        assert!(!pause.is_paused());
    }

    #[cfg(feature = "std")]
    #[test]
    fn one_hundred_threads_query_and_toggle_without_tearing() {
        let pause = PauseState::with_capacity(128);
        let barrier = Arc::new(Barrier::new(100));
        let mut handles = Vec::new();

        for _ in 0..100 {
            let pause = pause.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                let guard = pause.register().expect("100 threads fit in 128 slots");
                assert!(pause.is_paused());
                barrier.wait();
                assert_eq!(pause.active_requests(), 100);

                for _ in 0..100 {
                    assert!(pause.is_paused());
                    assert_eq!(pause.active_requests(), 100);
                }

                barrier.wait();
                drop(guard);
            }));
        }

        for handle in handles {
            handle.join().expect("query thread should not panic");
        }

        assert!(!pause.is_paused());
        assert_eq!(pause.active_requests(), 0);
        assert_eq!(pause.snapshot().total_registrations, 100);
    }

    #[cfg(feature = "std")]
    #[test]
    fn concurrent_manual_toggles_leave_a_consistent_state() {
        let pause = PauseState::new();
        let barrier = Arc::new(Barrier::new(100));
        let mut handles = Vec::new();

        for index in 0..100 {
            let pause = pause.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..100 {
                    if index % 2 == 0 {
                        pause.pause();
                        pause.resume();
                    } else {
                        let snapshot = pause.snapshot();
                        assert_eq!(
                            snapshot.paused,
                            snapshot.manually_paused || snapshot.active_requests > 0
                        );
                        assert!(snapshot.active_requests <= snapshot.capacity);
                    }
                }
            }));
        }

        for handle in handles {
            handle.join().expect("toggle thread should not panic");
        }

        assert!(!pause.is_manually_paused());
        assert!(!pause.is_paused());
    }
}
