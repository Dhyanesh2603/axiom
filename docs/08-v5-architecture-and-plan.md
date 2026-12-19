# 08 — v5 Architecture Specification: Distributed Causal Fabric, Wire Protocol & Metric Axis

> **Goal:** Complete Axiom's full v1 → v5 roadmap with **zero external runtime dependencies** and `#![forbid(unsafe_code)]` across network and distributed crates: incremental cached `PatternTuples` for `IncrementalView`, a Frame-aware **Metric/Vector ANN Axis**, a CRC32C-framed binary **wire protocol & TCP server (`axiom-net`)** with live view subscriptions, **Merkle-DAG causal frontier replication & Jump-Hash sharding (`axiom-cluster`)** verified with Jepsen-style partition/heal tests, and **`axiom profile` / `axiom serve`** CLI tools.

---

## 1. Five v5 Milestones

1. **M5.1 — v5 Architecture Specification:** `docs/08-v5-architecture-and-plan.md` + Notion Doc 09.
2. **M5.2 — Incremental `IncrementalView` Tuple Cache & Frame-Aware `VectorIndex` ANN Axis:**
   - Replace per-delta full-pattern re-extraction in `IncrementalView::refresh` with incrementally updated `PatternTuples` (`axiom-query`).
   - Add pure-Rust deterministic random-hyperplane LSH `VectorIndex` (8-bit projection hash → 256 buckets, exact fallback for `< 4 * k` candidates) supporting `Cosine` and `Euclidean` metrics (`axiom-index`), wired into `MultiAxisIndex` and exposed via `AxiomEngine::project_nearest` — 100% Frame-isolated, branch-aware, and bitemporal.
3. **M5.3 — 11th Crate `crates/axiom-net` (`#![forbid(unsafe_code)]`, Zero Deps):**
   - Binary wire protocol **`AXNP` v1**: `magic(4B) | version(1B) | stream_id(4B) | op(1B) | payload_len(4B) | payload | crc32c(4B)` (16 MiB cap, strict Castagnoli CRC32C).
   - Operations: `Ping`/`Pong`, `Ok`/`Err`, `AppendBatch`, `QueryAql`, `ForkFrame`, `DiffFrames`, `SubscribeView`, `ViewDeltaPush`, `Profile`, `PollViewDelta`.
   - `AxiomServer<V>` (non-blocking accept loop with clean `<20 ms` shutdown, multi-client threads, server-side `IncrementalView` subscriptions) and `AxiomClient`.
4. **M5.4 — 12th Crate `crates/axiom-cluster` (`#![forbid(unsafe_code)]`, Zero Deps):**
   - **Bucketed 128-bit Causal Merkle Digest (`CausalMerkleDigest`):** 32 order-independent buckets (512 bytes on the wire!) pinpointing only diverging buckets in O(1) for minimal anti-entropy transfers.
   - **LCA Ephemeral Merge Sync (`sync_frames`):** Transfers only missing assertions in topological `(t_assert, aid)` order, stages them onto a temporary frame cut at the exact LCA (`fork_at_cut`), merges via Axiom's three-way `merge` (`Strict`/`LWW`/`Coexist`/`Lattice`), and drops the temporary frame.
   - **Jump Consistent Hash `ShardRouter`:** Deterministic O(ln N), zero-memory identity-aware partitioning (Lamping & Veach 2014).
   - **Jepsen-style `ClusterMesh`:** Network partition/heal simulation verifying identical convergence across diverged replicas.
5. **M5.5 — `axiom profile` & `axiom serve` CLI, v5 Benchmarks & `v0.5.0` Release:**
   - Add `axiom profile <dir>` and `axiom serve <dir> [--addr ...]` subcommands.
   - Add `vector_ann_top10`, `tcp_wire_aql`, and `merkle_replica_sync` release benchmarks alongside all v1–v4 benchmarks.
   - Bump workspace to `0.5.0`, update `README.md`, tag **`v0.5.0`**, and sync Notion.
