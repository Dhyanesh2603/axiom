# Changelog

All notable releases of **Axiom — Causal Hyper-Fabric Storage Engine** are documented in this file.
Every release maintains **zero external runtime dependencies** across all workspace crates (`proptest` is dev-only in `axiom-codec`) and `#![forbid(unsafe_code)]` in `axiom-concurrency`, `axiom-query`, `axiom-net`, and `axiom-cluster`.

---

## `v1.1.0` — Competitive Upgrades: Incremental Grouped Aggregates, HNSW, AQL `REACH`/`SIMILAR`, Studio v2 & CI (2026-12-20)

- **Workspace:** 12 crates, **31,217 `.rs` lines**, **117/117 unique tests passing**, zero `clippy -D warnings` issues, clean `cargo fmt --check`, cross-platform CI (`.github/workflows/ci.yml`: `ubuntu-latest` + `windows-latest`).
- **Gap #1 (vs. Feldera/DBSP) — `IncrementalAggView` (`axiom-query`):** Continuous Z-set grouped and ungrouped `COUNT`/`SUM`/`AVG`/`MIN`/`MAX` views with `BTreeMap` multisets preventing catastrophic float cancellation under retractions, `i128` mixed-int sums, and `index_epoch` rebuild/reopen reconciliation. Measured **30,430–36,703 ref/s (27.2–32.9 µs/delta)** — **24–34× faster** than full `aql_group_by_avg`.
- **Gap #2 (vs. CozoDB) — Pure-Rust Multi-Layer HNSW + AQL `SIMILAR` (`axiom-index`, `axiom-engine`, `axiom-query`):** Deterministic HNSW graph (`M=16`, `M_max0=32`, `ef_construction=96`, `ef_search=128`, Algorithm 4 diversity heuristic, pre-normalized unit vectors for sqrt-free cosine routing) with Frame-aware filtering and exact fallback, plus `SIMILAR [...] TOP k [IN "frame"] [KIND "k" ROLE "r"] [METRIC COSINE|EUCLIDEAN]`. Measured **10,527 q/s (95.0 µs/q, `MemVfs`)** and **`recall@10 = 1.000`** on 1,000 × 32-d vectors (`build=447.5 ms` after unit-norm optimization, down from `1,281.3 ms`).
- **Gap #3 (vs. Dolt/TerminusDB/TypeDB) — Recursive AQL `REACH` & Structured `DIFF` (`axiom-query`, `axiom-cli`, `axiom-net`):** Cycle-safe BFS `REACH(kind, parent_role, child_role, start [IN "frame"] [MAX depth])` (**14,680–15,983 q/s** on 200-node cyclic graph) and shared `describe_frame_diff` emitting assertion-level `added`/`retracted`/`superseded`/`removed` rows in CLI `query`, `repl`, TCP `AXNP`, and Studio.
- **Gap #4 (vs. DoltHub/TerminusDB UI) — Axiom Studio v2 (`axiom-cli`):** Added `GET /api/frames`, `POST /api/fork`, `POST /api/pin`, `POST /api/merge`, `POST /api/retract`, optional `frame` on `/api/append`, color-coded `DIFF` delta tables, presets for `REACH`/`SIMILAR`/`DIFF`, demo 4-d embeddings, and a pre-forked diverged `feature` branch. Verified via 14 loopback HTTP security + functional integration checks (all PR `#8` CSRF/Host/Origin/JSON/header defenses preserved).
- **Gap #5 (Hardening & Docs):** Added cumulative `MAX_ARCHETYPE_DECODED_BYTES` guards (`utf8` mode 0, `BYTES`, `VEC_F32`), `wal_epoch >= manifest.wal_epoch` open check, `MemVfs::fail_next_sync_dir()` post-rename rotation test, non-poisoning `next_hlc_after`, `read_only` guard in `persist_frame_policy`, stale `FramePolicy` retraction in `drop_frame`, `.github/workflows/ci.yml`, and [docs/11-competitive-comparison-and-benchmarks.md](docs/11-competitive-comparison-and-benchmarks.md).

---

## `v1.0.1` — Security/Correctness Hardening & Axiom Studio Web UI (2026-12-20)

