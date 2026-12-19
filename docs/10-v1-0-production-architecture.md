# 10 — v1.0.0 Production Architecture: Workload Profiles, AQL `GROUP BY`, `.axview` Checkpoints & Live TCP Cluster

> **Goal:** Bring Axiom from `v0.6.0` to its flagship **`v1.0.0`** release with **zero external runtime dependencies** and `#![forbid(unsafe_code)]` across `axiom-concurrency`, `axiom-query`, `axiom-net`, and `axiom-cluster`: formal `WorkloadProfile` defaults, AQL `GROUP BY` + `AVG` aggregates, crash-safe binary `.axview` checkpoints for `IncrementalView`, real loopback TCP Merkle-DAG replication (`sync_frame_over_tcp`) & `ShardedClusterClient`, interactive `axiom repl` & `axiom sync` CLIs, expanded RGA + `.axblob` crash simulation, and `CHANGELOG.md`.

---

## 1. Five `v1.0.0` Milestones

1. **M7.1 — Spec, Notion Doc 11 & Formal `WorkloadProfile` Defaults:**
   - `WorkloadProfile` (`HybridDefault`, `Collaborative`, `StrictLedger`, `TemporalAnalytics`) in `axiom-core` resolving the final formal model design question (default conflict resolution policy and buffer pool tuning).
   - Wired into `EngineConfig::with_workload_profile` and applied on `AxiomEngine::open` unless overridden by hydrated `axiom:meta:*` assertions.
2. **M7.2 — AQL `GROUP BY`, `AVG` & Persistent `.axview` Checkpoints (`axiom-query`):**
   - `AggFunc::Avg`, `Token::Group`/`By`/`Avg`, `group_by: Vec<String>`, `IrProjection::Grouped`, and deterministic columnar `evaluate_grouped_aggregates`.
   - Binary `.axview` checkpoint codec (`AXVW` v1 + CRC32C) preserving `aql`, `var_order`, `last_closure`/`last_superseded` bitmaps, `active_by_pattern`, and Z-set `rows`, restoring `PatternTrie`s directly without rescanning the fabric. Atomic `save_checkpoint` / `load_checkpoint` over `Vfs`.
3. **M7.3 — Real Networked TCP Replication & `ShardedClusterClient` (`axiom-net` + `axiom-cluster`):**
   - Extend `AXNP` v1 with `GetMerkleDigest` (18), `MerkleDigestResp` (19), `FetchBucketAssertions` (20), and `BucketAssertionsResp` (21) sharing the exact 32-bucket 128-bit digest math across `axiom-net` and `axiom-cluster`.
   - Implement `sync_frame_over_tcp` (LCA ephemeral merge frame over live TCP sockets) and `ShardedClusterClient` (Jump Consistent Hash routing + fan-out queries).
4. **M7.4 — Interactive `axiom repl`, `axiom sync` & Expanded Crash Simulation:**
   - `axiom repl <dir>` (`.help`, `.frames`, `.profile`, `.compact`, `.quit`/`.exit`, plus arbitrary AQL queries).
   - `axiom sync <dir> <remote_addr> <frame>` running live TCP Merkle-DAG anti-entropy.
   - `deterministic_rga_and_blob_crash_recovery_stress` (50 seeds with RGA sequences, `.axblob` puts/gets, sync faults, crashes, and compaction).
5. **M7.5 — Flagship `v1.0.0` Release:**
   - 23-benchmark suite (`aql_group_by_avg`, `view_checkpoint_rt`, `tcp_merkle_sync`), `CHANGELOG.md`, `README.md`, annotated tag **`v1.0.0`**, push to GitHub, and full Notion sync.
