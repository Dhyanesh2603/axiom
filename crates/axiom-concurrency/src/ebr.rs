//! Pure-Rust, zero-`unsafe` Epoch-Based Memory Reclamation (EBR).
//!
//! Retired objects are dropped strictly once every active [`EpochGuard`] holds
//! an epoch strictly greater than the object's retirement epoch.

use std::any::Any;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const INACTIVE_EPOCH: u64 = u64::MAX;

#[derive(Debug)]
struct ParticipantSlot {
    epoch: AtomicU64,
}

impl ParticipantSlot {
    fn new() -> Self {
        Self {
            epoch: AtomicU64::new(INACTIVE_EPOCH),
        }
    }
}

/// Snapshot of EBR collector telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EbrStats {
    pub global_epoch: u64,
    pub active_guards: usize,
    pub pending_retired: usize,
    pub total_retired: u64,
    pub total_reclaimed: u64,
}

/// Thread-safe, zero-`unsafe` epoch-based reclamation coordinator.
#[derive(Debug)]
pub struct EpochCollector {
    global_epoch: AtomicU64,
    slots: Mutex<Vec<Arc<ParticipantSlot>>>,
    retired: Mutex<VecDeque<(u64, Box<dyn Any + Send + Sync>)>>,
    total_retired: AtomicU64,
    total_reclaimed: AtomicU64,
}

impl Default for EpochCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl EpochCollector {
    pub fn new() -> Self {
        Self {
            global_epoch: AtomicU64::new(0),
            slots: Mutex::new(Vec::new()),
            retired: Mutex::new(VecDeque::new()),
            total_retired: AtomicU64::new(0),
            total_reclaimed: AtomicU64::new(0),
        }
    }

    /// Pins the calling execution scope to the current global epoch.
    pub fn pin(&self) -> EpochGuard {
        let mut slots = self.slots.lock().expect("ebr slots lock");
        let slot = if let Some(existing) = slots
            .iter()
            .find(|s| s.epoch.load(Ordering::Acquire) == INACTIVE_EPOCH)
        {
            Arc::clone(existing)
        } else {
            let s = Arc::new(ParticipantSlot::new());
            slots.push(Arc::clone(&s));
            s
        };
        let pinned_epoch = self.global_epoch.load(Ordering::SeqCst);
        slot.epoch.store(pinned_epoch, Ordering::SeqCst);
        drop(slots);
        EpochGuard { slot, pinned_epoch }
    }

    /// Retires `value` for deferred destruction once all active guards advance past
    /// the current epoch, and advances `global_epoch`.
    pub fn retire<T: Send + Sync + 'static>(&self, value: T) {
        let mut bag = self.retired.lock().expect("ebr retired lock");
        let retire_epoch = self.global_epoch.fetch_add(1, Ordering::SeqCst);
        bag.push_back((retire_epoch, Box::new(value)));
        drop(bag);
        self.total_retired.fetch_add(1, Ordering::Relaxed);
    }

    /// Advances the global epoch and drops every retired object strictly older than
    /// the minimum active guard epoch (or all retired objects if no guards are active).
    pub fn try_reclaim(&self) -> usize {
        // Load `current` BEFORE scanning participant slots so no guard pinned at
        // an epoch < `current` after the scan can observe a premature reclamation.
        let current = self.global_epoch.load(Ordering::SeqCst);
        let min_active = {
            let slots = self.slots.lock().expect("ebr slots lock");
            slots
                .iter()
                .map(|s| s.epoch.load(Ordering::SeqCst))
                .min()
                .unwrap_or(INACTIVE_EPOCH)
        };
        let safe_cutoff = min_active.min(current);

        let mut to_drop = Vec::new();
        {
            let mut bag = self.retired.lock().expect("ebr retired lock");
            while let Some((retire_epoch, _)) = bag.front() {
                if *retire_epoch < safe_cutoff {
                    if let Some((_, obj)) = bag.pop_front() {
                        to_drop.push(obj);
                    }
                } else {
                    break;
                }
            }
        }
        let reclaimed = to_drop.len();
        drop(to_drop);
        self.total_reclaimed
            .fetch_add(reclaimed as u64, Ordering::Relaxed);
        reclaimed
    }

    /// Returns a point-in-time telemetry snapshot.
    pub fn stats(&self) -> EbrStats {
        let active_guards = self
            .slots
            .lock()
            .expect("ebr slots lock")
            .iter()
            .filter(|s| s.epoch.load(Ordering::Acquire) != INACTIVE_EPOCH)
            .count();
        let pending_retired = self.retired.lock().expect("ebr retired lock").len();
        EbrStats {
            global_epoch: self.global_epoch.load(Ordering::Acquire),
            active_guards,
            pending_retired,
            total_retired: self.total_retired.load(Ordering::Relaxed),
            total_reclaimed: self.total_reclaimed.load(Ordering::Relaxed),
        }
    }
}

/// RAII guard pinning a participant to its entry epoch until dropped.
#[derive(Debug)]
pub struct EpochGuard {
    slot: Arc<ParticipantSlot>,
    pinned_epoch: u64,
}

impl EpochGuard {
    #[inline]
    pub const fn epoch(&self) -> u64 {
        self.pinned_epoch
    }
}

impl Drop for EpochGuard {
    fn drop(&mut self) {
        self.slot.epoch.store(INACTIVE_EPOCH, Ordering::SeqCst);
    }
}