- **Swarm Audit & 22 Verified Fixes (`75b7874`, closes `#1`–`#6`):**
  - **Round 1 (12 fixes):**
    - *Critical:* HLC rollover/saturation + `Assertion::validate_local` rejection of `(u64::MAX, u32::MAX)` before WAL commit (`axiom-core`, `#1`); EBR `pin()` stores slot epoch under lock and `try_reclaim()` reads `global_epoch` before scanning (`axiom-concurrency`, `#2`).
    - *High:* Checked preallocation (`ByteReader::checked_capacity`) across all codec, storage, and `.axview` checkpoint decoders (`axiom-codec`, `axiom-storage`, `axiom-query`, `#3`); `Transaction::project_document_with_lookup` preserving untouched base fields on partial supersession (`axiom-concurrency`, `#4`); monotonic `MultiAxisIndex::generation()` + `AssertionId` reconciliation in `IncrementalView::refresh` and checkpoint reload (`axiom-index`, `axiom-engine`, `axiom-query`, `#5`).
    - *Medium/Low (`#6`):* RAII `LeaderReset` drop guard in `GroupCommitter` (`axiom-concurrency`); per-connection `IncrementalView` isolation with `ConnViewsGuard` & `AtomicU64` `active_subscriptions` plus `reap_finished_workers` (`axiom-net`); manifest commit ordering before WAL reset & `checked_add` segment-ID overflow error (`axiom-storage`); collision-free `sync_fid` selection & error-path `drop_frame` cleanup (`axiom-cluster`); union of non-slot roles in lattice merge (`axiom-core`, `axiom-engine`); `intervals_conflict` filter in `cherry_pick` (`axiom-engine`).
  - **Round 2 (10 fixes):**
    - *Critical:* Corrupt sole `.axman` manifest returns `Err(StorageError::CorruptManifest)` and refuses fresh bootstrap when `.axseg`/`.axwal` data exists (`axiom-storage`).
    - *High:* Cross-frame `already_local` assertions folded into LCA cut in `sync_frames` and `sync_frame_over_tcp` to avoid `DuplicateAssertion` (`axiom-cluster`); iterative `EXPLAIN` parsing preventing stack overflow (`axiom-query`); resumable `read_wire_frame_with_poll` preserving partial TCP frame bytes across read timeouts (`axiom-net`).
    - *Medium/Low:* Ground (0-variable) pattern multiplicity tracking in `PatternTrie` & WCOJ (`axiom-query`); `i128` `SUM` accumulator avoiding negative `Int64` clamping with `UInt64` (`axiom-query`); reject non-projected `ORDER BY` variables (`axiom-query`); strictly read-only `axiom verify` & `axiom inspect` via `Wal::inspect_readonly`, WAL-tail rejection, and live `.axblob` verification (`axiom-storage`, `axiom-cli`); verify `resp.stream_id == stream_id` in `AxiomClient::call` (`axiom-net`); `BlockKey::is_full_segment` preventing `(seg, 0, 0)` cache collision (`axiom-cache`).
- **Regression Tests:** Added 10 new `audit_regression_tests.rs` integration suites across `axiom-cache`, `axiom-cli`, `axiom-cluster`, `axiom-codec`, `axiom-concurrency`, `axiom-core`, `axiom-engine`, `axiom-net`, `axiom-query`, and `axiom-storage`.
- **Axiom Studio Web UI (`axiom studio`):** Zero-dependency HTTP/1.1 + self-contained dark-mode explorer (`crates/axiom-cli/src/studio.rs`) supporting `--demo` seeding (sales + cyclic graph), live dual-strata/profile cards, interactive AQL workbench with presets (`GROUP BY`/`AVG`, `EXPLAIN`, 3-cycle, invalid AQL), fact append form, and one-click segment compaction. Verified end-to-end in a live browser across all 9 checks with zero console/page errors.

---

## `v1.0.0` — Flagship Production Release (2026-12-20)

