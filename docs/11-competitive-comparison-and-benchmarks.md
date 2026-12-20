# 11 — Competitive Comparison & `v1.1.0` Benchmarks

This document benchmarks **Axiom `v1.1.0`** against the closest real-world systems online, identifies where Axiom leads or differentiates, honestly documents where mature incumbents still lead, and records the measured `--release` benchmark suite that verifies every `v1.1.0` upgrade.

---

## 1. Competitive Landscape Matrix

Sources verified online:
- **XTDB v2** — <https://xtdb.com>
- **CozoDB** — <https://cozodb.org>
- **Dolt** — <https://www.doltdb.com>
- **TerminusDB** — <https://terminusdb.com>
- **TypeDB 3** — <https://typedb.com>
- **Datomic** — <https://www.datomic.com>
- **Feldera (DBSP)** — <https://www.feldera.com>

| Capability | **Axiom `v1.1.0`** | **XTDB v2** | **CozoDB** | **Dolt** | **TerminusDB** | **TypeDB 3** | **Datomic** | **Feldera (DBSP)** |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **Native n-ary hypergraph facts** | Yes (`Assertion`) | No (rows) | No (relations) | No (SQL tables) | Partial (triples/docs) | **Yes (PERA)** | No (EAVT datoms) | No (SQL streams) |
| **Bitemporal (valid + assertion time)** | **Yes (HLC + interval)** | **Yes (SQL:2011)** | Single-axis `Validity` | As-of commit only | Commit-time only | No | Tx-time only | No |
| **O(1) branching & 3-way merge** | **Yes (CoW bitmaps + lattice)** | No | No | **Yes (Prolly Trees)** | **Yes (delta DAG)** | No | Speculative `d/with` only | No |
| **Structured assertion/row-level `DIFF`** | **Yes (`DIFF` + Studio)** | No | No | **Yes (`dolt_diff`)** | **Yes (JSON diff)** | No | Tx delta log | No |
| **Incremental Z-set `GROUP BY` IVM** | **Yes (`IncrementalAggView`)** | No | No | No | No | No | No | **Yes (full SQL DBSP)** |
| **Embedded pure-Rust HNSW vector ANN** | **Yes (zero-dep, Frame-filtered)** | No | **Yes (HNSW)** | No | No | No | No | No |
| **Cycle-safe recursive graph reachability** | **Yes (`REACH` BFS)** | Recursive CTE | **Yes (Datalog)** | Recursive CTE | WOQL path | **Yes (TypeQL)** | Datalog rules | Recursive SQL |
| **Causal lineage & impact (`causes` != `supersedes`)** | **Yes (native)** | No | No | Commit DAG only | Commit DAG only | No | Tx provenance | No |
| **Ordered CRDT sequences (RGA)** | **Yes (native)** | No | No | No | No | No | No | No |
| **Content-addressed chunked blob CAS** | **Yes (SHA-256 `.axblob`)** | No | No | No | No | No | No | No |
| **Runtime external dependencies** | **0** | JVM + S3/Kafka | RocksDB/C++ | Go runtime | Rust + Prolog | Rust | JVM + external store | Rust + Kafka/SQL |
| **Built-in Web Workbench** | **Yes (`axiom studio`)** | SQL consoles | Desktop/Web | **DoltHub** | **Dashboard** | TypeDB Studio | Console | Pipeline UI |
| **SQL / Postgres Wire Maturity** | No (AQL only) | **Yes (pgwire)** | Datalog | **Yes (MySQL)** | WOQL/GraphQL | TypeQL | Datalog | **Yes (SQL)** |
| **Distributed Consensus / Elastic S3 Scale** | Merkle TCP + Jump Hash | **Yes (S3)** | Single-node | Cluster replication | Hub sync | Cloud | HA transactor | **Distributed** |

---

## 2. Gaps Closed in `v1.1.0`

1. **vs. Feldera / DBSP — `IncrementalAggView` (`axiom-query/src/differential.rs`):**
   - Continuous Z-set grouped and ungrouped aggregates (`COUNT`, `SUM`, `AVG`, `MIN`, `MAX`) powered by `CausalBitmap::difference_iter` and incremental `PatternTrie` telescoping joins.
   - Tracks `i128` integer sums, `u64` presence counts, and `BTreeMap` multisets for `MIN`/`MAX` and `Float64` values, preventing catastrophic float cancellation under retractions (verified via `1e16 + 1.0 + 2.5 - 1e16 == 3.5`).
   - Reconciles safely across GC/compaction/schema rebuilds via `index_epoch: Option<(u64, u64)>`.
