# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, ordered sequences, content-addressed blobs, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v1 → v6 Complete (`v0.6.0`)** — All 12 crates shipped, 72/72 tests + 1,000-seed crash sim + Jepsen partition tests passing |
| **v6 Size** | **24,319 `.rs` lines** across 12 crates (+3,746 lines over `v0.5.0`, +15,313 over `v0.1.0`) |
| **Full Target Horizon** | Flagship architecture expanded through v0.6.0; long-term expansion to ~100k–140k Core LOC |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, vectors, or blobs). Real-world software simultaneously manages **objects, relationships, ordered lists, history, versions, metadata, events, hierarchies, references, embeddings, large binaries, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, Policies, Schemas, Sequences, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, RGA ordered sequences, content-addressed blobs, schemas, policies, transactions, semantic vectors, differential views, and distributed replicas all emerge over this single substrate.

---

## Quickstart & CLI

```powershell
# Run all 72 unit, integration, proptest (10k), SHA-256 NIST, .axblob CAS, RGA sequence,
# compaction, archetype, bitmap, GC, meta, multi-reality, concurrency/EBR, AQL/WCOJ/PatternTrie,
# VectorIndex, AXNP TCP, Merkle-DAG Jepsen partition & 1,000-seed crash simulation tests
cargo test --workspace

# Run full v1–v6 release benchmarks (20 benchmarks)
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Execute native AQL, inspect, verify, profile, compact, blob CAS, or serve an on-disk store
cargo run --release -p axiom-cli -- query <store-dir> 'FIND COUNT(?s) IN "main" WHERE (kind: "attr:title", subject: ?s, value: ?v)'
cargo run --release -p axiom-cli -- profile <store-dir>
cargo run --release -p axiom-cli -- compact <store-dir>
cargo run --release -p axiom-cli -- blob put <store-dir> <file>
cargo run --release -p axiom-cli -- blob get <store-dir> <sha256_hex> <out_file>
cargo run --release -p axiom-cli -- serve <store-dir> --addr 127.0.0.1:7420
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>

# Run deterministic crash, sync-fault, torn-tail & content-addressed merge-ID simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## v1 → v6 Release Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### Core Storage, Indexing & Branching (`v0.1.0` vs. `v0.6.0`)

| Operation | `MemVfs` v1 (`v0.1.0`) | `MemVfs` v6 (`v0.6.0`) | `OsVfs` v1 (`v0.1.0`) | `OsVfs` v6 (`v0.6.0`) |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 21,744 ops/s (46.0 µs) | **88,842 ops/s (11.3 µs)** | 61 ops/s (16.5 ms) | **59 ops/s (17.0 ms)** |
| **`append_batch` (100)** | 60,655 ops/s (16.5 µs) | **100,960 ops/s (9.9 µs)** | 5,662 ops/s (176.6 µs) | **4,734 ops/s (211.2 µs)** |
| **`seal_segment`** | 112.6 B/a (3.86 ms) | **51.0 B/a (5.02 ms)** | 110.3 B/a (65.77 ms) | **49.5 B/a (34.73 ms)** |
| **`reopen + rebuild`** | 180,240 a/s (13.87 ms) | **265,618 a/s (9.41 ms)** | 116,492 a/s (8.58 ms) | **327,751 a/s (3.05 ms)** |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms) | **14,604 ops/s (68.5 µs, 132×)** | 62 ops/s (16.06 ms) | **61 ops/s (16.3 ms)** |
| **`project_document` (500)** | 2,433 ops/s (411.0 µs) | **420,734 ops/s (2.4 µs, 173×)** | 7,252 ops/s (137.9 µs) | **788,022 ops/s (1.3 µs, 109×)** |
| **`project_hypergraph` (500)** | 2,219 ops/s (450.6 µs) | **247,696 ops/s (4.0 µs, 112×)** | 6,634 ops/s (150.7 µs) | **1,305,824 ops/s (0.8 µs, 197×)** |
| **`diff` (1 delta)** | 1,047.6 µs | **7.2 µs (146×)** | 438.1 µs | **30.9 µs (14×)** |

### v3, v4, v5 & v6 Subsystems (`--release`)

| Benchmark | `bench --mode mem` | `bench --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`overlay_stack` (3L, 500 probes)** | **84,266 ops/s (11.9 µs)** | **187,652 ops/s (5.3 µs)** | Bitmap `FrameStack` (`Main ⊕ Tenant ⊕ Fork`) |
| **`tx_commit` (200 txs, 1T `MemVfs`)** | **73,287 tx/s (13.6 µs)** | **113,173 tx/s (8.8 µs)** | Ephemeral-frame tx staging + WAL commit |
| **`concurrent_tx` (4T × 50 = 200 txs)** | **56,588 tx/s** (`waves=163, max=2`) | **54,453 tx/s** (`waves=173, max=3`) | Leader-follower group-commit coalescing |
| **`wcoj_triangle` (100 runs, 200 edges)** | **2,397 q/s (417.2 µs/q)** | **3,001 q/s (333.2 µs/q)** | Full AQL parse + optimize + Leapfrog WCOJ |
| **`vec_aggregate` (100 runs, 300 rows)** | **7,592 q/s (131.7 µs/q)** | **9,914 q/s (100.9 µs/q)** | Filtered columnar `COUNT` + `SUM` |
| **`diff_view_refresh` (100 1-edge deltas)** | **20,802 ref/s (48.1 µs/delta)** | **21,954 ref/s (45.5 µs/delta)** | **14.3–15.5× faster vs v5** via mutable `PatternTrie` |
| **`vector_ann_top10` (500 32-d vectors)** | **19,209 q/s (52.1 µs/q)** | **23,739 q/s (42.1 µs/q)** | Frame-aware LSH cosine top-10 search |
| **`tcp_wire_aql` (100 TCP roundtrips)** | **8,210 rtt/s (121.8 µs/rtt)** | **7,374 rtt/s (135.6 µs/rtt)** | Loopback `AXNP` v1 CRC32C + AQL |
| **`merkle_replica_sync` (50 1-delta rounds)** | **16,282 rnd/s (61.4 µs/rnd)** | **28,622 rnd/s (34.9 µs/rnd)** | 32-bucket Merkle anti-entropy + LCA merge |
| **`sequence_rga_edit` (200 ops + project)** | **99,631 ops/s (10.0 µs/op)** | **117,343 ops/s (8.5 µs/op)** | Causal RGA CRDT with tombstone anchoring |
| **`blob_cas_put_get` (20 × 128 KiB)** | **608 ops/s (1,645.6 µs/op)** | **662 ops/s (1,510.1 µs/op)** | Pure-Rust SHA-256 + CRC32C `.axblob` CAS |
| **`segment_compact` (4→1 segs, 200 a)** | **0.46 ms** (`15,896 → 15,119 B`) | **0.43 ms** (`15,896 → 15,119 B`) | Unified `.axseg` v2 + deduplicated symbols |

> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.18s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **exact content-addressed merge ID parity**, **0 Axiom violations**).

---

## v6 Cargo Workspace (12 Crates — 24,319 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v0.6.0, edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans (01–09)
└── crates/
    ├── axiom-core/        (3,473 LOC)  # Formal model, RGA sequences, FrameStack, VisibilityScope, meta, merge IDs
    ├── axiom-codec/       (2,862 LOC)  # Canonical binary codec, SHA-256, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/     (2,501 LOC)  # Vfs, .axwal, .axseg v1/v2, .axman, .axblob CAS, compact_segments
    ├── axiom-cache/       (  521 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/       (1,231 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW Bitmap, VectorIndex ANN
    ├── axiom-engine/      (5,596 LOC)  # Durable AxiomEngine<V: Vfs>, blobs, RGA, rebase, GC, compact, project_nearest
    ├── axiom-concurrency/ (  915 LOC)  # #![forbid(unsafe_code)] EBR, group commit, ephemeral txs
    ├── axiom-query/       (3,605 LOC)  # #![forbid(unsafe_code)] AQL, WCOJ, mutable PatternTrie incremental Z-set views
    ├── axiom-net/         (  814 LOC)  # #![forbid(unsafe_code)] AXNP v1 CRC32C wire protocol, TCP server/client
    ├── axiom-cluster/     (  610 LOC)  # #![forbid(unsafe_code)] Merkle-DAG sync, Jump-Hash sharding, Jepsen mesh
    ├── axiom-sim/         (  687 LOC)  # Deterministic Xoshiro256++ crash, oracle & merge-ID parity simulator
    └── axiom-cli/         (1,504 LOC)  # Developer CLI: inspect, verify, profile, compact, blob, query, serve, bench, sim
```

---

## Master Roadmap (v1 → v6 — Complete)

| Version | Focus | Status |
| :--- | :--- | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | **Shipped (`v0.1.0`, 9,006 `.rs` LOC, 30 tests)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | **Shipped (`v0.2.0`, 11,404 `.rs` LOC, 37 tests)** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR, Homoiconic Meta | **Shipped (`v0.3.0`, 15,182 `.rs` LOC, 50 tests)** |
| **v4** | AQL Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | **Shipped (`v0.4.0`, 18,528 `.rs` LOC, 58 tests)** |
| **v5** | Wire Protocol, Merkle-DAG Replication/Sharding, Vector ANN, Profiler, Jepsen Suite | **Shipped (`v0.5.0`, 20,573 `.rs` LOC, 64 tests)** |
| **v6** | SHA-256 `.axblob` CAS, RGA Ordered Sequences, Mutable `PatternTrie`, Compaction | **Shipped (`v0.6.0`, 24,319 `.rs` LOC, 72 tests)** |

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

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
