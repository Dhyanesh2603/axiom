# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v3 (`v0.3.0`) Released** — All 9 crates complete, 50/50 tests + 1,000-seed crash sim passing |
| **v3 Size** | **15,182 `.rs` lines** across 9 crates (+3,778 lines over `v0.2.0`) |
| **Full Target Scale** | ~100k–140k Core Engine LOC / ~150k–215k Total LOC (v1 → v5) |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, or vectors). Real-world software simultaneously manages **objects, relationships, history, versions, metadata, events, hierarchies, references, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, Policies, Schemas, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, composable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, schemas, policies, and transactions all emerge as **projections and ephemeral frames** over this single substrate.

---

## Quickstart

```powershell
# Run all 50 unit, integration, proptest (10k), archetype, bitmap, GC, meta,
# multi-reality, concurrency/EBR & 1,000-seed simulation tests
cargo test --workspace

# Run release benchmarks (v3 WAL-light forks + FrameStack + 4T group commit)
cargo run --release -p axiom-cli -- bench --count 2000 --mode mem
cargo run --release -p axiom-cli -- bench --count 500 --mode os

# Run deterministic crash, sync-fault, torn-tail & content-addressed merge-ID simulation
cargo run --release -p axiom-cli -- sim --seeds 100 --steps 50

# Inspect and Axiom-verify a real on-disk store directory
cargo run --release -p axiom-cli -- inspect <store-dir>
cargo run --release -p axiom-cli -- verify <store-dir>
```

> **Windows Tip:** If you use `llvm-mingw` instead of Visual Studio Build Tools, switch Rust to `rustup default stable-x86_64-pc-windows-gnullvm`.

---

## v1 (`v0.1.0`) vs. v2 (`v0.2.0`) vs. v3 (`v0.3.0`) Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`):

### `MemVfs` (`count=2000`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | v3 (`v0.3.0`) | v3 Change |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 21,744 ops/s (46.0 µs) | 65,718 ops/s (15.2 µs) | **111,398 ops/s (9.0 µs)** | **5.12× vs v1** (1.70× vs v2) |
| **`append_batch` (100)** | 60,655 ops/s (16.5 µs) | 84,926 ops/s (11.8 µs) | **128,762 ops/s (7.8 µs)** | **2.12× vs v1** (1.52× vs v2) |
| **`seal_segment` (2,500 a)** | 112.6 B/a, 3.86 ms | 51.0 B/a, 6.46 ms | **51.0 B/a, 4.08 ms** | **54.7% smaller vs v1** |
| **`reopen + rebuild`** | 180,240 a/s (13.87 ms) | 205,079 a/s (12.19 ms) | **310,151 a/s (8.06 ms)** | **1.72× vs v1** (1.51× vs v2) |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms) | 185 ops/s (5.40 ms) | **15,235 ops/s (65.6 µs)** | **137× vs v1 (82.4× vs v2!)** |
| **`project_document` (500)** | 2,433 ops/s (411.0 µs) | 425,931 ops/s (2.3 µs) | **417,955 ops/s (2.4 µs)** | **171× vs v1** |
| **`project_hypergraph` (500)** | 2,219 ops/s (450.6 µs) | 270,797 ops/s (3.7 µs) | **272,227 ops/s (3.7 µs)** | **122× vs v1** |
| **`diff` (1 delta)** | 1,047.6 µs | 19.4 µs | **8.5 µs** | **123× vs v1** (2.28× vs v2) |

### `OsVfs` (`count=500`)

| Operation | v1 (`v0.1.0`) | v2 (`v0.2.0`) | v3 (`v0.3.0`) | v3 Notes |
| :--- | :--- | :--- | :--- | :--- |
| **`append` (single)** | 61 ops/s (16.5 ms) | 64 ops/s (15.7 ms) | **67 ops/s (15.0 ms)** | fsync-bound |
| **`append_batch` (100)** | 5,662 ops/s (176.6 µs) | 5,973 ops/s (167.4 µs) | **4,985 ops/s (200.6 µs)** | fsync-bound |
| **`seal_segment` (1,000 a)** | 110.3 B/a, 65.77 ms | 49.5 B/a, 32.09 ms | **49.5 B/a, 36.46 ms** | **55.1% smaller vs v1** |
| **`reopen + rebuild`** | 116,492 a/s (8.58 ms) | 318,796 a/s (3.14 ms) | **262,385 a/s (3.81 ms)** | **2.25× vs v1** |
| **`fork` (1,000 forks)** | 62 ops/s (16.06 ms) | 66 ops/s (15.14 ms) | **64 ops/s (15.6 ms)** | 100% OS `sync_data()`-bound (use `fork_batch` to amortize) |
| **`project_document` (500)** | 7,252 ops/s (137.9 µs) | 1,109,878 ops/s (0.9 µs) | **919,118 ops/s (1.1 µs)** | **125× vs v1** |
| **`project_hypergraph` (500)** | 6,634 ops/s (150.7 µs) | 1,564,456 ops/s (0.6 µs) | **1,473,622 ops/s (0.7 µs)** | **215× vs v1** |
| **`diff` (1 delta)** | 438.1 µs | 16.7 µs | **14.2 µs** | **30.9× vs v1** |

