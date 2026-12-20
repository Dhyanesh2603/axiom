//! Pure-Rust byte-budgeted S3-FIFO cache (Small 10% FIFO, Main 90% FIFO, Ghost queue).

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

/// Telemetry counters for [`S3FifoCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CacheStats {
    pub bytes_used: usize,
    pub budget_bytes: usize,
    pub entries: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub ghost_hits: u64,
}

impl CacheStats {
    pub fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 {
            0.0
        } else {
            self.hits as f64 / total as f64
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QueueKind {
    Small,
    Main,
}

#[derive(Debug, Clone)]
struct CacheEntry<V> {
    value: V,
    size_bytes: usize,
    queue: QueueKind,
    freq: u8,
}

/// Scan-resistant byte-budgeted **S3-FIFO** cache.
#[derive(Debug)]
pub struct S3FifoCache<K, V> {
    total_budget: usize,
    small_budget: usize,
    bytes_used: usize,
    small_bytes: usize,
    main_bytes: usize,
    ghost_max_len: usize,
    entries: HashMap<K, CacheEntry<V>>,
    small: VecDeque<K>,
    main: VecDeque<K>,
    ghost: VecDeque<K>,
    ghost_set: HashSet<K>,
    hits: u64,
    misses: u64,
    evictions: u64,
    ghost_hits: u64,
}

impl<K: Eq + Hash + Clone, V> S3FifoCache<K, V> {
    /// Creates an S3-FIFO cache strictly bounded to `budget_bytes`.
    pub fn new(budget_bytes: usize) -> Self {
        let small_budget = (budget_bytes / 10).max(usize::from(budget_bytes > 0));
        let ghost_max_len = (budget_bytes / 64).clamp(64, 16_384);
        Self {
            total_budget: budget_bytes,
            small_budget,
            bytes_used: 0,
            small_bytes: 0,
            main_bytes: 0,
            ghost_max_len,
            entries: HashMap::new(),
            small: VecDeque::new(),
            main: VecDeque::new(),
            ghost: VecDeque::new(),
            ghost_set: HashSet::new(),
            hits: 0,
            misses: 0,
            evictions: 0,
            ghost_hits: 0,
        }
    }

    pub fn stats(&self) -> CacheStats {
        CacheStats {
            bytes_used: self.bytes_used,
            budget_bytes: self.total_budget,
            entries: self.entries.len(),
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            ghost_hits: self.ghost_hits,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn bytes_used(&self) -> usize {
        self.bytes_used
    }

    /// Looks up `key`, bumping its saturating access frequency (`0..=3`) on hit.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.freq = entry.freq.saturating_add(1).min(3);
            self.hits += 1;
            Some(&entry.value)
        } else {
            self.misses += 1;
            None
        }
    }

    /// Inserts `(key, value)` accounting for `size_bytes`.
    /// Entries larger than the total budget are silently skipped.
    pub fn insert(&mut self, key: K, value: V, size_bytes: usize) {
        if self.total_budget == 0 || size_bytes > self.total_budget {
            return;
        }

        if let Some(existing) = self.entries.get_mut(&key) {
            let old_size = existing.size_bytes;
            let q = existing.queue;
            existing.value = value;
            existing.size_bytes = size_bytes;
            existing.freq = existing.freq.saturating_add(1).min(3);
            self.bytes_used = self
                .bytes_used
                .saturating_sub(old_size)
                .saturating_add(size_bytes);
            match q {
                QueueKind::Small => {
                    self.small_bytes = self
                        .small_bytes
                        .saturating_sub(old_size)
                        .saturating_add(size_bytes);
                }
                QueueKind::Main => {
                    self.main_bytes = self
                        .main_bytes
                        .saturating_sub(old_size)
                        .saturating_add(size_bytes);
                }
            }
            while self.bytes_used > self.total_budget {
                if !self.evict_one() {
                    break;
                }
            }
            return;
        }

        while size_bytes > self.total_budget.saturating_sub(self.bytes_used) {
            if !self.evict_one() {
                break;
            }
        }

        if self.ghost_set.remove(&key) {
            self.ghost_hits += 1;
            self.main.push_back(key.clone());
            self.main_bytes = self.main_bytes.saturating_add(size_bytes);
            self.bytes_used = self.bytes_used.saturating_add(size_bytes);
            self.entries.insert(
                key,
                CacheEntry {
                    value,
                    size_bytes,
                    queue: QueueKind::Main,
                    freq: 0,
                },
            );
        } else {
            self.small.push_back(key.clone());
            self.small_bytes = self.small_bytes.saturating_add(size_bytes);
            self.bytes_used = self.bytes_used.saturating_add(size_bytes);
            self.entries.insert(
                key,
                CacheEntry {
                    value,
                    size_bytes,
                    queue: QueueKind::Small,
                    freq: 0,
                },
            );
        }
    }

    /// Removes all entries matching `predicate` (used for segment invalidation on GC).
    pub fn retain<F>(&mut self, mut predicate: F)
    where
        F: FnMut(&K) -> bool,
    {
        let mut decisions: std::collections::HashMap<K, bool> = std::collections::HashMap::new();
        let mut keep_key = |k: &K| *decisions.entry(k.clone()).or_insert_with(|| predicate(k));

        let mut removed_bytes = 0usize;
        let mut removed_small = 0usize;
        let mut removed_main = 0usize;
        self.entries.retain(|k, e| {
            let keep = keep_key(k);
            if !keep {
                removed_bytes = removed_bytes.saturating_add(e.size_bytes);
                match e.queue {
                    QueueKind::Small => removed_small = removed_small.saturating_add(e.size_bytes),
                    QueueKind::Main => removed_main = removed_main.saturating_add(e.size_bytes),
                }
            }
            keep
        });
        self.bytes_used = self.bytes_used.saturating_sub(removed_bytes);
        self.small_bytes = self.small_bytes.saturating_sub(removed_small);
        self.main_bytes = self.main_bytes.saturating_sub(removed_main);
        self.small.retain(|k| keep_key(k));
        self.main.retain(|k| keep_key(k));
        self.ghost.retain(|k| keep_key(k));
        self.ghost_set.retain(|k| keep_key(k));
    }

    fn evict_one(&mut self) -> bool {
        if self.small_bytes > self.small_budget || self.main.is_empty() {
            while let Some(key) = self.small.pop_front() {
                let Some(mut entry) = self.entries.remove(&key) else {
                    continue;
                };
                self.small_bytes = self.small_bytes.saturating_sub(entry.size_bytes);
                if entry.freq > 0 {
                    // Promote to Main FIFO with reset frequency counter.
                    entry.queue = QueueKind::Main;
                    entry.freq = 0;
                    self.main_bytes += entry.size_bytes;
                    self.main.push_back(key.clone());
                    self.entries.insert(key, entry);
                    if self.bytes_used <= self.total_budget {
                        return true;
                    }
                    // Continue evicting if Main is now over budget.
                    return self.evict_from_main();
                } else {
                    self.bytes_used = self.bytes_used.saturating_sub(entry.size_bytes);
                    self.record_ghost(key);
                    self.evictions += 1;
                    return true;
                }
            }
        }
        self.evict_from_main()
    }

    fn evict_from_main(&mut self) -> bool {
        let mut spins = 0usize;
        let max_spins = self.main.len().saturating_mul(4).saturating_add(1);
        while let Some(key) = self.main.pop_front() {
            spins += 1;
            let Some(mut entry) = self.entries.remove(&key) else {
                continue;
            };
            if entry.freq > 0 && spins < max_spins {
                entry.freq -= 1;
                self.main.push_back(key.clone());
                self.entries.insert(key, entry);
            } else {
                self.main_bytes = self.main_bytes.saturating_sub(entry.size_bytes);
                self.bytes_used = self.bytes_used.saturating_sub(entry.size_bytes);
                self.evictions += 1;
                return true;
            }
        }
        false
    }

    fn record_ghost(&mut self, key: K) {
        if self.ghost_set.contains(&key) {
            return;
        }
        if self.ghost.len() >= self.ghost_max_len
            && let Some(old) = self.ghost.pop_front()
        {
            self.ghost_set.remove(&old);
        }
        self.ghost_set.insert(key.clone());
        self.ghost.push_back(key);
    }
}
