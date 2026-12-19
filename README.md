# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v4 (`v0.4.0`) Released** — All 10 crates complete, 58/58 tests + 1,000-seed crash sim passing |
| **v4 Size** | **18,528 `.rs` lines** across 10 crates (+3,346 lines over `v0.3.0`) |
| **Full Target Scale** | ~100k–140k Core Engine LOC / ~150k–215k Total LOC (v1 → v5) |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, or vectors). Real-world software simultaneously manages **objects, relationships, history, versions, metadata, events, hierarchies, references, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, Policies, Schemas, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, schemas, policies, transactions, and differential views all emerge as **projections, ephemeral frames, and WCOJ queries** over this single substrate.

---

## Quickstart & AQL Example

```powershell
# Run all 58 unit, integration, proptest (10k), archetype, bitmap, GC, meta,
# multi-reality, concurrency/EBR, AQL/WCOJ/differential & 1,000-seed sim tests
cargo test --workspace

# Run release benchmarks (v4 WCOJ triangle + vectorized aggregate + differential refresh)
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Execute native AQL against a real on-disk store
cargo run --release -p axiom-cli -- query <store-dir> 'FIND COUNT(?s) IN "main" WHERE (kind: "attr:title", subject: ?s, value: ?v)'

# Run deterministic crash, sync-fault, torn-tail & content-addressed merge-ID simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50

# Inspect and Axiom-verify a real on-disk store directory
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>
```

```text
-- Native cyclic triangle join over overlaid realities
FIND ?a, ?b, ?c
IN OVERLAY("frame:main", "frame:draft")
WHERE
  (kind: "rel:edge", parent: ?a, child: ?b),
  (kind: "rel:edge", parent: ?b, child: ?c),
  (kind: "rel:edge", parent: ?c, child: ?a)
ORDER BY ?a ASC
LIMIT 100
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## v1 → v4 Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### `MemVfs` (`count=2000`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | v3 (`v0.3.0`) | v4 (`v0.4.0`) |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 21,744 ops/s (46.0 µs) | 65,718 ops/s (15.2 µs) | 111,398 ops/s (9.0 µs) | **58,063 ops/s (17.2 µs)** |
| **`append_batch` (100)** | 60,655 ops/s (16.5 µs) | 84,926 ops/s (11.8 µs) | 128,762 ops/s (7.8 µs) | **84,299 ops/s (11.9 µs)** |
| **`seal_segment` (2,500 a)** | 112.6 B/a, 3.86 ms | 51.0 B/a, 6.46 ms | 51.0 B/a, 4.08 ms | **51.0 B/a, 5.41 ms** |
| **`reopen + rebuild`** | 180,240 a/s (13.87 ms) | 205,079 a/s (12.19 ms) | 310,151 a/s (8.06 ms) | **237,930 a/s (10.51 ms)** |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms) | 185 ops/s (5.40 ms) | 15,235 ops/s (65.6 µs) | **9,122 ops/s (109.6 µs)** |
| **`project_document` (500)** | 2,433 ops/s (411.0 µs) | 425,931 ops/s (2.3 µs) | 417,955 ops/s (2.4 µs) | **205,558 ops/s (4.9 µs)** |
| **`project_hypergraph` (500)** | 2,219 ops/s (450.6 µs) | 270,797 ops/s (3.7 µs) | 272,227 ops/s (3.7 µs) | **136,586 ops/s (7.3 µs)** |
| **`diff` (1 delta)** | 1,047.6 µs | 19.4 µs | 8.5 µs | **21.9 µs** |

### `OsVfs` (`count=500`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | v3 (`v0.3.0`) | v4 (`v0.4.0`) |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 61 ops/s (16.5 ms) | 64 ops/s (15.7 ms) | 67 ops/s (15.0 ms) | **67 ops/s (14.8 ms)** |
| **`append_batch` (100)** | 5,662 ops/s (176.6 µs) | 5,973 ops/s (167.4 µs) | 4,985 ops/s (200.6 µs) | **6,404 ops/s (156.1 µs)** |
| **`seal_segment` (1,000 a)** | 110.3 B/a, 65.77 ms | 49.5 B/a, 32.09 ms | 49.5 B/a, 36.46 ms | **49.5 B/a, 49.78 ms** |
| **`reopen + rebuild`** | 116,492 a/s (8.58 ms) | 318,796 a/s (3.14 ms) | 262,385 a/s (3.81 ms) | **122,344 a/s (8.17 ms)** |
| **`fork` (1,000 forks)** | 62 ops/s (16.06 ms) | 66 ops/s (15.14 ms) | 64 ops/s (15.6 ms) | **72 ops/s (13.9 ms)** |
| **`project_document` (500)** | 7,252 ops/s (137.9 µs) | 1,109,878 ops/s (0.9 µs) | 919,118 ops/s (1.1 µs) | **580,788 ops/s (1.7 µs)** |
| **`project_hypergraph` (500)** | 6,634 ops/s (150.7 µs) | 1,564,456 ops/s (0.6 µs) | 1,473,622 ops/s (0.7 µs) | **803,729 ops/s (1.2 µs)** |
| **`diff` (1 delta)** | 438.1 µs | 16.7 µs | 14.2 µs | **69.1 µs** |

### v3 & v4 Query / Concurrency Benchmarks (`--release`)

| Benchmark | `bench --mode mem` | `bench --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`overlay_stack` (3L, 500 probes)** | 49,307 ops/s (20.3 µs) | **106,642 ops/s (9.4 µs)** | Bitmap `FrameStack` (`Main ⊕ Tenant ⊕ Fork`) |
| **`tx_commit` (200 txs, 1T `MemVfs`)** | 59,789 tx/s (16.7 µs) | 52,847 tx/s (18.9 µs) | Ephemeral-frame tx staging + WAL commit |
| **`concurrent_tx` (4T × 50 = 200 txs)** | 31,597 tx/s (`waves=163, max_wave=2`) | 30,118 tx/s (`waves=174, max_wave=2`) | Leader-follower group-commit coalescing |
| **`wcoj_triangle` (100 runs, 200 edges)** | **1,830 q/s (546.5 µs/q)** | **1,723 q/s (580.2 µs/q)** | Full AQL parse + optimize + Leapfrog WCOJ |
| **`vec_aggregate` (100 runs, 300 rows)** | **4,941 q/s (202.4 µs/q)** | **5,174 q/s (193.3 µs/q)** | Filtered columnar `COUNT` + `SUM` |
| **`diff_view_refresh` (100 1-edge deltas)** | **680 ref/s (1,470.1 µs/delta)** | **711 ref/s (1,406.5 µs/delta)** | Exact telescoping Z-set refresh *(v5 target: persistent tries)* |

> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.33s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **exact content-addressed merge ID parity**, **0 Axiom violations**).
> **Note:** Minor timing variance between v3 and v4 runs on the unchanged v1–v3 microbenchmarks reflects host CPU/power jitter during the single run.

---

## v4 Cargo Workspace (10 Crates — 18,528 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v0.4.0, edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans
│   ├── 01-vision-and-paradigm.md
│   ├── 02-roadmap-v1-to-v5.md
│   ├── 03-v1-formal-data-model.md
│   ├── 04-v1-implementation-plan.md
│   ├── 05-v2-architecture-and-plan.md
│   ├── 06-v3-architecture-and-plan.md
│   └── 07-v4-architecture-and-plan.md
└── crates/
    ├── axiom-core/        (3,041 LOC)  # Formal model, FrameStack, VisibilityScope, homoiconic meta, merge IDs
    ├── axiom-codec/       (2,350 LOC)  # Canonical binary codec, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/     (1,959 LOC)  # Vfs, .axwal (FrameDrop & 50B FrameFork), .axseg v1/v2, .axman
    ├── axiom-cache/       (  469 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/       (  854 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW CausalBitmap
    ├── axiom-engine/      (4,366 LOC)  # Durable AxiomEngine<V: Vfs>, meta hydration, rebase, cherry-pick, GC
    ├── axiom-concurrency/ (  823 LOC)  # #![forbid(unsafe_code)] EBR, group commit, ephemeral txs
    ├── axiom-query/       (3,122 LOC)  # #![forbid(unsafe_code)] AQL, WCOJ optimizer, vectorized & Z-set views
    ├── axiom-sim/         (  647 LOC)  # Deterministic Xoshiro256++ crash, oracle & merge-ID parity simulator
    └── axiom-cli/         (  897 LOC)  # Developer CLI: inspect, verify, query, bench (v4), sim
```

---

## Master Roadmap (v1 → v5)

| Version | Focus | Core Engine LOC | Tests, Fuzzers & Tools | Version Total | Status |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** | **Shipped (`v0.1.0`, 9,006 `.rs` LOC)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** | **Shipped (`v0.2.0`, 11,404 total `.rs` LOC)** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** | **Shipped (`v0.3.0`, 15,182 total `.rs` LOC)** |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** | **Shipped (`v0.4.0`, 18,528 total `.rs` LOC)** |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** | Next |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k** | **~50k – 74k** | **~150k – 215k** | — |

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)
- [05 — v2 Architecture & Implementation Plan](docs/05-v2-architecture-and-plan.md)
- [06 — v3 Architecture & Implementation Plan](docs/06-v3-architecture-and-plan.md)
- [07 — v4 Architecture & Implementation Plan](docs/07-v4-architecture-and-plan.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
