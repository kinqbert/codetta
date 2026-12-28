//! An LRU map limited by total bytes, not by entry count.

use std::{
    collections::{BTreeMap, HashMap},
    hash::Hash,
};

struct Entry<V> {
    value: V,
    bytes: usize,
    used: u64,
}

pub struct ByteLru<K, V> {
    entries: HashMap<K, Entry<V>>,
    /// Last use -> key, oldest first.
    order: BTreeMap<u64, K>,
    clock: u64,
    bytes: usize,
    capacity: usize,
}

impl<K: Copy + Eq + Hash, V> ByteLru<K, V> {
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: BTreeMap::new(),
            clock: 0,
            bytes: 0,
            capacity,
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the value and marks it as most recently used.
    pub fn get(&mut self, key: K) -> Option<&V> {
        let entry = self.entries.get_mut(&key)?;
        self.clock += 1;
        self.order.remove(&entry.used);
        entry.used = self.clock;
        self.order.insert(self.clock, key);
        Some(&entry.value)
    }

    /// Inserts a value and returns everything it pushed out, so the caller can
    /// release resources the cache doesn't own, such as GPU textures.
    /// The newest entry always stays, even if it is over capacity by itself.
    #[must_use]
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<V> {
        let mut evicted = Vec::new();
        evicted.extend(self.remove(key));

        self.clock += 1;
        self.order.insert(self.clock, key);
        self.entries.insert(
            key,
            Entry {
                value,
                bytes,
                used: self.clock,
            },
        );
        self.bytes += bytes;

        while self.bytes > self.capacity && self.entries.len() > 1 {
            let Some((_, &oldest)) = self.order.first_key_value() else {
                break;
            };
            evicted.extend(self.remove(oldest));
        }
        evicted
    }

    fn remove(&mut self, key: K) -> Option<V> {
        let entry = self.entries.remove(&key)?;
        self.order.remove(&entry.used);
        self.bytes -= entry.bytes;
        Some(entry.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evicts_least_recently_used() {
        let mut lru = ByteLru::new(30);
        assert!(lru.insert(1, "a", 10).is_empty());
        assert!(lru.insert(2, "b", 10).is_empty());
        assert!(lru.insert(3, "c", 10).is_empty());
        assert_eq!(lru.get(1), Some(&"a"));
        assert_eq!(lru.insert(4, "d", 10), ["b"]);
        assert_eq!(lru.bytes(), 30);
    }

    #[test]
    fn replacing_returns_old_value_and_keeps_count() {
        let mut lru = ByteLru::new(30);
        assert!(lru.insert(1, "a", 10).is_empty());
        assert_eq!(lru.insert(1, "b", 20), ["a"]);
        assert_eq!((lru.len(), lru.bytes()), (1, 20));
    }

    #[test]
    fn keeps_newest_even_when_too_big() {
        let mut lru = ByteLru::new(5);
        assert!(lru.insert(1, "a", 3).is_empty());
        assert_eq!(lru.insert(2, "b", 50), ["a"]);
        assert_eq!(lru.len(), 1);
    }

    #[test]
    fn stays_within_capacity_over_a_long_scroll() {
        let mut lru = ByteLru::new(1_000);
        let mut evicted = 0;
        for key in 0..10_000 {
            evicted += lru.insert(key, (), 7).len();
            assert!(lru.bytes() <= 1_000);
        }
        assert_eq!(evicted + lru.len(), 10_000);
        assert_eq!(lru.order.len(), lru.entries.len());
    }
}
