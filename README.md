# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v1 → v5 Complete (`v0.5.0`)** — All 12 crates shipped, 64/64 tests + 1,000-seed crash sim + Jepsen partition tests passing |
| **v5 Size** | **20,573 `.rs` lines** across 12 crates (+2,045 lines over `v0.4.0`, +11,567 over `v0.1.0`) |
| **Full Target Horizon** | Flagship architecture complete in v0.5.0; long-term expansion to ~100k–140k Core LOC |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, or vectors). Real-world software simultaneously manages **objects, relationships, history, versions, metadata, events, hierarchies, references, embeddings, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, Policies, Schemas, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, schemas, policies, transactions, semantic vectors, differential views, and distributed replicas all emerge over this single substrate.

---

## Quickstart & CLI

```powershell
# Run all 64 unit, integration, proptest (10k), archetype, bitmap, GC, meta,
# multi-reality, concurrency/EBR, AQL/WCOJ/differential, VectorIndex, AXNP TCP,
# Merkle-DAG Jepsen partition & 1,000-seed crash simulation tests
cargo test --workspace

# Run full v1–v5 release benchmarks
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Execute native AQL, inspect, verify, profile, or serve an on-disk store
cargo run --release -p axiom-cli -- query <store-dir> 'FIND COUNT(?s) IN "main" WHERE (kind: "attr:title", subject: ?s, value: ?v)'
cargo run --release -p axiom-cli -- profile <store-dir>
cargo run --release -p axiom-cli -- serve <store-dir> --addr 127.0.0.1:7420
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>

# Run deterministic crash, sync-fault, torn-tail & content-addressed merge-ID simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## v1 → v5 Release Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### Core Storage, Indexing & Branching (`v0.1.0` vs. `v0.5.0`)

| Operation | `MemVfs` v1 (`v0.1.0`) | `MemVfs` v5 (`v0.5.0`) | `OsVfs` v1 (`v0.1.0`) | `OsVfs` v5 (`v0.5.0`) |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 21,744 ops/s (46.0 µs) | **71,887 ops/s (13.9 µs)** | 61 ops/s (16.5 ms) | **71 ops/s (14.1 ms)** |
| **`append_batch` (100)** | 60,655 ops/s (16.5 µs) | **94,958 ops/s (10.5 µs)** | 5,662 ops/s (176.6 µs) | **7,255 ops/s (137.8 µs)** |
| **`seal_segment`** | 112.6 B/a (3.86 ms) | **51.0 B/a (4.99 ms)** | 110.3 B/a (65.77 ms) | **49.5 B/a (29.57 ms, 2.22×)** |
| **`reopen + rebuild`** | 180,240 a/s (13.87 ms) | **276,341 a/s (9.05 ms)** | 116,492 a/s (8.58 ms) | **135,569 a/s (7.38 ms)** |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms) | **12,936 ops/s (77.3 µs, 116×)** | 62 ops/s (16.06 ms) | **71 ops/s (14.1 ms)** |
| **`project_document` (500)** | 2,433 ops/s (411.0 µs) | **485,390 ops/s (2.1 µs, 200×)** | 7,252 ops/s (137.9 µs) | **720,565 ops/s (1.4 µs, 99×)** |
| **`project_hypergraph` (500)** | 2,219 ops/s (450.6 µs) | **291,341 ops/s (3.4 µs, 131×)** | 6,634 ops/s (150.7 µs) | **712,962 ops/s (1.4 µs, 107×)** |
| **`diff` (1 delta)** | 1,047.6 µs | **11.3 µs (93×)** | 438.1 µs | **20.6 µs (21×)** |

### v3, v4 & v5 Multi-Reality, Concurrency, Query, Vector, Wire & Replication (`--release`)

| Benchmark | `bench --mode mem` | `bench --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`overlay_stack` (3L, 500 probes)** | **99,719 ops/s (10.0 µs)** | **147,855 ops/s (6.8 µs)** | Bitmap `FrameStack` (`Main ⊕ Tenant ⊕ Fork`) |
| **`tx_commit` (200 txs, 1T `MemVfs`)** | **105,826 tx/s (9.4 µs)** | **64,937 tx/s (15.4 µs)** | Ephemeral-frame tx staging + WAL commit |
| **`concurrent_tx` (4T × 50 = 200 txs)** | **42,204 tx/s** (`waves=184, max=2`) | **39,967 tx/s** (`waves=166, max=3`) | Leader-follower group-commit coalescing |
| **`wcoj_triangle` (100 runs, 200 edges)** | **2,081 q/s (480.7 µs/q)** | **2,062 q/s (485.0 µs/q)** | Full AQL parse + optimize + Leapfrog WCOJ |
| **`vec_aggregate` (100 runs, 300 rows)** | **5,310 q/s (188.3 µs/q)** | **5,856 q/s (170.8 µs/q)** | Filtered columnar `COUNT` + `SUM` |
| **`diff_view_refresh` (100 1-edge deltas)** | **1,454 ref/s (687.9 µs/delta)** | **1,420 ref/s (704.1 µs/delta)** | **2.09× faster** via cached `PatternTuples` |
| **`vector_ann_top10` (500 32-d vectors)** | **13,912 q/s (71.9 µs/q)** | **13,493 q/s (74.1 µs/q)** | Frame-aware LSH cosine top-10 search |
| **`tcp_wire_aql` (100 TCP roundtrips)** | **6,560 rtt/s (152.4 µs/rtt)** | **5,674 rtt/s (176.2 µs/rtt)** | Loopback `AXNP` v1 CRC32C + AQL |
| **`merkle_replica_sync` (50 1-delta rounds)** | **15,682 rnd/s (63.8 µs/rnd)** | **18,695 rnd/s (53.5 µs/rnd)** | 32-bucket Merkle anti-entropy + LCA merge |

> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.26s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **exact content-addressed merge ID parity**, **0 Axiom violations**).

---

## v5 Cargo Workspace (12 Crates — 20,573 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v0.5.0, edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans (01–08)
└── crates/
    ├── axiom-core/        (3,041 LOC)  # Formal model, FrameStack, VisibilityScope, homoiconic meta, merge IDs
    ├── axiom-codec/       (2,350 LOC)  # Canonical binary codec, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/     (1,959 LOC)  # Vfs, .axwal (FrameDrop & 50B FrameFork), .axseg v1/v2, .axman
    ├── axiom-cache/       (  469 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/       (1,084 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW Bitmap, VectorIndex ANN
    ├── axiom-engine/      (4,574 LOC)  # Durable AxiomEngine<V: Vfs>, meta hydration, rebase, GC, project_nearest
    ├── axiom-concurrency/ (  823 LOC)  # #![forbid(unsafe_code)] EBR, group commit, ephemeral txs
    ├── axiom-query/       (3,206 LOC)  # #![forbid(unsafe_code)] AQL, WCOJ, vectorized & incremental Z-set views
    ├── axiom-net/         (  736 LOC)  # #![forbid(unsafe_code)] AXNP v1 CRC32C wire protocol, TCP server/client
    ├── axiom-cluster/     (  554 LOC)  # #![forbid(unsafe_code)] Merkle-DAG sync, Jump-Hash sharding, Jepsen mesh
    ├── axiom-sim/         (  647 LOC)  # Deterministic Xoshiro256++ crash, oracle & merge-ID parity simulator
    └── axiom-cli/         (1,130 LOC)  # Developer CLI: inspect, verify, profile, query, serve, bench, sim
```

---

## Master Roadmap (v1 → v5 — Complete)

| Version | Focus | Status |
| :--- | :--- | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | **Shipped (`v0.1.0`, 9,006 `.rs` LOC, 30 tests)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | **Shipped (`v0.2.0`, 11,404 `.rs` LOC, 37 tests)** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR, Homoiconic Meta | **Shipped (`v0.3.0`, 15,182 `.rs` LOC, 50 tests)** |
| **v4** | AQL Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | **Shipped (`v0.4.0`, 18,528 `.rs` LOC, 58 tests)** |
| **v5** | Wire Protocol, Merkle-DAG Replication/Sharding, Vector ANN, Profiler, Jepsen Suite | **Shipped (`v0.5.0`, 20,573 `.rs` LOC, 64 tests)** |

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

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
