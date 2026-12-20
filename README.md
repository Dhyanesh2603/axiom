# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, ordered sequences, content-addressed blobs, continuous differential views, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **`v1.1.0` Ready (PR #9 stacked on #8)** — 12 crates, HNSW ANN + `SIMILAR`, `IncrementalAggView`, `REACH`, structured `DIFF`, Studio v2, CI |
| **Codebase Size** | **31,217 `.rs` lines** across 12 crates (+22,211 lines over `v0.1.0`) |
| **Safety** | `#![forbid(unsafe_code)]` in `axiom-concurrency`, `axiom-query`, `axiom-net`, and `axiom-cluster` |
| **License** | [MIT](LICENSE) · [Changelog](CHANGELOG.md) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, vectors, or blobs). Real-world software simultaneously manages **objects, relationships, ordered lists, history, versions, metadata, events, hierarchies, references, embeddings, large binaries, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, Policies, Schemas, Sequences, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy (configured via formal `WorkloadProfile`s: `HybridDefault`, `Collaborative`, `StrictLedger`, `TemporalAnalytics`).

Tables, documents, graphs, hierarchies, event logs, RGA ordered sequences, content-addressed blobs, schemas, policies, transactions, semantic vectors, grouped analytics, checkpointed differential views, and distributed TCP replicas all emerge over this single substrate.

---

## Quickstart & CLI

