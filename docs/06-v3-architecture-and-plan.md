# 06 — v3 Architecture Specification: Causal Concurrency, Multi-Reality & Homoiconic Persistence

> **Goal:** Eliminate the remaining v2 (`v0.2.0`) fork-WAL bottleneck, persist schemas and policies as homoiconic meta-assertions inside the fabric itself, complete composable multi-reality Frame Algebra, and introduce safe multi-threaded **Transactions as Ephemeral Frames** with **Hybrid Causal Concurrency Control**, pure-Rust **Epoch-Based Reclamation (EBR)**, and **Leader-Follower Group Commit** — all with zero external runtime dependencies.

---

## 1. v2 (`v0.2.0`) Bottlenecks & Backlog Targets Addressed in v3

Real `--release` measurements and engineering logs from `v0.2.0` (`46926ca`) surfaced five targets:

| Target (`v0.2.0`) | Root Cause | v3 Architectural Solution |
| :--- | :--- | :--- |
| **`fork`: 5.40 ms (`MemVfs`) / 15.14 ms (`OsVfs`)** | `FrameCreate` serialized the full `frontier_tips` vector (~40 KB per fork), causing O(N²) RAM copies in `MemVfs` and heavy WAL writes on `OsVfs`. | Compact 50–58 byte **`WalRecordKind::FrameFork = 6`** + chronological LSN replay + **`fork_batch`** group commit. |
| **Nonce-based merge resolution IDs** | `MemoryFabric` and `AxiomEngine` generated distinct nonce IDs during merges. | Content-addressed **`AssertionId::for_merge_resolution(target, kind, competing_aids)`** via deterministic 128-bit FNV-1a. |
| **Ephemeral schemas & policies** | `SlotSchemaRegistry` and `PolicyTable` were not persisted on disk and required caller re-registration on reopen. | **Homoiconic `axiom:meta:*` assertions** stored in `Main` (superseding prior definitions cleanly) and hydrated automatically during `AxiomEngine::open`. |
| **Single-layer overlay & missing multi-reality ops** | Only 2-frame `overlay_active` (with full `BTreeSet` closure copies) existed; no rebase, cherry-pick, dry-run preview, or visibility scoping. | Bitmap-accelerated **`FrameStack`** (`F₀ ⊕ F₁ ⊕ … ⊕ Fₖ`), **`VisibilityScope`**, read-only **`inspect_merge_conflicts`**, atomic **`rebase`**, and **`cherry_pick`**. |
| **Single-threaded engine without transactions** | No concurrent transactions, EBR, or multi-thread WAL wave coalescing. | New 9th crate **`crates/axiom-concurrency`** (`#![forbid(unsafe_code)]`): safe **`EpochCollector`**, leader-follower **`GroupCommitter`**, and **`Transaction`** as ephemeral Frames with Hybrid Causal Concurrency Control. |

---

## 2. M3.2 — Compact `FrameFork`, Chronological Replay, Content-Addressed Merge IDs & Homoiconic Meta-Assertions

### 2.1 Content-Addressed Merge Resolution IDs

`AssertionId::for_merge_resolution(target: FrameId, kind: KindId, competing_aids: &[AssertionId])`:
- Sorts and deduplicates `competing_aids` ascending.
- Computes 128-bit FNV-1a over `b"axiom:merge:v3:" | target.to_le_bytes() | kind.to_le_bytes() | (len as u64).to_le_bytes() | sorted_aids*`.
- Guarantees identical resolution `AssertionId`s across `MemoryFabric` and `AxiomEngine`.

### 2.2 Compact `WalRecordKind::FrameFork = 6` & Chronological Replay

```text
FrameForkPayload =
    fid:          16B (Identity)
  | base:         16B (Identity)
  | policy:       16B (Identity)
  | valid_at_opt: 1B (0 = None, 1 = Some + i64 LE)
  | read_only:    1B (0 = writable, 1 = pinned)
```

Total size: **50 bytes** (58 bytes when `valid_at` is `Some`), replacing ~40 KB `FrameCreate` tip-list payloads for forks and un-cut pins. `RecoveredStorage::replayed_ops` preserves strict LSN order across `FrameCreate`, `FrameFork`, `BatchCommit`, `FrameMerge`, and `FrameDrop` so `AxiomEngine::open` reconstructs every forked frame's exact frontier cut in O(1) via `base_cache.clone()`.