- **Workspace:** 12 crates, **25,960 `.rs` LOC**, **77/77 tests passing**, zero `clippy -D warnings` issues, clean `cargo fmt --check`.
- **Workload Profiles (`axiom-core`, `axiom-engine`):** Added formal `WorkloadProfile` (`HybridDefault` fail-closed `Strict`, `Collaborative` `Coexist`, `StrictLedger` `Strict`, `TemporalAnalytics` `LastWriteWins`) wired into `EngineConfig::with_workload_profile` with profile-tuned S3-FIFO buffer pool budgets. (`dd7705b`)
- **AQL `GROUP BY`, `AVG` & Persistent `.axview` Checkpoints (`axiom-query`):** Added `GROUP BY`, `AVG(?x)`, mixed grouped projections with `ORDER BY`/`LIMIT`, and CRC32C-verified binary `AXVW` v1 checkpoints (`encode_checkpoint`, `decode_checkpoint`, atomic `save_checkpoint`/`load_checkpoint`) that restore `PatternTrie`s directly without rescanning the fabric. (`410ee1c`)
- **Live TCP Merkle-DAG Replication & Sharded Cluster Client (`axiom-net`, `axiom-cluster`):** Extended `AXNP` v1 with `GetMerkleDigest` (18), `MerkleDigestResp` (19), `FetchBucketAssertions` (20), and `BucketAssertionsResp` (21) sharing the exact 32-bucket 128-bit digest math across both crates; added `sync_frame_over_tcp` and Jump-Hash `ShardedClusterClient` with loopback integration tests. (`76eaa00`)
- **Interactive CLI & Expanded Crash Simulation (`axiom-cli`, `axiom-sim`):** Added `axiom repl <dir>` (`.help`, `.frames`, `.profile`, `.compact`, `.quit`, plus live AQL execution), `axiom sync <dir> <remote_addr> <frame>`, and 50-seed `deterministic_rga_and_blob_crash_recovery_stress`. (`72f7ce8`)
- **Release Tooling & Benchmarks:** Bumped workspace to `1.0.0`, expanded `axiom bench` to **23 benchmarks** (`aql_group_by_avg`, `view_checkpoint_rt`, `tcp_merkle_sync`), added piped `axiom repl` CLI verification, `CHANGELOG.md`, and updated `README.md`.
- **Highlights (`--release`):** `project_document` **1,001,603 ops/s** (1.0 µs, `OsVfs`), `project_hypergraph` **1,428,980 ops/s** (0.7 µs, `OsVfs`), `diff_view_refresh` **17,278–26,418 ref/s** (37.9–57.9 µs/delta), `aql_group_by_avg` **3,716–5,184 q/s**, `view_checkpoint_rt` **2,224–3,569 rt/s** (19,027 B), `tcp_merkle_sync` **178–179 rnd/s**, `sim 100×50` **0.19s** (0 Axiom violations).

---

## `v0.6.0` — RGA Sequences, `.axblob` CAS, Incremental `PatternTrie`s & Compaction (2026-12-19)

- **Workspace:** 12 crates, **24,319 `.rs` LOC**, **72/72 tests passing**. (`9646a99`)
- Added pure-Rust FIPS 180-4 SHA-256 (`axiom-codec/src/sha256.rs`), `Literal::BlobRef` (`TAG_BLOB_REF = 11`), chunked CRC32C `.axblob` CAS (`axiom-storage/src/blob.rs`), inline `<= 4 KiB` vs. external storage, and automatic orphaned-blob sweeping in `gc_compact`. (`6f5f0c8`)
- Added homoiconic causal RGA ordered sequences (`axiom-core/src/sequence.rs`) with tombstone anchoring, descending `(t_assert, aid)` sibling order, iterative DFS, `SlotKeySpec::UniquePerAssertion` for `kind_seq_elem()`, and dual-order CRDT merge convergence tests. (`9d56318`)
- Promoted mutable `PatternTrie` (`axiom-query/src/wcoj.rs`) with `insert_tuple`/`remove_tuple` bottom-up pruning for **14.3–15.5× faster** `diff_view_refresh`, plus atomic multi-segment `.axseg` v2 merge compaction (`compact_segments`) verified under `MemVfs` sync faults. (`3bf75a3`)
- Added `axiom blob put|get` and `axiom compact` CLI subcommands and 3 v6 benchmarks (20 total). (`9646a99`)

---

## `v0.5.0` — Vector ANN, `AXNP` Wire Protocol, Merkle-DAG Replication & Sharding (2026-12-19)