```powershell
# Run all 77 unit, integration, proptest (10k), SHA-256 NIST, .axblob CAS, RGA sequence,
# compaction, archetype, bitmap, GC, meta, multi-reality, concurrency/EBR, AQL/GROUP BY/AVG/
# .axview checkpoints/WCOJ/PatternTrie, VectorIndex, AXNP TCP, live TCP Merkle sync,
# ShardedClusterClient, Jepsen partition, 50-seed RGA/blob crash & 1,000-seed crash sim tests
cargo test --workspace

# Run the complete 26-benchmark suite (v1.1.0)
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Developer CLI commands
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>
cargo run --release -p axiom-cli -- profile <store-dir>
cargo run --release -p axiom-cli -- compact <store-dir>
cargo run --release -p axiom-cli -- blob put <store-dir> <file>
cargo run --release -p axiom-cli -- blob get <store-dir> <sha256_hex> <out_file>
cargo run --release -p axiom-cli -- query <store-dir> 'FIND ?d, COUNT(?s), AVG(?a) IN "main" WHERE (kind: "sale", subject: ?s, dept: ?d, amount: ?a) GROUP BY ?d ORDER BY ?d ASC'
cargo run --release -p axiom-cli -- repl <store-dir>
cargo run --release -p axiom-cli -- serve <store-dir> --addr 127.0.0.1:7420
cargo run --release -p axiom-cli -- studio <store-dir> --addr 127.0.0.1:7421 --demo
cargo run --release -p axiom-cli -- sync <store-dir> 127.0.0.1:7420 main

# Run deterministic crash, sync-fault, torn-tail & content-addressed merge-ID simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## `v1.1.0` Highlights & Competitive Comparison

See [docs/11-competitive-comparison-and-benchmarks.md](docs/11-competitive-comparison-and-benchmarks.md) for the full honest comparison matrix against **XTDB v2**, **CozoDB**, **Dolt**, **TerminusDB**, **TypeDB 3**, **Datomic**, and **Feldera (DBSP)**, plus all **26 measured `--release` benchmarks**:

- **`diff_agg_refresh` (Z-set `GROUP BY` + `COUNT`/`SUM`/`AVG`/`MIN`/`MAX`):** **30,430 ref/s (`32.9 µs/delta`, `MemVfs`)** / **36,703 ref/s (`27.2 µs/delta`, `OsVfs`)** — **24–34× faster** than full `aql_group_by_avg`.
- **`hnsw_vector_ann_10` (1,000 × 32-d pure-Rust HNSW):** **10,527 q/s (`95.0 µs/q`, `MemVfs`)**, `build=447.5 ms`, **`recall@10 = 1.000`**.
- **`aql_reach_bfs` (200-node cyclic graph, `MAX 50`):** **14,680 q/s (`68.1 µs/q`, `MemVfs`)** / **15,983 q/s (`62.6 µs/q`, `OsVfs`)**.
- **`axiom sim --seeds 100 --steps 50`:** 5,000 ops in **0.62s** (`sync_faults=223`, `crashes_recovered=223`, `torn_tails_recovered=17`, `oracle_checks=481`, **0 Axiom violations**).

---

## `v1.0.0` Release Benchmarks (`--release`, 23 Benchmarks)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### Core Storage, Indexing & Branching (`v0.1.0` vs. `v1.0.0`)

| Operation | `MemVfs` v1 (`v0.1.0`) | `MemVfs` v1.0 (`v1.0.0`) | `OsVfs` v1 (`v0.1.0`) | `OsVfs` v1.0 (`v1.0.0`) |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 21,744 ops/s (46.0 µs) | **87,685 ops/s (11.4 µs)** | 61 ops/s (16.5 ms) | **63 ops/s (16.0 ms)** |
| **`append_batch` (100)** | 60,655 ops/s (16.5 µs) | **96,822 ops/s (10.3 µs)** | 5,662 ops/s (176.6 µs) | **5,554 ops/s (180.0 µs)** |
| **`seal_segment`** | 112.6 B/a (3.86 ms) | **51.0 B/a (6.15 ms)** | 110.3 B/a (65.77 ms) | **49.5 B/a (30.13 ms, 2.18×)** |
| **`reopen + rebuild`** | 180,240 a/s (13.87 ms) | **253,745 a/s (9.85 ms)** | 116,492 a/s (8.58 ms) | **307,390 a/s (3.25 ms, 2.64×)** |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms) | **13,267 ops/s (75.4 µs, 120×)** | 62 ops/s (16.06 ms) | **61 ops/s (16.3 ms)** |
| **`project_document` (500)** | 2,433 ops/s (411.0 µs) | **380,691 ops/s (2.6 µs, 156×)** | 7,252 ops/s (137.9 µs) | **1,001,603 ops/s (1.0 µs, 138×)** |
| **`project_hypergraph` (500)** | 2,219 ops/s (450.6 µs) | **227,314 ops/s (4.4 µs, 102×)** | 6,634 ops/s (150.7 µs) | **1,428,980 ops/s (0.7 µs, 215×)** |
| **`diff` (1 delta)** | 1,047.6 µs | **9.9 µs (106×)** | 438.1 µs | **17.5 µs (25×)** |

### Multi-Reality, Concurrency, Query, Vector, Wire, Cluster, Sequences, Blobs & Checkpoints (`--release`)

| Benchmark | `bench --mode mem` | `bench --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`overlay_stack` (3L, 500 probes)** | **82,732 ops/s (12.1 µs)** | **216,188 ops/s (4.6 µs)** | Bitmap `FrameStack` (`Main ⊕ Tenant ⊕ Fork`) |
| **`tx_commit` (200 txs, 1T `MemVfs`)** | **77,912 tx/s (12.8 µs)** | **111,328 tx/s (9.0 µs)** | Ephemeral-frame tx staging + WAL commit |
| **`concurrent_tx` (4T × 50 = 200 txs)** | **40,529 tx/s** (`waves=166, max=3`) | **55,752 tx/s** (`waves=171, max=3`) | Leader-follower group-commit coalescing |
| **`wcoj_triangle` (100 runs, 200 edges)** | **2,172 q/s (460.4 µs/q)** | **3,213 q/s (311.2 µs/q)** | Full AQL parse + optimize + Leapfrog WCOJ |
| **`vec_aggregate` (100 runs, 300 rows)** | **6,856 q/s (145.9 µs/q)** | **10,203 q/s (98.0 µs/q)** | Filtered columnar `COUNT` + `SUM` |
| **`diff_view_refresh` (100 1-edge deltas)** | **17,278 ref/s (57.9 µs/delta)** | **26,418 ref/s (37.9 µs/delta)** | Mutable incremental `PatternTrie` Z-set views |
| **`vector_ann_top10` (500 32-d vectors)** | **20,683 q/s (48.4 µs/q)** | **33,563 q/s (29.8 µs/q)** | Frame-aware LSH cosine top-10 search |
| **`tcp_wire_aql` (100 TCP roundtrips)** | **5,037 rtt/s (198.5 µs/rtt)** | **8,478 rtt/s (118.0 µs/rtt)** | Loopback `AXNP` v1 CRC32C + AQL |
| **`merkle_replica_sync` (50 1-delta rounds)** | **15,065 rnd/s (66.4 µs/rnd)** | **28,928 rnd/s (34.6 µs/rnd)** | 32-bucket Merkle anti-entropy + LCA merge |
| **`sequence_rga_edit` (200 ops + project)** | **81,133 ops/s (12.3 µs/op)** | **111,813 ops/s (8.9 µs/op)** | Causal RGA CRDT with tombstone anchoring |
| **`blob_cas_put_get` (20 × 128 KiB)** | **496 ops/s (2,017.3 µs/op)** | **720 ops/s (1,389.7 µs/op)** | Pure-Rust SHA-256 + CRC32C `.axblob` CAS |
| **`segment_compact` (4→1 segs, 200 a)** | **0.61 ms** (`15,896 → 15,119 B`) | **0.34 ms** (`15,896 → 15,119 B`) | Unified `.axseg` v2 + deduplicated symbols |
| **`aql_group_by_avg` (100 runs, 120 rows)** | **3,716 q/s (269.1 µs/q)** | **5,184 q/s (192.9 µs/q)** | `GROUP BY` + `COUNT` + `AVG` + `ORDER BY` |
| **`view_checkpoint_rt` (20 rts, 120 rows)** | **2,224 rt/s (449.7 µs/rt)** | **3,569 rt/s (280.2 µs/rt)** | `AXVW` v1 binary checkpoint + CRC32C (`19,027 B`) |
| **`tcp_merkle_sync` (20 live TCP rounds)** | **179 rnd/s (5,602.2 µs/rnd)** | **178 rnd/s (5,625.8 µs/rnd)** | Full TCP connect + Merkle diff + LCA merge |

> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.19s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **exact content-addressed merge ID parity**, **0 Axiom violations**).

---

## `v1.0.0` Cargo Workspace (12 Crates — 25,960 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v1.0.1, edition 2024, clippy::all)
├── CHANGELOG.md                # Full release history (v0.1.0 → v1.0.1)
├── docs/                       # Formal specifications, roadmap & design plans (01–10)
└── crates/
    ├── axiom-core/        (3,507 LOC)  # Formal model, WorkloadProfile, RGA sequences, FrameStack, VisibilityScope, meta
    ├── axiom-codec/       (2,862 LOC)  # Canonical binary codec, SHA-256, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/     (2,501 LOC)  # Vfs, .axwal, .axseg v1/v2, .axman, .axblob CAS, compact_segments
    ├── axiom-cache/       (  521 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/       (1,231 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW Bitmap, VectorIndex ANN
    ├── axiom-engine/      (5,609 LOC)  # Durable AxiomEngine<V: Vfs>, profiles, blobs, RGA, rebase, GC, compact, ANN
    ├── axiom-concurrency/ (  915 LOC)  # #![forbid(unsafe_code)] EBR, group commit, ephemeral txs
    ├── axiom-query/       (4,264 LOC)  # #![forbid(unsafe_code)] AQL, GROUP BY/AVG, WCOJ, PatternTrie, .axview checkpoints
    ├── axiom-net/         (  999 LOC)  # #![forbid(unsafe_code)] AXNP v1 CRC32C wire protocol, TCP server/client, Merkle ops
    ├── axiom-cluster/     (  929 LOC)  # #![forbid(unsafe_code)] TCP Merkle-DAG sync, ShardedClusterClient, Jepsen mesh
    ├── axiom-sim/         (  771 LOC)  # Deterministic Xoshiro256++ crash, RGA/blob, oracle & merge-ID parity simulator
    └── axiom-cli/         (1,851 LOC)  # inspect, verify, profile, compact, blob, query, repl, serve, sync, bench, sim
```

---

## Release History (`v0.1.0` → `v1.0.0`)

| Release | Focus | Size & Tests |
| :--- | :--- | :--- |
| **`v0.1.0`** | Immutable Causal Core, Disk Format, Segments, Basic Indexes, Sim | 7 crates · 9,006 `.rs` LOC · 30 tests |
| **`v0.2.0`** | S3-FIFO Buffer Pool, Emergent Archetypes, `.axseg` v2, Frame Bitmaps, GC | 8 crates · 11,404 `.rs` LOC · 37 tests |
| **`v0.3.0`** | WAL-Light Forks, Multi-Reality, EBR, Group Commit, Homoiconic Meta | 9 crates · 15,182 `.rs` LOC · 50 tests |
| **`v0.4.0`** | AQL Query Language, Cost-Based WCOJ, Vectorized & Differential Engine | 10 crates · 18,528 `.rs` LOC · 58 tests |
| **`v0.5.0`** | Vector ANN, `AXNP` v1 Wire Protocol, Merkle-DAG Sync, Jump-Hash Sharding | 12 crates · 20,573 `.rs` LOC · 64 tests |
| **`v0.6.0`** | SHA-256 `.axblob` CAS, RGA Ordered Sequences, Mutable `PatternTrie`, Compaction | 12 crates · 24,319 `.rs` LOC · 72 tests |
| **`v1.0.0`** | `WorkloadProfile`, AQL `GROUP BY`/`AVG`, `.axview`, Live TCP Cluster, `repl`/`sync` | 12 crates · 25,960 `.rs` LOC · 77 tests |

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)
- [05 — v2 Architecture & Implementation Plan](docs/05-v2-architecture-and-plan.md)
- [06 — v3 Architecture & Implementation Plan](docs/06-v3-architecture-and-plan.md)
- [07 — v4 Architecture & Implementation Plan](docs/07-v4-architecture-and-plan.md)
- [08 — v5 Architecture & Implementation Plan](docs/08-v5-architecture-and-plan.md)
- [09 — v6 Architecture & Implementation Plan](docs/09-v6-architecture-and-plan.md)
- [10 — v1.0.0 Production Architecture](docs/10-v1-0-production-architecture.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