2. **vs. CozoDB — Pure-Rust Multi-Layer HNSW + AQL `SIMILAR` (`axiom-index/src/vector.rs`, `axiom-query`):**
   - Replaced 8-bit random-hyperplane LSH with a deterministic multi-layer HNSW graph (`M = 16`, `M_max0 = 32`, `ef_construction = 96`, `ef_search = 128`, Algorithm 4 diversity pruning, pre-normalized unit vectors for sqrt-free cosine routing, `#![forbid(unsafe_code)]`-safe outside `axiom-index` and zero `unsafe` in `vector.rs`).
   - Walks invisible (superseded / other-branch) nodes for reachability while admitting only Frame-visible assertions, with an exact-scan fallback under heavy filtering.
   - Integrated directly into AQL: `SIMILAR [0.9, 0.2, 0.0, 0.0] TOP 4 [IN "frame"] [KIND "k" ROLE "r"] [METRIC COSINE|EUCLIDEAN]`.
3. **vs. Dolt / TerminusDB / TypeDB — Recursive `REACH` & Structured `DIFF` (`axiom-query`, `axiom-cli`, `axiom-net`):**
   - Cycle-safe BFS `REACH(kind, parent_role, child_role, start_atom [IN "frame"] [MAX depth])` returning shortest `(node, depth)` rows sorted deterministically.
   - Shared `describe_frame_diff` expanding `FrameDiff` into assertion-level `added` / `retracted` / `superseded` / `removed` rows across CLI `query`, `repl`, TCP `AXNP`, and Axiom Studio.
4. **vs. DoltHub / TerminusDB Dashboard — Axiom Studio v2 (`crates/axiom-cli/src/studio.rs`):**
   - Added `GET /api/frames`, `POST /api/fork`, `POST /api/pin`, `POST /api/merge`, `POST /api/retract`, optional target `frame` on `POST /api/append`, color-coded `DIFF` delta tables, demo 4-d embeddings, and a pre-forked diverged `feature` branch.
   - Retained strict loopback `Host`/`Origin` `403`, `Content-Type: application/json` `415`, RFC 8259 JSON parsing, bounded connection/header/body limits, `nosniff`/`DENY` headers, and `textContent`-only DOM rendering.