### 2.3 Homoiconic `axiom:meta:*` Persistence

Schemas and policies are first-class `Assertion`s stored in `Main` under reserved system kinds with pre-registered declarative slot keys:
- `axiom:meta:slot_schema` — slot key `{target_kind}`
- `axiom:meta:policy_def` — slot key `{policy_id}`
- `axiom:meta:policy_override` — slot key `{policy_id, target_kind}`
- `axiom:meta:frame_policy` — slot key `{frame_id}`

Updating a schema or policy emits a new meta-assertion superseding the prior active meta-assertion in `Main` (preserving full causal history and auditability). `AxiomEngine::open` hydrates active meta-assertions from `Main` automatically after WAL/segment replay, rebuilding `MultiAxisIndex` and `FrameCache`s if any `SlotSchema` was restored.

---

## 3. M3.3 — Composable Frame Algebra & Multi-Reality Operations

- **`VisibilityScope`:** Filter assertions by `allowed_provenance`, `denied_provenance`, `allowed_kinds`, `denied_kinds`, `valid_window: Option<ValidInterval>`, and `exclude_meta`.
- **`FrameStack` (`F₀ ⊕ F₁ ⊕ … ⊕ Fₖ`):** Bitmap-accelerated multi-layer reality composition where higher layers override lower layers on matching keyed `SlotKey`s, paired with `stack_active_assertions`, `project_stack_document`, and `project_stack_hypergraph`.
- **`inspect_merge_conflicts(target, source)`:** Pure read-only dry-run returning `MergePreview` (`would_import`, per-slot `PlannedResolution`, `has_strict_conflicts`).
- **`rebase(branch, onto, rebased_fid, actor)`:** Validates and builds rewritten assertions against a temporary `onto` cache before atomically committing `[FrameFork, BatchCommit]` via `commit_wal_entries` — zero disk or RAM side effects on conflict.
- **`cherry_pick(target, source_aids, actor)`:** Transplants selected assertions into `target` preserving causal closure (Axiom 3), strict conflict detection, and monotonic HLCs (Axiom 6).

---

## 4. M3.4 — `crates/axiom-concurrency` (Zero Deps, `#![forbid(unsafe_code)]`)

1. **`ebr.rs` — Safe Epoch-Based Memory Reclamation:** `EpochCollector` + `EpochGuard` with per-participant atomic epoch slots and deferred retirement bag (`try_reclaim()` strictly drops retired values only when `retire_epoch < min_active_epoch`).
2. **`group_commit.rs` — Leader-Follower Group-Commit WAL Pipeline:** Zero background daemon threads to leak; concurrent committers coalesce pending requests into a single wave committed with **one WAL append and one `fsync`**.
3. **`tx.rs` & `concurrent.rs` — Transactions as Ephemeral Frames:**
   - `begin_tx` clones lightweight `Arc`-shared `CausalBitmap` snapshots in O(1).
   - Reads/stages execute lock-free locally with read-your-own-writes `project_document`.
   - `abort()` drops local state in O(1) with zero I/O.
   - `commit()` runs **Hybrid Causal Concurrency Control** inside `AxiomEngine::commit_tx_wave`: `Strict` conflicts abort only the offending transaction, while `LastWriteWins`, `Coexist`, and `Lattice` slots deterministically merge and commit together in the shared wave.

---

## 5. M3.5 — Verification, Benchmarks & Release `v0.3.0`

- Tighten `axiom-sim` to verify content-addressed merge resolution ID parity against `MemoryFabric`.
- Update `axiom-cli bench` header to `Axiom v3 Benchmarks`, preserve all 8 v1/v2 metrics apples-to-apples, and add 3 v3 benchmarks: `overlay_stack (3-layer)`, `tx_commit (ephemeral)`, and `concurrent_tx (4T wave)`.
- Update `README.md`, release annotated tag **`v0.3.0`**, and synchronize Notion Hub, Doc 04, Doc 07, and the `Projects & Ideas` tracker.