### New v3 Multi-Reality & Concurrency Benchmarks (`--release`)

| Benchmark | `bench --mode mem` | `bench --mode os` | Notes |
| :--- | :--- | :--- | :--- |
| **`overlay_stack` (3-layer, 500 probes)** | **95,931 ops/s (10.4 µs)** | **160,803 ops/s (6.2 µs)** | Bitmap `FrameStack` (`Main ⊕ Tenant ⊕ Fork`) |
| **`tx_commit` (200 txs, 1T `MemVfs`)** | **92,799 tx/s (10.8 µs/tx)** | **115,320 tx/s (8.7 µs/tx)** | Ephemeral-frame tx staging + WAL commit |
| **`concurrent_tx` (4T × 50 = 200 txs)** | **50,377 tx/s** (`waves=176, max_wave=3`) | **55,569 tx/s** (`waves=185, max_wave=2`) | Live leader-follower group-commit coalescing |

> **Simulation Highlight (`axiom sim --seeds 100 --steps 50`):** 5,000 randomized operations completed in **0.19s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **exact content-addressed merge ID parity**, **0 Axiom violations**).

---

## v3 Cargo Workspace (9 Crates — 15,182 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (v0.3.0, edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans
│   ├── 01-vision-and-paradigm.md
│   ├── 02-roadmap-v1-to-v5.md
│   ├── 03-v1-formal-data-model.md
│   ├── 04-v1-implementation-plan.md
│   ├── 05-v2-architecture-and-plan.md
│   └── 06-v3-architecture-and-plan.md
└── crates/
    ├── axiom-core/        (3,041 LOC)  # Formal model, FrameStack, VisibilityScope, homoiconic meta, merge IDs
    ├── axiom-codec/       (2,350 LOC)  # Canonical binary codec, CRC32C, LEB128, SymbolTable, Archetypes
    ├── axiom-storage/     (1,959 LOC)  # Vfs, .axwal (incl. FrameDrop & 50B FrameFork), .axseg v1/v2, .axman
    ├── axiom-cache/       (  469 LOC)  # S3-FIFO byte-budgeted BufferPool<V: Vfs> & ScratchArena
    ├── axiom-index/       (  854 LOC)  # Identity, Incidence, CausalDag, SlotKey, CoW CausalBitmap
    ├── axiom-engine/      (4,355 LOC)  # Durable AxiomEngine<V: Vfs>, meta hydration, rebase, cherry-pick, GC
    ├── axiom-concurrency/ (  823 LOC)  # #![forbid(unsafe_code)] EBR, leader-follower group commit, ephemeral txs
    ├── axiom-sim/         (  647 LOC)  # Deterministic Xoshiro256++ crash, oracle & merge-ID parity simulator
    └── axiom-cli/         (  684 LOC)  # Developer CLI: inspect (v1/v2), verify, bench (v3), sim
```

---

## Master Roadmap (v1 → v5)

| Version | Focus | Core Engine LOC | Tests, Fuzzers & Tools | Version Total | Status |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** | **Shipped (`v0.1.0`, 9,006 `.rs` LOC)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** | **Shipped (`v0.2.0`, 11,404 total `.rs` LOC)** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** | **Shipped (`v0.3.0`, 15,182 total `.rs` LOC)** |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** | Next |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k** | **~50k – 74k** | **~150k – 215k** | — |

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)
- [05 — v2 Architecture & Implementation Plan](docs/05-v2-architecture-and-plan.md)
- [06 — v3 Architecture & Implementation Plan](docs/06-v3-architecture-and-plan.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
