//! Leader-follower group-commit WAL pipeline coalescing concurrent transactions
//! into a single WAL append and `sync_file()` with zero background daemon threads.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, RwLock};

use axiom_engine::{AxiomEngine, EngineError, TxCommitReceipt, TxWaveItem};
use axiom_storage::Vfs;

use crate::ebr::EpochCollector;

const MAX_WAVE_SIZE: usize = 64;

/// Telemetry snapshot for [`GroupCommitter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupCommitStats {
    pub total_waves: u64,
    pub total_committed_txs: u64,
    pub total_aborted_txs: u64,
    pub total_fsyncs: u64,
    pub max_wave_size: usize,
}

type TxResultSlot = Arc<(Mutex<Option<Result<TxCommitReceipt, EngineError>>>, Condvar)>;

struct PendingTx {
    item: TxWaveItem,
    reply: TxResultSlot,
}

#[derive(Default)]
struct QueueState {
    pending: VecDeque<PendingTx>,
    leader_active: bool,
    stats: GroupCommitStats,
}

/// Coordinates multi-threaded leader-follower group commits against `AxiomEngine<V>`.
pub struct GroupCommitter<V: Vfs + Send + Sync + 'static> {
    engine: Arc<RwLock<AxiomEngine<V>>>,
    ebr: Arc<EpochCollector>,
    queue: Mutex<QueueState>,
}

impl<V: Vfs + Send + Sync + 'static> GroupCommitter<V> {
    pub fn new(engine: Arc<RwLock<AxiomEngine<V>>>, ebr: Arc<EpochCollector>) -> Self {
        Self {
            engine,
            ebr,
            queue: Mutex::new(QueueState::default()),
        }
    }

    pub fn stats(&self) -> GroupCommitStats {
        self.queue.lock().expect("group commit lock").stats
    }

    /// Enqueues `item` for commit. If no leader is active, the caller becomes the wave
    /// leader, drains all queued transactions, commits them with **one WAL `fsync`**,
    /// and notifies every waiting follower.
    pub fn submit(&self, item: TxWaveItem) -> Result<TxCommitReceipt, EngineError> {
        let reply: TxResultSlot = Arc::new((Mutex::new(None), Condvar::new()));
        let is_leader = {
            let mut q = self.queue.lock().expect("group commit lock");
            q.pending.push_back(PendingTx {
                item,
                reply: Arc::clone(&reply),
            });
            if q.leader_active {
                false
            } else {
                q.leader_active = true;
                true
            }
        };

        if is_leader {
            self.run_leader_loop();
        }

        let (lock, cvar) = &*reply;
        let mut guard = lock.lock().expect("tx reply lock");
        while guard.is_none() {
            guard = cvar.wait(guard).expect("tx reply condvar");
        }
        guard.take().expect("tx result present")
    }

    fn run_leader_loop(&self) {
        struct LeaderReset<'a> {
            queue: &'a Mutex<QueueState>,
            pending_replies: Vec<TxResultSlot>,
            armed: bool,
        }

        impl Drop for LeaderReset<'_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let panic_err = || {
                    Err(EngineError::Storage(
                        axiom_storage::StorageError::InjectedFault(
                            "group commit leader panicked".to_owned(),
                        ),
                    ))
                };
                for reply in self.pending_replies.drain(..) {
                    let (lock, cvar) = &*reply;
                    if let Ok(mut slot) = lock.lock()
                        && slot.is_none()
                    {
                        *slot = Some(panic_err());
                        cvar.notify_one();
                    }
                }
                let queued: Vec<TxResultSlot> = if let Ok(mut q) = self.queue.lock() {
                    q.leader_active = false;
                    q.pending.drain(..).map(|p| p.reply).collect()
                } else {
                    Vec::new()
                };
                for reply in queued {
                    let (lock, cvar) = &*reply;
                    if let Ok(mut slot) = lock.lock()
                        && slot.is_none()
                    {
                        *slot = Some(panic_err());
                        cvar.notify_one();
                    }
                }
            }
        }

        loop {
            let batch: Vec<PendingTx> = {
                let mut q = self.queue.lock().expect("group commit lock");
                let count = q.pending.len().min(MAX_WAVE_SIZE);
                if count == 0 {
                    q.leader_active = false;
                    return;
                }
                q.pending.drain(..count).collect()
            };

            let wave_len = batch.len();
            let mut items = Vec::with_capacity(wave_len);
            let mut replies = Vec::with_capacity(wave_len);
            for p in batch {
                items.push(p.item);
                replies.push(p.reply);
            }

            let mut reset = LeaderReset {
                queue: &self.queue,
                pending_replies: replies,
                armed: true,
            };

            let outcomes = {
                let mut engine = self.engine.write().expect("engine write lock");
                engine.commit_tx_wave(items)
            };

            let committed = outcomes.iter().filter(|r| r.is_ok()).count() as u64;
            let aborted = outcomes.len() as u64 - committed;
            {
                let mut q = self.queue.lock().expect("group commit lock");
                q.stats.total_waves += 1;
                q.stats.total_committed_txs += committed;
                q.stats.total_aborted_txs += aborted;
                if committed > 0 {
                    q.stats.total_fsyncs += 1;
                }
                q.stats.max_wave_size = q.stats.max_wave_size.max(wave_len);
            }

            // Write & notify each waiter while unnotified entries remain in `reset.pending_replies`
            // so a panic mid-loop still wakes all remaining waiters via Drop.
            for (idx, outcome) in outcomes.into_iter().enumerate() {
                if let Some(reply) = reset.pending_replies.get(idx) {
                    let (lock, cvar) = &**reply;
                    let mut slot = lock.lock().expect("tx reply lock");
                    *slot = Some(outcome);
                    cvar.notify_one();
                }
            }
            reset.pending_replies.clear();

            // Retire a lightweight epoch marker and reclaim any expired garbage.
            self.ebr.retire(committed);
            let _ = self.ebr.try_reclaim();

            reset.armed = false;
            {
                let mut q = self.queue.lock().expect("group commit lock");
                if q.pending.is_empty() {
                    q.leader_active = false;
                    return;
                }
            }
        }
    }
}
