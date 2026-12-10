//! Memory accounting for ECS storage.
//!
//! The numbers reported here describe allocations owned by ECS storage itself. They intentionally
//! exclude allocator metadata and the small container headers used to index archetypes and tables.
//! Use [`WorldMemoryUsage`] to find storage that grows or retains unused capacity, and process
//! resident-set measurements to verify the complete process footprint.

use core::ops::AddAssign;

/// The allocated and live portion of an ECS storage area, in bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageMemory {
    /// Bytes currently allocated for this storage area.
    pub allocated_bytes: usize,
    /// Bytes used by live rows or elements.
    pub used_bytes: usize,
}

impl StorageMemory {
    /// Creates a memory measurement.
    #[inline]
    pub const fn new(allocated_bytes: usize, used_bytes: usize) -> Self {
        Self {
            allocated_bytes,
            used_bytes,
        }
    }

    /// Bytes allocated but not occupied by live data.
    #[inline]
    pub const fn slack_bytes(self) -> usize {
        self.allocated_bytes.saturating_sub(self.used_bytes)
    }
}

impl AddAssign for StorageMemory {
    fn add_assign(&mut self, rhs: Self) {
        self.allocated_bytes = self.allocated_bytes.saturating_add(rhs.allocated_bytes);
        self.used_bytes = self.used_bytes.saturating_add(rhs.used_bytes);
    }
}

/// A breakdown of the memory allocated by a [`World`](crate::world::World)'s ECS storage.
///
/// This is useful for attributing process memory growth to a particular part of the ECS. For
/// example, table slack grows when entities repeatedly move through peak-sized archetypes, while
/// entity metadata grows when ever more entity indices are used.
///
/// The measurements cover component data and the arrays that directly back ECS storage. They do
/// not include allocator bookkeeping, hash-map buckets, or user data stored inside resources.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldMemoryUsage {
    /// Component data and row entities stored in tables.
    pub tables: StorageMemory,
    /// Sparse-set component data.
    pub sparse_sets: StorageMemory,
    /// Per-entity metadata used to resolve entity locations.
    pub entities: StorageMemory,
    /// Entity row lists used to move entities between archetypes.
    pub archetypes: StorageMemory,
    /// The sum of all ECS storage areas.
    pub total: StorageMemory,
}

impl WorldMemoryUsage {
    /// Creates a usage breakdown and calculates its total.
    pub fn from_parts(
        tables: StorageMemory,
        sparse_sets: StorageMemory,
        entities: StorageMemory,
        archetypes: StorageMemory,
    ) -> Self {
        let mut total = StorageMemory::default();
        total += tables;
        total += sparse_sets;
        total += entities;
        total += archetypes;
        Self {
            tables,
            sparse_sets,
            entities,
            archetypes,
            total,
        }
    }
}