- **Workspace:** 12 crates, **20,573 `.rs` LOC**, **64/64 tests passing**. (`acaf471`)
- Added incremental `PatternTuples` caching in `IncrementalView` (**2.09× faster** vs v4) and Frame-aware 8-bit random-hyperplane LSH `VectorIndex` ANN axis (`AxiomEngine::project_nearest`). (`3a3d053`)
- Added 11th crate `axiom-net` (`#![forbid(unsafe_code)]`): `AXNP` v1 CRC32C binary wire protocol, non-blocking clean-shutdown TCP `AxiomServer` with `SubscribeView`/`PollViewDelta`, and `AxiomClient`. (`5e24539`)
- Added 12th crate `axiom-cluster` (`#![forbid(unsafe_code)]`): 32-bucket 128-bit `CausalMerkleDigest` anti-entropy via LCA `fork_at_cut` ephemeral merge frames, Jump Consistent Hash `ShardRouter`, and Jepsen-style `ClusterMesh` partition/heal tests. (`cbddbdb`)
- Added `axiom profile` and `axiom serve` CLI subcommands and 3 v5 benchmarks (17 total). (`acaf471`)

---

## `v0.4.0` — AQL Query Language, WCOJ Optimizer, Vectorized & Differential Engine (2026-12-19)

- **Workspace:** 10 crates, **18,528 `.rs` LOC**, **58/58 tests passing**. (`ed89806`)
- Added 10th crate `axiom-query` (`#![forbid(unsafe_code)]`): AQL lexer/parser/AST/IR (`05df902`), cost-based hypergraph optimizer + `EXPLAIN` + galloping Leapfrog WCOJ (`a817728`), 1,024-row columnar `ColumnBatch` + exact telescoping Z-set `IncrementalView` (`cc065bc`), and `axiom query` CLI (`ed89806`).

---

## `v0.3.0` — Causal Concurrency, Multi-Reality & Homoiconic Persistence (2026-12-19)

- **Workspace:** 9 crates, **15,182 `.rs` LOC**, **50/50 tests passing**. (`3455e4e`)
- Added compact 50–58B `WalRecordKind::FrameFork`, chronological replay, `fork_batch`, content-addressed merge `AssertionId`s, and homoiconic `axiom:meta:*` persistence (`082654c`).
- Added multi-layer bitmap `FrameStack`, `VisibilityScope`, `inspect_merge_conflicts`, atomic `rebase`, and `cherry_pick` (`3f25224`).
- Added 9th crate `axiom-concurrency` (`#![forbid(unsafe_code)]`): pure-Rust EBR, leader-follower `GroupCommitter`, and ephemeral-frame transactions (`a8ff325`).
- Enforced strict merge-ID parity in `axiom-sim` (`3455e4e`).

---

## `v0.2.0` — Dual-Strata, Buffer Pool, Emergent Archetypes & Frame Bitmaps (2026-12-19)

- **Workspace:** 8 crates, **11,404 `.rs` LOC**, **37/37 tests passing**. (`46926ca`)
- Added 8th crate `axiom-cache`: S3-FIFO byte-budgeted `BufferPool<V: Vfs>` and `ScratchArena` (`73c2d2d`).
- Added Emergent-Shape Archetype compactor and columnar `.axseg` v2 format with v1 backward compatibility (`4def360`).
- Added dense `SeqId(u32)` copy-on-write `CausalBitmap`, incremental `FrameCache`, O(1) forks (`e8ea785`), dual-strata stats, `FrameDrop` WAL, and Axiom 10 `gc_compact` (`46926ca`).

---

## `v0.1.0` — Immutable Causal Core, Storage Engine & Deterministic Simulator (2026-12-19)

- **Workspace:** 7 crates, **9,006 `.rs` LOC**, **30/30 tests passing**. (`80f972f`)
- Built `axiom-core` (`9550bd2`), `axiom-codec` (`a1bc869`), `axiom-storage` (`81708ae`), `axiom-index` (`a4c9625`), `axiom-engine` (`0e242de`), `axiom-sim` with 1,000-seed crash fuzzing & lattice idempotence fix (`328e72e`), and `axiom-cli` (`80f972f`).
