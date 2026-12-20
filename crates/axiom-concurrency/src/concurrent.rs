//! Thread-safe [`ConcurrentAxiom<V>`] façade combining EBR, leader-follower group commit,
//! concurrent readers, and ephemeral-frame transactions.

use std::path::Path;
use std::sync::{Arc, RwLock};

use axiom_core::{DocumentProjection, FrameId, Identity};
use axiom_engine::{AxiomEngine, EngineConfig, EngineError};
use axiom_storage::{OsVfs, Vfs};

use crate::ebr::{EbrStats, EpochCollector};
use crate::group_commit::{GroupCommitStats, GroupCommitter};
use crate::tx::Transaction;

/// Multi-threaded, transaction-capable Causal Hyper-Fabric handle.
#[derive(Clone)]
pub struct ConcurrentAxiom<V: Vfs + Send + Sync + 'static> {
    engine: Arc<RwLock<AxiomEngine<V>>>,
    ebr: Arc<EpochCollector>,
    committer: Arc<GroupCommitter<V>>,
}

impl ConcurrentAxiom<OsVfs> {
    pub fn open_path(path: impl AsRef<Path>, config: EngineConfig) -> Result<Self, EngineError> {
        let engine = AxiomEngine::open_path(path, config)?;
        Ok(Self::from_engine(engine))
    }
}

impl<V: Vfs + Send + Sync + 'static> ConcurrentAxiom<V> {
    pub fn open(vfs: V, config: EngineConfig) -> Result<Self, EngineError> {
        let engine = AxiomEngine::open(vfs, config)?;
        Ok(Self::from_engine(engine))
    }

    pub fn from_engine(engine: AxiomEngine<V>) -> Self {
        let engine = Arc::new(RwLock::new(engine));
        let ebr = Arc::new(EpochCollector::new());
        let committer = Arc::new(GroupCommitter::new(Arc::clone(&engine), Arc::clone(&ebr)));
        Self {
            engine,
            ebr,
            committer,
        }
    }

    pub fn main_frame(&self) -> FrameId {
        self.engine.read().expect("engine read lock").main_frame()
    }

    /// Executes a read-only closure concurrently under an epoch-pinned shared read lock.
    pub fn read<R>(&self, f: impl FnOnce(&AxiomEngine<V>) -> R) -> R {
        let _guard = self.ebr.pin();
        let engine = self.engine.read().expect("engine read lock");
        f(&engine)
    }

    /// Executes an exclusive mutation closure, advancing the EBR epoch and reclaiming expired data.
    pub fn write<R>(&self, f: impl FnOnce(&mut AxiomEngine<V>) -> R) -> R {
        let res = {
            let mut engine = self.engine.write().expect("engine write lock");
            f(&mut engine)
        };
        self.ebr.retire(());
        let _ = self.ebr.try_reclaim();
        res
    }

    /// Begins a lightweight ephemeral-frame transaction anchored at `parent_frame`.
    pub fn begin_tx(
        &self,
        parent_frame: FrameId,
        actor: Identity,
    ) -> Result<Transaction<V>, EngineError> {
        let guard = self.ebr.pin();
        let snapshot = self
            .engine
            .read()
            .expect("engine read lock")
            .snapshot_frame_tx(parent_frame)?;
        Ok(Transaction::new(
            snapshot,
            actor,
            Arc::clone(&self.committer),
            guard,
        ))
    }

    /// Convenience helper producing a read-your-own-writes document projection inside `tx`.
    pub fn project_tx_document(
        &self,
        tx: &Transaction<V>,
        entity: Identity,
    ) -> Result<DocumentProjection, EngineError> {
        self.read(|e| {
            let base = e.project_document(tx.parent_frame(), entity)?;
            Ok(tx.project_document_with_lookup(&base, entity, |aid| e.get_assertion(aid).cloned()))
        })
    }

    pub fn ebr_stats(&self) -> EbrStats {
        self.ebr.stats()
    }

    pub fn group_commit_stats(&self) -> GroupCommitStats {
        self.committer.stats()
    }
}
