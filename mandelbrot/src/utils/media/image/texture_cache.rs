//! A byte-bounded cache of decoded still images.
//!
//! The image request queue forgets a request as soon as it is completed, so
//! without this every scroll-back and room switch decodes the same images
//! again.

use std::{
    collections::{BTreeMap, HashMap},
    hash::Hash,
};

/// A least-recently-used cache, bounded by the total size of its values.
#[derive(Debug)]
pub(super) struct ByteLru<K, V> {
    /// The maximum total size of the values, in bytes.
    max_bytes: usize,
    /// The total size of the values, in bytes.
    bytes: usize,
    /// The number of the last use.
    tick: u64,
    /// The values, with their size and the number of their last use.
    entries: HashMap<K, (V, usize, u64)>,
    /// The keys, from the least to the most recently used.
    order: BTreeMap<u64, K>,
}

impl<K: Clone + Eq + Hash, V: Clone> ByteLru<K, V> {
    /// Construct an empty cache holding at most `max_bytes`.
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            bytes: 0,
            tick: 0,
            entries: HashMap::new(),
            order: BTreeMap::new(),
        }
    }

    /// Get the value for the given key, and mark it as recently used.
    pub(super) fn get(&mut self, key: &K) -> Option<V> {
        let (value, _, last_use) = self.entries.get_mut(key)?;
        self.tick += 1;
        self.order.remove(last_use);
        self.order.insert(self.tick, key.clone());
        *last_use = self.tick;

        Some(value.clone())
    }

    /// Add the value of the given size, evicting the least recently used ones
    /// to make room.
    ///
    /// A value bigger than a quarter of the cache is not kept, so that one big
    /// image does not evict everything else.
    pub(super) fn insert(&mut self, key: K, value: V, size: usize) {
        self.remove(&key);

        if size > self.max_bytes / 4 {
            return;
        }

        while self.bytes + size > self.max_bytes {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            if let Some((_, oldest_size, _)) = self.entries.remove(&oldest) {
                self.bytes -= oldest_size;
            }
        }

        self.tick += 1;
        self.bytes += size;
        self.order.insert(self.tick, key.clone());
        self.entries.insert(key, (value, size, self.tick));
    }

    /// Remove the value for the given key.
    fn remove(&mut self, key: &K) {
        if let Some((_, size, last_use)) = self.entries.remove(key) {
            self.bytes -= size;
            self.order.remove(&last_use);
        }
    }

    /// Remove all the values.
    pub(super) fn clear(&mut self) {
        self.bytes = 0;
        self.entries.clear();
        self.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_the_least_recently_used() {
        let mut cache = ByteLru::new(40);
        for key in 1..=4 {
            cache.insert(key, key, 10);
        }

        // Using the oldest value saves it from the next eviction.
        assert_eq!(cache.get(&1), Some(1));
        cache.insert(5, 5, 10);

        assert_eq!(cache.get(&2), None);
        for key in [1, 3, 4, 5] {
            assert_eq!(cache.get(&key), Some(key));
        }
        assert_eq!(cache.bytes, 40);
    }

    #[test]
    fn does_not_keep_an_oversized_value() {
        let mut cache = ByteLru::new(40);
        cache.insert(1, 1, 10);
        cache.insert(2, 2, 11);

        assert_eq!(cache.get(&1), Some(1));
        assert_eq!(cache.get(&2), None);
        assert_eq!(cache.bytes, 10);
    }

    #[test]
    fn replacing_and_clearing_keep_the_size_right() {
        let mut cache = ByteLru::new(40);
        cache.insert(1, 1, 10);
        cache.insert(1, 2, 4);

        assert_eq!(cache.get(&1), Some(2));
        assert_eq!(cache.bytes, 4);

        cache.clear();
        assert_eq!(cache.get(&1), None);
        assert_eq!(cache.bytes, 0);
    }
}