5. **Hardening & CI (Gap #5):**
   - Cumulative `MAX_ARCHETYPE_DECODED_BYTES` enforcement in `decode_utf8_column` mode `0`, `TAG_BYTES`, and `TAG_VEC_F32` (`axiom-codec`).
   - `wal_epoch >= manifest.wal_epoch` regression guard on both read-write and read-only store opens (`axiom-storage`).
   - Dedicated `MemVfs::fail_next_sync_dir()` fault hook verifying `Wal::reset_after_checkpoint` advances `wal_epoch`/`next_lsn` after `rename` even if `sync_dir` fails (`axiom-storage`).
   - Non-poisoning `next_hlc_after` returning `Err(AxiomError::ClockOverflow)` before mutating `self.clock`, `read_only` check before writing `FramePolicy` meta-assertions in `persist_frame_policy`, and stale `FramePolicy` retraction on `drop_frame` (`axiom-engine`).
   - Cross-platform GitHub Actions CI (`.github/workflows/ci.yml`: `ubuntu-latest` + `windows-latest` running `fmt --check`, `clippy -D warnings`, `test --workspace`, and `build --release -p axiom-cli`).

---

## 3. Where Incumbents Still Lead (Honest Limitations)

- **SQL / Wire Compatibility:** XTDB v2 (`pgwire`) and Dolt (`MySQL` wire) plug directly into existing BI tools, ORMs, and SQL drivers. Axiom currently exposes only AQL and its binary `AXNP` v1 protocol.
- **Scale & Consensus:** XTDB v2 decouples compute over S3 object storage; Feldera scales continuously across distributed workers over Kafka; Datomic offers mature HA transactors. Axiom provides embedded durability and 32-bucket Merkle-DAG TCP replication + Jump-Hash routing, not Raft/Paxos quorum failover or multi-TB tiered object storage yet.
- **Vector Scale:** Axiom's pure-Rust HNSW achieves `recall@10 = 1.000` at 1,000 × 32-d vectors in `95 µs`, but lacks SIMD intrinsics, scalar/product quantization (SQ8/PQ), and memory-mapped disk-backed HNSW graphs needed for 10M+ high-dimensional embeddings.
- **Incremental Query Coverage:** Feldera compiles arbitrary SQL pipelines (outer joins, window functions, `DISTINCT`, nested subqueries) to DBSP circuits. `IncrementalView` and `IncrementalAggView` target single named frames without `ORDER BY`/`LIMIT`.
- **Ecosystem Maturity:** All seven incumbents have years of production deployments, SDKs in many languages, and dedicated operations tooling. Axiom `v1.1.0` is an original zero-dependency Rust engine (31,217 `.rs` lines across 12 crates) verified by unit/integration tests and deterministic crash simulation.

---

## 4. Measured `v1.1.0` Release Benchmarks (26 Benchmarks)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`, `--release`):

| Benchmark | `bench --count 2000 --mode mem` | `bench --count 500 --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`diff_agg_refresh`** *(new)* | **30,430 ref/s (32.9 µs/delta)** | **36,703 ref/s (27.2 µs/delta)** | Z-set `GROUP BY` + `COUNT/SUM/AVG/MIN/MAX` (**24–34× faster** than full `aql_group_by_avg`) |
| **`hnsw_vector_ann_10`** *(new)* | **10,527 q/s (95.0 µs/q)** | **5,310 q/s (188.3 µs/q)** | 1,000 × 32-d HNSW, `build=447.5 ms` / `429.1 ms`, **`recall@10 = 1.000`** |
| **`aql_reach_bfs`** *(new)* | **14,680 q/s (68.1 µs/q)** | **15,983 q/s (62.6 µs/q)** | 200-node cyclic graph, `MAX 50` |
| **`append` (single)** | 38,880 ops/s (25.7 µs) | 96 ops/s (10.5 ms) | Durable WAL fsync per op on `OsVfs` |
| **`append_batch` (100)** | 38,272 ops/s (26.1 µs) | 6,050 ops/s (165.3 µs) | Amortized WAL fsync per 100 assertions |
| **`seal_segment`** | 11.00 ms (51.0 B/a) | 37.88 ms (49.5 B/a) | Columnar `.axseg` v2 Archetype encoding |
| **`reopen + rebuild`** | 125,079 a/s (19.99 ms) | 74,943 a/s (13.34 ms) | Cold open + full multi-axis + HNSW rebuild |
| **`fork` (1,000 forks)** | 6,031 ops/s (165.8 µs) | 102 ops/s (9.8 ms) | Compact WAL-light branch metadata |
| **`project_document`** | 180,167 ops/s (5.6 µs) | 261,698 ops/s (3.8 µs) | Indexed O(1) identity projection |
| **`project_hypergraph`** | 86,866 ops/s (11.5 µs) | 483,232 ops/s (2.1 µs) | Indexed incidence + bitmap visibility |
| **`diff` (1 delta)** | 40.40 µs | 53.30 µs | Copy-on-write bitmap delta |
| **`overlay_stack` (3L)** | 33,146 ops/s (30.2 µs) | 85,004 ops/s (11.8 µs) | `Main ⊕ Tenant ⊕ Fork` projection |
| **`tx_commit` (1T Mem)** | 24,827 tx/s (40.3 µs) | 35,974 tx/s (27.8 µs) | Ephemeral-frame tx staging + commit |
| **`concurrent_tx` (4T)** | 24,177 tx/s (`max=2`) | 19,699 tx/s (`max=3`) | Leader-follower group commit |
| **`wcoj_triangle`** | 880 q/s (1,136.0 µs) | 635 q/s (1,574.2 µs) | Parse + optimize + Leapfrog WCOJ |
| **`vec_aggregate`** | 2,868 q/s (348.6 µs) | 1,899 q/s (526.7 µs) | Vectorized `ColumnBatch` aggregate |
| **`diff_view_refresh`** | 7,567 ref/s (132.2 µs) | 6,304 ref/s (158.6 µs) | Incremental `PatternTrie` Z-set view |
| **`vector_ann_top10`** | 13,524 q/s (73.9 µs) | 13,035 q/s (76.7 µs) | Frame-aware HNSW cosine top-10 (500 × 32-d) |
| **`tcp_wire_aql`** | 3,681 rtt/s (271.7 µs) | 4,075 rtt/s (245.4 µs) | Loopback `AXNP` v1 CRC32C + AQL |
| **`merkle_replica_sync`** | 5,744 rnd/s (174.1 µs) | 9,051 rnd/s (110.5 µs) | 32-bucket Merkle anti-entropy + LCA |
| **`sequence_rga_edit`** | 19,748 ops/s (50.6 µs) | 38,201 ops/s (26.2 µs) | Causal RGA CRDT sequence edit |
| **`blob_cas_put_get`** | 162 ops/s (6,160.8 µs) | 214 ops/s (4,678.2 µs) | 20 × 128 KiB SHA-256 `.axblob` CAS |
| **`segment_compact`** | 1.25 ms (`15,896 → 15,119 B`) | 1.40 ms (`15,896 → 15,119 B`) | 4 → 1 `.axseg` v2 segment merge |
| **`aql_group_by_avg`** | 902 q/s (1,108.2 µs) | 1,535 q/s (651.3 µs) | Full `GROUP BY` + `COUNT` + `AVG` |
| **`view_checkpoint_rt`** | 865 rt/s (1,156.3 µs) | 996 rt/s (1,004.1 µs) | `AXVW` v1 binary checkpoint (`19,027 B`) |
| **`tcp_merkle_sync`** | 178 rnd/s (5,624.1 µs) | 171 rnd/s (5,834.8 µs) | Full TCP connect + Merkle diff + LCA |

> **Deterministic Crash Simulation (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.62s** (`appends=1548`, `updates=338`, `retracts=103`, `edges=636`, `events=519`, `forks=336`, `pins=260`, `merges_ok=453`, `merges_rejected=40`, `seals=286`, `sync_faults=223`, `crashes_recovered=223`, `torn_tails_recovered=17`, `oracle_checks=481`, **0 Axiom violations**).
