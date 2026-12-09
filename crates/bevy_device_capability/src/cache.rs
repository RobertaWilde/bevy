//! LRU cache with a hard capacity bound.
//!
//! The cache is intentionally small and bounded so that a flood of distinct
//! forged device identifiers can never grow memory without limit. All access
//! goes through the detector's mutex; this type itself is not synchronized.

use alloc::collections::VecDeque;
use std::collections::HashMap;
use std::hash::Hash;

/// Default cache capacity (distinct device fingerprints).
pub const DEFAULT_CACHE_CAPACITY: usize = 64;

/// Absolute hard ceiling for a configured cache capacity. Any larger request is
/// clamped to this value; the cache can never exceed it.
pub const HARD_MAX_CACHE_CAPACITY: usize = 256;

/// Normalizes a requested capacity into `1..=HARD_MAX_CACHE_CAPACITY`.
pub fn clamp_capacity(requested: usize) -> usize {
    requested.clamp(1, HARD_MAX_CACHE_CAPACITY)
}

/// A bounded least-recently-used map.
///
/// `order` stores keys with the oldest at the front and the newest at the
/// back. On insertion past capacity the front entry is evicted.
#[derive(Debug)]
pub struct BoundedLruCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    capacity: usize,
    entries: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V> BoundedLruCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    /// Creates a cache with the given capacity, clamped to the hard maximum.
    pub fn new(requested_capacity: usize) -> Self {
        let capacity = clamp_capacity(requested_capacity);
        Self {
            capacity,
            entries: HashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
        }
    }

    /// The enforced maximum number of entries.
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Current number of stored entries (always `<= capacity`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns a clone of the value for `key` and marks it recently used.
    pub fn get(&mut self, key: &K) -> Option<V> {
        let value = self.entries.get(key)?.clone();
        self.touch(key);
        Some(value)
    }

    /// Inserts or replaces `key`.
    ///
    /// Returns the evicted `(key, value)` pair when the hard capacity was
    /// exceeded by a brand-new key. Replacing an existing key never evicts.
    pub fn insert(&mut self, key: K, value: V) -> Option<(K, V)> {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), value);
            self.touch(&key);
            return None;
        }

        let mut evicted = None;
        if self.entries.len() >= self.capacity
            && let Some(old_key) = self.order.pop_front()
            && let Some(old_value) = self.entries.remove(&old_key)
        {
            evicted = Some((old_key, old_value));
        }

        self.entries.insert(key.clone(), value);
        self.order.push_back(key);
        evicted
    }

    /// Removes all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    fn touch(&mut self, key: &K) {
        self.order.retain(|existing| existing != key);
        self.order.push_back(key.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_is_hard_bounded() {
        let cache: BoundedLruCache<u32, u32> = BoundedLruCache::new(usize::MAX);
        assert_eq!(cache.capacity(), HARD_MAX_CACHE_CAPACITY);
        let cache: BoundedLruCache<u32, u32> = BoundedLruCache::new(0);
        assert_eq!(cache.capacity(), 1);
    }

    #[test]
    fn evicts_lru_beyond_capacity() {
        let mut cache: BoundedLruCache<&'static str, u32> = BoundedLruCache::new(2);
        cache.insert("a", 1);
        cache.insert("b", 2);
        assert!(cache.get(&"a").is_some()); // a becomes most-recently-used
        let evicted = cache.insert("c", 3);
        // b is now the least-recently-used and is evicted.
        assert_eq!(evicted.unwrap().0, "b");
        assert!(cache.get(&"b").is_none());
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"c"), Some(3));
        assert!(cache.len() <= cache.capacity());
    }

    #[test]
    fn replacement_does_not_evict() {
        let mut cache: BoundedLruCache<u32, u32> = BoundedLruCache::new(1);
        cache.insert(1, 10);
        let evicted = cache.insert(1, 20);
        assert!(evicted.is_none());
        assert_eq!(cache.get(&1), Some(20));
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn many_keys_never_exceed_capacity() {
        let mut cache: BoundedLruCache<u64, ()> = BoundedLruCache::new(8);
        for key in 0..10_000u64 {
            cache.insert(key, ());
            assert!(cache.len() <= 8);
        }
        assert_eq!(cache.len(), 8);
    }
}
