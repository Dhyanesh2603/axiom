# Axiom

> **A Causal Hyper-Fabric storage engine where identity, n-ary relationships, evolution, and composable realities are first-class primitives.**

Axiom is a flagship systems-engineering project designed from first principles to invent a **new category of storage engine**—not a clone of PostgreSQL, MongoDB, Redis, Neo4j, RocksDB, or any existing database.

| Attribute | Value |
| :--- | :--- |
| **Core Paradigm** | Causal Hyper-Fabric (`Identity` + `N-ary Assertion` + `Composable Frame`) |
| **Language** | Rust (latest stable via `rustup`) |
| **Status** | v1 Formal Model & Implementation Plan Complete — Ready for M1.1 |
| **Target Scale** | ~100k–140k Core Engine LOC / ~150k–215k Total LOC (v1 → v5) |
| **License** | [MIT](LICENSE) |

---

## Why Axiom Exists

Modern databases specialize in a single shape of data (tables, JSON, binary edges, time-series, or vectors). Real-world software simultaneously manages **objects, relationships, history, versions, metadata, events, hierarchies, references, and context**—usually fragmented across multiple databases and fragile application logic.

Axiom replaces that fragmentation with **three orthogonal primitives**:

1. **`Identity` (`Id`)** — An eternal, immutable, schema-free 128-bit anchor of sameness across time, structural evolution, and branches. Homoiconic: Roles, Kinds, Actors, Frames, and Assertions are all addressable by `Id`.
2. **`Assertion` (`A`)** — The sole unit of stored information: an immutable, n-ary role-bound hyper-fact carrying separate `supersedes` (state replacement) and `causes` (causal lineage) links, valid-time interval, hybrid-logical assertion time, and provenance.
3. **`Frame` (`F`)** — A lightweight, O(1)-forkable reality boundary defined by a causal frontier cut, local overlay, optional valid-time point, and conflict resolution policy.

Tables, documents, graphs, hierarchies, event logs, and schemas all emerge as **projections** over this single substrate.

---

## Five Signature Innovations

1. **Emergent-Shape Archetype Compactor (v2)** — Dynamically discovers frequently co-occurring Roles and packs them into columnar Archetype Blocks on disk without rigid upfront schemas.
2. **Frame-Aware Persistent Indexes (v2)** — Copy-on-write / delta-layered index structures with causal visibility bitmaps so thousands of branches and historical cuts share ~99% of index pages.
3. **Hybrid Causal Concurrency Control (v3)** — Transactions run as ephemeral Frames with optimistic causal-DAG validation for strict Roles and pluggable lattice/CRDT/semantic merge policies per Role.
4. **Cost-Based Hypergraph Query Optimizer with WCOJ (v4)** — Worst-Case Optimal Joins over n-ary hypergraph patterns paired with archetype-aware vectorized execution.
5. **Native Differential & Reactive Execution (v4)** — First-class `DIFF`, `LINEAGE`, and continuous incremental views computed directly from causal deltas.

---

## Master Roadmap (v1 → v5)

| Version | Focus | Core Engine LOC | Tests, Fuzzers & Tools | Version Total | Status |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** | Plan Ready |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** | Planned |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** | Planned |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** | Planned |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k** | **~50k – 74k** | **~150k – 215k** | — |

---

## Planned Cargo Workspace Architecture

```text
axiom/
├── Cargo.toml                  # Workspace manifest (created in M1.1)
├── docs/                       # Formal specifications, roadmap & design plans
│   ├── 01-vision-and-paradigm.md
│   ├── 02-roadmap-v1-to-v5.md
│   ├── 03-v1-formal-data-model.md
│   └── 04-v1-implementation-plan.md
└── crates/                     # Planned v1 crate layout (7 crates)
    ├── axiom-core/             # Formal model, Frame evaluation, 10 Axioms
    ├── axiom-codec/            # Zero-copy binary encoding, CRC32C, SymbolTable
    ├── axiom-storage/          # Vfs abstraction, .axwal, .axseg, .axman, recovery
    ├── axiom-index/            # Identity, Incidence, CausalDag, SlotKey indexes
    ├── axiom-engine/           # Embedded AxiomEngine API & projections
    ├── axiom-sim/              # Deterministic fault-injection & fuzz harness
    └── axiom-cli/              # Developer CLI (inspect, verify, bench)
```

---

## Documentation

- [01 — Vision, First Principles & Paradigm Analysis](docs/01-vision-and-paradigm.md)
- [02 — Master Roadmap (v1 → v5) & LOC Estimates](docs/02-roadmap-v1-to-v5.md)
- [03 — v1 Formal Data Model & The 10 Axioms](docs/03-v1-formal-data-model.md)
- [04 — v1 Storage Engine Paper Design & Implementation Plan](docs/04-v1-implementation-plan.md)

---

## License

MIT © 2026 [Dhyanesh2603](https://github.com/Dhyanesh2603)
