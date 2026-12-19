# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust 1.100.1 (edition `2024`, zero external runtime dependencies) |
| **Status** | **v1 (`v0.1.0`) Released** — All 7 crates complete, 30/30 tests + 1,000-seed crash sim passing |
| **v1 Size** | **9,006 `.rs` lines** across 7 crates |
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
# Run all 30 unit, integration, proptest (10k), torn-write & 1,000-seed simulation tests
cargo test --workspace

# Run release baseline benchmarks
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

## v1 (`v0.1.0`) Baseline Benchmarks (`--release`)

Measured on Windows (`rustc 1.100.1`, `stable-x86_64-pc-windows-gnullvm`, uncompressed v1 segments):

| Operation | `MemVfs` (`count=2000`) | `OsVfs` (`count=500`) |
| :--- | :--- | :--- |
| **`append` (single, sync/op)** | 21,744 ops/s (46.0 µs/op) | 61 ops/s (16.5 ms/op) |
| **`append_batch` (100/sync)** | **60,655 ops/s** (16.5 µs/op) | **5,662 ops/s** (176.6 µs/op) |
| **`seal_segment`** | 3.86 ms / 2,500 assertions (**112.6 B/assertion**) | 65.77 ms / 1,000 assertions (**110.3 B/assertion**) |
| **`reopen + index rebuild`** | **180,240 assertions/s** (13.87 ms) | **116,492 assertions/s** (8.58 ms) |
| **`fork` (1,000 forks)** | 111 ops/s (8.98 ms/op) | 62 ops/s (16.06 ms/op) |
| **`project_document` (500 probes)** | 2,433 ops/s (411.0 µs/op) | 7,252 ops/s (137.9 µs/op) |
| **`project_hypergraph` (500 probes)** | 2,219 ops/s (450.6 µs/op) | 6,634 ops/s (150.7 µs/op) |
| **`diff` (1 delta)** | 1,047.6 µs | 438.1 µs |

**Simulation Highlight (`axiom sim --seeds 100 --steps 50`):**
5,000 randomized operations completed in **0.29s** (`sync_faults=215`, `crashes_recovered=215`, `torn_tails_recovered=161`, `merges_ok=473`, `merges_rejected=34`, `oracle_checks=482`, **0 Axiom violations**). Full workspace `axiom-sim` tests also pass **1,000 seeds / 40,000 ops** + **10 deep 250-step stress runs** with zero violations (catching and fixing a real lattice-idempotence bug along the way).

> **Key v2 Targets Exposed by v1 Benchmarks:** v1 recomputes the full causal closure on every `fork`, `project_*`, and `diff` call (and writes full tip sets to WAL on `fork`), and stores assertions uncompressed (~111 B/assertion). **v2** directly attacks all three with **cached incremental frontiers**, **Frame-Aware Persistent Indexes + causal visibility bitmaps**, **Emergent-Shape Archetype Blocks**, and **structural/causal compression**.

---

## v1 Cargo Workspace (7 Crates — 9,006 `.rs` Lines)

```text
axiom/
├── Cargo.toml                  # Workspace manifest (edition 2024, clippy::all)
├── docs/                       # Formal specifications, roadmap & design plans
│   ├── 01-vision-and-paradigm.md
│   ├── 02-roadmap-v1-to-v5.md
│   ├── 03-v1-formal-data-model.md
│   └── 04-v1-implementation-plan.md
└── crates/
    ├── axiom-core/     (2,565 LOC)  # Formal model, Frame algebra, 10 Axioms, MemoryFabric oracle
    ├── axiom-codec/    (1,394 LOC)  # Zero-copy binary codec, Castagnoli CRC32C, LEB128, SymbolTable
    ├── axiom-storage/  (1,542 LOC)  # Vfs (OsVfs + MemVfs), .axwal, .axseg, .axman, recovery
    ├── axiom-index/    (  589 LOC)  # Identity, Incidence, bidirectional CausalDag, SlotKey indexes
    ├── axiom-engine/   (1,738 LOC)  # Durable embedded AxiomEngine<V: Vfs> & indexed projections
    ├── axiom-sim/      (  641 LOC)  # Deterministic Xoshiro256++ crash & oracle simulator
    └── axiom-cli/      (  537 LOC)  # Developer CLI: inspect, verify, bench, sim
```

---

## Master Roadmap (v1 → v5)

| Version | Focus | Core Engine LOC | Tests, Fuzzers & Tools | Version Total | Status |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** | **Shipped (`v0.1.0`, 9,006 `.rs` LOC)** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** | Next |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** | Planned |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k** | **~50k – 74k** | **~150k – 215k** | — |

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
