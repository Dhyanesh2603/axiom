# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v2 (`v0.2.0`) Released** — All 8 crates complete, 37/37 tests + 1,000-seed crash sim passing |
| **v2 Size** | **11,404 `.rs` lines** across 8 crates (+2,398 lines over `v0.1.0`) |
| **Full Target Scale** | ~100k–140k Core Engine LOC / ~150k–215k Total LOC (v1 → v5) |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, or vectors). Real-world software simultaneously manages **objects, relationships, history, versions, metadata, events, hierarchies, references, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, and schemas all emerge as **projections** over this single substrate.

---

## Quickstart

```powershell
# Run all 37 unit, integration, proptest (10k), archetype, bitmap, GC & 1,000-seed simulation tests
cargo test --workspace

# Run release benchmarks (v2 .axseg archetype packing + CausalBitmap + S3-FIFO BufferPool)
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Run deterministic crash, sync-fault & torn-tail simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50

# Inspect and Axiom-verify a real on-disk store directory
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## v1 (`v0.1.0`) vs. v2 (`v0.2.0`) Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### `MemVfs` (`count=2000`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | Change |
| :--- | :--- | :--- | :--- |
| **`append` (single, sync/op)** | 21,744 ops/s (46.0 µs/op) | **65,718 ops/s (15.2 µs/op)** | **3.02× faster** |
| **`append_batch` (100/sync)** | 60,655 ops/s (16.5 µs/op) | **84,926 ops/s (11.8 µs/op)** | **1.40× faster** |
| **`seal_segment` (2,500 assertions)** | 281,404 B (**112.6 B/a**), 3.86 ms | **127,477 B (51.0 B/a)**, 6.46 ms | **54.7% smaller** (2.21×) |
| **`reopen + index rebuild`** | 180,240 a/s (13.87 ms) | **205,079 a/s (12.19 ms)** | **1.14× faster** |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms/op) | **185 ops/s (5.40 ms/op)** | **1.67× faster** |
| **`project_document` (500 probes)** | 2,433 ops/s (411.0 µs/op) | **425,931 ops/s (2.3 µs/op)** | **175× faster** |
| **`project_hypergraph` (500 probes)** | 2,219 ops/s (450.6 µs/op) | **270,797 ops/s (3.7 µs/op)** | **122× faster** |
| **`diff` (1 delta)** | 1,047.6 µs | **19.4 µs** | **54.0× faster** |

### `OsVfs` (`count=500`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | Change |
| :--- | :--- | :--- | :--- |
| **`append` (single, sync/op)** | 61 ops/s (16.5 ms/op) | **64 ops/s (15.7 ms/op)** | 1.05× (fsync-bound) |
| **`append_batch` (100/sync)** | 5,662 ops/s (176.6 µs/op) | **5,973 ops/s (167.4 µs/op)** | 1.05× |
| **`seal_segment` (1,000 assertions)** | 110,260 B (**110.3 B/a**), 65.77 ms | **49,516 B (49.5 B/a)**, 32.09 ms | **55.1% smaller, 2.05× faster** |
| **`reopen + index rebuild`** | 116,492 a/s (8.58 ms) | **318,796 a/s (3.14 ms)** | **2.74× faster** |
| **`fork` (1,000 forks)** | 62 ops/s (16.06 ms/op) | **66 ops/s (15.14 ms/op)** | 1.06× (fsync-bound) |
| **`project_document` (500 probes)** | 7,252 ops/s (137.9 µs/op) | **1,109,878 ops/s (0.9 µs/op)** | **153× faster** |
| **`project_hypergraph` (500 probes)** | 6,634 ops/s (150.7 µs/op) | **1,564,456 ops/s (0.6 µs/op)** | **236× faster** |
| **`diff` (1 delta)** | 438.1 µs | **16.7 µs** | **26.2× faster** |

> **v2 Archetype Compression Note:** In dedicated homogeneous/clustered archetype tests (`segment_v2_tests`), `.axseg` v2 achieves **62.9% compression** (`114,523 B → 42,470 B`) while staying 100% backward-compatible with v1 segments.
> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.18s** (down from 0.29s; `sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **0 Axiom violations**).
> **Key v3 Target Exposed by v2 Benchmarks:** In-memory fork closure cloning is now O(1) via `Arc`-shared `CausalBitmap` chunks, leaving per-fork WAL `fsync` (and full tip-set WAL logging on branch creation) as the remaining bottleneck in `fork` latency.

---

## v2 Cargo Workspace (8 Crates — 11,404 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v0.2.0, edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans
│   ├── 01-vision-and-paradigm.md
│   ├── 02-roadmap-v1-to-v5.md
│   ├── 03-v1-formal-data-model.md
│   ├── 04-v1-implementation-plan.md
│   └── 05-v2-architecture-and-plan.md
└── crates/
    ├── axiom-core/     (2,565 LOC)  # Formal model, Frame algebra, 10 Axioms, MemoryFabric oracle
    ├── axiom-codec/    (2,348 LOC)  # Canonical binary codec, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/  (1,822 LOC)  # Vfs (OsVfs + MemVfs), .axwal (incl. FrameDrop), .axseg v1/v2, .axman
    ├── axiom-cache/    (  469 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/    (  854 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW CausalBitmap
    ├── axiom-engine/   (2,146 LOC)  # Durable AxiomEngine<V: Vfs>, FrameCache, Dual-Strata & Axiom 10 GC
    ├── axiom-sim/      (  641 LOC)  # Deterministic Xoshiro256++ crash & oracle simulator
    └── axiom-cli/      (  559 LOC)  # Developer CLI: inspect (v1/v2), verify, bench, sim
```

---

## Master Roadmap (v1 → v5)

| Version | Focus | Core Engine LOC | Tests, Fuzzers & Tools | Version Total | Status |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** | **Shipped (`v0.1.0`, 9,006 `.rs` LOC)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** | **Shipped (`v0.2.0`, 11,404 total `.rs` LOC)** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** | Next |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k** | **~50k – 74k** | **~150k – 215k** | — |

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)
- [05 — v2 Architecture & Implementation Plan](docs/05-v2-architecture-and-plan.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
